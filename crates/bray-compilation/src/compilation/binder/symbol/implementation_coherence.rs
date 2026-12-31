use bray_binder::{BindingQueryContext, BindingQueryError, SymbolQueryProvider};
use bray_checker::TypeNormalizer;
use bray_diagnostics::{
    Diagnostic, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote, DiagnosticNoteKind,
    DiagnosticResult, SeverityKind,
};
use bray_symbols::{
    ImplementationCoherenceKey, ImplementationCoherenceQuery, ImplementationSubjectQuery, ImplementationSymbolId,
    ImplementedTraitApplicationQuery, SymbolQueryContract, SymbolQueryRequest, TraitSymbolId,
};
use bray_syntax::{SourceSyntaxNode, TraitApplicationSyntax};

use super::super::context::CompilationBindingContext;
use super::binding::CompilationSymbolQueryEvaluator;
use super::cache::CompilationSymbolSemantics;
use super::environment::type_binder;
use super::surface::declaration_child;
use crate::compilation::binder::{BindingQueryResult, symbol_query_contract_binding_error as query_contract};
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::trait_refinement::refined_trait_application;
use crate::compilation::{SemanticDataKind, SemanticQueryViolation};
use crate::fact::{FactQueryError, SymbolQueryCache};

impl CompilationSymbolQueryEvaluator<ImplementationCoherenceQuery> for CompilationSymbolSemantics {
    fn cache(&self) -> &SymbolQueryCache<ImplementationCoherenceQuery> {
        &self.implementation_coherence
    }

    fn bind(
        &self,
        context: &CompilationBindingContext<'_>,
        request: SymbolQueryRequest<ImplementationCoherenceQuery>,
    ) -> BindingQueryResult<DiagnosticResult<ImplementationCoherenceKey>> {
        let owner = request.owner();

        if let Some(address) = context.imported_semantic_address(owner.into_any())? {
            let imported = super::imported::imported_implementation(context, address)?;

            return Ok(imported.map(|implementation| {
                ImplementationCoherenceKey::new(implementation.subject().ty(), implementation.trait_application())
            }));
        }

        let subject = context.resolve_symbol_query(SymbolQueryRequest::<ImplementationSubjectQuery>::new(owner))?;

        let trait_application =
            context.resolve_symbol_query(SymbolQueryRequest::<ImplementedTraitApplicationQuery>::new(owner))?;

        let checked = context
            .compilation()
            .checked_constant_terms_for_occurrences(
                subject.value().ty().constant_expressions().into_iter().chain(
                    trait_application
                        .value()
                        .iter()
                        .flat_map(|application| application.constant_expressions()),
                ),
                context.cancellation(),
            )
            .map_err(BindingQueryError::Upstream)?;

        let mut diagnostics = subject
            .diagnostics()
            .merged(trait_application.diagnostics())
            .merged(checked.diagnostics());

        let subject = bray_checker::resolve_type_expression_template(
            context.semantic_values(),
            subject.value().ty(),
            checked.value(),
        )
        .ok_or_else(|| {
            query_contract(
                owner.into_any(),
                ImplementationCoherenceQuery::KIND,
                SemanticQueryViolation::Missing(SemanticDataKind::Type),
            )
        })?;

        let trait_application = match trait_application.value() {
            Some(application) => {
                let application = bray_checker::resolve_trait_application_template(
                    context.semantic_values(),
                    application,
                    checked.value(),
                )
                .expect("checked implementation retains its trait application");

                let checker = CompilationCheckerContext::new(*context);

                // Finding the values of type members needs the headers of all implementations.
                let mut normalizer = TypeNormalizer::new(&checker, None).keeping_type_members();

                let application = normalizer
                    .normalize_trait_application(application)
                    .map_err(|error| BindingQueryError::Upstream(FactQueryError::from(error)))?;

                diagnostics.extend(normalizer.take_diagnostics());

                Some(application)
            }
            None => None,
        };

        // Nothing implements a refinement or the copy contract. Without its trait the implementation takes no part in
        // selection.
        let problem = trait_application
            .map(|application| {
                let definition = context.semantic_values().trait_application_data(application).definition();

                unimplementable_trait(context, definition)
            })
            .transpose()?
            .flatten();

        let trait_application = match problem {
            Some(UnimplementableTrait { kind, label, note }) => {
                let syntax = declaration_child::<TraitApplicationSyntax>(context, owner.into_any())?;

                let source = SourceSyntaxNode::source(&syntax).span(syntax.range());

                diagnostics.add(
                    Diagnostic::new(kind, SeverityKind::Error)
                        .with_primary_span(source)
                        .with_label(DiagnosticLabel::primary(label, source))
                        .with_note(DiagnosticNote::new(note)),
                );

                None
            }
            None => trait_application,
        };

        Ok(DiagnosticResult::new(
            ImplementationCoherenceKey::new(subject, trait_application),
            diagnostics,
        ))
    }
}

/// Why no implementation can name a trait.
struct UnimplementableTrait {
    kind: DiagnosticKind,
    label: DiagnosticLabelKind,
    note: DiagnosticNoteKind,
}

fn unimplementable_trait(
    context: &CompilationBindingContext<'_>,
    definition: TraitSymbolId,
) -> BindingQueryResult<Option<UnimplementableTrait>> {
    if refined_trait_application(context, definition)?.is_some() {
        return Ok(Some(UnimplementableTrait {
            kind: DiagnosticKind::CheckingRefinementImplemented,
            label: DiagnosticLabelKind::NamedRefinement,
            note: DiagnosticNoteKind::ImplementRefinedTrait,
        }));
    }

    let is_copy_contract = context
        .compilation()
        .is_copyable_trait(definition)
        .map_err(BindingQueryError::Upstream)?;

    Ok(is_copy_contract.then_some(UnimplementableTrait {
        kind: DiagnosticKind::CheckingCopyContractImplemented,
        label: DiagnosticLabelKind::CopyContractFromParts,
        note: DiagnosticNoteKind::DeclareCopyableParts,
    }))
}

/// Returns the trait of an implementation of this package, or nothing when [`ImplementationCoherenceQuery`] reports that
/// it has none.
///
/// The rest of the header stays unread. The contract of a callable type in it can need the implementations of other
/// traits, and this answer finds those.
pub(in crate::compilation) fn implemented_source_trait(
    context: &CompilationBindingContext<'_>,
    implementation: ImplementationSymbolId,
) -> BindingQueryResult<Option<TraitSymbolId>> {
    if matches!(implementation, ImplementationSymbolId::Inherent(_)) {
        return Ok(None);
    }

    let symbol = implementation.into_any();
    let syntax = declaration_child::<TraitApplicationSyntax>(context, symbol)?;

    let definition = type_binder(context, symbol)?.bind_trait_of_application(&syntax)?.into_parts().0;

    let Some(definition) = definition else {
        return Ok(None);
    };

    Ok(unimplementable_trait(context, definition)?.is_none().then_some(definition))
}
