//! Whether a cursor gets closer to its end.

use std::collections::BTreeSet;

use bray_bound_tree::{BoundOperator, StorageProjection};
use bray_compiler_known::IntegerRepresentation;
use bray_declarations::SyntaxAnchor;
use bray_ir::{
    MirBlock, MirBlockId, MirOperand, MirOperationId, MirOperationKind, MirPlace, MirPlaceEffect, MirProjection,
    MirProjectionKind, MirStorageId, MirStorageKind, MirTerminatorKind, MirUnit,
};
use bray_symbols::{BorrowKind, SemanticValueStore, SizeChange, TypeData, TypeId};
use num_bigint::BigInt;

use super::find::{BodyPremises, KnownFacts};
use super::point_facts::PointFacts;
use super::promises::{compare, integer};
use super::sizes::PassedInputs;
use crate::ExecutionCondition;
use crate::execution_guarantees::Facts;
use crate::flow::accesses::source;
use crate::flow::apart::{Overlap, overlap_by_shape};
use crate::flow::dataflow::BodyLocation;
use crate::flow::parts::component;
use crate::flow::promises::stepped_cursor;
use crate::flow::recursion::{CallSizes, InputSize, RemainingFunction, endless_call, input_sizes};
use crate::flow::terms::{absent, changes};

/// A cursor that ends. In the blocks that it was looked for in, only its own functions change it.
pub(super) struct HeldCursor<'body> {
    storage: MirStorageId,
    projections: &'body [MirProjection],
    /// The calls that take elements from it, each with the operation that lends the cursor to the call.
    steps: Vec<(MirOperationId, MirOperationId)>,
}

/// What can show that a cursor gets closer to its end, for all the functions that move it.
pub struct CursorMeasures {
    /// The sizes of the cursor's own parts.
    sizes: Vec<InputSize>,
    /// The parts of the cursor that are cursors that end.
    inner: Vec<Box<[MirProjection]>>,
}

/// A return of a function that moves a cursor.
pub struct CursorReturn {
    /// How the measures of the cursor compare to those when the function started. The last one is of the return itself.
    sizes: CallSizes,
    gives_elements: bool,
}

/// A return that lets a cursor give elements forever.
pub struct EndlessReturn {
    /// The source of the return, in a body that has source.
    pub source: Option<SyntaxAnchor>,
    /// Whether the function gives elements there. Otherwise it only moves the end of the cursor away.
    pub gives_elements: bool,
}

/// What `remaining` returns for a cursor.
pub(in crate::flow) struct RemainingCount {
    /// The condition that it is a number.
    pub(in crate::flow) is_known: ExecutionCondition,
    /// The number.
    pub(in crate::flow) count: ExecutionCondition,
}

impl BodyPremises<'_> {
    /// Returns how the measures of a cursor compare to what they were when the body started, at each return. Each return
    /// counts as a call from the body to itself.
    pub(in crate::flow) fn cursor_returns(
        &self,
        known: &KnownFacts,
        measures: &CursorMeasures,
        remaining: Option<&RemainingFunction>,
    ) -> Vec<CursorReturn> {
        let sizes = &measures.sizes;
        let inputs = self.inputs.iter().map(|input| input.entry.clone()).collect::<Vec<_>>();
        let blocks = self.facts.order();

        // Only the cursors inside of the receiver are still there in the next call.
        let receiver = receiver_storage(self.unit);

        let held = measures
            .inner
            .iter()
            .map(|inner| {
                let cursor = self.cursor_at(receiver?, inner, blocks);

                (!self.is_changed_otherwise(&cursor, blocks)).then_some(cursor)
            })
            .collect::<Vec<_>>();

        // A body that never uses its receiver leaves the cursors in it alone.
        let unheld = receiver.map_or(SizeChange::NotLarger, |_| SizeChange::Unknown);

        let mut found = Vec::new();

        for (location, value, ty) in self.returned_values() {
            let value = self.terms.observed_at(location, value);
            let gives_nothing = self.gives_nothing(value.clone(), ty);

            // A value that isn't known can give elements every time.
            let cases = if value.contains_unknown() {
                &[true][..]
            } else {
                &[true, false]
            };

            for gives_elements in cases.iter().copied() {
                let mut facts = self.at(known, location);

                if !value.contains_unknown() {
                    self.add(&mut facts, &(gives_nothing.clone(), !gives_elements));
                }

                // The body doesn't return such a value here, or never gets here.
                if facts.contradict(&self.groups) {
                    continue;
                }

                let returned = self.terms.at(location, |terms| {
                    self.inputs.iter().map(|input| input.completed(terms)).collect::<Vec<_>>()
                });

                let results = self.results_at(known, location);

                let passed = PassedInputs {
                    start: &inputs,
                    next: &returned,
                    inside: false,
                    results: &results,
                };

                let mut compared = CallSizes::unknown(0, 0, source(self.unit, location));

                compared.changes = self.changes(&mut facts, sizes, sizes, passed);

                for cursor in &held {
                    compared.add_own_size(match cursor {
                        Some(cursor) => self.elements_left(&mut facts, cursor),
                        None => unheld,
                    });
                }

                compared.add_own_size(self.remaining_change(
                    facts,
                    remaining,
                    [&inputs[0], &returned[0]],
                    gives_elements,
                ));

                // A cursor may say again and again that it has no more elements.
                compared.add_own_size(if gives_elements {
                    SizeChange::Unknown
                } else {
                    SizeChange::Smaller
                });

                found.push(CursorReturn { sizes: compared, gives_elements });
            }
        }

        found
    }

    /// Returns each value that the body returns, with its type and where the body returns it. A place that several blocks
    /// store to counts at the end of each of them, where more is known about it, unless something changes afterwards.
    fn returned_values(&self) -> Vec<(BodyLocation, &MirOperand, TypeId)> {
        let mut found = Vec::new();

        for (id, block) in self.unit.blocks_with_ids() {
            let MirTerminatorKind::Return { value: Some(value) } = block.terminator().kind() else {
                continue;
            };

            if self.facts.position(id).is_none() {
                continue;
            }

            let ty = self.unit.operand_type(value).expect("a returned value belongs to its body");

            let ways = match value {
                MirOperand::Copy(_) | MirOperand::Move(_) if !self.changes_places(block) => self.facts.predecessors(id),
                _ => &[],
            };

            if ways.is_empty() {
                found.push((BodyLocation::Terminator(id), value, ty));
            } else {
                found.extend(ways.iter().map(|way| (BodyLocation::Terminator(*way), value, ty)));
            }
        }

        found
    }

    /// Whether an operation of a block may change something.
    fn changes_places(&self, block: &MirBlock) -> bool {
        block.operations().iter().any(|id| {
            let operation = self.operation(*id).kind();
            let mut is_changed = matches!(operation, MirOperationKind::Call(_));

            operation.for_each_place_effect(&mut |_, _: &[MirProjection], effect| is_changed |= changes(effect));

            is_changed
        })
    }

    /// Returns the cursors that some blocks take elements from, that end, and that nothing in the blocks but their own
    /// functions changes.
    pub(super) fn held_cursors(&self, blocks: &[MirBlockId]) -> Vec<HeldCursor<'_>> {
        let mut held = Vec::<HeldCursor<'_>>::new();

        for step in self.operations_of(blocks).filter(|id| self.finite_steps.contains(id)) {
            let Some((_, place)) = stepped_cursor(self.unit, step) else {
                continue;
            };

            let is_held = held
                .iter()
                .any(|cursor| cursor.storage == place.storage() && cursor.projections == place.projections());

            if !is_held && is_one_place(place, self.constants) {
                held.push(self.cursor_at(place.storage(), place.projections(), blocks));
            }
        }

        held.retain(|cursor| !self.is_changed_otherwise(cursor, blocks));

        held
    }

    /// Returns the cursor at a place, with the calls in some blocks that take elements from it.
    fn cursor_at<'body>(
        &self,
        storage: MirStorageId,
        projections: &'body [MirProjection],
        blocks: &[MirBlockId],
    ) -> HeldCursor<'body> {
        let steps = self
            .operations_of(blocks)
            .filter(|id| self.finite_steps.contains(id))
            .filter_map(|step| {
                let (lent, place) = stepped_cursor(self.unit, step)?;

                (place.storage() == storage && place.projections() == projections).then_some((lent, step))
            })
            .collect();

        HeldCursor { storage, projections, steps }
    }

    fn operations_of(&self, blocks: &[MirBlockId]) -> impl Iterator<Item = MirOperationId> {
        blocks
            .iter()
            .flat_map(|block| self.unit.block(*block).expect("a body has its blocks").operations())
            .copied()
    }

    /// Whether something in some blocks other than the calls that take its elements may change a cursor.
    fn is_changed_otherwise(&self, cursor: &HeldCursor<'_>, blocks: &[MirBlockId]) -> bool {
        let mut is_changed = false;

        let mut visit = |storage, projections: &[MirProjection], effect| {
            is_changed |= storage == cursor.storage
                && (changes(effect) || matches!(effect, MirPlaceEffect::Borrow(BorrowKind::Mutable)))
                && overlap_by_shape(cursor.projections, projections) != Overlap::Apart;
        };

        for id in self.operations_of(blocks) {
            if !cursor.steps.iter().any(|(lent, _)| *lent == id) {
                self.operation(id).kind().for_each_place_effect(&mut visit);
            }
        }

        for block in blocks {
            let terminator = self.unit.block(*block).expect("a body has its blocks").terminator().kind();

            terminator.for_each_place_effect(&mut visit);
            terminator.for_each_successor_edge(|successor| successor.for_each_place_effect(&mut visit));
        }

        is_changed
    }

    /// Returns how the number of elements that an inner cursor still gives compares to the one when the body started.
    /// Taking an element makes it smaller, and nothing makes it larger.
    fn elements_left(&self, facts: &mut Facts, cursor: &HeldCursor<'_>) -> SizeChange {
        if self.elements_taken(cursor).iter().any(|taken| self.prove(facts, taken)) {
            SizeChange::Smaller
        } else {
            SizeChange::NotLarger
        }
    }

    /// Returns, for each call that takes elements from a cursor, the condition that it took one.
    pub(super) fn elements_taken(&self, cursor: &HeldCursor<'_>) -> Vec<ExecutionCondition> {
        cursor
            .steps
            .iter()
            .map(|(_, step)| {
                let result = self.operation(*step).result().expect("a call that takes elements has a result");

                let ty = self.unit.value(result).expect("a result belongs to its body").ty();

                negated(self.gives_nothing(self.terms.value(result), ty))
            })
            .collect()
    }

    /// Returns the condition that a function which moves a cursor gives no element. `next` says so with `none`, and
    /// `advance` with a count of zero.
    fn gives_nothing(&self, returned: ExecutionCondition, ty: TypeId) -> ExecutionCondition {
        if matches!(self.constants.type_data(ty), TypeData::Nullable(_)) {
            self.is_absent_value(returned, ty)
        } else {
            compare(BoundOperator::Equal, returned, integer(ty, BigInt::ZERO))
        }
    }

    /// Returns how the result of `remaining` compares to the one when the body started. It has to be a value before every
    /// return of an element, so an unknown number counts as one that has no elements after it.
    fn remaining_change(
        &self,
        mut facts: PointFacts<'_>,
        remaining: Option<&RemainingFunction>,
        cursors: [&ExecutionCondition; 2],
        gives_elements: bool,
    ) -> SizeChange {
        let Some([start, next]) = remaining.and_then(|remaining| self.remaining_of(remaining, cursors)) else {
            return SizeChange::Unknown;
        };

        if !gives_elements {
            self.add(&mut facts, &(next.is_known.clone(), true));
        }

        if !self.prove(&mut facts, &start.is_known) {
            return SizeChange::Unknown;
        }

        self.add(&mut facts, &(next.is_known, true));

        self.ordered(&mut facts, |operator| {
            vec![vec![compare(
                operator,
                next.count.clone(),
                start.count.clone(),
            )]]
        })
    }

    /// Returns where the body can return without following what `remaining` returned when it started. At zero it returns
    /// `none`. Above zero it returns an element, and then `remaining` is one lower.
    pub(in crate::flow) fn inexact_remaining(
        &self,
        known: &KnownFacts,
        remaining: &RemainingFunction,
    ) -> Option<SyntaxAnchor> {
        let receiver = self.inputs.first().expect("`next` has a receiver");
        let count_type = remaining.count_type(self.constants);

        for (location, value, ty) in self.returned_values() {
            let after = self.terms.at(location, |terms| receiver.completed(terms));

            let Some([start, next]) = self.remaining_of(remaining, [&receiver.entry, &after]) else {
                return source(self.unit, location);
            };

            // The number of elements is never negative.
            let above_zero = compare(BoundOperator::Greater, start.count.clone(), integer(count_type, BigInt::ZERO));

            let lowered = ExecutionCondition::operation(
                BoundOperator::Subtract,
                vec![start.count, integer(count_type, BigInt::from(1))],
            );

            let one_lower = compare(BoundOperator::Equal, lowered, next.count);
            let is_absent = self.is_absent_value(self.terms.observed_at(location, value), ty);

            let follows = |absent: bool, goals: &[(&ExecutionCondition, bool)]| {
                let mut facts = self.at(known, location);

                self.add(&mut facts, &(start.is_known.clone(), true));
                self.add(&mut facts, &(is_absent.clone(), absent));

                facts.contradict(&self.groups)
                    || goals.iter().all(|(goal, holds)| self.decide(&mut facts, goal) == Some(*holds))
            };

            let gives_none = follows(true, &[(&above_zero, false)]);

            if !gives_none
                || !follows(
                    false,
                    &[
                        (&above_zero, true),
                        (&next.is_known, true),
                        (&one_lower, true),
                    ],
                )
            {
                return source(self.unit, location);
            }
        }

        None
    }

    /// Returns what `remaining` returns for some values of a cursor, or `None` when one of the values isn't known.
    pub(in crate::flow) fn remaining_of<const N: usize>(
        &self,
        remaining: &RemainingFunction,
        cursors: [&ExecutionCondition; N],
    ) -> Option<[RemainingCount; N]> {
        let counts = cursors.map(|cursor| {
            let returned = remaining.call(self.constants, cursor.clone());

            if matches!(self.constants.type_data(remaining.result), TypeData::Nullable(_)) {
                RemainingCount {
                    is_known: self.is_present_value(returned.clone(), remaining.result),
                    count: returned.project(StorageProjection::NullableValue),
                }
            } else {
                RemainingCount {
                    is_known: ExecutionCondition::boolean(true),
                    count: returned,
                }
            }
        });

        counts.iter().all(|count| !count.count.is_unknown()).then_some(counts)
    }

    /// Returns the condition that a nullable value is `none`.
    fn is_absent_value(&self, value: ExecutionCondition, ty: TypeId) -> ExecutionCondition {
        compare(BoundOperator::Equal, value, absent(self.constants, ty))
    }

    /// Returns the condition that a nullable value isn't `none`.
    fn is_present_value(&self, value: ExecutionCondition, ty: TypeId) -> ExecutionCondition {
        negated(self.is_absent_value(value, ty))
    }
}

impl CursorMeasures {
    /// Collects the measures of a cursor from the functions that move it, each with its calls that take elements from
    /// another cursor that ends.
    pub fn new<'a>(
        functions: impl IntoIterator<Item = (&'a MirUnit, &'a BTreeSet<MirOperationId>)>,
        constants: &SemanticValueStore,
        representation: &dyn Fn(TypeId) -> Option<IntegerRepresentation>,
    ) -> Self {
        let mut sizes = Vec::new();
        let mut inner = Vec::new();

        for (unit, steps) in functions {
            for size in input_sizes(unit, constants, representation) {
                if size.is_of_input(0) && !sizes.contains(&size) {
                    sizes.push(size);
                }
            }

            for (_, place) in steps.iter().filter_map(|step| stepped_cursor(unit, *step)) {
                let projections = Box::from(place.projections());

                if Some(place.storage()) == receiver_storage(unit)
                    && place
                        .projections()
                        .first()
                        .is_some_and(|first| *first.kind() == MirProjectionKind::Dereference)
                    && is_one_place(place, constants)
                    && !inner.contains(&projections)
                {
                    inner.push(projections);
                }
            }
        }

        Self { sizes, inner }
    }
}

/// Returns a return that lets a cursor give elements forever, when no measure of the cursor gets smaller on every return
/// of an element and larger on no return.
pub fn endless_return(returns: &[CursorReturn]) -> Option<EndlessReturn> {
    let sizes = [returns.first()?.sizes.callee_sizes()];

    let calls = |is_included: &dyn Fn(usize, &CursorReturn) -> bool| {
        returns
            .iter()
            .enumerate()
            .filter(|(position, returned)| is_included(*position, returned))
            .map(|(_, returned)| returned.sizes.clone())
            .collect::<Vec<_>>()
    };

    endless_call(&calls(&|_, _| true), &sizes)?;

    if let Some(call) = endless_call(&calls(&|_, returned| returned.gives_elements), &sizes) {
        return Some(EndlessReturn { source: call.source(), gives_elements: true });
    }

    // Without the returns of nothing the cursor ends, so one of them makes a measure larger.
    let mut others = returns.iter().enumerate().filter(|(_, returned)| !returned.gives_elements);

    let growing = others.clone().find(|(other, _)| {
        endless_call(
            &calls(&|position, returned| returned.gives_elements || position == *other),
            &sizes,
        )
        .is_some()
    });

    growing.or_else(|| others.next()).map(|(_, returned)| EndlessReturn {
        source: returned.sizes.source(),
        gives_elements: false,
    })
}

fn receiver_storage(unit: &MirUnit) -> Option<MirStorageId> {
    unit.storages_with_ids()
        .find(|(_, storage)| {
            matches!(
                storage.kind(),
                MirStorageKind::Parameter(0) | MirStorageKind::BorrowedParameter(0)
            )
        })
        .map(|(id, _)| id)
}

/// Whether a place stays the same one until its storage changes. An element at a run-time index can be another one each
/// time, and so can what a reference inside of a value leads to. The storage itself can hold a mutable reference, because
/// nothing else leads to the same place while it's in use.
fn is_one_place(place: &MirPlace, constants: &SemanticValueStore) -> bool {
    let parts = match place.projections() {
        [first, parts @ ..] if *first.kind() == MirProjectionKind::Dereference => {
            let holder = constants.type_data(first.source_type());

            if !matches!(holder, TypeData::Borrow { kind: BorrowKind::Mutable, .. }) {
                return false;
            }

            parts
        }
        parts => parts,
    };

    parts.iter().all(|part| component(part.kind()).is_some())
}

fn negated(condition: ExecutionCondition) -> ExecutionCondition {
    ExecutionCondition::operation(BoundOperator::LogicalNot, vec![condition])
}
