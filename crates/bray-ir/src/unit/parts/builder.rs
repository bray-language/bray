//! The value that a unit builds from one value for each of its parts.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use bray_mir_construction::MirConstructionCapability;
use hashbrown::HashMap;

use super::copies::Copies;
use super::identities::Position;
use super::model::MirPartsError;
use super::steps::operations;
use crate::unit::local_id_remap::MirLocalIdMapping;
use crate::{
    MirAggregate, MirAggregateKind, MirBlockId, MirEdge, MirImmediateValue, MirOperand, MirOperation, MirOperationKind,
    MirPlace, MirSourceAnchor, MirStorageId, MirStorageKind, MirStoreKind, MirTerminatorKind, MirUnit, MirUnitBuilder,
};

/// The storages that hold what a construction has so far, and where the copies keep the values for the parts instead.
#[derive(Default)]
pub(super) struct Builders {
    storages: BTreeSet<MirStorageId>,
    /// The storage of the value for each part.
    kept: BTreeMap<(MirStorageId, usize), MirPlace>,
    /// Whether the current round has given its value.
    given: Option<MirPlace>,
    /// The blocks that end the value for a part and those before it, by where they lead in the end.
    ending: HashMap<(MirOperationKind, MirBlockId), MirBlockId>,
}

/// What an operation does with a builder.
pub(super) enum BuilderStep<'a> {
    /// It makes a builder without values or moves one, which the copies don't do.
    Nothing,
    /// It adds the value for a part.
    Keep(MirStorageId, &'a MirOperand),
    /// It makes the whole value.
    Build(MirStorageId),
    /// It ends the values so far.
    End(MirStorageId),
}

impl Builders {
    pub(super) fn find(unit: &MirUnit) -> Self {
        let fresh = unit.operations().iter().filter_map(|operation| match operation.kind() {
            MirOperationKind::Aggregate(aggregate) if aggregate.kind() == MirAggregateKind::PartsBuilder => {
                operation.result()
            }
            _ => None,
        });

        let fresh = fresh.collect::<BTreeSet<_>>();

        let storages = unit.operations().iter().filter_map(|operation| match operation.kind() {
            MirOperationKind::Store { destination, value: MirOperand::Value(value), .. } if fresh.contains(value) => {
                Some(destination.storage())
            }
            _ => None,
        });

        Self { storages: storages.collect(), ..Self::default() }
    }

    /// Returns the unit with what follows the end of a builder in a block of its own, which says nothing about the part
    /// in most cases. The copies share such a block. There is none when no block has to be divided.
    pub(super) fn with_separate_ends(
        &self,
        capability: MirConstructionCapability,
        unit: &MirUnit,
    ) -> Result<Option<MirUnit>, MirPartsError> {
        let ends = unit.blocks_with_ids().flat_map(|(id, block)| {
            let goes_on = matches!(
                block.terminator().kind(),
                MirTerminatorKind::Goto(edge) if edge.arguments().is_empty()
            );

            let last = block.operations().len().checked_sub(1).filter(|_| goes_on);

            operations(unit, block)
                .enumerate()
                .filter(move |(position, operation)| {
                    Some(*position) != last && matches!(self.step(operation), Some(BuilderStep::End(_)))
                })
                .map(move |(position, _)| (id, position))
        });

        let ends = ends.collect::<Vec<_>>();

        if ends.is_empty() {
            return Ok(None);
        }

        let mut builder = MirUnitBuilder::for_expansion(capability, unit);

        // The last end of a block comes first, so that the positions before it stay the same.
        for (block, position) in ends.into_iter().rev() {
            builder.divide_block(block, position + 1)?;
        }

        if let Some(descriptor) = unit.frame_descriptor() {
            builder.set_frame_descriptor(descriptor.clone());
        }

        Ok(Some(builder.finish(unit.entry())))
    }

    /// Whether a unit builds no value from its parts.
    pub(super) fn is_empty(&self) -> bool {
        self.storages.is_empty()
    }

    pub(super) fn has(&self, storage: MirStorageId) -> bool {
        self.storages.contains(&storage)
    }

    /// Returns what an operation does with a builder, or nothing when it has none.
    pub(super) fn step<'a>(&self, operation: &'a MirOperation) -> Option<BuilderStep<'a>> {
        match operation.kind() {
            MirOperationKind::Aggregate(aggregate) => match (aggregate.kind(), aggregate.operands()) {
                (MirAggregateKind::PartsBuilder, []) => Some(BuilderStep::Nothing),
                (MirAggregateKind::PartsBuilder, [builder, value]) => {
                    Some(BuilderStep::Keep(moved_builder(builder), value))
                }
                (MirAggregateKind::FromParts, [builder]) => Some(BuilderStep::Build(moved_builder(builder))),
                _ => None,
            },
            MirOperationKind::Store { destination, .. } if self.has(destination.storage()) => {
                Some(BuilderStep::Nothing)
            }
            MirOperationKind::Cleanup { place, .. } if self.has(place.storage()) => {
                Some(BuilderStep::End(place.storage()))
            }
            _ => None,
        }
    }
}

fn moved_builder(operand: &MirOperand) -> MirStorageId {
    match operand {
        MirOperand::Move(place) if place.projections().is_empty() => place.storage(),
        operand => panic!("a construction from parts moves its builder, not {operand:?}"),
    }
}

impl Copies<'_> {
    /// Adds what a step of a construction does at a position.
    pub(super) fn copy_builder_step(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        step: BuilderStep<'_>,
        position: Position,
    ) -> Result<(), MirPartsError> {
        let source = operation.source();

        match step {
            // The values end where the block does.
            BuilderStep::Nothing | BuilderStep::End(_) => {}
            BuilderStep::Keep(builder, value) => {
                let Position::Part(part) = position else {
                    panic!("only a round gives the value for a part, not {position:?}");
                };

                // The operand of the copy is another one.
                let mut value = value.clone();

                self.ids(position).remap_operand(&mut value);

                let kept = self.kept(builder, part, source)?;

                self.initialize(copy, source, kept, value)?;
                self.set_given(copy, source, true)?;
            }
            BuilderStep::Build(builder) => {
                let Position::Exhausted(Some(case)) = position else {
                    panic!("a value is built after the value for its last part, not at {position:?}");
                };

                let mut parts = Vec::new();

                for part in self.case_parts(case) {
                    parts.push(MirOperand::Move(self.kept(builder, part, source)?));
                }

                let kind = match self.cases[case].variant {
                    Some(variant) => MirAggregateKind::UnionVariant(variant),
                    None => MirAggregateKind::Tuple,
                };

                let ty = operation
                    .result()
                    .map(|result| self.unit.value(result).expect("a unit has the results of its operations").ty());

                let value = MirOperationKind::Aggregate(MirAggregate::new(kind, parts));

                self.push_result(copy, operation, value, ty, position)?;
            }
        }

        Ok(())
    }

    /// Notes that a round has no value for its part yet.
    pub(super) fn start_round(&mut self, block: MirBlockId, source: &MirSourceAnchor) -> Result<(), MirPartsError> {
        if self.builders.is_empty() {
            return Ok(());
        }

        self.set_given(block, source, false)
    }

    fn set_given(&mut self, block: MirBlockId, source: &MirSourceAnchor, given: bool) -> Result<(), MirPartsError> {
        let place = self.given(source)?;

        let value = MirOperand::Immediate {
            value: MirImmediateValue::Boolean(given),
            ty: place.ty(),
        };

        self.initialize(block, source, place, value)
    }

    fn initialize(
        &mut self,
        block: MirBlockId,
        source: &MirSourceAnchor,
        destination: MirPlace,
        value: MirOperand,
    ) -> Result<(), MirPartsError> {
        let store = MirOperationKind::Store { kind: MirStoreKind::Initialize, destination, value };

        self.builder.push_operation(block, source.clone(), store, None)?;

        Ok(())
    }

    /// Returns where the copies say whether the current round has given its value.
    fn given(&mut self, source: &MirSourceAnchor) -> Result<MirPlace, MirPartsError> {
        if let Some(given) = &self.builders.given {
            // A place is only a few numbers and shared types.
            return Ok(given.clone());
        }

        let given = self.temporary(source, self.parts.boolean)?;

        self.builders.given = Some(given.clone());

        Ok(given)
    }

    /// Returns where the copies keep the value for a part.
    fn kept(
        &mut self,
        builder: MirStorageId,
        part: usize,
        source: &MirSourceAnchor,
    ) -> Result<MirPlace, MirPartsError> {
        if let Some(kept) = self.builders.kept.get(&(builder, part)) {
            return Ok(kept.clone());
        }

        let kept = self.temporary(source, self.flat[part].1.ty)?;

        self.builders.kept.insert((builder, part), kept.clone());

        Ok(kept)
    }

    fn temporary(&mut self, source: &MirSourceAnchor, ty: bray_symbols::TypeId) -> Result<MirPlace, MirPartsError> {
        let storage = self.builder.push_storage(source.clone(), MirStorageKind::Temporary, ty)?;

        Ok(MirPlace::new(storage, [], ty))
    }

    /// Ends the values that a construction has so far, the last one first, and goes on with `following`.
    pub(super) fn end_kept(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        builder: MirStorageId,
        position: Position,
        following: &MirTerminatorKind,
    ) -> Result<(), MirPartsError> {
        let source = operation.source();

        let MirTerminatorKind::Goto(following) = following else {
            panic!("the end of the values for parts has a block of its own, not one that goes on with {following:?}");
        };

        let following = following.target();
        let cleanup = self.copied_kind(operation, position)?;

        let terminator = match position {
            Position::Start | Position::Exhausted(None) => goto(following),
            Position::Part(part) => {
                let parts = self.case_parts(self.case_of(part)).start..part;
                let others = self.kept_end(copy, source, &cleanup, builder, parts.clone(), following)?;
                let all = self.kept_end(copy, source, &cleanup, builder, parts.start..part + 1, following)?;

                MirTerminatorKind::Branch {
                    condition: MirOperand::Copy(self.given(source)?),
                    then_edge: MirEdge::new(all, []),
                    else_edge: MirEdge::new(others, []),
                }
            }
            Position::Exhausted(Some(case)) => {
                let parts = self.case_parts(case);

                goto(self.kept_end(copy, source, &cleanup, builder, parts, following)?)
            }
        };

        self.builder.set_terminator(copy, source.clone(), terminator);

        Ok(())
    }

    /// Returns the block that ends the values for some parts as `cleanup` says and goes on with `following`. Exits that
    /// go on at the same place share it, and so does the end of more parts.
    fn kept_end(
        &mut self,
        copy: MirBlockId,
        source: &MirSourceAnchor,
        cleanup: &MirOperationKind,
        builder: MirStorageId,
        parts: Range<usize>,
        following: MirBlockId,
    ) -> Result<MirBlockId, MirPartsError> {
        let MirOperationKind::Cleanup { phase, collection, .. } = cleanup else {
            panic!("only a cleanup ends the values for parts, not {cleanup:?}");
        };

        let mut missing = Vec::new();
        let mut entry = following;

        for part in parts.rev() {
            // Each value has a collection of its own, whose parts are small or shared.
            let end = MirOperationKind::Cleanup {
                phase: *phase,
                place: self.kept(builder, part, source)?,
                collection: collection.clone(),
            };

            let key = (end, following);

            if let Some(ending) = self.builders.ending.get(&key) {
                entry = *ending;

                break;
            }

            missing.push(key);
        }

        let block_kind = self.builder.block_kind(copy);

        for key in missing.into_iter().rev() {
            let ending = self.builder.push_block(source.clone(), block_kind)?;

            self.builder.push_operation(ending, source.clone(), key.0.clone(), None)?;
            self.builder.set_terminator(ending, source.clone(), goto(entry));
            self.builders.ending.insert(key, ending);

            entry = ending;
        }

        Ok(entry)
    }
}

fn goto(target: MirBlockId) -> MirTerminatorKind {
    MirTerminatorKind::Goto(MirEdge::new(target, []))
}
