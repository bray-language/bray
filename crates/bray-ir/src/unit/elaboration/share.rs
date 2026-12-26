use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::checks::read_values;
use crate::unit::local_id_remap::{MirLocalIdMapping, remap_operation, remap_terminator};
use crate::{
    MirBlockId, MirBlockKind, MirOperation, MirOperationKind, MirStorageId, MirTerminatorKind, MirUnit, MirValueId,
};

/// Finds the cleanup blocks of an elaborated body that do the same and continue in the same way, and returns for each of
/// them, except one, the one that can stand in for it.
///
/// Each exit ends the values of its own scopes, so without this, a body with many exits holds the ends of its first
/// values once for each of them. A shared block keeps the source of one of its exits.
pub(super) fn shared_blocks(unit: &MirUnit) -> BTreeMap<MirBlockId, MirBlockId> {
    let kept = kept_blocks(unit);
    let read = OnceCell::new();
    let is_read = |value| read.get_or_init(|| read_values(unit, |_, _| true)).contains(&value);

    let mut known = HashMap::new();
    let mut shared = Shared(BTreeMap::new());

    for block in successors_first(unit) {
        let data = unit.block(block).expect("a visited block belongs to the body");
        let operations = operations(unit, block);

        // Code outside cleanup keeps its own source, which its panics name. A result that is read belongs to the block
        // that makes it.
        if kept.contains(&block)
            || !data.parameters().is_empty()
            || (data.kind() == MirBlockKind::Ordinary && !data.operations().is_empty())
            || operations.clone().filter_map(MirOperation::result).any(is_read)
        {
            continue;
        }

        let code = Code {
            kind: data.kind(),
            operations: operations.map(|operation| shared.operation(operation.kind())).collect(),
            terminator: shared.terminator(data.terminator().kind()),
        };

        match known.entry(code) {
            Entry::Occupied(equal) => {
                shared.0.insert(block, *equal.get());
            }
            Entry::Vacant(entry) => {
                entry.insert(block);
            }
        }
    }

    shared.0
}

/// What a block does, with shared blocks in place of the blocks that it names. Blocks with equal code run the same.
#[derive(Eq, Hash, PartialEq)]
struct Code<'unit> {
    kind: MirBlockKind,
    operations: Vec<Cow<'unit, MirOperationKind>>,
    terminator: Cow<'unit, MirTerminatorKind>,
}

/// The block that stands in for each block that has an equal one.
struct Shared(BTreeMap<MirBlockId, MirBlockId>);

impl Shared {
    fn operation<'unit>(&self, operation: &'unit MirOperationKind) -> Cow<'unit, MirOperationKind> {
        let mut operation = Cow::Borrowed(operation);
        let mut names_shared = false;

        operation.for_each_retained_block(|block| names_shared |= self.0.contains_key(&block));

        if names_shared {
            remap_operation(operation.to_mut(), self);
        }

        operation
    }

    fn terminator<'unit>(&self, terminator: &'unit MirTerminatorKind) -> Cow<'unit, MirTerminatorKind> {
        let mut terminator = Cow::Borrowed(terminator);
        let mut names_shared = false;

        terminator.for_each_successor(|block| names_shared |= self.0.contains_key(&block));

        if names_shared {
            remap_terminator(terminator.to_mut(), self);
        }

        terminator
    }
}

impl MirLocalIdMapping for Shared {
    fn block(&self, old: MirBlockId) -> MirBlockId {
        self.0.get(&old).copied().unwrap_or(old)
    }

    fn storage(&self, old: MirStorageId) -> MirStorageId {
        old
    }

    fn value(&self, old: MirValueId) -> MirValueId {
        old
    }
}

fn operations(unit: &MirUnit, block: MirBlockId) -> impl Iterator<Item = &MirOperation> + Clone {
    unit.block(block)
        .expect("a visited block belongs to the body")
        .operations()
        .iter()
        .map(|id| unit.operation(*id).expect("a block lists operations of its body"))
}

/// Returns the blocks that code outside the body enters or that a mark of the body names.
fn kept_blocks(unit: &MirUnit) -> BTreeSet<MirBlockId> {
    let mut kept = BTreeSet::from([unit.entry()]);

    if let Some(descriptor) = unit.frame_descriptor() {
        kept.extend(descriptor.states().iter().map(|state| state.entry()));
    }

    kept.extend(unit.cleanup_continuation().map(|continuation| continuation.tail()));
    kept.extend(unit.asserted_checks().iter().chain(unit.entry_checks()));
    kept.extend(unit.required_proofs().iter().map(|(block, _)| *block));

    kept
}

/// Returns the blocks of a body, each after the blocks that it names. A block of a loop can come before one of them.
fn successors_first(unit: &MirUnit) -> Vec<MirBlockId> {
    let mut visited = BTreeSet::new();
    let mut order = Vec::with_capacity(unit.blocks().len());

    for (start, _) in unit.blocks_with_ids() {
        let mut pending = vec![(start, false)];

        while let Some((block, finished)) = pending.pop() {
            if finished {
                order.push(block);
            } else if visited.insert(block) {
                let data = unit.block(block).expect("a successor belongs to the body");

                pending.push((block, true));
                data.terminator().kind().for_each_successor(|next| pending.push((next, false)));

                for operation in operations(unit, block) {
                    operation.kind().for_each_retained_block(|next| pending.push((next, false)));
                }
            }
        }
    }

    order
}
