use bray_bound_tree::{BoundExpression, BoundExpressionId, BoundUnit};

pub(crate) fn first_pattern_reference(bound: &BoundUnit) -> Option<BoundExpressionId> {
    first_expression(bound, |expression| matches!(expression, BoundExpression::PatternReference(_)))
}

pub(crate) fn first_expression(
    bound: &BoundUnit,
    mut matches: impl FnMut(&BoundExpression) -> bool,
) -> Option<BoundExpressionId> {
    bound
        .view()
        .expressions_in(bound.root())
        .find_map(|(id, expression)| matches(expression).then_some(id))
}
