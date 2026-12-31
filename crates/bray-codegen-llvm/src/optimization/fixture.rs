//! Runs one optimization on LLVM IR for its tests.

use bray_codegen::{CodegenFailure, CodegenTarget};
use bray_target::NativeTarget;
use inkwell::context::Context;
use inkwell::memory_buffer::MemoryBuffer;
use inkwell::module::Module;
use inkwell::values::AnyValue;

use crate::machine::LlvmTargetMachine;

/// Checked additions of LLVM and the failure of an overflow.
const DECLARATIONS: &str = "
    declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)
    declare void @llvm.assume(i1)
    declare void @llvm.experimental.noalias.scope.decl(metadata)
    declare void @fail() noreturn
";

/// Returns the instructions of a function after `rewrite`, without those that lost their use.
pub(super) fn rewritten(
    function: &str,
    rewrite: impl FnOnce(&Module<'_>) -> Result<(), CodegenFailure>,
) -> Vec<String> {
    let context = Context::create();
    let module = module(&context, function);

    rewrite(&module).expect("the fixture can be rewritten");

    instructions(&module)
}

/// Returns a module with the given functions.
pub(super) fn module<'context>(context: &'context Context, functions: &str) -> Module<'context> {
    let source = format!("{DECLARATIONS}{functions}");
    let buffer = MemoryBuffer::create_from_memory_range_copy(source.as_bytes(), "fixture");
    let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

    machine().configure_module(&module);

    module
}

/// Returns the instructions of a module that something else uses or that do something.
pub(super) fn instructions(module: &Module<'_>) -> Vec<String> {
    machine()
        .run_passes(module, "verify,dce")
        .expect("the rewrite keeps the module valid");

    module
        .get_functions()
        .flat_map(|function| function.get_basic_blocks())
        .flat_map(|block| block.get_instructions())
        .map(|instruction| instruction.print_to_string().to_string().trim().to_owned())
        .collect()
}

/// Returns the machine that the modules are for.
pub(super) fn machine() -> LlvmTargetMachine {
    let target = CodegenTarget::for_native(NativeTarget::X86_64LinuxGnu);

    LlvmTargetMachine::create(&target).expect("native target is supported")
}
