use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::CheckedMemoryOperationKind;
use bray_ir::{
    ConversionTarget, MirBlock, MirBlockId, MirOperand, MirOperationKind, MirStorage, MirStorageId, MirStorageKind,
    MirStoreKind, MirTerminatorKind, MirUnit, MirValueId,
};

use super::placed::PlacedValues;

/// Counts how often the operations and terminators of a unit use each value.
pub(super) fn value_uses(unit: &MirUnit) -> BTreeMap<MirValueId, usize> {
    let mut uses = BTreeMap::new();

    let mut count = |operand: &MirOperand| {
        if let MirOperand::Value(value) = operand {
            *uses.entry(*value).or_default() += 1;
        }
    };

    for block in unit.blocks() {
        for operation in block.operations() {
            unit.operation(*operation)
                .expect("MIR block retains its operations")
                .kind()
                .for_each_operand(&mut count);
        }

        let terminator = block.terminator().kind();

        terminator.for_each_input(&mut count);

        terminator.for_each_edge(|edge| {
            for argument in edge.arguments() {
                argument.for_each_operand(&mut count);
            }
        });
    }

    uses
}

/// The parts of a unit that only hold its result, so that they can rest in the storage that the caller provides.
///
/// A returned value leaves its block with the terminator, and a block has at most one of them. A returned storage is
/// filled and returned in one block, with the returned value of that block. Two of them therefore never need the
/// storage for different results. Another storage that the unit returns, also as the element of a nullable value, can
/// rest there for its whole life, when no block that it can be live in creates a different result. The caller does not
/// read the storage when the unit fails.
#[derive(Default)]
pub(in crate::translation::unit) struct ReturnedResults {
    values: BTreeSet<MirValueId>,
    passing: BTreeSet<MirStorageId>,
    resident: BTreeSet<MirStorageId>,
}

impl ReturnedResults {
    pub(in crate::translation::unit) fn contains_value(&self, value: MirValueId) -> bool {
        self.values.contains(&value)
    }

    pub(in crate::translation::unit) fn contains_storage(&self, storage: MirStorageId) -> bool {
        self.passes_along(storage) || self.resident.contains(&storage)
    }

    /// Whether the storage only passes a result along in a block that returns. Its value chooses where it is created.
    pub(in crate::translation::unit) fn passes_along(&self, storage: MirStorageId) -> bool {
        self.passing.contains(&storage)
    }
}

/// Finds the block parameters, call results and storages that a unit returns, and that can rest in the result storage.
///
/// `placed` has the values that are created in the storage that a later operation stores them in.
pub(in crate::translation::unit) fn returned_results(unit: &MirUnit, placed: &PlacedValues) -> ReturnedResults {
    let uses = value_uses(unit);
    let references = storage_references(unit);
    let mut filled = BTreeMap::<MirStorageId, usize>::new();

    for (_, block, result) in returns(unit) {
        for storage in stored_result(unit, block, result, |_| true).1 {
            *filled.entry(storage).or_default() += 1;
        }
    }

    // Every block that returns the storage also fills it, so nothing else refers to it.
    let only_returned =
        |storage: MirStorageId| filled.get(&storage).map(|blocks| blocks * 2) == references.get(&storage).copied();

    let mut returned = ReturnedResults::default();
    let mut results = BTreeMap::new();
    let mut kept = BTreeMap::<_, BTreeSet<_>>::new();
    let mut blocks = BTreeSet::new();
    let mut filling = BTreeMap::new();

    for (id, block, result) in returns(unit) {
        let (result, storages) = stored_result(unit, block, result, only_returned);

        let present = present_value(unit, block, result).filter(|(value, _)| uses.get(value) == Some(&1));
        let own = own_storage(unit, present.map_or(result, |(_, element)| element));

        if let Some(own) = own {
            kept.entry(own).or_default().extend(present.map(|(value, _)| value));
        }

        if !storages.is_empty() || present.is_some() {
            filling.insert(id, own.filter(|storage| is_last_use(unit, block, *storage, result)));
        }

        returned.passing.extend(storages);
        results.insert(id, result);
    }

    add_values(unit, &uses, &results, &mut returned, &mut blocks, |operation| {
        matches!(operation, MirOperationKind::Call(_))
    });

    filling.extend(blocks.iter().map(|block| (*block, None)));

    let (resident, occupied) = resident_storages(unit, placed, kept.keys().copied(), &filling);

    for storage in &resident {
        returned.values.extend(&kept[storage]);
    }

    returned.resident = resident;

    // A local that stays in the result storage saves more than a value that is built there at the end.
    blocks.extend(occupied);
    add_values(unit, &uses, &results, &mut returned, &mut blocks, creates_in_place);

    returned
}

/// Adds the returned values that `creates` selects, at most one in each block that `blocks` doesn't have yet.
///
/// `results` has the result of each block that returns.
fn add_values(
    unit: &MirUnit,
    uses: &BTreeMap<MirValueId, usize>,
    results: &BTreeMap<MirBlockId, &MirOperand>,
    returned: &mut ReturnedResults,
    blocks: &mut BTreeSet<MirBlockId>,
    creates: fn(&MirOperationKind) -> bool,
) {
    // Edges carry a value to a parameter that is known to be returned, so the search starts at the returns.
    loop {
        let before = blocks.len();

        for (id, block) in unit.blocks_with_ids() {
            if blocks.contains(&id) {
                continue;
            }

            let value = created_values(unit, block, creates).find(|value| {
                let returning = match results.get(&id) {
                    Some(result) => usize::from(**result == MirOperand::Value(*value)),
                    None => carrying_uses(unit, block, *value, returned),
                };

                returning > 0 && uses.get(value) == Some(&returning)
            });

            if let Some(value) = value {
                returned.values.insert(value);
                blocks.insert(id);
            }
        }

        if blocks.len() == before {
            break;
        }
    }
}

/// Whether an operation can create its result in a storage that the unit chooses.
pub(super) fn creates_in_place(operation: &MirOperationKind) -> bool {
    match operation {
        MirOperationKind::Call(_) | MirOperationKind::Aggregate(_) | MirOperationKind::Construct(_) => true,
        MirOperationKind::Convert { conversion, .. } => matches!(
            conversion.target(),
            ConversionTarget::NullablePresent | ConversionTarget::Composite(_)
        ),
        MirOperationKind::Memory(memory) => matches!(
            memory.kind(),
            CheckedMemoryOperationKind::Read { .. }
                | CheckedMemoryOperationKind::RawBufferPop { .. }
                | CheckedMemoryOperationKind::UninitMove { .. }
        ),
        _ => false,
    }
}

/// Selects the returned storages that can rest in the result storage for their whole life, and the blocks where they
/// can be live.
///
/// `filling` has the blocks that create a result there, with the storage that the result comes from.
fn resident_storages(
    unit: &MirUnit,
    placed: &PlacedValues,
    returned: impl Iterator<Item = MirStorageId>,
    filling: &BTreeMap<MirBlockId, Option<MirStorageId>>,
) -> (BTreeSet<MirStorageId>, BTreeSet<MirBlockId>) {
    let mut resident = BTreeSet::new();
    let mut occupied = BTreeSet::new();

    for storage in returned {
        // A storage holds nothing before a block names it. After that it can be live wherever control goes.
        let live = reachable_blocks(unit, holding_blocks(unit, placed, storage));

        let is_free =
            |block| !occupied.contains(block) && filling.get(block).is_none_or(|source| *source == Some(storage));

        if live.iter().all(is_free) {
            occupied.extend(live);
            resident.insert(storage);
        }
    }

    (resident, occupied)
}

/// Returns the storage of the unit's own that an operand takes as a whole.
pub(super) fn own_storage(unit: &MirUnit, operand: &MirOperand) -> Option<MirStorageId> {
    let (MirOperand::Move(place) | MirOperand::Copy(place)) = operand else {
        return None;
    };

    let storage = unit.storage(place.storage()).expect("a place names a storage of its unit");

    (place.projections().is_empty()
        && place.ty() == storage.ty()
        && matches!(storage.kind(), MirStorageKind::Local | MirStorageKind::Temporary))
    .then(|| place.storage())
}

/// Returns the nullable value that a result is, with its element, if the block wraps it.
fn present_value<'unit>(
    unit: &'unit MirUnit,
    block: &MirBlock,
    result: &MirOperand,
) -> Option<(MirValueId, &'unit MirOperand)> {
    let MirOperand::Value(value) = result else {
        return None;
    };

    let creator = block
        .operations()
        .iter()
        .map(|operation| unit.operation(*operation).expect("MIR block retains its operations"))
        .find(|operation| operation.result() == Some(*value))?;

    match creator.kind() {
        MirOperationKind::Convert { operand, conversion }
            if matches!(conversion.target(), ConversionTarget::NullablePresent) =>
        {
            Some((*value, operand))
        }
        _ => None,
    }
}

/// Whether the operations of a block don't name a storage again after one of them takes the result from it.
fn is_last_use(unit: &MirUnit, block: &MirBlock, storage: MirStorageId, result: &MirOperand) -> bool {
    block
        .operations()
        .iter()
        .rev()
        .map(|operation| unit.operation(*operation).expect("MIR block retains its operations"))
        .find(|operation| names_storage(operation.kind(), storage))
        .is_some_and(|operation| match operation.kind() {
            MirOperationKind::Store { value, .. } => value == result,
            _ => operation.result().map(MirOperand::Value).as_ref() == Some(result),
        })
}

pub(super) fn names_storage(operation: &MirOperationKind, storage: MirStorageId) -> bool {
    let mut named = false;

    bray_ir::for_each_operation_storage(operation, |other| named |= other == storage);

    named
}

/// Returns the blocks that name a storage or create a value in it.
fn holding_blocks(unit: &MirUnit, placed: &PlacedValues, storage: MirStorageId) -> Vec<MirBlockId> {
    let holds = |block: &MirBlock| {
        let mut named = false;

        bray_ir::for_each_terminator_storage(block.terminator().kind(), |other| named |= other == storage);

        named
            || created_values(unit, block, creates_in_place).any(|value| placed.storage(value) == Some(storage))
            || block.operations().iter().any(|operation| {
                let operation = unit.operation(*operation).expect("MIR block retains its operations");

                names_storage(operation.kind(), storage)
            })
    };

    unit.blocks_with_ids()
        .filter_map(|(id, block)| holds(block).then_some(id))
        .collect()
}

/// Returns the given blocks and every block that control can reach from them.
fn reachable_blocks(unit: &MirUnit, mut pending: Vec<MirBlockId>) -> BTreeSet<MirBlockId> {
    let mut reached = BTreeSet::new();

    while let Some(id) = pending.pop() {
        if reached.insert(id) {
            unit.block(id)
                .expect("a MIR edge enters a block of its unit")
                .terminator()
                .kind()
                .for_each_edge(|edge| pending.push(edge.target()));
        }
    }

    reached
}

fn returns(unit: &MirUnit) -> impl Iterator<Item = (MirBlockId, &MirBlock, &MirOperand)> {
    unit.blocks_with_ids()
        .filter_map(|(id, block)| match block.terminator().kind() {
            MirTerminatorKind::Return { value: Some(result) } => Some((id, block, result)),
            _ => None,
        })
}

/// Counts how often a unit names each storage.
pub(super) fn storage_references(unit: &MirUnit) -> BTreeMap<MirStorageId, usize> {
    let mut references = BTreeMap::new();

    let mut count = |storage| *references.entry(storage).or_default() += 1;

    for block in unit.blocks() {
        for operation in block.operations() {
            bray_ir::for_each_operation_storage(
                unit.operation(*operation).expect("MIR block retains its operations").kind(),
                &mut count,
            );
        }

        bray_ir::for_each_terminator_storage(block.terminator().kind(), &mut count);
    }

    // A pointer that names a storage reaches it without a reference to it.
    unit.storages()
        .iter()
        .filter_map(MirStorage::addresses)
        .for_each(|place| count(place.storage()));

    references
}

/// Follows the result of a returning block back through the storages that the block only passes it along in.
fn stored_result<'unit>(
    unit: &'unit MirUnit,
    block: &'unit MirBlock,
    mut result: &'unit MirOperand,
    only_returned: impl Fn(MirStorageId) -> bool,
) -> (&'unit MirOperand, Vec<MirStorageId>) {
    let mut storages = Vec::new();

    for operation in block.operations().iter().rev() {
        let MirOperand::Move(place) = result else {
            break;
        };

        let storage = place.storage();

        let passes_along = place.projections().is_empty()
            && only_returned(storage)
            && unit.storage(storage).is_some_and(|storage| {
                matches!(
                    storage.kind(),
                    MirStorageKind::Local | MirStorageKind::Temporary | MirStorageKind::Return
                )
            });

        if !passes_along {
            break;
        }

        if let MirOperationKind::Store { kind: MirStoreKind::Initialize, destination, value } =
            unit.operation(*operation).expect("MIR block retains its operations").kind()
            && destination == place
        {
            storages.push(storage);
            result = value;
        }
    }

    (result, storages)
}

/// Returns the parameters of a block and the results of the operations that `creates` selects.
fn created_values<'unit>(
    unit: &'unit MirUnit,
    block: &'unit MirBlock,
    creates: fn(&MirOperationKind) -> bool,
) -> impl Iterator<Item = MirValueId> + 'unit {
    let results = block.operations().iter().filter_map(move |operation| {
        let operation = unit.operation(*operation).expect("MIR block retains its operations");

        creates(operation.kind()).then(|| operation.result()).flatten()
    });

    block.parameters().iter().copied().chain(results)
}

/// Counts the edge arguments of a block that carry a value to a returned parameter.
fn carrying_uses(unit: &MirUnit, block: &MirBlock, value: MirValueId, returned: &ReturnedResults) -> usize {
    let operand = MirOperand::Value(value);
    let mut count = 0;

    block.terminator().kind().for_each_edge(|edge| {
        let target = unit.block(edge.target()).expect("a MIR edge enters a block of its unit");

        count += target
            .parameters()
            .iter()
            .zip(edge.arguments())
            .filter(|(parameter, argument)| *argument == &operand && returned.contains_value(**parameter))
            .count();
    });

    count
}

#[cfg(test)]
mod tests {
    use bray_ir::{MirEdge, MirOperand, MirTerminatorKind, MirUnit};

    use super::super::fixture::fixture;
    use super::super::placed::placed_values;
    use super::{ReturnedResults, returned_results};

    fn returned(unit: &MirUnit) -> ReturnedResults {
        returned_results(unit, &placed_values(unit))
    }

    #[test]
    fn a_result_rests_in_the_caller_storage_from_its_call_to_the_return() {
        let mut fixture = fixture();

        let [first, second, join] = std::array::from_fn(|_| fixture.block());

        let results = [first, second].map(|block| fixture.call(block, []));
        let joined = fixture.parameter(join);
        let local = fixture.local();

        for (block, result) in [first, second].into_iter().zip(results) {
            fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(join, [MirOperand::Value(result)])));
        }

        fixture.store(join, &local, MirOperand::Value(joined));
        fixture.returning(join, MirOperand::Move(local.clone()));

        let returned = returned(&fixture.finish());

        assert!(results.into_iter().all(|result| returned.contains_value(result)));
        assert!(returned.contains_value(joined));
        assert!(returned.contains_storage(local.storage()));
    }

    #[test]
    fn a_result_with_another_use_keeps_its_own_storage() {
        let mut fixture = fixture();

        let [block, join] = std::array::from_fn(|_| fixture.block());

        let result = fixture.call(block, []);
        let joined = fixture.parameter(join);
        let other = fixture.local();

        fixture.store(block, &other, MirOperand::Value(result));

        fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(join, [MirOperand::Value(result)])));

        fixture.returning(join, MirOperand::Value(joined));

        let returned = returned(&fixture.finish());

        assert!(!returned.contains_value(result));
        assert!(returned.contains_value(joined));
    }

    #[test]
    fn returns_can_share_the_storage_that_each_of_them_fills() {
        let mut fixture = fixture();
        let blocks: [_; 2] = std::array::from_fn(|_| fixture.block());
        let shared = fixture.local();

        let results = blocks.map(|block| {
            let result = fixture.call(block, []);

            fixture.store(block, &shared, MirOperand::Value(result));
            fixture.returning(block, MirOperand::Move(shared.clone()));

            result
        });

        let returned = returned(&fixture.finish());

        assert!(returned.contains_storage(shared.storage()));
        assert!(results.into_iter().all(|result| returned.contains_value(result)));
    }

    #[test]
    fn a_local_that_several_blocks_use_rests_in_the_result_storage() {
        let mut fixture = fixture();

        let [block, last] = std::array::from_fn(|_| fixture.block());

        let result = fixture.call(block, []);

        let [local, other] = std::array::from_fn(|_| fixture.local());

        fixture.store(block, &local, MirOperand::Value(result));
        fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(last, [])));
        fixture.store(last, &other, MirOperand::Copy(local.clone()));
        fixture.returning(last, MirOperand::Move(local.clone()));

        assert!(returned(&fixture.finish()).contains_storage(local.storage()));
    }

    #[test]
    fn a_result_from_before_a_local_exists_can_share_the_result_storage_with_it() {
        let mut fixture = fixture();

        let [block, early, late] = std::array::from_fn(|_| fixture.block());

        fixture.branch(block, MirEdge::new(early, []), MirEdge::new(late, []));

        let [early_result, late_result] = [early, late].map(|block| fixture.call(block, []));

        let local = fixture.local();

        fixture.returning(early, MirOperand::Value(early_result));

        fixture.store(late, &local, MirOperand::Value(late_result));
        fixture.returning(late, MirOperand::Move(local.clone()));

        let returned = returned(&fixture.finish());

        assert!(returned.contains_value(early_result));
        assert!(returned.contains_storage(local.storage()));
    }

    #[test]
    fn a_local_that_a_unit_returns_as_present_rests_in_the_result_storage() {
        let mut fixture = fixture();

        let block = fixture.block();
        let result = fixture.call(block, []);
        let local = fixture.local();

        fixture.store(block, &local, MirOperand::Value(result));

        let present = fixture.present(block, MirOperand::Move(local.clone()));

        fixture.returning(block, MirOperand::Value(present));

        let returned = returned(&fixture.finish());

        assert!(returned.contains_storage(local.storage()));
        assert!(returned.contains_value(present));
    }

    #[test]
    fn a_local_that_gets_a_new_value_after_a_unit_wraps_it_keeps_its_own_storage() {
        let mut fixture = fixture();

        let block = fixture.block();
        let local = fixture.local();

        let first = fixture.call(block, []);

        fixture.store(block, &local, MirOperand::Value(first));

        let present = fixture.present(block, MirOperand::Move(local.clone()));
        let second = fixture.call(block, []);

        fixture.store(block, &local, MirOperand::Value(second));
        fixture.returning(block, MirOperand::Value(present));

        let returned = returned(&fixture.finish());

        assert!(!returned.contains_storage(local.storage()));
    }

    #[test]
    fn a_local_keeps_its_own_storage_when_another_result_can_replace_it() {
        let mut fixture = fixture();

        let [block, kept, replaced] = std::array::from_fn(|_| fixture.block());

        let first = fixture.call(block, []);
        let local = fixture.local();

        fixture.store(block, &local, MirOperand::Value(first));
        fixture.branch(block, MirEdge::new(kept, []), MirEdge::new(replaced, []));
        fixture.returning(kept, MirOperand::Move(local.clone()));

        let second = fixture.call(replaced, []);

        fixture.returning(replaced, MirOperand::Value(second));

        let returned = returned(&fixture.finish());

        assert!(returned.contains_value(second));
        assert!(!returned.contains_storage(local.storage()));
    }

    #[test]
    fn a_local_keeps_its_own_storage_when_its_value_is_created_next_to_another_result() {
        let mut fixture = fixture();

        let [block, early, late] = std::array::from_fn(|_| fixture.block());

        let [early_result, late_result] = std::array::from_fn(|_| fixture.call(block, []));

        let [early_parameter, late_parameter] = [early, late].map(|block| fixture.parameter(block));

        let [local, other] = std::array::from_fn(|_| fixture.local());

        fixture.branch(
            block,
            MirEdge::new(early, [MirOperand::Value(early_result)]),
            MirEdge::new(late, [MirOperand::Value(late_result)]),
        );

        fixture.returning(early, MirOperand::Value(early_parameter));

        fixture.store(late, &local, MirOperand::Value(late_parameter));
        fixture.store(late, &other, MirOperand::Copy(local.clone()));
        fixture.returning(late, MirOperand::Move(local.clone()));

        let returned = returned(&fixture.finish());

        assert!(returned.contains_value(early_result));
        assert!(!returned.contains_storage(local.storage()));
    }

    #[test]
    fn a_local_that_is_filled_again_after_its_value_left_keeps_its_own_storage() {
        let mut fixture = fixture();

        let [block, last] = std::array::from_fn(|_| fixture.block());

        let [first, second] = std::array::from_fn(|_| fixture.call(block, []));

        let [local, passing] = std::array::from_fn(|_| fixture.local());

        fixture.store(block, &local, MirOperand::Value(first));
        fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(last, [])));
        fixture.store(last, &passing, MirOperand::Move(local.clone()));
        fixture.store(last, &local, MirOperand::Value(second));
        fixture.returning(last, MirOperand::Move(passing.clone()));

        let returned = returned(&fixture.finish());

        assert!(returned.contains_storage(passing.storage()));
        assert!(!returned.contains_storage(local.storage()));
    }

    #[test]
    fn only_one_of_two_locals_that_live_together_rests_in_the_result_storage() {
        let mut fixture = fixture();

        let [block, first, second] = std::array::from_fn(|_| fixture.block());

        let locals: [_; 2] = std::array::from_fn(|_| {
            let result = fixture.call(block, []);
            let local = fixture.local();

            fixture.store(block, &local, MirOperand::Value(result));

            local
        });

        fixture.branch(block, MirEdge::new(first, []), MirEdge::new(second, []));

        for (block, local) in [first, second].into_iter().zip(&locals) {
            fixture.returning(block, MirOperand::Move(local.clone()));
        }

        let returned = returned(&fixture.finish());

        assert_eq!(
            locals.iter().filter(|local| returned.contains_storage(local.storage())).count(),
            1
        );
    }
}
