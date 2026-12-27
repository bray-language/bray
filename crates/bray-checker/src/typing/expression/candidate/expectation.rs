use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundExpression, BoundExpressionId, BoundReferenceTarget};
use bray_symbols::{CallableSignatureQuery, GenericConstraintsQuery, GenericTypeConstraintsQuery, TypeData, TypeId};

use crate::typing::inference::{ExpressionTypeSession, SessionProgress};
use crate::{
    CallableCandidate, CheckerQueryError, CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView,
    NestedCallableEvidence,
};

use super::converge::call_selection_request;
use super::materialize::{dependency_progress, materialize_call_candidates, takes_arguments};
use super::prepare::{PreparedCall, SelectedExpressions};
use super::stated::stated_arguments;

pub(super) fn defer_callable_selection<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    deferred: &mut BTreeSet<BoundExpressionId>,
) -> Result<SessionProgress<()>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let callee = match request.view().expression(expression) {
        Some(BoundExpression::Call(call)) => call.callee(),
        Some(BoundExpression::ErrorCall(call)) => call.callee(),
        _ => panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in defer_callable_selection"
        ),
    };

    deferred.insert(expression);

    defer_expression_tree(request, callee, deferred)
}

pub(super) fn nested_callable_target<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    nested_callables: &[NestedCallableEvidence],
    initializers: &BTreeMap<bray_symbols::LocalBindingSymbolId, BoundExpressionId>,
) -> Result<
    Option<(bray_symbols::AnonymousCallableSymbolId, bray_bound_tree::BoundUnitKey)>,
    CheckerQueryError<C::UpstreamError>,
>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(expression) else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in nested_callable_target"
        );
    };

    let mut callee = call.callee();

    while let Some(BoundExpression::Name(name)) = request.view().expression(callee) {
        let BoundReferenceTarget::Local(bray_symbols::AnyLocalSymbolId::Binding(binding)) = name.target() else {
            return Ok(None);
        };

        let Some(initializer) = initializers.get(&binding) else {
            return Ok(None);
        };

        callee = *initializer;
    }

    let Some(BoundExpression::AnonymousCallable(anonymous)) = request.view().expression(callee) else {
        return Ok(None);
    };

    let mut matching = nested_callables.iter().filter(|evidence| evidence.expression() == callee);

    let Some(evidence) = matching.next() else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in nested_callable_target"
        );
    };

    if matching.next().is_some() {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in nested_callable_target"
        );
    }

    Ok(Some((evidence.callable(), anonymous.unit().clone())))
}

fn defer_expression_tree<C>(
    request: CheckerUnitView<'_, C>,
    root: BoundExpressionId,
    deferred: &mut BTreeSet<BoundExpressionId>,
) -> Result<SessionProgress<()>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut pending = vec![root];

    while let Some(expression) = pending.pop() {
        if request.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        if !deferred.insert(expression) {
            continue;
        }

        let Some(bound) = request.view().expression(expression) else {
            panic!(
                "Semantic-selection inputs do not describe the requested bound unit or operation category. in defer_expression_tree"
            );
        };

        pending.extend(bound.child_expressions());
    }

    Ok(SessionProgress::Complete(()))
}

pub(super) fn add_candidate_expectations<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &SelectedExpressions<'_>,
    session: &mut ExpressionTypeSession<'_, C>,
) -> Result<SessionProgress<()>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    for prepared_call in &prepared.calls {
        if request.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        let materialized = match dependency_progress(materialize_call_candidates(
            request,
            types,
            prepared_call,
            &prepared.member_targets,
            session.is_final(),
        ))? {
            SessionProgress::Complete(materialized) => materialized,
            SessionProgress::Cancelled => return Ok(SessionProgress::Cancelled),
        };

        let Some(materialized) = materialized else {
            continue;
        };

        let candidates = &materialized.candidates;

        let Some(BoundExpression::Call(call)) = request.view().expression(prepared_call.expression) else {
            panic!(
                "Semantic-selection inputs do not describe the requested bound unit or operation category. in add_candidate_expectations"
            );
        };

        // While a candidate is left out, only the candidates that accept the arguments say what they expect. One with other
        // parameters is never selected, so it says nothing about them.
        if !materialized.is_incomplete {
            let is_overloaded = candidates.len() + materialized.unfit.len() > 1;

            let fitting = candidates
                .iter()
                .filter(|candidate| takes_arguments(request, candidate, call.arguments(), is_overloaded))
                .map(|candidate| (candidate, false));

            add_parameter_expectations(request, fitting, call.arguments(), session);
        }

        let Some(candidates) = viable_candidates(request, types, prepared_call, &prepared.member_targets, candidates)?
        else {
            return Ok(SessionProgress::Cancelled);
        };

        // A candidate that waits can still be selected until types are final, so nothing is decided without it.
        let waiting = if session.is_final() {
            &[]
        } else {
            materialized.undecided.as_slice()
        };

        if waiting.is_empty()
            && let Some(callable_type) = common_candidate_type(&candidates)
        {
            session.add_evidence(call.callee(), callable_type);
        }

        let viable = candidates.iter().map(|candidate| (*candidate, false));
        let waiting = waiting.iter().map(|(candidate, _)| (candidate, true));

        add_parameter_expectations(request, viable.chain(waiting), call.arguments(), session);

        if candidates.is_empty() && !session.is_final() {
            let stated = stated_arguments(request, types, prepared_call.expression, &materialized.undecided)?;

            for (argument, expected) in stated {
                session.add_expectation(argument, expected);
            }
        }
    }

    Ok(SessionProgress::Complete(()))
}

fn viable_candidates<'candidate, C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, bray_bound_tree::MemberTarget>,
    candidates: &'candidate [CallableCandidate],
) -> Result<Option<Vec<&'candidate CallableCandidate>>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let input = match call_selection_request(request, types, prepared, member_targets, candidates, false) {
        Ok(input) => input,
        Err(CheckerQueryError::Cancelled) => return Ok(None),
        Err(CheckerQueryError::Upstream(error)) => {
            return Err(CheckerQueryError::Upstream(error));
        }
    };

    let indices = crate::typing::selection::viable_candidate_indices(request, types, &input, candidates)?;

    Ok(indices.map(|indices| indices.into_iter().map(|index| &candidates[index]).collect()))
}

fn common_candidate_type(candidates: &[&CallableCandidate]) -> Option<TypeId> {
    common_candidate_value(candidates, |candidate| Some(candidate.callable_type()))
}

/// Expects the type of a parameter from each argument for which all candidates agree on that type. A candidate with open
/// generic arguments, which has `true` next to it, agrees only on types that don't depend on them.
fn add_parameter_expectations<'candidate, C>(
    request: CheckerUnitView<'_, C>,
    candidates: impl Iterator<Item = (&'candidate CallableCandidate, bool)>,
    arguments: &[bray_bound_tree::BoundArgument],
    session: &mut ExpressionTypeSession<'_, C>,
) where
    C: CheckerRequestContext + ?Sized,
{
    let values = request.semantic_values();

    let parameter_types = candidates
        .map(|(candidate, is_open)| {
            let TypeData::Callable(callable) = values.type_data(candidate.callable_type()) else {
                panic!("the type of a callable candidate must be callable: {candidate:?}");
            };

            let parameters = callable.parameters();

            crate::typing::selection::argument_parameter_indices(arguments, parameters, callable.is_variadic()).map(
                move |indices| {
                    indices.map(move |index| {
                        index
                            .map(|index| parameters[index].ty())
                            .filter(|ty| !is_open || values.type_is_concrete(*ty))
                    })
                },
            )
        })
        .collect::<Result<Vec<_>, _>>();

    // rust-style: allow(discarded-failure-cause, reason = "the selection of the call reports an argument without a parameter")
    let Ok(mut parameter_types) = parameter_types else {
        return;
    };

    for argument in arguments {
        let types = parameter_types
            .iter_mut()
            .map(|types| types.next().expect("each argument has an entry"));

        if let Some(expected) = common_value(types) {
            session.add_expectation(argument.expression(), expected);
        }
    }
}

fn common_candidate_value<T: Copy + Eq>(
    candidates: &[&CallableCandidate],
    value: impl FnMut(&CallableCandidate) -> Option<T>,
) -> Option<T> {
    common_value(candidates.iter().copied().map(value))
}

fn common_value<T: Copy + Eq>(values: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    values
        .into_iter()
        .reduce(|common, value| {
            if value == common {
                common
            } else {
                None
            }
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::common_value;

    #[test]
    fn common_candidate_expectations_require_structural_agreement() {
        assert_eq!(common_value([Some(7_u8), Some(7)]), Some(7));
        assert_eq!(common_value([Some(1_u8), Some(2)]), None);
        assert_eq!(common_value([Some(1_u8), None]), None);
    }
}
