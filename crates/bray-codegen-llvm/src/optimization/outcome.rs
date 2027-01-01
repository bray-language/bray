//! Removes checks for failures that can't have happened.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use bray_codegen::{CodegenFailure, CodegenMappings, CodegenTarget};
use inkwell::IntPredicate;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::context::{Context, ContextRef};
use inkwell::llvm_sys::core::LLVMGetSwitchCaseValue;
use inkwell::module::Module;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{
    AnyValueEnum, AsValueRef, BasicValue, BasicValueEnum, BasicValueUse, CallSiteValue, FunctionValue,
    InstructionOpcode, InstructionValue, IntValue, PhiValue, PointerValue,
};

use super::arm::{Branch, branch, called_function, int_operand, operand};
use crate::native::run_outcome_type;
use crate::translation::{assume_empty_outcome, functions_with_outcome};

/// The size of the state, which is the first field of an outcome.
const STATE_BYTES: u64 = 4;

/// Takes the state of an outcome as empty wherever no failure can have reached it, and tells LLVM where that ends.
///
/// A function clears an outcome of its own before it uses it. A caller leaves the outcome empty that it passes on, and
/// nothing but a call that receives it can fill it. LLVM can't rely on that. It keeps the check of a call that it
/// inlined when the callee wrote through an address that could be the outcome as far as LLVM knows. An address that
/// changes in a loop is enough for that.
///
/// The statements for LLVM stand at the end of a function, where a caller that inlines it checks the outcome next.
pub(super) fn settle_outcomes<'context>(
    context: &'context Context,
    module: &Module<'context>,
    target: &CodegenTarget,
    mappings: &CodegenMappings,
) -> Result<(), CodegenFailure> {
    let outcome_type = run_outcome_type(context, target).into();

    let received = functions_with_outcome(module, mappings).collect::<HashMap<_, _>>();

    for function in module.get_functions() {
        let Some(entry) = function.get_first_basic_block() else {
            continue;
        };

        let blocks = OnceCell::new();
        let blocks = || blocks.get_or_init(|| Blocks::starting_at(entry));

        for outcome in local_outcomes(entry, outcome_type) {
            let Some(accesses) = accesses(outcome) else {
                continue;
            };

            if accesses.values().any(|access| access.loads()) {
                OutcomeStates::for_loads(blocks(), &accesses).replace_known_loads();
            }
        }

        if let Some(outcome) = received.get(&function)
            && let Some(accesses) = accesses(*outcome)
        {
            settle_received(module, blocks(), *outcome, &accesses)?;
        }
    }

    Ok(())
}

/// Lets the statements about outcomes stay when LLVM optimizes the functions again at link time.
///
/// A callee knows that no other address leads to its outcome. For LLVM, a statement after a write then only repeats an
/// earlier one, so it goes. A caller can lose that knowledge when it inlines the function, and then it needs the
/// statement. The unit has already used the knowledge, so this takes it away.
pub(super) fn keep_statements(module: &Module<'_>, mappings: &CodegenMappings) {
    for (function, _) in functions_with_outcome(module, mappings) {
        share_outcome(function);
    }
}

/// Stops telling LLVM that no other address leads to the outcome of a function.
fn share_outcome(function: FunctionValue<'_>) {
    let exclusive = Attribute::get_named_enum_kind_id("noalias");
    let outcome = AttributeLoc::Param(function.count_params() - 1);
    let mut next = function.as_global_value().as_pointer_value().get_first_use();

    function.remove_enum_attribute(outcome, exclusive);

    while let Some(function_use) = next {
        next = function_use.get_next_use();

        let call = user(function_use)
            .filter(|user| called_function(*user) == Some(function))
            .and_then(|call| CallSiteValue::try_from(call).ok());

        if let Some(call) = call {
            call.remove_enum_attribute(outcome, exclusive);
        }
    }
}

/// Settles the outcome that a function receives from its caller, which is empty when the function starts.
fn settle_received<'context>(
    module: &Module<'context>,
    blocks: &Blocks<'context>,
    outcome: PointerValue<'context>,
    accesses: &HashMap<InstructionValue<'context>, Access<'context>>,
) -> Result<(), CodegenFailure> {
    let context = module.get_context();
    let states = OutcomeStates::from_start(blocks, accesses, State::empty(&context));

    states.replace_known_loads();

    let builder = context.create_builder();

    for block in states.last_empty_blocks() {
        builder.position_before(&terminator(block));
        assume_empty_outcome(module, &builder, outcome)?;
    }

    Ok(())
}

/// Returns the outcomes that a function has storage of its own for.
fn local_outcomes<'context>(
    entry: BasicBlock<'context>,
    outcome_type: BasicTypeEnum<'context>,
) -> Vec<PointerValue<'context>> {
    entry
        .get_instructions()
        .filter(|instruction| {
            instruction.get_opcode() == InstructionOpcode::Alloca
                && instruction.get_allocated_type() == Ok(outcome_type)
        })
        .map(|allocation| PointerValue::try_from(allocation).expect("an allocation gives an address"))
        .collect()
}

/// What an instruction does with the state of an outcome.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Access<'context> {
    Reads,
    /// Tells LLVM that the state is empty.
    States,
    Writes(IntValue<'context>),
    CanFill,
}

impl Access<'_> {
    fn loads(self) -> bool {
        matches!(self, Self::Reads | Self::States)
    }

    /// Whether what is known afterward doesn't depend on what was known before.
    fn settles(self) -> bool {
        !matches!(self, Self::Reads)
    }
}

/// What is known about the state of an outcome at one point of a function.
#[derive(Clone, Copy, Eq, PartialEq)]
enum State<'context> {
    /// The state is a constant, or a value that the program loaded or merged from the states of several paths.
    Is(IntValue<'context>),
    Unknown,
}

impl<'context> State<'context> {
    fn empty(context: &ContextRef<'context>) -> Self {
        Self::Is(context.i32_type().const_zero())
    }

    fn after(self, instruction: InstructionValue<'context>, access: Access<'context>, empty: Self) -> Self {
        match (access, self) {
            (Access::States, _) => empty,
            (Access::Writes(state), _) => Self::Is(state),
            (Access::Reads, Self::Is(state)) if state.is_const() => self,
            (Access::Reads, _) => Self::Is(IntValue::try_from(instruction).expect("the state is an integer")),
            (Access::CanFill, _) => Self::Unknown,
        }
    }

    /// Returns a higher number for a state of which more is known.
    fn certainty(self) -> u8 {
        match self {
            Self::Is(state) if state.is_const() => 2,
            Self::Is(_) => 1,
            Self::Unknown => 0,
        }
    }

    /// Whether a value is the state.
    fn is(self, value: BasicValueEnum<'context>) -> bool {
        matches!(self, Self::Is(state) if BasicValueEnum::from(state) == value)
    }
}

/// Returns the instructions that access the state, or `None` if the function doesn't only use the outcome directly.
fn accesses<'context>(
    outcome: PointerValue<'context>,
) -> Option<HashMap<InstructionValue<'context>, Access<'context>>> {
    let empty = outcome.get_type().get_context().i32_type().const_zero();
    let mut accesses = HashMap::new();
    let mut pending = vec![(outcome, Some(0))];

    while let Some((address, offset)) = pending.pop() {
        let mut next = address.get_first_use();

        while let Some(address_use) = next {
            next = address_use.get_next_use();

            let user = user(address_use)?;
            let is_behind_state = offset.is_some_and(|offset| offset >= STATE_BYTES);

            let access = match user.get_opcode() {
                InstructionOpcode::GetElementPtr => {
                    let step = constant_step(user);
                    let field = PointerValue::try_from(user).ok()?;

                    pending.push((field, offset.zip(step).and_then(|(offset, step)| offset.checked_add(step))));

                    continue;
                }
                InstructionOpcode::Load if offset == Some(0) && only_supports_statement(user) => Access::States,
                InstructionOpcode::Load if offset == Some(0) && is_state(user) => Access::Reads,
                InstructionOpcode::Load => continue,
                InstructionOpcode::Store if operand(user, 0) == Some(address.into()) => return None,
                InstructionOpcode::Store if is_behind_state => continue,
                InstructionOpcode::Store if offset == Some(0) => written_state(user, empty),
                InstructionOpcode::Store => Access::CanFill,
                InstructionOpcode::Call if keeps(user, address) => return None,
                InstructionOpcode::Call if is_behind_state && is_memory_write(user) => continue,
                InstructionOpcode::Call if offset == Some(0) && clears(user) => Access::Writes(empty),
                InstructionOpcode::Call => Access::CanFill,
                _ => return None,
            };

            accesses.insert(user, access);
        }
    }

    Some(accesses)
}

/// The blocks that a function can reach. Each has a position after the blocks that lead to it unless a loop does.
struct Blocks<'context> {
    order: Vec<BasicBlock<'context>>,
    positions: HashMap<BasicBlock<'context>, usize>,
    /// The positions of the blocks that can run after each block, once for each branch.
    successors: Vec<Vec<usize>>,
    /// The blocks that lead to each block, with the index of the branch among their successors.
    predecessors: Vec<Vec<(usize, usize)>>,
}

impl<'context> Blocks<'context> {
    fn starting_at(entry: BasicBlock<'context>) -> Self {
        let order = in_execution_order(entry);
        let positions = order.iter().copied().zip(0..).collect::<HashMap<_, _>>();

        let successors = order
            .iter()
            .map(|block| successors(*block).map(|successor| positions[&successor]).collect())
            .collect::<Vec<Vec<_>>>();

        let mut predecessors = vec![Vec::new(); order.len()];

        for (position, successors) in successors.iter().enumerate() {
            for (branch, successor) in successors.iter().enumerate() {
                predecessors[*successor].push((position, branch));
            }
        }

        Self { order, positions, successors, predecessors }
    }
}

/// What is known about the state of an outcome in the blocks of a function that need it.
struct OutcomeStates<'blocks, 'context> {
    blocks: &'blocks Blocks<'context>,
    empty: State<'context>,
    /// The instructions that access the state, by the position of their block and in the order in which it runs them.
    accesses: HashMap<usize, Vec<(InstructionValue<'context>, Access<'context>)>>,
    /// What is known in each block, by its position. A block that needs nothing or wasn't followed yet has no entry.
    known: HashMap<usize, BlockStates<'context>>,
}

/// What is known about the state of an outcome in one block.
struct BlockStates<'context> {
    start: State<'context>,
    end: State<'context>,
    /// What is known when the block continues with each of its successors.
    continued: Vec<State<'context>>,
}

impl<'blocks, 'context> OutcomeStates<'blocks, 'context> {
    /// Follows the outcome through the whole function from its state at the start.
    fn from_start(
        blocks: &'blocks Blocks<'context>,
        accesses: &HashMap<InstructionValue<'context>, Access<'context>>,
        start: State<'context>,
    ) -> Self {
        let mut states = Self::new(blocks, accesses);
        let first = states.following(0, start);

        states.known.insert(0, first);
        states.follow([0], |_| true);

        states
    }

    /// Follows the outcome only to the loads of its state.
    ///
    /// A function has an outcome for each of many calls and uses it in a few blocks, so most blocks don't matter.
    fn for_loads(
        blocks: &'blocks Blocks<'context>,
        accesses: &HashMap<InstructionValue<'context>, Access<'context>>,
    ) -> Self {
        let mut states = Self::new(blocks, accesses);
        let needed = states.blocks_before_loads();

        // The state is unknown at the start of the function. Any other block that doesn't need what was known before it
        // settles the state itself.
        let origins = states
            .accesses
            .keys()
            .copied()
            .chain([0])
            .filter(|position| *position == 0 || !needed.contains(position))
            .collect::<BTreeSet<_>>();

        for position in &origins {
            let known = states.following(*position, State::Unknown);

            states.known.insert(*position, known);
        }

        states.follow(origins, |position| needed.contains(&position));

        states
    }

    fn new(
        blocks: &'blocks Blocks<'context>,
        accesses: &HashMap<InstructionValue<'context>, Access<'context>>,
    ) -> Self {
        Self {
            blocks,
            empty: State::empty(&blocks.order[0].get_context()),
            accesses: in_blocks(accesses, blocks),
            known: HashMap::new(),
        }
    }

    /// Returns the blocks that can run before a load without anything that settles the state in between.
    fn blocks_before_loads(&self) -> HashSet<usize> {
        let mut pending = self
            .accesses
            .iter()
            .filter(|(_, accesses)| matches!(accesses.first(), Some((_, Access::Reads))))
            .map(|(position, _)| *position)
            .collect::<Vec<_>>();

        let mut needed = pending.iter().copied().collect::<HashSet<_>>();

        while let Some(position) = pending.pop() {
            for (before, _) in &self.blocks.predecessors[position] {
                let settles = self
                    .accesses
                    .get(before)
                    .is_some_and(|accesses| accesses.iter().any(|(_, access)| access.settles()));

                if !settles && needed.insert(*before) {
                    pending.push(*before);
                }
            }
        }

        needed
    }

    /// Follows the outcome from blocks whose states are known to the blocks after them that need it.
    fn follow(&mut self, known: impl IntoIterator<Item = usize>, needs: impl Fn(usize) -> bool) {
        let blocks = self.blocks;

        let needed_after = |position: usize| {
            blocks.successors[position]
                .iter()
                .copied()
                .filter(|successor| needs(*successor))
        };

        let mut pending = known.into_iter().flat_map(&needed_after).collect::<BTreeSet<_>>();

        // A block waits until the blocks before it are done, unless a loop repeats it. So a block after many others,
        // such as the one in which the function ends, doesn't look at all of them again for each of them.
        while let Some(position) = pending.pop_first() {
            if self.update(position) {
                pending.extend(needed_after(position));
            }
        }
    }

    /// Finds out again what is known in a block, and returns whether that has changed.
    fn update(&mut self, position: usize) -> bool {
        let known = self.known.get(&position).map(|known| known.start);
        let state = self.joined(position);

        // Only a loop can change what several paths have in common. It then has to get less, so that this ends.
        let state = match known {
            Some(known)
                if known != state
                    && state.certainty() >= known.certainty()
                    && self.blocks.predecessors[position].len() > 1 =>
            {
                State::Unknown
            }
            _ => state,
        };

        if known == Some(state) {
            return false;
        }

        let following = self.following(position, state);

        self.known.insert(position, following);

        true
    }

    /// Returns what is known after all blocks that continue with a block.
    fn joined(&self, position: usize) -> State<'context> {
        let mut states = self.blocks.predecessors[position]
            .iter()
            .filter_map(|(before, branch)| Some(self.known.get(before)?.continued[*branch]));

        let first = states.next().expect("a block that runs has a block before it");

        if states.all(|state| state == first) && !is_merged_in(first, self.blocks.order[position]) {
            first
        } else {
            self.merged(position)
        }
    }

    /// Returns the value that merges the states of all blocks that continue with a block.
    fn merged(&self, position: usize) -> State<'context> {
        self.blocks.order[position]
            .get_instructions()
            .map_while(|instruction| PhiValue::try_from(instruction).ok())
            .find(|phi| {
                phi.get_incomings().all(|(value, before)| {
                    let before = self.blocks.positions.get(&before).copied();

                    let Some((before, known)) = before.and_then(|before| Some((before, self.known.get(&before)?)))
                    else {
                        return true;
                    };

                    // LLVM can also merge the loaded value where its test tells which constant it is.
                    known.end.is(value)
                        || self.blocks.successors[before]
                            .iter()
                            .zip(&known.continued)
                            .filter(|(successor, _)| **successor == position)
                            .all(|(_, state)| state.is(value))
                })
            })
            .map_or(State::Unknown, |phi| State::Is(phi.as_basic_value().into_int_value()))
    }

    /// Returns what is known in a block that starts with a state.
    fn following(&self, position: usize, start: State<'context>) -> BlockStates<'context> {
        let end = self
            .accesses
            .get(&position)
            .into_iter()
            .flatten()
            .fold(start, |state, (instruction, access)| {
                state.after(*instruction, *access, self.empty)
            });

        let tested = match end {
            State::Is(state) => tested_states(self.blocks.order[position], state),
            State::Unknown => Vec::new(),
        };

        let continued = self.blocks.successors[position]
            .iter()
            .map(|successor| {
                tested
                    .iter()
                    .find(|(tested, _)| *tested == self.blocks.order[*successor])
                    .map_or(end, |(_, state)| State::Is(*state))
            })
            .collect();

        BlockStates { start, end, continued }
    }

    /// Puts the constants in place of the loads that always give them.
    fn replace_known_loads(&self) {
        for (load, state) in self.settled_loads() {
            IntValue::try_from(load)
                .expect("the state is an integer")
                .replace_all_uses_with(state);

            load.erase_from_basic_block();
        }
    }

    /// Returns the loads whose value is a known constant, and those that only told LLVM about it.
    fn settled_loads(&self) -> Vec<(InstructionValue<'context>, IntValue<'context>)> {
        let mut loads = Vec::new();

        for (position, accesses) in &self.accesses {
            let mut state = self.known_in(*position).start;

            for (instruction, access) in accesses {
                let known = match access {
                    Access::States => self.empty,
                    Access::Reads => state,
                    Access::Writes(_) | Access::CanFill => State::Unknown,
                };

                if let State::Is(value) = known
                    && value.is_const()
                {
                    loads.push((*instruction, value));
                }

                state = state.after(*instruction, *access, self.empty);
            }
        }

        loads
    }

    /// Returns the blocks that end with an empty state before the function returns or before the state gets unknown.
    ///
    /// They have the order of the function, so that the same source always gives the same code.
    fn last_empty_blocks(&self) -> impl Iterator<Item = BasicBlock<'context>> {
        let function = self.blocks.order[0].get_parent().expect("the block belongs to a function");

        function.get_basic_block_iter().filter(move |block| {
            let Some(position) = self.blocks.positions.get(block).copied() else {
                return false;
            };

            let successors = &self.blocks.successors[position];

            self.known_in(position).end == self.empty
                && (successors.is_empty()
                    || successors.iter().any(|successor| self.known_in(*successor).start != self.empty))
        })
    }

    fn known_in(&self, position: usize) -> &BlockStates<'context> {
        self.known
            .get(&position)
            .expect("every block that needs the state was followed")
    }
}

/// Returns the blocks that a function can reach, each after the blocks that lead to it unless a loop does.
fn in_execution_order(entry: BasicBlock<'_>) -> Vec<BasicBlock<'_>> {
    let mut order = Vec::new();
    let mut found = HashSet::from([entry]);
    let mut open = vec![(entry, successors(entry))];

    while let Some((block, successors_left)) = open.last_mut() {
        match successors_left.next() {
            Some(successor) if found.insert(successor) => open.push((successor, successors(successor))),
            Some(_) => {}
            None => {
                order.push(*block);
                open.pop();
            }
        }
    }

    order.reverse();

    order
}

/// Sorts accesses by the position of the block that they belong to. The function can't reach the blocks without one.
fn in_blocks<'context>(
    accesses: &HashMap<InstructionValue<'context>, Access<'context>>,
    blocks: &Blocks<'context>,
) -> HashMap<usize, Vec<(InstructionValue<'context>, Access<'context>)>> {
    accesses
        .keys()
        .map(|instruction| instruction.get_parent().expect("an instruction of a function has a block"))
        .collect::<HashSet<_>>()
        .into_iter()
        .filter_map(|block| {
            let position = *blocks.positions.get(&block)?;

            let accesses = block
                .get_instructions()
                .filter_map(|instruction| Some((instruction, *accesses.get(&instruction)?)))
                .collect();

            Some((position, accesses))
        })
        .collect()
}

/// Whether a state is a value that a block merges, so that it gets a new value when the block starts again.
fn is_merged_in(state: State<'_>, block: BasicBlock<'_>) -> bool {
    match state {
        State::Is(value) => value
            .as_instruction()
            .is_some_and(|value| value.get_opcode() == InstructionOpcode::Phi && value.get_parent() == Some(block)),
        State::Unknown => false,
    }
}

/// Returns the blocks that only run after another one if the state, which is a value that it tests, is one constant.
fn tested_states<'context>(
    block: BasicBlock<'context>,
    state: IntValue<'context>,
) -> Vec<(BasicBlock<'context>, IntValue<'context>)> {
    let terminator = terminator(block);

    let mut tested = if terminator.get_opcode() == InstructionOpcode::Switch {
        if int_operand(terminator, 0) != Some(state) {
            return Vec::new();
        }

        (1..)
            .zip(successors(block).skip(1))
            .map(|(index, successor)| (successor, case_value(terminator, index)))
            .collect()
    } else {
        tested_state(block, state).into_iter().collect::<Vec<_>>()
    };

    tested.retain(|(tested, _)| successors(block).filter(|other| other == tested).count() == 1);

    tested
}

/// Returns the block that a branch only continues with if a value is one constant, with that constant.
fn tested_state<'context>(
    block: BasicBlock<'context>,
    state: IntValue<'context>,
) -> Option<(BasicBlock<'context>, IntValue<'context>)> {
    let Branch::If { condition, holds, fails } = branch(block)? else {
        return None;
    };

    let comparison = condition.as_instruction()?;
    let constant = int_operand(comparison, 1).filter(|constant| constant.is_const())?;

    if int_operand(comparison, 0) != Some(state) {
        return None;
    }

    match comparison.get_icmp_predicate()? {
        IntPredicate::EQ => Some((holds, constant)),
        IntPredicate::NE => Some((fails, constant)),
        _ => None,
    }
}

fn successors(block: BasicBlock<'_>) -> impl Iterator<Item = BasicBlock<'_>> {
    terminator(block).get_operands().filter_map(|operand| operand?.block())
}

fn terminator(block: BasicBlock<'_>) -> InstructionValue<'_> {
    block.get_terminator().expect("a finished block has a terminator")
}

/// Returns the value for which a switch continues with one of its successors. The first successor is the default.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 does not expose the values of a switch")]
fn case_value<'context>(switch: InstructionValue<'context>, successor: u32) -> IntValue<'context> {
    assert_eq!(switch.get_opcode(), InstructionOpcode::Switch, "only a switch has cases");
    assert!(successor > 0, "the default successor has no value");

    // SAFETY: The instruction is a switch and the index belongs to one of its cases, whose value is an integer.
    unsafe { IntValue::new(LLVMGetSwitchCaseValue(switch.as_value_ref(), successor)) }
}

fn is_zero(value: IntValue<'_>) -> bool {
    value.get_zero_extended_constant() == Some(0)
}

fn is_state(load: InstructionValue<'_>) -> bool {
    IntValue::try_from(load).is_ok_and(|state| u64::from(state.get_type().get_bit_width()) == STATE_BYTES * 8)
}

/// Whether the program only loads the state to tell LLVM that it is empty.
fn only_supports_statement(load: InstructionValue<'_>) -> bool {
    fn only_user(value: InstructionValue<'_>) -> Option<InstructionValue<'_>> {
        let first = value.get_first_use()?;

        if first.get_next_use().is_some() {
            None
        } else {
            user(first)
        }
    }

    only_user(load)
        .and_then(only_user)
        .is_some_and(|statement| intrinsic_starts_with(statement, "llvm.assume"))
}

/// Returns what a store to the start of an outcome does with the state.
fn written_state<'context>(store: InstructionValue<'context>, empty: IntValue<'context>) -> Access<'context> {
    match operand(store, 0) {
        Some(BasicValueEnum::IntValue(state)) if state.get_type() == empty.get_type() => Access::Writes(state),
        Some(BasicValueEnum::IntValue(value)) if is_zero(value) && value.get_type().get_bit_width() > 32 => {
            Access::Writes(empty)
        }
        _ => Access::CanFill,
    }
}

/// Whether a call could keep an address that it receives, or passes it on in a way that says nothing about that.
pub(super) fn keeps(call: InstructionValue<'_>, address: PointerValue<'_>) -> bool {
    let captures = Attribute::get_named_enum_kind_id("captures");
    let site = CallSiteValue::try_from(call).expect("a call is a call site");
    let function = called_function(call);

    (0..site.count_arguments())
        .filter(|index| operand(call, *index) == Some(address.into()))
        .map(AttributeLoc::Param)
        .any(|location| {
            ![
                site.get_enum_attribute(location, captures),
                function.and_then(|function| function.get_enum_attribute(location, captures)),
            ]
            .into_iter()
            .flatten()
            .any(|attribute| attribute.get_enum_value() == 0)
        })
}

/// Whether a call writes memory from its first argument on and nothing before it.
fn is_memory_write(call: InstructionValue<'_>) -> bool {
    intrinsic_starts_with(call, "llvm.mem")
}

/// Whether a call fills memory that starts with the state with zeros.
fn clears(call: InstructionValue<'_>) -> bool {
    intrinsic_starts_with(call, "llvm.memset.")
        && int_operand(call, 1).is_some_and(is_zero)
        && int_operand(call, 2)
            .and_then(IntValue::get_zero_extended_constant)
            .is_some_and(|bytes| bytes >= STATE_BYTES)
}

pub(super) fn intrinsic_starts_with(call: InstructionValue<'_>, prefix: &str) -> bool {
    called_function(call).is_some_and(|function| function.get_name().to_bytes().starts_with(prefix.as_bytes()))
}

/// Returns by how many bytes an address calculation moves an address forward, if the program always moves it as far.
pub(super) fn constant_step(calculation: InstructionValue<'_>) -> Option<u64> {
    let element = calculation
        .get_gep_source_element_type()
        .expect("an address calculation has an element type");

    let counts_bytes = matches!(element, BasicTypeEnum::IntType(ty) if ty.get_bit_width() == 8);

    // Another index follows if the calculation selects a field.
    if !counts_bytes || calculation.get_num_operands() != 2 {
        return None;
    }

    int_operand(calculation, 1)?
        .get_sign_extended_constant()
        .and_then(|step| u64::try_from(step).ok())
}

pub(super) fn user(address_use: BasicValueUse<'_>) -> Option<InstructionValue<'_>> {
    match address_use.get_user() {
        AnyValueEnum::ArrayValue(value) => value.as_instruction(),
        AnyValueEnum::IntValue(value) => value.as_instruction(),
        AnyValueEnum::FloatValue(value) => value.as_instruction(),
        AnyValueEnum::PhiValue(value) => Some(value.as_instruction()),
        AnyValueEnum::PointerValue(value) => value.as_instruction(),
        AnyValueEnum::StructValue(value) => value.as_instruction(),
        AnyValueEnum::VectorValue(value) => value.as_instruction(),
        AnyValueEnum::ScalableVectorValue(value) => value.as_instruction(),
        AnyValueEnum::InstructionValue(value) => Some(value),
        AnyValueEnum::FunctionValue(_) | AnyValueEnum::MetadataValue(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Blocks, OutcomeStates, accesses, local_outcomes, settle_received, share_outcome};
    use crate::optimization::fixture;

    const STATEMENT: [&str; 3] = [
        "%outcome.expected = load i32, ptr %outcome, align 4",
        "%outcome.empty = icmp eq i32 %outcome.expected, 0",
        "call void @llvm.assume(i1 %outcome.empty)",
    ];

    #[test]
    fn a_write_through_another_address_does_not_bring_back_a_check() {
        // The address changes in the loop, so LLVM can't tell it from the outcome.
        let instructions = settled(
            "define void @fill(ptr %data, ptr %end, ptr noalias captures(none) %outcome) {
            entry:
                br label %loop
            loop:
                %address = phi ptr [ %data, %entry ], [ %next, %loop ]
                store i32 65, ptr %address
                %state = load i32, ptr %outcome
                %completed = icmp eq i32 %state, 0
                %next = getelementptr i8, ptr %address, i64 4
                %more = icmp ne ptr %next, %end
                %continues = and i1 %completed, %more
                br i1 %continues, label %loop, label %done
            done:
                ret void
            }",
        );

        assert!(instructions.contains("%completed = icmp eq i32 0, 0"), "{instructions}");

        assert!(
            instructions.ends_with(&format!("{}\nret void", STATEMENT.join("\n"))),
            "{instructions}"
        );

        assert_eq!(instructions.matches("load i32, ptr %outcome").count(), 1, "{instructions}");
    }

    #[test]
    fn a_call_that_can_fail_is_checked_once() {
        for check in [
            "%completed = icmp eq i32 %state, 0
            br i1 %completed, label %continue, label %failed",
            "%pending = icmp ne i32 %state, 0
            br i1 %pending, label %failed, label %continue",
            "switch i32 %state, label %failed [
                i32 1, label %failed
                i32 0, label %continue
            ]",
        ] {
            let instructions = settled(&format!(
                "declare void @append(ptr noalias captures(none))

                define i32 @twice(ptr noalias captures(none) %outcome) {{
                    call void @append(ptr noalias captures(none) %outcome)
                    %state = load i32, ptr %outcome
                    {check}
                continue:
                    %again = load i32, ptr %outcome
                    ret i32 %again
                failed:
                    %failure = load i32, ptr %outcome
                    ret i32 %failure
                }}"
            ));

            assert!(instructions.contains("%state = load i32, ptr %outcome"), "{instructions}");
            assert!(instructions.contains("ret i32 0"), "{instructions}");
            assert!(instructions.contains("%failure = load i32, ptr %outcome"), "{instructions}");
        }
    }

    #[test]
    fn a_state_that_two_paths_merge_is_known_where_it_is_tested() {
        let instructions = settled(
            "declare void @grow(ptr noalias captures(none))

            define void @push(i1 %full, ptr %end, ptr noalias captures(none) %outcome) {
            entry:
                br i1 %full, label %grows, label %fits
            grows:
                call void @grow(ptr noalias captures(none) %outcome)
                %grown = load i32, ptr %outcome
                br label %join
            fits:
                br label %join
            join:
                %state = phi i32 [ %grown, %grows ], [ 0, %fits ]
                %completed = icmp eq i32 %state, 0
                br i1 %completed, label %writes, label %failed
            writes:
                store i32 65, ptr %end
                ret void
            failed:
                ret void
            }",
        );

        let (_, written) = instructions
            .split_once("store i32 65")
            .expect("the write stays in the function");

        let (written, failed) = written.split_once("ret void").expect("the function returns after the write");

        assert!(written.contains("@llvm.assume"), "{instructions}");
        assert!(!failed.contains("@llvm.assume"), "{instructions}");
    }

    #[test]
    fn a_failure_that_the_function_reports_itself_is_known_where_the_paths_meet() {
        let instructions = settled(
            "define i32 @check(i1 %holds, ptr noalias captures(none) %outcome) {
            entry:
                br i1 %holds, label %join, label %fails
            fails:
                store i32 2, ptr %outcome
                br label %join
            join:
                %state = phi i32 [ 0, %entry ], [ 2, %fails ]
                switch i32 %state, label %failed [ i32 0, label %completed i32 2, label %panicked ]
            completed:
                %empty = load i32, ptr %outcome
                ret i32 %empty
            panicked:
                %failure = load i32, ptr %outcome
                ret i32 %failure
            failed:
                ret i32 1
            }",
        );

        assert!(instructions.contains("ret i32 0"), "{instructions}");
        assert!(instructions.contains("ret i32 2"), "{instructions}");
    }

    #[test]
    fn a_state_that_the_first_path_does_not_have_is_known_after_the_test() {
        let instructions = settled(
            "define i32 @check(i1 %fails, ptr noalias captures(none) %outcome) {
            entry:
                br i1 %fails, label %failed, label %holds
            failed:
                store i32 2, ptr %outcome
                br label %join
            holds:
                br label %join
            join:
                %state = phi i32 [ 2, %failed ], [ 0, %holds ]
                %completed = icmp eq i32 %state, 0
                br i1 %completed, label %adds, label %panicked
            adds:
                br label %next
            next:
                %empty = load i32, ptr %outcome
                ret i32 %empty
            panicked:
                ret i32 1
            }",
        );

        assert!(instructions.contains("ret i32 0"), "{instructions}");
    }

    #[test]
    fn a_state_of_an_earlier_round_is_not_the_merged_one() {
        // The value that the loop merges is zero in the first round and that of the round before in each other one.
        let instructions = settled(
            "declare void @step(ptr noalias captures(none))

            define i32 @steps(ptr noalias captures(none) %outcome) {
            entry:
                br label %loop
            loop:
                %earlier = phi i32 [ 0, %entry ], [ %last, %loop ]
                %last = phi i32 [ 0, %entry ], [ %state, %loop ]
                call void @step(ptr noalias captures(none) %outcome)
                %state = load i32, ptr %outcome, align 4
                %completed = icmp eq i32 %earlier, 0
                br i1 %completed, label %loop, label %done
            done:
                ret i32 %state
            }",
        );

        let (_, repeated) = instructions
            .split_once("%earlier = phi")
            .expect("the loop stays in the function");

        assert!(!repeated.contains("@llvm.assume"), "{instructions}");
    }

    #[test]
    fn an_outcome_of_the_function_itself_is_known_from_where_it_is_cleared() {
        let instructions = fixture::rewritten(
            "declare void @finish(ptr captures(none))

            define i32 @finishes(ptr %count) {
                %outcome = alloca i32, align 4
                %before = load i32, ptr %outcome, align 4
                store i32 0, ptr %outcome, align 4
                store atomic i32 %before, ptr %count seq_cst, align 4
                %cleared = load i32, ptr %outcome, align 4
                call void @finish(ptr captures(none) %outcome)
                %state = load i32, ptr %outcome, align 4
                %sum = add i32 %cleared, %state
                ret i32 %sum
            }",
            |module| {
                let function = module.get_function("finishes").expect("the fixture defines the function");

                let entry = function.get_first_basic_block().expect("the function has a body");

                let [outcome] = local_outcomes(entry, module.get_context().i32_type().into())[..] else {
                    panic!("the function has storage for one outcome");
                };

                let accesses = accesses(outcome).expect("the function only uses the outcome directly");

                OutcomeStates::for_loads(&Blocks::starting_at(entry), &accesses).replace_known_loads();

                Ok(())
            },
        )
        .join("\n");

        assert!(instructions.contains("%before = load i32, ptr %outcome"), "{instructions}");
        assert!(instructions.contains("%sum = add i32 0, %state"), "{instructions}");
    }

    #[test]
    fn a_failure_of_the_function_itself_stays_visible() {
        let instructions = settled(
            "define i32 @reserve(i1 %fits, ptr noalias captures(none) %outcome) {
                br i1 %fits, label %join, label %failed
            failed:
                store i32 2, ptr %outcome
                br label %join
            join:
                %state = load i32, ptr %outcome
                ret i32 %state
            }",
        );

        assert!(
            instructions.ends_with("%state = load i32, ptr %outcome, align 4\nret i32 %state"),
            "{instructions}"
        );
    }

    #[test]
    fn an_outcome_that_a_call_can_keep_is_always_checked() {
        let function = "declare void @keep(ptr)
            declare void @other()

            define i32 @lend(ptr %outcome) {
                call void @keep(ptr %outcome)
                store i32 0, ptr %outcome, align 4
                call void @other()
                %state = load i32, ptr %outcome, align 4
                ret i32 %state
            }";

        assert_eq!(settled(function), fixture::rewritten(function, |_| Ok(())).join("\n"));
    }

    #[test]
    fn a_statement_after_a_write_stays_when_llvm_optimizes_the_function_again() {
        let function = "define void @store(ptr %end, ptr noalias captures(none) %outcome) {
                %before = load i32, ptr %outcome
                %empty_before = icmp eq i32 %before, 0
                call void @llvm.assume(i1 %empty_before)
                store i32 65, ptr %end
                %after = load i32, ptr %outcome
                %empty_after = icmp eq i32 %after, 0
                call void @llvm.assume(i1 %empty_after)
                ret void
            }

            define void @fill(ptr %data, ptr %outcome) {
                call void @store(ptr %data, ptr noalias captures(none) %outcome)
                ret void
            }";

        let statements = |keeps: bool| {
            let instructions = fixture::rewritten(function, |module| {
                if keeps {
                    share_outcome(module.get_function("store").expect("the fixture defines the function"));
                }

                fixture::machine().run_passes(module, "function(early-cse<memssa>),inline,function(early-cse<memssa>)")
            });

            instructions.join("\n").matches("@llvm.assume").count()
        };

        // Each function has a statement on both sides of its write.
        assert_eq!(statements(true), 4);
        assert_eq!(statements(false), 2);
    }

    /// Returns the instructions of the only function with a body, whose last parameter is the outcome.
    fn settled(function: &str) -> String {
        fixture::rewritten(function, |module| {
            let function = module
                .get_functions()
                .find(|function| function.count_basic_blocks() > 0)
                .expect("the fixture defines a function");

            let outcome = function
                .get_last_param()
                .expect("the function receives an outcome")
                .into_pointer_value();

            let Some(accesses) = accesses(outcome) else {
                return Ok(());
            };

            let entry = function.get_first_basic_block().expect("the function has a body");

            settle_received(module, &Blocks::starting_at(entry), outcome, &accesses)
        })
        .join("\n")
    }
}
