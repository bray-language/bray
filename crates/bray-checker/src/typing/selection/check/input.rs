use bray_bound_tree::{BoundExpression, BoundExpressionId};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::SourceSpan;

use super::candidate::selection_candidate_locations;
use crate::diagnostic::{diagnostic_type, expression_snippet, expression_span};
use crate::representation::type_representation;
use crate::typing::selection::{
    SelectionCallableArgumentRejection, SelectionCandidateRejectionReason, SelectionConstructionInputRejection,
    SelectionMissingInput, SelectionRejectedCandidate,
};
use crate::{CheckerQueryResult, CheckerRequestContext, CheckerUnitView};

/// Reports which parameters or fields of the only candidate have no value, or which argument fits none of them.
pub(super) fn input_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    rejection: &SelectionRejectedCandidate,
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    use SelectionCallableArgumentRejection as Argument;
    use SelectionCandidateRejectionReason::{CallableArgument, ConstructionInput};
    use SelectionConstructionInputRejection as Input;

    let (diagnostic, span) = match rejection.reason() {
        CallableArgument(Argument::PositionalUnavailable { ordinal, name: Some(name) })
        | ConstructionInput(Input::PositionalUnavailable { ordinal, name: Some(name) }) => {
            unnamed_argument(request, expression, *ordinal, name)
        }
        CallableArgument(Argument::Missing(missing)) | ConstructionInput(Input::Missing(missing)) => {
            missing_inputs(request, expression, missing)?
        }
        CallableArgument(Argument::UnknownName { provided, accepted })
        | ConstructionInput(Input::UnknownName { provided, accepted }) => {
            unknown_input(request, expression, provided, accepted)
        }
        _ => return Ok(None),
    };

    let related = selection_candidate_locations(request, std::slice::from_ref(rejection.candidate()), span)?;

    Ok(Some(related.into_iter().fold(diagnostic, |diagnostic, location| {
        diagnostic.with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::SelectionCandidate,
            location,
        ))
    })))
}

fn unnamed_argument<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    ordinal: u64,
    name: &DiagnosticName,
) -> (Diagnostic, SourceSpan)
where
    C: CheckerRequestContext + ?Sized,
{
    let ordinal = usize::try_from(ordinal).expect("an argument has a position in memory");

    let (_, argument) = inputs(request, expression)[ordinal];

    let span = expression_span(request, argument);

    let diagnostic = error(
        DiagnosticKind::CheckingUnnamedArgument,
        DiagnosticLabelKind::UnnamedArgument,
        span,
    )
    .with_arg(DiagnosticArg::referenced_name(name.clone()))
    .with_note(
        DiagnosticNote::new(DiagnosticNoteKind::NameArgument).with_arg(DiagnosticArg::named_argument(
            name.clone(),
            expression_snippet(request, argument),
        )),
    );

    (diagnostic, span)
}

fn missing_inputs<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    missing: &[SelectionMissingInput],
) -> CheckerQueryResult<(Diagnostic, SourceSpan), C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let span = expression_span(request, expression);
    let names = missing.iter().map(|input| input.name.clone()).collect();

    let mut diagnostic = error(
        DiagnosticKind::CheckingMissingInput,
        DiagnosticLabelKind::IncompleteInputs,
        span,
    )
    .with_arg(DiagnosticArg::input_names(names));

    for input in missing {
        let is_unit = type_representation(request, input.expected) == Some(RepresentationRole::Unit);

        diagnostic = diagnostic.with_note(
            DiagnosticNote::new(DiagnosticNoteKind::SupplyInput)
                .with_arg(DiagnosticArg::referenced_name(input.name.clone()))
                .with_arg(DiagnosticArg::expected_type(diagnostic_type(
                    request.context(),
                    input.expected,
                )?)),
        );

        if is_unit {
            diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::SupplyUnit));
        }
    }

    Ok((diagnostic, span))
}

fn unknown_input<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    provided: &DiagnosticName,
    accepted: &[DiagnosticName],
) -> (Diagnostic, SourceSpan)
where
    C: CheckerRequestContext + ?Sized,
{
    let (_, argument) = inputs(request, expression)
        .into_iter()
        .find(|(name, _)| name.as_ref() == Some(provided))
        .expect("the argument with the unknown name belongs to the expression");

    let span = expression_span(request, argument);

    let diagnostic = error(DiagnosticKind::CheckingUnknownInput, DiagnosticLabelKind::UnknownInput, span)
        .with_arg(DiagnosticArg::referenced_name(provided.clone()));

    if accepted.is_empty() {
        return (diagnostic, span);
    }

    // The note owns its names.
    let names = DiagnosticArg::input_names(accepted.iter().cloned().collect());

    let note = DiagnosticNote::new(DiagnosticNoteKind::UseInputName).with_arg(names);

    (diagnostic.with_note(note), span)
}

fn error(kind: DiagnosticKind, label: DiagnosticLabelKind, span: SourceSpan) -> Diagnostic {
    Diagnostic::new(kind, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(label, span))
}

/// Returns the names and values that an expression gives to a callable or a type.
fn inputs<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> Vec<(Option<DiagnosticName>, BoundExpressionId)>
where
    C: CheckerRequestContext + ?Sized,
{
    let arguments = match request.view().expression(expression) {
        Some(BoundExpression::Call(call)) => call.arguments(),
        Some(BoundExpression::BoxConstruction(construction)) => construction.arguments(),
        Some(BoundExpression::StructConstruction(construction)) => {
            return construction
                .fields()
                .iter()
                .map(|field| (field.name().map(DiagnosticName::of), field.expression()))
                .collect();
        }
        bound => panic!("an expression with arguments must be a call or a construction: {bound:?}"),
    };

    arguments
        .iter()
        .map(|argument| (argument.name().map(DiagnosticName::of), argument.expression()))
        .collect()
}
