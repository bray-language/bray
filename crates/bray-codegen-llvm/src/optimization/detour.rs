//! Keeps a short function short although it calls a larger one on a detour.
//!
//! A function such as an append first tries the short way, and calls the rest of the work only when it has to. LLVM
//! inlines that call when its target is just below a fixed size. Then the function is too large for its own callers,
//! and all of them pay for a call on the short way.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use bray_base::strongly_connected_components;
use inkwell::attributes::AttributeLoc;
use inkwell::basic_block::BasicBlock;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{CallSiteValue, FunctionValue, InstructionOpcode, InstructionValue};

use super::pipeline::instructions;
use super::rare::likely_successors;

/// The attribute that gives one call a size limit of its own.
const LIMIT: &str = "function-inline-threshold";

/// The limit for a call on a detour. LLVM counts five for most instructions and otherwise allows 225.
const DETOUR_LIMIT: &str = "100";

/// Lets LLVM inline only small functions on the detours of the functions that `is_shared` selects.
///
/// `is_shared` selects the functions that other units can copy.
pub(super) fn limit_detours<'context>(
    context: &'context Context,
    module: &Module<'context>,
    is_shared: impl Fn(FunctionValue<'context>) -> bool,
) {
    let limit = context.create_string_attribute(LIMIT, DETOUR_LIMIT);
    let calls = Calls::of(module);

    for function in module.get_functions().filter(|function| is_shared(*function)) {
        if calls.made[&function].is_empty() || calls.is_recursive(function) {
            continue;
        }

        for call in calls.detours(function) {
            call.site.add_attribute(AttributeLoc::Function, limit);
        }
    }
}

/// Removes the limits from the functions that `is_short` does not select, which gain nothing from them.
pub(super) fn release_detours<'context>(module: &Module<'context>, is_short: impl Fn(FunctionValue<'context>) -> bool) {
    for function in module.get_functions().filter(|function| !is_short(*function)) {
        for call in instructions(function).filter_map(called) {
            call.site.remove_string_attribute(AttributeLoc::Function, LIMIT);
        }
    }
}

/// The calls between the functions of a module.
struct Calls<'context> {
    made: HashMap<FunctionValue<'context>, Vec<Call<'context>>>,
    /// The instructions of each function together with those of the functions that it calls.
    sizes: HashMap<FunctionValue<'context>, usize>,
}

struct Call<'context> {
    site: CallSiteValue<'context>,
    block: BasicBlock<'context>,
    target: FunctionValue<'context>,
}

impl<'context> Calls<'context> {
    fn of(module: &Module<'context>) -> Self {
        let mut made = HashMap::new();

        for function in module.get_functions() {
            made.insert(function, instructions(function).filter_map(called).collect());
        }

        let mut calls = Self { made, sizes: HashMap::new() };

        for function in module.get_functions() {
            calls.measure(function);
        }

        calls
    }

    /// Finds the size of a function. A function that calls itself again doesn't count twice.
    fn measure(&mut self, function: FunctionValue<'context>) -> usize {
        if let Some(size) = self.sizes.get(&function) {
            return *size;
        }

        let own = instructions(function).count();

        self.sizes.insert(function, own);

        let targets = self.made[&function].iter().map(|call| call.target).collect::<Vec<_>>();

        let size = targets
            .into_iter()
            .fold(own, |size, target| size.saturating_add(self.measure(target)));

        self.sizes.insert(function, size);

        size
    }

    /// Returns the calls that a function makes at most once, and that it can usually avoid on its way to return with
    /// nothing but smaller calls.
    fn detours(&self, function: FunctionValue<'context>) -> impl Iterator<Item = &Call<'context>> {
        let paths = LikelyPaths::of(function);
        let mut largest = vec![0; paths.successors.len()];

        for call in &self.made[&function] {
            let size = &mut largest[paths.positions[&call.block]];

            *size = self.sizes[&call.target].max(*size);
        }

        let needed = paths.size_needed_to_return(&largest);
        let repeated = paths.repeated();

        self.made[&function].iter().filter(move |call| {
            needed.is_some_and(|needed| needed < self.sizes[&call.target])
                && !repeated.contains(&paths.positions[&call.block])
        })
    }

    /// Whether a function can call itself again, so that its calls repeat like those of a loop.
    fn is_recursive(&self, function: FunctionValue<'context>) -> bool {
        let targets = |function| self.made[&function].iter().map(|call| call.target);
        let mut seen = HashSet::new();
        let mut pending = targets(function).collect::<Vec<_>>();

        while let Some(target) = pending.pop() {
            if seen.insert(target) {
                pending.extend(targets(target));
            }
        }

        seen.contains(&function)
    }
}

/// The ways through a function without the branches that it almost never takes.
struct LikelyPaths<'context> {
    positions: HashMap<BasicBlock<'context>, usize>,
    /// The positions of the blocks that follow each block.
    successors: Vec<Vec<usize>>,
    /// Whether the function returns at the end of each block.
    returns: Vec<bool>,
}

impl<'context> LikelyPaths<'context> {
    fn of(function: FunctionValue<'context>) -> Self {
        let blocks = function.get_basic_blocks();
        let positions = blocks.iter().copied().zip(0..).collect::<HashMap<_, _>>();

        let successors = blocks
            .iter()
            .map(|block| {
                likely_successors(*block)
                    .iter()
                    .map(|successor| positions[successor])
                    .collect()
            })
            .collect();

        let returns = blocks.iter().copied().map(returns).collect();

        Self { positions, successors, returns }
    }

    /// Returns the size of the largest call on the way to a return whose largest call is the smallest, or `None` if the
    /// function usually doesn't return. `largest` has the size of the largest call in each block.
    fn size_needed_to_return(&self, largest: &[usize]) -> Option<usize> {
        let mut reached = vec![false; largest.len()];
        let mut pending = BinaryHeap::from([(Reverse(largest[0]), 0)]);

        while let Some((Reverse(size), block)) = pending.pop() {
            if std::mem::replace(&mut reached[block], true) {
                continue;
            }

            if self.returns[block] {
                return Some(size);
            }

            pending.extend(
                self.successors[block]
                    .iter()
                    .map(|successor| (Reverse(size.max(largest[*successor])), *successor)),
            );
        }

        None
    }

    /// Returns the blocks that a loop can run again.
    fn repeated(&self) -> HashSet<usize> {
        strongly_connected_components(0..self.successors.len(), |block| self.successors[block].iter().copied())
            .into_iter()
            .filter(|blocks| blocks.len() > 1 || self.successors[blocks[0]].contains(&blocks[0]))
            .flatten()
            .collect()
    }
}

/// Returns a call of a function that the module defines.
fn called(instruction: InstructionValue<'_>) -> Option<Call<'_>> {
    let site = CallSiteValue::try_from(instruction).ok()?;
    let target = site.get_called_fn_value().filter(|target| target.count_basic_blocks() > 0)?;

    Some(Call { site, block: instruction.get_parent()?, target })
}

fn returns(block: BasicBlock<'_>) -> bool {
    block
        .get_terminator()
        .is_some_and(|terminator| terminator.get_opcode() == InstructionOpcode::Return)
}

#[cfg(test)]
mod tests {
    use inkwell::context::Context;

    use super::{limit_detours, release_detours};
    use crate::optimization::fixture;

    /// Returns whether LLVM keeps the call in `caller` of a function that is just below its usual limit.
    fn keeps_call(caller: &str, is_short: bool) -> bool {
        let context = Context::create();

        let steps = (0..30)
            .map(|step| format!("%value{} = mul i64 %value{step}, %factor\n", step + 1))
            .collect::<String>();

        let module = fixture::module(
            &context,
            &format!(
                "define i64 @work(i64 %value0) {{
                    %factor = or i64 %value0, 1
                    {steps}
                    ret i64 %value30
                }}

                {caller}"
            ),
        );

        let is_caller = |function: inkwell::values::FunctionValue<'_>| function.get_name().to_bytes() == b"run";

        limit_detours(&context, &module, is_caller);
        release_detours(&module, |function| is_short && is_caller(function));

        fixture::machine()
            .run_passes(&module, "cgscc(inline)")
            .expect("LLVM can inline the fixture");

        fixture::instructions(&module)
            .iter()
            .any(|instruction| instruction.contains("@work"))
    }

    const DETOUR: &str = "define i64 @run(i64 %value, i1 %fits) {
        br i1 %fits, label %short, label %long
    short:
        ret i64 %value
    long:
        %result = call i64 @work(i64 %value)
        ret i64 %result
    }";

    #[test]
    fn a_short_function_keeps_the_call_on_its_detour() {
        assert!(keeps_call(DETOUR, true));
    }

    #[test]
    fn a_long_function_can_take_in_the_work_of_its_detour() {
        assert!(!keeps_call(DETOUR, false));
    }

    #[test]
    fn a_call_on_the_only_way_is_no_detour() {
        assert!(!keeps_call(
            "define i64 @run(i64 %value, i1 %failed) {
                br i1 %failed, label %failure, label %usual, !prof !0
            failure:
                ret i64 0
            usual:
                %result = call i64 @work(i64 %value)
                ret i64 %result
            }

            !0 = !{!\"branch_weights\", i32 1, i32 2000}",
            true
        ));
    }

    #[test]
    fn the_report_of_a_failure_is_no_short_way() {
        assert!(!keeps_call(
            "declare void @report() cold

            define i64 @run(i64 %value, i1 %fails) {
                br i1 %fails, label %failure, label %usual
            failure:
                call void @report()
                ret i64 0
            usual:
                %result = call i64 @work(i64 %value)
                ret i64 %result
            }",
            true
        ));
    }

    #[test]
    fn a_call_in_each_round_of_a_loop_is_no_detour() {
        assert!(!keeps_call(
            "define i64 @run(i64 %start) {
                br label %head
            head:
                %value = phi i64 [ %start, %0 ], [ %result, %body ]
                %ends = icmp ugt i64 %value, 100
                br i1 %ends, label %end, label %body
            body:
                %result = call i64 @work(i64 %value)
                br label %head
            end:
                ret i64 %value
            }",
            true
        ));
    }

    #[test]
    fn a_function_with_the_same_work_on_each_way_has_no_detour() {
        assert!(!keeps_call(
            "define i64 @run(i64 %value, i1 %fits) {
                br i1 %fits, label %left, label %right
            left:
                %result = call i64 @work(i64 %value)
                ret i64 %result
            right:
                %half = lshr i64 %value, 1
                %other = call i64 @work(i64 %half)
                ret i64 %other
            }",
            true
        ));
    }

    #[test]
    fn a_recursive_function_has_no_detour() {
        assert!(!keeps_call(
            "define i64 @run(i64 %value, i1 %ends) {
                br i1 %ends, label %end, label %rest
            end:
                ret i64 %value
            rest:
                %first = call i64 @again(i64 %value)
                %result = call i64 @work(i64 %first)
                ret i64 %result
            }

            define i64 @again(i64 %value) {
                %result = call i64 @run(i64 %value, i1 true)
                ret i64 %result
            }",
            true
        ));
    }
}
