use crate::{AnyBoundNodeId, BoundUnitView};

/// Controls deterministic traversal after one bound-tree event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoundWalkControl {
    /// Visit the current node's children in source-semantic order.
    Continue,
    /// Do not visit the current node's children.
    SkipChildren,
    /// Stop traversal immediately.
    Stop,
}

/// One enter or exit event in deterministic bound-tree traversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoundWalkEvent {
    /// Traversal entered a node before its children.
    Enter(AnyBoundNodeId),
    /// Traversal exited a node after its children or after explicitly skipping them.
    Exit(AnyBoundNodeId),
}

/// The reason a bound-tree traversal finished.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BoundWalkOutcome {
    /// The root and all selected descendants were visited.
    Completed,
    /// The visitor stopped traversal explicitly.
    Stopped,
    /// The root or a committed relationship did not resolve in this tree.
    MissingNode(AnyBoundNodeId),
}

enum PendingEvent {
    Enter(AnyBoundNodeId),
    Exit(AnyBoundNodeId),
}

/// Walks one bound-unit view in deterministic source-semantic order.
///
/// Node relationships are resolved through the supplied read-only view.
pub fn walk_bound_unit_view(
    view: BoundUnitView<'_>,
    root: impl Into<AnyBoundNodeId>,
    mut visitor: impl FnMut(BoundWalkEvent) -> BoundWalkControl,
) -> BoundWalkOutcome {
    let mut pending = vec![PendingEvent::Enter(root.into())];

    while let Some(event) = pending.pop() {
        match event {
            PendingEvent::Enter(node) => {
                if !contains(view, node) {
                    return BoundWalkOutcome::MissingNode(node);
                }

                match visitor(BoundWalkEvent::Enter(node)) {
                    BoundWalkControl::Continue => {
                        pending.push(PendingEvent::Exit(node));
                        push_children(view, node, &mut pending);
                    }
                    BoundWalkControl::SkipChildren => {
                        if visitor(BoundWalkEvent::Exit(node)) == BoundWalkControl::Stop {
                            return BoundWalkOutcome::Stopped;
                        }
                    }
                    BoundWalkControl::Stop => return BoundWalkOutcome::Stopped,
                }
            }
            PendingEvent::Exit(node) => {
                if visitor(BoundWalkEvent::Exit(node)) == BoundWalkControl::Stop {
                    return BoundWalkOutcome::Stopped;
                }
            }
        }
    }

    BoundWalkOutcome::Completed
}

fn contains(view: BoundUnitView<'_>, node: AnyBoundNodeId) -> bool {
    match node {
        AnyBoundNodeId::Expression(id) => view.expression(id).is_some(),
        AnyBoundNodeId::Pattern(id) => view.pattern(id).is_some(),
        AnyBoundNodeId::Block(id) => view.block(id).is_some(),
        AnyBoundNodeId::CallableBody(id) => view.callable_body(id).is_some(),
    }
}

fn push_children(view: BoundUnitView<'_>, node: AnyBoundNodeId, pending: &mut Vec<PendingEvent>) {
    match node {
        AnyBoundNodeId::Expression(id) => {
            if let Some(expression) = view.expression(id) {
                pending.extend(expression.child_blocks().rev().map(|block| PendingEvent::Enter(block.into())));

                pending.extend(
                    expression
                        .child_patterns()
                        .rev()
                        .map(|pattern| PendingEvent::Enter(pattern.into())),
                );

                pending.extend(
                    expression
                        .child_expressions()
                        .rev()
                        .map(|expression| PendingEvent::Enter(expression.into())),
                );
            }
        }
        AnyBoundNodeId::Pattern(id) => {
            if let Some(pattern) = view.pattern(id) {
                pending.extend(
                    pattern
                        .children()
                        .iter()
                        .rev()
                        .map(|pattern| PendingEvent::Enter((*pattern).into())),
                );
            }
        }
        AnyBoundNodeId::Block(id) => {
            if let Some(block) = view.block(id) {
                for item in block.items().iter().rev() {
                    if let Some(expression) = item.expression() {
                        pending.push(PendingEvent::Enter(expression.into()));
                    }

                    if let Some(pattern) = item.pattern() {
                        pending.push(PendingEvent::Enter(pattern.into()));
                    }
                }
            }
        }
        AnyBoundNodeId::CallableBody(id) => {
            if let Some(block) = view.callable_body(id).and_then(|body| body.block_id()) {
                pending.push(PendingEvent::Enter(block.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoundWalkControl, BoundWalkEvent, BoundWalkOutcome, walk_bound_unit_view};
    use crate::test_support::{error_expression, expression_unit};
    use crate::{
        AnyBoundNodeId, BoundBlockId, BoundCallableBodyId, BoundExpressionId, BoundUnit, BoundUnitId, BoundUnitRoot,
    };

    #[test]
    fn traversal_uses_deterministic_relationship_order() {
        let (unit, root, block, [first, second]) = unit_with_two_expressions();

        let mut events = Vec::new();

        let outcome = walk_bound_unit_view(unit.view(), root, |event| {
            events.push(event);

            BoundWalkControl::Continue
        });

        assert_eq!(outcome, BoundWalkOutcome::Completed);

        assert_eq!(
            events,
            [
                BoundWalkEvent::Enter(root.into()),
                BoundWalkEvent::Enter(block.into()),
                BoundWalkEvent::Enter(first.into()),
                BoundWalkEvent::Exit(first.into()),
                BoundWalkEvent::Enter(second.into()),
                BoundWalkEvent::Exit(second.into()),
                BoundWalkEvent::Exit(block.into()),
                BoundWalkEvent::Exit(root.into()),
            ]
        );
    }

    #[test]
    fn traversal_can_skip_or_stop_without_mutating_the_tree() {
        let (unit, root, block, _) = unit_with_two_expressions();

        let mut events = Vec::new();

        let outcome = walk_bound_unit_view(unit.view(), root, |event| {
            events.push(event);

            match event {
                BoundWalkEvent::Enter(node) if node == AnyBoundNodeId::from(block) => BoundWalkControl::SkipChildren,
                _ => BoundWalkControl::Continue,
            }
        });

        assert_eq!(outcome, BoundWalkOutcome::Completed);

        assert_eq!(
            events,
            [
                BoundWalkEvent::Enter(root.into()),
                BoundWalkEvent::Enter(block.into()),
                BoundWalkEvent::Exit(block.into()),
                BoundWalkEvent::Exit(root.into()),
            ]
        );

        let outcome = walk_bound_unit_view(unit.view(), root, |_| BoundWalkControl::Stop);

        assert_eq!(outcome, BoundWalkOutcome::Stopped);
    }

    #[test]
    fn traversal_rejects_a_root_from_another_unit() {
        let (unit, ..) = unit_with_two_expressions();

        let foreign = BoundExpressionId::from_slot(BoundUnitId::new(9), 0);

        let outcome = walk_bound_unit_view(unit.view(), foreign, |_| BoundWalkControl::Continue);

        assert_eq!(outcome, BoundWalkOutcome::MissingNode(AnyBoundNodeId::from(foreign)));
    }

    fn unit_with_two_expressions() -> (BoundUnit, BoundCallableBodyId, BoundBlockId, [BoundExpressionId; 2]) {
        let (unit, expressions) = expression_unit(BoundUnitId::new(8), |tree, _| {
            [error_expression(), error_expression()]
                .map(|expression| tree.push_expression(expression).expect("the tree has room for an expression"))
                .into()
        });

        let BoundUnitRoot::CallableBody { body, .. } = unit.root() else {
            panic!("the unit of the test is a callable body");
        };

        let block = unit
            .view()
            .callable_body(body)
            .and_then(|body| body.block_id())
            .expect("the body of the test is a block");

        let expressions = expressions.try_into().expect("the test makes two expressions");

        (unit, body, block, expressions)
    }
}
