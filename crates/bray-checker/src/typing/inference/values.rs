use bray_bound_tree::{
    BoundControlTransferKind, BoundExpression, BoundExpressionId, BoundStructuredExpressionKind, BoundUnitView,
    CheckedExpressionTypes, ExpressionTypeResult,
};
use bray_compiler_known::RepresentationRole;
use bray_symbols::{AnySymbolId, NamedTypeSymbolId};

use super::constraints::{is_contextual_variant, named_without_arguments, qualified_variant_union};
use crate::representation::type_representation;
use crate::typing::expression::is_boolean_result_operator;
use crate::{CheckerRequestContext, CheckerUnitView};

/// Returns the values that an expression can have, with the types that their places get so far. An `if`, a `match`, a
/// block or a loop has the values that its `yield` and `break` expressions give it, and every other expression only has
/// itself. A value of type `never` counts only when there is no other.
pub(crate) fn possible_values<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
) -> Vec<(BoundExpressionId, ExpressionTypeResult)>
where
    C: CheckerRequestContext + ?Sized,
{
    let with_type = |value| {
        let ty = types
            .given_value(value)
            .unwrap_or_else(|| panic!("the value {value:?} must have a type entry"));

        (value, ty)
    };

    let values = given_values(request.view(), expression)
        .map(with_type)
        .filter(|(_, ty)| !is_never(request, *ty))
        .collect::<Vec<_>>();

    if values.is_empty() {
        vec![with_type(expression)]
    } else {
        values
    }
}

pub(crate) fn is_never<C>(request: CheckerUnitView<'_, C>, ty: ExpressionTypeResult) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    !ty.is_recovered() && type_representation(request, ty.ty()) == Some(RepresentationRole::Never)
}

pub(crate) fn is_absence<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    matches!(request.view().expression(expression), Some(BoundExpression::Structured(structured))
        if structured.kind() == BoundStructuredExpressionKind::Absence)
}

/// Returns the expressions that give an expression its value, or the expression itself when it makes the value.
pub(crate) fn given_values(view: BoundUnitView<'_>, expression: BoundExpressionId) -> GivenValues<'_> {
    GivenValues { view, next: Some(expression), pending: Vec::new() }
}

/// The expressions that give an expression its value, in source order.
pub(crate) struct GivenValues<'view> {
    view: BoundUnitView<'view>,
    /// The expression to look at first. Most expressions make their value, so most lists need no memory.
    next: Option<BoundExpressionId>,
    /// The expressions after it, the last one first.
    pending: Vec<BoundExpressionId>,
}

impl Iterator for GivenValues<'_> {
    type Item = BoundExpressionId;

    fn next(&mut self) -> Option<BoundExpressionId> {
        loop {
            let expression = self.next.take().or_else(|| self.pending.pop())?;
            let given = directly_given_values(self.view, expression);

            if given.is_empty() {
                return Some(expression);
            }

            self.pending.extend(given.into_iter().rev());
        }
    }
}

/// Whether an expression makes its value, possibly behind trust boundaries, and doesn't get it from a `yield` or `break`.
pub(crate) fn makes_value(view: BoundUnitView<'_>, expression: BoundExpressionId) -> bool {
    directly_given_values(view, behind_trust(view, expression)).is_empty()
}

/// Returns the expression that trust boundaries pass on, or the expression itself.
pub(super) fn behind_trust(view: BoundUnitView<'_>, mut expression: BoundExpressionId) -> BoundExpressionId {
    while let Some(BoundExpression::Structured(structured)) = view.expression(expression)
        && structured.kind() == BoundStructuredExpressionKind::TrustBoundary
        && let [operand] = structured.operands()
    {
        expression = *operand;
    }

    expression
}

/// Returns the values that `yield` and `break` expressions or a trust boundary give an expression directly.
pub(super) fn directly_given_values(view: BoundUnitView<'_>, expression: BoundExpressionId) -> Vec<BoundExpressionId> {
    let bound = view.expression(expression).expect("a checked expression is committed");

    match bound {
        BoundExpression::Structured(boundary) if boundary.kind() == BoundStructuredExpressionKind::TrustBoundary => {
            boundary.operands().to_vec()
        }
        _ if bound.takes_transferred_values() => transferred_values(view, expression),
        _ => Vec::new(),
    }
}

/// Returns the expressions that give a tuple or an array its elements, in the order of the elements. A repeated array
/// has one, and an array generator has one for each `yield`.
pub(crate) fn element_values(view: BoundUnitView<'_>, expression: BoundExpressionId) -> Vec<BoundExpressionId> {
    let Some(BoundExpression::Structured(structured)) = view.expression(expression) else {
        return Vec::new();
    };

    match structured.kind() {
        BoundStructuredExpressionKind::Tuple | BoundStructuredExpressionKind::Array => structured.operands().to_vec(),
        BoundStructuredExpressionKind::RepeatedArray => structured.operands().first().copied().into_iter().collect(),
        BoundStructuredExpressionKind::ArrayGenerator => transferred_values(view, expression),
        _ => Vec::new(),
    }
}

/// Returns the expressions whose types form the type of a tuple, an array, a box or a borrow.
pub(crate) fn part_values(view: BoundUnitView<'_>, expression: BoundExpressionId) -> Vec<BoundExpressionId> {
    match view.expression(expression) {
        Some(BoundExpression::BoxConstruction(construction)) => construction
            .arguments()
            .first()
            .map(|argument| argument.expression())
            .into_iter()
            .collect(),
        Some(BoundExpression::Structured(structured)) if structured.kind() == BoundStructuredExpressionKind::Borrow => {
            structured.operands().to_vec()
        }
        _ => element_values(view, expression),
    }
}

/// Returns the operands of an operation whose type is the type of its operands, such as `1 + 2`.
pub(crate) fn same_type_operands<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId) -> &[BoundExpressionId]
where
    C: CheckerRequestContext + ?Sized,
{
    match request.view().expression(value) {
        Some(BoundExpression::Unary(unary)) if !is_boolean_result_operator(unary.operator()) => unary.operands(),
        Some(BoundExpression::Binary(binary)) if !is_boolean_result_operator(binary.operator()) => binary.operands(),
        _ => &[],
    }
}

/// Whether an expression has a type without a place that expects one. `none` and a construction that leaves out its type or
/// the generic arguments of it have none, and neither has a value that is made of them.
pub(crate) fn has_type_by_itself<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    given_values(request.view(), expression)
        .any(|value| value_has_type_by_itself(request, value))
}

fn value_has_type_by_itself<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    if is_contextual_variant(request, value) || leaves_out_generic_arguments(request, value) {
        return false;
    }

    let mut parts = part_values(request.view(), value).into_iter();

    match request.view().expression(value) {
        // `{}` is the value of type `unit` where nothing expects another type.
        Some(BoundExpression::StructConstruction(construction)) => {
            construction.head().is_some() || construction.fields().is_empty()
        }
        Some(BoundExpression::Structured(structured)) => match structured.kind() {
            BoundStructuredExpressionKind::Absence => false,
            BoundStructuredExpressionKind::Tuple => parts.all(|part| has_type_by_itself(request, part)),
            // One element gives the others its type.
            _ => parts.len() == 0 || parts.any(|part| has_type_by_itself(request, part)),
        },
        _ => parts.len() == 0 || parts.any(|part| has_type_by_itself(request, part)),
    }
}

/// Whether an expression constructs a value of a generic type that it names without generic arguments.
fn leaves_out_generic_arguments<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let named = match request.view().expression(expression) {
        Some(BoundExpression::StructConstruction(construction)) => {
            match construction.head().and_then(|head| named_without_arguments(request, head)) {
                Some(AnySymbolId::Struct(structure)) => Some(NamedTypeSymbolId::Struct(structure)),
                _ => None,
            }
        }
        Some(expression) => qualified_variant_union(request, expression).map(NamedTypeSymbolId::Union),
        None => None,
    };

    // The declaration of the type reports a failure.
    named
        .and_then(|definition| request.context().open_named_type(definition).ok())
        .is_some_and(|ty| !request.semantic_values().type_is_concrete(ty))
}

/// Returns the values of the `yield` and `break` expressions that lead to an expression.
fn transferred_values(view: BoundUnitView<'_>, expression: BoundExpressionId) -> Vec<BoundExpressionId> {
    let bound = view.expression(expression).expect("a checked expression is committed");

    let targets = bound
        .child_blocks()
        .map(|block| view.block(block).expect("a checked block is committed").origin())
        .chain([bound.origin()])
        .map(|origin| origin.source_anchor())
        .collect::<Vec<_>>();

    view.expressions_in(expression)
        .filter_map(|(_, inner)| {
            let BoundExpression::ControlTransfer(transfer) = inner else {
                return None;
            };

            let leads_here = matches!(
                transfer.kind(),
                BoundControlTransferKind::Yield | BoundControlTransferKind::Break
            ) && transfer.target().is_some_and(|target| targets.contains(&target));

            leads_here.then(|| transfer.operand())?
        })
        .collect()
}
