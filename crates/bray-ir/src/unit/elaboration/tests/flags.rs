use bray_runtime_interface::RuntimeAbiRole;
use bray_symbols::{SymbolId, UnionPayloadFieldSymbolId, UnionVariantSymbolId};

use super::super::{
    MirCleanupPlan, MirDropFlag, MirDropFlagStep, MirEndAction, MirExitCleanup, MirMatchedEnds, MirValueEnd,
};
use super::body::{Body, RETURN, block, elaborate, flag_store, goto};
use crate::{
    MirAsyncOperation, MirBlockKind, MirCallReportEdge, MirCleanupEdge, MirCleanupPhase, MirEdge, MirFrameReference,
    MirOperand, MirOperationKind, MirPatternPredicate, MirProjectionKind, MirRuntimeReference, MirStorageKind,
    MirStoreKind, MirTerminatorKind,
};

#[test]
fn a_move_on_one_branch_edge_clears_the_flag_where_that_edge_arrives() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [owner, gone] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Local),
    ];

    let [entry, moving, staying, exit] = [body.block(), body.block(), body.block(), body.block()];

    let moved = body
        .builder
        .push_block_parameter(moving, body.source.clone(), body.ty)
        .expect("parameter fits");

    body.store(entry, &owner, MirOperand::Copy(parameter.clone()));

    body.end(
        entry,
        MirTerminatorKind::Branch {
            condition: MirOperand::Copy(parameter),
            then_edge: MirEdge::new(moving, [MirOperand::Move(owner.clone())]),
            else_edge: MirEdge::new(staying, []),
        },
    );

    body.store(moving, &gone, MirOperand::Value(moved));
    body.end(moving, goto(exit));
    body.end(staying, goto(exit));

    let phase = MirCleanupPhase::LifecycleResolution;

    let candidates = [
        body.candidate(exit, phase, &owner),
        body.candidate(exit, phase, &gone),
    ];

    body.end(exit, RETURN);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            candidates,
            [MirValueEnd::new(
                owner.clone(),
                Some(0),
                MirEndAction::Cleanup,
            )],
        )],
        [MirDropFlag::new(owner.storage(), [])],
    );

    let (unit, elaborated, flag) = elaborate(body, entry, &plan);

    assert_eq!(block(&elaborated, moving).0[0], flag_store(&flag, false, MirStoreKind::Assign));
    assert!(block(&elaborated, staying).0.is_empty());

    assert_eq!(
        elaborated.operations().len(),
        unit.operations().len() - candidates.len() + 5,
        "two candidates become one end, and the flag gets four stores"
    );
}

#[test]
fn a_flagged_task_cancellation_keeps_its_phase_and_its_flag() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [owner, sink] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Temporary),
    ];

    let [entry, moving, exit] = [body.block(), body.block(), body.block()];

    let broadcast = body
        .builder
        .push_block(body.source.clone(), MirBlockKind::CleanupBroadcast)
        .expect("fits");

    let resolution = body
        .builder
        .push_block(body.source.clone(), MirBlockKind::LifecycleResolution)
        .expect("fits");

    body.store(entry, &owner, MirOperand::Copy(parameter.clone()));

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

    let phase = MirCleanupPhase::TaskCancellation;

    body.end(
        exit,
        MirTerminatorKind::BeginCleanup(MirCleanupEdge::new(phase, MirEdge::new(broadcast, []))),
    );

    let candidate = body.candidate(broadcast, phase, &owner);
    let lifecycle = MirCleanupPhase::LifecycleResolution;

    body.end(
        broadcast,
        MirTerminatorKind::ContinueCleanup(MirCleanupEdge::new(lifecycle, MirEdge::new(resolution, []))),
    );

    body.end(resolution, RETURN);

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

    let (_, elaborated, flag) = elaborate(body, entry, &plan);

    let (_, terminator) = block(&elaborated, broadcast);

    let MirTerminatorKind::Branch { then_edge, .. } = terminator else {
        panic!("the flagged cancellation is guarded, found {terminator:?}");
    };

    assert_eq!(
        block(&elaborated, then_edge.target()).0,
        [MirOperationKind::Cleanup { phase, place: owner, collection: None }],
        "task cancellation leaves the flag to the lifecycle resolution that ends the value"
    );

    let (operations, _) = block(&elaborated, entry);

    assert_eq!(operations[0], flag_store(&flag, false, MirStoreKind::Initialize));
    assert_eq!(operations[2], flag_store(&flag, true, MirStoreKind::Assign));
}

#[test]
fn nothing_stands_between_an_operation_and_its_outcome_check_and_a_returned_input_sets_its_flag() {
    let mut body = Body::new();
    let owner = body.storage(MirStorageKind::Parameter(0));
    let report = body.storage(MirStorageKind::Temporary);

    let [entry, completed, panicked, cancelled] = [body.block(), body.block(), body.block(), body.block()];

    let abi = body.builder.target().runtime_abi();
    let runtime = |role| MirRuntimeReference::new(role, abi);

    let start = MirOperationKind::Async(MirAsyncOperation::StartTask {
        frame: MirFrameReference::Erased,
        value: MirOperand::Move(owner.clone()),
        allocation: runtime(RuntimeAbiRole::TaskAllocation),
        start: runtime(RuntimeAbiRole::TaskStart),
    });

    body.builder
        .push_operation(entry, body.source.clone(), start.clone(), Some(body.ty))
        .expect("operation fits");

    body.end(
        entry,
        MirTerminatorKind::CheckCallOutcome {
            completed: MirEdge::new(completed, []),
            panicked: MirCallReportEdge::new(MirEdge::new(panicked, []), report.clone()),
            cancelled: MirCallReportEdge::new(MirEdge::new(cancelled, []), report),
            returned_input: Some(owner.storage()),
        },
    );

    for block in [completed, panicked, cancelled] {
        body.end(block, RETURN);
    }

    let plan = MirCleanupPlan::new([], [MirDropFlag::new(owner.storage(), [])]);

    let (_, elaborated, flag) = elaborate(body, entry, &plan);

    let (operations, _) = block(&elaborated, entry);

    assert_eq!(
        operations,
        [
            flag_store(&flag, true, MirStoreKind::Initialize),
            flag_store(&flag, false, MirStoreKind::Assign),
            start,
        ]
    );

    assert!(block(&elaborated, completed).0.is_empty());

    for failed in [panicked, cancelled] {
        assert_eq!(block(&elaborated, failed).0, [flag_store(&flag, true, MirStoreKind::Assign)]);
    }
}

#[test]
fn an_owner_that_ends_by_its_variants_keeps_its_flags_until_every_variant_was_tested() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));
    let owner = body.storage(MirStorageKind::Local);

    let payload = [1, 2].map(|raw| {
        let variant = UnionVariantSymbolId::from_symbol_id(SymbolId::new(raw));
        let field = UnionPayloadFieldSymbolId::from_symbol_id(SymbolId::new(raw + 2));

        (
            variant,
            owner.project(MirProjectionKind::ActiveUnionPayloadField { variant, field }, body.ty),
        )
    });

    let [entry, exit] = [body.block(), body.block()];

    body.store(entry, &owner, MirOperand::Copy(parameter));
    body.end(entry, goto(exit));

    let candidate = body.candidate(exit, MirCleanupPhase::LifecycleResolution, &owner);

    body.end(exit, RETURN);

    let ends = payload.iter().enumerate().map(|(flag, (variant, member))| {
        MirValueEnd::new(
            owner.clone(),
            None,
            MirEndAction::Matched(MirMatchedEnds::new(
                MirPatternPredicate::ActiveUnionVariant(*variant),
                [MirValueEnd::new(
                    member.clone(),
                    Some(flag),
                    MirEndAction::Cleanup,
                )],
            )),
        )
    });

    let flags = payload.iter().map(|(_, member)| {
        MirDropFlag::new(
            owner.storage(),
            [MirDropFlagStep::Part(
                member.projections()[0].kind().clone(),
            )],
        )
    });

    let plan = MirCleanupPlan::new([MirExitCleanup::new([candidate], ends)], flags);

    let (_, elaborated, _) = elaborate(body, entry, &plan);

    // Follow the path on which no variant matches. Only the block after the last test clears the flags.
    let mut current = exit;
    let mut tests = 0;

    loop {
        let (operations, terminator) = block(&elaborated, current);

        current = match terminator {
            MirTerminatorKind::PatternBranch { unmatched, .. } => {
                tests += 1;

                unmatched.target()
            }
            MirTerminatorKind::Goto(edge) => edge.target(),
            terminator => {
                assert_eq!(terminator, RETURN);
                assert_eq!((tests, operations.len()), (2, 2), "the exit clears both flags at its end");

                break;
            }
        };

        assert!(operations.is_empty(), "a variant's test leaves the flags of the other variants");
    }
}
