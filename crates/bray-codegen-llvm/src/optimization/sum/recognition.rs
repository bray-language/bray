//! Finds loops that only add up values.

use std::collections::{HashMap, HashSet};

use inkwell::basic_block::BasicBlock;
use inkwell::types::{AnyTypeEnum, BasicTypeEnum};
use inkwell::values::{BasicValue, BasicValueEnum, InstructionOpcode, InstructionValue, IntValue, PhiValue};
use inkwell::{AtomicOrdering, IntPredicate};

use super::super::address::intrinsic_starts_with;
use super::super::arm::{Branch, CheckedAddition, branch, int_operand, is_harmless, operand};
use super::super::choice::{Predecessors, incoming};
use super::super::elements::Elements;
use super::reads::{Read, calculations};

// The checks of the additions are a small part of the work of a longer loop, so a copy without them would mostly make
// the program larger.

/// The most instructions of a loop that is worth a copy.
const LONGEST_LOOP: usize = 64;

/// The most blocks of a loop that is worth a copy.
const MOST_BLOCKS: usize = 16;

/// A loop without branches inside, which writes nothing and whose number of rounds is known when it starts.
pub(super) struct SumLoop<'context> {
    /// The blocks in the order in which they run.
    pub(super) blocks: Vec<BasicBlock<'context>>,
    /// What each round changes.
    pub(super) phis: Vec<PhiValue<'context>>,
    /// The only block outside the loop that leads to it.
    pub(super) entry: BasicBlock<'context>,
    pub(super) rounds: Rounds<'context>,
    pub(super) sums: Vec<Sum<'context>>,
    /// What the loop reads, except from fixed places.
    pub(super) reads: Vec<Read<'context>>,
    /// The instructions that decide which elements the first round of a group reads.
    pub(super) calculations: HashSet<InstructionValue<'context>>,
}

/// The condition at the start of each round.
pub(super) struct Rounds<'context> {
    /// Increases by one in each round.
    pub(super) counter: PhiValue<'context>,
    /// How the counter compares with its end while the loop continues.
    pub(super) continues: IntPredicate,
    pub(super) end: IntValue<'context>,
}

/// A value that each round only changes by one checked addition or subtraction.
pub(super) struct Sum<'context> {
    pub(super) phi: PhiValue<'context>,
    pub(super) addition: CheckedAddition<'context>,
    /// Which operand of the addition is the sum so far.
    pub(super) total: usize,
}

impl<'context> SumLoop<'context> {
    /// Returns the loop that starts with a block, if its sums are all that keeps LLVM from using vector instructions.
    pub(super) fn starting_at(header: BasicBlock<'context>, predecessors: &Predecessors<'context>) -> Option<Self> {
        let phis = phis(header).collect::<Vec<_>>();

        let [first, second] = *predecessors.leading_to(header) else {
            return None;
        };

        if phis.is_empty() || first == second {
            return None;
        }

        let (blocks, entry) = rounds_through(header, first, predecessors)
            .map(|blocks| (blocks, second))
            .or_else(|| Some((rounds_through(header, second, predecessors)?, first)))?;

        if blocks
            .iter()
            .flat_map(|block| block.get_instructions())
            .nth(LONGEST_LOOP)
            .is_some()
        {
            return None;
        }

        branch(entry)?;

        let latch = *blocks.last()?;

        let mut steps = Vec::new();
        let mut totals = Vec::new();

        for phi in &phis {
            match constant_step(*phi, passed_on(incoming(*phi, latch), &blocks)) {
                Some(step) => steps.push((*phi, step)),
                None => totals.push(*phi),
            }
        }

        let rounds = Rounds::of(&blocks, &steps)?;
        let mut sums = Vec::new();
        let mut conditions = Vec::new();

        for (block, next) in blocks.iter().zip(blocks.iter().skip(1).chain([&header])) {
            let Branch::If { condition, holds, fails } = branch(*block)? else {
                continue;
            };

            if holds == fails {
                return None;
            }

            if *block == header {
                continue;
            }

            match CheckedAddition::new(*block, condition).filter(|_| fails == *next) {
                Some(addition) => sums.push(Sum::of(addition, &totals, &blocks, latch)?),
                None => conditions.push(condition),
            }
        }

        let mut sums = Self {
            blocks,
            phis,
            entry,
            rounds,
            sums,
            reads: Vec::new(),
            calculations: HashSet::new(),
        };

        if sums.sums.is_empty() || sums.sums.len() != totals.len() {
            return None;
        }

        sums.reads = sums.check_that_it_only_adds(&steps, &conditions)?;
        sums.calculations = calculations(&sums.reads, &sums.blocks, |instruction| sums.starts_a_round(instruction))?;

        Some(sums)
    }

    /// Returns what the loop reads if it only reads and adds values, and the sums do not decide what else it does.
    ///
    /// A group of rounds reads on after an overflow, where the program itself would have stopped. So every read has to be
    /// one of the elements of a slice or an array, or from a fixed place that the first round reads before any addition.
    fn check_that_it_only_adds(
        &self,
        steps: &[(PhiValue<'context>, i64)],
        conditions: &[IntValue<'context>],
    ) -> Option<Vec<Read<'context>>> {
        // How much the values change in each round that LLVM knows for several rounds at once. The loop writes nothing,
        // so what it reads from a fixed place stays the same too.
        let mut steps = steps
            .iter()
            .map(|(phi, step)| (phi.as_instruction(), Some(*step)))
            .collect::<HashMap<_, _>>();

        let mut totals = self.sums.iter().flat_map(Sum::partial_results).collect::<HashSet<_>>();

        let step_of = |value: BasicValueEnum<'context>, steps: &HashMap<_, _>| match value.as_instruction_value() {
            Some(instruction) if contains(&self.blocks, value) => steps.get(&instruction).copied(),
            _ => Some(Some(0)),
        };

        let instructions = self
            .blocks
            .iter()
            .flat_map(|block| block.get_instructions())
            .filter(|instruction| !instruction.is_terminator() && !self.starts_a_round(*instruction));

        let mut elements = Vec::new();
        let mut reads = Vec::new();

        for instruction in instructions {
            if self.sums.iter().any(|sum| sum.computes(instruction)) {
                continue;
            }

            if let Some(stated) = Elements::stated_by(instruction) {
                if self.always_reaches(instruction) {
                    elements.push(stated);
                }

                continue;
            }

            if marks_inlined_code(instruction) {
                continue;
            }

            let operands = match passed_value(instruction, &self.blocks) {
                Some(value) => vec![value],
                None => instruction.get_operands().filter_map(|operand| operand?.value()).collect(),
            };

            let follows_a_total = operands
                .iter()
                .any(|operand| operand.as_instruction_value().is_some_and(|operand| totals.contains(&operand)));

            if follows_a_total {
                // The only other use of a sum is the operand of its addition.
                if !matches!(instruction.get_opcode(), InstructionOpcode::Freeze | InstructionOpcode::Phi) {
                    return None;
                }

                totals.insert(instruction);

                continue;
            }

            let known = operands
                .iter()
                .map(|operand| step_of(*operand, &steps))
                .collect::<Option<Vec<_>>>();

            match instruction.get_opcode() {
                InstructionOpcode::Load
                    if instruction.get_volatile() == Ok(false)
                        && instruction.get_atomic_ordering() == Ok(AtomicOrdering::NotAtomic) =>
                {
                    match known.as_deref()? {
                        [Some(0)] if self.always_reaches(instruction) => {
                            steps.insert(instruction, Some(0));
                        }
                        // Vector instructions only read values next to each other.
                        [Some(step)] if *step != 0 && Some(*step) == bytes(instruction) => {
                            let size = (*step).try_into().expect("a type has a positive size");

                            reads.push(Read::of(instruction, size, &elements, &self.blocks)?);
                        }
                        _ => return None,
                    }
                }
                // Common processors cannot multiply several 64-bit values at once, so adding them faster does not help.
                InstructionOpcode::Mul if known.is_none() && bytes(instruction) == Some(8) => return None,
                InstructionOpcode::Mul
                | InstructionOpcode::GetElementPtr
                | InstructionOpcode::Freeze
                | InstructionOpcode::Phi => {
                    steps.extend(known.map(|known| (instruction, self.step_after(instruction, &known))));
                }
                InstructionOpcode::Call => return None,
                _ if is_harmless(instruction) => {
                    steps.extend(known.map(|known| (instruction, self.step_after(instruction, &known))));
                }
                _ => return None,
            }
        }

        let adds_a_total = self
            .sums
            .iter()
            .any(|sum| sum.added().as_instruction_value().is_some_and(|added| totals.contains(&added)));

        let known_conditions = conditions
            .iter()
            .all(|condition| step_of((*condition).into(), &steps).is_some());

        (!adds_a_total && known_conditions).then_some(reads)
    }

    /// Whether an instruction holds what a round changes.
    pub(super) fn starts_a_round(&self, instruction: InstructionValue<'context>) -> bool {
        self.phis.iter().any(|phi| phi.as_instruction() == instruction)
    }

    pub(super) fn checks_a_sum(&self, block: BasicBlock<'context>) -> bool {
        self.sums.iter().any(|sum| sum.addition.block == block)
    }

    /// Whether the first round reaches an instruction, whatever the values are.
    fn always_reaches(&self, instruction: InstructionValue<'context>) -> bool {
        let block = instruction.get_parent().expect("an instruction of a loop is in a block");

        self.blocks
            .iter()
            .take_while(|previous| **previous != block)
            .all(|previous| *previous == self.blocks[0] || matches!(branch(*previous), Some(Branch::Always(_))))
    }

    /// Returns how much a result changes in each round when its operands change by `steps`, unless that varies.
    fn step_after(&self, instruction: InstructionValue<'context>, steps: &[Option<i64>]) -> Option<i64> {
        if steps.iter().all(|step| *step == Some(0)) {
            return Some(0);
        }

        // Only the counter is known to stay below its end, so only it cannot wrap around before an extension.
        let extends_the_counter = |continues| {
            self.rounds.continues == continues && operand(instruction, 0) == Some(self.rounds.counter.as_basic_value())
        };

        let constant = |index| int_operand(instruction, index)?.get_sign_extended_constant();

        match (instruction.get_opcode(), steps) {
            (InstructionOpcode::Add, [left, right]) => (*left)?.checked_add((*right)?),
            (InstructionOpcode::Sub, [left, right]) => (*left)?.checked_sub((*right)?),
            (InstructionOpcode::Mul, [step, _]) => (*step)?.checked_mul(constant(1)?),
            (InstructionOpcode::Shl, [step, _]) => {
                (*step)?.checked_mul(1_i64.checked_shl(constant(1)?.try_into().ok()?)?)
            }
            (InstructionOpcode::GetElementPtr, [address, index]) => {
                (*index)?.checked_mul(element_bytes(instruction)?)?.checked_add((*address)?)
            }
            (InstructionOpcode::ZExt, [step]) if extends_the_counter(IntPredicate::ULT) => *step,
            (InstructionOpcode::SExt, [step]) if extends_the_counter(IntPredicate::SLT) => *step,
            (InstructionOpcode::Phi, [step]) => *step,
            _ => None,
        }
    }
}

impl<'context> Rounds<'context> {
    /// Recognizes the condition of a loop that counts up to a fixed end.
    fn of(blocks: &[BasicBlock<'context>], steps: &[(PhiValue<'context>, i64)]) -> Option<Self> {
        let header = blocks[0];
        let next = *blocks.get(1).unwrap_or(&header);

        let Branch::If { condition, holds, fails } = branch(header)? else {
            return None;
        };

        let comparison = condition.as_instruction_value()?;
        let predicate = comparison.get_icmp_predicate()?;

        let predicate = match (holds == next, fails == next) {
            (true, false) => predicate,
            (false, true) => opposite(predicate),
            _ => return None,
        };

        let [left, right] = [int_operand(comparison, 0)?, int_operand(comparison, 1)?];

        [(left, predicate, right), (right, swapped(predicate), left)]
            .into_iter()
            .find_map(|(counter, continues, end)| {
                let (phi, _) = *steps
                    .iter()
                    .find(|(phi, step)| *step == 1 && phi.as_basic_value() == BasicValueEnum::from(counter))?;

                let has_room = end.get_type().get_bit_width() >= 32;

                let is_fixed = end
                    .as_instruction_value()
                    .and_then(|end| end.get_parent())
                    .is_none_or(|block| !blocks.contains(&block));

                let goes_up = matches!(continues, IntPredicate::ULT | IntPredicate::SLT | IntPredicate::NE);

                (has_room && is_fixed && goes_up).then_some(Self { counter: phi, continues, end })
            })
    }
}

impl<'context> Sum<'context> {
    /// Returns the sum that an addition of the loop continues.
    fn of(
        mut addition: CheckedAddition<'context>,
        totals: &[PhiValue<'context>],
        blocks: &[BasicBlock<'context>],
        latch: BasicBlock<'context>,
    ) -> Option<Self> {
        addition.find_results(blocks);

        let phi = *totals
            .iter()
            .find(|phi| addition.returns(passed_on(incoming(**phi, latch), blocks)))?;

        let total = addition
            .operands
            .iter()
            .position(|operand| BasicValueEnum::from(unfrozen(*operand)) == phi.as_basic_value())?;

        let has_room = matches!(addition.operands[0].get_type().get_bit_width(), 32 | 64);

        // Unsigned values that become smaller usually end near zero, which leaves no room for a proof.
        let is_provable = addition.adds() || (addition.is_signed() && total == 0);

        (has_room && is_provable).then_some(Self { phi, addition, total })
    }

    /// The value that a round adds or subtracts.
    pub(super) fn added(&self) -> IntValue<'context> {
        self.addition.operands[1 - self.total]
    }

    /// The values that the loop may not use for anything but the sum.
    fn partial_results(&self) -> impl Iterator<Item = InstructionValue<'context>> {
        self.addition.results.iter().copied().chain([self.phi.as_instruction()])
    }

    /// Whether an instruction belongs to the addition or to its check.
    pub(super) fn computes(&self, instruction: InstructionValue<'context>) -> bool {
        let check = self.addition.check;

        instruction == check
            || self.addition.results.contains(&instruction)
            || (instruction.get_opcode() == InstructionOpcode::ExtractValue
                && operand(instruction, 0).and_then(|value| value.as_instruction_value()) == Some(check))
    }
}

/// Returns the blocks of a loop in the order in which every round without an overflow runs through them.
fn rounds_through<'context>(
    header: BasicBlock<'context>,
    latch: BasicBlock<'context>,
    predecessors: &Predecessors<'context>,
) -> Option<Vec<BasicBlock<'context>>> {
    let mut members = vec![header];
    let mut waiting = vec![latch];

    while let Some(block) = waiting.pop() {
        if members.contains(&block) {
            continue;
        }

        let sources = predecessors.leading_to(block);

        // A block that nothing leads to is the start of the function, so the search has left the loop.
        if sources.is_empty() || members.len() == MOST_BLOCKS {
            return None;
        }

        members.push(block);
        waiting.extend(sources);
    }

    let mut blocks = vec![header];

    loop {
        let block = *blocks.last()?;

        let next = match branch(block)? {
            Branch::Always(next) => next,
            Branch::If { condition, fails, .. } if CheckedAddition::new(block, condition).is_some() => fails,
            Branch::If { holds, fails, .. } => match (members.contains(&holds), members.contains(&fails)) {
                (true, false) => holds,
                (false, true) => fails,
                _ => return None,
            },
        };

        if next == header {
            return Some(blocks);
        }

        if blocks.contains(&next) || !members.contains(&next) {
            return None;
        }

        blocks.push(next);
    }
}

/// Whether a value comes from one of the blocks.
pub(super) fn contains<'context>(blocks: &[BasicBlock<'context>], value: BasicValueEnum<'context>) -> bool {
    value
        .as_instruction_value()
        .and_then(|instruction| instruction.get_parent())
        .is_some_and(|block| blocks.contains(&block))
}

/// Returns the value that an instruction only passes on from the block before it in the loop.
pub(super) fn passed_value<'context>(
    instruction: InstructionValue<'context>,
    blocks: &[BasicBlock<'context>],
) -> Option<BasicValueEnum<'context>> {
    let phi = PhiValue::try_from(instruction).ok()?;
    let block = instruction.get_parent()?;
    let previous = blocks.iter().zip(blocks.iter().skip(1)).find(|(_, next)| **next == block)?.0;

    Some(incoming(phi, *previous))
}

/// Returns where a value comes from that blocks of the loop pass on.
pub(super) fn passed_on<'context>(
    mut value: BasicValueEnum<'context>,
    blocks: &[BasicBlock<'context>],
) -> BasicValueEnum<'context> {
    while let Some(source) = value
        .as_instruction_value()
        .and_then(|instruction| passed_value(instruction, blocks))
    {
        value = source;
    }

    value
}

fn phis<'context>(block: BasicBlock<'context>) -> impl Iterator<Item = PhiValue<'context>> {
    block
        .get_instructions()
        .map_while(|instruction| PhiValue::try_from(instruction).ok())
}

/// Returns how much a value changes in each round, if that is always the same.
fn constant_step<'context>(phi: PhiValue<'context>, next: BasicValueEnum<'context>) -> Option<i64> {
    let next = next.as_instruction_value()?;

    if operand(next, 0) != Some(phi.as_basic_value()) || next.get_num_operands() != 2 {
        return None;
    }

    let step = int_operand(next, 1)?.get_sign_extended_constant()?;

    match next.get_opcode() {
        InstructionOpcode::Add => Some(step),
        InstructionOpcode::GetElementPtr => step.checked_mul(element_bytes(next)?),
        _ => None,
    }
}

/// Returns the size of the elements that an address calculation counts, if they are integers.
pub(super) fn element_bytes(instruction: InstructionValue<'_>) -> Option<i64> {
    let element = instruction
        .get_gep_source_element_type()
        .expect("an address calculation has an element type");

    match element {
        BasicTypeEnum::IntType(ty) => Some(i64::from(ty.get_bit_width() / 8)),
        _ => None,
    }
}

/// Returns the size of an integer result.
fn bytes(instruction: InstructionValue<'_>) -> Option<i64> {
    match instruction.get_type() {
        AnyTypeEnum::IntType(ty) => Some(i64::from(ty.get_bit_width() / 8)),
        _ => None,
    }
}

fn unfrozen(value: IntValue<'_>) -> IntValue<'_> {
    value
        .as_instruction_value()
        .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Freeze)
        .and_then(|instruction| int_operand(instruction, 0))
        .unwrap_or(value)
}

/// Returns the comparison that holds exactly when another one does not.
const fn opposite(predicate: IntPredicate) -> IntPredicate {
    match predicate {
        IntPredicate::EQ => IntPredicate::NE,
        IntPredicate::NE => IntPredicate::EQ,
        IntPredicate::UGT => IntPredicate::ULE,
        IntPredicate::UGE => IntPredicate::ULT,
        IntPredicate::ULT => IntPredicate::UGE,
        IntPredicate::ULE => IntPredicate::UGT,
        IntPredicate::SGT => IntPredicate::SLE,
        IntPredicate::SGE => IntPredicate::SLT,
        IntPredicate::SLT => IntPredicate::SGE,
        IntPredicate::SLE => IntPredicate::SGT,
    }
}

/// Returns the same comparison for operands in the other order.
const fn swapped(predicate: IntPredicate) -> IntPredicate {
    match predicate {
        IntPredicate::EQ | IntPredicate::NE => predicate,
        IntPredicate::UGT => IntPredicate::ULT,
        IntPredicate::UGE => IntPredicate::ULE,
        IntPredicate::ULT => IntPredicate::UGT,
        IntPredicate::ULE => IntPredicate::UGE,
        IntPredicate::SGT => IntPredicate::SLT,
        IntPredicate::SGE => IntPredicate::SLE,
        IntPredicate::SLT => IntPredicate::SGT,
        IntPredicate::SLE => IntPredicate::SGE,
    }
}

/// Whether LLVM left an instruction where it inlined a function. It does nothing, and its operand is no value.
pub(super) fn marks_inlined_code(instruction: InstructionValue<'_>) -> bool {
    intrinsic_starts_with(instruction, "llvm.experimental.noalias.scope.decl")
}
