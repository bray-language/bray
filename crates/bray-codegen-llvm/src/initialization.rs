use std::ffi::{CString, c_int};
use std::sync::Once;

use bray_target::{LLVM_UNROLLING_OPTION, TargetArchitecture};
use inkwell::llvm_sys::support::LLVMParseCommandLineOptions;
use inkwell::targets::{InitializationConfig, Target};

// rust-style: allow(global-mutable-state, reason = "LLVM keeps its targets in process-wide state that is initialized once")
static INITIALIZE_LLVM: Once = Once::new();

/// Prepares LLVM for the architectures that Bray supports. Other targets would only make the compiler larger.
pub(crate) fn initialize() {
    INITIALIZE_LLVM.call_once(|| {
        let config = InitializationConfig {
            disassembler: false,
            ..InitializationConfig::default()
        };

        Target::initialize_aarch64(&config);
        Target::initialize_x86(&config);

        set_options([TargetArchitecture::Aarch64, TargetArchitecture::X86_64]);
    });
}

/// The least that LLVM has to save before it moves rare code out of a function.
///
/// LLVM weighs the instructions of the code against the call that replaces it. This moves the cleanup after a failure,
/// but not a panic alone. Making its report is a call already, and LLVM's own limit of 2 would only add another function.
const RARE_CODE_LIMIT: &str = "-hotcoldsplit-threshold=8";

/// Sets the options that LLVM only offers for the whole process.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 does not expose the options of LLVM")]
fn set_options(architectures: [TargetArchitecture; 2]) {
    let arguments = ["bray", RARE_CODE_LIMIT, LLVM_UNROLLING_OPTION]
        .into_iter()
        .chain(
            architectures
                .into_iter()
                .filter_map(TargetArchitecture::llvm_loop_alignment_option),
        )
        .map(|argument| CString::new(argument).expect("an LLVM option contains no zero byte"))
        .collect::<Vec<_>>();

    let pointers = arguments.iter().map(|argument| argument.as_ptr()).collect::<Vec<_>>();
    let count = c_int::try_from(pointers.len()).expect("LLVM gets a few options");

    // SAFETY: The strings outlive the call, and LLVM copies their values. No other thread uses LLVM before the
    // initialization ends.
    unsafe {
        LLVMParseCommandLineOptions(count, pointers.as_ptr(), std::ptr::null());
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use bray_codegen::{CodegenTarget, OptimizationLevel};
    use bray_target::NativeTarget;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::targets::FileType;

    use super::initialize;
    use crate::machine::LlvmTargetMachine;
    use crate::session::LlvmBackendSession;

    #[test]
    fn llvm_initialization_is_safe_from_concurrent_workers() {
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(initialize);
            }
        });
    }

    #[test]
    fn innermost_loops_of_optimized_x86_code_start_at_a_multiple_of_32_bytes() {
        let source = "
            define i64 @total(ptr %values, i64 %count) {
            entry:
              br label %round
            round:
              %index = phi i64 [ 0, %entry ], [ %next, %round ]
              %sum = phi i64 [ 0, %entry ], [ %added, %round ]
              %place = getelementptr i64, ptr %values, i64 %index
              %value = load i64, ptr %place
              %added = add i64 %sum, %value
              %next = add i64 %index, 1
              %done = icmp eq i64 %next, %count
              br i1 %done, label %end, label %round
            end:
              ret i64 %added
            }
        ";

        for target in [
            NativeTarget::X86_64LinuxGnu,
            NativeTarget::X86_64MacOs,
            NativeTarget::X86_64WindowsMsvc,
        ] {
            let target = CodegenTarget::for_native(target);

            let session =
                LlvmBackendSession::try_new(&target, OptimizationLevel::Full).expect("native target is supported");

            let machine = LlvmTargetMachine::create_for_session(&session).expect("native target is supported");
            let context = Context::create();
            let buffer = MemoryBuffer::create_from_memory_range_copy(source.as_bytes(), "fixture");
            let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

            machine.configure_module(&module);

            let assembly = machine.serialize(&module, FileType::Assembly).expect("the fixture compiles");

            let assembly = String::from_utf8(assembly).expect("assembly is text");

            assert!(assembly.contains(".p2align\t5"), "{:?}: {assembly}", target.triple());
        }
    }

    #[test]
    fn a_loop_over_the_bits_of_a_byte_is_written_out() {
        let source = "
            declare void @fail() noreturn
            declare void @print(i64)

            define i64 @symbols(ptr %tree, i64 %count, i8 %byte) {
            entry:
              br label %round
            round:
              %bit = phi i8 [ 0, %entry ], [ %next, %counted ]
              %node = phi i64 [ 0, %entry ], [ %place, %counted ]
              %sum = phi i64 [ 0, %entry ], [ %total, %counted ]
              %known = icmp ult i64 %node, %count
              br i1 %known, label %step, label %failure
            step:
              %mask = lshr i8 -128, %bit
              %masked = and i8 %byte, %mask
              %right = icmp ne i8 %masked, 0
              %side = zext i1 %right to i64
              %branches = getelementptr [4 x i32], ptr %tree, i64 %node
              %branch = getelementptr i32, ptr %branches, i64 %side
              %target = load i32, ptr %branch
              %child = zext i32 %target to i64
              %inside = icmp ult i64 %child, %count
              br i1 %inside, label %visit, label %failure
            visit:
              %leaf = getelementptr [4 x i32], ptr %tree, i64 %child, i64 3
              %symbol = load i32, ptr %leaf
              %found = icmp ne i32 %symbol, 0
              br i1 %found, label %leave, label %counted
            leave:
              %value = zext i32 %symbol to i64
              %multiplied = mul i64 %sum, 31
              %added = add i64 %multiplied, %value
              %rest = urem i64 %added, 1000003
              call void @print(i64 %rest)
              br label %counted
            counted:
              %place = phi i64 [ %child, %visit ], [ 0, %leave ]
              %total = phi i64 [ %sum, %visit ], [ %rest, %leave ]
              %next = add nuw i8 %bit, 1
              %done = icmp eq i8 %next, 8
              br i1 %done, label %end, label %round
            failure:
              call void @fail()
              unreachable
            end:
              ret i64 %total
            }
        ";

        let target = CodegenTarget::for_native(NativeTarget::X86_64LinuxGnu);

        let session =
            LlvmBackendSession::try_new(&target, OptimizationLevel::Full).expect("native target is supported");

        let machine = LlvmTargetMachine::create_for_session(&session).expect("native target is supported");
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(source.as_bytes(), "fixture");
        let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

        machine.configure_module(&module);

        machine
            .run_passes(&module, "default<O2>")
            .expect("the passes accept the fixture");

        let text = module.to_string();

        // Each of the eight rounds reads a branch and a symbol.
        assert_eq!(text.matches("load i32").count(), 2 * 8, "{text}");
    }
}
