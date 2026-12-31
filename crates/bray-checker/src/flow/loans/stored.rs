//! Which borrows that came in with an input a body's result holds, when the body's declaration names only some of the
//! places where they are stored.

use bray_ir::{
    MirOperationId, MirPlace, MirPlaceEffect, MirProjection, MirProjectionKind, MirStorageId, MirUnit, MirValueId,
};
use bray_symbols::{BorrowKind, SemanticValueStore, TypeData};
use hashbrown::HashMap;

use super::super::dense::{DenseIndex, DenseSet};
use super::super::facts::BodyFacts;
use super::declared::{BorrowRules, PlacedPath, PlacedStep, PlacedStoredPart};
use super::model::{Loan, LoanId, LoanOrigin};
use super::parts::{PassedPlaces, input_storage, lies_within, selected_projections};
use super::places::Loans;
use super::replaced::ReplacedPlace;
use super::rows::for_each_place;
use super::state::{is_behind_reference, reference_depth};

/// A part of an input whose stored borrows the body's result can keep, when it can't keep all that are in the input.
#[derive(Clone, Debug)]
pub(super) struct KeptPart {
    /// The storage of the input.
    storage: MirStorageId,
    /// The way from there.
    way: Box<[MirProjection]>,
    /// The steps from the elements on, when the part lies in only some of them.
    selected: Box<[PlacedStep]>,
    /// The kind of borrow of the part itself that the result can keep too.
    borrow: Option<BorrowKind>,
    /// The way to what the declaration names behind a raw pointer in the part, with the steps as above.
    memory: Option<PlacedPath>,
}

/// Which borrows a body takes from the inputs of which its result can keep only some.
///
/// The loan of an input stands for what is in the input when the body starts, and stays where the input is. What the body
/// takes from there has another loan, so that it still shows where it comes from after the body puts it somewhere else.
#[derive(Clone, Debug, Default)]
pub(super) struct TakenBorrows {
    places: Vec<TakenPlace>,
    /// The loan of what the body takes from each of these inputs without a place that tells more.
    anywhere: Vec<(MirStorageId, LoanId)>,
}

/// What a body takes from one place in an input.
#[derive(Clone, Debug)]
struct TakenPlace {
    /// The loan of the borrows in the place and of what they lead to.
    loan: LoanId,
    /// The steps from the place to the elements that a call names there.
    selected: Box<[PlacedStep]>,
    /// The operations that take it. No operation is known for a terminator.
    operations: Vec<Option<MirOperationId>>,
    /// Whether nothing gives the place other borrows before the body takes them, and what lies behind it never gets others.
    is_unchanged: bool,
}

impl KeptPart {
    pub(super) fn all(unit: &MirUnit, values: &SemanticValueStore, rules: &BorrowRules<'_>) -> Box<[Self]> {
        rules
            .body_stored
            .iter()
            .map(|PlacedStoredPart { part, memory }| {
                let (storage, input) = input_storage(unit, part.position);

                let reference = match *values.type_data(input) {
                    TypeData::Borrow { target, .. } => {
                        Some(MirProjection::new(MirProjectionKind::Dereference, input, target))
                    }
                    _ => None,
                };

                let from_input = |way: &[MirProjection]| reference.iter().chain(way).cloned().collect::<Box<[_]>>();

                Self {
                    storage,
                    way: from_input(&part.path.way),
                    selected: part.path.selected.clone(),
                    borrow: part.borrow,
                    memory: memory.as_ref().map(|memory| PlacedPath {
                        way: from_input(&memory.way),
                        selected: memory.selected.clone(),
                    }),
                }
            })
            .collect()
    }

    /// Returns the steps to the elements where the part lets the result keep a loan, or nothing when it doesn't. For a loan
    /// of the body, that is a borrow of a place.
    fn keeps(&self, loan: &Loan) -> Option<&[PlacedStep]> {
        let way = loan.place().projections();

        if self.storage != loan.place().storage() {
            return None;
        }

        // The memory belongs to every value that has the pointer.
        if self.memory.is_some() && lies_within(&self.way, way) {
            return Some(&[]);
        }

        if !loan.is_made_by_body() {
            return lies_within(way, &self.way).then_some(&*self.selected);
        }

        let (part, selected) = self.borrowed_at(loan.kind(), reference_depth(way))?;

        lies_within(way, part).then_some(selected)
    }

    /// Returns the way to the places in the part that a borrow of some kind in the result can have, with the steps to the
    /// elements, for a borrow of a place that has some number of references on the way to it.
    fn borrowed_at(&self, kind: BorrowKind, depth: usize) -> Option<(&[MirProjection], &[PlacedStep])> {
        if (self.borrow, kind) == (Some(BorrowKind::Shared), BorrowKind::Mutable) {
            return None;
        }

        match &self.memory {
            Some(memory) => Some((&memory.way, &memory.selected)),
            // A part that isn't borrowed only holds what the result can keep.
            None => (self.borrow.is_some() || depth > self.references()).then_some((&self.way, &self.selected)),
        }
    }

    /// Returns how many references lie on the way to the part.
    fn references(&self) -> usize {
        let selected = self
            .selected
            .iter()
            .filter(|step| matches!(step, PlacedStep::Part(part) if *part.kind() == MirProjectionKind::Dereference));

        reference_depth(&self.way) + selected.count()
    }
}

impl Loans<'_> {
    /// Whether the body's result can keep only some of the borrows that came in with an input.
    pub(super) fn keeps_some_stored(&self, storage: MirStorageId) -> bool {
        self.kept_stored.iter().any(|part| part.storage == storage)
    }

    /// Returns the ways to the parts of an input whose borrows the body's result can keep, for a borrow of some kind
    /// of a place that has some number of references on the way to it.
    pub(super) fn kept_behind(
        &self,
        storage: MirStorageId,
        kind: BorrowKind,
        depth: usize,
    ) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        self.kept_stored
            .iter()
            .filter(move |part| part.storage == storage)
            .filter_map(move |part| part.borrowed_at(kind, depth))
    }

    /// Returns the steps to the elements of each part that lets the body's result keep a loan.
    pub(super) fn kept_stored_by(&self, loan: LoanId) -> impl Iterator<Item = &[PlacedStep]> {
        let loan = self.loan(loan);

        self.kept_stored.iter().filter_map(move |part| part.keeps(loan))
    }

    /// Adds a loan for each place from which the body takes borrows that came in with an input, when its result can keep only
    /// some of them.
    pub(super) fn add_taken_borrows(&mut self, facts: &BodyFacts) {
        if self.kept_stored.is_empty() {
            return;
        }

        let mut taken = Vec::<(MirPlace, Vec<Option<MirOperationId>>)>::new();
        let mut selected = Vec::new();

        let mut take = |storage: MirStorageId, way: &[MirProjection], operation: Option<Option<MirOperationId>>| {
            let Some(last) = way.last() else {
                return;
            };

            let known = taken
                .iter_mut()
                .find(|(place, _)| place.storage() == storage && place.projections() == way);

            match known {
                Some((_, operations)) => {
                    operations.extend(operation.filter(|operation| !operations.contains(operation)))
                }
                None => {
                    let place = MirPlace::new(storage, way.iter().cloned(), last.result_type());

                    taken.push((place, operation.into_iter().collect()));
                }
            }
        };

        // A part that moves as a piece of a larger value still shows where it comes from.
        for (input, contents, _) in &self.inputs {
            if self.keeps_some_stored(*input) && matches!(self.loan(*contents).origin(), LoanOrigin::Contents(_)) {
                for (_, way, _) in self.smallest_parts(*input) {
                    take(*input, &way, None);
                }
            }
        }

        let mut take_all = |storage: MirStorageId, projections: &[MirProjection], operation| {
            let (storage, projections) = facts.move_paths().named(storage, projections);

            if !self.keeps_some_stored(storage) {
                return;
            }

            // A borrow of a place behind a reference lasts as long as that reference.
            for (end, _) in projections.iter().enumerate().filter(|(_, step)| is_dereference(step)) {
                take(storage, &projections[..end], Some(operation));
            }

            take(storage, &projections, Some(operation));
        };

        for_each_place(self.unit, |operation, storage, projections, effect| {
            if matches!(effect, MirPlaceEffect::Read | MirPlaceEffect::Move | MirPlaceEffect::Borrow(_)) {
                take_all(storage, projections, operation);
            }
        });

        for ((operation, _), places) in &self.kept_by_calls {
            for place in places {
                take_all(place.storage(), place.projections(), Some(*operation));
            }
        }

        for ((operation, _), parts) in &self.parts.calls {
            for part in parts.iter().filter(|part| part.kept) {
                if part.selected.is_empty() {
                    take_all(part.place.storage(), part.place.projections(), Some(*operation));
                } else if self.keeps_some_stored(part.place.storage()) {
                    selected.push((part, *operation));
                }
            }
        }

        let replaced = self.replaced_places(facts, |storage| self.keeps_some_stored(storage));

        let mut loans = self.loans.to_vec();

        let mut add = |place: MirPlace| {
            let contents = self
                .inputs
                .iter()
                .find_map(|(input, own, inside)| (*input == place.storage()).then_some(inside.unwrap_or(*own)))
                .map(|contents| self.loan(contents).clone())
                .expect("an input whose borrows a result keeps has a loan");

            loans.push(Loan { place, ..contents });

            LoanId::from_index(loans.len() - 1)
        };

        let anywhere = self
            .inputs
            .iter()
            .filter(|(input, ..)| self.keeps_some_stored(*input))
            .map(|(input, own, _)| (*input, add(self.loan(*own).place().clone())))
            .collect();

        // The steps to the elements mean something only at the call that names them.
        let selected = selected
            .into_iter()
            .map(|(part, operation)| (part.place.clone(), part.selected.clone(), vec![Some(operation)]));

        let places = taken
            .into_iter()
            .map(|(place, operations)| (place, Box::default(), operations))
            .chain(selected)
            .map(|(place, selected, operations)| TakenPlace {
                is_unchanged: !replaced
                    .iter()
                    .any(|replaced| self.replaces_taken(facts, replaced, &place, &operations)),
                loan: add(place),
                selected,
                operations,
            })
            .collect();

        let mut came_in = self.came_in.grown(loans.len());

        (self.len()..loans.len()).for_each(|loan| came_in.insert(LoanId::from_index(loan)));

        self.loans = loans.into();
        self.came_in = came_in;
        self.taken = Some(TakenBorrows { places, anywhere });
    }

    /// Whether something can give a place, or what lies behind it, other borrows than those that operations take from it.
    fn replaces_taken(
        &self,
        facts: &BodyFacts,
        replaced: &ReplacedPlace,
        place: &MirPlace,
        operations: &[Option<MirOperationId>],
    ) -> bool {
        let ty = replaced.way.last().map_or_else(
            || self.unit.storage(replaced.input).expect("an input belongs to its body").ty(),
            MirProjection::result_type,
        );

        if replaced.input != place.storage() || !self.carries_borrows(ty) {
            return false;
        }

        let way = place.projections();

        if lies_within(&replaced.way, way) && reference_depth(&replaced.way) > reference_depth(way) {
            return true;
        }

        let is_before = || {
            operations.iter().any(|taking| match (replaced.by, taking) {
                // The body can use the borrow that takes it to put something there later.
                (Some(by), Some(taking)) => by == *taking && !replaced.is_call || self.runs_before(facts, by, *taking),
                _ => true,
            })
        };

        (lies_within(&replaced.way, way) || lies_within(way, &replaced.way)) && is_before()
    }

    /// Returns the places whose borrows the result of a call can keep from an input, when its declaration names only parts
    /// of the input.
    pub(super) fn kept_by_call(&self, operation: MirOperationId, position: u32) -> Option<&[MirPlace]> {
        self.kept_by_calls.get(&(operation, position)).map(|places| &**places)
    }

    /// Returns the operations that take borrows from the place of a loan, or nothing when they aren't known.
    pub(in crate::flow) fn taken_by(&self, loan: LoanId) -> Option<Vec<MirOperationId>> {
        if let LoanOrigin::Borrow(operation) = self.loan(loan).origin() {
            return Some(vec![operation]);
        }

        let taken = self.taken.as_ref()?.places.iter().find(|taken| taken.loan == loan)?;

        taken
            .operations
            .iter()
            .copied()
            .collect::<Option<Vec<_>>>()
            .filter(|operations| !operations.is_empty())
    }

    /// Replaces the loans of what inputs hold when the body starts with those of what the body takes from a place. The set
    /// is what the place holds or leads to. `borrow` is the loan of the place, which can tell which elements a call takes.
    pub(super) fn take_from(
        &self,
        storage: MirStorageId,
        projections: &[MirProjection],
        borrow: Option<LoanId>,
        loans: &mut DenseSet<LoanId>,
    ) {
        if let Some(taken) = self.taken_from(storage, projections, borrow) {
            let is_held = if taken.is_unchanged {
                self.leave_out_stored(storage, loans)
            } else {
                self.leave_out(loans, |loan| {
                    let place = self.loan(loan).place();

                    self.is_untaken(loan) && place.storage() == storage && projections.starts_with(place.projections())
                })
            };

            if is_held {
                loans.insert(taken.loan);
            }
        }

        self.take_all(loans);
    }

    /// Replaces the same loans in what the storage that a loan borrows holds.
    pub(super) fn take_from_borrowed(&self, loan: LoanId, loans: &mut DenseSet<LoanId>) {
        let place = self.loan(loan).place();

        if is_behind_reference(place.projections()) {
            self.take_from(place.storage(), place.projections(), Some(loan), loans);
        } else if self.is_stored(loan) && !self.is_untaken(loan) {
            self.take_all(loans);
        }
    }

    /// Replaces the loans of what inputs hold when the body starts with those of what the body takes from there. The set is
    /// what the body or a call got from somewhere in the inputs.
    pub(super) fn take_all(&self, loans: &mut DenseSet<LoanId>) {
        let Some(taken) = &self.taken else {
            return;
        };

        for (input, anywhere) in &taken.anywhere {
            let is_initial = |loan| self.is_untaken(loan) && self.loan(loan).place().storage() == *input;

            let places = loans
                .iter()
                .filter(|loan| is_initial(*loan))
                .map(|loan| {
                    let place = self.loan(loan).place();
                    let taken = self.taken_from(*input, place.projections(), None);

                    taken.map_or(*anywhere, |taken| taken.loan)
                })
                .collect::<Vec<_>>();

            if !places.is_empty() {
                self.leave_out(loans, is_initial);
                places.into_iter().for_each(|loan| loans.insert(loan));
            }
        }
    }

    /// Whether a loan stands for what an input holds when the body starts, and not for what the body takes from there.
    fn is_untaken(&self, loan: LoanId) -> bool {
        self.is_stored(loan)
            && self.taken.as_ref().is_some_and(|taken| {
                !taken.anywhere.iter().any(|(_, anywhere)| *anywhere == loan)
                    && !taken.places.iter().any(|taken| taken.loan == loan)
            })
    }

    fn is_stored(&self, loan: LoanId) -> bool {
        matches!(self.loan(loan).origin(), LoanOrigin::Contents(_) | LoanOrigin::Pointer(_))
    }

    /// Returns what the body takes from the narrowest place around another one, or from the elements there that the call
    /// names which made `borrow`.
    fn taken_from(
        &self,
        storage: MirStorageId,
        projections: &[MirProjection],
        borrow: Option<LoanId>,
    ) -> Option<&TakenPlace> {
        let selected = borrow.map_or(&[][..], |loan| self.selected_by_call(loan));

        let taken = self.taken.as_ref()?.places.iter().filter(|taken| {
            let place = self.loan(taken.loan).place();

            place.storage() == storage && *taken.selected == *selected && projections.starts_with(place.projections())
        });

        if selected.is_empty() {
            taken.max_by_key(|taken| self.loan(taken.loan).place().projections().len())
        } else {
            let operations = borrow.and_then(|loan| self.taken_by(loan))?;

            taken
                .filter(|taken| taken.operations.iter().copied().eq(operations.iter().copied().map(Some)))
                .find(|taken| self.loan(taken.loan).place().projections() == projections)
        }
    }

    /// Returns the steps from the place of a loan to the elements that the body takes there, when it stands for what a call
    /// takes.
    pub(super) fn selected_in_taken(&self, loan: LoanId) -> &[PlacedStep] {
        let taken = self
            .taken
            .as_ref()
            .and_then(|taken| taken.places.iter().find(|taken| taken.loan == loan));

        taken.map_or(&[], |taken| &taken.selected)
    }

    /// Whether the place of a loan has a loan for what the body takes from it. That one stands for all that lies there,
    /// whatever else the input leads to.
    pub(super) fn is_taken_from(&self, loan: LoanId) -> bool {
        let place = self.loan(loan).place();

        is_behind_reference(place.projections())
            && self.taken_from(place.storage(), place.projections(), Some(loan)).is_some()
    }

    /// Leaves the borrows that came in with an input out of a set. Returns whether there were any.
    pub(super) fn leave_out_stored(&self, storage: MirStorageId, loans: &mut DenseSet<LoanId>) -> bool {
        self.leave_out(loans, |loan| {
            self.is_stored(loan) && self.loan(loan).place().storage() == storage
        })
    }

    /// Leaves some loans out of a set. Returns whether there were any.
    fn leave_out(&self, loans: &mut DenseSet<LoanId>, is_left_out: impl Fn(LoanId) -> bool) -> bool {
        let left_out = loans.iter().filter(|loan| is_left_out(*loan)).collect::<Vec<_>>();

        left_out.iter().for_each(|loan| loans.remove(*loan));

        !left_out.is_empty()
    }
}

fn is_dereference(projection: &MirProjection) -> bool {
    *projection.kind() == MirProjectionKind::Dereference
}

/// Returns the places whose borrows the results of calls can keep, for the inputs that the declarations of the calls name
/// only parts of.
pub(super) fn kept_by_calls(
    unit: &MirUnit,
    values: &SemanticValueStore,
    rules: &BorrowRules<'_>,
    borrows: &HashMap<MirValueId, (BorrowKind, &MirPlace)>,
) -> HashMap<(MirOperationId, u32), Vec<MirPlace>> {
    let mut kept = HashMap::<_, Vec<_>>::new();

    if rules.call_stored.is_empty() {
        return kept;
    }

    let passed = PassedPlaces::new(unit, values, borrows);

    for (id, parts) in rules.call_stored {
        let operation = unit.operation(*id).expect("an operation with parts belongs to its body").kind();

        for PlacedStoredPart { part, .. } in parts {
            let argument = operation
                .callable_input(part.position)
                .expect("an operation that runs a callable gives every input");

            // Without a place that names the part, the result can keep all that the input holds.
            let Some((_, storage, mut projections, ty)) = passed.lent_place(argument) else {
                continue;
            };

            let index = |bound: &_| passed.index_of(operation, bound);

            projections.extend(part.path.way.iter().cloned());
            projections.extend(selected_projections(&part.path.selected, index));

            let ty = projections.last().map_or(ty, MirProjection::result_type);

            kept.entry((*id, part.position))
                .or_default()
                .push(MirPlace::new(storage, projections, ty));
        }
    }

    kept
}
