//! Removes checks for failures that can't have happened.

use std::collections::{HashMap, HashSet};

use bray_codegen::{CodegenFailure, CodegenMappings};
use inkwell::IntPredicate;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::llvm_sys::core::LLVMGetSwitchCaseValue;
use inkwell::module::Module;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{
    AnyValueEnum, AsValueRef, BasicValue, BasicValueEnum, BasicValueUse, CallSiteValue, FunctionValue,
    InstructionOpcode, InstructionValue, IntValue, PointerValue,
};

use super::arm::{Branch, branch, called_function, int_operand, operand};
use crate::translation::{assume_empty_outcome, functions_with_outcome};

/// The size of the state, which is the first field of an outcome.
const STATE_BYTES: u64 = 4;

/// Takes the state of an outcome as empty wherever no failure can have reached it, and tells LLVM where that ends.
///
/// A caller leaves the outcome empty that it passes on, and nothing but a call that receives it can fill it. LLVM
/// can't rely on that. It keeps the check of a call that it inlined when the callee wrote through an address that could
/// be the outcome as far as LLVM knows. An address that changes in a loop is enough for that.
///
/// The statements for LLVM stand at the end of a function, where a caller that inlines it checks the outcome next.
pub(super) fn settle_outcomes(module: &Module<'_>, mappings: &CodegenMappings) -> Result<(), CodegenFailure> {
    for (function, outcome) in functions_with_outcome(module, mappings) {
        settle_outcome(module, function, outcome)?;
    }

    Ok(())
}

fn settle_outcome<'context>(
    module: &Module<'context>,
    function: FunctionValue<'context>,
    outcome: PointerValue<'context>,
) -> Result<(), CodegenFailure> {
    let Some(states) = OutcomeStates::of(function, outcome) else {
        return Ok(());
    };

    for load in states.settled_loads() {
        let state = IntValue::try_from(load).expect("the state is an integer");

        state.replace_all_uses_with(state.get_type().const_zero());
        load.erase_from_basic_block();
    }

    let builder = module.get_context().create_builder();

    for block in states.last_empty_blocks() {
        builder.position_before(&terminator(block));
        assume_empty_outcome(module, &builder, outcome)?;
    }

    Ok(())
}

/// What an instruction does with the state of an outcome.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Access {
    Reads,
    /// Tells LLVM that the state is empty.
    States,
    Empties,
    CanFill,
}

/// What is known about the state of an outcome at one point of a function.
#[derive(Clone, Copy, Eq, PartialEq)]
enum State<'context> {
    Empty,
    /// The state still has the value that the program loaded.
    Loaded(IntValue<'context>),
    Unknown,
}

impl<'context> State<'context> {
    fn after(self, instruction: InstructionValue<'context>, access: Access) -> Self {
        match (access, self) {
            (Access::States | Access::Empties, _) | (Access::Reads, Self::Empty) => Self::Empty,
            (Access::Reads, _) => Self::Loaded(IntValue::try_from(instruction).expect("the state is an integer")),
            (Access::CanFill, _) => Self::Unknown,
        }
    }
}

/// Returns the instructions that access the state, or `None` if the function doesn't only use the outcome directly.
fn accesses(outcome: PointerValue<'_>) -> Option<HashMap<InstructionValue<'_>, Access>> {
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
                InstructionOpcode::Store if offset == Some(0) && stores_zero(user) => Access::Empties,
                InstructionOpcode::Store => Access::CanFill,
                InstructionOpcode::Call if keeps(user, address) => return None,
                InstructionOpcode::Call if is_behind_state && is_memory_write(user) => continue,
                InstructionOpcode::Call if offset == Some(0) && clears(user) => Access::Empties,
                InstructionOpcode::Call => Access::CanFill,
                _ => return None,
            };

            accesses.insert(user, access);
        }
    }

    Some(accesses)
}

/// What is known about the state of an outcome throughout a function.
struct OutcomeStates<'context> {
    function: FunctionValue<'context>,
    /// The instructions that access the state, in the order in which their block runs them.
    accesses: HashMap<BasicBlock<'context>, Vec<(InstructionValue<'context>, Access)>>,
    /// What is known at the start of each block that the function can reach.
    starts: HashMap<BasicBlock<'context>, State<'context>>,
}

impl<'context> OutcomeStates<'context> {
    /// Returns `None` if the function doesn't only use the outcome directly.
    fn of(function: FunctionValue<'context>, outcome: PointerValue<'context>) -> Option<Self> {
        let entry = function.get_first_basic_block().expect("the function has a body");

        let mut states = Self {
            function,
            accesses: in_blocks(&accesses(outcome)?),
            starts: HashMap::from([(entry, State::Empty)]),
        };

        let mut pending = vec![entry];

        // A state only changes from a known one to an unknown one, so this ends.
        while let Some(block) = pending.pop() {
            for (successor, state) in continued_states(block, states.end(block)) {
                let known = states.starts.get(&successor).copied();

                let joined = match known {
                    Some(known) if known != state => State::Unknown,
                    _ => state,
                };

                if known != Some(joined) {
                    states.starts.insert(successor, joined);
                    pending.push(successor);
                }
            }
        }

        Some(states)
    }

    /// Returns the loads whose value is known, and those that only told LLVM about it.
    fn settled_loads(&self) -> Vec<InstructionValue<'context>> {
        let mut loads = Vec::new();

        for (block, accesses) in &self.accesses {
            let Some(mut state) = self.starts.get(block).copied() else {
                continue;
            };

            for (instruction, access) in accesses {
                if *access == Access::States || (*access == Access::Reads && state == State::Empty) {
                    loads.push(*instruction);
                }

                state = state.after(*instruction, *access);
            }
        }

        loads
    }

    /// Returns the blocks that end with an empty state before the function returns or before the state gets unknown.
    ///
    /// They have the order of the function, so that the same source always gives the same code.
    fn last_empty_blocks(&self) -> impl Iterator<Item = BasicBlock<'context>> {
        self.function.get_basic_block_iter().filter(|block| {
            if !self.starts.contains_key(block) || self.end(*block) != State::Empty {
                return false;
            }

            let mut successors = successors(*block).peekable();

            successors.peek().is_none() || successors.any(|successor| self.starts[&successor] != State::Empty)
        })
    }

    fn end(&self, block: BasicBlock<'context>) -> State<'context> {
        self.accesses
            .get(&block)
            .into_iter()
            .flatten()
            .fold(self.starts[&block], |state, (instruction, access)| {
                state.after(*instruction, *access)
            })
    }
}

/// Sorts accesses by the block that they belong to.
fn in_blocks<'context>(
    accesses: &HashMap<InstructionValue<'context>, Access>,
) -> HashMap<BasicBlock<'context>, Vec<(InstructionValue<'context>, Access)>> {
    accesses
        .keys()
        .map(|instruction| instruction.get_parent().expect("an instruction of a function has a block"))
        .collect::<HashSet<_>>()
        .into_iter()
        .map(|block| {
            let accesses = block
                .get_instructions()
                .filter_map(|instruction| Some((instruction, *accesses.get(&instruction)?)))
                .collect();

            (block, accesses)
        })
        .collect()
}

/// Returns the blocks that can run after a block, with what is known at their start.
fn continued_states<'context>(
    block: BasicBlock<'context>,
    end: State<'context>,
) -> impl Iterator<Item = (BasicBlock<'context>, State<'context>)> {
    let emptied = match end {
        State::Loaded(state) => successor_without_failure(block, state),
        State::Empty | State::Unknown => None,
    };

    successors(block).map(move |successor| {
        (
            successor,
            if emptied == Some(successor) {
                State::Empty
            } else {
                end
            },
        )
    })
}

/// Returns the block that only runs after another one if the loaded state is empty.
fn successor_without_failure<'context>(
    block: BasicBlock<'context>,
    state: IntValue<'context>,
) -> Option<BasicBlock<'context>> {
    let terminator = terminator(block);

    let successor = if terminator.get_opcode() == InstructionOpcode::Switch {
        if int_operand(terminator, 0) != Some(state) {
            return None;
        }

        (1..)
            .zip(successors(block).skip(1))
            .find(|(index, _)| is_zero_case(terminator, *index))?
            .1
    } else {
        let Branch::If { condition, holds, fails } = branch(block)? else {
            return None;
        };

        let comparison = condition.as_instruction()?;

        if int_operand(comparison, 0) != Some(state) || !int_operand(comparison, 1).is_some_and(is_zero) {
            return None;
        }

        match comparison.get_icmp_predicate()? {
            IntPredicate::EQ => holds,
            IntPredicate::NE => fails,
            _ => return None,
        }
    };

    (successors(block).filter(|other| *other == successor).count() == 1).then_some(successor)
}

fn successors(block: BasicBlock<'_>) -> impl Iterator<Item = BasicBlock<'_>> {
    terminator(block).get_operands().filter_map(|operand| operand?.block())
}

fn terminator(block: BasicBlock<'_>) -> InstructionValue<'_> {
    block.get_terminator().expect("a finished block has a terminator")
}

/// Whether a switch continues with one of its successors when its value is zero. The first successor is the default.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 does not expose the values of a switch")]
fn is_zero_case(switch: InstructionValue<'_>, successor: u32) -> bool {
    assert_eq!(switch.get_opcode(), InstructionOpcode::Switch, "only a switch has cases");
    assert!(successor > 0, "the default successor has no value");

    // SAFETY: The instruction is a switch and the index belongs to one of its cases, whose value is an integer.
    is_zero(unsafe { IntValue::new(LLVMGetSwitchCaseValue(switch.as_value_ref(), successor)) })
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

fn stores_zero(store: InstructionValue<'_>) -> bool {
    match operand(store, 0) {
        Some(BasicValueEnum::IntValue(value)) => is_zero(value) && value.get_type().get_bit_width() >= 32,
        _ => false,
    }
}

/// Whether a call could keep an address that it receives, or passes it on in a way that says nothing about that.
fn keeps(call: InstructionValue<'_>, address: PointerValue<'_>) -> bool {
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

fn intrinsic_starts_with(call: InstructionValue<'_>, prefix: &str) -> bool {
    called_function(call).is_some_and(|function| function.get_name().to_bytes().starts_with(prefix.as_bytes()))
}

/// Returns by how many bytes an address calculation moves an address forward, if the program always moves it as far.
fn constant_step(calculation: InstructionValue<'_>) -> Option<u64> {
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

fn user(address_use: BasicValueUse<'_>) -> Option<InstructionValue<'_>> {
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
    use super::settle_outcome;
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

            settle_outcome(module, function, outcome)
        })
        .join("\n")
    }
}
