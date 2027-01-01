use crate::compilation::template::generic_template_inputs;
use std::collections::BTreeSet;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_bound_tree::CheckedTemplateKind;
use bray_package_interface::{InterfaceConditionalOverlap, InterfaceImplementationRecord};
use bray_symbols::{
    AnySymbolId, ConstantDefinitionState, ConstraintReference, ImplementationCoherenceQuery, ImplementationSymbolId,
    PredicateDefinitionState, StaticInstanceTemplateQuery, StaticStorageDuration, SymbolKey, SymbolKind,
    SymbolQueryRequest,
};

use super::super::PackageInterfaceExportError;
use super::super::template::export_checked_source_template;
use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, visible_generic_parameters};

use super::context::{CheckedConstantExpression, SemanticExporter};
use super::declarations::ExportedDeclarations;
use super::defaults::push_declaration_template;
use super::templates::incomplete;

pub(super) fn implementation_semantics(
    export: &mut SemanticExporter<'_>,
    binder: &CompilationBindingContext<'_>,
    selected: &BTreeSet<AnySymbolId>,
) -> Result<Vec<InterfaceImplementationRecord>, PackageInterfaceExportError> {
    let mut implementations = Vec::new();

    for symbol in selected.iter().copied() {
        let Some(implementation) = ImplementationSymbolId::try_from_any(symbol) else {
            continue;
        };

        let checked = binder
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
            .map_err(super::super::binding_query_export_error)?;

        if checked.diagnostics().has_errors() {
            return Err(incomplete(symbol));
        }

        let subject = export.type_id(checked.value().subject())?;

        let trait_application = checked
            .value()
            .trait_application()
            .map(|application| export.trait_application_id(application))
            .transpose()?;

        // Other packages know the rest from the implementation.
        let trait_self = binder
            .compilation()
            .implemented_trait_self(implementation, &binder.compilation().state.cancellation)
            .map_err(super::super::fact_query_export_error)?
            .filter(|trait_self| {
                let data = binder.semantic_values().generic_substitution_data(*trait_self);
                let itself = ConstraintReference::of_trait_self(data.owner());

                data.choices().iter().any(|choice| *choice.constraint() != itself)
            })
            .map(|trait_self| export.substitution_id(trait_self))
            .transpose()?;

        let constructs = binder
            .compilation()
            .implemented_traits(&binder.compilation().state.cancellation)
            .map_err(super::super::fact_query_export_error)?
            .value()
            .constructs_from_parts(implementation);

        implementations.push(
            InterfaceImplementationRecord::new(export.symbol_reference(symbol)?, subject, trait_application)
                .with_trait_self(trait_self)
                .with_construction_from_parts(constructs),
        );
    }

    Ok(implementations)
}

/// Returns the exported implementations that overlap apart from a constraint, with each other or with a built-in one.
pub(super) fn conditional_overlaps(
    compilation: &Compilation,
    export: &mut SemanticExporter<'_>,
    selected: &BTreeSet<AnySymbolId>,
) -> Result<Vec<InterfaceConditionalOverlap>, PackageInterfaceExportError> {
    let coherence = compilation
        .implementation_coherence(&compilation.state.cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let symbols = compilation.symbol_graph().map_err(super::super::fact_query_export_error)?;

    let is_known = |implementation: &ImplementationSymbolId| {
        let symbol = implementation.into_any();

        selected.contains(&symbol) || symbols.symbol_key(symbol).and_then(SymbolKey::source_declaration_id).is_none()
    };

    coherence
        .value()
        .iter()
        .filter(|pair| pair.iter().all(is_known))
        .map(|[first, second]| {
            Ok(InterfaceConditionalOverlap::new(
                export.symbol_reference(first.into_any())?,
                export.symbol_reference(second.into_any())?,
            ))
        })
        .collect()
}

pub(super) fn export_constant_semantics(
    compilation: &Compilation,
    binder: &CompilationBindingContext<'_>,
    symbol: AnySymbolId,
    export: &mut SemanticExporter<'_>,
    semantics: &mut ExportedDeclarations,
) -> Result<(), PackageInterfaceExportError> {
    if let AnySymbolId::Static(declaration) = symbol {
        return export_static_semantics(compilation, binder, declaration, export, semantics);
    }

    let Some(constant) = bray_symbols::AnyConstantDefinitionId::try_from_any(symbol) else {
        return Ok(());
    };

    let definition = compilation
        .constant_definition(constant)
        .map_err(super::super::fact_query_export_error)?;

    if definition.diagnostics().has_errors() {
        return Err(incomplete(symbol));
    }

    let ConstantDefinitionState::Defined(definition) = definition.value() else {
        return Ok(());
    };

    let kind = CheckedTemplateKind::ConstantDefinition;

    let checked = if let Some(term) = definition.term() {
        export.checked_constant_template(kind, CheckedConstantExpression { term, ty: definition.ty() })?
    } else {
        let key = compilation
            .constant_template_key(constant)
            .map_err(super::super::fact_query_export_error)?
            .ok_or_else(|| incomplete(symbol))?;

        let expression = key.source();

        let inputs = generic_template_inputs(compilation, visible_generic_parameters(binder.symbols(), symbol))
            .map_err(super::super::fact_query_export_error)?;

        export_checked_source_template(compilation, export, key, kind, expression, inputs)?
    };

    push_declaration_template(export, symbol, bray_symbols::SymbolOrdinal::new(0), checked, semantics)
}

pub(super) fn export_static_semantics(
    compilation: &Compilation,
    binder: &CompilationBindingContext<'_>,
    declaration: bray_symbols::StaticSymbolId,
    export: &mut SemanticExporter<'_>,
    semantics: &mut ExportedDeclarations,
) -> Result<(), PackageInterfaceExportError> {
    let symbol = AnySymbolId::Static(declaration);

    let native = compilation
        .foreign_static_contract(declaration)
        .map_err(super::super::fact_query_export_error)?;

    if native
        .value()
        .as_ref()
        .is_some_and(|contract| contract.direction() == bray_symbols::ForeignCallableDirection::Import)
    {
        return Ok(());
    }

    let template = binder
        .resolve_symbol_query(SymbolQueryRequest::<StaticInstanceTemplateQuery>::new(declaration))
        .map_err(super::super::binding_query_export_error)?;

    if template.diagnostics().has_errors() {
        return Err(incomplete(symbol));
    }

    let kind = match template.value().duration() {
        StaticStorageDuration::Product => CheckedTemplateKind::ProductStaticInitializer,
        StaticStorageDuration::ExactThread => CheckedTemplateKind::ThreadLocalStaticInitializer,
    };

    let key = compilation
        .static_initializer_key(declaration)
        .map_err(super::super::fact_query_export_error)?
        .ok_or_else(|| incomplete(symbol))?;

    let expression = key.source();

    let inputs = generic_template_inputs(compilation, visible_generic_parameters(binder.symbols(), symbol))
        .map_err(super::super::fact_query_export_error)?;

    let checked = export_checked_source_template(compilation, export, key, kind, expression, inputs)?;

    push_declaration_template(export, symbol, bray_symbols::SymbolOrdinal::new(0), checked, semantics)
}

pub(super) fn incomplete_type() -> PackageInterfaceExportError {
    panic!(
        "export IncompletePublicDeclarationSemantics contract failed: declaration={:?}",
        SymbolKind::TypeCallableMember,
    )
}

pub(super) fn predicate_definition(
    binder: &CompilationBindingContext<'_>,
    symbol: AnySymbolId,
) -> Result<Option<PredicateDefinitionState>, PackageInterfaceExportError> {
    let Some(predicate) = bray_symbols::PredicateDefinitionSymbolId::try_from_any(symbol) else {
        return Ok(None);
    };

    let semantics = binder
        .compilation()
        .predicate_definition_with_cancellation(predicate, binder.cancellation())
        .map_err(super::super::fact_query_export_error)?;

    if semantics.diagnostics().has_errors() {
        return Err(incomplete(symbol));
    }

    Ok(Some(*semantics.value()))
}
