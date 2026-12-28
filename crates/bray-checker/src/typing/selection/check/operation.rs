use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundOperator, CheckedExpressionTypes, SelectedOperation, SelectionKind,
};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticSelectionKind, SeverityKind,
};
use bray_symbols::TypeData;

use super::outcome::complete;
use crate::diagnostic::{diagnostic_type, expression_span};
use crate::representation::type_representation;
use crate::typing::selection::{
    CandidateSelection, IterationSourceSelectionRequest, OperationSelectionRequest, SelectionFailure, iteration,
    operation,
};
use crate::{CheckerOutcome, CheckerQueryError, CheckerRequestContext, CheckerUnitView};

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

    let note = if matches!(selection, CandidateSelection::Failed(_)) {
        match failed_comparison_note(request, types, expression) {
            CheckerOutcome::Complete(result) => *result.value(),
            CheckerOutcome::Cancelled => return CheckerOutcome::Cancelled,
            CheckerOutcome::UpstreamFailure(error) => return CheckerOutcome::UpstreamFailure(error),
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

    let note = if is_number(source) && is_number(target) {
        Some(DiagnosticNoteKind::ConvertNumberByRule)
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

/// Returns the hint for a comparison that found no implementation, or nothing for any other failed operation.
///
/// A trait view or a callable on the left has no equality or order. A nullable value on the left of a plain value of its
/// contents, as in `first == other` for `first: Version?` and `other: Version`, adapts the plain value to `Version?`
/// only through a copy, so the hint suggests comparing the present value when the type can't be copied.
fn failed_comparison_note<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
) -> CheckerOutcome<Option<DiagnosticNoteKind>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Binary(binary)) = request.view().expression(expression) else {
        return CheckerOutcome::without_diagnostics(None);
    };

    if !matches!(
        binary.operator(),
        BoundOperator::Equal
            | BoundOperator::NotEqual
            | BoundOperator::Less
            | BoundOperator::LessEqual
            | BoundOperator::Greater
            | BoundOperator::GreaterEqual
    ) {
        return CheckerOutcome::without_diagnostics(None);
    }

    let operand_type = |operand| {
        types
            .expression(operand)
            .filter(|result| !result.is_recovered())
            .map(|result| result.ty())
    };

    let [left, right] = *binary.operands() else {
        panic!("binary expression {expression:?} has two operands");
    };

    let (Some(left), Some(right)) = (operand_type(left), operand_type(right)) else {
        return CheckerOutcome::without_diagnostics(None);
    };

    let values = request.semantic_values();

    if matches!(
        values.type_data(values.unborrowed_type(left)),
        TypeData::TraitView(_) | TypeData::Callable(_)
    ) {
        return CheckerOutcome::without_diagnostics(Some(DiagnosticNoteKind::CompareWhatViewOrCallableGives));
    }

    if values.type_data(left) != &TypeData::Nullable(right) {
        return CheckerOutcome::without_diagnostics(None);
    }

    match crate::type_is_copyable(request, right) {
        CheckerOutcome::Complete(copyable) => {
            CheckerOutcome::without_diagnostics((!*copyable.value()).then_some(DiagnosticNoteKind::ComparePresentValue))
        }
        CheckerOutcome::Cancelled => CheckerOutcome::Cancelled,
        CheckerOutcome::UpstreamFailure(error) => CheckerOutcome::UpstreamFailure(error),
    }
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
