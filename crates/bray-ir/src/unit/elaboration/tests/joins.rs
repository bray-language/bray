use super::super::merge::join_blocks;
use super::body::Body;
use crate::test_support::test_constant_value;
use crate::unit::reconstruction::Edits;
use crate::{MirEdge, MirOperand, MirOperationKind, MirStorageKind, MirTerminatorKind};

#[test]
fn a_run_of_blocks_becomes_one_block_and_keeps_the_order_in_which_it_reads_storage() {
    let mut body = Body::new();

    let owner = body.storage(MirStorageKind::Temporary);
    let entry = body.block();
    let middle = body.block();
    let last = body.block();

    let value = body
        .builder
        .push_block_parameter(middle, body.source.clone(), body.ty)
        .expect("parameter fits");

    let returned = body
        .builder
        .push_block_parameter(last, body.source.clone(), body.ty)
        .expect("parameter fits");

    let first = MirOperand::Constant { value: test_constant_value(), ty: body.ty };

    body.store(entry, &owner, first.clone());

    body.end(entry, MirTerminatorKind::Goto(MirEdge::new(middle, [first.clone()])));

    body.store(middle, &owner, MirOperand::Value(value));

    body.end(
        middle,
        MirTerminatorKind::Goto(MirEdge::new(last, [MirOperand::Move(owner.clone())])),
    );

    body.end(last, MirTerminatorKind::Return { value: Some(MirOperand::Value(returned)) });

    let joined = join_blocks(Edits::none(&body.builder.finish(entry)))
        .expect("joined body fits")
        .expect("the blocks join");

    let stores = joined.operations().len();

    assert_eq!(joined.blocks().len(), 1);
    assert_eq!(stores, 2);

    assert!(joined.operations().iter().all(|operation| matches!(
        operation.kind(),
        MirOperationKind::Store { value, .. } if *value == first
    )));

    assert_eq!(
        joined.blocks()[0].terminator().kind(),
        &MirTerminatorKind::Return { value: Some(MirOperand::Move(owner)) }
    );
}

#[test]
fn a_value_read_from_storage_is_not_carried_past_a_write_to_it() {
    let mut body = Body::new();

    let owner = body.storage(MirStorageKind::Temporary);
    let entry = body.block();
    let last = body.block();

    let read = body
        .builder
        .push_block_parameter(last, body.source.clone(), body.ty)
        .expect("parameter fits");

    let constant = MirOperand::Constant { value: test_constant_value(), ty: body.ty };

    body.store(entry, &owner, constant.clone());

    body.end(
        entry,
        MirTerminatorKind::Goto(MirEdge::new(last, [MirOperand::Copy(owner.clone())])),
    );

    body.store(last, &owner, constant);

    body.end(last, MirTerminatorKind::Return { value: Some(MirOperand::Value(read)) });

    let joined = join_blocks(Edits::none(&body.builder.finish(entry))).expect("unchanged body fits");

    assert!(joined.is_none());
}
