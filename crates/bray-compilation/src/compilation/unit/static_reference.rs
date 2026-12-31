use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_bound_tree::{BoundExpression, BoundUnit, BoundUnitRoot};
use bray_checker::{NestedCallableEvidence, TypeNormalizer};
use bray_diagnostics::DiagnosticBag;
use bray_source::SourceSpan;
use bray_symbols::{
    GenericConstraintObligationKey, GenericConstraintsQuery, GenericOwnerId, ProofOutcome, StaticInstanceKey,
    StaticReferenceSelection, SymbolQueryRequest,
};

use super::support::unit_contract_failure;
use crate::compilation::binder::binding_query_error;
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    pub(in crate::compilation) fn static_reference_selection(
        &self,
        declaration: bray_symbols::StaticSymbolId,
        substitution: bray_symbols::GenericSubstitutionId,
        cancellation: &CancellationToken,
        binding_context: &crate::compilation::binder::CompilationBindingContext<'_>,
        source: Option<SourceSpan>,
    ) -> Result<(StaticReferenceSelection, DiagnosticBag), FactQueryError> {
        let target = self.requested_target().profile().identity().clone();

        // Equal arguments select the same static, also when they are written in different ways. An argument without a value
        // has its own error where it is written.
        let substitution = TypeNormalizer::new(&CompilationCheckerContext::new(*binding_context), None)
            .normalize_substitution(substitution)
            .map_err(FactQueryError::from)?;

        if !binding_context.semantic_values().substitution_is_concrete(substitution) {
            return Ok((
                StaticReferenceSelection::open(StaticInstanceKey::new(declaration, substitution, target)),
                DiagnosticBag::new(),
            ));
        }

        let diagnostics =
            self.static_instance_diagnostics(declaration, substitution, cancellation, binding_context, source)?;

        Ok((
            StaticReferenceSelection::closed(StaticInstanceKey::new(declaration, substitution, target)),
            diagnostics,
        ))
    }

    /// Returns what keeps a concrete static from existing, such as an unsatisfied constraint.
    pub(in crate::compilation) fn static_instance_diagnostics(
        &self,
        declaration: bray_symbols::StaticSymbolId,
        substitution: bray_symbols::GenericSubstitutionId,
        cancellation: &CancellationToken,
        binding_context: &crate::compilation::binder::CompilationBindingContext<'_>,
        source: Option<SourceSpan>,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let owner =
            GenericOwnerId::try_new(declaration.into()).expect("static declaration retains its generic owner identity");

        let satisfaction = self.generic_constraint_satisfaction_with_cancellation(
            GenericConstraintObligationKey::new(owner, substitution),
            cancellation,
        )?;

        let constraints = binding_context
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        let mut diagnostics = satisfaction.diagnostics().merged(constraints.diagnostics());

        if *satisfaction.value() != ProofOutcome::Proven {
            diagnostics.add(super::reference::static_constraint_diagnostic(source));
        }

        Ok(diagnostics)
    }

    pub(super) fn nested_callable_evidence(
        &self,
        bound: &BoundUnit,
        cancellation: &CancellationToken,
    ) -> Result<Vec<NestedCallableEvidence>, FactQueryError> {
        let mut evidence = Vec::new();

        for (expression, node) in bound.view().expressions_in(bound.root()) {
            let BoundExpression::AnonymousCallable(callable) = node else {
                continue;
            };

            // Each independently demandable nested query owns its cache key.
            let nested_bound = self.bound_unit_with_cancellation(callable.unit().clone(), cancellation)?;

            let BoundUnitRoot::AnonymousCallable { callable: callable_symbol, .. } = nested_bound.value().root() else {
                panic!(
                    "anonymous callable unit {:?} must have an anonymous root, got {:?}",
                    callable.unit(),
                    nested_bound.value().root()
                );
            };

            let nested = self.declared_value_type_templates_with_cancellation(callable.unit().clone(), cancellation)?;

            let callable_type = nested.value().callable_type().ok_or_else(|| {
                unit_contract_failure(
                    callable.unit(),
                    crate::compilation::SemanticQueryViolation::Missing(
                        crate::compilation::SemanticDataKind::CallableSignature,
                    ),
                )
            })?;

            // The outer expression query owns this template after the nested query handle drops.
            evidence.push(NestedCallableEvidence::new(expression, callable_symbol, callable_type.clone()));
        }

        Ok(evidence)
    }
}
