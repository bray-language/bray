//! Runs loops that only add up values without checks first, in groups of rounds that a proof covers.

use std::collections::HashMap;

use bray_codegen::CodegenFailure;
use inkwell::IntPredicate;
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::module::Module;
use inkwell::types::IntType;
use inkwell::values::{AnyValue, BasicValue, BasicValueEnum, InstructionOpcode, InstructionValue, IntValue, PhiValue};

use super::super::arm::{Branch, branch, int_operand, operand};
use super::super::choice::{Predecessors, incoming, replace_terminator};
use super::super::elements::Elements;
use super::recognition::{Sum, SumLoop, marks_inlined_code, passed_value};
use crate::translation::llvm;

/// How many rounds run without checks before a proof that none of their sums overflowed. A power of two.
///
/// The proof takes as long as a few rounds, so longer groups would save almost nothing. They would fail for smaller
/// values.
const ROUNDS: u64 = 1024;

/// The fewest rounds that make up for the proof. Shorter loops run with their checks.
const FEWEST_ROUNDS: u64 = 32;

/// Runs loops that only add up values in groups of rounds without checks.
///
/// A check after each addition stops LLVM from adding several values at once. So a copy of the loop runs first, which
/// adds without checks and collects how large the values are. Small values cannot overflow within one group of rounds.
/// When a value or the sum before the group is too large for this proof, the original loop repeats the group with all of
/// its checks. It also continues with the last rounds, so everything after the loop stays the same.
///
/// The copy can read elements that follow the first overflow, where the program itself would have stopped. So a group
/// only starts if all elements that it reads exist. Otherwise the original loop runs its rounds.
pub(in crate::optimization) fn add_in_groups(module: &Module<'_>) -> Result<(), CodegenFailure> {
    for function in module.get_functions() {
        let predecessors = Predecessors::of(function);

        for block in function.get_basic_blocks() {
            if let Some(sums) = SumLoop::starting_at(block, &predecessors) {
                sums.add_in_groups(module)?;
            }
        }
    }

    Ok(())
}

impl<'context> SumLoop<'context> {
    /// Puts the copy that adds without checks in front of the loop.
    fn add_in_groups(self, module: &Module<'context>) -> Result<(), CodegenFailure> {
        let context = module.get_context();
        let builder = context.create_builder();
        let header = self.blocks[0];

        let group = context.prepend_basic_block(header, "sum.group");
        let starts = context.prepend_basic_block(header, "sum.starts");

        let copies = self
            .blocks
            .iter()
            .map(|_| context.prepend_basic_block(header, "sum.adds"))
            .collect::<Vec<_>>();

        let proof = context.prepend_basic_block(header, "sum.proof");

        self.enter(&builder, group)?;

        builder.position_at_end(group);

        let before = self
            .phis
            .iter()
            .map(|phi| {
                let before = llvm(builder.build_phi(phi.as_basic_value().get_type(), "before"))?;

                before.add_incoming(&[(&incoming(*phi, self.entry), self.entry)]);

                Ok((phi.as_instruction(), before))
            })
            .collect::<Result<HashMap<_, _>, CodegenFailure>>()?;

        let counter = before[&self.rounds.counter.as_instruction()].as_basic_value().into_int_value();
        let ty = counter.get_type();
        let rest = llvm(builder.build_int_sub(self.rounds.end, counter, "rest"))?;
        let continues = llvm(builder.build_int_compare(self.rounds.continues, counter, self.rounds.end, "continues"))?;

        let suffices =
            llvm(builder.build_int_compare(IntPredicate::UGE, rest, ty.const_int(FEWEST_ROUNDS, false), "suffices"))?;

        let runs = llvm(builder.build_and(continues, suffices, "runs"))?;

        llvm(builder.build_conditional_branch(runs, starts, header))?;
        builder.position_at_end(starts);

        let rounds = ty.const_int(ROUNDS, false);
        let is_last = llvm(builder.build_int_compare(IntPredicate::ULT, rest, rounds, "is.last"))?;
        let length = llvm(builder.build_select(is_last, rest, rounds, "length"))?.into_int_value();
        let end = llvm(builder.build_int_add(counter, length, "end"))?;

        let exist = self.build_reads_check(&builder, &before, length)?;

        llvm(builder.build_conditional_branch(exist, copies[0], header))?;

        let mut copy = Copy::new(&self, &builder);

        let leaving = copy.build(&before, starts, &copies, end, proof)?;
        let Copy { values, bounds, .. } = copy;

        builder.position_at_end(proof);

        let mut proven = context.bool_type().const_all_ones();

        for (sum, bound) in self.sums.iter().zip(bounds) {
            let start = before[&sum.phi.as_instruction()].as_basic_value().into_int_value();
            let holds = sum.build_proof(&builder, start, bound)?;

            proven = llvm(builder.build_and(proven, holds, "proven"))?;
        }

        llvm(builder.build_conditional_branch(proven, group, header))?;

        for phi in &self.phis {
            before[&phi.as_instruction()].add_incoming(&[(&values[&phi.as_instruction()], proof)]);
        }

        self.continue_from(&builder, &before, &[&[group, starts, proof], leaving.as_slice()].concat())
    }

    /// Computes whether all elements exist that as many rounds as `length` read.
    fn build_reads_check(
        &self,
        builder: &Builder<'context>,
        before: &HashMap<InstructionValue<'context>, PhiValue<'context>>,
        length: IntValue<'context>,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        let mut first_round = Copy::new(self, builder);

        first_round
            .values
            .extend(before.iter().map(|(phi, before)| (*phi, before.as_basic_value())));

        let calculations = self
            .blocks
            .iter()
            .flat_map(|block| block.get_instructions())
            .filter(|instruction| self.calculations.contains(instruction));

        for instruction in calculations {
            first_round.build_instruction(instruction, &mut Vec::new())?;
        }

        let mut exist = builder
            .get_insert_block()
            .expect("the builder has a block")
            .get_context()
            .bool_type()
            .const_all_ones();

        for read in &self.reads {
            let exists = read.build_check(builder, length, |value| first_round.value(value.into()).into_int_value())?;

            exist = llvm(builder.build_and(exist, exists, "exist"))?;
        }

        Ok(exist)
    }

    /// Lets what leads to the loop lead to its first group instead.
    fn enter(&self, builder: &Builder<'context>, group: BasicBlock<'context>) -> Result<(), CodegenFailure> {
        let target = |block| {
            if block == self.blocks[0] {
                group
            } else {
                block
            }
        };

        replace_terminator(builder, self.entry, |builder| {
            match branch(self.entry).expect("a branch leads to the loop") {
                Branch::Always(_) => builder.build_unconditional_branch(group),
                Branch::If { condition, holds, fails } => {
                    builder.build_conditional_branch(condition, target(holds), target(fails))
                }
            }
        })
    }

    /// Lets the loop continue with the values `before` the group that the `sources` could not finish.
    fn continue_from(
        &self,
        builder: &Builder<'context>,
        before: &HashMap<InstructionValue<'context>, PhiValue<'context>>,
        sources: &[BasicBlock<'context>],
    ) -> Result<(), CodegenFailure> {
        let latch = *self.blocks.last().expect("a loop has a block");

        for phi in &self.phis {
            builder.position_before(&phi.as_instruction());

            let continued = llvm(builder.build_phi(phi.as_basic_value().get_type(), "continued"))?;
            let value = before[&phi.as_instruction()].as_basic_value();

            for source in sources {
                continued.add_incoming(&[(&value, *source)]);
            }

            continued.add_incoming(&[(&incoming(*phi, latch), latch)]);
            phi.replace_all_uses_with(&continued);
        }

        for phi in &self.phis {
            phi.as_instruction().erase_from_basic_block();
        }

        Ok(())
    }
}

/// The copy of a loop that adds without checks.
struct Copy<'loops, 'context> {
    sums: &'loops SumLoop<'context>,
    builder: &'loops Builder<'context>,
    /// What stands for each value of the loop.
    values: HashMap<InstructionValue<'context>, BasicValueEnum<'context>>,
    /// All bits of the values that each sum adds, unless their type is small enough.
    bounds: Vec<Option<PhiValue<'context>>>,
}

impl<'loops, 'context> Copy<'loops, 'context> {
    fn new(sums: &'loops SumLoop<'context>, builder: &'loops Builder<'context>) -> Self {
        Self {
            sums,
            builder,
            values: HashMap::new(),
            bounds: Vec::new(),
        }
    }

    /// Fills the blocks of the copy, and returns those that leave it before its last round.
    fn build(
        &mut self,
        before: &HashMap<InstructionValue<'context>, PhiValue<'context>>,
        entry: BasicBlock<'context>,
        copies: &[BasicBlock<'context>],
        end: IntValue<'context>,
        proof: BasicBlock<'context>,
    ) -> Result<Vec<BasicBlock<'context>>, CodegenFailure> {
        let header = self.sums.blocks[0];
        let mut leaving = Vec::new();

        self.builder.position_at_end(copies[0]);

        for phi in &self.sums.phis {
            let copied = llvm(self.builder.build_phi(phi.as_basic_value().get_type(), "copied"))?;

            copied.add_incoming(&[(&before[&phi.as_instruction()].as_basic_value(), entry)]);
            self.values.insert(phi.as_instruction(), copied.as_basic_value());
        }

        for sum in &self.sums.sums {
            let ty = sum.added().get_type();

            let bound = (!sum.adds_small_values())
                .then(|| llvm(self.builder.build_phi(ty, "bound")))
                .transpose()?;

            if let Some(bound) = bound {
                bound.add_incoming(&[(&ty.const_zero(), entry)]);
            }

            self.bounds.push(bound);
        }

        let mut bounds = Vec::new();

        for (index, block) in self.sums.blocks.iter().enumerate() {
            let next = copies[(index + 1) % copies.len()];

            self.builder.position_at_end(copies[index]);

            for instruction in block.get_instructions().filter(|instruction| !instruction.is_terminator()) {
                self.build_instruction(instruction, &mut bounds)?;
            }

            if *block == header {
                let counter = self.value(self.sums.rounds.counter.as_basic_value()).into_int_value();
                let continues = self.sums.rounds.continues;
                let continues = llvm(self.builder.build_int_compare(continues, counter, end, "continues"))?;

                llvm(self.builder.build_conditional_branch(continues, next, proof))?;

                continue;
            }

            match branch(*block).expect("a block of the loop ends with a branch") {
                Branch::If { condition, fails, .. } if !self.sums.checks_a_sum(*block) => {
                    let condition = self.value(condition.into()).into_int_value();
                    let following = self.sums.blocks.get(index + 1).copied().unwrap_or(header);

                    let [holds, fails] = if fails == following {
                        [header, next]
                    } else {
                        [next, header]
                    };

                    llvm(self.builder.build_conditional_branch(condition, holds, fails))?;
                    leaving.push(copies[index]);
                }
                _ => {
                    llvm(self.builder.build_unconditional_branch(next))?;
                }
            }
        }

        let latch = *self.sums.blocks.last().expect("a loop has a block");
        let last = *copies.last().expect("a loop has a block");

        for phi in &self.sums.phis {
            let next = self.value(incoming(*phi, latch));

            PhiValue::try_from(
                self.values[&phi.as_instruction()]
                    .as_instruction_value()
                    .expect("a phi is copied"),
            )
            .expect("a phi is copied as one")
            .add_incoming(&[(&next, last)]);
        }

        for (phi, bound) in self.bounds.iter().flatten().zip(bounds) {
            phi.add_incoming(&[(&bound, last)]);
        }

        Ok(leaving)
    }

    /// Copies an instruction, or adds without its check.
    fn build_instruction(
        &mut self,
        instruction: InstructionValue<'context>,
        bounds: &mut Vec<IntValue<'context>>,
    ) -> Result<(), CodegenFailure> {
        if self.sums.starts_a_round(instruction)
            || Elements::stated_by(instruction).is_some()
            || marks_inlined_code(instruction)
        {
            return Ok(());
        }

        if let Some(value) = passed_value(instruction, &self.sums.blocks) {
            self.values.insert(instruction, self.value(value));

            return Ok(());
        }

        let sum = self
            .sums
            .sums
            .iter()
            .zip(self.bounds.iter().copied())
            .find(|(sum, _)| sum.computes(instruction));

        let Some((sum, bound)) = sum else {
            let copied = instruction.explicit_clone();

            for index in 0..instruction.get_num_operands() {
                if let Some(value) = operand(instruction, index) {
                    copied.set_operand(index, self.value(value));
                }
            }

            // A check of the loop may be what keeps this result in range, and the copy has no checks.
            if matches!(
                copied.get_opcode(),
                InstructionOpcode::Add | InstructionOpcode::Sub | InstructionOpcode::Mul | InstructionOpcode::Shl
            ) {
                copied
                    .set_no_unsigned_wrap_flag(false)
                    .and_then(|()| copied.set_no_signed_wrap_flag(false))
                    .expect("integer arithmetic has overflow flags");
            }

            self.builder.insert_instruction(&copied, None);

            if let Ok(value) = BasicValueEnum::try_from(copied.as_any_value_enum()) {
                self.values.insert(instruction, value);
            }

            return Ok(());
        };

        if instruction != sum.addition.check {
            return Ok(());
        }

        let total = self.value(sum.addition.operands[sum.total].into()).into_int_value();
        let added = self.value(sum.added().into()).into_int_value();

        let result = llvm(if sum.addition.adds() {
            self.builder.build_int_add(total, added, "total")
        } else {
            self.builder.build_int_sub(total, added, "total")
        })?;

        if let Some(bound) = bound {
            let shifted = llvm(self.builder.build_int_add(added, sum.smallest_offset(), "shifted"))?;
            let bound = bound.as_basic_value().into_int_value();

            bounds.push(llvm(self.builder.build_or(bound, shifted, "bound"))?);
        }

        for previous in &sum.addition.results {
            self.values.insert(*previous, result.into());
        }

        Ok(())
    }

    fn value(&self, value: BasicValueEnum<'context>) -> BasicValueEnum<'context> {
        value
            .as_instruction_value()
            .and_then(|instruction| self.values.get(&instruction).copied())
            .unwrap_or(value)
    }
}

impl<'context> Sum<'context> {
    /// How many bits a value may have, so that a group of rounds adds at most half of the range of the sum.
    fn value_bits(&self) -> u32 {
        self.added().get_type().get_bit_width() - 1 - ROUNDS.ilog2()
    }

    /// Whether the type of the added values already limits them enough.
    fn adds_small_values(&self) -> bool {
        is_small(self.added(), self.value_bits() - 1, self.addition.is_signed())
    }

    /// What makes every signed value that is small enough positive.
    fn smallest_offset(&self) -> IntValue<'context> {
        let offset = if self.addition.is_signed() {
            1 << (self.value_bits() - 1)
        } else {
            0
        };

        self.added().get_type().const_int(offset, false)
    }

    /// Computes whether no sum of a group could overflow, from the sum before it and all bits of its values.
    fn build_proof(
        &self,
        builder: &Builder<'context>,
        start: IntValue<'context>,
        bound: Option<PhiValue<'context>>,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        let ty = start.get_type();
        let width = ty.get_bit_width();

        let offset = if self.addition.is_signed() {
            1 << (width - 2)
        } else {
            0
        };

        let start = llvm(builder.build_int_add(start, ty.const_int(offset, false), "start"))?;
        let has_room = build_is_below(builder, start, ty, width - 1)?;

        let Some(bound) = bound else {
            return Ok(has_room);
        };

        let are_small = build_is_below(builder, bound.as_basic_value().into_int_value(), ty, self.value_bits())?;

        llvm(builder.build_and(has_room, are_small, "holds"))
    }
}

/// Computes whether an unsigned value only uses its lowest `bits`.
fn build_is_below<'context>(
    builder: &Builder<'context>,
    value: IntValue<'context>,
    ty: IntType<'context>,
    bits: u32,
) -> Result<IntValue<'context>, CodegenFailure> {
    llvm(builder.build_int_compare(IntPredicate::ULT, value, ty.const_int(1 << bits, false), "is.below"))
}

/// Whether a value always fits in `bits`, next to its sign if it has one.
fn is_small(value: IntValue<'_>, bits: u32, is_signed: bool) -> bool {
    if let Some(constant) = value.get_sign_extended_constant() {
        return (constant >= 0 || is_signed) && constant.unsigned_abs() < 1 << bits;
    }

    let Some(instruction) = value.as_instruction_value() else {
        return false;
    };

    let is_small_operand =
        |index| int_operand(instruction, index).is_some_and(|value| is_small(value, bits, is_signed));

    let source_bits = || int_operand(instruction, 0).map_or(u32::MAX, |value| value.get_type().get_bit_width());

    match instruction.get_opcode() {
        InstructionOpcode::ZExt => source_bits() <= bits,
        InstructionOpcode::SExt => is_signed && source_bits() <= bits,
        InstructionOpcode::Select => is_small_operand(1) && is_small_operand(2),
        InstructionOpcode::Freeze => is_small_operand(0),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::add_in_groups;
    use crate::optimization::fixture::rewritten;

    /// Adds up values that only have a check for an overflow, with places for more instructions in each round.
    const LOOP: &str = "define i64 @total(ptr %values, i64 %length, i64 %start) {
            br label %round
        round:
            %index = phi i64 [ 0, %0 ], [ %next, %continues ]
            %total = phi i64 [ %start, %0 ], [ %sum, %continues ]
            %runs = icmp ult i64 %index, %length
            br i1 %runs, label %adds, label %ends
        adds:
            %bytes = mul i64 %length, 8
            call void @llvm.assume(i1 true) [\"dereferenceable\"(ptr %values, i64 %bytes)]
            %address = getelementptr i64, ptr %values, i64 %index
            %value = load i64, ptr %address
            %checked = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %total, i64 %value)
            %overflows = extractvalue { i64, i1 } %checked, 1
            br i1 %overflows, label %fails, label %continues
        continues:
            %sum = extractvalue { i64, i1 } %checked, 0
            %next = add nuw i64 %index, 1
            br label %round
        ends:
            ret i64 %total
        fails:
            call void @fail()
            unreachable
        }";

    #[test]
    fn a_loop_of_checked_sums_first_adds_without_checks() {
        let instructions = rewritten(LOOP, add_in_groups);

        for expected in [
            "%total10 = add i64 %copied8, %3",
            "%bound11 = or i64 %bound, %shifted",
            "br i1 %proven, label %sum.group, label %round",
        ] {
            assert!(
                instructions.iter().any(|instruction| instruction == expected),
                "{expected}: {instructions:#?}"
            );
        }
    }

    #[test]
    fn the_original_loop_keeps_its_check() {
        let instructions = rewritten(LOOP, add_in_groups);

        let checks = instructions
            .iter()
            .filter(|instruction| instruction.contains("@llvm.uadd.with.overflow"))
            .count();

        assert_eq!(checks, 1, "{instructions:#?}");
    }

    #[test]
    fn a_group_only_starts_if_all_of_its_elements_exist() {
        let instructions = rewritten(LOOP, add_in_groups);

        for expected in [
            "%needed = mul i64 %length6, 8",
            "%rest7 = sub i64 %1, %offset",
            "%starts.inside = icmp ule i64 %offset, %1",
            "%ends.inside = icmp uge i64 %rest7, %needed",
            "br i1 %exist, label %sum.adds, label %round",
        ] {
            assert!(
                instructions.iter().any(|instruction| instruction == expected),
                "{expected}: {instructions:#?}"
            );
        }
    }

    #[test]
    fn values_of_a_small_type_need_no_bound() {
        let source = LOOP.replace("getelementptr i64", "getelementptr i8").replace(
            "%value = load i64, ptr %address",
            "%byte = load i8, ptr %address\n%value = zext i8 %byte to i64",
        );

        let instructions = rewritten(&source, add_in_groups);

        assert!(is_in_groups(&instructions), "{instructions:#?}");

        assert!(
            !instructions.iter().any(|instruction| instruction.contains(" or i64 ")),
            "{instructions:#?}"
        );
    }

    #[test]
    fn a_marker_of_an_inlined_function_does_not_stop_groups() {
        let read = "%value = load i64, ptr %address";

        let marked = LOOP.replace(
            read,
            &format!("call void @llvm.experimental.noalias.scope.decl(metadata !0)\n{read}"),
        );

        let source = format!("{marked}\n!0 = !{{!1}}\n!1 = distinct !{{!1, !2}}\n!2 = distinct !{{!2}}");

        let instructions = rewritten(&source, add_in_groups);

        assert!(is_in_groups(&instructions), "{instructions:#?}");
    }

    #[test]
    fn loops_that_cannot_add_several_values_at_once_stay_the_same() {
        let read = "%value = load i64, ptr %address";
        let address = "getelementptr i64, ptr %values, i64 %index";
        let elements = "call void @llvm.assume(i1 true) [\"dereferenceable\"(ptr %values, i64 %bytes)]";
        let start_of_round = "%runs = icmp ult i64 %index, %length";

        for (reason, source) in [
            ("a write", LOOP.replace(read, &format!("{read}\nstore i64 1, ptr %values"))),
            ("a call", LOOP.replace(read, &format!("{read}\ncall void @fail()"))),
            (
                "a volatile read",
                LOOP.replace(read, "%value = load volatile i64, ptr %address"),
            ),
            ("memory of unknown size", LOOP.replace(elements, "")),
            (
                "a size that the round reads first",
                LOOP.replace("%bytes = mul i64 %length, 8", "%bytes = load i64, ptr %values"),
            ),
            (
                "elements that exist after an addition without an overflow",
                LOOP.replace(elements, "")
                    .replace("%next = add", &format!("{elements}\n%next = add")),
            ),
            (
                "an index that can wrap around",
                LOOP.replace(
                    "%address =",
                    "%short = trunc i64 %index to i8\n%long = zext i8 %short to i64\n%address =",
                )
                .replace(address, "getelementptr i64, ptr %values, i64 %long"),
            ),
            (
                "a fixed place that a round reads after its addition",
                LOOP.replace("%next = add", "%limit = load i64, ptr %values\n%next = add"),
            ),
            (
                "values that are not next to each other",
                LOOP.replace("i64, ptr %values, i64 %index", "[2 x i64], ptr %values, i64 %index"),
            ),
            (
                "an address that depends on a value",
                LOOP.replace(read, "%place = load ptr, ptr %address\n%value = load i64, ptr %place"),
            ),
            (
                "a product of 64-bit values",
                LOOP.replace(read, "%read = load i64, ptr %address\n%value = mul i64 %read, %read"),
            ),
            (
                "a number of rounds that depends on the sum",
                LOOP.replace(start_of_round, "%runs = icmp ult i64 %total, %length"),
            ),
            (
                "a value that depends on the sum",
                LOOP.replace(read, "%read = load i64, ptr %address\n%value = xor i64 %read, %total"),
            ),
        ] {
            assert_ne!(source, LOOP, "{reason} changes the loop");

            let instructions = rewritten(&source, add_in_groups);

            assert!(!is_in_groups(&instructions), "{reason}: {instructions:#?}");
        }
    }

    fn is_in_groups(instructions: &[String]) -> bool {
        instructions.iter().any(|instruction| instruction.contains("%sum.group"))
    }
}
