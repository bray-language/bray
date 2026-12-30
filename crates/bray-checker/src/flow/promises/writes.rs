//! What in a body could change storage outside a write set.

use bray_diagnostics::DiagnosticExecutionProofFailure as Cause;
use bray_ir::{MirMemoryOperation, MirOperationId, MirOperationKind, MirProjection, MirStorageId, MirTerminatorKind};
use bray_symbols::{BorrowKind, TypeData};

use super::model::{Breach, Excuse, PromisedEffect};
use super::reach::terminator;
use super::scan::PromiseScan;
use crate::flow::dataflow::{BodyLocation, solve_forward};
use crate::flow::dense::DenseSet;
use crate::flow::loans::{
    Loan, LoanAnalysis, LoanId, LoanOrigin, LoanState, Loans, is_behind_reference, reference_depth,
};
use crate::flow::terms::{changes, stops_the_body};
use crate::flow::writes::{WriteSet, changed_operands};
use crate::memory::execution::{StorageEffect, storage_effect};

impl PromiseScan<'_> {
    /// Finds what could change storage outside a write set.
    pub(super) fn writes(&self, permitted: &WriteSet, found: &mut Vec<Breach>) {
        let Self { unit, facts, .. } = *self;
        let loans = &self.loans.loans;

        let precise = loans.for_writes(facts).map(|loans| {
            let held = solve_forward(unit, facts, &LoanAnalysis::new(unit, facts, &loans));

            (loans, held)
        });

        let (loans, held) = match &precise {
            Some((loans, held)) => (loans, held),
            None => (loans, &self.loans.held),
        };

        let scan = WriteScan {
            scan: self,
            permitted,
            loans,
            analysis: LoanAnalysis::new(unit, facts, loans),
            replaced: loans.replaced_inputs(facts),
        };

        let effect = PromisedEffect::Writes(permitted.clone());

        for block in self.reached_blocks(&effect) {
            held.replay(&scan.analysis, unit, block, |location, state| {
                let mut add = |cause, excuse| {
                    found.push(Breach { location, effect: effect.clone(), cause, excuse });
                };

                let mut access = |storage, projections: &[MirProjection], effect| {
                    // Nothing changes a static in place, so reading one observes a constant.
                    if changes(effect)
                        && (self.is_shared_storage(storage) || !scan.permits_change(state, storage, projections))
                    {
                        add(Cause::InputMutation, Excuse::Unreached);
                    }
                };

                match location {
                    BodyLocation::Operation(id) => {
                        let kind = unit.operation(id).expect("a block lists operations of its body").kind();

                        // The cleanup plan says which of the candidates end a value.
                        if matches!(kind, MirOperationKind::Cleanup { .. }) {
                            return;
                        }

                        kind.for_each_place_effect(&mut access);

                        if let Some((cause, excuse)) = scan.changes_beyond(id, kind, state) {
                            add(cause, excuse);
                        }
                    }
                    BodyLocation::Terminator(block) => {
                        let kind = terminator(unit, block);

                        kind.for_each_place_effect(&mut access);
                        kind.for_each_successor_edge(|successor| successor.for_each_place_effect(&mut access));

                        // Other tasks run during a suspension. What the awaited code can change follows from the
                        // operations that give it storage.
                        let is_covered = matches!(kind, MirTerminatorKind::Suspend { .. })
                            && permitted.includes_everything_outside();

                        if stops_the_body(kind) && !is_covered {
                            add(Cause::MissingEvidence, Excuse::Unreached);
                        }
                    }
                }
            });
        }
    }
}

/// The search for what a body changes outside one write set.
struct WriteScan<'scan> {
    scan: &'scan PromiseScan<'scan>,
    permitted: &'scan WriteSet,
    loans: &'scan Loans<'scan>,
    analysis: LoanAnalysis<'scan>,
    /// The places in the inputs that can get another value while the body runs.
    replaced: Vec<(MirStorageId, Vec<MirProjection>)>,
}

impl WriteScan<'_> {
    /// Returns how the code that an operation runs could change storage outside the write set.
    fn changes_beyond(
        &self,
        id: MirOperationId,
        kind: &MirOperationKind,
        state: &LoanState,
    ) -> Option<(Cause, Excuse)> {
        let Self { scan, permitted, loans, .. } = *self;
        let writes = scan.terms.other_code(id);

        if writes.is_nothing() {
            return None;
        }

        let is_permitted = match kind {
            MirOperationKind::Memory(memory) => {
                if storage_effect(memory.kind()) == StorageEffect::None {
                    return None;
                }

                if memory.kind().runs_outside_code() {
                    return Some((Cause::Unproven, Excuse::Unreached));
                }

                self.permits_memory(memory, state)
            }
            _ if !permitted.includes_outside(writes) => {
                let (_, excuse) = scan.operation(id, kind, &PromisedEffect::Writes(permitted.clone()))?;

                // Code with a clause of its own names what it changes.
                let cause = if writes.is_unlimited() {
                    Cause::MissingEvidence
                } else {
                    Cause::InputMutation
                };

                return Some((cause, excuse));
            }
            _ => {
                let mut given = DenseSet::empty(loans.len());

                let changes_shared = |ty| writes.passes_shared_borrows() && (loans.rules.changes_shared)(ty);

                // What a default value gets are the arguments themselves, through borrows that nothing declares.
                let is_default = loans.rules.defaults.contains_key(&id);

                writes.for_each_operand(kind, |operand, position| {
                    // Nothing changes behind a shared borrow, whatever lies there.
                    let only_reads = !is_default
                        && loans.given_type(scan.unit, operand).is_some_and(|ty| {
                            matches!(
                                loans.values().type_data(ty),
                                TypeData::Borrow { kind: BorrowKind::Shared, target } if !changes_shared(*target)
                            )
                        });

                    if only_reads
                        || position
                            .is_some_and(|position| loans.changes_named_parts_of_value(&self.replaced, id, position))
                    {
                        return;
                    }

                    // A call whose declaration names parts of an input changes only those.
                    if !position
                        .is_some_and(|position| self.analysis.add_written_parts(state, id, position, &mut given))
                    {
                        self.analysis.add_operand_loans(state, operand, &mut given);
                    }
                });

                if is_default {
                    let mut held = DenseSet::empty(loans.len());

                    for argument in given.iter().collect::<Vec<_>>() {
                        state.referent_loans(loans, argument, &mut held);
                        given.union_with(&held);
                    }
                }

                self.permits_through(state, &given, true, |loan| {
                    loan.kind() == BorrowKind::Mutable || changes_shared(loan.place().ty())
                })
            }
        };

        // The loans don't tell which memory a raw pointer leads to.
        let excuse = if is_permitted {
            Excuse::InWriteSet
        } else {
            Excuse::Unreached
        };

        Some((Cause::InputMutation, excuse))
    }

    /// Whether the write set has everything that a memory operation changes.
    fn permits_memory(&self, memory: &MirMemoryOperation, state: &LoanState) -> bool {
        changed_operands(memory).all(|(operand, ty)| {
            let TypeData::Borrow { kind, .. } = self.loans.values().type_data(ty) else {
                return true;
            };

            let mut given = DenseSet::empty(self.loans.len());

            self.analysis.add_operand_loans(state, operand, &mut given);

            match kind {
                BorrowKind::Mutable => {
                    self.permits_through(state, &given, true, |loan| loan.kind() == BorrowKind::Mutable)
                }
                // An atomic operation changes what a shared borrow leads to.
                BorrowKind::Shared => self.permits_through(state, &given, false, |_| true),
            }
        })
    }

    /// Whether the write set has the storage that a change of a place changes, when it lies behind a reference.
    fn permits_change(&self, state: &LoanState, storage: MirStorageId, projections: &[MirProjection]) -> bool {
        let loans = self.loans;

        let (storage, projections) = self.scan.facts.move_paths().named(storage, projections);

        if !is_behind_reference(&projections) {
            return true;
        }

        let named = loans.named_part(&self.replaced, storage, &projections);

        if let Some(part) = named
            && (part.is_original || !part.is_written)
        {
            return part.is_written;
        }

        let is_mutable = |loan: &Loan| loan.kind() == BorrowKind::Mutable;

        if reference_depth(&projections) > 1 {
            let mut held = DenseSet::empty(loans.len());

            state.add_storage_loans(loans, storage, &mut held);

            if named.is_some() {
                for loan in held
                    .iter()
                    .filter(|loan| loans.came_in_with(*loan, storage))
                    .collect::<Vec<_>>()
                {
                    held.remove(loan);
                }
            }

            return self.permits_through(state, &held, true, is_mutable);
        }

        // The change reaches what the reference itself borrows, not what that storage leads to.
        let held = state.reference_loans(loans, storage, &projections);

        self.permits_through(state, &held, false, is_mutable)
    }

    /// Whether the write set has what code changes through the loans in `held` that `follows` accepts. The code can also
    /// change what the borrowed storage leads to when it `reaches_further`.
    fn permits_through(
        &self,
        state: &LoanState,
        held: &DenseSet<LoanId>,
        reaches_further: bool,
        follows: impl Fn(&Loan) -> bool,
    ) -> bool {
        let loans = self.loans;
        let mut seen = DenseSet::empty(loans.len());
        let mut behind = DenseSet::empty(loans.len());
        let mut pending = held.iter().collect::<Vec<_>>();

        while let Some(id) = pending.pop() {
            let loan = loans.loan(id);

            if seen.contains(id) || !follows(loan) {
                continue;
            }

            seen.insert(id);

            let place = loan.place();

            let named = if loan.is_made_by_body() {
                loans.named_part(&self.replaced, place.storage(), place.projections())
            } else {
                None
            };

            let is_permitted =
                named.map_or_else(|| !loans.is_outside(id) || self.permits_loan(id), |part| part.is_written);

            if !is_permitted {
                return false;
            }

            let leads_on =
                named.map_or_else(|| !loans.is_outside(id) && loan.is_behind_reference(), |part| !part.is_original);

            // The declaration names this place, and nothing lies behind it.
            if named.is_some() && !loans.leads_further(place) || !reaches_further && !leads_on {
                continue;
            }

            state.referent_loans(loans, id, &mut behind);

            // An entry for a part of an input has everything that the input leads to from there. In a value of its own, the
            // body can also have put borrows from other parts there.
            let has_rest = (named.is_some() || loans.changes_part(id) == Some(true))
                && !loans.names_parts_of_value(place.storage());

            pending.extend(
                behind
                    .iter()
                    .filter(|behind| !has_rest || !loans.came_in_with(*behind, place.storage())),
            );
        }

        true
    }

    /// Whether the write set has everything outside the body that a loan borrows.
    fn permits_loan(&self, id: LoanId) -> bool {
        let loan = self.loans.loan(id);

        match loan.origin() {
            // A declaration that names parts of an input lets the body change only those.
            LoanOrigin::Lent(position) | LoanOrigin::Contents(position) | LoanOrigin::Pointer(position) => {
                self.loans.changes_part(id).unwrap_or_else(|| self.permitted.includes(position))
            }
            LoanOrigin::Outside { .. } => self.permitted.includes_external(),
            LoanOrigin::Borrow(_) | LoanOrigin::Default(_) | LoanOrigin::Static => {
                let place = loan.place();

                self.scan
                    .unit
                    .storage(place.storage())
                    .and_then(|storage| storage.kind().static_reference())
                    .is_some_and(|reference| self.permitted.includes_static(reference, place.projections()))
            }
        }
    }
}
