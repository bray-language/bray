use std::collections::{BTreeMap, BTreeSet};

use bray_ir::{
    MirBlock, MirBlockId, MirOperand, MirOperationKind, MirPlace, MirProjectionKind, MirStorage, MirStorageId,
    MirStorageKind, MirStoreKind, MirUnit,
};

use super::placed::PlacedValues;
use super::returned::own_storage;

/// The storages that take their value from a part of another storage and can stay in that part.
///
/// A move ends the use of the part. The new owner can keep the value there as long as nothing names the other storage
/// while the new owner can still need the value.
#[derive(Default)]
pub(in crate::translation::unit) struct JoinedStorages(BTreeMap<MirStorageId, Joined>);

struct Joined {
    part: MirPlace,
    filled: MirBlockId,
    live: BTreeSet<MirBlockId>,
}

impl JoinedStorages {
    pub(in crate::translation::unit) fn contains(&self, storage: MirStorageId) -> bool {
        self.0.contains_key(&storage)
    }

    /// Returns each joined storage with the part of another storage that it stays in. The other storage has a place of
    /// its own.
    pub(in crate::translation::unit) fn iter(&self) -> impl Iterator<Item = (MirStorageId, &MirPlace)> {
        self.0.iter().map(|(storage, joined)| (*storage, &joined.part))
    }

    fn sharing(&self, storage: MirStorageId) -> impl Iterator<Item = (MirStorageId, &Joined)> {
        self.0
            .iter()
            .filter(move |(_, joined)| joined.part.storage() == storage)
            .map(|(storage, joined)| (*storage, joined))
    }
}

/// Finds the storages that can stay in the part of another storage that their value comes from.
///
/// `joins` tells which storages may take part.
pub(in crate::translation::unit) fn joined_storages(
    unit: &MirUnit,
    placed: &PlacedValues,
    joins: impl Fn(MirStorageId) -> bool,
) -> JoinedStorages {
    let mut joined = JoinedStorages::default();

    let moves = unit
        .blocks_with_ids()
        .flat_map(|(id, block)| {
            block.operations().iter().enumerate().filter_map(move |(position, operation)| {
                let operation = unit.operation(*operation).expect("MIR block retains its operations");

                let (storage, part) = moved_part(unit, operation.kind())?;

                Some((id, position, storage, part))
            })
        })
        .filter(|(_, _, storage, part)| joins(*storage) && joins(part.storage()))
        .collect::<Vec<_>>();

    if moves.is_empty() {
        return joined;
    }

    let names = Names::new(unit, placed);

    for (filled, position, storage, part) in moves {
        let source = part.storage();

        // One step is enough. A longer chain would have to compare the lives of all its storages.
        if joined.contains(storage) || joined.contains(source) || joined.sharing(storage).next().is_some() {
            continue;
        }

        // The scope of a borrow isn't known here. A new value for a temporary can only come after the scope of
        // everything that took a part of the old one.
        if names.borrowed.contains(&storage) && !is_temporary(unit, source) {
            continue;
        }

        let Some(live) = names.live_blocks(unit, filled, position, storage, source) else {
            continue;
        };

        let is_alone = joined.sharing(source).all(|(other, joined)| {
            joined.filled != filled
                && live.is_disjoint(&joined.live)
                && !joined.live.contains(&filled)
                && !live.contains(&joined.filled)
                && !live.iter().any(|block| names.contains(*block, other))
        });

        if is_alone {
            joined.0.insert(storage, Joined { part: part.clone(), filled, live });
        }
    }

    joined
}

/// Returns the storage that an operation fills by a move, and the fixed part of another storage that the value leaves.
fn moved_part<'unit>(unit: &MirUnit, operation: &'unit MirOperationKind) -> Option<(MirStorageId, &'unit MirPlace)> {
    let MirOperationKind::Store {
        kind: MirStoreKind::Initialize,
        destination,
        value: MirOperand::Move(part),
    } = operation
    else {
        return None;
    };

    let storage = own_storage(unit, &MirOperand::Move(destination.clone()))?;

    let is_fixed = part.projections().iter().all(|projection| {
        matches!(
            projection.kind(),
            MirProjectionKind::Field(_)
                | MirProjectionKind::TupleField(_)
                | MirProjectionKind::ActiveUnionPayloadField { .. }
                | MirProjectionKind::ActiveUnionPayloadElement { .. }
                | MirProjectionKind::NullableValue
        )
    });

    let source = unit.storage(part.storage()).expect("a place names a storage of its unit");

    (is_fixed
        && storage != part.storage()
        && part.ty() == destination.ty()
        && matches!(
            source.kind(),
            MirStorageKind::Local | MirStorageKind::Temporary | MirStorageKind::Parameter(_)
        ))
    .then_some((storage, part))
}

fn is_temporary(unit: &MirUnit, storage: MirStorageId) -> bool {
    matches!(
        unit.storage(storage).expect("a place names a storage of its unit").kind(),
        MirStorageKind::Temporary
    )
}

/// The storages that each step of a unit names, directly or through a pointer that the compiler made to one of them.
struct Names {
    /// The storages that the operations of a block name, and those that its end names.
    blocks: BTreeMap<MirBlockId, Vec<BTreeSet<MirStorageId>>>,
    borrowed: BTreeSet<MirStorageId>,
}

impl Names {
    fn new(unit: &MirUnit, placed: &PlacedValues) -> Self {
        let addressed = unit
            .storages_with_ids()
            .filter_map(|(id, storage)| MirStorage::addresses(storage).map(|place| (id, place.storage())))
            .collect::<BTreeMap<_, _>>();

        let add = |names: &mut BTreeSet<_>, mut storage| {
            while names.insert(storage)
                && let Some(target) = addressed.get(&storage)
            {
                storage = *target;
            }
        };

        let mut borrowed = BTreeSet::new();

        let blocks = unit
            .blocks_with_ids()
            .map(|(id, block)| {
                let mut steps = Vec::with_capacity(block.operations().len() + 1);

                for operation in block.operations() {
                    let operation = unit.operation(*operation).expect("MIR block retains its operations");
                    let mut names = BTreeSet::new();

                    bray_ir::for_each_operation_storage(operation.kind(), |storage| add(&mut names, storage));

                    if let Some(storage) = operation.result().and_then(|result| placed.storage(result)) {
                        add(&mut names, storage);
                    }

                    if let MirOperationKind::Borrow { place, .. } = operation.kind() {
                        borrowed.insert(place.storage());
                    }

                    steps.push(names);
                }

                steps.push(names_at_end(unit, block, placed, add));

                (id, steps)
            })
            .collect();

        Self { blocks, borrowed }
    }

    fn contains(&self, block: MirBlockId, storage: MirStorageId) -> bool {
        self.blocks[&block].iter().any(|names| names.contains(&storage))
    }

    /// Returns the other blocks where a storage can still need the value that it takes from `source` at one position.
    ///
    /// Returns nothing if the storage gets a value in another way, or if a step names `source` during that time.
    fn live_blocks(
        &self,
        unit: &MirUnit,
        filled: MirBlockId,
        position: usize,
        storage: MirStorageId,
        source: MirStorageId,
    ) -> Option<BTreeSet<MirBlockId>> {
        let naming = self
            .blocks
            .keys()
            .copied()
            .filter(|block| *block != filled && self.contains(*block, storage))
            .collect::<BTreeSet<_>>();

        let mut entered = BTreeSet::new();
        let mut leaving = BTreeMap::<_, Vec<_>>::new();
        let mut pending = vec![filled];

        while let Some(id) = pending.pop() {
            unit.block(id)
                .expect("a MIR edge enters a block of its unit")
                .terminator()
                .kind()
                .for_each_edge(|edge| {
                    let target = edge.target();

                    // The storage is filled again there.
                    if target != filled {
                        leaving.entry(target).or_default().push(id);

                        if entered.insert(target) {
                            pending.push(target);
                        }
                    }
                });
        }

        if !naming.is_subset(&entered) {
            return None;
        }

        let mut live = BTreeSet::new();
        let mut pending = naming.into_iter().collect::<Vec<_>>();

        while let Some(id) = pending.pop() {
            if id != filled && live.insert(id) {
                pending.extend(leaving.get(&id).into_iter().flatten());
            }
        }

        let steps = &self.blocks[&filled];

        let (before, after) = steps.split_at(position);

        let after = &after[1..];

        let last = if live.is_empty() {
            after
                .iter()
                .rposition(|names| names.contains(&storage))
                .map_or(0, |last| last + 1)
        } else {
            after.len()
        };

        let is_free = !before.iter().any(|names| names.contains(&storage))
            && !after[..last].iter().any(|names| names.contains(&source))
            && !live.iter().any(|block| self.contains(*block, source));

        is_free.then_some(live)
    }
}

/// Returns the storages that the end of a block names, also those that receive a value for the next block.
fn names_at_end(
    unit: &MirUnit,
    block: &MirBlock,
    placed: &PlacedValues,
    add: impl Fn(&mut BTreeSet<MirStorageId>, MirStorageId),
) -> BTreeSet<MirStorageId> {
    let mut names = BTreeSet::new();
    let end = block.terminator().kind();

    bray_ir::for_each_terminator_storage(end, |storage| add(&mut names, storage));

    end.for_each_edge(|edge| {
        let target = unit.block(edge.target()).expect("a MIR edge enters a block of its unit");

        for storage in target.parameters().iter().filter_map(|parameter| placed.storage(*parameter)) {
            add(&mut names, storage);
        }
    });

    names
}

#[cfg(test)]
mod tests {
    use bray_ir::{MirBlockId, MirEdge, MirOperand, MirPlace, MirStorageId, MirTerminatorKind};

    use super::super::fixture::{Fixture, fixture};
    use super::super::placed::placed_values;

    /// Returns the joined storages with their sources. The report of the fixture moves in ways of its own.
    fn joined(fixture: Fixture) -> Vec<(MirStorageId, MirStorageId)> {
        let report = fixture.report.storage();
        let unit = fixture.finish();

        super::joined_storages(&unit, &placed_values(&unit), |storage| storage != report)
            .iter()
            .map(|(storage, part)| (storage, part.storage()))
            .collect()
    }

    /// Fills a storage and moves its value into another one.
    fn take(fixture: &mut Fixture, block: MirBlockId, source: &MirPlace, storage: &MirPlace) {
        let value = fixture.call(block, []);

        fixture.store(block, source, MirOperand::Value(value));
        fixture.store(block, storage, MirOperand::Move(source.clone()));
    }

    #[test]
    fn a_local_stays_in_the_temporary_that_each_round_of_a_loop_fills_again() {
        let mut fixture = fixture();

        let [body, rest] = std::array::from_fn(|_| fixture.block());

        let temporary = fixture.temporary();
        let local = fixture.local();

        take(&mut fixture, body, &temporary, &local);
        fixture.end(body, MirTerminatorKind::Goto(MirEdge::new(rest, [])));
        fixture.call(rest, [MirOperand::Move(local.clone())]);
        fixture.end(rest, MirTerminatorKind::Goto(MirEdge::new(body, [])));

        assert_eq!(joined(fixture), [(local.storage(), temporary.storage())]);
    }

    #[test]
    fn a_local_keeps_its_own_storage_when_its_source_gets_a_new_value_before_its_last_use() {
        let mut fixture = fixture();

        let [block, refill, last] = std::array::from_fn(|_| fixture.block());

        let source = fixture.local();
        let local = fixture.local();

        take(&mut fixture, block, &source, &local);
        fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(refill, [])));

        let value = fixture.call(refill, []);

        fixture.store(refill, &source, MirOperand::Value(value));
        fixture.end(refill, MirTerminatorKind::Goto(MirEdge::new(last, [])));
        fixture.call(last, [MirOperand::Move(local)]);
        fixture.end(last, MirTerminatorKind::Unreachable);

        assert_eq!(joined(fixture), []);
    }

    #[test]
    fn a_local_keeps_its_own_storage_when_its_source_gets_a_new_value_in_the_same_block() {
        let mut fixture = fixture();

        let block = fixture.block();
        let source = fixture.local();
        let local = fixture.local();

        take(&mut fixture, block, &source, &local);

        let value = fixture.call(block, []);

        fixture.store(block, &source, MirOperand::Value(value));
        fixture.call(block, [MirOperand::Move(local)]);
        fixture.end(block, MirTerminatorKind::Unreachable);

        assert_eq!(joined(fixture), []);
    }

    #[test]
    fn a_local_that_another_block_can_fill_keeps_its_own_storage() {
        let mut fixture = fixture();

        let [block, taking, calling, join] = std::array::from_fn(|_| fixture.block());

        let source = fixture.local();
        let local = fixture.local();

        fixture.branch(block, MirEdge::new(taking, []), MirEdge::new(calling, []));
        take(&mut fixture, taking, &source, &local);

        let value = fixture.call(calling, []);

        fixture.store(calling, &local, MirOperand::Value(value));

        for block in [taking, calling] {
            fixture.end(block, MirTerminatorKind::Goto(MirEdge::new(join, [])));
        }

        fixture.call(join, [MirOperand::Move(local)]);
        fixture.end(join, MirTerminatorKind::Unreachable);

        assert_eq!(joined(fixture), []);
    }

    #[test]
    fn only_a_temporary_can_hold_a_borrowed_local() {
        let mut fixture = fixture();

        let block = fixture.block();
        let sources = [fixture.temporary(), fixture.local()];
        let locals = [fixture.local(), fixture.local()];

        for (source, local) in sources.iter().zip(&locals) {
            take(&mut fixture, block, source, local);
            fixture.borrow(block, local);
        }

        fixture.end(block, MirTerminatorKind::Unreachable);

        assert_eq!(joined(fixture), [(locals[0].storage(), sources[0].storage())]);
    }
}
