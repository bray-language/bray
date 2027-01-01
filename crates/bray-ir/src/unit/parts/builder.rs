//! The value that a unit builds from one value for each of its parts.

use std::collections::{BTreeMap, BTreeSet};

use hashbrown::HashMap;

use super::copies::Copies;
use super::identities::Position;
use super::model::MirPartsError;
use crate::unit::local_id_remap::MirLocalIdMapping;
use crate::{
    MirAggregate, MirAggregateKind, MirBlockId, MirEdge, MirImmediateValue, MirOperand, MirOperation, MirOperationKind,
    MirPlace, MirSourceAnchor, MirStorageId, MirStorageKind, MirStoreKind, MirTerminatorKind, MirUnit,
};

/// The storages that hold what a construction has so far, and where the copies keep the values for the parts instead.
#[derive(Default)]
pub(super) struct Builders {
    storages: BTreeSet<MirStorageId>,
    /// The storage of the value for each part.
    kept: BTreeMap<(MirStorageId, usize), MirPlace>,
    /// Whether the current round has given its value.
    given: Option<MirPlace>,
    /// The blocks that end a kept value, and where they lead. Exits share them.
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
    /// Adds what a step of a construction does at a position, and returns the block that goes on, as
    /// [`copy_operation`](Self::copy_operation) does.
    pub(super) fn copy_builder_step(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        step: BuilderStep<'_>,
        position: Position,
        last: Option<&MirTerminatorKind>,
    ) -> Result<Option<MirBlockId>, MirPartsError> {
        let source = operation.source();

        match step {
            BuilderStep::Nothing => {}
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
            BuilderStep::End(builder) => return self.end_kept(copy, operation, builder, position, last),
        }

        Ok(Some(copy))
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

        let kept = self.temporary(source, self.flat[part].ty)?;

        self.builders.kept.insert((builder, part), kept.clone());

        Ok(kept)
    }

    fn temporary(&mut self, source: &MirSourceAnchor, ty: bray_symbols::TypeId) -> Result<MirPlace, MirPartsError> {
        let storage = self.builder.push_storage(source.clone(), MirStorageKind::Temporary, ty)?;

        Ok(MirPlace::new(storage, [], ty))
    }

    /// Ends the values that a construction has so far, the last one first.
    fn end_kept(
        &mut self,
        copy: MirBlockId,
        operation: &MirOperation,
        builder: MirStorageId,
        position: Position,
        last: Option<&MirTerminatorKind>,
    ) -> Result<Option<MirBlockId>, MirPartsError> {
        let source = operation.source();
        let kind = self.copied_kind(operation, position)?;
        let block_kind = self.builder.block_kind(copy);

        // Most exits only go on from here, so that they can share what ends the values.
        let following = match last {
            Some(MirTerminatorKind::Goto(edge)) if edge.arguments().is_empty() => {
                Some(self.reach(edge.target(), position)?)
            }
            _ => None,
        };

        let (target, rest) = match following {
            Some(target) => (target, None),
            None => {
                let rest = self.builder.push_block(source.clone(), block_kind)?;

                (rest, Some(rest))
            }
        };

        let parts = match position {
            Position::Start | Position::Exhausted(None) => 0..0,
            Position::Part(part) => self.case_of(part).1.start..part + 1,
            Position::Exhausted(Some(case)) => self.case_parts(case),
        };

        let mut entry = target;
        let mut before = target;

        for part in parts {
            let place = self.kept(builder, part, source)?;

            let MirOperationKind::Cleanup { phase, collection, .. } = &kind else {
                panic!("only a cleanup ends the values for parts, not {kind:?}");
            };

            // Each value has a collection of its own, whose parts are small or shared.
            let end = MirOperationKind::Cleanup {
                phase: *phase,
                place,
                collection: collection.clone(),
            };

            before = entry;

            entry = match self.builders.ending.get(&(end.clone(), before)) {
                Some(ending) => *ending,
                None => {
                    let ending = self.builder.push_block(source.clone(), block_kind)?;

                    self.builder.push_operation(ending, source.clone(), end.clone(), None)?;

                    self.builder.set_terminator(ending, source.clone(), goto(before));

                    self.builders.ending.insert((end, before), ending);

                    ending
                }
            };
        }

        let terminator = if matches!(position, Position::Part(_)) {
            MirTerminatorKind::Branch {
                condition: MirOperand::Copy(self.given(source)?),
                then_edge: MirEdge::new(entry, []),
                else_edge: MirEdge::new(before, []),
            }
        } else {
            goto(entry)
        };

        self.builder.set_terminator(copy, source.clone(), terminator);

        Ok(rest)
    }
}

fn goto(target: MirBlockId) -> MirTerminatorKind {
    MirTerminatorKind::Goto(MirEdge::new(target, []))
}
