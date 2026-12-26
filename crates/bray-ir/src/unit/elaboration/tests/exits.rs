use bray_runtime_interface::{ProtectedAsyncFrameId, ProtectedFrameAbiVersions};

use super::super::{MirCleanupPlan, MirDropFlag, MirEndAction, MirExitCleanup, MirValueEnd};
use super::body::{Body, RETURN, block, elaborate, flag_store, goto, successor};
use crate::{
    MirCleanupCollection, MirCleanupPhase, MirEdge, MirFrameDescriptor, MirFrameRetention, MirFrameState,
    MirFrameStateId, MirOperand, MirOperationKind, MirStorageKind, MirStoreKind, MirTerminatorKind, MirUnitKind,
};

#[test]
fn an_exit_ends_its_values_in_order_and_runs_a_flagged_end_only_while_its_flag_is_set() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [kept, maybe, sink] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Temporary),
    ];

    let [entry, moving, exit] = [body.block(), body.block(), body.block()];

    body.store(entry, &kept, MirOperand::Copy(parameter.clone()));
    body.store(entry, &maybe, MirOperand::Copy(parameter.clone()));

    body.end(
        entry,
        MirTerminatorKind::Branch {
            condition: MirOperand::Copy(parameter),
            then_edge: MirEdge::new(moving, []),
            else_edge: MirEdge::new(exit, []),
        },
    );

    body.store(moving, &sink, MirOperand::Move(maybe.clone()));
    body.end(moving, goto(exit));

    let phase = MirCleanupPhase::LifecycleResolution;

    let candidates = [
        body.candidate(exit, phase, &kept),
        body.candidate(exit, phase, &maybe),
    ];

    body.end(exit, RETURN);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            candidates,
            [
                MirValueEnd::new(maybe.clone(), Some(0), MirEndAction::Cleanup),
                MirValueEnd::new(kept.clone(), None, MirEndAction::Destroy),
            ],
        )],
        [MirDropFlag::new(maybe.storage(), [])],
    );

    let (_, elaborated, flag) = elaborate(body, entry, &plan);

    let (operations, _) = block(&elaborated, entry);

    // The flag starts clear, the store to `maybe` sets it, and the move out of `maybe` clears it.
    assert_eq!(operations.len(), 4);
    assert_eq!(operations[0], flag_store(&flag, false, MirStoreKind::Initialize));
    assert_eq!(operations[3], flag_store(&flag, true, MirStoreKind::Assign));
    assert_eq!(block(&elaborated, moving).0[0], flag_store(&flag, false, MirStoreKind::Assign));

    let (operations, terminator) = block(&elaborated, exit);

    let MirTerminatorKind::Branch { condition, then_edge, else_edge } = terminator else {
        panic!("the flagged end is guarded, found {terminator:?}");
    };

    assert!(operations.is_empty());
    assert_eq!(condition, MirOperand::Copy(flag.clone()));

    let (operations, terminator) = block(&elaborated, then_edge.target());

    assert_eq!(
        operations,
        [
            flag_store(&flag, false, MirStoreKind::Assign),
            MirOperationKind::Cleanup { phase, place: maybe, collection: None },
        ]
    );

    assert_eq!(successor(&terminator), else_edge.target());

    let (operations, terminator) = block(&elaborated, else_edge.target());

    assert_eq!(operations, [MirOperationKind::Destroy { collection: None, place: kept }]);

    assert_eq!(block(&elaborated, successor(&terminator)), (Vec::new(), RETURN));
}

#[test]
fn a_cleanup_that_can_suspend_follows_the_stores_of_its_block() {
    let frame = ProtectedAsyncFrameId::new([51; 32]);
    let mut body = Body::of_kind(MirUnitKind::ProtectedAsyncFrame(frame));
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [owner, sink, state] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Temporary),
        body.storage(MirStorageKind::Temporary),
    ];

    let [entry, ending, broadcast] = [body.block(), body.block(), body.block()];

    body.store(entry, &owner, MirOperand::Copy(parameter.clone()));
    body.end(entry, goto(ending));

    let retention = MirFrameRetention::new(broadcast, []);

    let collection =
        MirCleanupCollection::new(state, sink.clone()).with_retention(Some(std::sync::Arc::new(retention)));

    let cleanup = MirOperationKind::Destroy {
        place: owner.clone(),
        collection: Some(Box::new(collection)),
    };

    body.push(ending, cleanup.clone());
    body.end(ending, RETURN);
    body.end(broadcast, RETURN);

    let abi = body.builder.target().runtime_abi();
    let first = MirFrameState::new(MirFrameStateId::new(0), entry, MirFrameRetention::new(broadcast, []));

    let descriptor =
        MirFrameDescriptor::new(frame, abi, ProtectedFrameAbiVersions::uniform(abi), body.ty, None, [first])
            .expect("the frame fits");

    body.builder.set_frame_descriptor(descriptor);

    let plan = MirCleanupPlan::new([], [MirDropFlag::new(owner.storage(), [])]);

    let (_, elaborated, flag) = elaborate(body, entry, &plan);

    // The broadcast may run while the owner's end is suspended, and must no longer find the owner there.
    assert_eq!(
        block(&elaborated, ending).0,
        [flag_store(&flag, false, MirStoreKind::Assign), cleanup]
    );
}

#[test]
fn an_elaborated_body_keeps_its_blocks_through_reconstruction() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [owner, sink] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Temporary),
    ];

    let [entry, moving, exit] = [body.block(), body.block(), body.block()];

    body.store(entry, &owner, MirOperand::Copy(parameter.clone()));
    body.store(entry, &sink, MirOperand::Copy(parameter.clone()));

    body.end(
        entry,
        MirTerminatorKind::Branch {
            condition: MirOperand::Copy(parameter),
            then_edge: MirEdge::new(moving, []),
            else_edge: MirEdge::new(exit, []),
        },
    );

    body.store(moving, &sink, MirOperand::Move(owner.clone()));
    body.end(moving, goto(exit));

    let candidate = body.candidate(exit, MirCleanupPhase::LifecycleResolution, &owner);

    body.end(exit, RETURN);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            [candidate],
            [MirValueEnd::new(
                owner.clone(),
                Some(0),
                MirEndAction::Cleanup,
            )],
        )],
        [MirDropFlag::new(owner.storage(), [])],
    );

    let (_, elaborated, _) = elaborate(body, entry, &plan);

    let capability = bray_mir_construction::MirConstructionCapability::obtain();

    let (reconstructed, mappings) =
        crate::reconstruct_reachable(capability, &elaborated).expect("the reconstructed body fits");

    for (id, _) in elaborated.blocks_with_ids() {
        let mapped = mappings.block(id).expect("every elaborated block is reachable");

        assert_eq!(block(&reconstructed, mapped), block(&elaborated, id));
    }
}
