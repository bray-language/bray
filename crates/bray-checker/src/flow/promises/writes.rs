//! What in a body could change storage outside a write set.

use std::cell::OnceCell;

use bray_diagnostics::DiagnosticExecutionProofFailure as Cause;
use bray_ir::{
    MirAsyncOperation, MirMemoryOperation, MirOperand, MirOperationId, MirOperationKind, MirPlace, MirProjection,
    MirProjectionKind, MirStorageId, MirTerminatorKind,
};
use bray_symbols::{BorrowKind, TypeData};

use super::model::{Breach, ChangedPlace, Excuse, OpenChange, PlaceStart, PromisedEffect};
use super::reach::terminator;
use super::scan::PromiseScan;
use crate::flow::dataflow::{BodyLocation, solve_forward};
use crate::flow::dense::DenseSet;
use crate::flow::loans::{
    Loan, LoanAnalysis, LoanId, LoanOrigin, LoanState, Loans, PlacedStep, ReplacedPlace, is_behind_reference,
    reference_depth,
};
use crate::flow::suspension::FrameCalls;
use crate::flow::terms::{changes, stops_the_body};
use crate::flow::writes::{Inclusion, WriteSet, changed_operands};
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
            frames: OnceCell::new(),
        };

        let effect = PromisedEffect::Writes(permitted.clone());

        for block in self.reached_blocks(&effect) {
            held.replay(&scan.analysis, unit, block, |location, state| {
                let mut add = |cause, excuse| {
                    found.push(Breach { location, effect: effect.clone(), cause, excuse });
                };

                let mut access = |storage, projections: &[MirProjection], effect| {
                    // Nothing changes a static in place, so reading one observes a constant.
                    if !changes(effect) {
                        return;
                    }

                    if self.is_shared_storage(storage) {
                        add(Cause::InputMutation, Excuse::Unreached);
                        return;
                    }

                    let by_loans = scan.changed_by_loans(location, state, storage, projections);

                    if !by_loans.as_ref().is_some_and(Vec::is_empty) {
                        let by_terms = vec![changed_behind(location, storage, projections)];

                        add(
                            Cause::InputMutation,
                            Excuse::InWrittenParts(vec![OpenChange { by_loans, by_terms }]),
                        );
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

/// Returns a place that the body itself changes, from the last reference on the way to it on.
fn changed_behind(at: BodyLocation, storage: MirStorageId, projections: &[MirProjection]) -> ChangedPlace {
    let reference = projections
        .iter()
        .rposition(|projection| *projection.kind() == MirProjectionKind::Dereference)
        .expect("a body can change its own storage");

    let (way, path) = projections.split_at(reference);

    let place = MirPlace::new(storage, way.iter().cloned(), path[0].source_type());

    ChangedPlace {
        at,
        from: PlaceStart::Value(MirOperand::Copy(place)),
        path: path[1..].into(),
        selected: Box::default(),
        reaches_further: false,
    }
}

/// Returns a place that the storage of an input or a static leads to, with the way from there. The way goes on with the
/// steps in `selected`, whose indices belong to a call, and then with those in `within`.
fn changed_in_storage(
    at: BodyLocation,
    storage: MirStorageId,
    way: &[MirProjection],
    selected: &[PlacedStep],
    within: &[MirProjection],
) -> ChangedPlace {
    let within = within.iter().cloned().map(PlacedStep::Part);

    ChangedPlace {
        at,
        from: PlaceStart::Storage(storage),
        path: way.into(),
        selected: selected.iter().cloned().chain(within).collect(),
        reaches_further: false,
    }
}

/// Returns the raw memory that a memory operation reaches through a pointer, with the way from there.
fn changed_in_memory(operation: MirOperationId, pointer: &MirOperand, within: &[MirProjection]) -> ChangedPlace {
    ChangedPlace {
        at: BodyLocation::Operation(operation),
        from: PlaceStart::Memory(pointer.clone()),
        path: within.into(),
        selected: Box::default(),
        reaches_further: false,
    }
}

/// The search for what a body changes outside one write set.
struct WriteScan<'scan> {
    scan: &'scan PromiseScan<'scan>,
    permitted: &'scan WriteSet,
    loans: &'scan Loans<'scan>,
    analysis: LoanAnalysis<'scan>,
    /// The places in the inputs that can get another value while the body runs.
    replaced: Vec<ReplacedPlace>,
    frames: OnceCell<FrameCalls<'scan>>,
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

        let unnamed = match kind {
            MirOperationKind::Memory(memory) => {
                if storage_effect(memory.kind()) == StorageEffect::None {
                    return None;
                }

                if memory.kind().runs_outside_code() {
                    return Some((Cause::Unproven, Excuse::Unreached));
                }

                self.unnamed_in_memory(id, memory, state)
            }
            _ if permitted.includes_outside(writes) == Inclusion::Nothing => {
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
                let mut unnamed = self.changed_statics(id).collect::<Vec<_>>();

                let changes_shared = |ty| writes.passes_shared_borrows() && (loans.rules.changes_shared)(ty);

                // What a default value gets are the arguments themselves, through borrows that nothing declares.
                let is_default = loans.rules.defaults.contains_key(&id);

                let mut changes_argument = false;
                let is_changing = |loan: &Loan| loan.kind() == BorrowKind::Mutable || changes_shared(loan.place().ty());

                writes.for_each_operand(kind, |operand, position| {
                    let (in_memory, by_terms) = match self.awaited_call(kind) {
                        Some(call) => self.changed_by_awaited(call),
                        None => self.changed_through(id, writes, operand, position),
                    }
                    .into_iter()
                    .partition::<Vec<_>, _>(|place| matches!(place.from, PlaceStart::Memory(_)));

                    // The loans don't tell which memory a raw pointer leads to.
                    if !in_memory.is_empty() {
                        unnamed.push(OpenChange { by_loans: None, by_terms: in_memory });
                    }

                    if !is_default && self.only_reads(writes, operand) {
                        return;
                    }

                    let mut given = DenseSet::empty(loans.len());

                    // A call whose declaration names parts of an input changes only those.
                    if !position
                        .is_some_and(|position| self.analysis.add_written_parts(state, id, position, &mut given))
                    {
                        self.analysis.add_operand_loans(state, operand, &mut given);
                    }

                    if is_default {
                        let mut held = DenseSet::empty(loans.len());

                        for argument in given.iter().collect::<Vec<_>>() {
                            state.referent_loans(loans, argument, &mut held);
                            given.union_with(&held);
                        }
                    }

                    let by_loans = self.changed_through_loans(state, &given, &[], true, is_changing);

                    if !by_loans.as_ref().is_some_and(Vec::is_empty) {
                        changes_argument = true;
                        unnamed.push(OpenChange { by_loans, by_terms });
                    }
                });

                if is_default && changes_argument {
                    return Some((Cause::InputMutation, Excuse::Unreached));
                }

                unnamed
            }
        };

        // The loans don't tell which memory a raw pointer leads to.
        let excuse = if unnamed.is_empty() {
            Excuse::InWriteSet
        } else {
            Excuse::InWrittenParts(unnamed)
        };

        Some((Cause::InputMutation, excuse))
    }

    /// Whether code with a write set only looks at what an operand leads to. Nothing changes behind a shared borrow,
    /// whatever lies there.
    fn only_reads(&self, writes: &WriteSet, operand: &MirOperand) -> bool {
        let changes_shared = |ty| writes.passes_shared_borrows() && (self.loans.rules.changes_shared)(ty);

        self.loans.given_type(self.scan.unit, operand).is_some_and(|ty| {
            matches!(
                self.loans.values().type_data(ty),
                TypeData::Borrow { kind: BorrowKind::Shared, target } if !changes_shared(*target)
            )
        })
    }

    /// Returns the operation that made the frame which an operation starts to await, when only that operation can have
    /// made it.
    fn awaited_call(&self, kind: &MirOperationKind) -> Option<MirOperationId> {
        let MirOperationKind::Async(MirAsyncOperation::ComposeAwaitedFrame { frame, .. }) = kind else {
            return None;
        };

        self.frames
            .get_or_init(|| FrameCalls::new(self.scan.unit))
            .of(frame)
            .map(|(call, _)| call)
    }

    /// Returns the places that an awaited call changes through its arguments.
    fn changed_by_awaited(&self, call: MirOperationId) -> Vec<ChangedPlace> {
        let kind = self.scan.unit.operation(call).expect("a frame is made by its body").kind();

        let writes = self.loans.rules.call_writes(kind);

        let mut changed = Vec::new();

        writes.for_each_operand(kind, |operand, position| {
            changed.extend(self.changed_through(call, &writes, operand, position));
        });

        changed
    }

    /// Returns the places that a call changes through an operand: the parts that its declaration names when it names
    /// some, and otherwise all that the operand leads to. What raw pointers in the operand lead to counts on its own.
    fn changed_through(
        &self,
        call: MirOperationId,
        writes: &WriteSet,
        operand: &MirOperand,
        position: Option<u32>,
    ) -> Vec<ChangedPlace> {
        let at = BodyLocation::Operation(call);

        let parts = self
            .loans
            .rules
            .call_parts
            .iter()
            .find(|(operation, _)| *operation == call)
            .map_or(&[][..], |(_, parts)| parts);

        // Code without a declared write set can change all the memory that it can find.
        let has_pointers = writes.is_listed()
            && self
                .loans
                .given_type(self.scan.unit, operand)
                .is_some_and(|ty| (self.loans.rules.leads_to_pointers)(ty));

        let starts = [
            (!self.only_reads(writes, operand)).then(|| PlaceStart::Value(operand.clone())),
            has_pointers.then(|| PlaceStart::Memory(operand.clone())),
        ];

        let mut named = parts.iter().filter(|part| Some(part.position) == position).peekable();

        let ways = if named.peek().is_none() {
            vec![(&[][..], &[][..])]
        } else {
            named
                .filter(|part| part.written)
                .map(|part| (&*part.path.way, &*part.path.selected))
                .collect()
        };

        starts
            .into_iter()
            .flatten()
            .flat_map(|from| {
                ways.iter().map(move |(way, selected)| ChangedPlace {
                    at,
                    from: from.clone(),
                    path: (*way).into(),
                    selected: (*selected).into(),
                    reaches_further: true,
                })
            })
            .collect()
    }

    /// Returns the places that a memory operation changes through borrows and that the loans don't show in the write set.
    fn unnamed_in_memory(&self, id: MirOperationId, memory: &MirMemoryOperation, state: &LoanState) -> Vec<OpenChange> {
        changed_operands(memory)
            .flat_map(|(operand, ty)| {
                let mut given = DenseSet::empty(self.loans.len());

                self.analysis.add_operand_loans(state, operand, &mut given);

                let TypeData::Borrow { kind, .. } = self.loans.values().type_data(ty) else {
                    let mut changed = self.unnamed_behind_pointer(id, operand, &given);

                    if self.loans.is_raw_pointer(ty) {
                        changed.push(OpenChange {
                            by_loans: None,
                            by_terms: vec![changed_in_memory(id, operand, &[])],
                        });
                    }

                    return changed;
                };

                let reaches_further = *kind == BorrowKind::Mutable;

                // An atomic operation changes what a shared borrow leads to.
                let by_loans = self.changed_through_loans(state, &given, &[], reaches_further, |loan| {
                    !reaches_further || loan.kind() == BorrowKind::Mutable
                });

                let is_open = !by_loans.as_ref().is_some_and(Vec::is_empty);

                is_open
                    .then(|| OpenChange {
                        by_loans,
                        by_terms: vec![ChangedPlace {
                            at: BodyLocation::Operation(id),
                            from: PlaceStart::Value(operand.clone()),
                            path: Box::default(),
                            selected: Box::default(),
                            reaches_further,
                        }],
                    })
                    .into_iter()
                    .collect()
            })
            .collect()
    }

    /// Returns what a memory operation changes through a raw pointer that the body made from elements that it borrowed. Raw
    /// memory says nothing about a pointer that was made from more, because trusted code can move it.
    fn unnamed_behind_pointer(
        &self,
        id: MirOperationId,
        pointer: &MirOperand,
        given: &DenseSet<LoanId>,
    ) -> Vec<OpenChange> {
        let elements = given
            .iter()
            .filter_map(|id| {
                let loan = self.loans.loan(id);
                let place = loan.place();

                let LoanOrigin::Borrow(borrow) = loan.origin() else {
                    return None;
                };

                self.loans.writes_beside(place).then(|| {
                    changed_in_storage(
                        BodyLocation::Operation(borrow),
                        place.storage(),
                        place.projections(),
                        self.loans.selected_by_call(id),
                        &[],
                    )
                })
            })
            .collect::<Vec<_>>();

        if elements.is_empty() {
            return Vec::new();
        }

        vec![OpenChange {
            by_loans: Some(elements),
            by_terms: vec![ChangedPlace {
                at: BodyLocation::Operation(id),
                from: PlaceStart::Value(pointer.clone()),
                path: Box::default(),
                selected: Box::default(),
                reaches_further: false,
            }],
        }]
    }

    /// Returns the places that a change of a place behind a reference changes, by the loans, without those that the write
    /// set has for sure. The write set has the others when they lie in the elements that it names. Returns nothing when
    /// the loans show something else, or don't tell.
    fn changed_by_loans(
        &self,
        location: BodyLocation,
        state: &LoanState,
        storage: MirStorageId,
        projections: &[MirProjection],
    ) -> Option<Vec<ChangedPlace>> {
        let loans = self.loans;

        let (storage, projections) = self.scan.facts.move_paths().named(storage, projections);

        if !is_behind_reference(&projections) {
            return Some(Vec::new());
        }

        let named = loans.named_part(&self.replaced, storage, &projections);

        if let Some(part) = named
            && (part.is_original || !part.is_written)
        {
            return match part.is_written {
                true => Some(Vec::new()),
                false => part.is_original.then(|| {
                    vec![changed_in_storage(
                        location,
                        storage,
                        &projections,
                        &[],
                        &[],
                    )]
                }),
            };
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

            return self
                .changed_through_loans(state, &held, &[], true, is_mutable)
                .filter(|changed| changed.iter().all(|place| matches!(place.from, PlaceStart::Memory(_))));
        }

        // The change reaches what the reference itself borrows, not what that storage leads to.
        let held = state.reference_loans(loans, storage, &projections);

        let reference = projections
            .iter()
            .rposition(|projection| *projection.kind() == MirProjectionKind::Dereference)
            .expect("the place lies behind a reference");

        self.changed_through_loans(state, &held, &projections[reference + 1..], false, is_mutable)
    }

    /// Returns the places that code changes through the loans in `held` that `follows` accepts, as `changed_by_loans`
    /// does. The code changes the part at `within` in what each of them borrows. It can also change what the borrowed
    /// storage leads to when it `reaches_further`.
    fn changed_through_loans(
        &self,
        state: &LoanState,
        held: &DenseSet<LoanId>,
        within: &[MirProjection],
        reaches_further: bool,
        follows: impl Fn(&Loan) -> bool,
    ) -> Option<Vec<ChangedPlace>> {
        let mut changed = Vec::new();
        let loans = self.loans;
        let mut seen = DenseSet::empty(loans.len());
        let mut behind = DenseSet::empty(loans.len());
        let mut pending = held.iter().collect::<Vec<_>>();

        while let Some(id) = pending.pop() {
            let loan = loans.loan(id);

            if seen.contains(id) {
                continue;
            }

            if let Some((raw, borrow, memory)) = loans.raw_borrow(id) {
                seen.insert(id);

                if follows(&raw) {
                    changed.push(changed_in_memory(borrow, &memory.operands()[1], within));
                }

                continue;
            }

            if !follows(loan) {
                continue;
            }

            seen.insert(id);

            let place = loan.place();

            let named = if loan.is_made_by_body() {
                loans.named_part(&self.replaced, place.storage(), place.projections())
            } else {
                None
            };

            let permitted = match named {
                Some(part) if part.is_written => Inclusion::Everything,
                Some(part) if part.is_original => Inclusion::SomeElements,
                Some(_) => Inclusion::Nothing,
                None if !loans.is_outside(id) => Inclusion::Everything,
                None => self.permits_loan(id),
            };

            match (permitted, loan.origin()) {
                (Inclusion::Everything, _) => {}
                // The indices on the way to what the body borrowed have the values from there.
                (Inclusion::SomeElements, LoanOrigin::Borrow(borrow)) => changed.push(changed_in_storage(
                    BodyLocation::Operation(borrow),
                    place.storage(),
                    place.projections(),
                    loans.selected_by_call(id),
                    within,
                )),
                _ => return None,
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

        Some(changed)
    }

    /// Returns the elements of statics that a call changes, when the write set has only some elements there.
    fn changed_statics(&self, call: MirOperationId) -> impl Iterator<Item = OpenChange> {
        let changed = self.loans.rules.changed_statics.iter().filter(move |(id, _)| *id == call);

        changed.flat_map(|(_, statics)| statics).map(move |named| OpenChange {
            by_loans: None,
            by_terms: vec![changed_in_storage(
                BodyLocation::Operation(call),
                named.storage,
                &named.path.way,
                &named.path.selected,
                &[],
            )],
        })
    }

    /// Returns whether the write set has what a loan borrows outside the body.
    fn permits_loan(&self, id: LoanId) -> Inclusion {
        let loan = self.loans.loan(id);

        let whole = |is_included| {
            if is_included {
                Inclusion::Everything
            } else {
                Inclusion::Nothing
            }
        };

        match loan.origin() {
            // A declaration that names parts of an input lets the body change only those.
            LoanOrigin::Lent(position) | LoanOrigin::Contents(position) | LoanOrigin::Pointer(position) => {
                whole(self.loans.changes_part(id).unwrap_or_else(|| self.permitted.includes(position)))
            }
            LoanOrigin::Outside { .. } => whole(self.permitted.includes_external()),
            LoanOrigin::Borrow(_) | LoanOrigin::Default(_) | LoanOrigin::Static => {
                let place = loan.place();

                self.scan
                    .unit
                    .storage(place.storage())
                    .and_then(|storage| storage.kind().static_reference())
                    .map_or(Inclusion::Nothing, |reference| {
                        self.permitted.includes_static(reference, place.projections())
                    })
            }
        }
    }
}
