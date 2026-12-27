use std::collections::{BTreeMap, BTreeSet};

use bray_ir::{MirBlockId, MirBlockKind, MirEdge, MirOperand, MirOperationId, MirTerminatorKind, MirValueId};

use super::super::ConcreteMirContext;
use super::analysis::{ScalarAnalysis, slot};

/// A block that does nothing but continue at another one.
struct PassingBlock<'edit> {
    parameters: &'edit [MirValueId],
    edge: MirEdge,
}

impl<C: ConcreteMirContext> ScalarAnalysis<'_, C> {
    /// Makes each edge that enters a block which only continues elsewhere go there directly.
    ///
    /// A pattern or a condition that yields a value leaves such a block for each of its outcomes. They hide a choice
    /// between values from the backend, and they count as work when it decides which bodies are small enough to copy.
    pub(super) fn skip_passing_blocks(
        &self,
        terminators: &mut BTreeMap<MirBlockId, MirTerminatorKind>,
        omitted: &BTreeSet<MirOperationId>,
    ) {
        let executable = || {
            self.unit
                .blocks_with_ids()
                .filter(|(block, _)| self.blocks[slot(block.slot())].executable)
        };

        let repeating = self.repeating_blocks(terminators);

        let passing = executable()
            .filter(|(id, _)| !repeating.contains(id))
            .filter_map(|(id, _)| Some((id, self.passing_block(id, terminators, omitted)?)))
            .collect::<BTreeMap<_, _>>();

        if passing.is_empty() {
            return;
        }

        for (id, block) in executable() {
            let terminator = terminators.get(&id).unwrap_or_else(|| block.terminator().kind());

            let selects = matches!(
                terminator,
                MirTerminatorKind::Goto(_)
                    | MirTerminatorKind::Branch { .. }
                    | MirTerminatorKind::PatternBranch { .. }
                    | MirTerminatorKind::Switch { .. }
            );

            let mut enters = false;

            terminator.for_each_edge(|edge| enters |= passing.contains_key(&edge.target()));

            if !selects || !enters {
                continue;
            }

            // The unit keeps its terminator, and the edit owns the changed one.
            let mut direct = terminator.clone();
            let mut changed = false;

            let _ = direct.try_for_each_edge_mut::<()>(|edge| {
                changed |= follow(edge, &passing);

                Ok(())
            });

            if changed {
                terminators.insert(id, direct);
            }
        }
    }

    /// Returns the blocks that start the next round of a loop.
    ///
    /// Each way through the body of a loop meets there. Without that block, the loop has several ways back to its start,
    /// and the backend doesn't unroll or vectorize it.
    fn repeating_blocks(&self, terminators: &BTreeMap<MirBlockId, MirTerminatorKind>) -> BTreeSet<MirBlockId> {
        let successors = |id| {
            let block = self.unit.block(id).expect("valid MIR block");
            let mut successors = Vec::new();

            terminators
                .get(&id)
                .unwrap_or_else(|| block.terminator().kind())
                .for_each_successor(|successor| successors.push(successor));

            successors
        };

        let entry = self.unit.entry();
        let mut visited = BTreeSet::from([entry]);
        let mut active = BTreeSet::from([entry]);
        let mut path = vec![(entry, successors(entry))];
        let mut repeating = BTreeSet::new();

        while let Some((id, pending)) = path.last_mut() {
            let id = *id;

            let Some(successor) = pending.pop() else {
                active.remove(&id);
                path.pop();

                continue;
            };

            if active.contains(&successor) {
                repeating.insert(id);
            } else if visited.insert(successor) {
                active.insert(successor);
                path.push((successor, successors(successor)));
            }
        }

        repeating
    }

    /// Returns where `id` continues if that is all it does and nothing else reads what enters it.
    fn passing_block(
        &self,
        id: MirBlockId,
        terminators: &BTreeMap<MirBlockId, MirTerminatorKind>,
        omitted: &BTreeSet<MirOperationId>,
    ) -> Option<PassingBlock<'_>> {
        let block = self.unit.block(id).expect("valid MIR block");

        let MirTerminatorKind::Goto(edge) = terminators.get(&id).unwrap_or_else(|| block.terminator().kind()) else {
            return None;
        };

        let target = self.unit.block(edge.target()).expect("valid MIR successor");
        let parameters = block.parameters();

        let passes = block.kind() == MirBlockKind::Ordinary
            && target.kind() == MirBlockKind::Ordinary
            && block.operations().iter().all(|operation| omitted.contains(operation))
            && parameters
                .iter()
                .all(|parameter| self.users[slot(parameter.slot())].iter().all(|user| *user == id))
            // Only a whole argument can take what a parameter received, not a part of a place.
            && edge.arguments().iter().all(|argument| {
                matches!(argument, MirOperand::Value(_)) || !reads_any(argument, parameters)
            });

        // Every edge that skips the block takes a copy of its arguments.
        passes.then(|| PassingBlock { parameters, edge: edge.clone() })
    }
}

/// Moves `edge` past the blocks that only continue elsewhere. Returns whether it changed.
fn follow(edge: &mut MirEdge, passing: &BTreeMap<MirBlockId, PassingBlock<'_>>) -> bool {
    let mut visited = BTreeSet::new();

    while visited.insert(edge.target())
        && let Some(block) = passing.get(&edge.target())
        && let Some(direct) = pass(edge, block)
    {
        *edge = direct;
    }

    visited.len() > 1
}

/// Returns the edge that does what `edge` and then `block` do. Returns `None` when an argument that reads storage would
/// no longer read it once and before the arguments of the block do.
fn pass(edge: &MirEdge, block: &PassingBlock<'_>) -> Option<MirEdge> {
    let PassingBlock { parameters, edge: next } = block;

    if edge.arguments().iter().any(reads_storage) {
        let once = parameters.iter().all(|parameter| {
            let uses = next.arguments().iter().filter(|argument| is_value(argument, *parameter));

            uses.count() == 1
        });

        if !once || next.arguments().iter().any(reads_storage) {
            return None;
        }
    }

    let arguments = next.arguments().iter().map(|argument| {
        let received = parameters.iter().position(|parameter| is_value(argument, *parameter));

        // Each edge owns its arguments.
        received.map_or(argument, |position| &edge.arguments()[position]).clone()
    });

    Some(MirEdge::new(next.target(), arguments))
}

fn is_value(operand: &MirOperand, value: MirValueId) -> bool {
    matches!(operand, MirOperand::Value(read) if *read == value)
}

fn reads_any(operand: &MirOperand, values: &[MirValueId]) -> bool {
    let mut reads = false;

    operand.for_each_operand(|operand| reads |= values.iter().any(|value| is_value(operand, *value)));

    reads
}

fn reads_storage(operand: &MirOperand) -> bool {
    matches!(operand, MirOperand::Copy(_) | MirOperand::Move(_))
}

#[cfg(test)]
mod tests {
    use bray_ir::{
        MirBlockKind, MirEdge, MirOperand, MirPlace, MirSourceAnchor, MirStorageKind, MirUnitBuilder, MirUnitKind,
    };
    use bray_symbols::{SemanticValueStore, TypeData};

    use super::{PassingBlock, pass};

    #[test]
    fn an_edge_that_moves_a_value_skips_only_a_block_that_passes_it_on_once() {
        let values = SemanticValueStore::try_new().expect("fixture semantic value store must be valid");
        let ty = values.intern_type(TypeData::tuple([])).expect("fixture type must be interned");
        let bound = bray_testing::test_bound_unit(62);
        let source = MirSourceAnchor::from(bound.key().source());

        let mut builder = MirUnitBuilder::for_bound(
            bray_mir_construction::MirConstructionCapability::obtain(),
            bound.identity(),
            MirUnitKind::Synchronous,
            bray_testing::test_mir_target(),
        );

        let [passing, target] =
            [(); 2].map(|()| builder.push_block(source.clone(), MirBlockKind::Ordinary).expect("block fits"));

        let parameter = builder
            .push_block_parameter(passing, source.clone(), ty)
            .expect("parameter fits");

        let storage = builder
            .push_storage(source, MirStorageKind::Temporary, ty)
            .expect("storage fits");

        let moved = MirOperand::Move(MirPlace::new(storage, [], ty));
        let edge = MirEdge::new(passing, [moved.clone()]);

        let direct = |uses| {
            let block = PassingBlock {
                parameters: &[parameter],
                edge: MirEdge::new(target, std::iter::repeat_n(MirOperand::Value(parameter), uses)),
            };

            pass(&edge, &block)
        };

        assert_eq!(direct(0), None);
        assert_eq!(direct(1), Some(MirEdge::new(target, [moved])));
        assert_eq!(direct(2), None);
    }
}
