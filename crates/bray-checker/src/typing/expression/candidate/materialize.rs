use std::{borrow::Cow, collections::BTreeMap};

use bray_bound_tree::{BoundArgument, BoundCallableTarget, BoundExpression, BoundExpressionId, BoundResolvedCall};
use bray_diagnostics::DiagnosticBag;
use bray_symbols::{GenericConstraintsQuery, GenericParameterSymbolId, GenericTypeConstraintsQuery, TypeData, TypeId};

use super::super::generic_inference::{InferenceFailure, argument_parameters, infer_call_generic_arguments};
use super::super::template::{TemplateResolution, call_result, candidate_state, resolve_candidate_arguments};
use super::constraints::CandidateRejection;
use super::view::formed_views;
use crate::typing::inference::SessionProgress;
use crate::typing::selection::{InputMatch, argument_parameter_indices, construction_rejects_form, match_input};
use crate::{
    CallableCandidate, CallableCandidateState, CheckerQueryError, CheckerQueryResult, CheckerRequestContext,
    CheckerSemanticQueryProvider, CheckerUnitView,
};
use bray_bound_tree::CallableCandidateTemplate;

use super::constraints::admit_candidate;
use super::prepare::PreparedCall;
use super::resolved::with_member_selection;

pub(super) struct MaterializedCallCandidates<'prepared> {
    pub(super) candidates: Cow<'prepared, [CallableCandidate]>,
    pub(super) diagnostics: DiagnosticBag,
    /// The hint for a call whose candidates were all left out, from the first candidate whose disproven constraints
    /// have one, such as an integer arithmetic policy called with a type that isn't an integer type.
    pub(super) rejection_hint: Option<CandidateRejection>,
    /// The generic candidates that were left out because their parameters don't go with the arguments of the call. They
    /// say nothing about its types.
    pub(super) unfit: Vec<CallableCandidate>,
    /// The generic candidates that need the type of an argument that has none, with the generic parameters that the call
    /// leaves out.
    pub(super) undecided: Vec<(CallableCandidate, Vec<GenericParameterSymbolId>)>,
    /// Whether a generic candidate was left out for another reason than its parameters, for example because it is
    /// undecided.
    pub(super) is_incomplete: bool,
}

impl<'prepared> MaterializedCallCandidates<'prepared> {
    fn new<C: CheckerRequestContext + ?Sized>(
        request: CheckerUnitView<'_, C>,
        expression: BoundExpressionId,
        candidates: Cow<'prepared, [CallableCandidate]>,
        mut diagnostics: DiagnosticBag,
        rejection_hint: Option<CandidateRejection>,
    ) -> Self {
        crate::diagnostic::anchor_diagnostics(
            &mut diagnostics,
            bray_diagnostics::DiagnosticLabelKind::SelectionFailure,
            || Some(crate::diagnostic::expression_span(request, expression)),
        );

        Self {
            candidates,
            diagnostics,
            rejection_hint,
            unfit: Vec::new(),
            undecided: Vec::new(),
            is_incomplete: false,
        }
    }
}

/// Whether an argument of an overloaded call can't go to its parameter in a candidate whose generic arguments are open.
/// Parameters that don't depend on these arguments decide that, and the form of the others, such as an array.
fn rejects_argument<C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    call: BoundExpressionId,
    candidate: &CallableCandidate,
    arguments: &[BoundArgument],
) -> CheckerQueryResult<bool, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let formed_views = formed_views(request, types, arguments, std::slice::from_ref(candidate))?;

    let is_rejected =
        argument_parameters(request, call, candidate)
            .into_iter()
            .flatten()
            .any(|(argument, parameter)| {
                if !request.semantic_values().type_is_concrete(parameter) {
                    return construction_rejects_form(request, argument, parameter);
                }

                matches!(
                    match_input(request, types, argument, parameter, &formed_views, true, false),
                    InputMatch::Rejected(_)
                )
            });

    Ok(is_rejected)
}

/// Whether each argument of a call has a parameter in a candidate. In an overload, each parameter also needs an
/// argument. A candidate that isn't like that is never selected, whatever types the arguments get.
pub(super) fn takes_arguments<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    arguments: &[BoundArgument],
    is_overloaded: bool,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let TypeData::Callable(callable) = request.semantic_values().type_data(candidate.callable_type()) else {
        panic!("the type of a callable candidate must be callable: {candidate:?}");
    };

    argument_parameter_indices(arguments, callable.parameters(), callable.is_variadic())
        .is_ok_and(|indices| !is_overloaded || indices.flatten().count() == callable.parameters().len())
}

pub(super) fn dependency_progress<T, Upstream>(
    result: CheckerQueryResult<T, Upstream>,
) -> Result<SessionProgress<T>, CheckerQueryError<Upstream>> {
    match result {
        Ok(value) => Ok(SessionProgress::Complete(value)),
        Err(CheckerQueryError::Cancelled) => Ok(SessionProgress::Cancelled),
        Err(CheckerQueryError::Upstream(error)) => Err(CheckerQueryError::Upstream(error)),
    }
}

fn member_candidate_templates(member: &bray_bound_tree::MemberTarget) -> Vec<CallableCandidateTemplate> {
    let predicate = member.predicate_template().cloned().map(CallableCandidateTemplate::Predicate);

    member
        .callable_templates()
        .iter()
        .cloned()
        .map(|template| {
            CallableCandidateTemplate::Declaration(
                bray_bound_tree::CallableDeclarationCandidateTemplate::from_declaration(
                    template,
                    bray_bound_tree::CallableCandidateTemplateState::Visible,
                ),
            )
        })
        .chain(predicate)
        .collect()
}

pub(super) fn materialize_call_candidates<'prepared, C>(
    request: CheckerUnitView<'_, C>,
    types: &bray_bound_tree::CheckedExpressionTypes,
    prepared: &'prepared PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, bray_bound_tree::MemberTarget>,
    is_final: bool,
) -> CheckerQueryResult<Option<MaterializedCallCandidates<'prepared>>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(prepared.expression) else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in materialize_call_candidates"
        );
    };

    let member = member_targets.get(&call.callee());

    let arms = member.map(bray_bound_tree::MemberTarget::arms).unwrap_or_default();

    let mut member_templates = member.map(member_candidate_templates).unwrap_or_default();
    let from_member = member.is_some_and(bray_bound_tree::MemberTarget::is_overload) || !member_templates.is_empty();

    let mut rejection_hint = prepared.rejection_hint;

    if prepared.generic_candidates.is_empty() && prepared.values.is_empty() && !from_member {
        return Ok(Some(MaterializedCallCandidates::new(
            request,
            prepared.expression,
            Cow::Borrowed(&prepared.candidates),
            DiagnosticBag::new(),
            rejection_hint,
        )));
    }

    let mut candidates = if from_member {
        Vec::new()
    } else {
        prepared.candidates.clone()
    };

    let mut diagnostics = DiagnosticBag::new();
    let mut generic_arms = Vec::new();

    for arm in arms {
        let templates = member_candidate_templates(&arm.member);

        if templates.is_empty() {
            let candidate = arm_candidate(request, arm);

            admit_candidate(request, candidate, &mut candidates, &mut rejection_hint, &mut diagnostics)?;
        }

        generic_arms.extend(templates.iter().map(|_| arm));
        member_templates.extend(templates);
    }

    let templates = if from_member {
        &member_templates
    } else {
        &prepared.generic_candidates
    };

    // With several candidates, the reason of one of them doesn't say what is wrong with the call.
    let is_only_candidate =
        templates.len() == 1 && arms.is_empty() && candidates.is_empty() && prepared.values.is_empty();

    let arguments = resolve_candidate_arguments(request, templates, &mut diagnostics)?;

    let candidate_count = arms.len().max(candidates.len() + templates.len());
    let mut unfit = Vec::new();
    let mut undecided = Vec::new();

    // Nothing else uses the call while it is checked.
    let mut resolved = prepared.resolved.borrow_mut();

    for (position, (template, explicit)) in templates.iter().zip(arguments).enumerate() {
        let Some(TemplateResolution::Resolved(explicit)) = explicit else {
            continue;
        };

        let resolved = resolved.template(request, position, template, explicit)?;

        diagnostics.add_range(resolved.open_diagnostics.iter().cloned());

        let Some(open) = &resolved.open else {
            continue;
        };

        let parameters = resolved.omitted_parameters();
        let arm = generic_arms.get(position).copied();
        let member = arm.map(|arm| &arm.member).or(member);

        let of_arm = |candidate: &CallableCandidate| match arm {
            Some(arm) => candidate.clone().of_arm(arm),
            None => candidate.clone(),
        };

        let mut is_undecided = false;

        let (candidate, rejection) =
            match infer_call_generic_arguments(request, prepared.expression, open, parameters, types, is_final) {
                Ok(Some(inferred)) => {
                    let instance = resolved.instance(request, inferred, member)?;

                    diagnostics.add_range(instance.diagnostics.iter().cloned());

                    // The checks after this one use the same candidate, which shares its contents.
                    (instance.candidate.as_ref().map(of_arm), instance.rejection)
                }
                Ok(None) => (None, None),
                Err(failure) => {
                    is_undecided = matches!(failure, InferenceFailure::UntypedArgument);

                    (None, is_only_candidate.then_some(CandidateRejection::GenericArguments(failure)))
                }
            };

        let Some(open) = resolved.open.as_ref().filter(|_| candidate.is_none()) else {
            candidates.extend(candidate);

            continue;
        };

        let is_unfit = !takes_arguments(request, open, call.arguments(), !is_only_candidate)
            || is_undecided
                && !is_only_candidate
                && rejects_argument(request, types, prepared.expression, open, call.arguments())?;

        if !is_unfit {
            rejection_hint = rejection_hint.or(rejection);

            if is_undecided {
                undecided.push((of_arm(open), resolved.omitted_parameters().to_vec()));
            }
        } else {
            unfit.push(of_arm(open));
        }
    }

    if prepared.values.is_empty() || from_member {
        return Ok(Some(MaterializedCallCandidates {
            is_incomplete: candidates.len() + unfit.len() < candidate_count,
            unfit,
            undecided,
            ..MaterializedCallCandidates::new(
                request,
                prepared.expression,
                Cow::Owned(CallableCandidate::in_canonical_order(candidates)),
                diagnostics,
                rejection_hint,
            )
        }));
    }

    let Some(callee_type) = types.expression(call.callee()) else {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in materialize_call_candidates"
        );
    };

    if callee_type.is_recovered() {
        return Ok(None);
    }

    let data = request.semantic_values().type_data(callee_type.ty());

    let TypeData::Callable(callable) = data else {
        return Ok(Some(MaterializedCallCandidates::new(
            request,
            prepared.expression,
            Cow::Owned(candidates),
            diagnostics,
            rejection_hint,
        )));
    };

    let result = call_result(request, callable, callable.result());

    let target = match &prepared.anonymous_target {
        Some((anonymous, _)) => BoundCallableTarget::Anonymous(*anonymous),
        None => member
            .and_then(bray_bound_tree::MemberTarget::callable_instance)
            .map(|instance| member_call_target(instance, member, callee_type.ty()))
            .unwrap_or(BoundCallableTarget::Indirect(callee_type.ty())),
    };

    let witnesses = member
        .into_iter()
        .flat_map(bray_bound_tree::MemberTarget::witnesses)
        .map(|witness| witness.witness());

    let mut resolution = BoundResolvedCall::new(target, witnesses, result);

    if let Some((_, unit)) = &prepared.anonymous_target {
        resolution = resolution.with_anonymous_body(unit.clone(), callee_type.ty());
    }

    // Each materialized value candidate owns its reusable resolved-call description.
    for template in &prepared.values {
        let state = candidate_state(template.state());

        let candidate = match member.and_then(bray_bound_tree::MemberTarget::callable_signature) {
            Some(signature) => CallableCandidate::value(
                template.value(),
                resolution.clone(),
                callee_type.ty(),
                callable.result(),
                state,
            )
            .with_declaration(
                signature.clone(),
                member
                    .into_iter()
                    .flat_map(bray_bound_tree::MemberTarget::callable_defaults)
                    .copied(),
            ),
            None => CallableCandidate::value(
                template.value(),
                resolution.clone(),
                callee_type.ty(),
                callable.result(),
                state,
            ),
        };

        let candidate = with_member_selection(request, candidate, member);

        admit_candidate(request, candidate, &mut candidates, &mut rejection_hint, &mut diagnostics)?;
    }

    Ok(Some(MaterializedCallCandidates::new(
        request,
        prepared.expression,
        Cow::Owned(CallableCandidate::in_canonical_order(candidates)),
        diagnostics,
        rejection_hint,
    )))
}

/// Returns the candidate of an implementation whose member has no generic parameters of its own.
fn arm_candidate<C>(request: CheckerUnitView<'_, C>, arm: &bray_bound_tree::MemberArm) -> CallableCandidate
where
    C: CheckerRequestContext + ?Sized,
{
    let member = &arm.member;
    let signature = member.callable_signature().expect("an implementation provides a function");
    let instance = member.callable_instance().expect("an implementation provides a function");

    let TypeData::Callable(callable) = request.semantic_values().type_data(signature.callable_type()) else {
        panic!("the type of a function must be callable: {signature:?}");
    };

    let result = call_result(request, callable, callable.result());

    let candidate = CallableCandidate::new(
        arm.key.clone(),
        BoundResolvedCall::new(BoundCallableTarget::Declaration(instance), [], result),
        signature.clone(),
        member.callable_defaults().iter().copied(),
        CallableCandidateState::Available,
    );

    with_member_selection(request, candidate, Some(member)).of_arm(arm)
}

fn member_call_target(
    instance: bray_symbols::CallableInstanceData,
    member: Option<&bray_bound_tree::MemberTarget>,
    ty: TypeId,
) -> BoundCallableTarget {
    match member.and_then(bray_bound_tree::MemberTarget::trait_view_dispatch) {
        Some(dispatch) => BoundCallableTarget::TraitView {
            member: instance,
            slot: dispatch.method,
            defaults: dispatch.defaults,
            ty,
        },
        None => BoundCallableTarget::Declaration(instance),
    }
}
