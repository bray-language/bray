use std::collections::BTreeSet;

use bray_bound_tree::{AnyBoundNodeId, BoundExpression, BoundExpressionId, BoundWalkEvent};

use super::values::has_type_by_itself;
use crate::{CheckerRequestContext, CheckerUnitView};

/// The expressions in one call whose type is still open.
struct OpenCall {
    expression: BoundExpressionId,
    contents: Vec<BoundExpressionId>,
    takes_default: bool,
    contains_selected_call: bool,
}

/// Returns the expressions in the innermost open calls that contain an expression without a type of its own.
///
/// The arguments of such a call can decide its result type, and the result type can decide the types of the
/// expressions around the call. So these expressions take their default types before the ones around the call do.
pub(super) fn innermost_open_call_contents<C>(
    request: CheckerUnitView<'_, C>,
    root: AnyBoundNodeId,
    open_calls: &BTreeSet<BoundExpressionId>,
    defaults: &BTreeSet<BoundExpressionId>,
) -> BTreeSet<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut calls: Vec<OpenCall> = Vec::new();
    let mut selected = BTreeSet::new();

    for event in request.view().walk(root) {
        match event {
            BoundWalkEvent::Enter(AnyBoundNodeId::Expression(expression)) => {
                if let Some(call) = calls.last_mut() {
                    call.contents.push(expression);
                    call.takes_default |= defaults.contains(&expression);
                }

                if open_calls.contains(&expression) {
                    calls.push(OpenCall {
                        expression,
                        contents: Vec::new(),
                        takes_default: false,
                        contains_selected_call: false,
                    });
                }
            }
            BoundWalkEvent::Exit(AnyBoundNodeId::Expression(expression)) => {
                if let Some(call) = calls.pop_if(|call| call.expression == expression) {
                    let is_selected = call.takes_default && !call.contains_selected_call;

                    if is_selected {
                        selected.extend(call.contents);
                    }

                    if let Some(outer) = calls.last_mut() {
                        outer.contains_selected_call |= is_selected || call.contains_selected_call;
                    }
                }
            }
            BoundWalkEvent::Enter(_) | BoundWalkEvent::Exit(_) => {}
        }
    }

    selected
}

/// Returns the open calls whose arguments all have the types that they have by themselves, or none by themselves. Such a
/// call waits for nothing, so its result can decide the types of the literals around it.
pub(super) fn open_calls_with_known_arguments<C>(
    request: CheckerUnitView<'_, C>,
    open_calls: &BTreeSet<BoundExpressionId>,
    mut is_known: impl FnMut(BoundExpressionId) -> bool,
) -> Vec<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    open_calls
        .iter()
        .copied()
        .filter(|call| {
            let Some(BoundExpression::Call(call)) = request.view().expression(*call) else {
                panic!("an open call must be a call: {call:?}");
            };

            call.arguments().iter().all(|argument| {
                let argument = argument.expression();

                request
                    .view()
                    .expressions_in(argument)
                    .map(|(expression, _)| expression)
                    .chain([argument])
                    .all(|expression| is_known(expression) || !has_type_by_itself(request, expression))
            })
        })
        .collect()
}

/// Returns the calls that contain no open call. Nothing inside such a call gets a type from another call any more.
pub(super) fn calls_without_open_call<C>(
    request: CheckerUnitView<'_, C>,
    root: AnyBoundNodeId,
    open_calls: &BTreeSet<BoundExpressionId>,
) -> Vec<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut calls: Vec<(BoundExpressionId, bool)> = Vec::new();
    let mut selected = Vec::new();

    for event in request.view().walk(root) {
        match event {
            BoundWalkEvent::Enter(AnyBoundNodeId::Expression(expression))
                if matches!(request.view().expression(expression), Some(BoundExpression::Call(_))) =>
            {
                calls.push((expression, false));
            }
            BoundWalkEvent::Exit(AnyBoundNodeId::Expression(expression)) => {
                let Some((call, contains_open)) = calls.pop_if(|(call, _)| *call == expression) else {
                    continue;
                };

                if !contains_open {
                    selected.push(call);
                }

                if let Some((_, outer_contains_open)) = calls.last_mut() {
                    *outer_contains_open |= contains_open || open_calls.contains(&call);
                }
            }
            BoundWalkEvent::Enter(_) | BoundWalkEvent::Exit(_) => {}
        }
    }

    selected
}
