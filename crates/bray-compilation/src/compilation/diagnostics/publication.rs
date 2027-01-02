use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_declarations::DeclarationRecord;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    AnyConstantDefinitionId, AnySymbolId, ConstantInstanceKey, ModuleSurfaceQuery, SymbolOrigin, SymbolQueryRequest,
};

use super::per_source::SourceCheckPart;
use crate::compilation::Compilation;
use crate::compilation::substitution::empty_substitution;
use crate::fact::{
    CancellationToken, CompilationFactKey, DiagnosticPublicationOrder, FactQueryError, OrderedDiagnosticCollection,
    publish_diagnostics,
};

impl Compilation {
    /// Returns diagnostics produced by binding and semantic analysis of this package.
    pub fn semantic_diagnostics(&self) -> &DiagnosticBag {
        crate::compilation::boundary::expect_uncancelled_query(
            "semantic_diagnostics",
            self.semantic_diagnostics_with_cancellation(&self.state.cancellation),
        )
    }

    pub(in crate::compilation) fn semantic_diagnostics_with_cancellation(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<&DiagnosticBag, FactQueryError> {
        self.query_with_cancellation(
            CompilationFactKey::SemanticDiagnostics,
            &self.state.semantic_diagnostics,
            cancellation,
            |cancellation| self.compute_semantic_diagnostics(cancellation),
        )
    }

    /// Returns diagnostics for the current whole-package check request.
    pub fn check_diagnostics(&self) -> &DiagnosticBag {
        crate::compilation::boundary::expect_uncancelled_query(
            "check_diagnostics",
            self.check_diagnostics_with_cancellation(&self.state.cancellation),
        )
    }

    pub(in crate::compilation) fn check_diagnostics_with_cancellation(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<&DiagnosticBag, FactQueryError> {
        self.query_with_cancellation(
            CompilationFactKey::CheckDiagnostics,
            &self.state.check_diagnostics,
            cancellation,
            |cancellation| self.compute_check_diagnostics(cancellation),
        )
    }

    fn compute_check_diagnostics(&self, cancellation: &CancellationToken) -> Result<DiagnosticBag, FactQueryError> {
        let diagnostics = self.state.fact_runtime.map_indexed(4, |index| {
            cancellation.check()?;

            let diagnostics = match index {
                0 => self.source_diagnostics(),
                1 => self.syntax_tree_result().diagnostics(),
                2 => self.imported_diagnostics(),
                3 => self.semantic_diagnostics_with_cancellation(cancellation)?,
                _ => unreachable!("scheduled diagnostic index must be in range"),
            };

            cancellation.check()?;

            Ok::<_, FactQueryError>(diagnostics)
        })?;

        let diagnostics = diagnostics.into_iter().collect::<Result<Vec<_>, _>>()?;

        Ok(publish_diagnostics(
            self.state.fact_runtime.profile(),
            ordered_diagnostic_collections(diagnostics),
        ))
    }

    /// Reports whether the package sources can be bound and semantically analyzed.
    ///
    /// Recovered nameless parameters cannot form complete callable signatures, and any unit can
    /// depend on those signatures. Other syntax recovery still binds into recovered units.
    pub(in crate::compilation) fn admits_semantic_analysis(&self) -> bool {
        !self.source_diagnostics().has_errors() && !self.has_incomplete_callable_parameters()
    }

    fn has_incomplete_callable_parameters(&self) -> bool {
        if !self.syntax_tree_result().diagnostics().has_errors() {
            return false;
        }

        // The parser reports a missing name, so only the sources with errors can lack one.
        self.sources()
            .iter()
            .filter_map(|source| self.source_unit_syntax(source.source_id()))
            .filter(|syntax| syntax.diagnostics().has_errors())
            .any(|syntax| has_nameless_parameter(syntax.source_unit()))
    }

    fn compute_semantic_diagnostics(&self, cancellation: &CancellationToken) -> Result<DiagnosticBag, FactQueryError> {
        if !self.admits_semantic_analysis() {
            return Ok(DiagnosticBag::new());
        }

        // A condition that depends on itself can't be checked, so its report is the only one.
        let recursive = self.recursive_conditions(cancellation)?;

        if !recursive.is_empty() {
            return Ok(recursive);
        }

        let source_graph = self.product_source_graph()?;

        self.evaluate_definitions_in_order(source_graph.declarations().declarations(), cancellation)?;

        // Neither needs the result of the other, and both take a similar time in a small package.
        let checked = self.state.fact_runtime.map_indexed(2, |index| match index {
            0 => self.check_sources(SourceCheckPart::Declarations, cancellation),
            _ => self.implementation_coherence_diagnostics(cancellation).map(|_| Vec::new()),
        })?;

        let sources = checked
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .map(|(_, diagnostics)| diagnostics)
            .collect::<Vec<_>>();

        let coherence = self.implementation_coherence_diagnostics(cancellation)?;

        // None of these needs the result of another, and each does a part of its work on one thread.
        let package = self.state.fact_runtime.map_indexed(4, |index| match index {
            0 => self.execution_guarantee_diagnostics(),
            1 => self.callable_overload_diagnostics(cancellation),
            2 => self.foreign_callable_diagnostics(cancellation),
            3 => self
                .product_semantics_with_cancellation(cancellation)
                .map(DiagnosticResult::diagnostics),
            _ => unreachable!("scheduled diagnostic index must be in range"),
        })?;

        let package = package.into_iter().collect::<Result<Vec<_>, _>>()?;
        let surfaces = self.module_surface_diagnostics(cancellation)?;

        let mut bags = [source_graph.diagnostics()]
            .into_iter()
            .chain(&surfaces)
            .chain(sources.iter())
            .chain([coherence])
            .chain(package)
            .collect::<Vec<_>>();

        let has_errors =
            self.syntax_tree_result().diagnostics().has_errors() || bags.iter().any(|bag| bag.has_errors());

        let trusted_modules = self.trusted_module_diagnostics(has_errors, cancellation)?;

        bags.push(&trusted_modules);

        // Incomplete binding must not turn absent reference data into warnings about unused imports.
        let has_errors = has_errors || trusted_modules.has_errors();

        let unused_usings = if has_errors {
            DiagnosticBag::new()
        } else {
            self.unused_using_diagnostics(cancellation)?
        };

        let unneeded = self.check_sources(SourceCheckPart::UnneededCode, cancellation)?;

        bags.push(&unused_usings);
        bags.extend(unneeded.iter().map(|(_, diagnostics)| diagnostics));

        let collections = ordered_diagnostic_collections(bags);
        let diagnostics = publish_diagnostics(self.state.fact_runtime.profile(), collections);

        self.explain_unresolved_names(diagnostics, cancellation)
    }

    fn module_surface_diagnostics(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiagnosticBag>, FactQueryError> {
        let binder = self.binding_context(cancellation)?;

        self.symbol_graph()?
            .modules()
            .iter()
            .filter(|module| module.origin() == SymbolOrigin::Source)
            .map(|module| {
                let surface = binder
                    .resolve_symbol_query(SymbolQueryRequest::<ModuleSurfaceQuery>::new(module.id()))
                    .map_err(crate::compilation::binder::binding_query_error)?;

                // Publication owns the bag after the surface is released.
                Ok(surface.diagnostics().clone())
            })
            .collect()
    }

    /// Evaluates those of the declared definitions that can lead back to themselves, in source order.
    ///
    /// The reference that closes a cycle gets the error, so it depends on the definition that is evaluated first. This
    /// runs before several threads ask for definitions. A constant of a generic type or a trait has no value of its own,
    /// so its cycles are found where its type is used.
    pub(in crate::compilation) fn evaluate_definitions_in_order(
        &self,
        declarations: &[DeclarationRecord],
        cancellation: &CancellationToken,
    ) -> Result<(), FactQueryError> {
        let binder = self.binding_context(cancellation)?;
        let symbols = self.symbol_graph()?;

        for declaration in declarations {
            cancellation.check()?;

            let Some(symbol) = symbols.symbol_for_declaration(declaration.id()) else {
                continue;
            };

            if let AnySymbolId::CallableContract(_)
            | AnySymbolId::InherentTypeMember(_)
            | AnySymbolId::TraitTypeFulfillment(_) = symbol
            {
                binder
                    .type_definition_value(symbol)
                    .map_err(crate::compilation::binder::binding_query_error)?;
            }

            if let Some(definition) = AnyConstantDefinitionId::try_from_any(symbol)
                && self.constant_can_evaluate_without_context(definition)?
            {
                let substitution = empty_substitution(self.semantic_value_store()?, symbol)?;
                let instance = ConstantInstanceKey::new(definition, substitution, None);

                self.constant_instance_with_cancellation(instance, cancellation)?;
            }
        }

        Ok(())
    }

    /// Checks declarations on all threads and returns the results in the order of the declarations.
    pub(in crate::compilation) fn check_each<T: Sync, R: Send>(
        &self,
        declarations: &[T],
        cancellation: &CancellationToken,
        check: impl Fn(&T) -> Result<R, FactQueryError> + Send + Sync,
    ) -> Result<Vec<R>, FactQueryError> {
        self.state
            .fact_runtime
            .map_indexed(declarations.len(), |index| {
                cancellation.check()?;

                check(&declarations[index])
            })?
            .into_iter()
            .collect()
    }
}

/// Reports whether recovery left a parameter of a callable or predicate without its name.
fn has_nameless_parameter(source_unit: &bray_syntax::SourceUnitSyntax) -> bool {
    let mut nameless = false;

    bray_syntax::walk_source_unit(source_unit, |event| {
        if let bray_syntax::SyntaxWalkEvent::EnterNode(node) = event {
            nameless = node
                .cast::<bray_syntax::ParameterSyntax>()
                .is_some_and(|parameter| parameter.identifier_token().is_missing())
                || node
                    .cast::<bray_syntax::PredicateParameterSyntax>()
                    .is_some_and(|parameter| parameter.identifier_token().is_missing());
        }

        if nameless {
            bray_syntax::SyntaxWalkControl::Stop
        } else {
            bray_syntax::SyntaxWalkControl::Continue
        }
    });

    nameless
}

pub(super) fn ordered_diagnostic_collections<'diagnostic>(
    diagnostics: impl IntoIterator<Item = &'diagnostic DiagnosticBag>,
) -> Vec<OrderedDiagnosticCollection> {
    diagnostics
        .into_iter()
        .enumerate()
        .map(|(ordinal, diagnostics)| {
            OrderedDiagnosticCollection::new(DiagnosticPublicationOrder::new(ordinal), diagnostics)
        })
        .collect()
}
