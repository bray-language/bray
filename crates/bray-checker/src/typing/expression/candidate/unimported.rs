use std::collections::BTreeMap;

use bray_bound_tree::{BoundExpressionId, CheckedExpressionTypes, MemberTarget};
use bray_diagnostics::{Diagnostic, DiagnosticBag};
use bray_symbols::{
    CallableSignatureQuery, CheckedConstraintKind, GenericConstraintObligationKey, GenericConstraintsQuery,
    GenericTypeConstraintsQuery, ProofOutcome, SemanticReference, SemanticValueStore, SymbolQueryRequest,
    TraitApplicationId, TypeData, TypeId,
};

use super::constraints::{constrains_implementing_type, constraint_follows};
use super::converge::select_prepared_call;
use super::prepare::PreparedCall;
use super::surrounding::active_generic_constraints;
use crate::diagnostic::expression_span;
use crate::{
    CallableCandidate, CandidateSelection, CheckerOutcome, CheckerQueryError, CheckerQueryResult,
    CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView, unimported_implementation_diagnostic,
};

/// Names an implementation of another package when the call would select one of the candidates with it. Every other
/// trait that the candidate lacks an implementation of also needs one that an import brings in.
///
/// This looks at every implementation of every dependency, so only an error asks for it.
pub(super) fn unimported_implementation_error<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, MemberTarget>,
    unmet: &[CallableCandidate],
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    for candidate in unmet {
        let candidates = std::slice::from_ref(candidate);

        let is_selected = match select_prepared_call(request, types, prepared, member_targets, candidates, true) {
            CheckerOutcome::Complete(selection) => matches!(selection.value(), CandidateSelection::Selected(_)),
            CheckerOutcome::Cancelled => return Err(CheckerQueryError::Cancelled),
            CheckerOutcome::UpstreamFailure(error) => return Err(CheckerQueryError::Upstream(error)),
        };

        if !is_selected {
            continue;
        }

        let Some(LackedConstraints { missing, dependent }) = lacked_constraints(request, candidate)? else {
            continue;
        };

        let unimported =
            request
                .context()
                .unimported_implementation(request.semantic_context(), &missing, &dependent)?;

        if let Some((subject, implementation)) = unimported {
            let span = expression_span(request, prepared.expression);

            return unimported_implementation_diagnostic(request.context(), span, implementation, subject).map(Some);
        }
    }

    Ok(None)
}

/// The constraints that an import could satisfy.
struct LackedConstraints {
    /// The types that lack an implementation of a trait.
    missing: Vec<(TypeId, TraitApplicationId)>,
    /// The constraints on what such an implementation gives.
    dependent: Vec<CheckedConstraintKind>,
}

/// Returns the constraints that a candidate lacks an implementation for, or `None` when another one doesn't hold either.
fn lacked_constraints<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
) -> CheckerQueryResult<Option<LackedConstraints>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(substitution) = candidate.generic_substitution() else {
        return Ok(None);
    };

    let values = request.semantic_values();
    let owner = values.generic_substitution_data(substitution).owner();
    let obligation = GenericConstraintObligationKey::new(owner, substitution);
    let required = request.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))?;

    // The check of the candidate already reported what is wrong with a constraint.
    let mut reported = DiagnosticBag::new();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    let active =
        active_generic_constraints(request.context(), request.semantic_context(), &mut reported, &mut normalizer)?;

    let mut missing = Vec::new();
    let mut dependent = Vec::new();

    for constraint in required.value().constraints() {
        if constrains_implementing_type(values, owner, constraint.kind()) {
            continue;
        }

        let kind = values
            .substitute_value(&constraint.kind(), substitution)
            .expect("a checked constraint belongs to its semantic store");

        if constraint_follows(request.context(), kind, &active, &mut reported)?
            || *request.context().generic_constraint(obligation, constraint.ordinal())?.value() == ProofOutcome::Proven
        {
            continue;
        }

        match normalizer.normalize_constraint_types(kind)? {
            constraint @ CheckedConstraintKind::TypeEquality { left, right }
                if names_open_member(values, left) || names_open_member(values, right) =>
            {
                dependent.push(constraint);
            }
            constraint @ (CheckedConstraintKind::Condition { subject, .. }
            | CheckedConstraintKind::TraitSatisfaction { subject, .. })
                if names_open_member(values, subject) =>
            {
                dependent.push(constraint);
            }
            CheckedConstraintKind::TraitSatisfaction { subject, application } => missing.push((subject, application)),
            _ => return Ok(None),
        }
    }

    Ok(Some(LackedConstraints { missing, dependent }))
}

/// Whether a normalized type names a member of a trait that no implementation gives.
fn names_open_member(values: &SemanticValueStore, ty: TypeId) -> bool {
    let mut pending = vec![SemanticReference::Type(ty)];

    while let Some(reference) = pending.pop() {
        if let SemanticReference::Type(ty) = &reference
            && matches!(values.type_data(*ty), TypeData::TypeValuedMemberProjection { .. })
        {
            return true;
        }

        values.written_references(reference, |reference| pending.push(reference));
    }

    false
}
