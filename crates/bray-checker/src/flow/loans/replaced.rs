//! Which places in a body's inputs can get another value while the body runs.

use std::hash::Hash;

use bray_ir::{MirOperand, MirOperationId, MirPlaceEffect, MirProjection, MirProjectionKind, MirStorageId, MirValueId};
use bray_symbols::BorrowKind;
use hashbrown::HashMap;

use super::super::dataflow::BodyLocation;
use super::super::dense::{DenseIndex, DenseSet};
use super::super::facts::BodyFacts;
use super::declared::InputBorrows;
use super::model::{LoanId, LoanOrigin};
use super::parts::{CallPart, lies_within, stored_borrows};
use super::places::{Loans, is_shared_reference};
use super::rows::for_each_place;
use super::uses::for_each_operand;

/// What the body's declaration says about a place behind the references in an input.
#[derive(Clone, Copy, Debug)]
pub(in crate::flow) struct NamedPart {
    /// Whether the body can change what the input leads to there, whichever elements the way selects.
    pub(in crate::flow) is_written: bool,
    /// Whether the references on the way lead where they led when the body started. Otherwise the body may have put
    /// others in their place that don't come from the input.
    pub(in crate::flow) is_original: bool,
}

/// A place in an input that can get another value while the body runs.
#[derive(Debug)]
pub(in crate::flow) struct ReplacedPlace {
    pub(super) input: MirStorageId,
    pub(super) way: Vec<MirProjection>,
    /// The first operation that can replace it, unless a terminator does.
    pub(super) by: Option<MirOperationId>,
    /// Whether that is a call that doesn't keep the borrow through which it replaces the place.
    pub(super) is_call: bool,
}

/// How often a body uses something.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Uses {
    Once,
    More,
}

impl Loans<'_> {
    /// Returns the places in the inputs that the body gives another value or lends to code that can do that, when its
    /// declaration names parts of the inputs.
    pub(in crate::flow) fn replaced_inputs(&self, facts: &BodyFacts) -> Vec<ReplacedPlace> {
        self.replaced_places(facts, |input| self.parts.has_named(input))
    }

    /// Returns the places in some inputs that the body gives another value or lends to code that can do that. `is_asked`
    /// chooses the inputs.
    pub(super) fn replaced_places(
        &self,
        facts: &BodyFacts,
        is_asked: impl Fn(MirStorageId) -> bool,
    ) -> Vec<ReplacedPlace> {
        let mut replaced = Vec::new();

        if self.inputs.iter().all(|(input, ..)| !is_asked(*input)) {
            return replaced;
        }

        let lent = self.lent_to_calls();

        for_each_place(self.unit, |operation, storage, projections, effect| {
            let (storage, projections) = facts.move_paths().named(storage, projections);

            if !is_asked(storage) {
                return;
            }

            let keeps_value = match effect {
                MirPlaceEffect::Read | MirPlaceEffect::Measure | MirPlaceEffect::Move | MirPlaceEffect::End => true,
                MirPlaceEffect::Borrow(BorrowKind::Shared) => {
                    let ty = projections.last().map_or_else(
                        || self.unit.storage(storage).expect("a place belongs to its body").ty(),
                        MirProjection::result_type,
                    );

                    !(self.rules.guards_borrows)(ty)
                }
                _ => false,
            };

            if keeps_value {
                return;
            }

            let borrowed = operation
                .filter(|_| effect == MirPlaceEffect::Borrow(BorrowKind::Mutable))
                .and_then(|operation| self.unit.operation(operation)?.result());

            match borrowed.and_then(|borrow| lent.get(&borrow)) {
                // The declaration of the call says what it changes, and what the body can change through its result.
                Some((call, Some(parts))) => {
                    replaced.extend(parts.iter().filter(|part| part.kept || part.written).map(|part| ReplacedPlace {
                        input: part.place.storage(),
                        way: part.place.projections().to_vec(),
                        by: Some(*call),
                        is_call: true,
                    }));
                }
                lent => replaced.push(ReplacedPlace {
                    input: storage,
                    way: projections.into_owned(),
                    by: lent.map_or(operation, |(call, _)| Some(*call)),
                    is_call: lent.is_some(),
                }),
            }
        });

        replaced
    }

    /// Returns the loans that the body or a call makes of a place in an input that lies where it lay when the body started,
    /// because nothing on the way to it can have another value by then.
    pub(super) fn original_borrows(&self, facts: &BodyFacts) -> DenseSet<LoanId> {
        let mut original = DenseSet::empty(self.len());
        let is_asked = |input| self.parts.has_named(input) || self.taken.is_some() && self.keeps_some_stored(input);
        let replaced = self.replaced_places(facts, is_asked);

        for id in (0..self.len()).map(LoanId::from_index) {
            let loan = self.loan(id);
            let projections = loan.place().projections();

            let LoanOrigin::Borrow(borrow) = loan.origin() else {
                continue;
            };

            let is_replaced = |way: &[MirProjection]| {
                replaced.iter().any(|replaced| {
                    replaced.input == loan.place().storage()
                        && lies_within(way, &replaced.way)
                        && replaced.by.is_none_or(|by| self.runs_before(facts, by, borrow))
                })
            };

            let is_original = projections
                .iter()
                .enumerate()
                .filter(|(_, projection)| *projection.kind() == MirProjectionKind::Dereference)
                .all(|(end, _)| !is_replaced(&projections[..end]));

            if is_original {
                original.insert(id);
            }
        }

        original
    }

    /// Whether an operation can run before another one runs.
    pub(super) fn runs_before(&self, facts: &BodyFacts, first: MirOperationId, second: MirOperationId) -> bool {
        let block_of = |operation| facts.block(BodyLocation::Operation(operation));

        let (from, to) = (block_of(first), block_of(second));

        let is_earlier = || {
            self.unit
                .block(to)
                .expect("an operation lies in a block of its body")
                .operations()
                .iter()
                .find(|operation| **operation == first || **operation == second)
                .is_some_and(|earlier| *earlier == first && first != second)
        };

        from == to && is_earlier() || facts.leading_to(facts.predecessors(to).iter().copied()).contains(&from)
    }

    /// Returns the borrows that the body only passes to one call that doesn't store them, with that call and the parts of
    /// what they borrow that its declaration names, when it names parts. Calls whose declarations name no parts of
    /// anything are missing.
    fn lent_to_calls(&self) -> HashMap<MirValueId, (MirOperationId, Option<&[CallPart]>)> {
        let mut lent = HashMap::new();

        let named = self.parts.calls.iter().map(|(key, parts)| (*key, Some(&**parts)));

        let stored = self
            .rules
            .call_stored
            .iter()
            .flat_map(|(operation, parts)| parts.iter().map(|stored| (*operation, stored.part.position)))
            .filter(|key| !self.parts.calls.contains_key(key))
            .map(|key| (key, None));

        let mut calls = named.chain(stored).peekable();

        if calls.peek().is_none() {
            return lent;
        }

        let values = self.value_uses();
        let storages = self.storage_uses();
        let stored = stored_borrows(self.unit);

        for ((operation, position), parts) in calls {
            let kind = self
                .unit
                .operation(operation)
                .expect("an operation with parts belongs to its body")
                .kind();

            let stores = (self.rules.declared)(kind)
                .is_none_or(|declared| !matches!(declared.input(position), InputBorrows::Lent { stored: false, .. }));

            if stores {
                continue;
            }

            let value = match kind.callable_input(position) {
                Some(MirOperand::Value(value)) => Some(*value),
                // Lowering keeps a borrow in a temporary until the call.
                Some(MirOperand::Copy(place) | MirOperand::Move(place)) if place.projections().is_empty() => stored
                    .get(&place.storage())
                    .copied()
                    .flatten()
                    .filter(|_| storages.get(&place.storage()) == Some(&Uses::Once)),
                _ => None,
            };

            if let Some(value) = value.filter(|value| values.get(value) == Some(&Uses::Once)) {
                lent.insert(value, (operation, parts));
            }
        }

        lent
    }

    fn value_uses(&self) -> HashMap<MirValueId, Uses> {
        let mut uses = HashMap::new();

        for_each_operand(self.unit, |_, operand| {
            if let MirOperand::Value(value) = operand {
                add_use(&mut uses, *value);
            }
        });

        uses
    }

    /// Returns how often the body uses what each storage holds.
    fn storage_uses(&self) -> HashMap<MirStorageId, Uses> {
        let mut uses = HashMap::new();

        for_each_place(self.unit, |_, storage, _, effect| {
            if !matches!(
                effect,
                MirPlaceEffect::Initialize | MirPlaceEffect::Assign | MirPlaceEffect::End
            ) {
                add_use(&mut uses, storage);
            }
        });

        uses
    }

    /// Returns what the body's declaration says about a place behind the references in an input, when it names parts of the
    /// input. `replaced` has the places in the inputs that can get another value.
    ///
    /// Returns nothing when a reference on the way may lead to a part of the input that the declaration doesn't name.
    pub(in crate::flow) fn named_part(
        &self,
        replaced: &[ReplacedPlace],
        storage: MirStorageId,
        projections: &[MirProjection],
    ) -> Option<NamedPart> {
        if !self.parts.has_named(storage) {
            return None;
        }

        let mut is_original = true;
        let is_dereference = |projection: &MirProjection| *projection.kind() == MirProjectionKind::Dereference;

        for (end, projection) in projections.iter().enumerate() {
            if !is_dereference(projection) {
                continue;
            }

            // Raw memory belongs to the input as long as its pointer stays the same.
            if is_shared_reference(self.values, projection) {
                return None;
            }

            let way = &projections[..end];

            let is_replaced = replaced
                .iter()
                .any(|replaced| replaced.input == storage && lies_within(way, &replaced.way));

            if !is_replaced {
                continue;
            }

            // The body can take borrows from everywhere in its own value.
            if !way.iter().any(is_dereference) || self.names_parts_of_value(storage) {
                return None;
            }

            // The body can replace a reference behind a borrow only where the entries let it. What it takes from elsewhere
            // behind that borrow to put it there is also in the entries.
            is_original &= !self.parts.written(storage).any(|(part, _)| lies_within(way, part));
        }

        Some(NamedPart {
            is_written: self.parts.fully_written(storage).any(|part| lies_within(projections, part)),
            is_original,
        })
    }
}

fn add_use<K: Eq + Hash>(uses: &mut HashMap<K, Uses>, used: K) {
    uses.entry(used).and_modify(|uses| *uses = Uses::More).or_insert(Uses::Once);
}
