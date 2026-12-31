use crate::{AnyBoundNodeId, BoundExpression, BoundExpressionId, BoundUnitView};

/// The nodes below a root of a bound tree, each before its children, in source order.
#[derive(Clone, Debug)]
pub struct BoundNodes<'unit> {
    view: BoundUnitView<'unit>,
    pending: Vec<AnyBoundNodeId>,
    /// Where the children of the last node start in the pending nodes.
    children: usize,
}

impl BoundNodes<'_> {
    /// Leaves out everything below the node that came last.
    pub fn skip_children(&mut self) {
        self.pending.truncate(self.children);
    }
}

impl Iterator for BoundNodes<'_> {
    type Item = AnyBoundNodeId;

    fn next(&mut self) -> Option<AnyBoundNodeId> {
        let node = self.pending.pop()?;

        self.children = self.pending.len();

        push_children(self.view, node, &mut self.pending, |child| child);

        Some(node)
    }
}

/// One step of a walk through a bound tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoundWalkEvent {
    /// The walk comes to a node, before its children.
    Enter(AnyBoundNodeId),
    /// The walk leaves a node, after its children.
    Exit(AnyBoundNodeId),
}

/// The steps of a walk through a bound tree in source order. It leaves every node that it enters.
#[derive(Clone, Debug)]
pub struct BoundWalk<'unit> {
    view: BoundUnitView<'unit>,
    pending: Vec<BoundWalkEvent>,
    /// Where the steps of the children of the last node start in the pending steps.
    children: usize,
}

impl BoundWalk<'_> {
    /// Leaves out everything below the node that the last step entered.
    pub fn skip_children(&mut self) {
        self.pending.truncate(self.children);
    }
}

impl Iterator for BoundWalk<'_> {
    type Item = BoundWalkEvent;

    fn next(&mut self) -> Option<BoundWalkEvent> {
        let event = self.pending.pop()?;

        if let BoundWalkEvent::Enter(node) = event {
            self.pending.push(BoundWalkEvent::Exit(node));

            self.children = self.pending.len();

            push_children(self.view, node, &mut self.pending, BoundWalkEvent::Enter);
        }

        Some(event)
    }
}

impl<'unit> BoundUnitView<'unit> {
    /// Returns a node and everything below it.
    pub fn nodes(self, root: impl Into<AnyBoundNodeId>) -> BoundNodes<'unit> {
        BoundNodes {
            view: self,
            pending: pending(root.into()),
            children: 0,
        }
    }

    /// Returns the expressions among a node and everything below it.
    pub fn expressions_in(
        self,
        root: impl Into<AnyBoundNodeId>,
    ) -> impl Iterator<Item = (BoundExpressionId, &'unit BoundExpression)> {
        self.nodes(root).filter_map(move |node| match node {
            AnyBoundNodeId::Expression(id) => Some((id, self.expression(id).unwrap_or_else(|| missing(node)))),
            AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::Block(_) | AnyBoundNodeId::CallableBody(_) => None,
        })
    }

    /// Walks through a node and everything below it.
    pub fn walk(self, root: impl Into<AnyBoundNodeId>) -> BoundWalk<'unit> {
        BoundWalk {
            view: self,
            pending: pending(BoundWalkEvent::Enter(root.into())),
            children: 0,
        }
    }
}

/// Starts a list that has room for the pending nodes of most bodies.
fn pending<T>(root: T) -> Vec<T> {
    let mut pending = Vec::with_capacity(32);

    pending.push(root);

    pending
}

fn missing(node: AnyBoundNodeId) -> ! {
    panic!("bound node {node:?} must belong to the tree")
}

fn push_children<T>(
    view: BoundUnitView<'_>,
    node: AnyBoundNodeId,
    pending: &mut Vec<T>,
    step: impl Fn(AnyBoundNodeId) -> T,
) {
    match node {
        AnyBoundNodeId::Expression(id) => {
            let expression = view.expression(id).unwrap_or_else(|| missing(node));

            pending.extend(expression.child_blocks().rev().map(|block| step(block.into())));
            pending.extend(expression.child_patterns().rev().map(|pattern| step(pattern.into())));
            pending.extend(expression.child_expressions().rev().map(|child| step(child.into())));
        }
        AnyBoundNodeId::Pattern(id) => {
            let pattern = view.pattern(id).unwrap_or_else(|| missing(node));

            pending.extend(pattern.children().iter().rev().map(|child| step((*child).into())));
        }
        AnyBoundNodeId::Block(id) => {
            let block = view.block(id).unwrap_or_else(|| missing(node));

            for item in block.items().iter().rev() {
                pending.extend(item.expression().map(|expression| step(expression.into())));
                pending.extend(item.pattern().map(|pattern| step(pattern.into())));
            }
        }
        AnyBoundNodeId::CallableBody(id) => {
            let body = view.callable_body(id).unwrap_or_else(|| missing(node));

            pending.extend(body.block_id().map(|block| step(block.into())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BoundWalkEvent;
    use crate::test_support::{error_expression, expression_unit};
    use crate::{
        AnyBoundNodeId, BoundBlockId, BoundCallableBodyId, BoundExpressionId, BoundUnit, BoundUnitId, BoundUnitRoot,
    };

    #[test]
    fn nodes_come_in_source_order_before_their_children() {
        let (unit, root, block, [first, second]) = unit_with_two_expressions();

        let nodes = unit.view().nodes(root).collect::<Vec<_>>();
        let expected: [AnyBoundNodeId; 4] = [root.into(), block.into(), first.into(), second.into()];

        assert_eq!(nodes, expected);

        let expressions = unit.view().expressions_in(root).map(|(id, _)| id).collect::<Vec<_>>();

        assert_eq!(expressions, [first, second]);
    }

    #[test]
    fn a_walk_leaves_every_node_after_its_children() {
        let (unit, root, block, [first, second]) = unit_with_two_expressions();

        assert_eq!(
            unit.view().walk(root).collect::<Vec<_>>(),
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
    fn skipped_children_leave_the_nodes_after_them() {
        let (unit, root, _, [first, second]) = unit_with_two_expressions();

        let mut nodes = unit.view().nodes(root);

        assert_eq!(nodes.by_ref().nth(2), Some(first.into()));

        // The first expression has no children.
        nodes.skip_children();
        assert_eq!(nodes.next(), Some(second.into()));

        let mut nodes = unit.view().nodes(root);

        nodes.next();
        nodes.skip_children();
        assert_eq!(nodes.next(), None);
    }

    #[test]
    fn a_walk_leaves_a_node_whose_children_it_skips() {
        let (unit, root, block, _) = unit_with_two_expressions();

        let mut walk = unit.view().walk(root);

        assert_eq!(walk.by_ref().nth(1), Some(BoundWalkEvent::Enter(block.into())));

        walk.skip_children();

        assert_eq!(
            walk.collect::<Vec<_>>(),
            [
                BoundWalkEvent::Exit(block.into()),
                BoundWalkEvent::Exit(root.into())
            ]
        );
    }

    #[test]
    #[should_panic(expected = "must belong to the tree")]
    fn a_root_from_another_unit_is_a_compiler_bug() {
        let (unit, ..) = unit_with_two_expressions();

        unit.view().nodes(BoundExpressionId::from_slot(BoundUnitId::new(9), 0)).next();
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
