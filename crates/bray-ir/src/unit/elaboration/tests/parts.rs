use bray_symbols::{SymbolId, UnionPayloadFieldSymbolId, UnionVariantSymbolId};

use super::super::{
    MirCleanupPlan, MirDropFlag, MirDropFlagStep, MirElementEnds, MirEndAction, MirExitCleanup, MirMatchedEnds,
    MirValueEnd,
};
use super::body::{Body, RETURN, block, elaborate, flag_store, goto, successor};
use crate::{
    MirCleanupPhase, MirImmediateValue, MirOperand, MirOperationKind, MirPatternPredicate, MirPlace, MirProjectionKind,
    MirStorageKind, MirStoreKind, MirTerminatorKind,
};

#[test]
fn an_array_ends_each_element_behind_the_flag_entry_that_follows_a_move_at_a_run_time_index() {
    let mut body = Body::new();
    let index = body.storage(MirStorageKind::Parameter(0));
    let initial = body.storage(MirStorageKind::Parameter(1));
    let array = body.storage(MirStorageKind::Local);
    let sink = body.storage(MirStorageKind::Local);
    let picked = array.project(MirProjectionKind::Index(MirOperand::Copy(index.clone())), body.ty);

    let [entry, exit] = [body.block(), body.block()];

    body.store(entry, &array, MirOperand::Copy(initial.clone()));
    body.store(entry, &sink, MirOperand::Move(picked));
    body.store(entry, &index, MirOperand::Copy(initial));
    body.end(entry, goto(exit));

    let candidate = body.candidate(exit, MirCleanupPhase::LifecycleResolution, &array);

    body.end(exit, RETURN);

    let element = MirPlace::new(array.storage(), [], body.ty);
    let each = MirValueEnd::new(element, Some(0), MirEndAction::Cleanup);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            [candidate],
            [MirValueEnd::new(
                array.clone(),
                None,
                MirEndAction::Elements(MirElementEnds::new(body.ty, body.ty, [each])),
            )],
        )],
        [MirDropFlag::new(
            array.storage(),
            [MirDropFlagStep::Element { flags: body.ty }],
        )],
    );

    let (unit, elaborated, _) = elaborate(body, entry, &plan);

    let (flag, _) = elaborated
        .storages_with_ids()
        .nth(unit.storages().len())
        .expect("the flag is the first new storage");

    let entry_of = |place: &MirPlace| match place.projections() {
        [projection] if place.storage() == flag => match projection.kind() {
            MirProjectionKind::Index(MirOperand::Copy(index)) => Some(index.storage()),
            _ => None,
        },
        _ => None,
    };

    // The move clears the entry of the element it moves, before the body changes the index.
    let (operations, _) = block(&elaborated, entry);

    assert!(matches!(
        operations.as_slice(),
        [
            ..,
            MirOperationKind::Store {
                destination,
                value: MirOperand::Immediate { value: MirImmediateValue::Boolean(false), .. },
                ..
            },
            MirOperationKind::Store { destination: moved, value: MirOperand::Move(_), .. },
            MirOperationKind::Store { destination: changed, .. },
        ] if entry_of(destination) == Some(index.storage()) && moved == &sink && changed == &index
    ));

    // The exit reads the array's length and runs a loop whose element end reads the entry the loop counter picks.
    let (operations, _) = block(&elaborated, exit);

    assert!(matches!(
        operations.as_slice(),
        [
            MirOperationKind::Borrow { place, .. },
            MirOperationKind::Memory(_),
            MirOperationKind::Store { .. }
        ] if place == &array
    ));

    let ended = elaborated
        .blocks_with_ids()
        .find_map(|(_, data)| match data.terminator().kind() {
            MirTerminatorKind::Branch {
                condition: MirOperand::Copy(condition), then_edge, ..
            } => entry_of(condition).map(|counter| (counter, then_edge.target())),
            _ => None,
        })
        .map(|(counter, action)| {
            let (operations, _) = block(&elaborated, action);

            (counter, operations)
        });

    let Some((counter, operations)) = ended else {
        panic!("an element's end reads its flag entry: {elaborated:?}");
    };

    let at_counter = |place: &MirPlace| {
        matches!(place.projections(), [projection]
            if matches!(projection.kind(), MirProjectionKind::Index(MirOperand::Copy(read)) if read.storage() == counter))
    };

    assert!(matches!(
        operations.as_slice(),
        [
            MirOperationKind::Store { destination, .. },
            MirOperationKind::Cleanup { place, .. }
        ] if entry_of(destination) == Some(counter) && place.storage() == array.storage() && at_counter(place)
    ));
}

#[test]
fn what_is_left_of_an_owned_target_ends_through_a_pointer_and_its_flag_follows_moves_behind_one() {
    let mut body = Body::new();
    let owner = body.storage(MirStorageKind::Parameter(0));
    let sink = body.storage(MirStorageKind::Local);
    let field = MirProjectionKind::TupleField(0);

    let pointer = body
        .builder
        .push_address_storage(
            body.source.clone(),
            body.ty,
            owner.project(MirProjectionKind::OwnedTarget, body.ty),
        )
        .expect("storage fits");

    let moved = MirPlace::new(pointer, [], body.ty)
        .project(MirProjectionKind::Dereference, body.ty)
        .project(field.clone(), body.ty);

    let entry = body.block();
    let exit = body.block();

    body.store(entry, &sink, MirOperand::Move(moved));
    body.end(entry, goto(exit));

    let candidate = body.candidate(exit, MirCleanupPhase::LifecycleResolution, &owner);

    body.end(exit, RETURN);

    let part = MirPlace::new(owner.storage(), [], body.ty).project(field.clone(), body.ty);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            [candidate],
            [
                MirValueEnd::new(
                    owner.clone(),
                    None,
                    MirEndAction::OwnedTarget(Box::new([MirValueEnd::new(part, Some(0), MirEndAction::Cleanup)])),
                ),
                MirValueEnd::new(owner.clone(), None, MirEndAction::ReleaseStorage),
            ],
        )],
        [MirDropFlag::new(
            owner.storage(),
            [MirProjectionKind::OwnedTarget, field.clone()].map(MirDropFlagStep::Part),
        )],
    );

    let (unit, elaborated, _) = elaborate(body, entry, &plan);

    let mut added = elaborated.storages_with_ids().skip(unit.storages().len());

    let (flag, flag_storage) = added.next().expect("the flag is the first new storage");

    let flag = MirPlace::new(flag, [], flag_storage.ty());

    let (reached, _) = added.next().expect("the exit makes a pointer to the target");

    let (operations, _) = block(&elaborated, entry);

    assert_eq!(
        operations[operations.len() - 2],
        flag_store(&flag, false, MirStoreKind::Assign),
        "the move behind the pointer clears the flag of the part it moved"
    );

    let (reach, terminator) = block(&elaborated, exit);

    assert!(
        matches!(reach.as_slice(), [MirOperationKind::Store { destination, .. }] if destination.storage() == reached)
    );

    let MirTerminatorKind::Branch { condition, then_edge, .. } = terminator else {
        panic!("the part's flag decides its end: {terminator:?}");
    };

    assert_eq!(condition, MirOperand::Copy(flag.clone()));

    let (operations, _) = block(&elaborated, then_edge.target());

    assert!(matches!(
        operations.as_slice(),
        [cleared, MirOperationKind::Cleanup { place, .. }]
            if cleared == &flag_store(&flag, false, MirStoreKind::Assign)
                && place.storage() == reached
                && matches!(place.projections(), [pointer, part]
                    if pointer.kind() == &MirProjectionKind::Dereference && part.kind() == &field)
    ));

    assert!(elaborated.operations().iter().any(
        |operation| matches!(operation.kind(), MirOperationKind::ReleaseOwnedStorage { place, .. } if place == &owner)
    ));
}

#[test]
fn a_matched_end_runs_its_ends_only_on_the_matched_edge_of_a_pattern_test() {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));
    let owner = body.storage(MirStorageKind::Local);

    let variant = UnionVariantSymbolId::from_symbol_id(SymbolId::new(1));

    let member = owner.project(
        MirProjectionKind::ActiveUnionPayloadField {
            variant,
            field: UnionPayloadFieldSymbolId::from_symbol_id(SymbolId::new(2)),
        },
        body.ty,
    );

    let [entry, exit] = [body.block(), body.block()];

    body.store(entry, &owner, MirOperand::Copy(parameter));
    body.end(entry, goto(exit));

    let phase = MirCleanupPhase::LifecycleResolution;
    let candidate = body.candidate(exit, phase, &owner);

    body.end(exit, RETURN);

    let predicate = MirPatternPredicate::ActiveUnionVariant(variant);

    let plan = MirCleanupPlan::new(
        [MirExitCleanup::new(
            [candidate],
            [MirValueEnd::new(
                owner.clone(),
                None,
                MirEndAction::Matched(MirMatchedEnds::new(
                    predicate,
                    [MirValueEnd::new(
                        member.clone(),
                        None,
                        MirEndAction::Cleanup,
                    )],
                )),
            )],
        )],
        [],
    );

    let (_, elaborated, _) = elaborate(body, entry, &plan);

    let (operations, terminator) = block(&elaborated, exit);

    let MirTerminatorKind::PatternBranch { subject, predicate: tested, matched, unmatched } = terminator else {
        panic!("the ends wait for the pattern test, found {terminator:?}");
    };

    assert!(operations.is_empty());
    assert_eq!((subject, tested), (MirOperand::Copy(owner), predicate));

    let (operations, terminator) = block(&elaborated, matched.target());

    assert_eq!(
        operations,
        [MirOperationKind::Cleanup { phase, place: member, collection: None }]
    );

    // The member's end continues in its own block, which joins the unmatched edge.
    let (operations, terminator) = block(&elaborated, successor(&terminator));

    assert!(operations.is_empty());
    assert_eq!(successor(&terminator), unmatched.target());

    let (operations, terminator) = block(&elaborated, unmatched.target());

    assert!(operations.is_empty());
    assert_eq!(block(&elaborated, successor(&terminator)), (Vec::new(), RETURN));
}
