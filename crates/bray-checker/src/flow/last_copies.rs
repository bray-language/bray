use bray_ir::{
    MirAggregateKind, MirCleanupPhase, MirOperand, MirOperation, MirOperationId, MirOperationKind, MirPlace,
    MirPlaceEffect, MirProjection, MirProjectionKind, MirStorageId, MirSuccessor, MirTerminatorKind, MirUnit,
};
use bray_symbols::TypeId;
use hashbrown::HashSet;

use super::accesses::BodyOwnership;
use super::dataflow::{BackwardAnalysis, BodyLocation, solve_backward};
use super::dense::SharedSet;
use super::facts::BodyFacts;
use super::paths::{MovePathId, PathReach};

/// What decides which copies of a body can take the value itself.
pub struct CopyRules<'body, E> {
    /// Whether the end of a value of a type may do anything. Only copies of such values are worth looking at.
    pub needs_cleanup: &'body dyn Fn(TypeId) -> bool,
    /// Whether a type has a finalizer or a destructor, which needs every part of its value.
    pub ends_whole: &'body dyn Fn(TypeId) -> Result<bool, E>,
    /// Whether the body can keep a raw pointer to a value after a borrow of it ends.
    pub keeps_pointers: bool,
}

/// Finds the copies whose original ends without another use, each with the operation that makes it.
///
/// Such a copy can take the value itself, so the program neither counts another owner nor releases one. The original
/// must end in this body, and no borrow of it can still be in use.
pub fn last_copies<E>(
    ownership: &BodyOwnership<'_>,
    rules: &CopyRules<'_, E>,
) -> Result<Vec<(MirOperationId, MirPlace)>, E> {
    let BodyOwnership { unit, facts, .. } = ownership;
    let paths = facts.move_paths();
    let mut movable = ended_storages(unit, facts);

    if rules.keeps_pointers {
        remove_borrowed_storages(&mut movable, unit, facts);
    }

    let is_candidate = |place: &MirPlace| {
        (rules.needs_cleanup)(place.ty()) && {
            let (storage, projections) = paths.named(place.storage(), place.projections());

            movable.contains(&storage) && projections.iter().all(can_leave)
        }
    };

    let mut copying = HashSet::new();

    for (id, operation) in unit.operations_with_ids() {
        for_each_kept_copy(operation.kind(), |place| {
            if is_candidate(place) {
                copying.insert(id);
            }
        });
    }

    if copying.is_empty() {
        return Ok(Vec::new());
    }

    let analysis = UseAnalysis { unit, facts };
    let used = solve_backward(unit, facts, &analysis);
    let mut copies = Vec::new();

    for block in facts.order() {
        let operations = unit
            .block(*block)
            .expect("a block of the order belongs to its body")
            .operations();

        if !operations.iter().any(|id| copying.contains(id)) {
            continue;
        }

        let mut index = operations.len();
        let mut after = analysis.unreached();

        used.replay(&analysis, unit, facts, *block, |location, before| {
            if let BodyLocation::Operation(id) = location {
                index -= 1;

                if copying.contains(&id) {
                    let operation = unit.operation(id).expect("a block lists its own operations");

                    analysis.for_each_last_copy(&mut after, operation.kind(), |place, path| {
                        if is_candidate(place) {
                            copies.push((*block, index, id, place, path));
                        }
                    });
                }
            }

            after.clone_from(before);
        });
    }

    let mut last = Vec::new();

    for (block, index, id, place, path) in copies {
        let mut enclosing = paths.parent(path);
        let mut ends_whole = false;

        while let Some(path) = enclosing {
            ends_whole |= (rules.ends_whole)(paths.ty(path))?;
            enclosing = paths.parent(path);
        }

        if !ends_whole && !ownership.is_borrowed_at(block, index, place) {
            // The body that gets the moves is another one, so the place can't stay borrowed from this one.
            last.push((id, place.clone()));
        }
    }

    Ok(last)
}

/// Returns whether a part can leave its value, so that the rest of the value ends without it.
const fn can_leave(projection: &MirProjection) -> bool {
    matches!(
        projection.kind(),
        MirProjectionKind::Field(_)
            | MirProjectionKind::TupleField(_)
            | MirProjectionKind::ActiveUnionPayloadField { .. }
            | MirProjectionKind::ActiveUnionPayloadElement { .. }
            | MirProjectionKind::NullableValue
    )
}

/// Visits the places whose values an operation copies to keep them. Other operations only look at what they copy.
fn for_each_kept_copy<'body>(kind: &'body MirOperationKind, mut visit: impl FnMut(&'body MirPlace)) {
    let mut keep = |operand: &'body MirOperand| {
        if let MirOperand::Copy(place) = operand {
            visit(place);
        }
    };

    match kind {
        MirOperationKind::Store { value, .. } => keep(value),
        MirOperationKind::Aggregate(aggregate) if aggregate.kind() != MirAggregateKind::RepeatedArray => {
            aggregate.operands().iter().for_each(keep);
        }
        MirOperationKind::Construct(construction) => {
            construction.inputs().iter().for_each(|input| keep(input.value()));
        }
        MirOperationKind::Call(call) => call.arguments().iter().for_each(|argument| keep(argument.value())),
        _ => {}
    }
}

/// Returns the storages whose values end in the body.
fn ended_storages(unit: &MirUnit, facts: &BodyFacts) -> HashSet<MirStorageId> {
    let mut ended = HashSet::new();

    for candidate in unit.cleanup_candidates() {
        let operation = unit.operation(*candidate).expect("a candidate belongs to its body");

        operation.kind().for_each_place_effect(|storage, projections, effect| {
            if effect == MirPlaceEffect::End {
                let (storage, projections) = facts.move_paths().named(storage, projections);

                if projections.is_empty() {
                    ended.insert(storage);
                }
            }
        });
    }

    ended
}

/// Keeps only the storages that the body never borrows.
fn remove_borrowed_storages(storages: &mut HashSet<MirStorageId>, unit: &MirUnit, facts: &BodyFacts) {
    for operation in unit.operations() {
        operation.kind().for_each_place_effect(|storage, projections, effect| {
            if matches!(effect, MirPlaceEffect::Borrow(_)) {
                storages.remove(&facts.move_paths().named(storage, projections).0);
            }
        });
    }
}

/// Finds the parts of the storage of a body that it may still use before they get another value or end.
#[derive(Clone, Copy)]
struct UseAnalysis<'body> {
    unit: &'body MirUnit,
    facts: &'body BodyFacts,
}

impl UseAnalysis<'_> {
    /// Visits the places that an operation copies to keep and that nothing uses afterwards. `state` holds what is used
    /// after the operation.
    fn for_each_last_copy<'operation>(
        &self,
        state: &mut SharedSet<MovePathId>,
        operation: &'operation MirOperationKind,
        mut visit: impl FnMut(&'operation MirPlace, MovePathId),
    ) {
        let paths = self.facts.move_paths();
        let mut copies = Vec::new();

        for_each_kept_copy(operation, |place| copies.push(place));

        self.apply_effects(
            state,
            |effects| operation.for_each_place_effect(effects),
            |state, storage, projections| {
                let copy = copies
                    .iter()
                    .find(|place| place.storage() == storage && place.projections() == projections);

                if let Some(place) = copy
                    && let Some(path) = paths.exact(storage, projections)
                {
                    let mut used = false;

                    paths.for_each_in(path, |part| used |= state.contains(part));

                    if !used {
                        visit(place, path);
                    }
                }
            },
        );
    }

    /// Applies effects in reverse evaluation order, and shows each read what is used after it.
    fn apply_effects(
        &self,
        state: &mut SharedSet<MovePathId>,
        visit: impl FnOnce(&mut dyn FnMut(MirStorageId, &[MirProjection], MirPlaceEffect)),
        mut read: impl FnMut(&SharedSet<MovePathId>, MirStorageId, &[MirProjection]),
    ) {
        let paths = self.facts.move_paths();
        let mut effects = Vec::new();

        visit(&mut |storage, projections, effect| effects.push((storage, Box::<[_]>::from(projections), effect)));

        for (storage, projections, effect) in effects.into_iter().rev() {
            match effect {
                MirPlaceEffect::Initialize | MirPlaceEffect::Assign | MirPlaceEffect::End => {
                    let tracked = paths.reach(storage, &projections, |path, reach| {
                        if reach == PathReach::Exactly {
                            paths.for_each_in(path, |part| state.remove(part));
                        }
                    });

                    if tracked {
                        continue;
                    }
                }
                MirPlaceEffect::Read => read(state, storage, &projections),
                _ => {}
            }

            let tracked = paths.reach(storage, &projections, |path, _| {
                paths.for_each_in(path, |part| state.insert(part));
            });

            if !tracked {
                let (storage, projections) = paths.named(storage, &projections);

                let (path, _) = paths.leading_to(storage, &projections);

                paths.for_each_in(path, |part| state.insert(part));
            }
        }
    }
}

impl BackwardAnalysis for UseAnalysis<'_> {
    type State = SharedSet<MovePathId>;

    fn unreached(&self) -> Self::State {
        SharedSet::empty(self.facts.move_paths().len())
    }

    fn exit(&self) -> Self::State {
        self.unreached()
    }

    fn apply_operation(&self, state: &mut Self::State, id: MirOperationId, operation: &MirOperation) {
        // Cancelling the tasks in a value that ends doesn't use the rest of it.
        if self.unit.cleanup_candidates().contains(&id)
            && let MirOperationKind::Cleanup { phase: MirCleanupPhase::TaskCancellation, .. } = operation.kind()
        {
            return;
        }

        self.apply_effects(state, |effects| operation.kind().for_each_place_effect(effects), |_, _, _| {});
    }

    fn apply_terminator(&self, state: &mut Self::State, terminator: &MirTerminatorKind) {
        self.apply_effects(state, |effects| terminator.for_each_place_effect(effects), |_, _, _| {});
    }

    fn apply_edge(&self, state: &mut Self::State, successor: &MirSuccessor<'_>) {
        self.apply_effects(state, |effects| successor.for_each_place_effect(effects), |_, _, _| {});
    }

    fn join(&self, state: &mut Self::State, incoming: &Self::State) -> bool {
        state.union_with(incoming)
    }
}
