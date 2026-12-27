//! Shares the code that a failed check runs.

use std::hash::Hasher as _;

use bray_base::{StableDigestHasher, lowercase_hex};
use bray_codegen::{CodegenFailure, CodegenTarget};
use bray_runtime_interface::RuntimeAbiRole;
use inkwell::GlobalVisibility;
use inkwell::attributes::AttributeLoc;
use inkwell::basic_block::BasicBlock;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{BasicValueEnum, CallSiteValue, FunctionValue, InstructionValue};

use super::arm::{called_function, operand};
use crate::translation::llvm;

/// The argument for the storage of the report in a call of the runtime that makes one.
const REPORT: u32 = 0;

/// The argument that says where in its file a panic is.
const PLACE: u32 = 3;

/// Lets all panics that only differ in their place call one function for their report.
///
/// The runtime needs six arguments to make a report. LLVM counts them when it decides whether to inline a function
/// with a check. A call with two arguments counts less, and it is shorter.
pub(super) fn share_failures<'context>(
    context: &'context Context,
    module: &Module<'context>,
    target: &CodegenTarget,
) -> Result<(), CodegenFailure> {
    let runtime = RuntimeAbiRole::PanicReportConstruction
        .native_symbol()
        .expect("the runtime makes panic reports");

    let Some(runtime) = module.get_function(runtime) else {
        return Ok(());
    };

    let panics = module
        .get_functions()
        .flat_map(|function| function.get_basic_block_iter())
        .flat_map(|block| block.get_instructions())
        .filter(|instruction| called_function(*instruction) == Some(runtime))
        .filter_map(|call| Some((call, shared_name(module, call)?)))
        .collect::<Vec<_>>();

    let builder = context.create_builder();

    for (call, name) in panics {
        let shared = match module.get_function(&name) {
            Some(shared) => shared,
            None => publish(context, module, target, &name, call)?,
        };

        let arguments = [REPORT, PLACE].map(|index| operand(call, index).expect("an argument is a value").into());

        builder.position_before(&call);
        llvm(builder.build_call(shared, &arguments, ""))?;
        call.erase_from_basic_block();
    }

    Ok(())
}

/// Returns the name of the function for all panics that only differ from this one in their place.
///
/// Every unit gives a function with this name the same body. The runtime only receives constants, and the name of a
/// constant that units share follows from its content.
fn shared_name(module: &Module<'_>, call: InstructionValue<'_>) -> Option<String> {
    let site = CallSiteValue::try_from(call).expect("a call is a call site");
    let mut hasher = StableDigestHasher::new();

    hasher.write(b"bray.panic\0");

    for index in (0..site.count_arguments()).filter(|index| ![REPORT, PLACE].contains(index)) {
        match operand(call, index)? {
            BasicValueEnum::IntValue(value) => hasher.write_u64(value.get_zero_extended_constant()?),
            BasicValueEnum::PointerValue(pointer) if pointer.is_null() => hasher.write_u8(0),
            BasicValueEnum::PointerValue(pointer) => {
                let constant = module.get_global(pointer.get_name().to_str().ok()?)?;

                if constant.as_pointer_value() != pointer || constant.get_linkage() != Linkage::LinkOnceODR {
                    return None;
                }

                hasher.write_u8(1);
                hasher.write(constant.get_name().to_bytes_with_nul());
            }
            _ => return None,
        }
    }

    Some(format!("bray.panic.{}", lowercase_hex(&hasher.finalize())))
}

/// Adds the function that makes the same report as a call for any place.
fn publish<'context>(
    context: &'context Context,
    module: &Module<'context>,
    target: &CodegenTarget,
    name: &str,
    call: InstructionValue<'context>,
) -> Result<FunctionValue<'context>, CodegenFailure> {
    let site = CallSiteValue::try_from(call).expect("a call is a call site");
    let runtime = site.get_called_fn_value().expect("the runtime function is known");

    let parameters =
        [REPORT, PLACE].map(|index| operand(call, index).expect("an argument is a value").get_type().into());

    let function = module.add_function(
        name,
        context.void_type().fn_type(&parameters, false),
        Some(Linkage::LinkOnceODR),
    );

    let global = function.as_global_value();

    global.set_visibility(GlobalVisibility::Hidden);
    crate::comdat::attach_any(module, global, name, target.machine().object_format());

    for (location, attribute) in [
        (AttributeLoc::Function, "cold"),
        (AttributeLoc::Function, "noinline"),
        (AttributeLoc::Param(0), "captures"),
    ] {
        function.add_attribute(location, crate::mapping::enum_attribute(attribute, 0, context)?);
    }

    let cpu = call
        .get_parent()
        .and_then(BasicBlock::get_parent)
        .and_then(|user| user.get_string_attribute(AttributeLoc::Function, "target-cpu"));

    if let Some(cpu) = cpu {
        function.add_attribute(AttributeLoc::Function, cpu);
    }

    let builder = context.create_builder();

    let [report, place] = [0, 1].map(|index| function.get_nth_param(index).expect("the function has two parameters"));

    let arguments = (0..site.count_arguments())
        .map(|index| match index {
            REPORT => report.into(),
            PLACE => place.into(),
            _ => operand(call, index).expect("an argument is a value").into(),
        })
        .collect::<Vec<_>>();

    builder.position_at_end(context.append_basic_block(function, "panic"));

    let made = llvm(builder.build_call(runtime, &arguments, ""))?;

    made.set_call_convention(site.get_call_convention());

    // The attributes of a call select how it passes an argument.
    for location in (0..site.count_arguments()).map(AttributeLoc::Param) {
        for attribute in site.attributes(location) {
            made.add_attribute(location, attribute);
        }
    }

    llvm(builder.build_return(None))?;

    Ok(function)
}

#[cfg(test)]
mod tests {
    use bray_codegen::CodegenTarget;
    use bray_runtime_interface::RuntimeAbiRole;
    use bray_target::NativeTarget;
    use inkwell::context::Context;

    use super::share_failures;
    use crate::optimization::fixture;

    #[test]
    fn panics_that_only_differ_in_their_place_share_a_function() {
        let instructions = shared(&[
            "i32 1, ptr @file, i64 11, ptr @message",
            "i32 1, ptr @file, i64 22, ptr @message",
        ]);

        let [first, second, ret, runtime, shared_ret] = &*instructions else {
            panic!("{instructions:?}");
        };

        assert!(
            first.starts_with("call void @bray.panic.") && first.ends_with("(ptr %report, i64 11)"),
            "{first}"
        );

        assert_eq!(second.replace("i64 22", "i64 11"), *first);

        assert!(
            runtime.ends_with("(ptr %0, i32 1, ptr @file, i64 %1, ptr @message)"),
            "{runtime}"
        );

        assert_eq!([ret, shared_ret], ["ret void", "ret void"]);
    }

    #[test]
    fn panics_with_another_cause_file_or_message_do_not_share_a_function() {
        let first = "i32 1, ptr @file, i64 11, ptr @message";

        for other in [
            "i32 2, ptr @file, i64 11, ptr @message",
            "i32 1, ptr @message, i64 11, ptr @message",
            "i32 1, ptr @file, i64 11, ptr @file",
            "i32 1, ptr @file, i64 11, ptr null",
        ] {
            let instructions = shared(&[first, other]);

            assert_ne!(instructions[0], instructions[1]);
        }
    }

    #[test]
    fn a_panic_with_a_message_of_its_own_calls_the_runtime() {
        for arguments in [
            "i32 %cause, ptr @file, i64 11, ptr @message",
            "i32 1, ptr @file, i64 11, ptr %text",
            // Another unit can use the name of a private constant for something else.
            "i32 1, ptr @file, i64 11, ptr @own",
        ] {
            let instructions = shared(&[arguments]);

            assert!(
                instructions[0].ends_with(&format!("(ptr %report, {arguments})")),
                "{instructions:?}"
            );
        }
    }

    /// Returns the instructions of a function that makes reports from the given arguments, followed by those that it
    /// shares.
    fn shared(panics: &[&str]) -> Vec<String> {
        let runtime = RuntimeAbiRole::PanicReportConstruction
            .native_symbol()
            .expect("the runtime makes panic reports");

        let calls = panics
            .iter()
            .map(|arguments| format!("call void @{runtime}(ptr %report, {arguments})\n"))
            .collect::<String>();

        let context = Context::create();

        let module = fixture::module(
            &context,
            &format!(
                "@file = linkonce_odr constant [1 x i8] c\"f\"
                @message = linkonce_odr constant [1 x i8] c\"m\"
                @own = private constant [1 x i8] c\"o\"

                declare void @{runtime}(ptr, i32, ptr, i64, ptr)

                define void @check(ptr %report, i32 %cause, ptr %text) {{
                    {calls}
                    ret void
                }}"
            ),
        );

        share_failures(&context, &module, &CodegenTarget::for_native(NativeTarget::X86_64LinuxGnu))
            .expect("the fixture can share its panics");

        fixture::instructions(&module)
    }
}
