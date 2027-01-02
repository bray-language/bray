use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, SelectedArgument, SemanticSelection, SemanticSelectionEntry,
};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticCondition, DiagnosticKind, DiagnosticLabel,
    DiagnosticLabelKind, DiagnosticName, DiagnosticNote, DiagnosticNoteKind, DiagnosticType, SeverityKind,
};
use bray_symbols::{CallableSignatureQuery, GenericConstraintsQuery, GenericTypeConstraintsQuery, TypeData, TypeId};

use super::super::built_in_operator::{self};
use super::super::generic_inference::InferenceFailure;
use super::super::pattern_reference::PreparedPatternReferences;
use crate::typing::inference::{ExpressionTypeInput, ExpressionTypeSession, SessionProgress, has_reported_part};
use crate::typing::representation::is_unsized;
use crate::typing::selection::CallableSelectionRequest;
use crate::{
    CallableCandidate, CandidateSelection, CheckerOutcome, CheckerQueryError, CheckerQueryResult,
    CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView,
};

use super::constraints::CandidateRejection;
use super::expectation::add_candidate_expectations;
use super::materialize::{dependency_progress, materialize_call_candidates, takes_arguments};
use super::missing_implementation::missing_implementation_error;
use super::prepare::{PreparedCall, SelectedExpressions};
use super::receiver::{is_qualifier, receiver_selection};
use super::rounds::CallRounds;
use super::uncallable::uncallable_diagnostic;
use super::view::formed_views;

pub(in crate::typing::expression) fn converge<C>(
    request: CheckerUnitView<'_, C>,
    prepared: &SelectedExpressions<'_>,
    session: &mut ExpressionTypeSession<'_, C>,
) -> Result<SessionProgress<()>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut rounds = CallRounds::new(request, prepared.calls.len());

    loop {
        if session.propagate().is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        // Propagation ends when it changes nothing more, so only a later step makes another round necessary.
        let revision = session.revision();

        built_in_operator::apply_evidence(request, prepared.built_in_operators(), session);

        let types = session.preview();

        built_in_operator::apply_operand_expectations(request, &types, prepared.built_in_operators(), session);

        rounds.start(&types, &prepared.calls, session);

        let calls = CallRounds::take(&mut rounds.expecting, &prepared.calls);

        if add_candidate_expectations(request, &types, &prepared.member_targets, calls, session)?.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        if session.revision() != revision {
            continue;
        }

        let calls = CallRounds::take(&mut rounds.selecting, &prepared.calls);

        if apply_selected_call_evidence(request, &types, &prepared.member_targets, calls, session)?.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        if session.revision() == revision {
            return Ok(SessionProgress::Complete(()));
        }
    }
}

fn apply_selected_call_evidence<'prepared, C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    member_targets: &BTreeMap<BoundExpressionId, bray_bound_tree::MemberTarget>,
    calls: impl IntoIterator<Item = &'prepared PreparedCall>,
    session: &mut ExpressionTypeSession<'_, C>,
) -> Result<SessionProgress<()>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    for prepared_call in calls {
        if request.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        let materialized = match dependency_progress(materialize_call_candidates(
            request,
            types,
            prepared_call,
            member_targets,
            session.is_final(prepared_call.expression),
        ))? {
            SessionProgress::Complete(materialized) => materialized,
            SessionProgress::Cancelled => return Ok(SessionProgress::Cancelled),
        };

        let Some(materialized) = materialized else {
            continue;
        };

        let candidates = &materialized.candidates;

        let outcome = select_prepared_call(
            request,
            types,
            prepared_call,
            member_targets,
            candidates,
            session.is_final(prepared_call.expression),
        );

        match outcome {
            CheckerOutcome::Complete(result) => {
                if let CandidateSelection::Selected(selection) = result.value() {
                    apply_selected_signature(request, prepared_call, candidates, selection, session)?;
                }
            }
            CheckerOutcome::Cancelled => return Ok(SessionProgress::Cancelled),
            CheckerOutcome::UpstreamFailure(error) => {
                return Err(CheckerQueryError::Upstream(error));
            }
        }
    }

    Ok(SessionProgress::Complete(()))
}

fn apply_selected_signature<C>(
    request: CheckerUnitView<'_, C>,
    prepared: &PreparedCall,
    candidates: &[CallableCandidate],
    selection: &bray_bound_tree::SelectedCall,
    session: &mut ExpressionTypeSession<'_, C>,
) -> Result<(), CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(prepared.expression) else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
        );
    };

    let Some(candidate) = candidates
        .iter()
        .find(|candidate| candidate.resolution() == selection.resolution())
    else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
        );
    };

    session.add_evidence(call.callee(), candidate.callable_type());

    let callable = request.semantic_values().type_data(candidate.callable_type());

    let TypeData::Callable(callable) = callable else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
        );
    };

    for argument in selection.arguments() {
        let SelectedArgument::Explicit { expression, parameter, ordinal, .. } = argument else {
            continue;
        };

        let Some(selected) = callable.parameters().get(*ordinal as usize) else {
            if callable.is_variadic() && parameter.is_none() {
                continue;
            }

            panic!(
                "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
            );
        };

        if let Some(parameter) = parameter {
            let Some(signature) = candidate.declaration_signature() else {
                panic!(
                    "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
                );
            };

            if signature
                .parameters()
                .get(*ordinal as usize)
                .is_none_or(|signature| signature.parameter() != *parameter)
            {
                panic!(
                    "Semantic-selection inputs do not describe the requested bound unit or operation category. in apply_selected_signature"
                );
            }
        }

        session.add_expectation(*expression, selected.ty());
    }

    session.add_evidence(prepared.expression, selection.resolution().result().ty());

    Ok(())
}

pub(in crate::typing::expression) fn final_selections<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    type_diagnostics: &mut DiagnosticBag,
    references: &PreparedPatternReferences,
    prepared: &SelectedExpressions<'_>,
    input: &ExpressionTypeInput,
) -> crate::CheckerQueryResult<Option<(Vec<SemanticSelectionEntry>, DiagnosticBag)>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut entries = Vec::new();
    let mut diagnostics = DiagnosticBag::new();

    for prepared_call in &prepared.calls {
        let materialized =
            match materialize_call_candidates(request, types, prepared_call, &prepared.member_targets, true) {
                Ok(materialized) => materialized,
                Err(CheckerQueryError::Cancelled) => return Ok(None),
                Err(CheckerQueryError::Upstream(error)) => {
                    return Err(CheckerQueryError::Upstream(error));
                }
            };

        let Some(materialized) = materialized else {
            continue;
        };

        diagnostics.add_range(materialized.diagnostics);

        let has_reported_argument = has_reported_argument(
            request,
            types,
            input,
            &references.deferred,
            || type_diagnostics.errors().chain(references.diagnostics.errors()),
            prepared_call,
        );

        let is_explained = has_reported_argument || has_recovered_member(request, types, prepared_call);

        // An unresolved name in the type of an argument has its own error.
        let has_unresolved_argument = call_arguments(request, prepared_call)
            .filter_map(|argument| types.expression(argument))
            .any(|argument| request.semantic_values().type_has_error(argument.ty()));

        // What is wrong with an argument says more than that some candidates have other parameters.
        let mut candidates = materialized.candidates;

        if materialized.is_incomplete
            && (has_reported_argument || materialized.rejections.hint.is_some())
            && let Some(BoundExpression::Call(call)) = request.view().expression(prepared_call.expression)
        {
            candidates
                .to_mut()
                .retain(|candidate| takes_arguments(request, candidate, call.arguments(), true));
        } else if !materialized.unfit.is_empty() {
            let fitting = candidates.into_owned().into_iter();

            candidates = CallableCandidate::in_canonical_order(fitting.chain(materialized.unfit)).into();
        }

        match select_prepared_call(request, types, prepared_call, &prepared.member_targets, &candidates, true) {
            CheckerOutcome::Complete(result) => {
                let (selection, selection_diagnostics) = result.into_parts();

                // The error about the argument also says why the call doesn't give its callee a type.
                if has_reported_argument && !matches!(selection, CandidateSelection::Selected(_)) {
                    remove_missing_types(request, type_diagnostics, call_callee(request, prepared_call));
                }

                // No candidate can take an argument without a fixed size. The argument has its own error.
                let takes_unsized = call_arguments(request, prepared_call)
                    .filter_map(|argument| types.expression(argument))
                    .any(|argument| is_unsized(request.semantic_values(), argument.ty()));

                let lacks_candidates = candidates.is_empty()
                    && materialized.rejections.unmet.is_empty()
                    && materialized.undecided.is_empty()
                    && !materialized.is_incomplete;

                // A candidate could still take the argument that has an error.
                let can_take_reported = has_reported_argument && !materialized.undecided.is_empty();

                for diagnostic in selection_diagnostics {
                    let is_rejected = diagnostic.kind() == DiagnosticKind::CheckingNoApplicableCandidate;

                    let is_mismatch = diagnostic.kind().rejects_every_candidate();

                    if (takes_unsized || can_take_reported) && is_mismatch {
                        continue;
                    }

                    // Nothing says what the call needs while its callee or an argument has no type.
                    let is_unexplained = matches!(
                        materialized.rejections.hint,
                        None | Some(CandidateRejection::GenericArguments(_))
                    );

                    if is_unexplained && is_rejected && is_explained {
                        continue;
                    }

                    // The call would have given its callee and its arguments their types.
                    remove_missing_types(
                        request,
                        type_diagnostics,
                        call_callee(request, prepared_call).chain(call_arguments(request, prepared_call)),
                    );

                    let missing = if is_mismatch && input.names_unimported() {
                        missing_implementation_error(
                            request,
                            types,
                            prepared_call,
                            &prepared.member_targets,
                            &materialized.rejections.unmet,
                            !is_rejected || materialized.rejections.hint.is_some(),
                        )?
                    } else {
                        None
                    };

                    // This error of the first check is what asks for the check that names a trait.
                    if input.names_unimported()
                        && missing.is_none()
                        && is_unexplained
                        && is_rejected
                        && has_unresolved_argument
                    {
                        continue;
                    }

                    diagnostics.add(match (missing, materialized.rejections.hint) {
                        (Some(missing), _) => missing,
                        (None, Some(rejection)) => explained(request, diagnostic, rejection)?,
                        (None, None) if is_rejected && lacks_candidates => {
                            uncallable_diagnostic(request, types, prepared_call, &prepared.member_targets)?
                                .unwrap_or(diagnostic)
                        }
                        (None, None) => diagnostic,
                    });
                }

                if let CandidateSelection::Selected(selection) = selection {
                    entries.push(SemanticSelectionEntry::new(
                        prepared_call.expression,
                        SemanticSelection::Call(selection),
                    ));
                }
            }
            CheckerOutcome::Cancelled => return Ok(None),
            CheckerOutcome::UpstreamFailure(error) => {
                return Err(CheckerQueryError::Upstream(error));
            }
        }
    }

    entries.extend(built_in_operator::selections(request, types, prepared.built_in_operators()));

    Ok(Some((entries, diagnostics)))
}

/// Removes the errors about some expressions of a call that have no type because the call selects no candidate.
fn remove_missing_types<C>(
    request: CheckerUnitView<'_, C>,
    type_diagnostics: &mut DiagnosticBag,
    expressions: impl IntoIterator<Item = bray_bound_tree::BoundExpressionId>,
) where
    C: CheckerRequestContext + ?Sized,
{
    let spans = expressions
        .into_iter()
        .map(|expression| Some(crate::diagnostic::expression_span(request, expression)))
        .collect::<Vec<_>>();

    let is_missing_type = |diagnostic: &Diagnostic| {
        diagnostic.kind() == DiagnosticKind::CheckingCannotInferExpressionType
            && spans.contains(&diagnostic.primary_span())
    };

    if type_diagnostics.iter().any(is_missing_type) {
        *type_diagnostics = std::mem::take(type_diagnostics)
            .into_iter()
            .filter(|diagnostic| !is_missing_type(diagnostic))
            .collect();
    }
}

fn call_callee<C>(
    request: CheckerUnitView<'_, C>,
    prepared: &PreparedCall,
) -> impl Iterator<Item = bray_bound_tree::BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let callee = match request.view().expression(prepared.expression) {
        Some(BoundExpression::Call(call)) => Some(call.callee()),
        _ => None,
    };

    callee.into_iter()
}

fn call_arguments<'unit, C>(
    request: CheckerUnitView<'unit, C>,
    prepared: &PreparedCall,
) -> impl Iterator<Item = bray_bound_tree::BoundExpressionId> + 'unit
where
    C: CheckerRequestContext + ?Sized,
{
    let arguments = match request.view().expression(prepared.expression) {
        Some(BoundExpression::Call(call)) => call.arguments(),
        _ => &[],
    };

    arguments.iter().map(bray_bound_tree::BoundArgument::expression)
}

/// Whether a call names a member that has no type. The error about the member says why.
fn has_recovered_member<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &PreparedCall,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(prepared.expression) else {
        return false;
    };

    matches!(request.view().expression(call.callee()), Some(BoundExpression::MemberAccess(_)))
        && types.expression(call.callee()).is_some_and(|result| result.is_recovered())
}

/// Whether an argument of a call has no type because of an error that is already reported.
fn has_reported_argument<'diagnostics, C, Errors>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    input: &ExpressionTypeInput,
    untyped_names: &BTreeSet<BoundExpressionId>,
    errors: impl Fn() -> Errors,
    prepared: &PreparedCall,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
    Errors: Iterator<Item = &'diagnostics Diagnostic>,
{
    let is_recovered = |id| types.expression(id).is_none_or(|result| result.is_recovered());

    // Name binding reports what it could not bind. A name that could be a variant is reported when no type is found
    // that has the variant, and a member when nothing has it.
    let has_reported_name = |id| match request.view().expression(id) {
        Some(BoundExpression::MemberAccess(_)) => is_recovered(id),
        _ if request.names_unqualified_variant(id) => is_recovered(id),
        bound => bound.is_some_and(BoundExpression::is_recovered),
    };

    // The selection of an operation reports its own error, and gives the operation a type with an error.
    let has_failed_operation = |id| input.evidence_of(id).any(|ty| request.semantic_values().type_has_error(ty));

    // The callee of a call has no type of its own when the call decides it, as for a generic method. A call with a type
    // has no error in its callee.
    let has_reported_callee = |id| match request.view().expression(id) {
        Some(BoundExpression::Call(call)) => is_recovered(id) && has_reported_name(call.callee()),
        _ => false,
    };

    call_arguments(request, prepared).any(|argument| {
        has_reported_name(argument)
            || has_reported_callee(argument)
            || is_recovered(argument)
                && (names_any(request, argument, untyped_names)
                    || has_reported_part(request, argument, errors())
                    || request
                        .view()
                        .expressions_in(argument)
                        .any(|(part, _)| has_reported_name(part) || has_failed_operation(part)))
    })
}

/// Whether an expression is one of some names, or has one of them in it.
fn names_any<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    names: &BTreeSet<BoundExpressionId>,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    names.iter().any(|name| {
        std::iter::successors(Some(*name), |part| request.view().expression_parent(*part))
            .any(|whole| whole == expression)
    })
}

/// Explains a call that found no candidate because the constraints of a candidate were disproven. A type condition
/// that a type of the call doesn't satisfy becomes the error itself.
fn explained<C>(
    request: CheckerUnitView<'_, C>,
    diagnostic: Diagnostic,
    rejection: CandidateRejection,
) -> crate::CheckerQueryResult<Diagnostic, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    if diagnostic.kind() != DiagnosticKind::CheckingNoApplicableCandidate {
        return Ok(diagnostic);
    }

    Ok(match rejection {
        CandidateRejection::Hint(hint) => diagnostic.with_note(DiagnosticNote::new(hint)),
        CandidateRejection::Condition { condition, subject } => {
            let span = diagnostic.primary_span().expect("a call without candidates has a span");

            Diagnostic::new(DiagnosticKind::CheckingTypeConditionNotSatisfied, SeverityKind::Error)
                .with_arg(DiagnosticArg::actual_type(crate::diagnostic_type(request.context(), subject)?))
                .with_arg(DiagnosticArg::declaration_name(DiagnosticName::of(&condition)))
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UnsatisfiedTypeCondition, span))
                .with_note(DiagnosticNote::new(DiagnosticNoteKind::CallNeedsTypeCondition))
        }
        CandidateRejection::UnequalTypes { actual, expected } => diagnostic.with_note(
            DiagnosticNote::new(DiagnosticNoteKind::GiveRequiredType)
                .with_arg(DiagnosticArg::actual_type(crate::diagnostic_type(request.context(), actual)?))
                .with_arg(DiagnosticArg::expected_type(crate::diagnostic_type(
                    request.context(),
                    expected,
                )?)),
        ),
        CandidateRejection::UnmetCondition { condition, declared } => {
            let described = crate::portable_condition::condition_over(request.context(), condition, &[])?;

            // The generic arguments can already decide the condition, and then only its declaration names it.
            let described = match described {
                DiagnosticCondition::Boolean(_) => {
                    crate::portable_condition::condition_over(request.context(), declared, &[])?
                }
                described => described,
            };

            diagnostic.with_note(
                DiagnosticNote::new(DiagnosticNoteKind::MeetGenericCondition)
                    .with_arg(DiagnosticArg::asserted_condition(described)),
            )
        }
        CandidateRejection::GenericArguments(InferenceFailure::UntypedArgument) => diagnostic,
        CandidateRejection::GenericArguments(InferenceFailure::Undecided(parameter)) => {
            let span = diagnostic.primary_span().expect("a call without candidates has a span");

            let DiagnosticType::TypeParameter(name) =
                crate::diagnostic::diagnostic_generic_parameter(request.context(), parameter.into_any())?
            else {
                return Ok(diagnostic);
            };

            Diagnostic::new(DiagnosticKind::CheckingUndecidedGenericArgument, SeverityKind::Error)
                .with_arg(DiagnosticArg::referenced_name(name))
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UndecidedGenericArgument, span))
                .with_note(DiagnosticNote::new(DiagnosticNoteKind::WriteGenericArguments))
        }
        CandidateRejection::GenericArguments(InferenceFailure::Unmatched { argument, parameter, actual }) => {
            let span = crate::diagnostic::expression_span(request, argument);

            let mismatch = Diagnostic::new(DiagnosticKind::CheckingIncompatibleExpressionType, SeverityKind::Error)
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::IncompatibleExpressionType, span))
                .with_arg(DiagnosticArg::expected_type(crate::diagnostic_type(
                    request.context(),
                    parameter,
                )?))
                .with_arg(DiagnosticArg::actual_type(crate::diagnostic_type(request.context(), actual)?));

            let expected = lent_parameter_type(request, parameter, actual);

            let note = match crate::diagnostic::borrow_note(request, argument, actual, expected)? {
                Some(note) => Some(note),
                None => crate::callable_contract_note(request.context(), actual, parameter)?,
            };

            match note {
                Some(note) => mismatch.with_note(note),
                None => mismatch,
            }
        }
    })
}

/// Returns the type of a parameter for an argument that it would take as a borrow. A parameter `&T` or `&List<T>` still
/// names its generic parameters.
fn lent_parameter_type<C>(request: CheckerUnitView<'_, C>, parameter: TypeId, actual: TypeId) -> TypeId
where
    C: CheckerRequestContext + ?Sized,
{
    let values = request.semantic_values();

    let TypeData::Borrow { kind, target } = values.type_data(parameter) else {
        return parameter;
    };

    let intern = |data| {
        values
            .intern_type(data)
            .unwrap_or_else(|error| panic!("the borrow of a checked type must be a type: {error:?}"))
    };

    let target = match (values.type_data(*target), values.type_data(actual)) {
        (_, TypeData::Borrow { .. }) => return parameter,
        (TypeData::TypeParameter(_), _) => actual,
        (TypeData::Slice(item), TypeData::Array { element, .. })
            if matches!(values.type_data(*item), TypeData::TypeParameter(_)) =>
        {
            intern(TypeData::Slice(*element))
        }
        (TypeData::Named { definition, .. }, TypeData::Named { definition: other, .. }) if definition == other => {
            actual
        }
        _ => return parameter,
    };

    intern(TypeData::Borrow { kind: *kind, target })
}

pub(super) fn select_prepared_call<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, bray_bound_tree::MemberTarget>,
    candidates: &[CallableCandidate],
    is_final: bool,
) -> CheckerOutcome<CandidateSelection<bray_bound_tree::SelectedCall>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let input = match call_selection_request(request, types, prepared, member_targets, candidates, is_final) {
        Ok(input) => input,
        Err(CheckerQueryError::Cancelled) => return CheckerOutcome::Cancelled,
        Err(CheckerQueryError::Upstream(error)) => {
            return CheckerOutcome::UpstreamFailure(error);
        }
    };

    crate::typing::selection::select_callable(request, types, &input, candidates)
}

/// Returns what the selection of one of `candidates` needs. The candidates themselves stay outside the request.
pub(super) fn call_selection_request<'call, C>(
    request: CheckerUnitView<'call, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &'call BTreeMap<BoundExpressionId, bray_bound_tree::MemberTarget>,
    candidates: &[CallableCandidate],
    is_final: bool,
) -> CheckerQueryResult<CallableSelectionRequest<'call>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(prepared.expression) else {
        panic!(
            "prepared callable selection {:?} must name a committed call",
            prepared.expression
        );
    };

    let member = member_targets.get(&call.callee());

    let receiver = member.filter(|member| member.is_callable_declaration()).and_then(|_| {
        match request.view().expression(call.callee()) {
            Some(BoundExpression::MemberAccess(member)) => Some(member.receiver()),
            Some(BoundExpression::TraitQualifiedMember(member)) => Some(member.receiver()),
            _ => None,
        }
    });

    let receiver = receiver
        .filter(|receiver| !is_qualifier(request, member_targets, *receiver))
        .map(|receiver| receiver_selection(request, types, member_targets, receiver))
        .transpose()?;

    Ok(CallableSelectionRequest {
        expression: prepared.expression,
        call,
        callee_member: member,
        receiver,
        formed_views: formed_views(request, types, call.arguments(), candidates)?,
        is_final,
    })
}
