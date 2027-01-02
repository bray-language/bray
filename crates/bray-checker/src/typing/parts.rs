//! Loops over the parts of a value.

use bray_bound_tree::{
    AnyBoundNodeId, BoundExpression, BoundExpressionId, BoundGenericArgument, BoundUnitView, CheckedExpressionTypes,
};
use bray_diagnostics::{
    Diagnostic, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_symbols::TypeId;

use crate::diagnostic::expression_span;
use crate::{CheckerRequestContext, CheckerUnitView};

/// Checks that no value outside the loops over the parts of `self` has a type that depends on the type of a part. Each
/// part has its own type, so such a value would have another type in each round.
pub(crate) fn check_parts_loops<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
) -> Option<DiagnosticBag>
where
    C: CheckerRequestContext + ?Sized,
{
    // The check of the whole unit reports its errors.
    if request.part().is_some() {
        return None;
    }

    // All these loops of one body have the same type for a part.
    let part = request
        .unit()
        .tree()
        .expressions()
        .find_map(|(_, expression)| part_type(request.view(), expression))?;

    // The first value explains the others, which get their type from it.
    let expression = outside_loops(request, |expression| {
        types
            .expression(expression)
            .is_some_and(|ty| !ty.is_recovered() && request.semantic_values().contains_type(ty.ty(), part))
    })?;

    let span = expression_span(request, expression);

    let diagnostic = Diagnostic::new(DiagnosticKind::CheckingPartLeavesLoop, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::PartOutsideLoop, span))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::KeepPartInLoop));

    Some(DiagnosticBag::from_iter([diagnostic]))
}

/// Returns the first expression outside the loops over parts that `matches`.
fn outside_loops<C>(
    request: CheckerUnitView<'_, C>,
    matches: impl Fn(BoundExpressionId) -> bool,
) -> Option<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let view = request.view();
    let mut roots = vec![request.outermost_node()];

    while let Some(root) = roots.pop() {
        let mut nodes = view.nodes(root);

        while let Some(node) = nodes.next() {
            let AnyBoundNodeId::Expression(id) = node else {
                continue;
            };

            if matches(id) {
                return Some(id);
            }

            let expression = view.expression(id).expect("a visited expression is committed");

            if let BoundExpression::For(looped) = expression
                && part_type(view, expression).is_some()
            {
                nodes.skip_children();
                roots.extend(looped.else_body().map(AnyBoundNodeId::from));
            }
        }
    }

    None
}

/// Returns the type of a part when an expression is a loop over the parts of a value.
fn part_type(view: BoundUnitView<'_>, expression: &BoundExpression) -> Option<TypeId> {
    let BoundExpression::For(looped) = expression else {
        return None;
    };

    // Only the call that makes the cursor over the parts has an argument that the source doesn't write.
    match view.expression(looped.source())? {
        BoundExpression::Call(call) => match call.generic_arguments() {
            [BoundGenericArgument::Type(part)] => Some(*part),
            _ => None,
        },
        _ => None,
    }
}
