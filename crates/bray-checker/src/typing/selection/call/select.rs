use std::cmp::Ordering;

use bray_bound_tree::{CheckedExpressionTypes, SelectedCall};

use crate::unit::assert_unit_inputs;
use crate::{CheckerQueryError, CheckerQueryResult, CheckerRequestContext, CheckerUnitView};

use super::super::{
    CallableCandidate, CallableCandidateState, CallableSelectionRequest, CandidateSelection,
    SelectionCandidateSignature, SelectionFailure, SelectionFailureCandidate, SelectionInaccessibility,
    SelectionRejectedCandidate,
};

use super::applicability::{
    CandidateApplicability, CandidateCheck, CandidateInput, check_candidate, check_candidate_applicability,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum CallableSelectionMode {
    Direct,
    Overload,
}

pub(in crate::typing::selection) fn select<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    input: &CallableSelectionRequest<'_>,
    candidates: &[CallableCandidate],
) -> Result<Option<CandidateSelection<SelectedCall>>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    if request.is_cancelled() {
        return Ok(None);
    }

    assert_unit_inputs(request, [("expression types", (types.unit(), types.kind()))]);

    let mode = callable_selection_mode(request, input);

    if candidates.windows(2).any(|pair| is_unordered(&pair[0], &pair[1])) {
        panic!(
            "Semantic-selection inputs do not describe the requested bound unit or operation category. in select: expression {:?}, candidate keys {:?}",
            input.expression,
            candidates.iter().map(CallableCandidate::key).collect::<Vec<_>>()
        );
    }

    let mut applicable = Vec::new();
    let mut inaccessible = Vec::new();
    let mut rejected = Vec::new();
    let mut has_recovered = false;

    let candidate_input = CandidateInput {
        types,
        mode,
        callee_member: input.callee_member,
        receiver: input.receiver,
        generic_arguments: input.call.generic_arguments(),
        arguments: input.call.arguments(),
        formed_views: &input.formed_views,
        is_final: input.is_final,
    };

    for candidate in candidates {
        if request.is_cancelled() {
            return Ok(None);
        }

        if candidate.state() == CallableCandidateState::Recovered {
            has_recovered = true;

            continue;
        }

        if candidate.state() == CallableCandidateState::Inaccessible {
            match check_candidate_applicability(
                request,
                candidate_input,
                candidate,
                &mut |_| {},
                &mut |_| {},
                &mut |_| {},
            )? {
                CandidateApplicability::Applicable { .. } => {
                    inaccessible.push(failure_candidate(candidate));
                }
                CandidateApplicability::Incompatible(reason) => {
                    rejected.push(SelectionRejectedCandidate::new(failure_candidate(candidate), reason))
                }
                CandidateApplicability::Recovered => has_recovered = true,
            }

            continue;
        }

        let Some(checked) = check_candidate(request, candidate_input, candidate)? else {
            return Ok(None);
        };

        match checked {
            CandidateCheck::Applicable(call) => applicable.push((candidate, call)),
            CandidateCheck::Incompatible(reason) => {
                rejected.push(SelectionRejectedCandidate::new(failure_candidate(candidate), reason))
            }
            CandidateCheck::Recovered => has_recovered = true,
        }
    }

    // A parameter whose type has an error takes each argument, so it says nothing about what the call means.
    if applicable.len() > 1 {
        let has_error =
            |candidate: &CallableCandidate| request.semantic_values().type_has_error(candidate.callable_type());

        if applicable.iter().all(|(candidate, _)| has_error(candidate)) {
            applicable.truncate(1);
        } else {
            applicable.retain(|(candidate, _)| !has_error(candidate));
        }
    }

    match applicable.len() {
        1 => Ok(Some(CandidateSelection::Selected(applicable.remove(0).1))),
        count if count > 1 => Ok(Some(CandidateSelection::Failed(SelectionFailure::Ambiguous(
            applicable
                .into_iter()
                .map(|(candidate, _)| failure_candidate(candidate))
                .collect(),
        )))),
        _ if !inaccessible.is_empty() => Ok(Some(CandidateSelection::Failed(SelectionFailure::Inaccessible {
            candidates: inaccessible.into(),
            reason: SelectionInaccessibility::NotVisibleFromRequestingContext,
        }))),
        _ if has_recovered => Ok(Some(CandidateSelection::Failed(SelectionFailure::Recovered))),
        _ if !rejected.is_empty() => Ok(Some(CandidateSelection::Failed(SelectionFailure::Incompatible(
            rejected.into(),
        )))),
        _ => Ok(Some(CandidateSelection::Failed(SelectionFailure::Unavailable))),
    }
}

/// Whether two candidates that follow each other break the order of candidates, or are the same one.
fn is_unordered(left: &CallableCandidate, right: &CallableCandidate) -> bool {
    match left.key().cmp(right.key()) {
        Ordering::Less => false,
        Ordering::Equal => left.arm() == right.arm(),
        Ordering::Greater => true,
    }
}

fn failure_candidate(candidate: &CallableCandidate) -> SelectionFailureCandidate {
    SelectionFailureCandidate::new(
        candidate.key().clone(),
        SelectionCandidateSignature::Callable {
            callable_type: candidate.callable_type(),
            result_type: candidate.result(),
        },
    )
}

pub(crate) fn viable_candidate_indices<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    input: &CallableSelectionRequest<'_>,
    candidates: &[CallableCandidate],
) -> CheckerQueryResult<Option<Vec<usize>>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    if request.is_cancelled() {
        return Ok(None);
    }

    assert_unit_inputs(request, [("expression types", (types.unit(), types.kind()))]);

    let mode = callable_selection_mode(request, input);
    let mut viable = Vec::new();

    let candidate_input = CandidateInput {
        types,
        mode,
        callee_member: input.callee_member,
        receiver: input.receiver,
        generic_arguments: input.call.generic_arguments(),
        arguments: input.call.arguments(),
        formed_views: &input.formed_views,
        is_final: input.is_final,
    };

    for (index, candidate) in candidates.iter().enumerate() {
        if request.is_cancelled() {
            return Ok(None);
        }

        if candidate.state() == CallableCandidateState::Recovered {
            continue;
        }

        match check_candidate_applicability(request, candidate_input, candidate, &mut |_| {}, &mut |_| {}, &mut |_| {})?
        {
            CandidateApplicability::Applicable { .. } | CandidateApplicability::Recovered => {
                viable.push(index);
            }
            CandidateApplicability::Incompatible(_) => {}
        }
    }

    Ok(Some(viable))
}

fn callable_selection_mode<C>(
    request: CheckerUnitView<'_, C>,
    input: &CallableSelectionRequest<'_>,
) -> CallableSelectionMode
where
    C: CheckerRequestContext + ?Sized,
{
    let callee = request
        .view()
        .expression(input.call.callee())
        .expect("committed call must have a callee");

    let is_overload = match callee {
        bray_bound_tree::BoundExpression::MemberAccess(member) => {
            member_selection_is_overload(input, member.receiver())
        }
        bray_bound_tree::BoundExpression::TraitQualifiedMember(member) => {
            member_selection_is_overload(input, member.receiver())
        }
        _ => {
            assert!(
                input.callee_member.is_none() && input.receiver.is_none(),
                "non-member call {:?} cannot carry a member receiver",
                input.expression
            );

            matches!(callee, bray_bound_tree::BoundExpression::Name(name) if matches!(name.target(), bray_bound_tree::BoundReferenceTarget::Surface(symbol) if symbol.kind() == bray_symbols::SymbolKind::CallableOverload))
        }
    };

    if is_overload {
        CallableSelectionMode::Overload
    } else {
        CallableSelectionMode::Direct
    }
}

fn member_selection_is_overload(
    input: &CallableSelectionRequest<'_>,
    receiver: bray_bound_tree::BoundExpressionId,
) -> bool {
    let Some(member) = input.callee_member else {
        assert!(
            input.receiver.is_none(),
            "unselected member call {:?} cannot carry a receiver",
            input.expression
        );

        return false;
    };

    // A type qualifier supplies no runtime receiver. Applicability checks whether one is required.
    if let Some(actual) = input.receiver {
        assert_eq!(
            Some(actual.expression()),
            member.is_callable_declaration().then_some(receiver),
            "member call {:?} must preserve its declaration receiver or stored callable value",
            input.expression
        );
    }

    member.is_overload()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use bray_bound_tree::{
        BoundArgument, BoundCallExpression, BoundCallResult, BoundCallableTarget, BoundExpression, BoundExpressionId,
        BoundGenericArgument, BoundMemberAccessExpression, BoundMemberSelector, BoundResolvedCall, BoundUnit,
        BoundUnitId, CheckedExpressionTypes, ConversionTarget, ExpressionTypeResult, ExpressionTypeStatus,
        MemberTarget, SelectedArgument, SelectedCall, SelectedConversion,
    };
    use bray_symbols::{
        CallableAbi, CallableConstness, CallableDefinitionId, CallableExecution, CallableInstanceData,
        CallableParameterData, CallableParameterDefaultProviderSymbolId, CallableParameterMode, CallableParameterName,
        CallableParameterSignature, CallableParameterSymbolId, CallablePosition, CallableSignature, CallableTrust,
        CallableTypeData, FunctionSymbolId, GenericArgument, GenericOwnerId, GenericParameterSymbolId,
        GenericSubstitutionData, GenericTypeParameterSymbolId, ReceiverMode, ReceiverParameterSignature,
        ReceiverParameterSymbolId, SymbolId, SymbolKind, TypeData, TypeId,
    };

    use crate::test_support::{
        TestCheckerContext, callable_entry, checked_expression_types, declaration_key, expression_unit, nullable_type,
        push_expression, semantic_values, symbol_name, tuple_type,
    };
    use crate::typing::selection::{CallableSelectionRequest, select_callable};
    use crate::{
        CallableCandidate, CallableCandidateState, CandidateSelection, CheckerUnitView, ReceiverCapability,
        ReceiverSelection, SelectionFailure,
    };

    #[test]
    fn direct_calls_map_named_arguments_before_declaration_order_defaults() {
        let fixture = call_fixture(BoundUnitId::new(70), true);
        let candidate = callable_candidate(1, fixture.value_type, true);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        assert!(result.diagnostics().is_empty());

        let CandidateSelection::Selected(call) = result.value() else {
            panic!("one direct callable must be selected");
        };

        assert_eq!(call.abi(), CallableAbi::C);

        assert_eq!(
            call.arguments(),
            [
                SelectedArgument::Explicit {
                    expression: fixture.argument,
                    parameter: Some(parameter(2)),
                    ordinal: 1,
                    reborrow: None,
                    conversion: SelectedConversion::new(
                        fixture.value_type,
                        fixture.value_type,
                        ConversionTarget::Identity,
                    ),
                },
                SelectedArgument::Default {
                    parameter: parameter(1),
                    ordinal: 0,
                    provider: default_provider(1),
                    ty: fixture.value_type,
                },
            ]
        );
    }

    #[test]
    fn direct_calls_initialize_nullable_parameters_from_present_values() {
        let fixture = call_fixture(BoundUnitId::new(91), true);
        let nullable = nullable_type(fixture.value_type);

        let candidate =
            callable_candidate_with_types(1, nullable, fixture.value_type, true, CallableCandidateState::Available);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        let CandidateSelection::Selected(call) = result.value() else {
            panic!("call with a present nullable argument must be selected");
        };

        assert!(matches!(
            call.arguments(),
            [
                SelectedArgument::Explicit {
                    conversion,
                    ordinal: 1,
                    ..
                },
                SelectedArgument::Default { ordinal: 0, .. },
            ] if conversion == &SelectedConversion::new(
                fixture.value_type,
                nullable,
                ConversionTarget::NullablePresent,
            )
        ));
    }

    #[test]
    fn overload_selection_accepts_arms_with_defaults_for_omitted_parameters() {
        let fixture = overload_call_fixture(BoundUnitId::new(71), true);
        let candidate = callable_candidate(1, fixture.value_type, true);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        let CandidateSelection::Selected(call) = result.value() else {
            panic!("an arm with a default for the omitted parameter must be selected");
        };

        assert!(matches!(
            call.arguments(),
            [
                SelectedArgument::Explicit { ordinal: 1, .. },
                SelectedArgument::Default { ordinal: 0, .. }
            ]
        ));
    }

    #[test]
    fn overload_selection_does_not_use_candidate_result_types() {
        let fixture = call_fixture(BoundUnitId::new(77), true);
        let other_result = tuple_type([fixture.value_type]);

        let first = callable_candidate_with_types(
            1,
            fixture.value_type,
            fixture.value_type,
            true,
            CallableCandidateState::Available,
        );

        let second =
            callable_candidate_with_types(2, fixture.value_type, other_result, true, CallableCandidateState::Available);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[first, second]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Ambiguous(_))
        ));
    }

    #[test]
    fn positional_arguments_require_positional_parameter_permission() {
        let fixture = call_fixture(BoundUnitId::new(72), false);
        let candidate = callable_candidate(1, fixture.value_type, false);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Incompatible(_))
        ));
    }

    #[test]
    fn generic_argument_arity_accepts_omitted_inferred_arguments() {
        let fixture = call_fixture(BoundUnitId::new(79), false);
        let generic_argument = BoundGenericArgument::new(fixture.unit.key().source());

        let target = BoundCallableTarget::Declaration(generic_callable_instance(5, fixture.value_type));

        let context = TestCheckerContext::new(false);
        let entry = callable_entry(fixture.unit.key());

        let request = CheckerUnitView::new(&fixture.unit, &entry, &context);

        assert!(matches!(
            crate::typing::selection::call::applicability::generic_arguments_are_compatible(
                request,
                &[generic_argument],
                target
            ),
            crate::typing::selection::call::applicability::Compatibility::Yes
        ));

        assert!(matches!(
            crate::typing::selection::call::applicability::generic_arguments_are_compatible(request, &[], target),
            crate::typing::selection::call::applicability::Compatibility::Yes
        ));
    }

    #[test]
    #[should_panic(expected = "must preserve its declaration receiver or stored callable value")]
    fn method_requests_require_the_bound_callee_receiver() {
        let fixture = method_call_fixture(BoundUnitId::new(78));
        let context = TestCheckerContext::new(false);
        let entry = callable_entry(fixture.unit.key());

        let request = CheckerUnitView::new(&fixture.unit, &entry, &context);

        let member = FunctionSymbolId::from_symbol_id(SymbolId::new(4));

        let member = MemberTarget::new(member.into(), fixture.value_type, []);

        let input = CallableSelectionRequest {
            callee_member: Some(&member),
            receiver: Some(ReceiverSelection::new(fixture.unrelated_receiver, ReceiverCapability::Shared)),
            ..call_request(&fixture.unit, fixture.call)
        };

        let _ = super::select(request, &fixture.types, &input, &[]);
    }

    #[test]
    fn method_selection_retains_the_checked_receiver_mapping() {
        let fixture = method_call_fixture(BoundUnitId::new(80));
        let member = FunctionSymbolId::from_symbol_id(SymbolId::new(4));

        let member = MemberTarget::new(member.into(), fixture.value_type, []);

        let input = CallableSelectionRequest {
            callee_member: Some(&member),
            receiver: Some(ReceiverSelection::new(fixture.receiver, ReceiverCapability::Shared)),
            ..call_request(&fixture.unit, fixture.call)
        };

        let candidate = method_candidate(1, fixture.value_type);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        let CandidateSelection::Selected(call) = result.value() else {
            panic!("applicable method must be selected");
        };

        let Some(receiver) = call.receiver() else {
            panic!("method selection must retain its receiver");
        };

        assert_eq!(receiver.expression(), fixture.receiver);
        assert_eq!(receiver.parameter(), receiver_parameter());

        assert_eq!(receiver.source_type(), fixture.value_type);
        assert_eq!(receiver.target_type(), fixture.value_type);
    }

    #[test]
    fn inaccessible_candidates_are_reported_only_when_otherwise_applicable() {
        let fixture = call_fixture(BoundUnitId::new(73), true);

        let applicable =
            callable_candidate_with_state(1, fixture.value_type, true, CallableCandidateState::Inaccessible);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[applicable]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Inaccessible { .. })
        ));

        let incompatible_type = tuple_type([fixture.value_type]);

        let incompatible = callable_candidate_with_types(
            2,
            incompatible_type,
            fixture.value_type,
            true,
            CallableCandidateState::Inaccessible,
        );

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[incompatible]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Incompatible(_))
        ));
    }

    #[test]
    fn a_call_without_candidates_is_unavailable() {
        let fixture = call_fixture(BoundUnitId::new(74), true);
        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Unavailable)
        ));
    }

    #[test]
    fn recovered_candidates_preserve_recovery() {
        let fixture = call_fixture(BoundUnitId::new(75), true);

        let candidate = callable_candidate_with_state(1, fixture.value_type, true, CallableCandidateState::Recovered);

        let input = call_request(&fixture.unit, fixture.call);
        let result = select(&fixture.unit, &fixture.types, &input, &[candidate]);

        assert!(matches!(
            result.value(),
            CandidateSelection::Failed(SelectionFailure::Recovered)
        ));

        assert!(result.diagnostics().is_empty());
    }

    #[test]
    fn cancellation_publishes_no_selection_or_diagnostics() {
        let fixture = call_fixture(BoundUnitId::new(76), true);
        let candidate = callable_candidate(1, fixture.value_type, true);
        let input = call_request(&fixture.unit, fixture.call);
        let context = TestCheckerContext::new(true);

        let outcome = select_outcome(&fixture.unit, &fixture.types, &input, &[candidate], &context);

        assert_eq!(outcome, crate::CheckerOutcome::Cancelled);
    }

    struct CallFixture {
        unit: BoundUnit,
        types: CheckedExpressionTypes,
        call: BoundExpressionId,
        argument: BoundExpressionId,
        value_type: TypeId,
    }

    struct MethodCallFixture {
        unit: BoundUnit,
        types: CheckedExpressionTypes,
        call: BoundExpressionId,
        receiver: BoundExpressionId,
        unrelated_receiver: BoundExpressionId,
        value_type: TypeId,
    }

    fn call_request(unit: &BoundUnit, expression: BoundExpressionId) -> CallableSelectionRequest<'_> {
        let Some(BoundExpression::Call(call)) = unit.view().expression(expression) else {
            panic!("test request must name a call");
        };

        CallableSelectionRequest {
            expression,
            call,
            callee_member: None,
            receiver: None,
            formed_views: BTreeSet::new(),
            is_final: false,
        }
    }

    fn call_fixture(unit: BoundUnitId, named_argument: bool) -> CallFixture {
        call_fixture_with_kind(unit, named_argument, SymbolKind::Function)
    }

    fn overload_call_fixture(unit: BoundUnitId, named_argument: bool) -> CallFixture {
        call_fixture_with_kind(unit, named_argument, SymbolKind::CallableOverload)
    }

    fn call_fixture_with_kind(unit: BoundUnitId, named_argument: bool, callee_kind: SymbolKind) -> CallFixture {
        let value_type = tuple_type([]);

        let (unit, expressions) = expression_unit(unit, |tree, origin| {
            let callee = push_expression(tree, callable_name_expression(origin, callee_kind));

            let argument =
                push_expression(tree, crate::test_support::integer_literal_expression(origin, Some(value_type)));

            let name = named_argument.then(|| symbol_name("second"));

            let call = push_expression(
                tree,
                BoundExpression::Call(BoundCallExpression::pending(
                    origin,
                    callee,
                    [],
                    [BoundArgument::new(argument, name, false)],
                )),
            );

            vec![callee, argument, call]
        });

        let result = ExpressionTypeResult::new(value_type, ExpressionTypeStatus::Valid);
        let types = checked_expression_types(&unit, expressions.iter().copied(), result);

        CallFixture {
            call: expressions[2],
            argument: expressions[1],
            unit,
            types,
            value_type,
        }
    }

    fn method_call_fixture(unit: BoundUnitId) -> MethodCallFixture {
        let value_type = tuple_type([]);

        let (unit, expressions) = expression_unit(unit, |tree, origin| {
            let receiver =
                push_expression(tree, crate::test_support::integer_literal_expression(origin, Some(value_type)));

            let unrelated_receiver =
                push_expression(tree, crate::test_support::integer_literal_expression(origin, Some(value_type)));

            let callee = push_expression(
                tree,
                BoundExpression::MemberAccess(BoundMemberAccessExpression::new(
                    origin,
                    receiver,
                    Some(BoundMemberSelector::Name(symbol_name("method"))),
                    None,
                    false,
                    bray_symbols::NameAccess::Local,
                )),
            );

            let call = push_expression(
                tree,
                BoundExpression::Call(BoundCallExpression::pending(origin, callee, [], [])),
            );

            vec![receiver, unrelated_receiver, callee, call]
        });

        let result = ExpressionTypeResult::new(value_type, ExpressionTypeStatus::Valid);
        let types = checked_expression_types(&unit, expressions.iter().copied(), result);

        MethodCallFixture {
            call: expressions[3],
            receiver: expressions[0],
            unrelated_receiver: expressions[1],
            unit,
            types,
            value_type,
        }
    }

    fn callable_name_expression(origin: bray_bound_tree::BoundNodeOrigin, kind: SymbolKind) -> BoundExpression {
        let target = match kind {
            SymbolKind::CallableOverload => {
                bray_symbols::CallableOverloadSymbolId::from_symbol_id(SymbolId::new(0)).into()
            }
            _ => FunctionSymbolId::from_symbol_id(SymbolId::new(0)).into(),
        };

        BoundExpression::Name(bray_bound_tree::BoundNameExpression::new(
            origin,
            bray_bound_tree::BoundReferenceTarget::Surface(target),
            None,
            false,
            bray_symbols::NameAccess::Local,
        ))
    }

    fn callable_candidate(declaration: u32, value_type: TypeId, two_parameters: bool) -> CallableCandidate {
        callable_candidate_with_state(declaration, value_type, two_parameters, CallableCandidateState::Available)
    }

    fn method_candidate(declaration: u32, value_type: TypeId) -> CallableCandidate {
        let callable_type = semantic_values()
            .intern_type(TypeData::Callable(CallableTypeData::new(
                [],
                value_type,
                CallableConstness::Runtime,
                CallableTrust::Safe,
                CallableAbi::Bray,
                CallableExecution::Synchronous,
            )))
            .unwrap_or_else(|error| panic!("method callable type must intern: {error:?}"));

        let signature = CallableSignature::new(
            callable_type,
            Some(ReceiverParameterSignature::new(
                receiver_parameter(),
                value_type,
                ReceiverMode::Shared,
            )),
            [],
            value_type,
        );

        let resolution = BoundResolvedCall::new(
            BoundCallableTarget::Indirect(callable_type),
            [],
            BoundCallResult::Immediate(value_type),
        );

        CallableCandidate::new(
            declaration_key(SymbolKind::Function, declaration),
            resolution,
            signature,
            [],
            CallableCandidateState::Available,
        )
    }

    fn callable_candidate_with_state(
        declaration: u32,
        value_type: TypeId,
        two_parameters: bool,
        state: CallableCandidateState,
    ) -> CallableCandidate {
        callable_candidate_with_types(declaration, value_type, value_type, two_parameters, state)
    }

    fn callable_candidate_with_types(
        declaration: u32,
        parameter_type: TypeId,
        result_type: TypeId,
        two_parameters: bool,
        state: CallableCandidateState,
    ) -> CallableCandidate {
        let parameters = if two_parameters {
            vec![
                parameter_data("first", CallablePosition::NamedOnly, parameter_type),
                parameter_data("second", CallablePosition::NamedOnly, parameter_type),
            ]
        } else {
            vec![parameter_data(
                "first",
                CallablePosition::NamedOnly,
                parameter_type,
            )]
        };

        let callable_type = CallableTypeData::new(
            parameters,
            result_type,
            CallableConstness::Runtime,
            CallableTrust::Safe,
            CallableAbi::C,
            CallableExecution::Synchronous,
        );

        let callable_type = match semantic_values().intern_type(TypeData::Callable(callable_type)) {
            Ok(callable_type) => callable_type,
            Err(error) => panic!("callable test type must be valid: {error:?}"),
        };

        let signatures = if two_parameters {
            vec![
                CallableParameterSignature::new(parameter(1), parameter_type),
                CallableParameterSignature::new(parameter(2), parameter_type),
            ]
        } else {
            vec![CallableParameterSignature::new(
                parameter(1),
                parameter_type,
            )]
        };

        let signature = CallableSignature::new(callable_type, None, signatures, result_type);

        let defaults = two_parameters.then_some((parameter(1), default_provider(1))).into_iter();

        let resolution = BoundResolvedCall::new(
            BoundCallableTarget::Indirect(callable_type),
            [],
            BoundCallResult::Immediate(result_type),
        );

        CallableCandidate::new(
            declaration_key(SymbolKind::Function, declaration),
            resolution,
            signature,
            defaults,
            state,
        )
    }

    fn parameter_data(name: &str, position: CallablePosition, ty: TypeId) -> CallableParameterData {
        let Some(name) = CallableParameterName::try_new(name) else {
            panic!("test parameter name must be valid");
        };

        CallableParameterData::new(name, position, CallableParameterMode::Immutable, ty)
    }

    fn receiver_parameter() -> ReceiverParameterSymbolId {
        ReceiverParameterSymbolId::from_symbol_id(SymbolId::new(3))
    }

    fn select(
        unit: &BoundUnit,
        types: &CheckedExpressionTypes,
        input: &CallableSelectionRequest<'_>,
        candidates: &[CallableCandidate],
    ) -> bray_diagnostics::DiagnosticResult<CandidateSelection<SelectedCall>> {
        let context = TestCheckerContext::new(false);

        match select_outcome(unit, types, input, candidates, &context) {
            crate::CheckerOutcome::Complete(result) => result,
            other => panic!("call selection must complete: {other:?}"),
        }
    }

    fn select_outcome<'unit>(
        unit: &'unit BoundUnit,
        types: &CheckedExpressionTypes,
        input: &CallableSelectionRequest<'_>,
        candidates: &[CallableCandidate],
        context: &'unit TestCheckerContext,
    ) -> crate::CheckerOutcome<CandidateSelection<SelectedCall>> {
        let entry = callable_entry(unit.key());

        let request = CheckerUnitView::new(unit, &entry, context);

        select_callable(request, types, input, candidates)
    }

    fn parameter(index: u32) -> CallableParameterSymbolId {
        CallableParameterSymbolId::from_symbol_id(SymbolId::new(index))
    }

    fn generic_callable_instance(declaration: u32, argument: TypeId) -> CallableInstanceData {
        let function = FunctionSymbolId::from_symbol_id(SymbolId::new(declaration));

        let Some(owner) = GenericOwnerId::try_new(function.into()) else {
            panic!("function must support generic substitutions");
        };

        let parameter = GenericTypeParameterSymbolId::from_symbol_id(SymbolId::new(100));

        let substitution = GenericSubstitutionData::try_new(
            owner,
            [GenericParameterSymbolId::from(parameter)],
            [GenericArgument::Type(argument)],
        );

        let substitution = match substitution {
            Ok(substitution) => substitution,
            Err(error) => panic!("generic callable substitution must validate: {error:?}"),
        };

        let substitution = match semantic_values().intern_generic_substitution(substitution) {
            Ok(substitution) => substitution,
            Err(error) => panic!("generic callable substitution must be interned: {error:?}"),
        };

        let Some(definition) = CallableDefinitionId::try_new(function.into()) else {
            panic!("function must be a callable definition");
        };

        CallableInstanceData::new(definition, substitution)
    }

    fn default_provider(index: u32) -> CallableParameterDefaultProviderSymbolId {
        CallableParameterDefaultProviderSymbolId::from_symbol_id(SymbolId::new(10 + index))
    }
}
