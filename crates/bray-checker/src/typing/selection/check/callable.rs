use bray_bound_tree::{BoundCallExpression, BoundExpression, CheckedExpressionTypes, SelectedCall};
use bray_diagnostics::{DiagnosticNote, DiagnosticNoteKind, DiagnosticSelectionKind};
use bray_symbols::TypeData;

use super::outcome::complete;
use crate::typing::selection::{
    CallableCandidate, CallableSelectionRequest, CandidateSelection, ReceiverCapability,
    SelectionCandidateRejectionReason, SelectionFailure, call,
};
use crate::{CheckerOutcome, CheckerRequestContext, CheckerUnitView};

pub(crate) fn select_callable<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    input: &CallableSelectionRequest<'_>,
    candidates: &[CallableCandidate],
) -> CheckerOutcome<CandidateSelection<SelectedCall>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    match call::select(request, types, input, candidates) {
        Ok(Some(selection)) => {
            let note = consumes_borrowed_view(request, types, input.call, &selection)
                .then(|| DiagnosticNote::new(DiagnosticNoteKind::ConsumeOwnedView));

            complete(request, input.expression, DiagnosticSelectionKind::Callable, selection, note)
        }
        Ok(None) => CheckerOutcome::Cancelled,
        Err(error) => CheckerOutcome::from_query_error(error),
    }
}

/// Whether a call failed because its method consumes the value of a trait view that the receiver only borrows.
fn consumes_borrowed_view<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    call: &BoundCallExpression,
    selection: &CandidateSelection<SelectedCall>,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let CandidateSelection::Failed(SelectionFailure::Incompatible(rejections)) = selection else {
        return false;
    };

    let needs_owner = rejections.iter().any(|rejection| {
        matches!(
            rejection.reason(),
            SelectionCandidateRejectionReason::ReceiverCapability {
                provided: ReceiverCapability::Shared | ReceiverCapability::Mutable,
                required,
                ..
            } if required.consumes()
        )
    });

    let Some(BoundExpression::MemberAccess(member)) = request.view().expression(call.callee()) else {
        return false;
    };

    let Some(receiver) = types.expression(member.receiver()) else {
        return false;
    };

    let values = request.semantic_values();
    let mut ty = receiver.ty();

    while let TypeData::Borrow { target, .. } | TypeData::OwnedIndirection { target, .. } = values.type_data(ty) {
        ty = *target;
    }

    needs_owner && matches!(values.type_data(ty), TypeData::TraitView(_))
}
