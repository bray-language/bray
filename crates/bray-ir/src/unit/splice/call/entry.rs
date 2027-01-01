use super::super::mapping::{LocalIds, concrete_type, copy_unit_layout, predict_results};
use super::control::{InlineExits, copy_inline_body, copy_operation, store};
use super::values::InlineValues;
use crate::unit::local_id_remap::{MirLocalIdMapping, remap_terminator};
use crate::{
    MirAsyncOperation, MirBlock, MirBlockId, MirBlockKind, MirCall, MirCapacityError, MirEdge, MirOperand,
    MirOperationId, MirOperationKind, MirOutgoingOwner, MirPlace, MirStorageId, MirStorageKind, MirTerminatorKind,
    MirUnit, MirUnitBuilder, MirUnitKind,
};
use bray_mir_construction::MirConstructionCapability;
use bray_symbols::TypeId;
use std::collections::BTreeMap;

/// How an inlined callee receives its call arguments.
#[derive(Clone, Copy, Debug)]
pub enum MirInlineParameters<'a> {
    /// Arguments replace the callee's parameter reads directly.
    ///
    /// The caller supplies the scalar-body eligibility proof: parameter reads have no projections or
    /// address uses, and the body has only ordinary scalar control flow.
    Scalar,
    /// Arguments are stored into the callee's parameter storage, which retains borrowed projections.
    /// The callee's callable references are replaced by their concrete references.
    Stored {
        callables: &'a BTreeMap<crate::MirCallableReference, crate::MirCallableReference>,
    },
}

/// Splices a checked synchronous callee into a direct call and its outcome continuations.
///
/// The caller supplies the callee's concrete semantic types. Explicit abnormal exits transfer reports into
/// the original caller's failure edges, after the callee's own cleanup has completed.
pub fn inline_call(
    _capability: MirConstructionCapability,
    caller: &MirUnit,
    site: MirOperationId,
    callee: &MirUnit,
    concrete_types: &BTreeMap<TypeId, TypeId>,
    caller_types: &BTreeMap<TypeId, TypeId>,
    passing: MirInlineParameters<'_>,
) -> Result<Option<MirUnit>, MirCapacityError> {
    let unchanged = BTreeMap::new();

    let Some((block, _)) = caller.blocks_with_ids().find(|(_, block)| block.operations().contains(&site)) else {
        return Ok(None);
    };

    let Some(splice) = CallSplice::new(caller, (block, site), callee, concrete_types, caller_types, passing) else {
        return Ok(None);
    };

    let Spliced { mut builder, caller_ids, .. } = splice_calls(caller, &[splice], &unchanged)?;

    if let Some(descriptor) = caller.frame_descriptor() {
        let mut descriptor = descriptor.clone();

        descriptor.remap_local_ids(&caller_ids);
        builder.set_frame_descriptor(descriptor);
    }

    let inlined = builder.finish(caller_ids.block(caller.entry()));

    // An invalid unit is a bug of the compiler. CI finds it, because it builds the compiler with debug assertions.
    if cfg!(debug_assertions)
        && let Err(error) = inlined.validate()
    {
        panic!(
            "call splice must preserve valid MIR for caller {:?}, callee {:?}, site {:?}: {error}",
            caller.key(),
            callee.key(),
            site
        );
    }

    Ok(Some(inlined))
}

/// A caller with the bodies of its callees, before its descriptor and entry are set.
pub(super) struct Spliced<'types> {
    pub(super) builder: MirUnitBuilder,
    pub(super) caller_ids: LocalIds<'types>,
    /// The identities of each callee, in the order of the calls.
    pub(super) callee_ids: Vec<LocalIds<'types>>,
}

/// A call that the body of its callee can replace.
pub(super) struct CallSplice<'unit> {
    block: MirBlockId,
    site: MirOperationId,
    call: &'unit MirCall,
    callee: &'unit MirUnit,
    concrete_types: &'unit BTreeMap<TypeId, TypeId>,
    passing: MirInlineParameters<'unit>,
    /// The callee's storage for each parameter.
    parameters: BTreeMap<u32, MirStorageId>,
    /// How many arguments need a conversion between equal types.
    conversions: usize,
    exits: InlineExits<'unit>,
    /// How the caller continues after the call.
    continuation: MirTerminatorKind,
}

impl<'unit> CallSplice<'unit> {
    /// Returns `None` when the callee can't replace the call.
    pub(super) fn new(
        caller: &'unit MirUnit,
        (block, site): (MirBlockId, MirOperationId),
        callee: &'unit MirUnit,
        concrete_types: &'unit BTreeMap<TypeId, TypeId>,
        caller_types: &BTreeMap<TypeId, TypeId>,
        passing: MirInlineParameters<'unit>,
    ) -> Option<Self> {
        let call_block = caller.block(block).expect("a call belongs to a block of its caller");
        let operation = caller.operation(site).expect("call site exists");

        let MirOperationKind::Call(call) = operation.kind() else {
            return None;
        };

        let result = operation.result().map(|value| (value, call.result().ty()));
        let last = call_block.operations().last() == Some(&site);

        let (continuation, exits) = match call_block.terminator().kind() {
            MirTerminatorKind::CheckCallOutcome { completed, panicked, cancelled, .. } if last => (
                MirTerminatorKind::Goto(completed.clone()),
                InlineExits { result, failure: Some((panicked, cancelled)) },
            ),
            kind if !call.may_propagate_panic() => (kind.clone(), InlineExits { result, failure: None }),
            _ => return None,
        };

        let parameters = callee
            .storages_with_ids()
            .filter_map(|(id, storage)| match storage.kind() {
                MirStorageKind::Parameter(position) => Some((*position, id)),
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();

        let conversions = matched_arguments(caller, callee, call, &parameters, concrete_types, caller_types)?;

        body_is_compatible(caller, callee, call_block.kind(), concrete_types, exits).then_some(Self {
            block,
            site,
            call,
            callee,
            concrete_types,
            passing,
            parameters,
            conversions,
            exits,
            continuation,
        })
    }

    fn has_scalar_parameters(&self) -> bool {
        matches!(self.passing, MirInlineParameters::Scalar)
    }
}

/// The place of one callee in the spliced body.
struct Place<'types> {
    callee_ids: LocalIds<'types>,
    /// The block where the caller continues after the call.
    join: MirBlockId,
    values: InlineValues,
}

/// Copies a caller and the callees of some of its calls into one body and connects them at the calls. Each call is in a
/// block of its own.
pub(super) fn splice_calls<'types>(
    caller: &MirUnit,
    splices: &[CallSplice<'types>],
    unchanged_types: &'types BTreeMap<TypeId, TypeId>,
) -> Result<Spliced<'types>, MirCapacityError> {
    let mut builder = MirUnitBuilder::for_reconstruction(caller);

    for splice in splices {
        builder.reserve_nodes_of(splice.callee);
    }

    let mut caller_ids = LocalIds::new(caller, unchanged_types);

    copy_unit_layout(
        caller,
        &mut caller_ids,
        &mut builder,
        caller.blocks_with_ids(),
        caller.storages_with_ids(),
        MirStorageKind::clone,
        MirBlockKind::Ordinary,
    )?;

    let mut places = splices
        .iter()
        .map(|splice| place_callee(caller, splice, &mut caller_ids, &mut builder))
        .collect::<Result<Vec<_>, _>>()?;

    predict_inline_results(caller, &mut caller_ids, splices, &mut places, builder.value_count())?;

    let sites = splices
        .iter()
        .zip(&places)
        .map(|(splice, place)| (splice.block, (splice, place)));

    let sites = sites.collect::<BTreeMap<_, _>>();

    assert_eq!(sites.len(), splices.len(), "each call to splice is in a block of its own");

    for (old, block) in caller.blocks_with_ids() {
        copy_caller_block(caller, (old, block), sites.get(&old).copied(), &mut caller_ids, &mut builder)?;
    }

    for (splice, place) in splices.iter().zip(&mut places) {
        let Place { callee_ids, join, values } = place;

        copy_inline_body(
            splice.callee,
            callee_ids,
            &mut builder,
            *join,
            splice.exits,
            &mut caller_ids,
            values,
        )?;

        values.map_caller(&mut caller_ids, values.continuation.values().copied());

        let source = caller.block(splice.block).expect("the call has a block").terminator().source();

        // The splices are borrowed, and the continuation gets the identities of the merged unit below.
        let mut continuation = splice.continuation.clone();

        remap_terminator(&mut continuation, &caller_ids);
        builder.set_terminator(*join, source.clone(), continuation);
    }

    Ok(Spliced {
        builder,
        caller_ids,
        callee_ids: places.into_iter().map(|place| place.callee_ids).collect(),
    })
}

/// Adds the blocks and storages of a callee, and the block where the caller continues after it.
fn place_callee<'types>(
    caller: &MirUnit,
    splice: &CallSplice<'types>,
    caller_ids: &mut LocalIds<'_>,
    builder: &mut MirUnitBuilder,
) -> Result<Place<'types>, MirCapacityError> {
    let callee = splice.callee;
    let mut callee_ids = LocalIds::new(callee, splice.concrete_types);

    if let MirInlineParameters::Stored { callables } = splice.passing {
        callee_ids.callables = Some(callables);
    }

    copy_unit_layout(
        callee,
        &mut callee_ids,
        builder,
        callee.blocks_with_ids(),
        callee.storages_with_ids(),
        |kind| match kind {
            MirStorageKind::Parameter(_) | MirStorageKind::Return => MirStorageKind::Local,
            kind => kind.clone(),
        },
        // Inlining splices only into ordinary call blocks.
        MirBlockKind::Ordinary,
    )?;

    let source = caller.operation(splice.site).expect("call site exists").source();
    let join = builder.push_block(source.clone(), MirBlockKind::Ordinary)?;

    if let Some((result, ty)) = splice.exits.result {
        caller_ids.values[result.to_index().expect("valid result")] =
            Some(builder.push_block_parameter(join, source.clone(), ty)?);
    }

    let scalar_inputs = if splice.has_scalar_parameters() {
        splice.parameters.clone()
    } else {
        BTreeMap::new()
    };

    let values = InlineValues::prepare(
        caller,
        callee,
        (splice.site, caller.block(splice.block).expect("the call has a block")),
        join,
        &scalar_inputs,
        &callee_ids,
        builder,
    )?;

    Ok(Place { callee_ids, join, values })
}

/// Copies a block of the caller. A block with a call to splice enters the callee there, and what follows the call goes
/// to the block after the callee.
fn copy_caller_block(
    caller: &MirUnit,
    (old, block): (MirBlockId, &MirBlock),
    spliced: Option<(&CallSplice<'_>, &Place<'_>)>,
    caller_ids: &mut LocalIds<'_>,
    builder: &mut MirUnitBuilder,
) -> Result<(), MirCapacityError> {
    let start = caller_ids.block(old);
    let source = block.terminator().source().clone();

    let Some((splice, place)) = spliced else {
        for id in block.operations() {
            copy_operation(caller, *id, start, caller_ids, builder)?;
        }

        let mut kind = block.terminator().kind().clone();

        remap_terminator(&mut kind, caller_ids);
        builder.set_terminator(start, source, kind);

        return Ok(());
    };

    let values = &place.values;
    let mut entry_arguments = Vec::new();
    let mut destination = start;

    for id in block.operations() {
        if *id == splice.site {
            // Evaluate every argument exactly once before entering the callee. The saved
            // caller values survive all callee blocks.
            entry_arguments = initialize_parameters(caller, splice, (caller_ids, &place.callee_ids), start, builder)?;

            entry_arguments.extend(
                values
                    .continuation
                    .keys()
                    .map(|value| MirOperand::Value(caller_ids.value(*value))),
            );

            values.map_caller(caller_ids, values.continuation.values().copied());
            destination = place.join;
        } else {
            copy_operation(caller, *id, destination, caller_ids, builder)?;
        }
    }

    let entry = place.callee_ids.block(splice.callee.entry());

    builder.set_terminator(start, source, MirTerminatorKind::Goto(MirEdge::new(entry, entry_arguments)));

    Ok(())
}

fn initialize_parameters(
    caller: &MirUnit,
    splice: &CallSplice<'_>,
    (caller_ids, callee_ids): (&LocalIds<'_>, &LocalIds<'_>),
    block: MirBlockId,
    builder: &mut MirUnitBuilder,
) -> Result<Vec<MirOperand>, MirCapacityError> {
    let source = caller.operation(splice.site).expect("call site exists").source();
    let mut parameter_arguments = BTreeMap::new();

    for argument in splice.call.arguments() {
        let position = splice.call.input_position(argument);
        let storage = splice.parameters[&position];

        let ty = callee_ids.ty(splice.callee.storage(storage).expect("parameter storage").ty());

        let mut value = argument.value().clone();
        let source_type = caller.operand_type(&value).expect("argument type");

        value.remap_local_ids(caller_ids);

        value = normalize_argument(builder, block, source, value, source_type, ty)?;

        if splice.has_scalar_parameters() {
            parameter_arguments.insert(position, value);
        } else {
            let parameter = MirPlace::new(callee_ids.storage(storage), [], ty);

            store(builder, block, source, parameter, value)?;
        }
    }

    Ok(parameter_arguments.into_values().collect())
}

fn predict_inline_results(
    caller: &MirUnit,
    caller_ids: &mut LocalIds<'_>,
    splices: &[CallSplice<'_>],
    places: &mut [Place<'_>],
    mut next_value: usize,
) -> Result<(), MirCapacityError> {
    let conversions = splices.iter().map(|splice| (splice.site, splice.conversions)).collect();

    predict_results(
        caller,
        caller_ids,
        caller.blocks_with_ids().map(|(id, _)| id),
        &conversions,
        &mut next_value,
        caller.unit(),
    )?;

    for (splice, place) in splices.iter().zip(places) {
        predict_results(
            splice.callee,
            &mut place.callee_ids,
            splice.callee.blocks_with_ids().map(|(id, _)| id),
            &BTreeMap::new(),
            &mut next_value,
            caller.unit(),
        )?;
    }

    Ok(())
}

fn matched_arguments(
    caller: &MirUnit,
    callee: &MirUnit,
    call: &MirCall,
    parameters: &BTreeMap<u32, MirStorageId>,
    types: &BTreeMap<TypeId, TypeId>,
    caller_types: &BTreeMap<TypeId, TypeId>,
) -> Option<usize> {
    if parameters.len() != call.arguments().len()
        || !parameters
            .keys()
            .enumerate()
            .all(|(index, position)| usize::try_from(*position) == Ok(index))
    {
        return None;
    }

    let mut conversions = 0;

    for argument in call.arguments() {
        let parameter = parameters.get(&call.input_position(argument))?;
        let expected = concrete_type(callee.storage(*parameter)?.ty(), types);
        let actual = caller.operand_type(argument.value())?;

        if concrete_type(actual, caller_types) != expected {
            return None;
        }

        conversions += usize::from(actual != expected);
    }

    Some(conversions)
}

fn normalize_argument(
    builder: &mut MirUnitBuilder,
    block: MirBlockId,
    source: &crate::MirSourceAnchor,
    value: MirOperand,
    source_type: TypeId,
    target_type: TypeId,
) -> Result<MirOperand, MirCapacityError> {
    if source_type == target_type {
        return Ok(value);
    }

    // The call site's existing substitution proves these are the same semantic type.
    // Retain both scopes in the MIR instead of rewriting the caller's other references.
    let operation = builder.push_operation(
        block,
        source.clone(),
        MirOperationKind::Convert {
            operand: value,
            conversion: crate::SelectedConversion::new(source_type, target_type, crate::ConversionTarget::Identity),
        },
        Some(target_type),
    )?;

    Ok(MirOperand::Value(operation.result().expect("normalized argument")))
}

fn body_is_compatible(
    caller: &MirUnit,
    callee: &MirUnit,
    kind: MirBlockKind,
    types: &BTreeMap<TypeId, TypeId>,
    exits: InlineExits<'_>,
) -> bool {
    let merges_frames = matches!(
        (caller.kind(), callee.kind()),
        (MirUnitKind::ProtectedAsyncFrame(_), MirUnitKind::ProtectedAsyncFrame(_))
    );

    (merges_frames || matches!(callee.kind(), MirUnitKind::Synchronous))
        && callee.cleanup_continuation().is_none()
        && kind == MirBlockKind::Ordinary
        && callee.block(callee.entry()).expect("callee entry").parameters().is_empty()
        && callee
            .storages_with_ids()
            .all(|(_, storage)| !matches!(storage.kind(), MirStorageKind::BorrowedParameter(_)))
        && callee
            .blocks()
            .iter()
            .any(|block| matches!(block.terminator().kind(), MirTerminatorKind::Return { .. }))
        && callee.blocks().iter().all(|block| match block.terminator().kind() {
            MirTerminatorKind::Return { value } => value.as_ref().is_none_or(|value| {
                let returned = concrete_type(callee.operand_type(value).expect("return type"), types);

                exits.result.is_some_and(|(_, ty)| returned == ty)
            }),
            MirTerminatorKind::PropagatePanic { .. } | MirTerminatorKind::PropagateCancellation { .. } => {
                exits.failure.is_some()
            }
            MirTerminatorKind::Suspend { .. } => merges_frames,
            MirTerminatorKind::ForwardRunResult { .. } | MirTerminatorKind::InlineAssembly(_) => false,
            _ => true,
        })
        && body_supports_type_substitution(callee, types)
}

fn body_supports_type_substitution(callee: &MirUnit, types: &BTreeMap<TypeId, TypeId>) -> bool {
    if types.iter().all(|(source, target)| source == target) {
        return true;
    }

    callee.operations().iter().all(|operation| match operation.kind() {
        MirOperationKind::Memory(memory) => {
            let mut retained = std::collections::BTreeSet::new();

            crate::types::collect_memory_types(memory.kind(), &mut retained);
            retained.extend(memory.operand_types());
            retained.extend(memory.result_type());

            retained.into_iter().all(|ty| concrete_type(ty, types) == ty)
        }
        MirOperationKind::Text(text) => text
            .operand_types()
            .iter()
            .copied()
            .chain(text.result_type())
            .all(|ty| concrete_type(ty, types) == ty),
        MirOperationKind::Convert { conversion, .. } => {
            matches!(conversion.target(), bray_bound_tree::ConversionTarget::Identity)
        }
        MirOperationKind::TraitView { .. } | MirOperationKind::TraitViewMethod { .. } => false,
        MirOperationKind::Construct(construction) => {
            !matches!(construction.target(), bray_bound_tree::ConstructionTarget::TypeForm { .. })
        }
        MirOperationKind::Call(call) | MirOperationKind::Async(MirAsyncOperation::CreateFrame { call, .. }) => {
            call.witnesses().is_empty() && !matches!(call.target(), crate::MirCallTarget::DefaultValue { .. })
        }
        MirOperationKind::AdmitOutgoing {
            owner: MirOutgoingOwner::Invocation { selection, .. },
            ..
        }
        | MirOperationKind::DischargeOutgoing {
            owner: MirOutgoingOwner::Invocation { selection, .. },
            ..
        } => {
            selection.witnesses().is_empty() && selection.trait_dispatch().is_none() && selection.conversion().is_none()
        }
        _ => true,
    })
}
