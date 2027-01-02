use hashbrown::{HashMap, HashSet};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use bray_ir::{
    MirBlockId, MirCallTarget, MirOperand, MirOperation, MirOperationId, MirPlace, MirSuccessor, MirUnit, MirValueId,
};
use bray_symbols::{SemanticValueStore, TypeData, TypeId};

use super::analysis::{PredicateCondition, TermAnalysis, TermState};
use super::names::{BodyValueName, body_value, borrow_name, slot, value_id};
use super::written::WrittenLoan;
use crate::execution_guarantees::{ValueTypes, is_arithmetic};
use crate::flow::accesses::locations;
use crate::flow::dataflow::{BodyLocation, ForwardAnalysis, ForwardResults};
use crate::flow::facts::BodyFacts;
use crate::flow::initialization::InitializationAnalysis;
use crate::flow::loans::{BodyLoans, Holder, LoanAnalysis, Loans};
use crate::flow::paths::MovePathId;
use crate::flow::writes::WriteSet;
use crate::{ExecutionCondition, ExecutionConditionKind};

/// A block that an edge leaves, and what each name that paths meet with at its target stands for on it, as pairs of the
/// name and the term.
pub(in crate::flow) type MetEdge = (MirBlockId, Vec<(ExecutionCondition, ExecutionCondition)>);

/// The terms of one body, solved once when something first asks for them.
pub struct BodyTerms<'body> {
    pub(super) analysis: TermAnalysis<'body>,
    solved: Rc<SolvedTerms>,
    owners: Rc<OwnerTerms>,
}

/// What the terms of a body were solved to, as far as something asked for it.
#[derive(Default)]
struct SolvedTerms {
    /// Solved when the first obligation asks for a term, because most bodies have none.
    results: OnceCell<ForwardResults<TermState>>,
    /// The terms of only some blocks, when something knew before the first term that it needs no others.
    part: OnceCell<(HashSet<MirBlockId>, ForwardResults<TermState>)>,
    /// The states before each operation of a block and before its terminator, for the blocks that something asked about.
    /// Most checks of a body ask about all of its blocks, and states share what they have in common.
    blocks: RefCell<HashMap<MirBlockId, Rc<[TermState]>>>,
    met: RefCell<HashMap<MirBlockId, Rc<[MetEdge]>>>,
}

/// What the terms that tell owners apart are solved from and to. Only a body with trusted conditions needs them.
#[derive(Default)]
struct OwnerTerms {
    /// What each index of a sequence contains.
    indices: OnceCell<Rc<HashMap<MirOperand, ExecutionCondition>>>,
    solved: Rc<SolvedTerms>,
    /// The terms that name storage. Only a body with a condition about storage needs them.
    storage: Rc<SolvedTerms>,
}

impl<'body> BodyTerms<'body> {
    /// Prepares the terms of one body, given its loans. `conditions` says what a predicate evaluates, where a proof can
    /// read it.
    pub fn new(
        unit: &'body MirUnit,
        facts: &'body BodyFacts,
        constants: &'body SemanticValueStore,
        loans: &'body BodyLoans<'body>,
        conditions: &'body dyn Fn(&MirCallTarget) -> Option<PredicateCondition>,
    ) -> Self {
        Self {
            analysis: TermAnalysis::new(unit, facts, constants, loans, conditions),
            solved: Rc::default(),
            owners: Rc::default(),
        }
    }

    /// Returns the terms that tell the values of the body apart by their owner, and not by what they contain.
    pub(in crate::flow) fn of_owners(&self) -> Self {
        let indices = self.owners.indices.get_or_init(|| Rc::new(self.indices()));

        Self {
            analysis: self.analysis.of_owners(Rc::clone(indices)),
            solved: Rc::clone(&self.owners.solved),
            owners: Rc::clone(&self.owners),
        }
    }

    /// Returns the terms that name the storage which values lie in, and not what they contain.
    pub(in crate::flow) fn of_storage(&self, types: Arc<ValueTypes>) -> Self {
        let indices = self.owners.indices.get_or_init(|| Rc::new(self.indices()));

        Self {
            analysis: self.analysis.of_storage(Rc::clone(indices), types),
            solved: Rc::clone(&self.owners.storage),
            owners: Rc::clone(&self.owners),
        }
    }

    /// Returns what a predicate evaluates, where a proof can read it.
    pub(in crate::flow) fn condition_of(&self, target: &MirCallTarget) -> Option<PredicateCondition> {
        self.analysis.condition_of(target)
    }

    /// Returns the loans that the terms follow.
    pub(in crate::flow) const fn loans(&self) -> &'body Loans<'body> {
        &self.analysis.body.loans
    }

    /// Returns the places that the value of an operand may reach through the borrows that it holds at a location.
    pub(in crate::flow) fn reached_at(&self, location: BodyLocation, operand: &MirOperand) -> Vec<MirPlace> {
        let TermAnalysis { unit, facts, body, .. } = &self.analysis;
        let analysis = LoanAnalysis::new(unit, facts, &body.loans);
        let mut reached = Vec::new();

        body.held.replay(&analysis, unit, facts.block(location), |at, state| {
            if at == location {
                reached = analysis
                    .operand(state, operand)
                    .iter()
                    .map(|loan| body.loans.loan(loan).place().clone())
                    .collect();
            }
        });

        reached
    }

    /// Visits, for each location of a block, the inputs that the body may have moved or ended before it, among those that
    /// have a reference in them.
    pub(in crate::flow) fn visit_gone_inputs(&self, block: MirBlockId, mut visit: impl FnMut(Vec<MovePathId>)) {
        let TermAnalysis { unit, facts, body, .. } = self.analysis;

        let inputs = unit
            .storages_with_ids()
            .map(|(id, _)| facts.move_paths().root(id))
            .filter(|path| self.analysis.leads_outside(*path))
            .collect::<Vec<_>>();

        body.initialized
            .replay(&InitializationAnalysis::new(unit, facts), unit, block, |_, state| {
                visit(inputs.iter().copied().filter(|input| state.own_state(*input).1).collect());
            });
    }

    /// Returns each storage and each value of the body, with its type.
    pub(in crate::flow) fn holders(&self) -> impl Iterator<Item = (Holder, TypeId)> {
        let unit = self.analysis.unit;

        let storages = unit
            .storages_with_ids()
            .map(|(storage, data)| (Holder::Storage(storage), data.ty()));

        let values = unit
            .values()
            .iter()
            .enumerate()
            .map(|(index, data)| (Holder::Value(value_id(unit.unit(), index)), data.ty()));

        storages.chain(values)
    }

    /// Returns the term of a value that the body can't compute from other values, such as the result of a call.
    pub fn value(&self, value: MirValueId) -> ExecutionCondition {
        self.analysis.opaque_value(value)
    }

    /// Returns what the other code that an operation runs may change.
    pub(in crate::flow) fn other_code(&self, operation: MirOperationId) -> &WriteSet {
        self.analysis.reach().other_code(operation)
    }

    /// Returns the loans that a location may write through.
    pub(in crate::flow) fn written(&self, location: BodyLocation) -> &[WrittenLoan] {
        self.analysis.reach().written(location)
    }

    /// Whether an operation cleans up a place that never holds a value there.
    pub(in crate::flow) fn is_idle(&self, operation: MirOperationId) -> bool {
        self.loans().empty_ends.values.contains(&operation)
    }

    /// Whether an operation releases memory that the value which it ends owns.
    pub(in crate::flow) fn releases_owned(&self, operation: MirOperationId) -> bool {
        self.analysis.reach().releases_owned(operation)
    }

    /// Whether an operation runs code that may hand out what lies outside the body.
    pub(in crate::flow) fn uses_outside(&self, operation: MirOperationId) -> bool {
        self.analysis.reach().uses_outside(operation)
    }

    /// Returns the place that an operation of the body borrows.
    pub(in crate::flow) fn borrowed_place(&self, operation: MirOperationId) -> &'body MirPlace {
        self.analysis.borrowed_place(operation)
    }

    /// Returns the block that defines a name, or `None` when the name exists from the start of the body on.
    pub(in crate::flow) fn definition(&self, name: BodyValueName) -> Option<MirBlockId> {
        let facts = self.analysis.facts;

        Some(match name {
            BodyValueName::Value(value) => facts.definition(self.analysis.unit, value)?,
            BodyValueName::Written(location, _) => facts.block(location),
            BodyValueName::Reborrow(operation) | BodyValueName::ReborrowAddress(operation) => {
                facts.block(BodyLocation::Operation(operation))
            }
            BodyValueName::Joined(block, _) => block,
            BodyValueName::Entry(_)
            | BodyValueName::Unused(_)
            | BodyValueName::Any
            | BodyValueName::Borrow(_)
            | BodyValueName::MovedInput(_)
            | BodyValueName::Address(_) => return None,
            BodyValueName::Inside { .. } => panic!("{name:?} belongs to another body"),
        })
    }

    /// Returns what an operand holds when the body starts.
    pub fn operand_at_entry(&self, operand: &MirOperand) -> ExecutionCondition {
        let entry = self.analysis.entry();

        self.analysis.observed(&entry, self.analysis.operand(&entry, operand))
    }

    /// Returns the term of an input that the body never uses.
    pub(in crate::flow) fn unused_input(position: u32, ty: TypeId) -> ExecutionCondition {
        body_value(BodyValueName::Unused(position), ty)
    }

    /// Returns the term of a value that can be any one of its type.
    pub(in crate::flow) fn any_value(ty: TypeId) -> ExecutionCondition {
        body_value(BodyValueName::Any, ty)
    }

    /// Whether a value of a type can contain a borrow that isn't a raw pointer.
    pub(in crate::flow) fn carries_references(&self, ty: TypeId) -> bool {
        self.analysis.body.loans.carries_references(ty)
    }

    /// Whether a type borrows a slice.
    pub(in crate::flow) fn borrows_slice(&self, ty: TypeId) -> bool {
        let constants = self.analysis.constants;

        matches!(constants.type_data(ty), TypeData::Borrow { target, .. }
            if matches!(constants.type_data(*target), TypeData::Slice(_)))
    }

    /// Returns the term of an operand before the effects of a location.
    pub fn operand_at(&self, location: BodyLocation, operand: &MirOperand) -> ExecutionCondition {
        self.at(location, |terms| terms.operand(operand))
    }

    /// Returns what an operand holds before the effects of a location. A borrow stands for what the borrowed place holds.
    pub(in crate::flow) fn observed_at(&self, location: BodyLocation, operand: &MirOperand) -> ExecutionCondition {
        self.state_at(location, |state| {
            self.analysis.observed(state, self.analysis.operand(state, operand))
        })
    }

    /// Returns the move path that a raw pointer addresses before the effects of a location, when the body knows it.
    pub(in crate::flow) fn addressed_at(&self, location: BodyLocation, pointer: &MirOperand) -> Option<MovePathId> {
        match self.state_at(location, |state| self.analysis.address_name(state, pointer))? {
            BodyValueName::Address(path) => Some(path),
            _ => None,
        }
    }

    /// Reads the terms before the effects of a location.
    pub(in crate::flow) fn at<T>(&self, location: BodyLocation, read: impl FnOnce(&TermsAt<'_>) -> T) -> T {
        let analysis = &self.analysis;

        self.state_at(location, |state| read(&TermsAt { analysis, state }))
    }

    /// Visits the terms before the effects of each operation of a block and of its terminator.
    pub(in crate::flow) fn visit_block(&self, block: MirBlockId, mut visit: impl FnMut(BodyLocation, &TermsAt<'_>)) {
        let analysis = &self.analysis;

        for (location, state) in locations(analysis.unit, block).zip(&*self.block_states(block)) {
            visit(location, &TermsAt { analysis, state });
        }
    }

    /// Visits the terms of what values contain and of their owners together, before the effects of each operation of a
    /// block and of its terminator. `owners` are the terms of this body by owner.
    pub(in crate::flow) fn visit_block_with_owners(
        &self,
        owners: &Self,
        block: MirBlockId,
        mut visit: impl FnMut(BodyLocation, &TermsAt<'_>, &TermsAt<'_>),
    ) {
        let (states, owned) = (self.block_states(block), owners.block_states(block));

        for ((location, state), owned) in locations(self.analysis.unit, block).zip(&*states).zip(&*owned) {
            visit(
                location,
                &TermsAt { analysis: &self.analysis, state },
                &TermsAt { analysis: &owners.analysis, state: owned },
            );
        }
    }

    /// Visits each edge out of a block with the terms on it.
    pub(in crate::flow) fn visit_edges(
        &self,
        block: MirBlockId,
        mut visit: impl FnMut(&MirSuccessor<'_>, &TermsAt<'_>),
    ) {
        let analysis = &self.analysis;

        let terminator = analysis
            .unit
            .block(block)
            .unwrap_or_else(|| panic!("{block:?} belongs to its body"))
            .terminator()
            .kind();

        let mut leaving = self.state_at(BodyLocation::Terminator(block), TermState::clone);

        analysis.apply_terminator(&mut leaving, block, terminator);

        terminator.for_each_successor_edge(|successor| {
            let mut entering = leaving.clone();

            analysis.apply_edge(&mut entering, block, &successor);

            visit(&successor, &TermsAt { analysis, state: &entering });
        });
    }

    /// Returns what each name that paths meet with at a block stands for on each edge into the block. A borrow stands for
    /// what the borrowed place holds there.
    pub(in crate::flow) fn met_values(&self, block: MirBlockId) -> Rc<[MetEdge]> {
        if let Some(met) = self.solved.met.borrow().get(&block) {
            return Rc::clone(met);
        }

        let met = Rc::from(self.find_met_values(block));

        self.solved.met.borrow_mut().insert(block, Rc::clone(&met));

        met
    }

    fn find_met_values(&self, block: MirBlockId) -> Vec<MetEdge> {
        let analysis = &self.analysis;
        let state = self.results(block).entry(block);

        // The names that this block gives what its paths hold. A loop that changes only parts of a value names those parts
        // by the new name of the whole.
        let storages = state
            .storages()
            .flat_map(ExecutionCondition::observations)
            .filter_map(|mut term| {
                while let ExecutionConditionKind::Projection(_, value) = term.kind() {
                    term = value;
                }

                match term.kind() {
                    ExecutionConditionKind::BodyValue(BodyValueName::Joined(join, path), _) if *join == block => {
                        Some((*path, term.clone()))
                    }
                    _ => None,
                }
            })
            .collect::<BTreeMap<_, _>>();

        let mut edges = Vec::new();

        for from in analysis.facts.predecessors(block) {
            self.visit_edges(*from, |successor, TermsAt { state: entering, .. }| {
                if successor.target() != block {
                    return;
                }

                let mut met = storages
                    .iter()
                    .map(|(path, name)| (name, analysis.read(entering, *path)))
                    .collect::<Vec<_>>();

                for index in state.values.unshared(&entering.values) {
                    let (Some(name), Some(held)) = (&state.values[index], &entering.values[index]) else {
                        continue;
                    };

                    if name != held && *name == analysis.opaque_value(value_id(block.unit(), index)) {
                        met.push((name, held.clone()));
                    }
                }

                let met = met
                    .into_iter()
                    .map(|(name, held)| (name.clone(), analysis.observed(entering, held)))
                    .collect();

                edges.push((*from, met));
            });
        }

        edges
    }

    /// Returns what each of some names that paths meet with at `target` stands for on the edge from `from`, in the reading
    /// of these terms, as pairs of the name and its term. The names can come from terms of another reading.
    pub(in crate::flow) fn entered(
        &self,
        from: MirBlockId,
        target: MirBlockId,
        names: &[ExecutionCondition],
    ) -> Vec<(ExecutionCondition, ExecutionCondition)> {
        let analysis = &self.analysis;
        let mut found = Vec::new();

        self.visit_edges(from, |successor, TermsAt { state: entering, .. }| {
            if successor.target() != target {
                return;
            }

            for name in names {
                let held = match name.kind() {
                    ExecutionConditionKind::BodyValue(BodyValueName::Joined(join, path), _) if *join == target => {
                        analysis.read(entering, *path)
                    }
                    _ => {
                        let value = (0..)
                            .zip(entering.values.iter())
                            .find(|(index, _)| *name == analysis.opaque_value(value_id(target.unit(), *index)));

                        let Some(held) = value.and_then(|(_, held)| held.clone()) else {
                            continue;
                        };

                        held
                    }
                };

                found.push((name.clone(), analysis.observed(entering, held)));
            }
        });

        found
    }

    /// Solves the terms of some blocks, unless they are solved already. `blocks` has every block that leads to one of
    /// them, in order. Much of a body only cleans up after a failure, and nothing there matters to the other blocks.
    pub(in crate::flow) fn solve_blocks(&self, blocks: &[MirBlockId]) {
        if self.solved.results.get().is_none() {
            self.solved
                .part
                .get_or_init(|| (blocks.iter().copied().collect(), self.analysis.solve(blocks)));
        }
    }

    /// Returns solved terms that have those of a block. A block has the same terms whether others are solved or not.
    pub(super) fn results(&self, block: MirBlockId) -> &ForwardResults<TermState> {
        if let Some((blocks, results)) = self.solved.part.get()
            && blocks.contains(&block)
        {
            return results;
        }

        let analysis = &self.analysis;

        self.solved.results.get_or_init(|| analysis.solve(analysis.facts.order()))
    }

    pub(super) fn state_at<T>(&self, location: BodyLocation, read: impl FnOnce(&TermState) -> T) -> T {
        let TermAnalysis { unit, facts, .. } = self.analysis;
        let block = facts.block(location);

        let position = locations(unit, block)
            .position(|other| other == location)
            .unwrap_or_else(|| panic!("{location:?} lies in its block"));

        read(&self.block_states(block)[position])
    }

    /// Returns the states before each operation of a block and before its terminator.
    fn block_states(&self, block: MirBlockId) -> Rc<[TermState]> {
        if let Some(states) = self.solved.blocks.borrow().get(&block) {
            return Rc::clone(states);
        }

        let mut states = Vec::new();

        // Copies of a state share the terms that no operation between them changes.
        self.results(block)
            .replay(&self.analysis, self.analysis.unit, block, |_, state| states.push(state.clone()));

        let states = Rc::from(states);

        self.solved.blocks.borrow_mut().insert(block, Rc::clone(&states));

        states
    }
}

/// The terms before the effects of one location.
pub(in crate::flow) struct TermsAt<'state> {
    pub(super) analysis: &'state TermAnalysis<'state>,
    pub(super) state: &'state TermState,
}

/// What a call's argument is to a contract.
#[derive(Clone)]
pub(in crate::flow) struct ArgumentTerm {
    /// What the argument holds when the call starts. An argument that borrows a place stands for what the place holds.
    pub(in crate::flow) before: ExecutionCondition,
    /// The borrow of a place, when the argument is one.
    borrow: Option<ExecutionCondition>,
    /// Whether the call may change what another reference in the argument reaches.
    changes: bool,
}

impl ArgumentTerm {
    /// Returns what stands for an argument that a body doesn't have.
    pub(in crate::flow) fn unknown() -> Self {
        Self {
            before: ExecutionCondition::unknown(),
            borrow: None,
            changes: false,
        }
    }
}

impl TermsAt<'_> {
    /// Returns what a storage or a value of the body holds, when a term says it.
    pub(in crate::flow) fn held(&self, holder: Holder) -> Option<ExecutionCondition> {
        let term = match holder {
            Holder::Storage(storage) => &self.state.storages[slot(storage.slot())],
            Holder::Value(value) => &self.state.values[slot(value.slot())],
        };

        term.clone().map(|term| self.analysis.without_inner_borrows(self.state, term))
    }

    /// Returns the term of an operand.
    pub(in crate::flow) fn operand(&self, operand: &MirOperand) -> ExecutionCondition {
        let term = self.analysis.operand(self.state, operand);

        self.analysis.without_inner_borrows(self.state, term)
    }

    /// Returns the place of the body that a raw pointer addresses, when it still has the type of that place.
    pub(in crate::flow) fn addressed(&self, pointer: &MirOperand) -> Option<MirPlace> {
        self.analysis.addressed(self.state, pointer)
    }

    /// Returns what a place holds, and for a reference what it reaches, when terms can name it.
    pub(in crate::flow) fn place(&self, place: &MirPlace) -> ExecutionCondition {
        self.analysis
            .place(self.state, place)
            .map_or_else(ExecutionCondition::unknown, |term| self.analysis.observed(self.state, term))
    }

    /// Returns the number that an operation calculates from what its operands hold, with exact integers.
    pub(in crate::flow) fn calculation(&self, operation: &MirOperation) -> Option<ExecutionCondition> {
        self.analysis
            .applied(self.state, operation)
            .filter(|(operator, _)| is_arithmetic(*operator))
            .map(|(_, term)| term)
    }

    /// Returns what a term stands for, where each borrow in it stands for what the borrowed place holds.
    pub(in crate::flow) fn readable(&self, term: &ExecutionCondition) -> ExecutionCondition {
        self.analysis.observed(self.state, term.clone())
    }

    /// Returns what a contract says of an operand: what it holds, or for a borrow, what the borrowed place holds.
    pub(in crate::flow) fn observed(&self, operand: &MirOperand) -> ExecutionCondition {
        self.analysis.observed(self.state, self.operand(operand))
    }

    /// Returns what a call's argument is to a contract, before the call.
    pub(in crate::flow) fn argument(&self, operand: &MirOperand) -> ArgumentTerm {
        let term = self.operand(operand);

        ArgumentTerm {
            before: self.analysis.observed(self.state, term.clone()),
            borrow: borrow_name(&term).is_some().then_some(term),
            changes: self.analysis.refers(operand),
        }
    }

    /// Returns what an argument holds once its call has completed, after the call.
    pub(in crate::flow) fn after_call(&self, argument: &ArgumentTerm) -> ExecutionCondition {
        match &argument.borrow {
            Some(borrow) => self.analysis.observed(self.state, borrow.clone()),
            None if argument.changes => ExecutionCondition::unknown(),
            None => argument.before.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::BoundOperator;
    use bray_ir::{MirBinaryOperator, MirEdge, MirOperand, MirPlace, MirStorageKind, MirTerminatorKind};
    use bray_symbols::BorrowKind;

    use super::BodyTerms;
    use crate::flow::dataflow::BodyLocation;
    use crate::flow::facts::BodyFacts;
    use crate::flow::loans::BodyLoans;
    use crate::flow::terms::BodyValueName;
    use crate::flow::test_support::{Body, NO_CONDITIONS, RETURN, branch, exact_path, goto, rules};
    use crate::{ExecutionCondition, ExecutionConditionKind};

    #[test]
    fn a_write_at_a_run_time_index_forgets_the_element_at_each_fixed_position() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));
        let index = body.storage(MirStorageKind::Parameter(1));
        let array = body.storage(MirStorageKind::Local);

        let (first, picked) = (body.element(&array, 0), body.index(&array, &index));

        let [entry, written] = [body.block(), body.block()];

        body.store(entry, &array, MirOperand::Copy(parameter.clone()));
        body.store(entry, &first, MirOperand::Copy(parameter.clone()));
        body.end(entry, goto(written));
        body.store(written, &picked, MirOperand::Copy(index));
        body.end(written, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);
        let stored = terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(parameter));

        assert_eq!(
            terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(first.clone())),
            stored
        );

        // The write may have replaced the first element, so its old term no longer holds.
        assert_ne!(
            terms.operand_at(BodyLocation::Terminator(written), &MirOperand::Copy(first)),
            stored
        );

        // The element at the index has a name of its own, and the write changed it too.
        let picked = MirOperand::Copy(picked);
        let before = terms.operand_at(BodyLocation::Terminator(entry), &picked);

        assert!(!before.contains_unknown());
        assert_ne!(terms.operand_at(BodyLocation::Terminator(written), &picked), before);
    }

    #[test]
    fn a_block_has_the_same_terms_when_only_the_blocks_before_it_are_solved() {
        let mut body = Body::new();
        let condition = body.storage(MirStorageKind::Parameter(0));
        let input = body.storage(MirStorageKind::Parameter(1));

        let [changed, kept] = [(); 2].map(|()| body.storage(MirStorageKind::Local));

        let [entry, start, round, failed, end] = [(); 5].map(|()| body.block());

        let one = body.constant(1);

        body.store(entry, &changed, MirOperand::Copy(input.clone()));
        body.store(entry, &kept, MirOperand::Copy(input));
        body.end(entry, goto(start));
        body.end(start, branch(&condition, MirEdge::new(round, []), MirEdge::new(end, [])));
        body.store(round, &changed, one.clone());
        body.end(round, branch(&condition, MirEdge::new(start, []), MirEdge::new(failed, [])));
        body.store(failed, &kept, one);
        body.end(failed, goto(end));
        body.end(end, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));

        let [whole, part] = [(); 2].map(|()| BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS));

        part.solve_blocks(&facts.leading_to([round]));

        let same = |block| {
            [&changed, &kept].into_iter().all(|place| {
                let operand = MirOperand::Copy(place.clone());

                let [whole, part] =
                    [&whole, &part].map(|terms| terms.operand_at(BodyLocation::Terminator(block), &operand));

                whole == part
            })
        };

        assert!([entry, start, round].into_iter().all(same));
        assert!(part.solved.results.get().is_none());

        // The other blocks still get their terms when something asks for them.
        assert!([failed, end].into_iter().all(same));
        assert!(part.solved.results.get().is_some());
    }

    #[test]
    fn reads_of_an_unchanged_storage_share_one_term() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));
        let local = body.storage(MirStorageKind::Local);

        let [entry, then, otherwise] = [body.block(), body.block(), body.block()];

        let zero = body.constant(0);

        body.store(entry, &local, MirOperand::Copy(parameter));

        let positive = body.binary(
            entry,
            MirBinaryOperator::GreaterThan,
            MirOperand::Copy(local.clone()),
            zero.clone(),
        );

        body.end(
            entry,
            MirTerminatorKind::Branch {
                condition: MirOperand::Value(positive),
                then_edge: MirEdge::new(then, []),
                else_edge: MirEdge::new(otherwise, []),
            },
        );

        body.end(then, RETURN);
        body.end(otherwise, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);
        let read = terms.operand_at(BodyLocation::Terminator(then), &MirOperand::Copy(local));

        assert_eq!(
            terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Value(positive)),
            ExecutionCondition::operation(
                BoundOperator::Greater,
                vec![
                    read,
                    terms.operand_at(BodyLocation::Terminator(entry), &zero)
                ]
            )
        );
    }

    #[test]
    fn a_store_gives_the_storage_the_stored_term_and_a_join_names_different_terms() {
        for same in [true, false] {
            let mut body = Body::new();

            let [first, second] = [
                body.storage(MirStorageKind::Parameter(0)),
                body.storage(MirStorageKind::Parameter(1)),
            ];

            let local = body.storage(MirStorageKind::Local);
            let sink = body.storage(MirStorageKind::Temporary);

            let [entry, left, right, join] = [body.block(), body.block(), body.block(), body.block()];

            body.end(entry, branch(&first, MirEdge::new(left, []), MirEdge::new(right, [])));

            body.store(left, &local, MirOperand::Copy(first.clone()));
            body.end(left, goto(join));

            body.store(
                right,
                &local,
                MirOperand::Copy(if same {
                    first.clone()
                } else {
                    second
                }),
            );

            body.end(right, goto(join));
            body.store(join, &sink, MirOperand::Copy(local.clone()));
            body.end(join, RETURN);

            let (unit, constants) = body.finish_with_constants(entry);

            let facts = BodyFacts::new(&unit);
            let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
            let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);
            let joined = terms.operand_at(BodyLocation::Terminator(join), &MirOperand::Copy(local.clone()));

            let expected = if same {
                terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(first))
            } else {
                let path = exact_path(facts.move_paths(), &local);

                ExecutionCondition::new(ExecutionConditionKind::BodyValue(
                    BodyValueName::Joined(join, path),
                    facts.move_paths().ty(path),
                ))
            };

            assert_eq!(joined, expected);
        }
    }

    #[test]
    fn a_write_to_one_part_keeps_the_terms_of_the_others_and_shows_in_the_whole() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));
        let other = body.storage(MirStorageKind::Parameter(1));
        let copy = body.storage(MirStorageKind::Local);

        let (first, second) = (body.part(&parameter, 0), body.part(&parameter, 1));

        let copied = body.part(&copy, 0);
        let entry = body.block();

        body.store(entry, &first, MirOperand::Copy(other.clone()));
        body.store(entry, &copy, MirOperand::Copy(parameter.clone()));
        body.store(entry, &copied, MirOperand::Copy(second.clone()));
        body.store(entry, &copied, MirOperand::Copy(first.clone()));
        body.end(entry, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);

        let at_end =
            |place: &_| terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(Clone::clone(place)));

        let at_entry = |place: &_| terms.operand_at_entry(&MirOperand::Copy(Clone::clone(place)));

        assert_eq!(at_end(&second), at_entry(&second));
        assert_eq!(at_end(&first), at_entry(&other));

        // The copy of the whole has the written part, and writing the same part there changes nothing.
        assert_eq!(at_end(&copied), at_entry(&other));
        assert_eq!(at_end(&copy), at_end(&parameter));
    }

    #[test]
    fn a_join_of_paths_that_write_one_part_keeps_the_terms_of_the_others() {
        // `then` writes the first part, also in a loop that ends where the paths meet.
        for looped in [false, true] {
            let mut body = Body::new();
            let parameter = body.storage(MirStorageKind::Parameter(0));
            let other = body.storage(MirStorageKind::Parameter(1));
            let sink = body.storage(MirStorageKind::Local);

            let (first, second) = (body.part(&parameter, 0), body.part(&parameter, 1));

            let [entry, then, join] = [body.block(), body.block(), body.block()];

            let to = |target| MirEdge::new(target, []);

            body.store(entry, &sink, MirOperand::Copy(second.clone()));

            if looped {
                body.end(entry, goto(join));
                body.end(join, branch(&other, to(then), to(then)));
            } else {
                body.end(entry, branch(&other, to(then), to(join)));
                body.end(join, RETURN);
            }

            body.store(then, &first, MirOperand::Copy(other.clone()));
            body.end(then, goto(join));

            let (unit, constants) = body.finish_with_constants(entry);

            let facts = BodyFacts::new(&unit);
            let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
            let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);

            let at_join =
                |place: &_| terms.operand_at(BodyLocation::Terminator(join), &MirOperand::Copy(Clone::clone(place)));

            let at_entry = |place: &_| terms.operand_at_entry(&MirOperand::Copy(Clone::clone(place)));
            let path = exact_path(facts.move_paths(), &first);

            assert_eq!(at_join(&second), at_entry(&second));

            assert_eq!(
                at_join(&first),
                ExecutionCondition::new(ExecutionConditionKind::BodyValue(
                    BodyValueName::Joined(join, path),
                    facts.move_paths().ty(path),
                ))
            );
        }
    }

    #[test]
    fn a_write_behind_a_reference_renames_borrowed_storage_only() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));

        let [borrowed, kept] = [
            body.storage(MirStorageKind::Local),
            body.storage(MirStorageKind::Local),
        ];

        let reference = body.reference(MirStorageKind::Local, BorrowKind::Mutable);

        let entry = body.block();

        body.store(entry, &borrowed, MirOperand::Copy(parameter.clone()));
        body.store(entry, &kept, MirOperand::Copy(parameter.clone()));

        let borrow = body.borrow(entry, BorrowKind::Mutable, &borrowed);

        body.store(entry, &reference, MirOperand::Value(borrow));
        body.store(entry, &body.deref(&reference), body.constant(1));
        body.end(entry, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| true));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);
        let at_end = |place| terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(place));
        let original = at_end(parameter);

        assert_eq!(at_end(kept), original);

        assert_ne!(at_end(borrowed), original);
    }

    #[test]
    fn a_call_changes_only_what_it_borrows_mutably() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));
        let reference = body.reference(MirStorageKind::Parameter(1), BorrowKind::Mutable);

        let [changed, kept] = [
            body.storage(MirStorageKind::Local),
            body.storage(MirStorageKind::Local),
        ];

        let entry = body.block();

        body.store(entry, &changed, MirOperand::Copy(parameter.clone()));
        body.store(entry, &kept, MirOperand::Copy(parameter.clone()));

        let arguments = [
            body.borrow(entry, BorrowKind::Mutable, &body.part(&changed, 0)),
            body.borrow(entry, BorrowKind::Mutable, &body.deref(&reference)),
            body.borrow(entry, BorrowKind::Shared, &kept),
        ];

        body.call(entry, arguments.map(MirOperand::Value));

        let parts = [0, 1].map(|ordinal| body.part(&changed, ordinal));
        let original = [0, 1].map(|ordinal| body.part(&parameter, ordinal));

        for part in parts.iter().chain(&original) {
            let read = body.storage(MirStorageKind::Temporary);

            body.store(entry, &read, MirOperand::Copy(part.clone()));
        }

        body.end(entry, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| true));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);

        let at_end =
            |place: &MirPlace| terms.operand_at(BodyLocation::Terminator(entry), &MirOperand::Copy(place.clone()));

        let at_entry = |place: &MirPlace| terms.operand_at_entry(&MirOperand::Copy(place.clone()));

        assert_eq!(at_end(&parameter), at_entry(&parameter));
        assert_eq!(at_end(&kept), at_end(&parameter));
        assert_ne!(at_end(&reference), at_entry(&reference));
        assert_ne!(at_end(&parts[0]), at_end(&original[0]));
        assert_eq!(at_end(&parts[1]), at_end(&original[1]));
    }

    #[test]
    fn the_body_of_a_loop_sees_the_same_value_as_its_header() {
        let mut body = Body::new();
        let parameter = body.storage(MirStorageKind::Parameter(0));
        let value = body.storage(MirStorageKind::Local);

        let [entry, header, repeated, exit] = [body.block(), body.block(), body.block(), body.block()];

        body.store(entry, &value, MirOperand::Copy(parameter.clone()));
        body.end(entry, goto(header));
        body.end(header, branch(&parameter, MirEdge::new(repeated, []), MirEdge::new(exit, [])));
        body.store(repeated, &value, body.constant(1));
        body.end(repeated, goto(header));
        body.end(exit, RETURN);

        let (unit, constants) = body.finish_with_constants(entry);

        let facts = BodyFacts::new(&unit);
        let loans = BodyLoans::new(&unit, &facts, &constants, rules(&|_| false));
        let terms = BodyTerms::new(&unit, &facts, &constants, &loans, NO_CONDITIONS);
        let read = MirOperand::Copy(value);

        let first = unit.block(repeated).expect("the loop has a body").operations()[0];
        let in_header = terms.operand_at(BodyLocation::Terminator(header), &read);

        assert_ne!(in_header, terms.operand_at(BodyLocation::Terminator(entry), &read));
        assert_eq!(terms.operand_at(BodyLocation::Operation(first), &read), in_header);
        assert_eq!(terms.operand_at(BodyLocation::Terminator(exit), &read), in_header);
    }
}
