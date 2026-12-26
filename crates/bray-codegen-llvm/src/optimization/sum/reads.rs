//! Makes sure that a group of rounds only reads elements that exist.

use std::collections::HashSet;

use bray_codegen::CodegenFailure;
use inkwell::IntPredicate;
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::values::{BasicValue, BasicValueEnum, InstructionOpcode, InstructionValue, IntValue};

use super::super::arm::{int_operand, operand};
use super::super::elements::Elements;
use super::recognition::{contains, element_bytes, passed_on, passed_value};
use crate::translation::llvm;

/// A read of the next element of a slice or an array in each round.
pub(super) struct Read<'context> {
    /// The indexes that lead from the first element to this one, with the size of what they count.
    indexes: Vec<(IntValue<'context>, u64)>,
    /// The size of all elements.
    all: IntValue<'context>,
    /// The size of this element.
    size: u64,
}

impl<'context> Read<'context> {
    /// Returns the read that an instruction does, if its address starts at some of the known `elements`.
    pub(super) fn of(
        load: InstructionValue<'context>,
        size: u64,
        elements: &[Elements<'context>],
        blocks: &[BasicBlock<'context>],
    ) -> Option<Self> {
        let mut address = passed_on(operand(load, 0)?, blocks);
        let mut indexes = Vec::new();

        let known = loop {
            if let Some(known) = elements.iter().find(|known| BasicValueEnum::from(known.start) == address) {
                break known;
            }

            let calculation = address
                .as_instruction_value()
                .filter(|instruction| instruction.get_opcode() == InstructionOpcode::GetElementPtr)?;

            if calculation.get_num_operands() != 2 {
                return None;
            }

            indexes.push((int_operand(calculation, 1)?, element_bytes(calculation)?.try_into().ok()?));

            address = passed_on(operand(calculation, 0)?, blocks);
        };

        // An index of another type would be extended or cut first.
        let counts_bytes = indexes.iter().all(|(index, _)| index.get_type() == known.bytes.get_type());

        (counts_bytes && !contains(blocks, known.start.into())).then_some(Self { indexes, all: known.bytes, size })
    }

    /// The values that decide which elements the first round of a group reads.
    fn values(&self) -> impl Iterator<Item = IntValue<'context>> {
        self.indexes.iter().map(|(index, _)| *index).chain([self.all])
    }

    /// Computes whether as many elements as there are `rounds` exist from this one on.
    pub(super) fn build_check(
        &self,
        builder: &Builder<'context>,
        rounds: IntValue<'context>,
        value: impl Fn(IntValue<'context>) -> IntValue<'context>,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        let all = value(self.all);
        let ty = all.get_type();
        let mut offset = ty.const_zero();

        for (index, size) in &self.indexes {
            let distance = llvm(builder.build_int_mul(value(*index), ty.const_int(*size, false), "distance"))?;

            offset = llvm(builder.build_int_add(offset, distance, "offset"))?;
        }

        let rounds = llvm(builder.build_int_cast_sign_flag(rounds, ty, false, "rounds"))?;
        let needed = llvm(builder.build_int_mul(rounds, ty.const_int(self.size, false), "needed"))?;
        let rest = llvm(builder.build_int_sub(all, offset, "rest"))?;
        let starts_inside = llvm(builder.build_int_compare(IntPredicate::ULE, offset, all, "starts.inside"))?;
        let ends_inside = llvm(builder.build_int_compare(IntPredicate::UGE, rest, needed, "ends.inside"))?;

        llvm(builder.build_and(starts_inside, ends_inside, "exists"))
    }
}

/// Returns the instructions of the loop that the checks of `reads` need, if they can run before a round.
pub(super) fn calculations<'context>(
    reads: &[Read<'context>],
    blocks: &[BasicBlock<'context>],
    starts_a_round: impl Fn(InstructionValue<'context>) -> bool,
) -> Option<HashSet<InstructionValue<'context>>> {
    let mut calculations = HashSet::new();

    let mut waiting = reads
        .iter()
        .flat_map(Read::values)
        .map(BasicValueEnum::from)
        .collect::<Vec<_>>();

    while let Some(value) = waiting.pop() {
        let Some(instruction) = value.as_instruction_value().filter(|_| contains(blocks, value)) else {
            continue;
        };

        if starts_a_round(instruction) || !calculations.insert(instruction) {
            continue;
        }

        if let Some(source) = passed_value(instruction, blocks) {
            waiting.push(source);

            continue;
        }

        match instruction.get_opcode() {
            InstructionOpcode::Add
            | InstructionOpcode::Sub
            | InstructionOpcode::Mul
            | InstructionOpcode::Shl
            | InstructionOpcode::ZExt
            | InstructionOpcode::SExt
            | InstructionOpcode::Trunc => {
                waiting.extend(instruction.get_operands().filter_map(|operand| operand?.value()));
            }
            // Reading memory before the round is what the check has to prevent.
            _ => return None,
        }
    }

    Some(calculations)
}
