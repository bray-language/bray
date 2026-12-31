//! Keeps values in registers although a call that rarely runs needs their address.

use std::collections::HashSet;

use bray_codegen::CodegenFailure;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{BasicMetadataValueEnum, CallSiteValue, FunctionValue, InstructionValue};

use super::storage::{Uses, storages};
use crate::machine::LlvmTargetMachine;
use crate::pointer::build_offset_pointer;
use crate::translation::llvm;

/// The largest storage that is worth a copy for a rare call.
const COPIED_BYTES: u64 = 128;

/// Gives calls that rarely run a copy of the storage whose address they need.
///
/// LLVM keeps a value in registers only if no call needs its address. The cleanup after a failure does, and so a value
/// went through memory for a failure that never happens.
pub(super) fn copy_for_rare_calls<'context>(
    context: &'context Context,
    module: &Module<'context>,
    machine: &LlvmTargetMachine,
) -> Result<(), CodegenFailure> {
    let target_data = machine.target_data();

    for function in module.get_functions() {
        let often = blocks_that_run_often(function);

        for storage in storages(function).collect::<Vec<_>>() {
            let allocation = storage.as_instruction().expect("a storage is an allocation");
            let bytes = target_data.get_abi_size(&allocation.get_allocated_type().expect("an allocation has a type"));

            if bytes > COPIED_BYTES {
                continue;
            }

            let Some(uses) = Uses::of(storage).filter(|uses| only_rare_calls(uses, &often)) else {
                continue;
            };

            copy_for_calls(context, allocation, bytes, &uses)?;
        }
    }

    Ok(())
}

/// Copies a storage of `bytes` bytes before each call that needs its address, and back after it.
///
/// All calls share one copy. When one call follows another, LLVM sees that the copy still has the value.
fn copy_for_calls<'context>(
    context: &'context Context,
    allocation: InstructionValue<'context>,
    bytes: u64,
    uses: &Uses<'context>,
) -> Result<(), CodegenFailure> {
    let storage = uses.addresses[0].pointer;
    let ty = allocation.get_allocated_type().expect("an allocation has a type");
    let alignment = allocation.get_alignment().expect("an allocation has an alignment");
    let size = context.i64_type().const_int(bytes, false);
    let builder = context.create_builder();

    builder.position_before(&allocation);

    let copy = llvm(builder.build_alloca(ty, "rare"))?;

    copy.as_instruction()
        .expect("a storage is an allocation")
        .set_alignment(alignment)
        .expect("the alignment comes from an allocation");

    for (call, index, address) in &uses.calls {
        let offset = address.offset.expect("a copy needs addresses with a known place");
        let offset = context.i64_type().const_int(offset, false);

        builder.position_before(call);
        llvm(builder.build_memcpy(copy, alignment, storage, alignment, size))?;

        let argument = llvm(build_offset_pointer(context, &builder, copy, offset, "rare"))?;

        assert!(call.set_operand(*index, argument), "the call has the argument");

        builder.position_before(&call.get_next_instruction().expect("a call does not end a block"));
        llvm(builder.build_memcpy(storage, alignment, copy, alignment, size))?;
    }

    Ok(())
}

/// Whether calls need the address of the storage, but none of them in a block that runs `often`.
fn only_rare_calls<'context>(uses: &Uses<'context>, often: &HashSet<BasicBlock<'context>>) -> bool {
    !uses.calls.is_empty()
        && uses.addresses.iter().all(|address| address.offset.is_some())
        && uses
            .calls
            .iter()
            .all(|(call, ..)| !often.contains(&call.get_parent().expect("a call is in a block")))
}

/// Returns the given blocks and those that control reaches from them without `avoided` and without a branch that it
/// almost never takes.
pub(super) fn reached_often<'context>(
    mut pending: Vec<BasicBlock<'context>>,
    avoided: &HashSet<BasicBlock<'context>>,
) -> HashSet<BasicBlock<'context>> {
    let mut reached = HashSet::new();

    while let Some(block) = pending.pop() {
        if !avoided.contains(&block) && reached.insert(block) {
            pending.extend(likely_successors(block));
        }
    }

    reached
}

/// Returns the blocks that a function reaches without a branch that it almost never takes.
fn blocks_that_run_often(function: FunctionValue<'_>) -> HashSet<BasicBlock<'_>> {
    reached_often(function.get_first_basic_block().into_iter().collect(), &HashSet::new())
}

/// Returns the blocks that follow a block, without those that its branch almost never takes.
pub(super) fn likely_successors(block: BasicBlock<'_>) -> Vec<BasicBlock<'_>> {
    let Some(terminator) = block.get_terminator() else {
        return Vec::new();
    };

    let successors = terminator
        .get_operands()
        .filter_map(|operand| operand?.block())
        .collect::<Vec<_>>();

    let weights = weights(terminator).filter(|weights| weights.len() == successors.len());
    let most = weights.iter().flatten().copied().max().unwrap_or_default();
    let all_fail = successors.iter().copied().all(calls_cold);

    successors
        .into_iter()
        .enumerate()
        .filter(|(index, successor)| match &weights {
            Some(weights) => weights[*index].saturating_mul(100) >= most,
            None => all_fail || !calls_cold(*successor),
        })
        .map(|(_, successor)| successor)
        .collect()
}

/// Whether a block calls a function that almost never runs, such as one that reports a failure.
fn calls_cold(block: BasicBlock<'_>) -> bool {
    let cold = Attribute::get_named_enum_kind_id("cold");

    block
        .get_instructions()
        .filter_map(|instruction| CallSiteValue::try_from(instruction).ok()?.get_called_fn_value())
        .any(|function| function.get_enum_attribute(AttributeLoc::Function, cold).is_some())
}

fn weights(terminator: InstructionValue<'_>) -> Option<Vec<u64>> {
    let kind = terminator.get_parent()?.get_context().get_kind_id("prof");
    let values = terminator.get_metadata(kind)?.get_node_values()?;

    Some(
        values
            .into_iter()
            .filter_map(|value| match value {
                BasicMetadataValueEnum::IntValue(weight) => weight.get_zero_extended_constant(),
                _ => None,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use inkwell::context::Context;
    use inkwell::values::{AnyValue, InstructionOpcode};

    use super::copy_for_rare_calls;
    use crate::optimization::fixture;

    /// A function that ends its value only when `%failed` holds. The branch for that has the given weights.
    fn function(weights: &str) -> String {
        format!(
            "define void @end(ptr captures(none) %value) noinline {{
                store i64 0, ptr %value, align 8
                ret void
            }}

            define i64 @run(i64 %first, i64 %second, i1 %failed) {{
                %value = alloca [2 x i64], align 8
                %place = getelementptr i8, ptr %value, i64 8
                store i64 %first, ptr %value, align 8
                store i64 %second, ptr %place, align 8
                br i1 %failed, label %failure, label %rest, !prof !0
            failure:
                call void @end(ptr captures(none) %place)
                br label %rest
            rest:
                %left = load i64, ptr %value, align 8
                %right = load i64, ptr %place, align 8
                %sum = add i64 %left, %right
                ret i64 %sum
            }}

            !0 = !{{!\"branch_weights\", i32 {weights}}}"
        )
    }

    #[test]
    fn a_value_that_only_a_failure_needs_in_memory_stays_in_registers() {
        assert_eq!(stores_at_start(&function("1, i32 2000")), 0);
    }

    #[test]
    fn a_value_that_the_usual_way_needs_in_memory_is_not_copied() {
        assert_eq!(stores_at_start(&function("1, i32 1")), 2);
    }

    #[test]
    fn a_change_by_a_rare_call_reaches_what_follows() {
        let context = Context::create();
        let functions = function("1, i32 2000").replace("noinline", "alwaysinline");

        let module = fixture::module(
            &context,
            &format!(
                "{functions}

                define i64 @start() {{
                    %sum = call i64 @run(i64 40, i64 2, i1 true) alwaysinline
                    ret i64 %sum
                }}"
            ),
        );

        copy_for_rare_calls(&context, &module, &fixture::machine()).expect("the calls can use a copy");

        fixture::machine()
            .run_passes(&module, "verify,always-inline,function(sroa,simplifycfg,instcombine)")
            .expect("the copies are valid");

        let start = module.get_function("start").expect("the fixture has the function");

        assert!(
            start.print_to_string().to_string().contains("ret i64 40"),
            "{}",
            start.print_to_string()
        );
    }

    /// Returns how many values the function `run` puts into memory before its first branch.
    fn stores_at_start(functions: &str) -> usize {
        let context = Context::create();
        let module = fixture::module(&context, functions);

        copy_for_rare_calls(&context, &module, &fixture::machine()).expect("the calls can use a copy");

        fixture::machine()
            .run_passes(&module, "verify,function(sroa)")
            .expect("the copies are valid");

        let start = module
            .get_function("run")
            .and_then(|run| run.get_first_basic_block())
            .expect("the fixture has the function");

        start
            .get_instructions()
            .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Store)
            .count()
    }
}
