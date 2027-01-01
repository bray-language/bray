use bray_ir::{MirOperand, MirOperationId};
use bray_symbols::{BorrowKind, TypeData, TypeId};

use super::super::dense::DenseSet;
use super::super::writes::WriteSet;
use super::analysis::LoanAnalysis;
use super::declared::{BorrowRules, ClosedStorage, DeclaredIsolation, InputBorrows, StoredBorrows};
use super::held::Held;
use super::model::{LoanId, LoanOrigin};
use super::parts::CallPart;
use super::places::Loans;
use super::state::LoanState;

/// One input that other code gets from the body.
pub(super) struct HandedInput<'operand> {
    pub(super) operand: &'operand MirOperand,
    pub(super) position: u32,
    pub(super) borrows: InputBorrows,
    /// Whether the operand is a shared borrow of the storage where the caller keeps the input for another call. Code that
    /// gets it can use the input as its own, so also a mutable borrow that lies there.
    pub(super) is_staged: bool,
    /// Whether the result can keep the borrows stored directly in the input.
    pub(super) stored: StoredBorrows,
    /// Whether the references in the result can lead to the lent borrow when the result keeps it.
    pub(super) leads_to_lent: bool,
    /// Whether the references in the result can lead to a borrow stored directly in the input.
    pub(super) leads_to_stored: bool,
    /// Whether the code can store a borrow behind the borrows that are already inside the input.
    pub(super) stores_behind: bool,
    /// Whether the code can only move or end the values with the borrows that are already inside the input, each as a whole.
    pub(super) moves_whole: bool,
    /// Whether the result can hold those values only behind its references.
    pub(super) is_kept_behind: bool,
    /// Where in the input the code stores no borrow that was already inside another value that it is lent.
    pub(super) closed: ClosedStorage,
    /// The type of the values that the input addresses, when it is a raw pointer and the code can store a borrow in them.
    pub(super) raw_target: Option<TypeId>,
}

/// The loans that other code gets from the body.
pub(super) struct Given {
    /// The loans that the inputs hold.
    pub(super) arguments: DenseSet<LoanId>,
    /// The loans that the result may lead to.
    pub(super) result_leads_to: DenseSet<LoanId>,
    /// The loans that its result may hold or lead to.
    pub(super) result: DenseSet<LoanId>,
    /// The loans that its result may hold itself, when the places that they borrow lead to all others.
    pub(super) result_itself: Option<DenseSet<LoanId>>,
    /// What the code got through each input.
    inputs: Vec<HandedOver>,
}

impl Given {
    /// Returns whether the code can only move a loan along as a part of the value that brought it.
    pub(super) fn stays_whole(&self, loan: LoanId) -> bool {
        let mut inputs = self
            .inputs
            .iter()
            .filter(|input| input.own.contains(loan) || input.passed_on.contains(loan));

        inputs.next().is_some_and(|input| input.stays_whole(loan)) && inputs.next().is_none()
    }
}

/// What a callee gets from the body through one input.
struct HandedOver {
    /// The position of the input in the declaration.
    position: u32,
    /// The loans of the input itself, without what lies inside what it borrows.
    own: DenseSet<LoanId>,
    /// Whether the input is a borrow that is only lent to the callee.
    is_lent: bool,
    /// Whether the callee can store the lent borrow.
    stores_lent: bool,
    /// Whether the callee can store a borrow behind the borrows that are already inside the input.
    stores_behind: bool,
    /// Whether the callee can only move or end the values with borrows inside the input as a whole.
    moves_whole: bool,
    /// Where in the input the callee stores no borrow that was already inside another value that it is lent.
    closed: ClosedStorage,
    /// Whether the input can hold more than one borrow.
    holds_several: bool,
    /// The loans that the callee may store in what it can change.
    passed_on: DenseSet<LoanId>,
    /// The loans that lie behind the values that the callee can only move as a whole.
    behind_whole: Option<DenseSet<LoanId>>,
    /// The loans of which the input may hold more than one borrow, such as the borrows of two parts of one value.
    several: DenseSet<LoanId>,
    /// Whether the callee can store a borrow that the body can name in what the input leads to.
    stores_named: bool,
    /// The loans through which the callee may store a borrow in what the input leads to.
    changed: DenseSet<LoanId>,
    /// What lies behind the input when it is a raw pointer to a value that the callee can store a borrow in. Trusted code
    /// answers for how long a borrow lasts that it stores there.
    behind_address: Option<DenseSet<LoanId>>,
}

impl HandedOver {
    /// Returns whether the callee can only move a loan of the input along as a part of the value that brought it. It can
    /// lend parts of what a lent input borrows.
    fn stays_whole(&self, loan: LoanId) -> bool {
        self.moves_whole && !(self.is_lent && self.own.contains(loan))
    }

    /// Returns where a loan of the input lies in a value that the callee stores.
    fn level(&self, loan: LoanId) -> Level {
        match &self.behind_whole {
            Some(behind) if !behind.contains(loan) => Level::Value,
            Some(_) if !self.own.contains(loan) => Level::Behind,
            _ => Level::Anywhere,
        }
    }
}

/// Where a borrow lies in a value.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Level {
    /// The value itself holds it.
    Value,
    /// Only what the references in the value lead to holds it.
    Behind,
    /// Either of both.
    Anywhere,
}

impl LoanAnalysis<'_> {
    /// Records what code that gets these inputs may store, and returns what it got. `writes` limits what the code may
    /// change. A call `operation` can keep only parts of an input in its result.
    ///
    /// The code can pass on whatever lies inside its inputs. A borrow that is only lent to it outlives it in other storage
    /// and in the result only when the declaration says so.
    pub(super) fn hand_over<'operand>(
        &self,
        state: &mut LoanState,
        inputs: impl Iterator<Item = HandedInput<'operand>>,
        writes: Option<&WriteSet>,
        isolated: &[DeclaredIsolation],
        operation: Option<MirOperationId>,
    ) -> Given {
        let mut given = Given {
            arguments: DenseSet::empty(self.loans.len()),
            result_leads_to: DenseSet::empty(self.loans.len()),
            result: DenseSet::empty(self.loans.len()),
            result_itself: None,
            inputs: Vec::new(),
        };

        let mut result_itself = self.nothing().own;

        // What the code can put from one part of an input into another.
        let mut copied = Vec::new();

        for input in inputs {
            let HandedInput { operand, position, borrows, .. } = input;
            let value = self.operand_value(state, operand);
            let held = value.clone().flat();

            let mut passed_on = self.reached_through_value(state, operand, &held);

            // The code can also copy what lies in parts that the declaration of the body doesn't name.
            let unnamed = held
                .own
                .iter()
                .map(|loan| self.loans.loan(loan).place())
                .filter_map(|place| self.loans.unnamed_within(place.storage(), place.projections()))
                .collect::<Vec<_>>();

            unnamed.iter().for_each(|unnamed| passed_on.insert(*unnamed));

            let leads_to_result = self.result_leads_to(state, &input, &held, &passed_on);
            let kept_places = operation.and_then(|operation| self.loans.kept_by_call(operation, position));

            if let Some(places) = kept_places {
                for place in places {
                    let kept = self.reached_from_place(state, place.storage(), place.projections());

                    given.result_leads_to.union_with(&kept);
                    result_itself.union_with(&kept);
                }
            } else {
                let leads_to_result = leads_to_result.as_ref().unwrap_or(&passed_on);

                given.result_leads_to.union_with(leads_to_result);

                let held_by_result = if input.stored == StoredBorrows::Kept {
                    &passed_on
                } else {
                    leads_to_result
                };

                if !input.is_kept_behind {
                    result_itself.union_with(held_by_result);
                }

                given.result.union_with(held_by_result);
            }

            let behind_address = input.raw_target.map(|_| passed_on.clone());
            let mut stored = None;
            let mut behind_whole = None;

            match borrows {
                InputBorrows::Owned => {
                    if input.stored == StoredBorrows::Kept && kept_places.is_none() {
                        given.result.union_with(&held.own);

                        if !input.is_kept_behind {
                            result_itself.union_with(&held.own);
                        }
                    }

                    behind_whole = input.moves_whole.then(|| passed_on.clone());
                    passed_on.union_with(&held.own);
                }
                InputBorrows::Lent { kept, stored: is_stored } => {
                    let parts = operation.and_then(|operation| self.loans.call_parts(operation, position));

                    match parts {
                        // The result is a borrow of each part that it keeps, made where the call is.
                        Some(parts) if kept => {
                            for part in parts.iter().filter(|part| part.kept) {
                                let part = self.borrow(state, &part.place, part.loan);

                                result_itself.union_with(&part.own);
                                given.result_leads_to.union_with(&part.inside);

                                if input.leads_to_lent {
                                    given.result_leads_to.union_with(&part.own);
                                }
                            }
                        }
                        _ if kept => {
                            result_itself.union_with(&held.own);

                            if input.leads_to_lent {
                                given.result_leads_to.union_with(&held.own);
                            }
                        }
                        _ => {}
                    }

                    // The callee stores the borrow only in what it can change, so the result doesn't get it that way.
                    if is_stored {
                        let mut with_lent = passed_on.clone();

                        with_lent.union_with(&held.own);
                        stored = Some(with_lent);
                    }
                }
            }

            let ty = self
                .loans
                .given_type(self.unit, operand)
                .expect("an input of a call belongs to its body");

            let several = state.several(self.loans, ty, value);
            let own = held.own.clone();
            let mut leads_to = held.own;

            leads_to.union_with(&held.inside);
            given.arguments.union_with(&leads_to);

            let BorrowRules {
                names_borrows,
                stores_named,
                leads_to_borrows,
                stores_behind_target,
                ..
            } = self.loans.rules;

            // Code that gets `&mut [u64]` can only store numbers, whatever the value around them holds. Code that gets
            // `&mut &[Item]` can't store anything in the items, though the inner borrow can come from a mutable one.
            let (changed_type, reached) = match self.loans.values.type_data(ty) {
                TypeData::Borrow { target, .. } if input.is_staged => {
                    let mut reached = DenseSet::empty(self.loans.len());
                    let mut stored = reached.clone();

                    for loan in own.iter() {
                        state.referent_loans(self.loans, loan, &mut stored);
                        reached.union_with(&stored);
                    }

                    (*target, reached)
                }
                _ => (ty, own.clone()),
            };

            // When the declaration names parts of this input that the call changes, those are all it can change.
            let written_parts = operation
                .and_then(|operation| self.loans.call_parts(operation, position))
                .map(|parts| parts.iter().filter(|part| part.written).collect::<Vec<_>>())
                .filter(|written| !written.is_empty());

            // The element type of a raw pointer doesn't say what the memory behind it can hold.
            let typed_parts = written_parts.as_deref().filter(|parts| {
                let mut projections = parts.iter().flat_map(|part| part.place.projections());

                projections.all(|projection| !self.loans.is_raw_pointer(projection.source_type()))
            });

            let changed = if writes.is_some_and(|writes| !writes.includes(position)) {
                self.nothing().own
            } else if let Some(written) = typed_parts {
                self.changed_in_parts(state, written, &own)
            } else if input.raw_target.is_some() {
                state.directly_changeable(self.loans, &own)
            } else if !leads_to_borrows(changed_type) {
                self.nothing().own
            } else if stores_behind_target(changed_type) {
                state.changeable(
                    self.loans,
                    if input.is_staged {
                        &reached
                    } else {
                        &leads_to
                    },
                )
            } else {
                state.directly_changeable(self.loans, &reached)
            };

            let mut passed_on = stored.unwrap_or(passed_on);

            self.loans.take_all(&mut passed_on);

            // A call stores what lies inside its inputs only in the storage that it can change.
            copied.extend(
                changed
                    .iter()
                    .flat_map(|loan| unnamed.iter().map(move |unnamed| (loan, *unnamed))),
            );

            given.inputs.push(HandedOver {
                position,
                own,
                is_lent: matches!(borrows, InputBorrows::Lent { .. }),
                stores_lent: matches!(borrows, InputBorrows::Lent { stored: true, .. }),
                stores_behind: input.stores_behind,
                moves_whole: input.moves_whole,
                closed: input.closed,
                holds_several: (self.loans.rules.holds_several)(ty),
                passed_on,
                behind_whole,
                several,
                changed,
                behind_address,
                stores_named: match written_parts {
                    // The code can also put another borrow in the part itself.
                    Some(written) => written
                        .iter()
                        .any(|part| names_borrows(part.place.ty()) || stores_named(part.place.ty())),
                    None => stores_named(changed_type) || input.raw_target.is_some_and(names_borrows),
                },
            });
        }

        state.store_by_callee(self.loans, &given.inputs, isolated);

        for (target, unnamed) in copied {
            let mut held = self.nothing().own;

            held.insert(unnamed);
            state.hold_in_borrowed(self.loans, target, &Held::anywhere(held));
        }

        self.complete_result(state, &mut given, result_itself);

        given
    }

    /// Adds the loans that the result of a call holds itself, and keeps them apart from those that only lie behind it when
    /// the places that they borrow lead to all others.
    fn complete_result(&self, state: &LoanState, given: &mut Given, mut itself: DenseSet<LoanId>) {
        given.result.union_with(&itself);

        self.loans.take_all(&mut given.result);
        self.loans.take_all(&mut given.result_leads_to);
        self.loans.take_all(&mut itself);
        given.result.union_with(&given.result_leads_to);

        let mut behind = given.result.clone();

        behind.subtract(&itself);

        if !behind.is_empty() && !state.lies_elsewhere(self.loans, &itself, behind) {
            given.result_itself = Some(itself);
        }
    }

    /// Returns what the references in the result of a call lead to through an input, or nothing when that is all that the
    /// call can pass on from the input.
    fn result_leads_to(
        &self,
        state: &LoanState,
        input: &HandedInput<'_>,
        held: &Held,
        passed_on: &DenseSet<LoanId>,
    ) -> Option<DenseSet<LoanId>> {
        match (input.stored, input.borrows) {
            (StoredBorrows::Nothing, _) => Some(self.nothing().own),
            (StoredBorrows::Kept, InputBorrows::Owned) if input.leads_to_stored => {
                let mut leads_to = passed_on.clone();

                leads_to.union_with(&held.own);

                Some(leads_to)
            }
            _ if !self.leads_further(input.operand) => None,
            // What is stored behind a raw pointer in an owned input.
            (StoredBorrows::Behind, InputBorrows::Owned) => {
                Some(self.behind_stored(state, held).unwrap_or_else(|| {
                    let behind = Held {
                        own: held.own.clone(),
                        inside: held.clone().behind_pointer(),
                    };

                    state.reached_through(self.loans, &behind)
                }))
            }
            // What is stored behind a lent borrow.
            (StoredBorrows::Behind, InputBorrows::Lent { .. }) => self.behind_stored(state, held),
            (StoredBorrows::Kept, InputBorrows::Lent { .. }) if !input.leads_to_stored => {
                self.behind_stored(state, held)
            }
            (StoredBorrows::Kept, _) => None,
        }
    }

    /// Returns the loans through which a call can store a borrow in the parts of an input that it changes, or in what lies
    /// behind them. `own` has the loans of the input itself.
    fn changed_in_parts(&self, state: &LoanState, parts: &[&CallPart], own: &DenseSet<LoanId>) -> DenseSet<LoanId> {
        let mut changed = DenseSet::empty(self.loans.len());

        for part in parts {
            let ty = part.place.ty();
            let stores_behind = (self.loans.rules.leads_to_borrows)(ty);

            if !stores_behind && !(self.loans.rules.carries_borrows)(ty) {
                continue;
            }

            let reached = self.borrow(state, &part.place, None);

            let direct = if part.is_behind {
                &reached.own
            } else {
                own
            };

            changed.union_with(&state.directly_changeable(self.loans, direct));

            if stores_behind {
                let mut leads_to = reached.own;

                leads_to.union_with(&reached.inside);
                changed.union_with(&state.changeable(self.loans, &leads_to));
            }
        }

        changed
    }

    /// Returns what the borrows stored in what a lent input's borrow reaches lead to, without those borrows, when the
    /// borrow can lead only to places that the body borrowed itself.
    fn behind_stored(&self, state: &LoanState, held: &Held) -> Option<DenseSet<LoanId>> {
        // A reference that holds no loan of the body may lead anywhere.
        held.own.iter().next()?;

        if state.leads_elsewhere(self.loans, held) {
            return None;
        }

        let mut behind = DenseSet::empty(self.loans.len());

        for loan in held.own.iter() {
            if self.loans.loan(loan).is_behind_reference() {
                return None;
            }

            if self.loans.leaves_out_pointer(loan) {
                behind.union_with(&state.behind_raw_place(self.loans, loan));
            } else {
                let target = state.borrowed(self.loans, loan);

                behind.union_with(&state.reached_through(self.loans, &target));
            }
        }

        Some(behind)
    }
}

impl Loans<'_> {
    /// Returns whether no code can put a borrow with one loan where another one leads to, because only mutable borrows fit
    /// there and nothing can make one from it.
    fn is_too_weak(&self, loan: LoanId, target: LoanId) -> bool {
        let source = self.loan(loan);

        source.kind() == BorrowKind::Shared
            && matches!(source.origin(), LoanOrigin::Borrow(_) | LoanOrigin::Lent(_))
            && !(self.rules.takes_shared)(self.loan(target).place().ty())
            && !(self.rules.gives_mutable)(source.place().ty())
    }
}

impl HandedOver {
    /// Returns whether the callee stores nothing in what a loan borrows that was already inside another value that it is
    /// lent.
    fn is_closed(&self, written: LoanId) -> bool {
        if self.is_lent && self.own.contains(written) {
            self.closed.value
        } else {
            self.closed.behind
        }
    }
}

impl LoanState {
    /// Records what a callee may store behind the mutable borrows in its inputs.
    ///
    /// It can't store a borrow in what that same borrow or one made from it leads to, which the check of its own body
    /// makes sure of. What another borrow leads to can take it in, also when both come from one loan of the body. An
    /// `isolated(...)` postcondition says that the callee stores nothing that points into the first input in what the
    /// second one leads to.
    fn store_by_callee(&mut self, loans: &Loans<'_>, inputs: &[HandedOver], isolated: &[DeclaredIsolation]) {
        let mut stored = Vec::new();
        let mut split = Vec::new();

        for (target, into) in inputs.iter().enumerate() {
            let written = into
                .changed
                .iter()
                .filter(|loan| loans.loan(*loan).carries_borrows())
                .filter(|loan| {
                    into.behind_address.is_some() || into.stores_behind || into.is_lent && into.own.contains(*loan)
                })
                .map(|loan| (loan, self.borrows_around(loans, loan)))
                .collect::<Vec<_>>();

            if written.is_empty() {
                continue;
            }

            for (source, from) in inputs.iter().enumerate() {
                // An address keeps nothing borrowed in raw memory. What lies behind it can still get there.
                let source_loans = match &from.behind_address {
                    Some(behind) if into.behind_address.is_some() => behind,
                    _ => &from.passed_on,
                };

                let mut passed_on = loans.taken_in(source_loans, into.stores_named);

                // A condition about one of several borrows in an input doesn't say what happened to the others.
                if !from.holds_several
                    && isolated
                        .iter()
                        .any(|isolation| isolation.isolates_borrow(from.position, into.position))
                {
                    passed_on.to_mut().subtract(&from.own);
                }

                for loan in passed_on.iter() {
                    let mut held = DenseSet::empty(loans.len());

                    held.insert(loan);

                    let leads_to = (source == target).then(|| {
                        let mut leads_to = held.clone();

                        self.close_over_referents(loans, &mut leads_to);

                        leads_to
                    });

                    let is_split = from.several.contains(loan);

                    let same_borrow = |written: LoanId, around: &DenseSet<LoanId>| {
                        !is_split
                            && leads_to
                                .as_ref()
                                .is_some_and(|leads_to| leads_to.contains(written) || around.contains(loan))
                    };

                    // What takes in the borrow is also a part of what the borrows around it lead to.
                    let mut takes_in = DenseSet::empty(loans.len());

                    for (written, around) in &written {
                        if !same_borrow(*written, around)
                            && (into.behind_address.is_some() || !loans.is_too_weak(loan, *written))
                        {
                            takes_in.insert(*written);
                            takes_in.union_with(around);
                        }
                    }

                    let takes_in = written
                        .iter()
                        .map(|(written, _)| *written)
                        .filter(|written| takes_in.contains(*written));

                    for written in takes_in {
                        // The lent borrow itself can still get there.
                        if from.is_lent
                            && source != target
                            && into.is_closed(written)
                            && !(from.stores_lent && from.own.contains(loan))
                        {
                            continue;
                        }

                        let level = from.level(loan);

                        if into.behind_address.is_some() {
                            stored.push((written, loan, level));

                            continue;
                        }

                        self.note_unseen(loans, &held, written);

                        // A borrow can move within the value that it was already inside.
                        if source != target || !into.is_lent || !into.own.contains(written) {
                            self.note_kept_out(loans, &held, written);
                        }

                        // The caller knows only one borrow here, so it can't tell that one part of it got into another.
                        if is_split
                            && loans.takes_in_borrows(loan)
                            && leads_to.as_ref().is_some_and(|leads_to| leads_to.contains(written))
                            && let Some(unseen) = &mut self.unseen
                        {
                            unseen.circular.insert(loan);
                        }

                        if loans.is_outside(written) {
                            let takes_named = loans.loan(written).takes_named();

                            self.stored_outside.extend(&loans.taken_in(&held, takes_named));
                        }

                        // The callee may have stored a borrow of one part here and one of another part there. What it
                        // did with borrows that were already behind the same input is for the caller to see. A value that
                        // it can only move as a whole is in one place.
                        if !from.stays_whole(loan)
                            && (source != target || loans.loan(loan).is_made_by_body())
                            && (loans.rules.holds_several)(loans.loan(written).place().ty())
                        {
                            split.push(loan);
                        }

                        stored.push((written, loan, level));
                    }
                }
            }
        }

        for loan in split {
            self.split.insert(loan);
        }

        stored.sort_unstable();
        stored.dedup();

        for (target, loan, level) in stored {
            let mut held = Held::nothing(loans);

            if level != Level::Behind {
                held.own.insert(loan);
            }

            if level != Level::Value {
                held.inside.insert(loan);
            }

            self.hold_in_borrowed(loans, target, &held);
        }
    }
}
