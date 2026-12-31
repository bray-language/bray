//! Which elements a body's result borrows, when the body's declaration names some.

use bray_ir::{MirOperationKind, MirPlace, MirProjection, MirStorageId};
use bray_symbols::{BorrowKind, TypeId};

use super::super::dense::{DenseIndex, DenseSet};
use super::super::facts::BodyFacts;
use super::super::writes::Inclusion;
use super::declared::PlacedStep;
use super::model::{Loan, LoanId, LoanOrigin};
use super::parts::lies_within;
use super::places::{Loans, is_shared_reference};
use super::state::reference_depth;

impl Loans<'_> {
    /// Whether the body's declaration lets the result keep only some elements of a sequence somewhere, or only a part of
    /// an input when the body borrows what raw pointers address.
    pub(in crate::flow) fn keeps_elements(&self) -> bool {
        let borrows_raw_places = !self.raw_borrows.is_empty();

        let is_kept = |storage| {
            self.parts
                .kept(storage)
                .any(|(_, kept)| borrows_raw_places || !kept.selected.is_empty())
        };

        self.rules.body_statics.iter().any(|named| named.borrow.is_some())
            || !self.kept_stored.is_empty()
            || self.inputs.iter().any(|(storage, ..)| is_kept(*storage))
    }

    /// Whether the body's declaration, and not the end of the body, keeps a borrow that the body made out of the result.
    pub(in crate::flow) fn is_limited_by_declaration(&self, loan: LoanId) -> bool {
        let borrowed = self.loan(loan);

        // Trusted code vouches that the target of a raw pointer outlives the body.
        self.borrows_raw_place(loan) || borrowed.is_behind_reference() && self.names_kept(borrowed.place().storage())
    }

    /// Whether the body's declaration lets the result keep only parts of an input, or only some of the borrows in it.
    fn names_kept(&self, input: MirStorageId) -> bool {
        self.parts.kept(input).next().is_some() || self.keeps_some_stored(input)
    }

    /// Returns these loans for an analysis that tells which elements of the inputs a result borrows.
    ///
    /// Each borrow that the body or a call makes of a place in such an input has a loan of its own, also behind a shared
    /// reference. It stands for what it was made from, so a result that still holds the loan of the input got a borrow
    /// that shows no place.
    pub(in crate::flow) fn for_results(&self, facts: &BodyFacts) -> Self {
        let mut follows = self.with_parts_apart().unwrap_or_else(|| self.clone());
        let mut loans = self.loans.to_vec();

        let pointers = self.unit.address_values();

        let mut add = |operation, place: &MirPlace| {
            loans.push(Loan {
                origin: LoanOrigin::Borrow(operation),
                place: place.clone(),
                kind: BorrowKind::Shared,
                carries_borrows: self.carries_borrows(place.ty()),
                takes_named: (self.rules.names_borrows)(place.ty()),
            });

            LoanId::from_index(loans.len() - 1)
        };

        for (id, operation) in self.unit.operations_with_ids() {
            let (MirOperationKind::Borrow { place, .. }, Some(result)) = (operation.kind(), operation.result()) else {
                continue;
            };

            let (storage, projections) = facts.move_paths().named(place.storage(), place.projections());

            if self.created.contains_key(&result) || pointers.contains(&result) || !self.names_kept(storage) {
                continue;
            }

            let place = MirPlace::new(storage, projections.iter().cloned(), place.ty());

            follows.created.insert(result, add(id, &place));
        }

        for ((operation, _), parts) in &mut follows.parts.calls {
            for part in parts
                .iter_mut()
                .filter(|part| part.kept && self.names_kept(part.place.storage()))
            {
                let is_shared = |projection| is_shared_reference(self.values, projection);

                if part.place.projections().iter().any(is_shared) {
                    part.loan = Some(add(*operation, &part.place));
                }
            }
        }

        follows.came_in = self.came_in.grown(loans.len());
        follows.loans = loans.into_boxed_slice();

        follows.add_taken_borrows(facts);

        if !follows.kept_stored.is_empty() {
            follows = follows.with_separate_inputs(facts, |input| self.keeps_some_stored(input));
        }

        follows.following_borrows(facts)
    }

    /// Returns these loans for an analysis in which the loan that the body makes of a place in an input stands for what it
    /// was made from.
    pub(super) fn following_borrows(mut self, facts: &BodyFacts) -> Self {
        self.follows_borrows = Some(self.original_borrows(facts));

        self
    }

    /// Leaves the loan of an input out of a set for a borrow of a place in the input that has a loan of its own, when the
    /// analysis follows those loans. Returns false when the place may not come from the input.
    pub(super) fn leave_out_input(&self, borrow: LoanId, storage: MirStorageId, loans: &mut DenseSet<LoanId>) -> bool {
        if !self.stands_for_input(borrow) {
            return false;
        }

        let whole = self
            .inputs
            .iter()
            .filter(|(input, ..)| *input == storage)
            .map(|(_, whole, _)| *whole);

        let parts = self.parts.of_storage(storage).map(|(part, _)| part);

        for loan in whole.chain(parts) {
            if matches!(self.loan(loan).origin(), LoanOrigin::Lent(_)) {
                loans.remove(loan);
            }
        }

        true
    }

    /// Leaves the borrows that came in with an input out of a set for a borrow of a place in the input, when the loan of
    /// that borrow stands for them.
    pub(super) fn leave_out_followed(&self, borrow: LoanId, storage: MirStorageId, loans: &mut DenseSet<LoanId>) {
        if self.taken.is_some() && self.keeps_some_stored(storage) && self.stands_for_input(borrow) {
            self.leave_out_stored(storage, loans);
        }
    }

    /// Whether a loan stands for what it was made from, and that lies where it lay when the body started.
    fn stands_for_input(&self, borrow: LoanId) -> bool {
        self.follows_borrows.as_ref().is_some_and(|followed| followed.contains(borrow))
    }

    /// Returns whether the body's declaration lets a result of a type keep a loan, when the declaration names elements where
    /// the loan is. No index counts here. Returns nothing for a loan that the declaration names no elements for.
    pub(in crate::flow) fn keeps_loan(&self, id: LoanId, result: TypeId) -> Option<Inclusion> {
        let loan = self.loan(id);
        let place = loan.place();

        if self.borrows_raw_place(id) {
            return None;
        }

        let is_limited = self.keeps_some_stored(place.storage());

        let is_made_by_body = match loan.origin() {
            LoanOrigin::Contents(_) if is_limited => {
                return Some(self.kept_stored_by(id).map(inclusion_of).max().unwrap_or(Inclusion::Nothing));
            }
            LoanOrigin::Lent(_) => false,
            LoanOrigin::Borrow(_) => true,
            LoanOrigin::Contents(_)
            | LoanOrigin::Pointer(_)
            | LoanOrigin::Static
            | LoanOrigin::Outside { .. }
            | LoanOrigin::Default(_) => return None,
        };

        if is_made_by_body && self.changeable_static(id).is_some() && self.can_change(id, result) {
            return Some(self.keeps_static(id));
        }

        // The loan of a whole input stands for what the reference in the input leads to.
        let around = |part: &[MirProjection]| match place.projections() {
            [] => part.len() == 1,
            projections => lies_within(projections, part),
        };

        let inclusion = self
            .parts
            .kept(place.storage())
            .filter(|(part, kept)| around(part) && (loan.kind() == BorrowKind::Shared || !kept.is_shared))
            .map(|(_, kept)| inclusion_of(&kept.selected))
            .chain(self.kept_stored_by(id).filter(|_| is_made_by_body).map(inclusion_of))
            .max();

        let inclusion = match inclusion {
            None if is_made_by_body && is_limited => Inclusion::Nothing,
            inclusion => inclusion?,
        };

        Some(match inclusion {
            // Only a loan that the body made says which elements it has.
            Inclusion::SomeElements if !self.stands_for_input(id) => Inclusion::Nothing,
            inclusion => inclusion,
        })
    }

    /// Returns the ways to the elements that a result may borrow with a kind of borrow in the storage of an input or a
    /// static, with the steps from the sequence that has them. `depth` is the number of references on the way to what it
    /// borrows.
    pub(in crate::flow) fn kept_elements(
        &self,
        storage: MirStorageId,
        kind: BorrowKind,
        depth: usize,
    ) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        let inputs = self
            .parts
            .kept(storage)
            .filter(move |(_, kept)| kind == BorrowKind::Shared || !kept.is_shared)
            .map(|(way, kept)| (way, &*kept.selected));

        let statics = self
            .rules
            .body_statics
            .iter()
            .filter(move |named| named.storage == storage && named.borrow.is_some())
            .map(|named| (&*named.path.way, &*named.path.selected));

        inputs.chain(statics).chain(self.kept_behind(storage, kind, depth))
    }

    /// Returns the ways to the elements that let a result keep a loan, as [`Self::kept_elements`] does.
    pub(in crate::flow) fn kept_elements_of(
        &self,
        id: LoanId,
    ) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        let loan = self.loan(id);

        let depth = if loan.is_made_by_body() {
            reference_depth(loan.place().projections())
        } else {
            // The loan stands for the borrows in the place.
            usize::MAX
        };

        self.kept_elements(loan.place().storage(), loan.kind(), depth)
    }
}

fn inclusion_of(selected: &[PlacedStep]) -> Inclusion {
    if selected.is_empty() {
        Inclusion::Everything
    } else {
        Inclusion::SomeElements
    }
}
