use bray_bound_tree::CheckedMemoryOperationKind;
use bray_ir::{
    ConversionTarget, MirAsyncOperation, MirBlockId, MirCall, MirCallTarget, MirFrameComposition, MirMemoryOperation,
    MirOperand, MirOperation, MirOperationId, MirOperationKind, MirPlace, MirPlaceEffect, MirProjection,
    MirProjectionKind, MirStorageId, MirSuccessor, MirTerminatorKind, MirUnit,
};
use bray_symbols::{ExecutionProperty, TypeData, TypeId};

use super::super::dataflow::ForwardAnalysis;
use super::super::dense::DenseSet;
use super::super::facts::BodyFacts;
use super::super::paths::MovePaths;
use super::super::writes::WriteSet;
use super::declared::{ClosedStorage, InputBorrows, StoredBorrows};
use super::handed::HandedInput;
use super::held::{Held, HeldValue};
use super::model::LoanId;
use super::parts::PartsLeadOn;
use super::places::Loans;
use super::rows::built_parts;
use super::state::{LoanState, UnseenStores, is_behind_reference, reference_depth};

/// Tracks which storage and values may hold each loan.
#[derive(Clone, Copy)]
pub struct LoanAnalysis<'body> {
    pub(super) unit: &'body MirUnit,
    paths: &'body MovePaths,
    pub(super) loans: &'body Loans<'body>,
}

impl<'body> LoanAnalysis<'body> {
    /// Prepares the analysis of one body.
    pub const fn new(unit: &'body MirUnit, facts: &'body BodyFacts, loans: &'body Loans<'body>) -> Self {
        Self { unit, paths: facts.move_paths(), loans }
    }

    /// Returns the loans that the analysis follows.
    pub(in crate::flow) const fn loans(&self) -> &'body Loans<'body> {
        self.loans
    }

    pub(super) fn nothing(&self) -> Held {
        Held::nothing(self.loans)
    }

    /// Returns the loans that a copy of a place may hold.
    pub(super) fn copy(&self, state: &LoanState, storage: MirStorageId, projections: &[MirProjection]) -> HeldValue {
        let Some(dereference) =
            (projections.iter()).position(|projection| matches!(projection.kind(), MirProjectionKind::Dereference))
        else {
            return state.place(self.loans, storage, projections);
        };

        let mut copied = self.copy_behind(
            state,
            storage,
            &state.reference(self.loans, storage, projections),
            &projections[dereference..],
        );

        let unnamed = self.loans.unnamed_at(storage, projections);

        copied.change_sets(&mut |held| {
            self.loans.narrow_to_reference(storage, projections, held);
            self.loans.take_from(storage, projections, None, held);

            if self.loans.parts_lead_on == PartsLeadOn::Everywhere {
                self.loans.narrow_to_part(storage, projections, held);
            }

            if let Some(unnamed) = unnamed {
                held.insert(unnamed);
            }
        });

        copied
    }

    /// Returns the loans that a copy of a place behind a reference in `storage` may hold. `held` is what the reference
    /// holds, and `projections` start at the dereference.
    fn copy_behind(
        &self,
        state: &LoanState,
        storage: MirStorageId,
        held: &Held,
        projections: &[MirProjection],
    ) -> HeldValue {
        self.copy_from_borrowed(state, held, projections).unwrap_or_else(|| {
            let mut reached = state.reached_through(self.loans, held);

            self.loans.add_unnamed_behind(storage, &held.own, &mut reached);

            Held::anywhere(reached).into()
        })
    }

    /// Returns the loans that a copy of a place behind a reference may hold, when the reference can lead only to places
    /// that the body borrowed itself. `held` is what the reference holds, and `projections` start at the
    /// dereference. A value that the body reads there holds only what the borrowed place holds, not the borrow of it.
    fn copy_from_borrowed(&self, state: &LoanState, held: &Held, projections: &[MirProjection]) -> Option<HeldValue> {
        let (dereference, rest) = projections.split_first().expect("the projections start at a dereference");

        // A reference that holds no loan of the body may lead anywhere.
        held.own.iter().next()?;

        if state.leads_elsewhere(self.loans, held) {
            return None;
        }

        let mut copied = HeldValue::nothing(self.loans);

        for id in held.own.iter() {
            let loan = self.loans.loan(id);

            // A borrow of a place behind another reference can outlive what that reference leads to now.
            if loan.is_behind_reference() || self.loans.leaves_out_pointer(id) {
                return None;
            }

            let held = if loan.place().ty() != dereference.result_type() {
                // The place can also lie around parts that the declaration of the body doesn't name.
                if !self.loans.unnamed.is_empty() {
                    return None;
                }

                // The reference leads to a part of the place or to what lies behind it. In both cases, what lies behind
                // the value there also lies behind what the place holds.
                let around = state.borrowed(self.loans, id);
                let inside = state.reached_through(self.loans, &around);

                let mut own = around.own;

                own.union_with(&inside);

                Some(Held { own, inside })
            } else {
                // The reference may lead to any element of an array that the body borrowed one of.
                self.loans.first_element(id).map(|_| state.borrowed(self.loans, id))
            };

            if let Some(held) = held {
                let dereference = rest
                    .iter()
                    .position(|projection| matches!(projection.kind(), MirProjectionKind::Dereference));

                copied.add(&match dereference {
                    Some(dereference) => self.copy_behind(state, loan.place().storage(), &held, &rest[dereference..]),
                    None => held.into(),
                });

                continue;
            }

            let place = [loan.place().projections(), rest].concat();

            let (storage, place) = self.paths.named(loan.place().storage(), &place);

            copied.add(&self.copy(state, storage, &place));
        }

        Some(copied)
    }

    /// Returns the loans that an operand's value may hold.
    pub(super) fn operand_value(&self, state: &LoanState, operand: &MirOperand) -> HeldValue {
        let mut value = match operand {
            MirOperand::Value(value) => self
                .loans
                .rows
                .value(*value)
                .map_or_else(|| HeldValue::nothing(self.loans), |row| state.value(self.loans, row)),
            // A value that can't contain a borrow leaves the borrows around it behind.
            MirOperand::Copy(place) | MirOperand::Move(place)
                if self.loans.can_hold(place.storage(), place.projections()) =>
            {
                let (storage, projections) = self.paths.named(place.storage(), place.projections());

                self.copy(state, storage, &projections)
            }
            MirOperand::Copy(_)
            | MirOperand::Move(_)
            | MirOperand::Constant { .. }
            | MirOperand::ConstantTerm { .. }
            | MirOperand::Immediate { .. } => HeldValue::nothing(self.loans),
        };

        if !self.loans.unnamed.is_empty()
            && let Some(ty) = self.loans.given_type(self.unit, operand)
        {
            value.change_sets(&mut |held| self.loans.leave_out_unchanged(ty, held));
        }

        value
    }

    /// Adds the loans an operand's value may hold.
    pub(super) fn add_operand(&self, state: &LoanState, operand: &MirOperand, into: &mut Held) {
        into.add(&self.operand_value(state, operand).flat());
    }

    /// Returns the loans that the value of an operand may hold itself.
    pub(in crate::flow) fn operand(&self, state: &LoanState, operand: &MirOperand) -> DenseSet<LoanId> {
        let mut held = self.nothing();

        self.add_operand(state, operand, &mut held);

        held.own
    }

    /// Returns the loans that the references in an operand may lead to, as far as the operand itself tells.
    pub(in crate::flow) fn behind_operand(&self, state: &LoanState, operand: &MirOperand) -> DenseSet<LoanId> {
        self.operand_value(state, operand).flat().inside
    }

    /// Returns the loans that code may reach through the references in an operand, without those of the operand itself.
    pub(in crate::flow) fn reached_through_operand(&self, state: &LoanState, operand: &MirOperand) -> DenseSet<LoanId> {
        self.reached_through_value(state, operand, &self.operand_value(state, operand).flat())
    }

    /// Returns the loans that code may reach through the references in an operand that holds `held`. A borrow of a value
    /// that can't hold a borrow leads to none, also when the value lies in one that holds borrows.
    pub(super) fn reached_through_value(
        &self,
        state: &LoanState,
        operand: &MirOperand,
        held: &Held,
    ) -> DenseSet<LoanId> {
        if self.leads_further(operand) {
            state.reached_through(self.loans, held)
        } else {
            self.nothing().own
        }
    }

    /// Returns whether the references in an operand can lead to a borrow. A constant holds none of the body.
    pub(super) fn leads_further(&self, operand: &MirOperand) -> bool {
        if matches!(
            operand,
            MirOperand::Constant { .. } | MirOperand::ConstantTerm { .. } | MirOperand::Immediate { .. }
        ) {
            return false;
        }

        let ty = self
            .loans
            .given_type(self.unit, operand)
            .expect("an operand belongs to its body");

        !matches!(self.loans.values.type_data(ty), TypeData::Borrow { target, .. } if !self.loans.carries_borrows(*target))
    }

    /// Returns the loans that code may reach when it gets the value in a place.
    pub(in crate::flow) fn reached_from_place(
        &self,
        state: &LoanState,
        storage: MirStorageId,
        projections: &[MirProjection],
    ) -> DenseSet<LoanId> {
        if !self.loans.can_hold(storage, projections) {
            return self.nothing().own;
        }

        let (storage, projections) = self.paths.named(storage, projections);

        self.held_in(state, storage, &projections)
    }

    /// Returns the loans that a place holds and what they lead to.
    fn held_in(&self, state: &LoanState, storage: MirStorageId, projections: &[MirProjection]) -> DenseSet<LoanId> {
        let held = self.copy(state, storage, projections).flat();
        let mut reached = state.reached_through(self.loans, &held);

        reached.union_with(&held.own);

        reached
    }

    /// Returns the loans that an operation itself may store in storage of a caller or of the program.
    pub(in crate::flow) fn stores_outside(
        &self,
        state: &LoanState,
        id: MirOperationId,
        operation: &MirOperation,
    ) -> DenseSet<LoanId> {
        let mut state = state.with_nothing_outside(self.loans);

        self.apply_operation(&mut state, id, operation);

        state.stored_outside().to_dense()
    }

    /// Returns the borrows that an operation stores in storage that they reach themselves, or where the callers of the
    /// body can't see it.
    pub(in crate::flow) fn unseen_stores(
        &self,
        state: &LoanState,
        id: MirOperationId,
        operation: &MirOperation,
    ) -> UnseenStores {
        let mut state = state.with_nothing_unseen(self.loans);

        self.apply_operation(&mut state, id, operation);

        state.into_unseen()
    }

    /// Returns the state after an operation.
    pub(in crate::flow) fn after(&self, state: &LoanState, id: MirOperationId, operation: &MirOperation) -> LoanState {
        let mut state = state.clone();

        self.apply_operation(&mut state, id, operation);

        state
    }

    /// Adds the loans that an operand may hold.
    pub(in crate::flow) fn add_operand_loans(
        &self,
        state: &LoanState,
        operand: &MirOperand,
        into: &mut DenseSet<LoanId>,
    ) {
        let mut held = self.nothing();

        self.add_operand(state, operand, &mut held);

        into.union_with(&held.own);
        into.union_with(&held.inside);
    }

    /// Adds the loans through which code that gets an operand may write, as `Held::add_written` does.
    pub(in crate::flow) fn add_written_loans(
        &self,
        state: &LoanState,
        operand: &MirOperand,
        passes_shared: bool,
        into: &mut DenseSet<LoanId>,
    ) {
        let mut held = self.nothing();

        self.add_operand(state, operand, &mut held);

        held.add_written(self.loans, self.unit.operand_type(operand), passes_shared, into);
    }

    /// Adds the loans that the operands of an operation may hold.
    pub(in crate::flow) fn add_operation_loans(
        &self,
        state: &LoanState,
        operation: &MirOperationKind,
        into: &mut DenseSet<LoanId>,
    ) {
        let held = self.operands(state, operation);

        into.union_with(&held.own);
        into.union_with(&held.inside);
    }

    /// Returns the loans that the operands of an operation may hold.
    fn operands(&self, state: &LoanState, operation: &MirOperationKind) -> Held {
        let mut held = self.nothing();

        operation.for_each_operand(|operand| self.add_operand(state, operand, &mut held));

        // The result that a parent takes over holds what the child got.
        if let MirOperationKind::Async(MirAsyncOperation::CommitAwaitedCompletion {
            completion: Some(storage), ..
        }) = operation
        {
            held.add(&state.storage(self.loans, *storage));
        }

        held
    }

    /// Returns the loans that the result of an operation that only moves or combines values may hold.
    fn combined(&self, state: &LoanState, operation: &MirOperationKind) -> HeldValue {
        match operation {
            MirOperationKind::Store { value, .. } => return self.operand_value(state, value),
            MirOperationKind::Convert { operand, conversion } if *conversion.target() == ConversionTarget::Identity => {
                return self.operand_value(state, operand);
            }
            _ => {}
        }

        let Some(parts) = built_parts(operation) else {
            return self.operands(state, operation).into();
        };

        HeldValue {
            anywhere: self.nothing(),
            parts: parts
                .into_iter()
                .map(|(part, operand)| (part, self.operand_value(state, operand)))
                .collect(),
        }
    }

    /// Returns the loans that a new borrow of a place may hold.
    pub(super) fn borrow(&self, state: &LoanState, place: &MirPlace, created: Option<LoanId>) -> Held {
        let (storage, projections) = self.paths.named(place.storage(), place.projections());

        let mut held = self.nothing();

        // A borrow of a place behind a reference lasts no longer than that reference. What another borrowed place holds
        // stays in that place, where the new borrow leads to it.
        if let Some(reference) = self.loans.last_shared_reference(&projections) {
            // A shared reference is copied freely, so nothing on the way to it limits what lies behind it.
            let (before, after) = projections.split_at(reference);

            held = self.copy(state, storage, before).flat();

            if reference_depth(after) > 1 {
                held.add(&Held::anywhere(state.reached_through(self.loans, &held)));
            }
        } else if is_behind_reference(&projections) {
            held = state.reference(self.loans, storage, &projections);

            if reference_depth(&projections) > 1 {
                held.add(&Held::anywhere(state.reached_through(self.loans, &held)));
            }
        } else if created.is_none() && self.loans.can_hold(place.storage(), place.projections()) {
            held = state.place(self.loans, storage, &projections).flat();
        }

        for held in [&mut held.own, &mut held.inside] {
            if !created.is_some_and(|loan| self.loans.leave_out_input(loan, storage, held)) {
                self.loans.narrow_to_part(storage, &projections, held);
            }

            self.loans.narrow_to_reference(storage, &projections, held);

            if is_behind_reference(&projections) {
                self.loans.take_from(storage, &projections, created, held);
            }
        }

        if let Some(loan) = created {
            self.loans.leave_out_followed(loan, storage, &mut held.own);
            held.own.insert(loan);
        }

        held
    }

    /// Adds the loans through which a call operation changes what it gets through the input at a position, when its
    /// declaration names parts of the input. They are borrows of the parts that it changes, made where the call is.
    ///
    /// Returns false when the declaration names no parts of the input.
    pub(in crate::flow) fn add_written_parts(
        &self,
        state: &LoanState,
        operation: MirOperationId,
        position: u32,
        into: &mut DenseSet<LoanId>,
    ) -> bool {
        let Some(parts) = self.loans.call_parts(operation, position) else {
            return false;
        };

        for part in parts.iter().filter(|part| part.written) {
            let held = self.borrow(state, &part.place, part.loan);

            into.union_with(&held.own);

            if self.loans.leads_further(&part.place) {
                into.union_with(&held.inside);
            }
        }

        true
    }

    /// Records what a call may store, and returns the loans that its result may hold.
    fn call(
        &self,
        state: &mut LoanState,
        operation: MirOperationId,
        kind: &MirOperationKind,
        call: &MirCall,
        is_async: bool,
    ) -> Held {
        let declared = (self.loans.rules.declared)(kind);
        let facts = self.loans.rules.defaults.get(&operation);

        let inputs = call.arguments().iter().map(|argument| {
            let position = call.input_position(argument);

            let (borrows, stored) = match (&declared, facts) {
                (Some(declared), _) => (declared.input(position), declared.stored(position)),
                // The caller hands the inputs over after the default value has seen them, so the default can't store a borrow
                // of their own storage. The check of its body makes sure of that.
                (None, Some(facts)) => {
                    let stored = if facts.hands_on(position) {
                        StoredBorrows::Kept
                    } else {
                        StoredBorrows::Nothing
                    };

                    let kept = facts.lends(position);

                    (InputBorrows::Lent { kept, stored: false }, stored)
                }
                (None, None) if matches!(call.target(), MirCallTarget::Predicate(_)) => {
                    (InputBorrows::Lent { kept: false, stored: false }, StoredBorrows::Nothing)
                }
                (None, None) => (InputBorrows::Owned, StoredBorrows::Kept),
            };

            HandedInput {
                operand: argument.value(),
                position,
                borrows,
                is_staged: facts.is_some(),
                stored,
                leads_to_lent: declared.as_ref().is_none_or(|declared| declared.leads_to_lent(position)),
                leads_to_stored: declared.as_ref().is_none_or(|declared| declared.leads_to_stored(position)),
                stores_behind: declared.as_ref().is_none_or(|declared| declared.stores_behind(position)),
                moves_whole: declared.as_ref().is_some_and(|declared| declared.moves_whole(position)),
                is_kept_behind: declared.as_ref().is_some_and(|declared| declared.is_kept_behind(position)),
                closed: declared.as_ref().map(|declared| declared.closed(position)).unwrap_or_default(),
                // A raw pointer that the code stores there keeps nothing borrowed.
                raw_target: self
                    .raw_target(argument.value())
                    .filter(|target| self.loans.carries_references(*target)),
            }
        });

        // A condition or a pure call changes nothing that its caller can reach, so it stores no borrow there.
        let nothing = WriteSet::nothing();

        let is_pure = matches!(call.target(), MirCallTarget::Predicate(_))
            || call
                .phase_behaviors()
                .is_some_and(|behaviors| behaviors.body().promises(ExecutionProperty::Pure))
            // A default value states no promises, but its body tells what it keeps.
            || facts.is_some_and(|facts| facts.keeps_apart_from_capacity(ExecutionProperty::Pure));

        let writes = if is_pure {
            Some(&nothing)
        } else {
            declared.as_ref().and_then(|declared| declared.writes.as_ref())
        };

        let isolated = declared.as_ref().map_or(&[][..], |declared| &declared.isolated);
        let mut given = self.hand_over(state, inputs, writes, isolated, Some(operation));

        self.add_statics(state, operation, &mut given);

        if let Some(declared) = declared.as_ref().filter(|_| !is_pure) {
            self.end_hidden_inputs(state, call, declared);
        }

        self.split_result(state, operation, &given.result, &given);

        if is_async {
            self.split_result(state, operation, &given.arguments, &given);

            // The frame keeps every argument until the child completes.
            let mut own = given.arguments;

            own.union_with(&given.result);

            return Held { own, inside: given.result };
        }

        let completes_later = declared.as_ref().is_some_and(|declared| declared.completes_later);

        if completes_later {
            return Held::anywhere(given.result);
        }

        Held {
            inside: given.result_leads_to,
            own: given.result_itself.unwrap_or(given.result),
        }
    }

    /// Records what a memory operation may store, and returns the loans that its result may hold.
    fn memory(
        &self,
        state: &mut LoanState,
        operation: MirOperationId,
        kind: &MirOperationKind,
        memory: &MirMemoryOperation,
    ) -> Held {
        // An operation that replaces a call keeps what the declaration of the callable says.
        let mut given = if let Some(declared) = (self.loans.rules.declared)(kind) {
            let inputs = memory.operands().iter().zip(0..).map(|(operand, position)| HandedInput {
                operand,
                position,
                borrows: declared.input(position),
                is_staged: false,
                stored: declared.stored(position),
                leads_to_lent: declared.leads_to_lent(position),
                leads_to_stored: declared.leads_to_stored(position),
                stores_behind: declared.stores_behind(position),
                moves_whole: declared.moves_whole(position),
                is_kept_behind: declared.is_kept_behind(position),
                closed: declared.closed(position),
                raw_target: self.raw_target(operand).filter(|target| self.loans.carries_borrows(*target)),
            });

            let mut given =
                self.hand_over(state, inputs, declared.writes.as_ref(), &declared.isolated, Some(operation));

            self.add_statics(state, operation, &mut given);

            given
        } else {
            let kind = memory.kind();

            let inputs =
                memory
                    .operands()
                    .iter()
                    .zip(memory.operand_types())
                    .zip(0..)
                    .map(|((operand, ty), position)| {
                        let index = usize::try_from(position).expect("an operand index fits");

                        let is_lent = !kind.takes_value(index)
                            && matches!(self.loans.values.type_data(*ty), TypeData::Borrow { .. });

                        let borrows = if is_lent {
                            InputBorrows::Lent { kept: kind.returns_borrow(), stored: false }
                        } else {
                            InputBorrows::Owned
                        };

                        HandedInput {
                            operand,
                            position,
                            borrows,
                            is_staged: false,
                            stored: StoredBorrows::Kept,
                            leads_to_lent: false,
                            // An operation puts no operand into other storage that its result leads to.
                            leads_to_stored: is_lent,
                            stores_behind: true,
                            moves_whole: false,
                            is_kept_behind: false,
                            closed: ClosedStorage::default(),
                            raw_target: self.raw_target(operand).filter(|target| self.loans.carries_borrows(*target)),
                        }
                    });

            self.hand_over(state, inputs, None, &[], None)
        };

        // A borrow anchored to an owner or capability depends on its root, but reaches only what its pointer addresses.
        if matches!(
            memory.kind(),
            CheckedMemoryOperationKind::BorrowFrom { .. } | CheckedMemoryOperationKind::BorrowRangeFrom { .. }
        ) {
            self.loans.anchor_to_parts(&mut given.result);

            if self.loans.leaves_out_pointers() {
                let [_, pointer, ..] = memory.operands() else {
                    panic!("a borrow of a raw place has a root and a pointer: {memory:?}");
                };

                let mut reached = self.nothing();

                self.add_operand(state, pointer, &mut reached);
                self.loans.keep_raw_borrows(&mut given.result);
                given.result_leads_to = reached.behind_pointer();
            }
        }

        Held { own: given.result, inside: given.result_leads_to }
    }

    /// Returns the type of the values that an operand addresses, when it is a raw pointer.
    fn raw_target(&self, operand: &MirOperand) -> Option<TypeId> {
        (self.loans.rules.raw_pointer_target)(self.loans.given_type(self.unit, operand)?)
    }

    fn apply_effects(
        &self,
        state: &mut LoanState,
        written: &HeldValue,
        visit: impl FnOnce(&mut dyn FnMut(MirStorageId, &[MirProjection], MirPlaceEffect)),
    ) {
        visit(&mut |storage, projections, effect| {
            let can_hold = self.loans.can_hold(storage, projections);

            let (storage, projections) = self.paths.named(storage, projections);

            match effect {
                MirPlaceEffect::Initialize | MirPlaceEffect::Assign if can_hold => {
                    if is_behind_reference(&projections) {
                        state.write_behind(self.loans, storage, &projections, &written.clone().flat());
                    } else {
                        state.write_place(self.loans, storage, &projections, written);
                    }
                }
                MirPlaceEffect::Move | MirPlaceEffect::End if !is_behind_reference(&projections) => {
                    state.write_place(self.loans, storage, &projections, &HeldValue::nothing(self.loans));
                }
                MirPlaceEffect::Initialize
                | MirPlaceEffect::Assign
                | MirPlaceEffect::Read
                | MirPlaceEffect::Measure
                | MirPlaceEffect::Move
                | MirPlaceEffect::Borrow(_)
                | MirPlaceEffect::Update
                | MirPlaceEffect::End => {}
            }
        });
    }
}

impl ForwardAnalysis for LoanAnalysis<'_> {
    type State = LoanState;

    fn unreached(&self) -> Self::State {
        LoanState::empty(self.loans)
    }

    fn entry(&self) -> Self::State {
        LoanState::entry(self.loans)
    }

    fn apply_operation(&self, state: &mut Self::State, id: MirOperationId, operation: &MirOperation) {
        let incoming = match operation.kind() {
            MirOperationKind::Borrow { place, .. } => {
                let result = operation.result().expect("a borrow produces its borrow value");

                self.borrow(state, place, self.loans.created_by(result)).into()
            }
            kind @ MirOperationKind::Call(call) => self.call(state, id, kind, call, false).into(),
            kind @ MirOperationKind::Async(MirAsyncOperation::CreateFrame { call, .. }) => {
                self.call(state, id, kind, call, true).into()
            }
            kind @ MirOperationKind::Memory(memory) => self.memory(state, id, kind, memory).into(),
            // The computation is over, so only what its outcome holds stays borrowed.
            kind @ MirOperationKind::Async(MirAsyncOperation::ResolveTask { .. }) => {
                Held::anywhere(self.combined(state, kind).flat().inside).into()
            }
            operation => self.combined(state, operation),
        };

        state.split.extend(&incoming.repeated(self.loans));

        if let Some(place) = operation.kind().ended_place() {
            self.end_value(state, id, place);
        }

        self.apply_effects(state, &incoming, |visit| operation.kind().for_each_place_effect(visit));

        // The child writes its result later.
        if let MirOperationKind::Async(MirAsyncOperation::ComposeAwaitedFrame {
            composition: MirFrameComposition::Completion(storage),
            ..
        }) = operation.kind()
        {
            let completion = Held::anywhere(incoming.clone().flat().inside);

            state.hold_in_place(self.loans, *storage, &[], false, &completion);
        }

        if let Some(result) = operation.result() {
            state.set_value(self.loans, self.loans.rows.value(result), &incoming);
        }
    }

    fn apply_terminator(&self, _: &mut Self::State, _: MirBlockId, _: &MirTerminatorKind) {}

    fn apply_edge(&self, state: &mut Self::State, _: MirBlockId, successor: &MirSuccessor<'_>) {
        let target = self
            .unit
            .block(successor.target())
            .unwrap_or_else(|| panic!("successor {:?} belongs to its body", successor.target()));

        let arguments = successor
            .arguments()
            .iter()
            .map(|argument| self.operand_value(state, argument))
            .collect::<Vec<_>>();

        self.apply_effects(state, &HeldValue::nothing(self.loans), |visit| {
            successor.for_each_place_effect(visit)
        });

        for (parameter, held) in target.parameters().iter().zip(arguments) {
            state.set_value(self.loans, self.loans.rows.value(*parameter), &held);
        }
    }

    fn join(&self, state: &mut Self::State, _: MirBlockId, incoming: &Self::State) -> bool {
        state.union_with(incoming)
    }
}
