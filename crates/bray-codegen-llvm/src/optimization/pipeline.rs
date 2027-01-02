use std::collections::{HashMap, HashSet};
use std::ffi::CString;

use bray_codegen::{CodegenFailure, CodegenOptions, CodegenRequest, LinkableArtifactKind, SizePreference};
use bray_symbols::ProductKind;
use inkwell::GlobalVisibility;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{CallSiteValue, FunctionValue, InstructionValue};

use super::arm::called_function;
use super::boolean::access_whole_bytes;
use super::choice::add_without_jumps;
use super::detour::{limit_detours, release_detours};
use super::elements::remove_statements;
use super::failure::share_failures;
use super::lent::mark_lent_addresses;
use super::outcome::{keep_statements, settle_outcomes};
use super::product::multiply_once;
use super::rare::copy_for_rare_calls;
use super::storage::separate_storage;
use super::sum::add_in_groups;
use crate::machine::LlvmTargetMachine;

pub(crate) fn optimize_module<'context>(
    context: &'context Context,
    module: &Module<'context>,
    machine: &LlvmTargetMachine,
    request: CodegenRequest<'_>,
) -> Result<(), CodegenFailure> {
    let Some(pipeline) = optimization_pipeline(*request.options(), link_time_optimization_follows(request)) else {
        return Ok(());
    };

    if optimizes_for_speed(*request.options()) {
        return optimize_for_speed(context, module, machine, request, pipeline);
    }

    machine.run_passes(module, pipeline)?;
    settle_outcomes(context, module, request.target(), request.mappings())?;
    share_failures(context, module, request.target())?;
    keep_statements(module, request.mappings());

    machine.run_passes(module, SETTLED_CHECKS)
}

/// Whether the backend may let a program grow so that it runs faster.
pub(crate) fn optimizes_for_speed(options: CodegenOptions) -> bool {
    options.runs_backend_optimizations() && options.size_preference() == SizePreference::None
}

/// The most instructions of a function that is worth copying into its callers, whatever it calls.
///
/// A longer function gains more from a part of its own that joins it than from the copies. The performance corpus is
/// fastest with a limit between 35 and 50.
const SHORT_FUNCTION: usize = 40;

/// Runs a pipeline so that a rare large part, such as the growth of a hash table, does not make a short function large.
///
/// LLVM gives the call of a local function with one caller a bonus that lets it inline a function of almost any size.
/// The caller can then become too large for its own callers. So the first round inlines without the bonus. The pipeline
/// gives it afterwards, but not in a short function that several callers may still copy.
fn optimize_for_speed<'context>(
    context: &'context Context,
    module: &Module<'context>,
    machine: &LlvmTargetMachine,
    request: CodegenRequest<'_>,
    pipeline: &str,
) -> Result<(), CodegenFailure> {
    let local = module
        .get_functions()
        .map(|function| (function, function.get_linkage()))
        .filter(|(function, linkage)| {
            function.count_basic_blocks() > 0 && matches!(linkage, Linkage::Internal | Linkage::Private)
        })
        .collect::<HashMap<_, _>>();

    // LLVM can only know all callers of a function that is local.
    for function in local.keys() {
        function.set_linkage(Linkage::External);
        function.as_global_value().set_visibility(GlobalVisibility::Hidden);
    }

    let answers = if link_time_optimization_follows(request) {
        leave_answers_to_linker(context, module)
    } else {
        HashSet::new()
    };

    let is_shared =
        |function: FunctionValue<'context>| function.count_basic_blocks() > 0 && !local.contains_key(&function);

    limit_detours(context, module);
    machine.run_passes(module, INLINING)?;
    machine.run_passes(module, COPY_REMOVAL)?;
    settle_outcomes(context, module, request.target(), request.mappings())?;
    machine.run_passes(module, SETTLED_CHECKS)?;
    release_detours(module, &short_functions(module, &calls_of_functions(module), is_shared));
    access_whole_bytes(module)?;
    add_without_jumps(module)?;
    add_in_groups(module)?;
    multiply_once(module)?;
    remove_statements(module);
    mark_lent_addresses(module);
    copy_for_rare_calls(context, module, machine)?;
    separate_storage(module);

    // LLVM removes the copy of another unit's function when it has inlined all calls of it, so this looks again.
    let calls = calls_of_functions(module);

    let called = short_functions(module, &calls, is_shared)
        .into_iter()
        .flat_map(instructions)
        .filter_map(called_function)
        .filter(|function| calls[function] == 1)
        .collect::<HashSet<_>>();

    let (kept, joinable) = local
        .into_iter()
        .partition::<Vec<_>, _>(|(function, _)| called.contains(function));

    restore_linkage(joinable);
    machine.run_passes(module, pipeline)?;

    restore_linkage(kept);
    settle_outcomes(context, module, request.target(), request.mappings())?;
    share_failures(context, module, request.target())?;
    keep_statements(module, request.mappings());

    machine.run_passes(module, FAILURE_SEPARATION)?;

    for function in module.get_functions().filter(|function| answers.contains(function.get_name())) {
        function.remove_enum_attribute(AttributeLoc::Function, Attribute::get_named_enum_kind_id(NO_INLINING));
    }

    Ok(())
}

/// Returns the short functions that several callers could copy, because other units or more than one call use them.
fn short_functions<'context>(
    module: &Module<'context>,
    calls: &HashMap<FunctionValue<'context>, usize>,
    is_shared: impl Fn(FunctionValue<'context>) -> bool,
) -> HashSet<FunctionValue<'context>> {
    module
        .get_functions()
        .filter(|function| function.count_basic_blocks() > 0)
        .filter(|function| is_shared(*function) || calls.get(function).is_some_and(|calls| *calls > 1))
        .filter(|function| instructions(*function).nth(SHORT_FUNCTION).is_none())
        .collect()
}

/// Returns how many calls of each function the module has.
fn calls_of_functions<'context>(module: &Module<'context>) -> HashMap<FunctionValue<'context>, usize> {
    let mut calls = HashMap::new();

    for function in module.get_functions().flat_map(instructions).filter_map(called_function) {
        *calls.entry(function).or_default() += 1;
    }

    calls
}

const NO_INLINING: &str = "noinline";

/// Keeps a function that reads borrowed values to answer a question as it is while it calls another unit.
///
/// Such a function can compare one field, and another one only if the first is equal. The processor often can't predict
/// that jump. LLVM replaces it with a selection where it knows that both fields are safe to read, which a borrow
/// promises. LLVM forgets the promise when it inlines the function. So the linker first has to add the comparison from
/// the other unit.
///
/// The functions are returned by name, because LLVM removes copies that it no longer needs.
fn leave_answers_to_linker<'context>(context: &'context Context, module: &Module<'context>) -> HashSet<CString> {
    let no_inlining = Attribute::get_named_enum_kind_id(NO_INLINING);

    module
        .get_functions()
        .filter(|function| function.get_enum_attribute(AttributeLoc::Function, no_inlining).is_none())
        .filter(|function| answers_about_borrows(*function) && instructions(*function).any(calls_other_unit))
        .map(|function| {
            function.add_attribute(AttributeLoc::Function, context.create_enum_attribute(no_inlining, 0));

            function.get_name().to_owned()
        })
        .collect()
}

fn answers_about_borrows(function: FunctionValue<'_>) -> bool {
    let [borrowed, read_only] = ["dereferenceable", "readonly"].map(Attribute::get_named_enum_kind_id);

    let result = function.get_type().get_return_type();

    let has = |parameter, attribute| function.get_enum_attribute(AttributeLoc::Param(parameter), attribute).is_some();

    let mut borrows = (0..function.count_params())
        .filter(|&parameter| has(parameter, borrowed))
        .peekable();

    result.is_some_and(|result| result.is_int_type() && result.into_int_type().get_bit_width() == 1)
        && borrows.peek().is_some()
        && borrows.all(|parameter| has(parameter, read_only))
}

fn calls_other_unit(instruction: InstructionValue<'_>) -> bool {
    CallSiteValue::try_from(instruction)
        .ok()
        .and_then(CallSiteValue::get_called_fn_value)
        .is_some_and(|callee| callee.count_basic_blocks() == 0 && callee.get_intrinsic_id() == 0)
}

pub(super) fn instructions<'context>(
    function: FunctionValue<'context>,
) -> impl Iterator<Item = InstructionValue<'context>> {
    function.get_basic_block_iter().flat_map(|block| block.get_instructions())
}

fn restore_linkage(functions: Vec<(FunctionValue<'_>, Linkage)>) {
    for (function, linkage) in functions {
        function.as_global_value().set_visibility(GlobalVisibility::Default);
        function.set_linkage(linkage);
    }
}

/// Whether the linker optimizes the code of the unit again, together with the rest of the program.
fn link_time_optimization_follows(request: CodegenRequest<'_>) -> bool {
    // A library also publishes its units for other products, so it optimizes them as far as it can.
    request.product() != ProductKind::Library
        && request
            .artifacts()
            .linkable_artifact()
            .is_some_and(|linkable| linkable.kind() == LinkableArtifactKind::BackendBitcode)
}

/// Inlines calls from the innermost functions to the outermost, and simplifies each function before its callers see it.
///
/// Simplifying the branches between the other steps joins the two conditions that signed additions check after an
/// overflow.
///
/// Dead stores stay, because both the pipeline of a library and the linker remove them later. Removing them here as
/// well takes a tenth of the time of a release build and hardly makes the functions smaller.
macro_rules! inlining {
    () => {
        concat!(
            "inferattrs,",
            "cgscc(inline,function-attrs,function(",
            "simplifycfg,sroa,early-cse<memssa>,simplifycfg,instcombine<no-verify-fixpoint>,simplifycfg",
            "))",
        )
    };
}

const INLINING: &str = inlining!();

/// Turns the copies of other units' functions into declarations.
///
/// A copy only serves to be inlined. The calls of it that the first round leaves would hardly ever be inlined later,
/// so the steps that follow don't spend time on its body.
const COPY_REMOVAL: &str = "elim-avail-extern";

/// Prepares a unit for link-time optimization, which repeats everything that this leaves out.
///
/// Inlining and removing what it makes redundant lets the linker see small functions. It also saves the linker work.
/// The global value numbering removes repeated loads, which the passes before it cannot do across a loop.
const LINK_TIME_PREPARATION: &str = concat!("globaldce,", inlining!(), ",globaldce,function(gvn)");

/// Removes the checks of outcomes that turned out to be empty.
const SETTLED_CHECKS: &str = "function(instsimplify,simplifycfg)";

/// Joins the failures of a function that do the same, and moves those that remain into cold functions.
///
/// This exposes small successful paths to inlining and doesn't copy the cleanup after a failure along with them.
///
/// LLVM takes a block for rare when a rare branch leads to it, even if the block also runs without a failure. It can
/// then take the whole function for rare and leave it as it is. So each branch to a shared block first gets a block of
/// its own, which goes again in the end. LLVM would update the dominator tree for each of these blocks in time that
/// grows with the function, so it forgets the tree first.
const FAILURE_SEPARATION: &str = concat!(
    "globaldce,",
    "function(simplifycfg<sink-common-insts>,instsimplify,simplifycfg,invalidate<all>,break-crit-edges),",
    "hotcoldsplit,",
    "function(simplifycfg)",
);

const fn optimization_pipeline(options: CodegenOptions, link_time_optimization: bool) -> Option<&'static str> {
    if !options.runs_backend_optimizations() {
        return None;
    }

    Some(match options.size_preference() {
        SizePreference::MinimumSize => "default<Oz>",
        SizePreference::Size => "default<Os>",
        SizePreference::None if link_time_optimization => LINK_TIME_PREPARATION,
        SizePreference::None => "default<O2>",
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bray_codegen::{CodegenOptions, CodegenTarget, DebugInformationMode, OptimizationLevel, SizePreference};
    use bray_target::NativeTarget;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::module::{Linkage, Module};
    use inkwell::values::{CallSiteValue, InstructionOpcode};

    use super::{
        LINK_TIME_PREPARATION, instructions, leave_answers_to_linker, optimization_pipeline, optimize_for_speed,
    };
    use crate::machine::LlvmTargetMachine;

    #[test]
    fn optimization_intent_selects_canonical_llvm_pipelines() {
        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::None, SizePreference::None), false),
            None
        );

        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::Basic, SizePreference::None), false),
            None
        );

        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::Full, SizePreference::None), false),
            Some("default<O2>")
        );

        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::Full, SizePreference::Size), false),
            Some("default<Os>")
        );

        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::Basic, SizePreference::MinimumSize), false),
            Some("default<Oz>")
        );
    }

    #[test]
    fn units_that_the_linker_optimizes_again_are_only_prepared() {
        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::Full, SizePreference::None), true),
            Some(LINK_TIME_PREPARATION)
        );

        assert_eq!(
            optimization_pipeline(options(OptimizationLevel::None, SizePreference::None), true),
            None
        );
    }

    #[test]
    fn copies_of_functions_from_other_units_can_go_away_while_calls_are_inlined() {
        let copies = (0..100)
            .map(|index| {
                format!(
                    "define available_externally i64 @copy{index}(i64 %value) {{
                        %next = add i64 %value, {index}
                        ret i64 %next
                    }}

                    define i64 @caller{index}(i64 %value) {{
                        %result = call i64 @copy{index}(i64 %value)
                        ret i64 %result
                    }}
                    "
                )
            })
            .collect::<String>();

        let context = Context::create();
        let module = optimized(&context, &copies);

        assert!(module.get_function("copy0").is_none(), "its only caller holds the body");
        assert_eq!(module.get_functions().count(), 100);
    }

    #[test]
    fn a_comparison_of_borrows_waits_for_the_part_from_another_unit() {
        let context = Context::create();

        let fixture = |borrow: &str, body: &str| {
            format!(
                "declare i8 @other(ptr, ptr)

                define internal i1 @is_less({borrow} %left, {borrow} %right) {{
                    {body}
                }}

                define i1 @caller(ptr %left, ptr %right) {{
                    %result = call i1 @is_less(ptr %left, ptr %right)
                    ret i1 %result
                }}"
            )
        };

        let waiting = "%order = call i8 @other(ptr %left, ptr %right)
            %result = icmp eq i8 %order, 2
            ret i1 %result";

        let complete = "%first = load i64, ptr %left
            %second = load i64, ptr %right
            %result = icmp ult i64 %first, %second
            ret i1 %result";

        let read = "ptr readonly dereferenceable(16)";
        let written = "ptr dereferenceable(16)";
        let waits = |borrow, body| leave_answers_to_linker(&context, &module(&context, &fixture(borrow, body)));

        assert_eq!(waits(read, waiting), HashSet::from([c"is_less".to_owned()]));
        assert_eq!(waits(read, complete), HashSet::new());
        assert_eq!(waits(written, waiting), HashSet::new());
    }

    #[test]
    fn a_rare_large_part_stays_out_of_a_short_function_that_others_call() {
        // The volatile writes make the growth too large to copy into both callers of the push.
        let growth = "store volatile i64 0, ptr %buffer\n".repeat(100);

        let ir = format!(
            "define internal void @grow(ptr %buffer) {{
                {growth}
                ret void
            }}

            define internal void @push(ptr %buffer, i1 %full, i8 %value) {{
                br i1 %full, label %grows, label %stores
            grows:
                call void @grow(ptr %buffer)
                br label %stores
            stores:
                %data = load ptr, ptr %buffer
                store i8 %value, ptr %data
                ret void
            }}

            define void @first(ptr %buffer, i1 %full) {{
                call void @push(ptr %buffer, i1 %full, i8 1)
                ret void
            }}

            define void @second(ptr %buffer, i1 %full) {{
                call void @push(ptr %buffer, i1 %full, i8 2)
                ret void
            }}

            define internal void @grow_shared(ptr %buffer) {{
                {growth}
                ret void
            }}

            define void @reserve(ptr %buffer, i1 %full) {{
                br i1 %full, label %grows, label %fits
            grows:
                call void @grow_shared(ptr %buffer)
                br label %fits
            fits:
                ret void
            }}"
        );

        let context = Context::create();
        let module = optimized(&context, &ir);

        assert!(module.get_function("push").is_none(), "both callers hold a copy");

        for (caller, callee) in [
            ("first", "grow"),
            ("second", "grow"),
            ("reserve", "grow_shared"),
        ] {
            let [caller, callee] = [caller, callee]
                .map(|name| module.get_function(name).unwrap_or_else(|| panic!("the module keeps `{name}`")));

            let calls = instructions(caller)
                .filter_map(|instruction| CallSiteValue::try_from(instruction).ok()?.get_called_fn_value())
                .collect::<Vec<_>>();

            assert_eq!(calls, [callee]);
            assert_eq!(callee.get_linkage(), Linkage::Internal);
        }
    }

    #[test]
    fn a_rare_large_part_stays_out_of_a_short_local_function_with_several_calls() {
        let growth = "store volatile i64 0, ptr %buffer\n".repeat(100);

        // Both callers are long, so the first round leaves the call on their detour to the second one.
        let callers = ["first", "second"].map(|name| {
            format!(
                "define void @{name}(ptr %buffer, i1 %empty, i1 %full) {{
                    {work}
                    br i1 %empty, label %ends, label %pushes
                pushes:
                    call void @push(ptr %buffer, i1 %full)
                    br label %ends
                ends:
                    ret void
                }}
                ",
                work = "store volatile i32 0, ptr %buffer\n".repeat(60),
            )
        });

        let ir = format!(
            "define internal void @grow(ptr %buffer) {{
                {growth}
                ret void
            }}

            define internal void @push(ptr %buffer, i1 %full) {{
                br i1 %full, label %grows, label %stores
            grows:
                call void @grow(ptr %buffer)
                br label %stores
            stores:
                {stores}
                ret void
            }}

            {callers}",
            stores = "store volatile i8 0, ptr %buffer\n".repeat(30),
            callers = callers.concat(),
        );

        let context = Context::create();
        let module = optimized(&context, &ir);

        assert!(module.get_function("push").is_none(), "both callers hold a copy");
        assert!(module.get_function("grow").is_some(), "the copies leave the growth out");
    }

    #[test]
    fn the_cleanup_of_a_failure_leaves_a_function_that_goes_on_after_it() {
        // Both the failure and the usual way lead to the last block, so it runs without a failure too.
        let cleanup = "store volatile i64 0, ptr %report\n".repeat(40);

        let ir = format!(
            "define void @stores(ptr %report, ptr %state, i64 %value) {{
                %failed = load volatile i1, ptr %state
                br i1 %failed, label %cleans, label %usual, !prof !0
            usual:
                store i64 %value, ptr %report
                br label %ends
            cleans:
                {cleanup}
                %fails_again = load volatile i1, ptr %state
                br i1 %fails_again, label %ends, label %finishes, !prof !0
            finishes:
                {cleanup}
                br label %ends
            ends:
                store volatile i1 false, ptr %state
                ret void
            }}

            !0 = !{{!\"branch_weights\", i32 1, i32 2000}}"
        );

        let context = Context::create();
        let module = optimized(&context, &ir);
        let stores = module.get_function("stores").expect("the module keeps its public function");

        let calls = instructions(stores)
            .filter_map(|instruction| CallSiteValue::try_from(instruction).ok()?.get_called_fn_value())
            .map(|callee| callee.get_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert_eq!(calls, ["stores.cold.1"]);
        assert!(instructions(stores).count() < 20, "the cleanup is in the cold function");
    }

    #[test]
    fn a_function_that_calls_itself_twice_loads_the_address_of_borrowed_elements_once() {
        let ir = "define void @sort(ptr noalias dereferenceable(8) %values, i64 %count) {
            start:
                %again = icmp ugt i64 %count, 1
                br i1 %again, label %halves, label %done
            halves:
                %half = lshr i64 %count, 1
                call void @sort(ptr %values, i64 %half)
                call void @sort(ptr %values, i64 %half)
                br label %element
            element:
                %index = phi i64 [ 0, %halves ], [ %next, %element ]
                %elements = load ptr, ptr %values
                %address = getelementptr i64, ptr %elements, i64 %index
                %value = load i64, ptr %address
                %changed = mul i64 %value, %value
                store i64 %changed, ptr %address
                %next = add i64 %index, 1
                %ends = icmp eq i64 %next, %count
                br i1 %ends, label %done, label %element
            done:
                ret void
            }";

        let context = Context::create();
        let module = optimized(&context, ir);
        let sort = module.get_function("sort").expect("the module keeps its public function");

        let loads = instructions(sort)
            .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Load)
            .filter(|load| load.get_type().is_pointer_type())
            .collect::<Vec<_>>();

        let [load] = loads[..] else {
            panic!("the function loads the address of the elements {} times", loads.len());
        };

        let block = load.get_parent().expect("the load is in a block");

        assert!(
            !instructions(sort)
                .filter(|instruction| instruction.get_parent() == Some(block))
                .any(|instruction| instruction.get_opcode() == InstructionOpcode::Store),
            "the load is outside of the loop"
        );
    }

    fn optimized<'context>(context: &'context Context, ir: &str) -> Module<'context> {
        let module = module(context, ir);
        let target = CodegenTarget::for_native(NativeTarget::X86_64LinuxGnu);
        let machine = LlvmTargetMachine::create(&target).expect("native target is supported");

        machine.configure_module(&module);

        // The mappings name none of the functions, so no function receives an outcome.
        let request = bray_codegen::test_support::codegen_request();

        optimize_for_speed(context, &module, &machine, request.request(), "default<O2>")
            .expect("the fixture optimizes");

        module
    }

    fn module<'context>(context: &'context Context, ir: &str) -> Module<'context> {
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "fixture");

        context.create_module_from_ir(buffer).expect("fixture IR is valid")
    }

    const fn options(optimization: OptimizationLevel, size_preference: SizePreference) -> CodegenOptions {
        CodegenOptions::new(
            optimization,
            size_preference,
            DebugInformationMode::None,
            bray_codegen::ReproducibilityLevel::ByteForByte,
            bray_codegen::RuntimeObservationMode::None,
        )
    }
}
