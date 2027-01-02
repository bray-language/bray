use std::collections::{BTreeMap, BTreeSet};

use bray_ir::{
    MirBlock, MirBlockId, MirCallArgument, MirOperand, MirOperation, MirOperationKind, MirPlace, MirStorageId,
    MirStorageKind, MirStoreKind, MirUnit, MirValueId,
};

use super::returned::{creates_in_place, names_storage, storage_references, value_uses};

/// The copies that a unit doesn't need, because one place can hold a value from its creation until its use.
///
/// The initialization of a storage promises that it held no live value before. So a value that is only stored there can
/// already rest there when an operation or an edge creates it, as long as nothing names the storage in between.
#[derive(Default)]
pub(in crate::translation::unit) struct PlacedValues {
    values: BTreeMap<MirValueId, MirStorageId>,
    passed: BTreeSet<MirStorageId>,
    /// What the unit puts into each storage that it only fills once and then moves once.
    carried: BTreeMap<MirStorageId, MirOperand>,
}

impl PlacedValues {
    /// Returns the storage where the unit can create a value.
    pub(in crate::translation::unit) fn storage(&self, value: MirValueId) -> Option<MirStorageId> {
        self.values.get(&value).copied()
    }

    /// Returns the storage of an argument when the unit only fills it to pass its value to one call. The call can then
    /// take the storage itself.
    pub(in crate::translation::unit) fn passed_storage(&self, argument: &MirCallArgument) -> Option<MirStorageId> {
        moved_storage(argument).filter(|storage| self.passed.contains(storage))
    }

    /// Returns what a moved place got before, when its storage only carries that from one operation to another.
    pub(in crate::translation::unit) fn carried(&self, moved: &MirPlace) -> Option<&MirOperand> {
        moved
            .projections()
            .is_empty()
            .then(|| self.carried.get(&moved.storage()))
            .flatten()
    }
}

/// Finds the block parameters, call results and constructed values that can rest where they are stored, and the
/// storages that calls take.
pub(in crate::translation::unit) fn placed_values(unit: &MirUnit) -> PlacedValues {
    let uses = value_uses(unit);
    let used_once = |value: &MirValueId| uses.get(value) == Some(&1);

    let incoming = incoming_values(unit);

    // An edge can still read the storage for another parameter.
    let enters_freely = |parameter: &MirValueId, storage| {
        incoming.get(parameter).into_iter().flatten().all(|(block, _)| {
            let block = unit.block(*block).expect("a MIR edge leaves a block of its unit");
            let mut named = false;

            bray_ir::for_each_terminator_storage(block.terminator().kind(), |other| named |= other == storage);

            !named
        })
    };

    let references = storage_references(unit);
    let fills = fills(unit);

    let mut placed = PlacedValues {
        values: BTreeMap::new(),
        passed: passed_storages(unit, &fills, &references),
        carried: fills
            .into_iter()
            .filter(|(storage, fills)| fills.len() == 1 && references.get(storage) == Some(&2))
            .map(|(storage, fills)| (storage, fills[0].clone()))
            .collect(),
    };

    for block in unit.blocks() {
        let mut results = BTreeMap::new();

        for (position, operation) in operations(unit, block).enumerate() {
            if let Some((destination, value)) = initialization(operation)
                && used_once(&value)
                && holds(unit, destination, value)
                && let Some(created) = results
                    .get(&value)
                    .copied()
                    .or_else(|| block.parameters().contains(&value).then_some(0))
                && !names(operations(unit, block).take(position).skip(created), destination.storage())
                && enters_freely(&value, destination.storage())
            {
                placed.values.insert(value, destination.storage());
            }

            if creates_in_place(operation.kind())
                && let Some(result) = operation.result()
            {
                results.insert(result, position);
            }
        }
    }

    // Edges carry a value to a parameter that is known to rest in a storage, so the search starts at the stores. A block
    // can carry values for the same storage along different edges, and only one of them can rest there.
    let mut carried = BTreeSet::new();
    let mut targets = placed.values.keys().copied().collect::<Vec<_>>();

    while let Some(target) = targets.pop() {
        let storage = placed.values[&target];

        for (id, value) in incoming.get(&target).into_iter().flatten() {
            let MirOperand::Value(value) = value else {
                continue;
            };

            let block = unit.block(*id).expect("a MIR edge leaves a block of its unit");

            let created = if block.parameters().contains(value) {
                Some(0)
            } else {
                operations(unit, block)
                    .position(|operation| operation.result() == Some(*value) && creates_in_place(operation.kind()))
            };

            if let Some(created) = created
                && used_once(value)
                && !names(operations(unit, block).skip(created), storage)
                && enters_freely(value, storage)
                && carried.insert((*id, storage))
            {
                placed.values.insert(*value, storage);
                targets.push(*value);
            }
        }
    }

    placed
}

fn operations<'unit>(
    unit: &'unit MirUnit,
    block: &'unit MirBlock,
) -> impl DoubleEndedIterator<Item = &'unit MirOperation> + ExactSizeIterator + 'unit {
    block
        .operations()
        .iter()
        .map(|operation| unit.operation(*operation).expect("MIR block retains its operations"))
}

/// Returns the storage that an operation fills with a value, and the value.
fn initialization(operation: &MirOperation) -> Option<(&MirPlace, MirValueId)> {
    match operation.kind() {
        MirOperationKind::Store {
            kind: MirStoreKind::Initialize,
            destination,
            value: MirOperand::Value(value),
        } if destination.projections().is_empty() => Some((destination, *value)),
        _ => None,
    }
}

/// Whether a storage of the unit's own holds a value as it is.
fn holds(unit: &MirUnit, destination: &MirPlace, value: MirValueId) -> bool {
    let storage = unit
        .storage(destination.storage())
        .expect("a place names a storage of its unit");

    let value = unit.value(value).expect("a stored value belongs to its unit");

    matches!(storage.kind(), MirStorageKind::Local | MirStorageKind::Temporary)
        && storage.ty() == value.ty()
        && destination.ty() == value.ty()
}

fn names<'unit>(mut operations: impl Iterator<Item = &'unit MirOperation>, storage: MirStorageId) -> bool {
    operations.any(|operation| names_storage(operation.kind(), storage))
}

/// Collects what edges carry to each block parameter, with the blocks that the edges leave.
fn incoming_values(unit: &MirUnit) -> BTreeMap<MirValueId, Vec<(MirBlockId, &MirOperand)>> {
    let mut incoming = BTreeMap::<_, Vec<_>>::new();

    for (id, block) in unit.blocks_with_ids() {
        block.terminator().kind().for_each_edge(|edge| {
            let target = unit.block(edge.target()).expect("a MIR edge enters a block of its unit");

            for (parameter, argument) in target.parameters().iter().zip(edge.arguments()) {
                incoming.entry(*parameter).or_default().push((id, argument));
            }
        });
    }

    incoming
}

/// Collects what the unit puts into each storage as a whole.
fn fills(unit: &MirUnit) -> BTreeMap<MirStorageId, Vec<&MirOperand>> {
    let mut fills = BTreeMap::<_, Vec<_>>::new();

    for operation in unit.blocks().iter().flat_map(|block| operations(unit, block)) {
        if let MirOperationKind::Store { kind: MirStoreKind::Initialize, destination, value } = operation.kind()
            && destination.projections().is_empty()
        {
            fills.entry(destination.storage()).or_default().push(value);
        }
    }

    fills
}

/// Finds the storages that the unit only fills and then moves into one call.
fn passed_storages(
    unit: &MirUnit,
    fills: &BTreeMap<MirStorageId, Vec<&MirOperand>>,
    references: &BTreeMap<MirStorageId, usize>,
) -> BTreeSet<MirStorageId> {
    let mut moves = BTreeMap::<MirStorageId, usize>::new();

    for operation in unit.blocks().iter().flat_map(|block| operations(unit, block)) {
        if let MirOperationKind::Call(call) = operation.kind() {
            for storage in call.arguments().iter().filter_map(moved_storage) {
                *moves.entry(storage).or_default() += 1;
            }
        }
    }

    moves
        .into_iter()
        .filter(|(storage, moves)| {
            *moves == 1
                && matches!(
                    unit.storage(*storage).expect("a place names a storage of its unit").kind(),
                    MirStorageKind::Local | MirStorageKind::Temporary
                )
                && references.get(storage).copied() == fills.get(storage).map(|fills| fills.len() + moves)
        })
        .map(|(storage, _)| storage)
        .collect()
}

fn moved_storage(argument: &MirCallArgument) -> Option<MirStorageId> {
    let (MirCallArgument::Receiver { value, .. } | MirCallArgument::Explicit { value, .. }) = argument;

    match value {
        MirOperand::Move(place) if place.projections().is_empty() => Some(place.storage()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use bray_ir::{MirCallArgument, MirEdge, MirOperand, MirTerminatorKind};

    use super::super::fixture::fixture;
    use super::placed_values;

    #[test]
    fn a_call_result_rests_in_the_storage_that_a_later_block_fills_with_it() {
        let mut fixture = fixture();

        let [block, next] = std::array::from_fn(|_| fixture.block());

        let result = fixture.call(block, []);
        let carried = fixture.parameter(next);
        let local = fixture.local();

        fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(next, [MirOperand::Value(result)])));
        fixture.store(next, &local, MirOperand::Value(carried));
        fixture.returning(next, MirOperand::Copy(local.clone()));

        let placed = placed_values(&fixture.finish());

        assert_eq!(placed.storage(result), Some(local.storage()));
        assert_eq!(placed.storage(carried), Some(local.storage()));
    }

    #[test]
    fn a_value_stays_out_of_a_storage_that_is_read_before_it_is_stored() {
        let mut fixture = fixture();
        let block = fixture.block();
        let result = fixture.call(block, []);

        let [local, other] = std::array::from_fn(|_| fixture.local());

        fixture.store(block, &other, MirOperand::Copy(local.clone()));
        fixture.store(block, &local, MirOperand::Value(result));
        fixture.returning(block, MirOperand::Copy(local));

        assert_eq!(placed_values(&fixture.finish()).storage(result), None);
    }

    #[test]
    fn a_result_stays_out_of_a_storage_that_its_own_call_reads() {
        let mut fixture = fixture();
        let block = fixture.block();
        let local = fixture.local();
        let result = fixture.call(block, [MirOperand::Move(local.clone())]);

        fixture.store(block, &local, MirOperand::Value(result));
        fixture.returning(block, MirOperand::Copy(local));

        assert_eq!(placed_values(&fixture.finish()).storage(result), None);
    }

    #[test]
    fn values_that_leave_a_block_on_different_edges_do_not_share_a_storage() {
        let mut fixture = fixture();

        let [block, first, second] = std::array::from_fn(|_| fixture.block());

        let results: [_; 2] = std::array::from_fn(|_| fixture.call(block, []));
        let shared = fixture.local();

        let [then_edge, else_edge] = [(first, results[0]), (second, results[1])]
            .map(|(target, result)| MirEdge::new(target, [MirOperand::Value(result)]));

        fixture.branch(block, then_edge, else_edge);

        for target in [first, second] {
            let carried = fixture.parameter(target);

            fixture.store(target, &shared, MirOperand::Value(carried));
            fixture.returning(target, MirOperand::Copy(shared.clone()));
        }

        let placed = placed_values(&fixture.finish());

        assert_eq!(
            results.into_iter().filter(|result| placed.storage(*result).is_some()).count(),
            1
        );
    }

    #[test]
    fn a_storage_that_is_filled_and_moved_once_carries_its_value() {
        let mut fixture = fixture();
        let block = fixture.block();
        let result = fixture.call(block, []);

        let [carrier, local] = std::array::from_fn(|_| fixture.temporary());

        fixture.store(block, &carrier, MirOperand::Value(result));
        fixture.store(block, &local, MirOperand::Move(carrier.clone()));
        fixture.borrow(block, &local);
        fixture.returning(block, MirOperand::Move(local.clone()));

        let placed = placed_values(&fixture.finish());

        assert_eq!(placed.carried(&carrier), Some(&MirOperand::Value(result)));
        assert_eq!(placed.carried(&local), None);
    }

    #[test]
    fn a_call_takes_a_storage_that_only_holds_its_argument() {
        let mut fixture = fixture();
        let block = fixture.block();
        let result = fixture.call(block, []);

        let [local, output] = std::array::from_fn(|_| fixture.local());

        fixture.store(block, &local, MirOperand::Value(result));

        let argument = MirOperand::Move(local.clone());
        let outcome = fixture.call(block, [argument.clone()]);

        fixture.store(block, &output, MirOperand::Value(outcome));
        fixture.returning(block, MirOperand::Copy(output));

        let placed = placed_values(&fixture.finish());

        assert_eq!(
            placed.passed_storage(&MirCallArgument::positional(0, argument)),
            Some(local.storage())
        );
    }

    #[test]
    fn a_call_gets_its_own_copy_of_a_storage_that_something_else_reads() {
        let mut fixture = fixture();
        let block = fixture.block();
        let result = fixture.call(block, []);

        let [local, output, other] = std::array::from_fn(|_| fixture.local());

        fixture.store(block, &local, MirOperand::Value(result));
        fixture.store(block, &other, MirOperand::Copy(local.clone()));

        let argument = MirOperand::Move(local);
        let outcome = fixture.call(block, [argument.clone()]);

        fixture.store(block, &output, MirOperand::Value(outcome));
        fixture.returning(block, MirOperand::Copy(output));

        let placed = placed_values(&fixture.finish());

        assert_eq!(placed.passed_storage(&MirCallArgument::positional(0, argument)), None);
    }
}
