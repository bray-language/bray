use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundOperator, CheckedExpressionTypes, SelectedOperation, SelectionKind,
};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticSelectionKind, DiagnosticValuePart, SeverityKind,
};
use bray_symbols::TypeData;

use super::outcome::complete;
use crate::diagnostic::{diagnostic_type, expression_span, rewritten_value_note};
use crate::representation::type_representation;
use crate::typing::selection::{
    CandidateSelection, IterationSourceSelectionRequest, OperationSelectionRequest, SelectionFailure, iteration,
    operation, tries_operation,
};
use crate::{
    CheckerOutcome, CheckerQueryError, CheckerQueryResult, CheckerRequestContext, CheckerUnitView, type_is_copyable,
};

pub(crate) fn select_operation<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    input: OperationSelectionRequest,
) -> CheckerOutcome<CandidateSelection<SelectedOperation>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let expression = input.expression();
    let kind = input.kind();

    let selection = match operation::select(request, types, input) {
        Ok(Some(selection)) => selection,
        Ok(None) => return CheckerOutcome::Cancelled,
        Err(error) => return CheckerOutcome::from_query_error(error),
    };

    if kind == SelectionKind::Conversion
        && matches!(selection, CandidateSelection::Failed(SelectionFailure::Unavailable))
    {
        return match missing_conversion_diagnostic(request, types, expression) {
            Ok(diagnostics) => CheckerOutcome::complete(selection, diagnostics),
            Err(error) => CheckerOutcome::from_query_error(error),
        };
    }

    let note = if kind == SelectionKind::Index
        && matches!(selection, CandidateSelection::Failed(SelectionFailure::Unavailable))
    {
        Some(DiagnosticNote::new(DiagnosticNoteKind::FindElementByMember))
    } else if matches!(selection, CandidateSelection::Failed(_)) {
        match failed_operator_note(request, types, expression) {
            Ok(note) => note,
            Err(error) => return CheckerOutcome::from_query_error(error),
        }
    } else {
        None
    };

    complete(request, expression, diagnostic_selection_kind(kind), selection, note)
}

/// Reports that no conversion leads from the type of a value to the type after `as`.
fn missing_conversion_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
) -> Result<DiagnosticBag, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Conversion(conversion)) = request.view().expression(expression) else {
        panic!("{expression:?} selects a conversion, so it must be one");
    };

    // A conversion has the type after `as`.
    let [source, target] = [conversion.operand(), expression].map(|part| match types.expression(part) {
        Some(result) => result.ty(),
        None => panic!("a conversion without candidates has checked types: {expression:?}"),
    });

    let is_number = |ty| type_representation(request, ty).is_some_and(|role| role.numeric_kind().is_some());

    let is_text = |ty| type_representation(request, ty) == Some(RepresentationRole::String);

    let is_character = |ty| type_representation(request, ty) == Some(RepresentationRole::ScalarChar);

    let is_declared = |ty| {
        matches!(request.semantic_values().type_data(ty), TypeData::Named { .. })
            && type_representation(request, ty).is_none()
    };

    let span = expression_span(request, expression);

    let diagnostic = Diagnostic::new(DiagnosticKind::CheckingNoConversion, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
        .with_arg(DiagnosticArg::actual_type(diagnostic_type(request.context(), source)?))
        .with_arg(DiagnosticArg::expected_type(diagnostic_type(request.context(), target)?));

    let note = if tries_operation(request, types, expression) {
        Some(DiagnosticNoteKind::ParenthesizeTriedValue)
    } else if is_number(source) && is_number(target) {
        Some(DiagnosticNoteKind::ConvertNumberByRule)
    } else if is_text(source) && is_number(target) {
        Some(DiagnosticNoteKind::ParseNumber)
    } else if is_text(target)
        && type_representation(request, source).is_some_and(RepresentationRole::is_formatted_scalar)
    {
        Some(DiagnosticNoteKind::FormatValue)
    } else if is_character(source) && is_number(target) || is_number(source) && is_character(target) {
        Some(DiagnosticNoteKind::ConvertCharacter)
    } else if is_declared(source) || is_declared(target) {
        Some(DiagnosticNoteKind::ImplementConversion)
    } else {
        None
    };

    Ok(DiagnosticBag::single(match note {
        Some(note) => diagnostic.with_note(DiagnosticNote::new(note)),
        None => diagnostic,
    }))
}

/// Returns the hint for a binary operator that found no implementation, or nothing for any other failed operation.
///
/// An operator of a declared type takes values of that type, so an operand that is a borrow of it needs a `.*`.
///
/// A trait view or a callable on the left has no equality or order. A nullable value on the left of a plain value of its
/// contents, as in `first == other` for `first: Version?` and `other: Version`, adapts the plain value to `Version?`
/// only through a copy, so the hint suggests comparing the present value when the type can't be copied.
pub(crate) fn failed_operator_note<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
) -> CheckerQueryResult<Option<DiagnosticNote>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Binary(binary)) = request.view().expression(expression) else {
        return Ok(None);
    };

    let is_comparison = matches!(
        binary.operator(),
        BoundOperator::Equal
            | BoundOperator::NotEqual
            | BoundOperator::Less
            | BoundOperator::LessEqual
            | BoundOperator::Greater
            | BoundOperator::GreaterEqual
    );

    let operand_type = |operand| {
        types
            .expression(operand)
            .filter(|result| !result.is_recovered())
            .map(|result| result.ty())
    };

    let [left_operand, right_operand] = *binary.operands() else {
        panic!("binary expression {expression:?} has two operands");
    };

    let (Some(left), Some(right)) = (operand_type(left_operand), operand_type(right_operand)) else {
        return Ok(None);
    };

    let values = request.semantic_values();

    for (operand, ty, other) in [(left_operand, left, right), (right_operand, right, left)] {
        let TypeData::Borrow { target, .. } = values.type_data(ty) else {
            continue;
        };

        // A comparison also takes two borrows.
        let expected = if is_comparison {
            other
        } else {
            values.unborrowed_type(other)
        };

        if *target == expected {
            return Ok(rewritten_value_note(request, operand, None, DiagnosticValuePart::Target));
        }
    }

    if !is_comparison {
        return Ok(None);
    }

    if matches!(
        values.type_data(values.unborrowed_type(left)),
        TypeData::TraitView(_) | TypeData::Callable(_)
    ) {
        return Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::CompareWhatViewOrCallableGives)));
    }

    if values.type_data(left) != &TypeData::Nullable(right) {
        return Ok(None);
    }

    let is_copyable = *type_is_copyable(request, right).into_query_result()?.value();

    Ok((!is_copyable).then(|| DiagnosticNote::new(DiagnosticNoteKind::ComparePresentValue)))
}

pub(crate) fn select_iteration_source<C>(
    request: CheckerUnitView<'_, C>,
    input: &IterationSourceSelectionRequest,
) -> CheckerOutcome<CandidateSelection<bray_bound_tree::SelectedIterationSource>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    complete(
        request,
        input.expression(),
        DiagnosticSelectionKind::IterationSource,
        iteration::select(input),
        None,
    )
}

const fn diagnostic_selection_kind(kind: SelectionKind) -> DiagnosticSelectionKind {
    match kind {
        SelectionKind::Callable => DiagnosticSelectionKind::Callable,
        SelectionKind::Member => DiagnosticSelectionKind::Member,
        SelectionKind::Operator => DiagnosticSelectionKind::Operator,
        SelectionKind::Index => DiagnosticSelectionKind::Index,
        SelectionKind::Construction => DiagnosticSelectionKind::Construction,
        SelectionKind::Conversion => DiagnosticSelectionKind::Conversion,
        SelectionKind::Implementation => DiagnosticSelectionKind::Implementation,
    }
}
