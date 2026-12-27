use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundExpression, BoundExpressionId, BoundReferenceTarget};
use bray_symbols::{CallableSignatureQuery, GenericConstraintsQuery, GenericTypeConstraintsQuery, TypeData, TypeId};

use crate::typing::inference::{ExpressionTypeSession, SessionProgress, element_values, possible_values};
use crate::{
    CallableCandidate, CheckerQueryError, CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView,
    NestedCallableEvidence,
};

use super::converge::call_selection_request;
use super::materialize::{dependency_progress, materialize_call_candidates};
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

        // The own type of a function name or a lambda can still select a candidate that is left out until then, so the
        // other candidates don't decide yet what the arguments become.
        if materialized.is_incomplete
            && call
                .arguments()
                .iter()
                .any(|argument| hides_own_type(request, types, session, argument.expression()))
        {
            continue;
        }

        // While a candidate is left out, only the candidates that accept the arguments say what they expect.
        if !materialized.is_incomplete {
            add_parameter_expectations(request, candidates.iter(), call.arguments(), session);
        }

        let Some(candidates) = viable_candidates(request, types, prepared_call, &prepared.member_targets, candidates)?
        else {
            return Ok(SessionProgress::Cancelled);
        };

        if let Some(callable_type) = common_candidate_type(&candidates) {
            session.add_evidence(call.callee(), callable_type);
        }

        add_parameter_expectations(request, candidates.iter().copied(), call.arguments(), session);

        if candidates.is_empty() && !session.is_final() {
            let stated = stated_arguments(request, types, prepared_call.expression, &materialized.undecided)?;

            for (argument, expected) in stated {
                session.add_expectation(argument, expected);
            }
        }
    }

    Ok(SessionProgress::Complete(()))
}

/// Whether an argument can have a function or a lambda as its value, or in a tuple or an array, whose own type calls can't
/// see yet.
fn hides_own_type<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    session: &ExpressionTypeSession<'_, C>,
    argument: BoundExpressionId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    possible_values(request, types, argument).into_iter().any(|(value, _)| {
        session.hides_own_type(value)
            || element_values(request.view(), value)
                .into_iter()
                .any(|element| hides_own_type(request, types, session, element))
    })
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

/// Expects the type of a parameter from each argument for which all candidates agree on that type.
fn add_parameter_expectations<'candidate, C>(
    request: CheckerUnitView<'_, C>,
    candidates: impl Iterator<Item = &'candidate CallableCandidate>,
    arguments: &[bray_bound_tree::BoundArgument],
    session: &mut ExpressionTypeSession<'_, C>,
) where
    C: CheckerRequestContext + ?Sized,
{
    let parameter_types = candidates
        .map(|candidate| {
            let TypeData::Callable(callable) = request.semantic_values().type_data(candidate.callable_type()) else {
                panic!("the type of a callable candidate must be callable: {candidate:?}");
            };

            let parameters = callable.parameters();

            crate::typing::selection::argument_parameter_indices(arguments, parameters, callable.is_variadic())
                .map(|indices| indices.map(|index| index.map(|index| parameters[index].ty())))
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
