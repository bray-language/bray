//! The steps of the loops over parts, and what a unit needs once for each part.

use std::collections::{BTreeMap, BTreeSet};

use bray_symbols::{CallableDefinitionId, TypeId};

use super::identities::{Probe, replace_operation, replace_terminator};
use super::semantics::PartSemantics;
use crate::{
    MirBlock, MirBlockId, MirCallTarget, MirFrameState, MirFrameStateId, MirOperand, MirOperation, MirOperationKind,
    MirPlace, MirStorageId, MirTerminatorKind, MirUnit, MirValueId,
};

/// The step of a loop to the next part.
#[derive(Debug)]
pub(super) struct Step {
    /// The position of the call in its block.
    pub(super) position: usize,
    pub(super) result: MirValueId,
    /// The cursor that the call moves.
    pub(super) cursor: MirPlace,
}

pub(super) fn steps(unit: &MirUnit, next: CallableDefinitionId) -> BTreeMap<MirBlockId, Step> {
    let mut steps = BTreeMap::new();

    for (id, block) in unit.blocks_with_ids() {
        for (position, operation) in operations(unit, block).enumerate() {
            let MirOperationKind::Call(call) = operation.kind() else {
                continue;
            };

            if !matches!(call.target(), MirCallTarget::Direct(callable) if callable.instance().definition() == next) {
                continue;
            }

            let [argument] = call.arguments() else {
                panic!("a step to the next part takes only its cursor: {call:?}");
            };

            let cursor = match argument.value() {
                MirOperand::Value(value) => borrowed_place(unit, *value),
                operand => panic!("a loop borrows its cursor for a step, not {operand:?}"),
            };

            let step = Step {
                position,
                result: operation.result().expect("a step to the next part gives it"),
                cursor,
            };

            assert!(steps.insert(id, step).is_none(), "a block steps to one part");
        }
    }

    steps
}

pub(super) fn borrowed_place(unit: &MirUnit, value: MirValueId) -> MirPlace {
    unit.operations()
        .iter()
        .find(|operation| operation.result() == Some(value))
        .and_then(|operation| match operation.kind() {
            MirOperationKind::Borrow { place, .. } => Some(place.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("a loop borrows its cursor for a step: {value:?}"))
}

pub(super) fn operations<'unit>(
    unit: &'unit MirUnit,
    block: &'unit MirBlock,
) -> impl Iterator<Item = &'unit MirOperation> {
    block
        .operations()
        .iter()
        .map(|operation| unit.operation(*operation).expect("a block lists its own operations"))
}

pub(super) fn result_type(unit: &MirUnit, operation: &MirOperation) -> Option<TypeId> {
    operation
        .result()
        .map(|result| unit.value(result).expect("a unit has the results of its operations").ty())
}

/// Visits each block that runs after `block` or that the runtime enters where `block` suspends.
pub(super) fn for_each_following(unit: &MirUnit, block: &MirBlock, mut visit: impl FnMut(MirBlockId)) {
    block.terminator().kind().for_each_successor(&mut visit);

    for operation in operations(unit, block) {
        operation.kind().for_each_retained_block(&mut visit);
    }

    if let MirTerminatorKind::Suspend { resume_state, .. } = block.terminator().kind() {
        let state = frame_state(unit, *resume_state);

        visit(state.entry());
        visit(state.retention().broadcast());
    }
}

pub(super) fn frame_state(unit: &MirUnit, id: MirFrameStateId) -> &MirFrameState {
    unit.frame_descriptor()
        .and_then(|descriptor| descriptor.states().iter().find(|state| state.state() == id))
        .unwrap_or_else(|| panic!("a unit describes the frame state {id:?} that it names"))
}

/// What a unit needs once for each part.
pub(super) struct Changing {
    pub(super) blocks: BTreeSet<MirBlockId>,
    pub(super) storages: BTreeSet<MirStorageId>,
    /// The places that hold the result of a step.
    pub(super) stepped: BTreeSet<MirStorageId>,
}

impl Changing {
    pub(super) fn find(
        unit: &MirUnit,
        steps: &BTreeMap<MirBlockId, Step>,
        probe: &PartSemantics<'_>,
        cursor: TypeId,
    ) -> Self {
        let changes = |ty| probe.ty(ty) != ty;

        let storages = unit
            .storages_with_ids()
            .filter(|(_, storage)| changes(storage.ty()))
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>();

        let mut blocks = steps.keys().copied().collect::<BTreeSet<_>>();
        let mut followed = BTreeMap::<_, Vec<_>>::new();
        let mut users = BTreeMap::<_, Vec<_>>::new();
        let mut defined = BTreeMap::<_, Vec<_>>::new();

        for (id, block) in unit.blocks_with_ids() {
            let reset = last_reset(unit, block, cursor);

            // What runs after the start of a loop has no part, and neither does what follows.
            let in_part = reset.unwrap_or(block.operations().len());

            let mentions = operations(unit, block).take(in_part).any(|operation| {
                let mut kind = operation.kind().clone();

                replace_operation(&mut kind, &Probe(probe), probe);

                kind != *operation.kind() || result_type(unit, operation).is_some_and(changes)
            });

            let receives = block
                .parameters()
                .iter()
                .any(|parameter| changes(unit.value(*parameter).expect("a block has its parameters").ty()));

            let ends = reset.is_none() && {
                let mut kind = block.terminator().kind().clone();

                replace_terminator(&mut kind, &Probe(probe), probe);

                kind != *block.terminator().kind()
            };

            if mentions || receives || ends {
                blocks.insert(id);
            }

            if reset.is_none() {
                for_each_following(unit, block, |following| followed.entry(following).or_default().push(id));
            }

            let results = operations(unit, block).filter_map(MirOperation::result);

            defined.insert(id, block.parameters().iter().copied().chain(results).collect());

            let mut uses = |operand: &MirOperand| {
                if let MirOperand::Value(value) = operand {
                    users.entry(*value).or_default().push(id);
                }
            };

            for operation in operations(unit, block) {
                operation.kind().for_each_operand(&mut uses);
            }

            let terminator = block.terminator().kind();

            terminator.for_each_input(&mut uses);

            terminator.for_each_edge(|edge| {
                for argument in edge.arguments() {
                    argument.for_each_operand(&mut uses);
                }
            });
        }

        // The runtime enters a state at two blocks, and both belong to the same copy.
        let states = unit
            .frame_descriptor()
            .into_iter()
            .flat_map(|descriptor| descriptor.states())
            .flat_map(|state| {
                let blocks = [state.entry(), state.retention().broadcast()];

                [(blocks[0], blocks[1]), (blocks[1], blocks[0])]
            })
            .collect::<Vec<_>>();

        let mut pending = blocks.iter().copied().collect::<Vec<_>>();

        while let Some(block) = pending.pop() {
            let before = followed.get(&block).into_iter().flatten().copied();
            let using = defined[&block].iter().filter_map(|value| users.get(value)).flatten().copied();
            let paired = states.iter().filter(|(entry, _)| *entry == block).map(|(_, other)| *other);

            for needed in before.chain(using).chain(paired) {
                if blocks.insert(needed) {
                    pending.push(needed);
                }
            }
        }

        Self {
            blocks,
            storages,
            stepped: stepped_storages(unit, steps),
        }
    }
}

/// Returns where a block starts a loop over the parts for the last time.
pub(super) fn last_reset(unit: &MirUnit, block: &MirBlock, cursor: TypeId) -> Option<usize> {
    operations(unit, block)
        .collect::<Vec<_>>()
        .iter()
        .rposition(|operation| result_type(unit, operation) == Some(cursor))
}

/// Returns the storages that the results of steps are stored in.
pub(super) fn stepped_storages(unit: &MirUnit, steps: &BTreeMap<MirBlockId, Step>) -> BTreeSet<MirStorageId> {
    let mut results = BTreeSet::new();

    for (block, step) in steps {
        let block = unit.block(*block).expect("a step belongs to a block");

        results.insert(step.result);

        block.terminator().kind().for_each_edge(|edge| {
            let target = unit.block(edge.target()).expect("an edge leads to a block");

            for (parameter, argument) in target.parameters().iter().zip(edge.arguments()) {
                if *argument == MirOperand::Value(step.result) {
                    results.insert(*parameter);
                }
            }
        });
    }

    unit.operations()
        .iter()
        .filter_map(|operation| match operation.kind() {
            MirOperationKind::Store { destination, value: MirOperand::Value(value), .. }
                if results.contains(value) && destination.projections().is_empty() =>
            {
                Some(destination.storage())
            }
            _ => None,
        })
        .collect()
}
