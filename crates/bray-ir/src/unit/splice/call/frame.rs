//! Runs the body of an awaited function inside the frame that awaits it.

use std::collections::{BTreeMap, BTreeSet};

use bray_mir_construction::MirConstructionCapability;
use bray_runtime_interface::ProtectedAsyncFrameId;
use bray_symbols::TypeId;

use super::super::mapping::LocalIds;
use super::entry::{CallSplice, MirInlineParameters, Spliced, splice_calls};
use crate::unit::direct_completion::{
    AwaitedCall, complete_awaited_call, find_awaited_calls, renumber_frame_states, return_publications, with_entries,
};
use crate::unit::local_id_remap::MirLocalIdMapping;
use crate::unit::reconstruction::{reconstruct_reachable, reconstruct_without_entries};
use crate::{
    MirAsyncOperation, MirBlockId, MirCallableReference, MirCapacityError, MirFrameRetention, MirFrameState,
    MirFrameStateId, MirOperationId, MirOperationKind, MirRuntimeReference, MirStorageKind, MirTerminatorKind, MirUnit,
    MirUnitBuilder, MirUnitKind,
};

/// An awaited call and the body that replaces it.
#[derive(Clone, Copy)]
pub struct AwaitedMerge<'unit> {
    /// The operation that creates the awaited future, as [`awaited_calls`](crate::awaited_calls) returns it.
    pub creation: MirOperationId,
    /// The body of the async function that the call names.
    pub callee: &'unit MirUnit,
    /// The concrete types of the callee's body.
    pub concrete_types: &'unit BTreeMap<TypeId, TypeId>,
    /// The concrete callables of the callee's body.
    pub callables: &'unit BTreeMap<MirCallableReference, MirCallableReference>,
}

/// A merge whose bodies can share a frame.
struct Merging<'unit> {
    awaited: AwaitedCall<'unit>,
    merge: AwaitedMerge<'unit>,
    /// The callee's body without the entries that an awaiting frame doesn't need.
    body: MirUnit,
    /// What the awaiting frame keeps while it waits.
    waiting: &'unit MirFrameRetention,
    /// Whether the awaiting frame cancels tasks of its own while it waits.
    caller_broadcasts: bool,
}

/// Replaces awaits with the bodies of the async functions that they call. The states where those bodies wait become
/// states of the awaiting frame.
///
/// An await stays when the two bodies can't share a frame. Returns `None` when all of them stay.
pub fn merge_awaited_calls(
    capability: MirConstructionCapability,
    caller: &MirUnit,
    merges: &[AwaitedMerge<'_>],
    caller_types: &BTreeMap<TypeId, TypeId>,
    propagation: MirRuntimeReference,
) -> Result<Option<MirUnit>, MirCapacityError> {
    let MirUnitKind::ProtectedAsyncFrame(frame) = caller.kind() else {
        return Ok(None);
    };

    let descriptor = caller.frame_descriptor().expect("only a protected frame awaits");

    let waiting = descriptor
        .states()
        .iter()
        .map(|state| (state.state(), state.retention()))
        .collect::<BTreeMap<_, _>>();

    let merges = merges.iter().map(|merge| (merge.creation, *merge)).collect::<BTreeMap<_, _>>();
    let mut merging = Vec::new();

    for awaited in find_awaited_calls(caller) {
        let Some(merge) = merges.get(&awaited.creation) else {
            continue;
        };

        let Some(body) = started_body(capability, merge.callee)? else {
            continue;
        };

        let waiting = waiting[&awaited.state];
        let caller_broadcasts = !broadcasts_nothing(caller, waiting.broadcast());

        // Both frames would cancel tasks here, the awaiting one first.
        if caller_broadcasts && can_broadcast(&body) {
            continue;
        }

        merging.push(Merging {
            awaited,
            merge: *merge,
            body,
            waiting,
            caller_broadcasts,
        });
    }

    let none = BTreeMap::new();

    while !merging.is_empty() {
        let states = merging.iter().map(|merging| merging.awaited.state).collect();

        let (descriptor, renumbered) = descriptor.without_states(&states);

        let mut builder = MirUnitBuilder::for_expansion(capability, caller);

        for merging in &merging {
            complete_awaited_call(&mut builder, caller, &merging.awaited);
        }

        renumber_frame_states(&mut builder, caller.blocks_with_ids().map(|(id, _)| id), &renumbered);

        let called = builder.finish(caller.entry());
        let mut next = descriptor.states().len();

        let bodies = merging
            .iter()
            .map(|merging| {
                let states = own_states(&merging.body, &mut next)?;
                let body = returning_body(capability, &merging.body, *frame, &states, propagation);

                Ok((states, body))
            })
            .collect::<Result<Vec<_>, MirCapacityError>>()?;

        let splices = merging
            .iter()
            .zip(&bodies)
            .map(|(merging, (_, body))| {
                let block = merging.awaited.block;
                let operations = called.block(block).expect("an expansion keeps its blocks").operations();
                let site = *operations.last().expect("the call replaces the await");

                CallSplice::new(
                    &called,
                    (block, site),
                    body,
                    merging.merge.concrete_types,
                    caller_types,
                    MirInlineParameters::Stored { callables: merging.merge.callables },
                )
            })
            .collect::<Vec<_>>();

        // An await whose callee can't replace the call stays, so the others are merged without it.
        if splices.iter().any(Option::is_none) {
            let mut fits = splices.iter().map(Option::is_some).collect::<Vec<_>>().into_iter();

            drop(splices);
            merging.retain(|_| fits.next().expect("each merge was tried"));

            continue;
        }

        let splices = splices.into_iter().flatten().collect::<Vec<_>>();
        let Spliced { mut builder, caller_ids, callee_ids } = splice_calls(&called, &splices, &none)?;
        let mut descriptor = descriptor;

        descriptor.remap_local_ids(&caller_ids);

        let added = merging
            .iter()
            .zip(&bodies)
            .zip(&callee_ids)
            .flat_map(|((merging, (states, _)), callee_ids)| merging.merged_states(states, &caller_ids, callee_ids));

        builder.set_frame_descriptor(descriptor.with_states(descriptor.states().iter().cloned().chain(added)));

        let merged = builder.finish(caller_ids.block(caller.entry()));

        return reconstruct_reachable(capability, &merged).map(|(unit, _)| Some(unit));
    }

    Ok(None)
}

impl Merging<'_> {
    /// Returns the states where the callee's body waits, as states of the awaiting frame.
    fn merged_states(
        &self,
        states: &BTreeMap<MirFrameStateId, MirFrameStateId>,
        caller_ids: &LocalIds<'_>,
        callee_ids: &LocalIds<'_>,
    ) -> impl Iterator<Item = MirFrameState> {
        waiting_states(&self.body).map(|state| {
            let broadcast = if self.caller_broadcasts {
                caller_ids.block(self.waiting.broadcast())
            } else {
                callee_ids.block(state.retention().broadcast())
            };

            let retention = self
                .waiting
                .clone()
                .with_requirements_of(state.retention())
                .with_broadcast(broadcast);

            MirFrameState::new(states[&state.state()], callee_ids.block(state.entry()), retention)
        })
    }
}

/// Gives the states where a started body waits their identities in the awaiting frame, from `next` on.
fn own_states(
    body: &MirUnit,
    next: &mut usize,
) -> Result<BTreeMap<MirFrameStateId, MirFrameStateId>, MirCapacityError> {
    waiting_states(body)
        .map(|state| {
            let ordinal = crate::id::compact_slot(*next).ok_or(MirCapacityError::IdentityCapacityExceeded)?;

            *next += 1;

            Ok((state.state(), MirFrameStateId::new(ordinal)))
        })
        .collect()
}

/// Returns a started body that runs in another frame and returns what it would publish.
fn returning_body(
    capability: MirConstructionCapability,
    body: &MirUnit,
    frame: ProtectedAsyncFrameId,
    states: &BTreeMap<MirFrameStateId, MirFrameStateId>,
    propagation: MirRuntimeReference,
) -> MirUnit {
    let mut builder = MirUnitBuilder::for_expansion(capability, body);

    return_publications(&mut builder, body, propagation);
    renumber_frame_states(&mut builder, body.blocks_with_ids().map(|(id, _)| id), states);

    for operation in &mut builder.operations {
        if let MirOperationKind::Async(
            MirAsyncOperation::ResumeFrame { frame: current, .. }
            | MirAsyncOperation::ComposeAwaitedFrame { parent: current, .. },
        ) = &mut operation.kind
        {
            *current = frame;
        }
    }

    builder.set_frame_descriptor(body.frame_descriptor().expect("a started body keeps its states").clone());

    builder.finish(body.entry())
}

/// Returns a frame body without the entries that end a frame that never ran or a result that nobody takes. An awaiting
/// frame needs neither.
fn started_body(capability: MirConstructionCapability, unit: &MirUnit) -> Result<Option<MirUnit>, MirCapacityError> {
    let Some(descriptor) = unit.frame_descriptor() else {
        return Ok(None);
    };

    let own_storage = |kind: &MirStorageKind| {
        !matches!(
            kind,
            MirStorageKind::BorrowedParameter(_)
                | MirStorageKind::CurrentFrame
                | MirStorageKind::CurrentTask
                | MirStorageKind::ChildTask
        )
    };

    if !unit.storages().iter().all(|storage| own_storage(storage.kind())) {
        return Ok(None);
    }

    let states = descriptor.states().iter().filter(|state| {
        !state.retention().is_completion_cleanup()
            && Some(state.state()) != descriptor.completion_state()
            && Some(state.state()) != descriptor.synchronous_disposal()
    });

    let entered = with_entries(unit, descriptor.with_states(states.cloned()));

    reconstruct_without_entries(capability, &entered, &BTreeMap::new(), &BTreeSet::new()).map(Some)
}

/// Returns the states where a started body waits. It enters the first state at once.
fn waiting_states(body: &MirUnit) -> impl Iterator<Item = &MirFrameState> {
    let descriptor = body.frame_descriptor().expect("a started body keeps its states");

    descriptor.states().iter().skip(1)
}

/// Whether a body can own tasks that a cancellation has to reach while it waits.
fn can_broadcast(body: &MirUnit) -> bool {
    let cleanups = body
        .operations()
        .iter()
        .filter_map(|operation| operation.kind().cleanup_collection()?.retention())
        .map(|retention| retention.broadcast());

    waiting_states(body)
        .map(|state| state.retention().broadcast())
        .chain(cleanups)
        .any(|broadcast| !broadcasts_nothing(body, broadcast))
}

/// Whether a broadcast entry only returns.
fn broadcasts_nothing(unit: &MirUnit, mut entry: MirBlockId) -> bool {
    let mut visited = BTreeSet::new();

    while visited.insert(entry) {
        let block = unit.block(entry).expect("a broadcast entry belongs to its unit");

        match block.terminator().kind() {
            _ if !block.operations().is_empty() => return false,
            MirTerminatorKind::Goto(edge) => entry = edge.target(),
            MirTerminatorKind::Return { value: None } => return true,
            _ => return false,
        }
    }

    false
}
