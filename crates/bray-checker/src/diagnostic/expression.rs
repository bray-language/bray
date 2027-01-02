use bray_bound_tree::{
    BoundBlockId, BoundExpression, BoundExpressionId, BoundNodeOrigin, BoundPatternId, BoundReferenceTarget,
    BoundStructuredExpressionKind,
};
use bray_diagnostics::{
    DiagnosticArg, DiagnosticBorrowExpression, DiagnosticBorrowKind, DiagnosticCondition, DiagnosticExpressionCategory,
    DiagnosticNote, DiagnosticNoteKind, DiagnosticValuePart,
};
use bray_source::SourceSpan;
use bray_symbols::{AnySymbolId, TypeData, TypeId};

use super::ty::diagnostic_borrow_kind;
use crate::{CheckerQueryResult, CheckerRequestContext, CheckerUnitView, type_is_copyable};

pub(crate) const fn expression_category(expression: &BoundExpression) -> DiagnosticExpressionCategory {
    match expression {
        BoundExpression::Block(_) => DiagnosticExpressionCategory::Block,
        BoundExpression::Literal(_) => DiagnosticExpressionCategory::Literal,
        BoundExpression::Name(_) | BoundExpression::UnresolvedReference(_) => {
            DiagnosticExpressionCategory::NameReference
        }
        BoundExpression::PatternReference(_) => DiagnosticExpressionCategory::PatternReference,
        BoundExpression::Unary(_) => DiagnosticExpressionCategory::UnaryOperation,
        BoundExpression::Binary(_) => DiagnosticExpressionCategory::BinaryOperation,
        BoundExpression::Assignment(_) => DiagnosticExpressionCategory::Assignment,
        BoundExpression::Call(_) | BoundExpression::ErrorCall(_) => DiagnosticExpressionCategory::Call,
        BoundExpression::Conversion(_) | BoundExpression::ErrorConversion(_) => {
            DiagnosticExpressionCategory::Conversion
        }
        BoundExpression::AnonymousCallable(_) => DiagnosticExpressionCategory::AnonymousCallable,
        BoundExpression::Await(_) => DiagnosticExpressionCategory::Await,
        BoundExpression::Structured(expression) => match expression.kind() {
            BoundStructuredExpressionKind::Tuple
            | BoundStructuredExpressionKind::Array
            | BoundStructuredExpressionKind::RepeatedArray
            | BoundStructuredExpressionKind::Range
            | BoundStructuredExpressionKind::Unit
            | BoundStructuredExpressionKind::Absence => DiagnosticExpressionCategory::Aggregate,
            BoundStructuredExpressionKind::ElementIndex | BoundStructuredExpressionKind::SliceIndex => {
                DiagnosticExpressionCategory::Indexing
            }
            BoundStructuredExpressionKind::NullablePropagation | BoundStructuredExpressionKind::ResultPropagation => {
                DiagnosticExpressionCategory::Propagation
            }
            BoundStructuredExpressionKind::ArrayGenerator
            | BoundStructuredExpressionKind::GeneralGenerator
            | BoundStructuredExpressionKind::PartsConstruction => DiagnosticExpressionCategory::Generator,
            BoundStructuredExpressionKind::Borrow => DiagnosticExpressionCategory::Borrow,
            BoundStructuredExpressionKind::PatternTest
            | BoundStructuredExpressionKind::Condition
            | BoundStructuredExpressionKind::PatternBinding
            | BoundStructuredExpressionKind::Conditional
            | BoundStructuredExpressionKind::While
            | BoundStructuredExpressionKind::Loop
            | BoundStructuredExpressionKind::With
            | BoundStructuredExpressionKind::TrustBoundary
            | BoundStructuredExpressionKind::Assertion
            | BoundStructuredExpressionKind::Catch
            | BoundStructuredExpressionKind::BooleanAllFold
            | BoundStructuredExpressionKind::BooleanAnyFold
            | BoundStructuredExpressionKind::Panic => DiagnosticExpressionCategory::ControlFlow,
        },
        BoundExpression::StructConstruction(_)
        | BoundExpression::BoxConstruction(_)
        | BoundExpression::LeadingDotVariant(_)
        | BoundExpression::UnqualifiedVariant(_) => DiagnosticExpressionCategory::Construction,
        BoundExpression::MemberAccess(_) => DiagnosticExpressionCategory::MemberAccess,
        BoundExpression::TraitQualifiedMember(_) => DiagnosticExpressionCategory::TraitMemberAccess,
        BoundExpression::ControlTransfer(_) | BoundExpression::For(_) | BoundExpression::Match(_) => {
            DiagnosticExpressionCategory::ControlFlow
        }
        BoundExpression::Generator(_) => DiagnosticExpressionCategory::Generator,
        BoundExpression::Error(_) => DiagnosticExpressionCategory::Recovered,
    }
}

pub(crate) fn expression_span<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> SourceSpan
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(expression) = request.view().expression(expression) else {
        panic!("expression {:?} must have a committed node and inference input", expression);
    };

    source_span(request, expression.origin())
}

/// Returns the source text of a whole expression.
pub(crate) fn expression_snippet<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> bray_diagnostics::DiagnosticSnippet {
    let Some(expression) = request.view().expression(expression) else {
        panic!("expression {expression:?} must belong to the checked unit");
    };

    let source = request.source(expression.origin().source_anchor());

    // A name at the start of an access such as `owner.close()` has the source of the whole access.
    let is_one_word = matches!(
        expression,
        BoundExpression::Name(name) if matches!(
            name.target(),
            BoundReferenceTarget::Local(_)
                | BoundReferenceTarget::Surface(
                    AnySymbolId::CallableParameter(_) | AnySymbolId::ReceiverParameter(_)
                )
        )
    );

    let after_word = |character: char| character.is_ascii() && !character.is_ascii_alphanumeric() && character != '_';

    match source.text().find(after_word) {
        Some(end) if is_one_word => source.part(0, end).snippet(),
        _ => source.snippet(),
    }
}

/// Shows an expression of a condition as its source spells it.
pub(crate) fn source_condition<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> DiagnosticCondition {
    let snippet = expression_snippet(request, expression);

    let operation = match request.view().expression(expression) {
        Some(
            BoundExpression::Unary(_)
            | BoundExpression::Binary(_)
            | BoundExpression::Conversion(_)
            | BoundExpression::Await(_),
        ) => true,
        Some(BoundExpression::Structured(structured)) => matches!(
            structured.kind(),
            BoundStructuredExpressionKind::Range
                | BoundStructuredExpressionKind::PatternTest
                | BoundStructuredExpressionKind::Borrow
                | BoundStructuredExpressionKind::TrustBoundary
                | BoundStructuredExpressionKind::ResultPropagation
                | BoundStructuredExpressionKind::Catch
        ),
        _ => false,
    };

    if operation {
        DiagnosticCondition::SourceOperation(snippet)
    } else {
        DiagnosticCondition::Source(snippet)
    }
}

/// Shows how to write a value so that its place gets the expected type, when only a borrow or a `.*` is missing.
pub(crate) fn borrow_note<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    value: BoundExpressionId,
    actual: TypeId,
    expected: TypeId,
) -> CheckerQueryResult<Option<DiagnosticNote>, C::UpstreamError> {
    let values = request.semantic_values();

    let (borrow, part) = match (values.type_data(actual), values.type_data(expected)) {
        (TypeData::Borrow { target, .. }, _) if *target == expected => {
            if !*type_is_copyable(request, expected).into_query_result()?.value() {
                return Ok(None);
            }

            (None, DiagnosticValuePart::Target)
        }
        // An assignment to a place that holds a borrow can also mean the value behind it, so there is no one way.
        (_, TypeData::Borrow { .. }) if is_assigned(request, value) => return Ok(None),
        (data, TypeData::Borrow { kind, target }) => {
            let part = match (data, values.type_data(*target)) {
                _ if *target == actual => DiagnosticValuePart::Whole,
                (TypeData::OwnedIndirection { target: content, .. }, _) if content == target => {
                    DiagnosticValuePart::Target
                }
                (TypeData::Array { element, .. }, TypeData::Slice(item)) if element == item => {
                    DiagnosticValuePart::Elements
                }
                _ => return Ok(None),
            };

            (Some(diagnostic_borrow_kind(*kind)), part)
        }
        _ => return Ok(None),
    };

    Ok(rewritten_value_note(request, value, borrow, part))
}

fn is_assigned<C: CheckerRequestContext + ?Sized>(request: CheckerUnitView<'_, C>, value: BoundExpressionId) -> bool {
    request
        .expressions()
        .any(|(_, expression)| {
            matches!(expression, BoundExpression::Assignment(assignment) if assignment.operands().last() == Some(&value))
        })
}

/// Shows a value with a borrow or a selected part, or returns nothing where the source would also need parentheses.
pub(crate) fn rewritten_value_note<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    value: BoundExpressionId,
    borrow: Option<DiagnosticBorrowKind>,
    part: DiagnosticValuePart,
) -> Option<DiagnosticNote> {
    if !is_single_term(request, value) {
        return None;
    }

    let kind = match borrow {
        Some(_) => DiagnosticNoteKind::LendValue,
        None => DiagnosticNoteKind::ReadBorrowedValue,
    };

    let expression = DiagnosticBorrowExpression {
        borrow,
        value: expression_snippet(request, value),
        part,
    };

    Some(DiagnosticNote::new(kind).with_arg(DiagnosticArg::borrow_expression(expression)))
}

/// Whether an operator can stand next to an expression without parentheses around the expression.
pub(crate) fn is_single_term<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    value: BoundExpressionId,
) -> bool {
    match request.view().expression(value) {
        Some(
            BoundExpression::Name(_)
            | BoundExpression::PatternReference(_)
            | BoundExpression::Literal(_)
            | BoundExpression::MemberAccess(_)
            | BoundExpression::Call(_),
        ) => true,
        Some(BoundExpression::Structured(expression)) => matches!(
            expression.kind(),
            BoundStructuredExpressionKind::ElementIndex
                | BoundStructuredExpressionKind::SliceIndex
                | BoundStructuredExpressionKind::Tuple
                | BoundStructuredExpressionKind::Array
        ),
        _ => false,
    }
}

pub(crate) fn block_span<C>(request: CheckerUnitView<'_, C>, block: BoundBlockId) -> SourceSpan
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(block) = request.view().block(block) else {
        panic!("block {block:?} must belong to the checked unit");
    };

    source_span(request, block.origin())
}

pub(crate) fn pattern_span<C>(request: CheckerUnitView<'_, C>, pattern: BoundPatternId) -> SourceSpan
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(pattern) = request.view().pattern(pattern) else {
        panic!("bound node {:?} must belong to the committed tree and checked inputs", pattern);
    };

    source_span(request, pattern.origin())
}

fn source_span<C>(request: CheckerUnitView<'_, C>, origin: BoundNodeOrigin) -> SourceSpan
where
    C: CheckerRequestContext + ?Sized,
{
    request.source(origin.source_anchor()).span()
}
