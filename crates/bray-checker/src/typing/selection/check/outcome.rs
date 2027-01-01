use bray_bound_tree::{BoundExpression, BoundExpressionId};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, DiagnosticSelectionCandidates,
    DiagnosticSelectionKind, DiagnosticSelectionRejections, SeverityKind,
};
use bray_symbols::ReceiverMode;

use super::candidate::{diagnostic_candidate, selection_candidate_locations};
use super::rejection::{diagnostic_rejection, failure_candidates};
use crate::diagnostic::{borrow_note, expression_snippet, expression_span};
use crate::typing::selection::{
    CandidateSelection, SelectionCallableArgumentRejection, SelectionCandidateRejectionReason,
    SelectionConstructionInputRejection, SelectionFailure, SelectionRejectedCandidate,
};
use crate::{CheckerOutcome, CheckerQueryError, CheckerQueryResult, CheckerRequestContext, CheckerUnitView};

pub(super) fn complete<C, T>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    kind: DiagnosticSelectionKind,
    selection: CandidateSelection<T>,
    note: Option<DiagnosticNote>,
) -> CheckerOutcome<CandidateSelection<T>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let CandidateSelection::Failed(failure) = &selection else {
        return CheckerOutcome::without_diagnostics(selection);
    };

    let Some(diagnostic_kind) = failure_diagnostic_kind(failure) else {
        return CheckerOutcome::without_diagnostics(selection);
    };

    if let SelectionFailure::Incompatible(rejections) = failure
        && let [rejection] = rejections.as_ref()
    {
        match unnamed_argument_diagnostic(request, expression, rejection) {
            Ok(Some(diagnostic)) => return CheckerOutcome::complete(selection, DiagnosticBag::single(diagnostic)),
            Ok(None) => {}
            Err(error) => return CheckerOutcome::from_query_error(error),
        }
    }

    let span = expression_span(request, expression);

    let mut diagnostic = Diagnostic::new(diagnostic_kind, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
        .with_arg(DiagnosticArg::selection_kind(kind));

    if let Some(candidates) = failure_candidates(failure) {
        let retained = candidates
            .iter()
            .take(DiagnosticSelectionCandidates::MAXIMUM)
            .map(|candidate| diagnostic_candidate(request, candidate))
            .collect::<Result<Vec<_>, _>>();

        let retained = match retained {
            Ok(candidates) => candidates,
            Err(error) => return CheckerOutcome::from_query_error(error),
        };

        let diagnostic_candidates = DiagnosticSelectionCandidates::try_from_prefix(retained, candidates.len());

        let diagnostic_candidates = match diagnostic_candidates {
            Ok(candidates) => candidates,
            Err(_) => {
                panic!(
                    "A diagnostic selection summary cannot represent the complete candidate count. in complete, kind: {:?}, count: {:?}",
                    "candidates",
                    candidates.len()
                );
            }
        };

        diagnostic = diagnostic.with_arg(DiagnosticArg::selection_candidates(diagnostic_candidates));

        let related = match selection_candidate_locations(
            request,
            &candidates[..candidates.len().min(DiagnosticSelectionCandidates::MAXIMUM)],
            span,
        ) {
            Ok(related) => related,
            Err(error) => return CheckerOutcome::from_query_error(error),
        };

        for location in related {
            diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(
                DiagnosticRelatedLocationKind::SelectionCandidate,
                location,
            ));
        }
    }

    if let SelectionFailure::Incompatible(rejections) = failure {
        let retained = rejections
            .iter()
            .take(DiagnosticSelectionRejections::MAXIMUM)
            .map(|rejection| diagnostic_rejection(request, rejection))
            .collect::<Result<Vec<_>, _>>();

        let retained = match retained {
            Ok(rejections) => rejections,
            Err(error) => return CheckerOutcome::from_query_error(error),
        };

        let diagnostic_rejections = match DiagnosticSelectionRejections::try_from_prefix(retained, rejections.len()) {
            Ok(rejections) => rejections,
            Err(_) => {
                panic!(
                    "A diagnostic selection summary cannot represent the complete candidate count. in complete, kind: {:?}, count: {:?}",
                    "rejections",
                    rejections.len()
                );
            }
        };

        diagnostic = diagnostic.with_arg(DiagnosticArg::selection_rejections(diagnostic_rejections));

        let retained_candidates = rejections
            .iter()
            .take(DiagnosticSelectionRejections::MAXIMUM)
            .map(SelectionRejectedCandidate::candidate)
            .cloned()
            .collect::<Vec<_>>();

        let related = match selection_candidate_locations(request, &retained_candidates, span) {
            Ok(related) => related,
            Err(error) => return CheckerOutcome::from_query_error(error),
        };

        for location in related {
            diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(
                DiagnosticRelatedLocationKind::SelectionCandidate,
                location,
            ));
        }

        match rejected_candidate_note(request, expression, rejections) {
            Ok(Some(note)) => diagnostic = diagnostic.with_note(note),
            Ok(None) => {}
            Err(error) => return CheckerOutcome::from_query_error(error),
        }
    }

    match failure {
        SelectionFailure::Ambiguous(_) => {
            diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::SelectionMustBeDisambiguated));
        }
        SelectionFailure::Unavailable | SelectionFailure::Incompatible(_) if let Some(note) = note => {
            diagnostic = diagnostic.with_note(note);
        }
        SelectionFailure::Inaccessible { .. } => {}
        SelectionFailure::Unavailable | SelectionFailure::Incompatible(_) | SelectionFailure::Recovered => {}
    }

    CheckerOutcome::complete(selection, DiagnosticBag::single(diagnostic))
}

/// Shows how to write the argument of a call that a candidate would take with a borrow or a `.*`, or says that the value
/// of a method call has to be mutable.
fn rejected_candidate_note<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    rejections: &[SelectionRejectedCandidate],
) -> CheckerQueryResult<Option<DiagnosticNote>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(expression) else {
        return Ok(None);
    };

    for rejection in rejections {
        if let SelectionCandidateRejectionReason::ReceiverCapability {
            required: ReceiverMode::Mutable,
            is_fixed_by_field,
            ..
        } = rejection.reason()
        {
            return Ok(Some(DiagnosticNote::new(if *is_fixed_by_field {
                DiagnosticNoteKind::MakeFieldMutable
            } else {
                DiagnosticNoteKind::MakeStorageMutable
            })));
        }

        let SelectionCandidateRejectionReason::CallableArgument(SelectionCallableArgumentRejection::Type {
            ordinal,
            expected,
            actual,
            ..
        }) = rejection.reason()
        else {
            continue;
        };

        let ordinal = usize::try_from(*ordinal).expect("an argument has a position in memory");
        let argument = call.arguments()[ordinal].expression();

        if let Some(note) = borrow_note(request, argument, *actual, *expected)? {
            return Ok(Some(note));
        }
    }

    Ok(None)
}

/// Reports the first argument without a name when the only candidate takes that argument only by name.
fn unnamed_argument_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    rejection: &SelectionRejectedCandidate,
) -> Result<Option<Diagnostic>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let (SelectionCandidateRejectionReason::CallableArgument(
        SelectionCallableArgumentRejection::PositionalUnavailable { ordinal, name: Some(name) },
    )
    | SelectionCandidateRejectionReason::ConstructionInput(
        SelectionConstructionInputRejection::PositionalUnavailable { ordinal, name: Some(name) },
    )) = rejection.reason()
    else {
        return Ok(None);
    };

    let ordinal = usize::try_from(*ordinal).expect("an argument has a position in memory");

    let argument = match request.view().expression(expression) {
        Some(BoundExpression::Call(call)) => call.arguments()[ordinal].expression(),
        Some(BoundExpression::StructConstruction(construction)) => construction.fields()[ordinal].expression(),
        Some(BoundExpression::BoxConstruction(construction)) => construction.arguments()[ordinal].expression(),
        bound => panic!("an expression with arguments must be a call or a construction: {bound:?}"),
    };

    let span = expression_span(request, argument);

    let mut diagnostic = Diagnostic::new(DiagnosticKind::CheckingUnnamedArgument, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UnnamedArgument, span))
        .with_arg(DiagnosticArg::referenced_name(name.clone()))
        .with_note(
            DiagnosticNote::new(DiagnosticNoteKind::NameArgument).with_arg(DiagnosticArg::named_argument(
                name.clone(),
                expression_snippet(request, argument),
            )),
        );

    for location in selection_candidate_locations(request, std::slice::from_ref(rejection.candidate()), span)? {
        diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::SelectionCandidate,
            location,
        ));
    }

    Ok(Some(diagnostic))
}

const fn failure_diagnostic_kind(failure: &SelectionFailure) -> Option<DiagnosticKind> {
    match failure {
        SelectionFailure::Unavailable => Some(DiagnosticKind::CheckingNoApplicableCandidate),
        SelectionFailure::Ambiguous(_) => Some(DiagnosticKind::CheckingAmbiguousCandidate),
        SelectionFailure::Inaccessible { .. } => None,
        SelectionFailure::Incompatible(_) => Some(DiagnosticKind::CheckingIncompatibleCandidate),
        SelectionFailure::Recovered => None,
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;

    use super::failure_diagnostic_kind;
    use crate::typing::selection::{SelectionFailure, SelectionInaccessibility};

    #[test]
    fn selection_failures_map_to_exact_structured_diagnostics() {
        let cases = [
            (
                SelectionFailure::Unavailable,
                Some(DiagnosticKind::CheckingNoApplicableCandidate),
            ),
            (
                SelectionFailure::Ambiguous([].into()),
                Some(DiagnosticKind::CheckingAmbiguousCandidate),
            ),
            (
                SelectionFailure::Inaccessible {
                    candidates: [].into(),
                    reason: SelectionInaccessibility::NotVisibleFromRequestingContext,
                },
                None,
            ),
            (
                SelectionFailure::Incompatible([].into()),
                Some(DiagnosticKind::CheckingIncompatibleCandidate),
            ),
            (SelectionFailure::Recovered, None),
        ];

        for (failure, expected) in cases {
            assert_eq!(failure_diagnostic_kind(&failure), expected);
        }
    }
}
