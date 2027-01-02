use bray_bound_tree::{AnyBoundNodeId, BoundExpressionId, BoundWalkEvent, CheckedExpressionTypes};
use hashbrown::{HashMap, HashSet};

use super::prepare::PreparedCall;
use crate::typing::inference::ExpressionTypeSession;
use crate::{CheckerRequestContext, CheckerUnitView};

/// The calls that still have work to do while the types of a unit converge.
///
/// What a call says about types depends only on the types of the expressions in it and on whether it is final. So a round
/// leaves out the calls for which nothing of that changed since they had their turn.
pub(super) struct CallRounds {
    /// The innermost expression around each expression, also where a block lies between them.
    containers: HashMap<BoundExpressionId, BoundExpressionId>,
    /// The types that the last round started with.
    types: Option<CheckedExpressionTypes>,
    /// Whether each call was final when the last round started.
    finals: Vec<bool>,
    /// Whether each call still has to say what it expects of its arguments.
    pub(super) expecting: Vec<bool>,
    /// Whether each call still has to select its candidate.
    pub(super) selecting: Vec<bool>,
}

impl CallRounds {
    pub(super) fn new<C>(request: CheckerUnitView<'_, C>, calls: usize) -> Self
    where
        C: CheckerRequestContext + ?Sized,
    {
        let mut containers = HashMap::new();
        let mut open = Vec::new();

        // Only a call needs to know what it contains, and the checks of many statements have none.
        for event in (calls > 0).then(|| request.walk()).into_iter().flatten() {
            match event {
                BoundWalkEvent::Enter(AnyBoundNodeId::Expression(expression)) => {
                    if let Some(container) = open.last() {
                        containers.insert(expression, *container);
                    }

                    open.push(expression);
                }
                BoundWalkEvent::Exit(AnyBoundNodeId::Expression(_)) => {
                    open.pop();
                }
                BoundWalkEvent::Enter(_) | BoundWalkEvent::Exit(_) => {}
            }
        }

        Self {
            containers,
            types: None,
            finals: vec![false; calls],
            expecting: vec![true; calls],
            selecting: vec![true; calls],
        }
    }

    /// Starts a round with new types.
    pub(super) fn start<C>(
        &mut self,
        types: &CheckedExpressionTypes,
        calls: &[&PreparedCall],
        session: &ExpressionTypeSession<'_, C>,
    ) where
        C: CheckerRequestContext + ?Sized,
    {
        if calls.is_empty() {
            return;
        }

        let last = self.types.replace(types.clone());
        let changed = last.map(|last| self.changed_expressions(&last, types));

        for (index, call) in calls.iter().enumerate() {
            let is_final = session.is_final(call.expression);

            let has_changed = std::mem::replace(&mut self.finals[index], is_final) != is_final
                || changed.as_ref().is_none_or(|changed| changed.contains(&call.expression));

            self.expecting[index] |= has_changed;
            self.selecting[index] |= has_changed;
        }
    }

    /// Returns the calls with work to do, which they have done after this.
    pub(super) fn take<'calls, 'prepared>(
        pending: &'calls mut [bool],
        calls: &'calls [&'prepared PreparedCall],
    ) -> impl Iterator<Item = &'prepared PreparedCall> {
        pending
            .iter_mut()
            .zip(calls)
            .filter_map(|(is_pending, call)| std::mem::take(is_pending).then_some(*call))
    }

    /// Returns the expressions with another type than before, and those that contain one.
    fn changed_expressions(
        &self,
        before: &CheckedExpressionTypes,
        types: &CheckedExpressionTypes,
    ) -> HashSet<BoundExpressionId> {
        let entries = types.entries().map(|entry| entry.expression()).filter(|expression| {
            before.expression(*expression) != types.expression(*expression)
                || before.given_value(*expression) != types.given_value(*expression)
                || before.takes_callable_type(*expression) != types.takes_callable_type(*expression)
        });

        let mut changed = HashSet::new();

        for expression in entries {
            let mut next = Some(expression);

            while let Some(expression) = next.filter(|expression| changed.insert(*expression)) {
                next = self.containers.get(&expression).copied();
            }
        }

        changed
    }
}
