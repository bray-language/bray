//! The copies of the body of each loop over parts, one for each part.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use bray_mir_construction::MirConstructionCapability;
use bray_symbols::{BorrowKind, CallableDefinitionId, SemanticValueStore, TypeData, TypeId};

use super::builder::{BuilderStep, Builders};
use super::identities::{CopyIds, Position, replace_operation, replace_terminator};
use super::model::{MirPart, MirParts, MirPartsCase, MirPartsError};
use super::semantics::PartSemantics;
use super::steps::{Changing, Step, frame_state, operations, result_type, steps};
use crate::unit::direct_completion::renumber_frame_states;
use crate::unit::local_id_remap::MirLocalIdMapping;
use crate::unit::reconstruction::reconstruct_reachable;
use crate::{
    MirAggregate, MirAggregateKind, MirAsyncOperation, MirBlock, MirBlockId, MirEdge, MirFieldReference, MirFrameState,
    MirFrameStateId, MirImmediateValue, MirOperand, MirOperation, MirOperationKind, MirPatternPredicate, MirPlace,
    MirProjectionKind, MirSourceAnchor, MirStorageId, MirTerminatorKind, MirUnit, MirUnitBuilder, MirValueId,
};

/// Replaces each loop over the parts of a type with one copy of its body for each part. Code that says nothing about the
/// part stays shared by the copies.
///
/// A case has its parts in order. A union decides its case before the first part.
pub fn repeat_for_parts(
    capability: MirConstructionCapability,
    values: &SemanticValueStore,
    unit: &MirUnit,
    parts: &MirParts,
) -> Result<MirUnit, MirPartsError> {
    if steps(unit, parts.next).is_empty() {
        // A shared unit is cheap to clone.
        return Ok(unit.clone());
    }

    let builders = Builders::find(unit);
    let split = builders.with_separate_ends(capability, unit)?;
    let unit = split.as_ref().unwrap_or(unit);
    let steps = steps(unit, parts.next);
    let cursor = steps.values().next().expect("a unit with loops has a step").cursor.ty();

    let borrowed = [BorrowKind::Shared, BorrowKind::Mutable]
        .map(|kind| values.intern_type(TypeData::Borrow { kind, target: cursor }));

    let [shared, mutable] = borrowed;

    let kept = [cursor, shared?, mutable?];

    let probe = PartSemantics::new(values, Some(parts.probe), &kept);
    let changing = Changing::find(unit, &steps, &probe, cursor);

    probe.finish()?;

    // A loop has nothing to do for a case without parts, but there is a value to build for it.
    let cases = parts
        .cases
        .iter()
        .filter(|case| !builders.is_empty() || !case.parts.is_empty())
        .collect::<Vec<_>>();

    let mut flat = Vec::new();
    let mut case_parts = Vec::with_capacity(cases.len());

    for (index, case) in cases.iter().enumerate() {
        let start = flat.len();

        flat.extend(case.parts.iter().map(|part| (index, part)));
        case_parts.push(start..flat.len());
    }

    let mut semantics = BTreeMap::from([(Position::Start, PartSemantics::new(values, None, &kept))]);

    let exhausted = (0..cases.len()).map(Some).filter(|_| !builders.is_empty());

    for case in exhausted.chain([None]) {
        semantics.insert(Position::Exhausted(case), PartSemantics::new(values, None, &kept));
    }

    for (index, (_, part)) in flat.iter().enumerate() {
        semantics.insert(
            Position::Part(index),
            PartSemantics::new(values, Some(part.substitution), &kept),
        );
    }

    let mut copies = Copies {
        unit,
        values,
        parts,
        cases,
        case_parts,
        flat,
        builders,
        steps,
        changing,
        cursor,
        semantics,
        builder: MirUnitBuilder::for_expansion(capability, unit),
        blocks: BTreeMap::new(),
        storages: BTreeMap::new(),
        results: BTreeMap::new(),
        entries: BTreeMap::new(),
        outside: BTreeSet::new(),
        states: BTreeMap::new(),
        next_state: 0,
        pending: Vec::new(),
    };

    let entry = copies.run()?;

    for semantics in copies.semantics.values() {
        semantics.finish()?;
    }

    let repeated = copies.finish(entry);

    reconstruct_reachable(capability, &repeated)
        .map(|(unit, _)| unit)
        .map_err(Into::into)
}

impl MirUnit {
    /// Returns the type of the cursor that the loops of this unit over the parts of a type have. `next` moves it.
    pub fn parts_cursor(&self, next: CallableDefinitionId) -> Option<TypeId> {
        // Most units have no such loop, and the search for one is the only thing that they pay for.
        steps(self, next).into_values().next().map(|step| step.cursor.ty())
    }
}

pub(super) struct Copies<'a> {
    pub(super) unit: &'a MirUnit,
    pub(super) values: &'a SemanticValueStore,
    pub(super) parts: &'a MirParts,
    pub(super) cases: Vec<&'a MirPartsCase>,
    /// The positions of the parts of each case among those of all cases.
    pub(super) case_parts: Vec<Range<usize>>,
    /// The parts of all cases, each with the case that it belongs to.
    pub(super) flat: Vec<(usize, &'a MirPart)>,
    pub(super) builders: Builders,
    pub(super) steps: BTreeMap<MirBlockId, Step>,
    pub(super) changing: Changing,
    pub(super) cursor: TypeId,
    pub(super) semantics: BTreeMap<Position, PartSemantics<'a>>,
    /// Holds the original blocks too. Those that changed have no predecessor in the end.
    pub(super) builder: MirUnitBuilder,
    pub(super) blocks: BTreeMap<(MirBlockId, Position), MirBlockId>,
    pub(super) storages: BTreeMap<(MirStorageId, Position), MirStorageId>,
    pub(super) results: BTreeMap<(MirValueId, Position), MirValueId>,
    /// Where each step gives the part of a position.
    pub(super) entries: BTreeMap<(MirBlockId, Position), MirBlockId>,
    /// The frame states without a part, which keep their identities.
    pub(super) outside: BTreeSet<MirFrameStateId>,
    /// The frame states of the copies.
    pub(super) states: BTreeMap<(MirFrameStateId, Position), MirFrameStateId>,
    pub(super) next_state: u32,
    pub(super) pending: Vec<(MirBlockId, Position)>,
}

impl Copies<'_> {
    fn run(&mut self) -> Result<MirBlockId, MirPartsError> {
        let unit = self.unit;

        if let Some(descriptor) = unit.frame_descriptor() {
            self.next_state = u32::try_from(descriptor.states().len()).expect("the frame states of a unit have ids");
        }

        let entry = self.reach(unit.entry(), Position::Start)?;

        // The runtime also enters a frame that no suspension left.
        let descriptor = unit.frame_descriptor();

        let outside = descriptor
            .into_iter()
            .flat_map(|descriptor| {
                [
                    descriptor.states().first().map(MirFrameState::state),
                    descriptor.completion_state(),
                    descriptor.synchronous_disposal(),
                ]
            })
            .flatten();

        for state in outside {
            let state = frame_state(unit, state);

            self.outside.insert(state.state());

            for block in [state.entry(), state.retention().broadcast()] {
                self.reach(block, Position::Start)?;
            }
        }

        if let Some(continuation) = unit.cleanup_continuation() {
            self.reach(continuation.tail(), Position::Start)?;
        }

        // A block is found through the blocks before it, which define the values that it uses.
        while let Some((block, position)) = self.pending.pop() {
            self.copy_block(block, position)?;
        }

        Ok(entry)
    }

    /// Returns the copy of a block for a position, which exists from now on.
    pub(super) fn reach(&mut self, block: MirBlockId, position: Position) -> Result<MirBlockId, MirPartsError> {
        let position = self.position_of(block, position);

        if let Some(copy) = self.blocks.get(&(block, position)) {
            return Ok(*copy);
        }

        let copy = if self.changing.blocks.contains(&block) {
            let unit = self.unit;
            let original = unit.block(block).expect("a unit has the blocks that it names");
            let copy = self.builder.push_block(original.source().clone(), original.kind())?;

            for parameter in original.parameters() {
                let value = self.unit.value(*parameter).expect("a block has its parameters");
                let ty = self.semantics[&position].ty(value.ty());
                let result = self.builder.push_block_parameter(copy, value.source().clone(), ty)?;

                self.results.insert((*parameter, position), result);
            }

            copy
        } else {
            block
        };

        self.blocks.insert((block, position), copy);
        self.pending.push((block, position));

        Ok(copy)
    }

    /// Every position shares a block that doesn't change.
    fn position_of(&self, block: MirBlockId, position: Position) -> Position {
        if self.changing.blocks.contains(&block) {
            position
        } else {
            Position::Start
        }
    }

    fn original(&self, block: MirBlockId) -> &'_ MirBlock {
        self.unit.block(block).expect("a unit has the blocks that it names")
    }

    fn copy_block(&mut self, block: MirBlockId, mut position: Position) -> Result<(), MirPartsError> {
        let unit = self.unit;
        let original = unit.block(block).expect("a unit has the blocks that it names");
        let copy = self.blocks[&(block, position)];
        let changes = self.changing.blocks.contains(&block);

        for (index, operation) in operations(unit, original).enumerate() {
            if changes && self.steps.get(&block).is_some_and(|step| step.position == index) {
                return self.take_step(block, copy, position);
            }

            if result_type(unit, operation) == Some(self.cursor) {
                position = Position::Start;
            }

            if changes {
                self.copy_operation(copy, operation, position)?;
            }
        }

        // A block that doesn't change can still lead to one that does.
        if !changes {
            self.builder.take_terminator(copy);
        }

        self.end_copy(copy, original, position)
    }

    /// Ends the copy of a block with what follows it at a position.
    fn end_copy(&mut self, copy: MirBlockId, original: &MirBlock, position: Position) -> Result<(), MirPartsError> {
        let kind = self.copied_terminator(original, position)?;
        let last = operations(self.unit, original).last();

        if let Some(operation) = last
            && let Some(BuilderStep::End(builder)) = self.builders.step(operation)
        {
            return self.end_kept(copy, operation, builder, position, &kind);
        }

        self.builder.set_terminator(copy, original.terminator().source().clone(), kind);

        Ok(())
    }

    /// Adds the copy of an operation to a block.
    fn copy_operation(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        position: Position,
    ) -> Result<(), MirPartsError> {
        if let Some(step) = self.builders.step(operation) {
            return self.copy_builder_step(copy, operation, step, position);
        }

        let kind = self.copied_kind(operation, position)?;
        let ty = result_type(self.unit, operation).map(|ty| self.semantics[&position].ty(ty));

        self.push_result(copy, operation, kind, ty, position)
    }

    /// Returns what an operation does at a position.
    pub(super) fn copied_kind(
        &mut self,
        operation: &MirOperation,
        position: Position,
    ) -> Result<MirOperationKind, MirPartsError> {
        let mut kind = operation.kind().clone();

        let mut retained = Vec::new();

        kind.for_each_retained_block(|block| retained.push(block));

        for block in retained {
            self.reach_from(block, position)?;
        }

        let mut storages = BTreeSet::new();

        crate::walk::for_each_operation_storage(&kind, |storage| {
            storages.insert(storage);
        });

        self.copy_storages(storages, position)?;

        replace_operation(&mut kind, &self.ids(position), &self.semantics[&position]);

        if let MirOperationKind::Async(
            MirAsyncOperation::ResumeFrame { state, .. }
            | MirAsyncOperation::ComposeAwaitedFrame { resume_state: state, .. },
        ) = &mut kind
        {
            *state = self.copied_state(*state, position);
        }

        Ok(kind)
    }

    pub(super) fn push_result(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        kind: MirOperationKind,
        ty: Option<TypeId>,
        position: Position,
    ) -> Result<(), MirPartsError> {
        let result = self
            .builder
            .push_operation(copy, operation.source().clone(), kind, ty)?
            .result();

        if let (Some(old), Some(new)) = (operation.result(), result) {
            self.results.insert((old, position), new);
        }

        Ok(())
    }

    pub(super) fn copied_terminator(
        &mut self,
        original: &MirBlock,
        position: Position,
    ) -> Result<MirTerminatorKind, MirPartsError> {
        let mut kind = original.terminator().kind().clone();

        // Only the step knows whether the loop has another part.
        if let MirTerminatorKind::PatternBranch { subject, predicate, matched, unmatched } = &kind
            && let MirOperand::Copy(place) = subject
            && place.projections().is_empty()
            && self.changing.stepped.contains(&place.storage())
            && position != Position::Start
        {
            let is_present = matches!(position, Position::Part(_));

            let holds = match predicate {
                MirPatternPredicate::NullablePresent => is_present,
                MirPatternPredicate::NullableAbsent => !is_present,
                predicate => panic!("a loop only asks whether it has another part, not {predicate:?}"),
            };

            let edge = if holds {
                matched
            } else {
                unmatched
            };

            kind = MirTerminatorKind::Goto(edge.clone());
        }

        let mut following = Vec::new();

        kind.for_each_successor(|block| following.push(block));

        for block in following {
            self.reach_from(block, position)?;
        }

        let mut storages = BTreeSet::new();

        crate::walk::for_each_terminator_storage(&kind, |storage| {
            storages.insert(storage);
        });

        self.copy_storages(storages, position)?;

        if let MirTerminatorKind::Suspend { resume_state, .. } = &mut kind {
            let state = frame_state(self.unit, *resume_state);

            self.reach_from(state.entry(), position)?;
            self.reach_from(state.retention().broadcast(), position)?;

            *resume_state = self.copied_state(*resume_state, position);
        }

        replace_terminator(&mut kind, &self.ids(position), &self.semantics[&position]);

        Ok(kind)
    }

    /// Makes the copy of a block that code at a position names. The mapping of identities finds a shared block too.
    fn reach_from(&mut self, block: MirBlockId, position: Position) -> Result<(), MirPartsError> {
        self.reach(block, position)?;

        Ok(())
    }

    fn copied_state(&mut self, state: MirFrameStateId, position: Position) -> MirFrameStateId {
        if !self.changing.has_state(frame_state(self.unit, state)) {
            return state;
        }

        if position == Position::Start {
            self.outside.insert(state);

            return state;
        }

        *self.states.entry((state, position)).or_insert_with(|| {
            let copy = MirFrameStateId::new(self.next_state);

            self.next_state += 1;

            copy
        })
    }

    fn copy_storages(
        &mut self,
        storages: impl IntoIterator<Item = MirStorageId>,
        position: Position,
    ) -> Result<(), MirPartsError> {
        for storage in storages {
            if position == Position::Start
                || !self.changing.storages.contains(&storage)
                || self.builders.has(storage)
                || self.storages.contains_key(&(storage, position))
            {
                continue;
            }

            let original = self.unit.storage(storage).expect("a unit has the storages that it names");
            let ty = self.semantics[&position].ty(original.ty());

            // Only the check of the flow, which comes before this, asks what a pointer in the storage addresses.
            let copy = self
                .builder
                .push_storage(original.source().clone(), original.kind().clone(), ty)?;

            self.storages.insert((storage, position), copy);
        }

        Ok(())
    }

    pub(super) fn ids(&self, position: Position) -> CopyIds<'_> {
        CopyIds {
            semantics: &self.semantics[&position],
            position,
            blocks: &self.blocks,
            storages: &self.storages,
            results: &self.results,
        }
    }

    /// Ends a copy of a block that steps to the next part with the way to that part.
    fn take_step(&mut self, block: MirBlockId, copy: MirBlockId, position: Position) -> Result<(), MirPartsError> {
        let source = self.original(block).terminator().source().clone();

        let next = match position {
            Position::Start => return self.choose_case(block, copy, &source),
            Position::Part(index) => {
                let case = self.case_of(index);

                if index + 1 < self.case_parts(case).end {
                    Position::Part(index + 1)
                } else {
                    self.exhausted(case)
                }
            }
            Position::Exhausted(_) => position,
        };

        let target = self.part_entry(block, next)?;

        self.builder
            .set_terminator(copy, source, MirTerminatorKind::Goto(MirEdge::new(target, [])));

        Ok(())
    }

    /// Ends a block with the way to the first part of the case that the value has.
    fn choose_case(
        &mut self,
        block: MirBlockId,
        copy: MirBlockId,
        source: &MirSourceAnchor,
    ) -> Result<(), MirPartsError> {
        let mut current = copy;

        for (index, case) in self.cases.clone().into_iter().enumerate() {
            let position = if case.parts.is_empty() {
                self.exhausted(index)
            } else {
                Position::Part(self.case_parts(index).start)
            };

            let target = self.part_entry(block, position)?;

            // A unit that builds a value has all cases, so that no test is left for the last one.
            let is_certain = !self.builders.is_empty() && index + 1 == self.cases.len();

            let Some(variant) = case.variant.filter(|_| !is_certain) else {
                self.builder
                    .set_terminator(current, source.clone(), MirTerminatorKind::Goto(MirEdge::new(target, [])));

                return Ok(());
            };

            let other = self.builder.push_block(source.clone(), self.original(block).kind())?;
            let whole = self.whole(block);

            self.builder.set_terminator(
                current,
                source.clone(),
                MirTerminatorKind::PatternBranch {
                    subject: MirOperand::Copy(whole),
                    predicate: MirPatternPredicate::ActiveUnionVariant(variant),
                    matched: MirEdge::new(target, []),
                    unmatched: MirEdge::new(other, []),
                },
            );

            current = other;
        }

        // There is no value of a type without cases.
        if !self.builders.is_empty() {
            self.builder
                .set_terminator(current, source.clone(), MirTerminatorKind::Unreachable);

            return Ok(());
        }

        let exhausted = self.part_entry(block, Position::Exhausted(None))?;

        self.builder
            .set_terminator(current, source.clone(), MirTerminatorKind::Goto(MirEdge::new(exhausted, [])));

        Ok(())
    }

    /// Returns the case that a part belongs to.
    pub(super) fn case_of(&self, part: usize) -> usize {
        self.flat[part].0
    }

    /// Returns the positions of the parts of a case among those of all cases.
    pub(super) fn case_parts(&self, case: usize) -> Range<usize> {
        // A range is two numbers.
        self.case_parts[case].clone()
    }

    /// Returns the position after the last part of a case.
    fn exhausted(&self, case: usize) -> Position {
        Position::Exhausted((!self.builders.is_empty()).then_some(case))
    }

    /// Returns the value whose parts the loop of a step is over.
    fn whole(&self, block: MirBlockId) -> MirPlace {
        let cursor = &self.steps[&block].cursor;

        let TypeData::Named { substitution, .. } = *self.values.type_data(self.cursor) else {
            panic!("the cursor over the parts of a value is a struct");
        };

        let Some(bray_symbols::GenericArgument::Type(whole)) = self
            .values
            .generic_substitution_data(substitution)
            .bindings()
            .last()
            .map(|binding| binding.argument())
        else {
            panic!("the last argument of a cursor over parts is the type of the whole value");
        };

        let borrow = self
            .values
            .intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target: whole })
            .expect("the field of the cursor has the type");

        cursor
            .project(
                MirProjectionKind::Field(MirFieldReference::Struct(self.parts.whole_field)),
                borrow,
            )
            .project(MirProjectionKind::Dereference, whole)
    }

    /// Returns the block that gives the part of a position as the result of a step, and continues after the step.
    fn part_entry(&mut self, block: MirBlockId, position: Position) -> Result<MirBlockId, MirPartsError> {
        if let Some(entry) = self.entries.get(&(block, position)) {
            return Ok(*entry);
        }

        let unit = self.unit;
        let original = unit.block(block).expect("a step belongs to a block");
        let source = original.terminator().source();
        let result = self.steps[&block].result;
        let ty = unit.value(result).expect("a step gives a value").ty();
        let ty = self.semantics[&position].ty(ty);
        let entry = self.builder.push_block(source.clone(), original.kind())?;

        self.entries.insert((block, position), entry);

        let value = if let Position::Part(index) = position {
            let (_, part) = self.flat[index];

            let borrow = self
                .values
                .intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target: part.ty })?;

            let borrow = self.builder.push_operation(
                entry,
                source.clone(),
                MirOperationKind::Borrow {
                    kind: BorrowKind::Shared,
                    place: self.whole(block).project(part.projection.clone(), part.ty),
                },
                Some(borrow),
            )?;

            let borrow = MirOperand::Value(borrow.result().expect("a borrow gives a value"));

            MirOperationKind::Aggregate(MirAggregate::new(MirAggregateKind::NullablePresent, [borrow]))
        } else {
            // Nothing reads the value, because the loop ends. Its storage still gets one.
            MirOperationKind::Convert {
                operand: MirOperand::Immediate { value: MirImmediateValue::NullableAbsent, ty },
                conversion: bray_bound_tree::SelectedConversion::new(
                    ty,
                    ty,
                    bray_bound_tree::ConversionTarget::Identity,
                ),
            }
        };

        let value = self
            .builder
            .push_operation(entry, source.clone(), value, Some(ty))?
            .result()
            .expect("a part is a value");

        self.results.insert((result, position), value);

        if matches!(position, Position::Part(_)) {
            self.start_round(entry, source)?;
        }

        for operation in operations(unit, original).skip(self.steps[&block].position + 1) {
            self.copy_operation(entry, operation, position)?;
        }

        let mut kind = original.terminator().kind().clone();

        // A step doesn't fail.
        if let MirTerminatorKind::CheckCallOutcome { completed, .. } = kind {
            kind = MirTerminatorKind::Goto(completed);
        }

        let continuation = MirBlock::new(
            original.source().clone(),
            original.kind(),
            Vec::new(),
            original.operations().to_vec(),
            crate::MirTerminator::new(source.clone(), kind),
        );

        self.end_copy(entry, &continuation, position)?;

        Ok(entry)
    }

    fn finish(mut self, entry: MirBlockId) -> MirUnit {
        if let Some(descriptor) = self.unit.frame_descriptor() {
            let copied_state = |state: &MirFrameState, position, copy| {
                let block = |block| self.ids(position).block(block);

                // The execution requirements are shared by all copies.
                let retention = state.retention().clone().with_broadcast(block(state.retention().broadcast()));

                MirFrameState::new(copy, block(state.entry()), retention)
            };

            let copied = self
                .states
                .iter()
                .map(|((state, position), copy)| copied_state(frame_state(self.unit, *state), *position, *copy));

            let mut copied = copied.collect::<Vec<_>>();

            copied.sort_unstable_by_key(MirFrameState::state);

            let removed = descriptor
                .states()
                .iter()
                .filter(|state| self.changing.has_state(state) && !self.outside.contains(&state.state()))
                .map(MirFrameState::state)
                .collect::<BTreeSet<_>>();

            let originals = descriptor.states().iter().map(|state| {
                if self.outside.contains(&state.state()) {
                    copied_state(state, Position::Start, state.state())
                } else {
                    // Another state has no copy, or its copies take its place.
                    state.clone()
                }
            });

            let (descriptor, renumbered) = descriptor.with_states(originals.chain(copied)).without_states(&removed);

            let blocks = (0..u32::try_from(self.builder.block_count()).expect("the blocks of a unit have ids"))
                .map(|slot| MirBlockId::from_slot(self.unit.unit(), slot));

            renumber_frame_states(&mut self.builder, blocks, &renumbered);

            self.builder.set_frame_descriptor(descriptor);
        }

        self.builder.finish(entry)
    }
}
