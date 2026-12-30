use inkwell::builder::{Builder, BuilderError};
use inkwell::context::Context;
use inkwell::values::{IntValue, PointerValue};

/// Returns the address `offset` bytes after `pointer`.
///
/// The result still belongs to the object that `pointer` addresses, so LLVM can tell which memory an access uses. An
/// address computed with integers loses that information.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 marks every dynamic address computation as unsafe")]
pub(crate) fn build_offset_pointer<'context>(
    context: &'context Context,
    builder: &Builder<'context>,
    pointer: PointerValue<'context>,
    offset: IntValue<'context>,
    name: &str,
) -> Result<PointerValue<'context>, BuilderError> {
    // SAFETY: LLVM can only reject indexes that do not fit the element type. The element type is a
    // byte, which accepts exactly one index of any integer value. Without `inbounds`, no offset is undefined.
    unsafe { builder.build_gep(context.i8_type(), pointer, &[offset], name) }
}

/// Returns the address of the element at `index` when `pointer` addresses the first of elements `stride` bytes apart.
///
/// The address keeps the index apart from the size of an element. LLVM then sees that a loop reads the element that its
/// previous round wrote, which a multiplied offset hides.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 marks every dynamic address computation as unsafe")]
pub(crate) fn build_element_pointer<'context>(
    context: &'context Context,
    builder: &Builder<'context>,
    pointer: PointerValue<'context>,
    index: IntValue<'context>,
    stride: u64,
    name: &str,
) -> Result<PointerValue<'context>, BuilderError> {
    let Ok(length) = u32::try_from(stride) else {
        // Inkwell cannot express an array type of this length.
        let offset = builder.build_int_mul(index, index.get_type().const_int(stride, false), name)?;

        return build_offset_pointer(context, builder, pointer, offset, name);
    };

    // SAFETY: LLVM can only reject indexes that do not fit the element type. The element type is an array of bytes
    // behind the pointer, which accepts exactly one index of any integer value. Without `inbounds`, no offset is
    // undefined.
    unsafe { builder.build_gep(context.i8_type().array_type(length), pointer, &[index], name) }
}

/// Returns the address of an element of the array or slice that starts at `pointer`.
///
/// The index must be smaller than the number of elements, or equal to it for the address behind the last one. LLVM then
/// knows that the element of an array or slice that isn't null has an address that isn't null either.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 marks every dynamic address computation as unsafe")]
pub(crate) fn build_contained_element_pointer<'context>(
    context: &'context Context,
    builder: &Builder<'context>,
    pointer: PointerValue<'context>,
    index: IntValue<'context>,
    stride: u64,
    name: &str,
) -> Result<PointerValue<'context>, BuilderError> {
    let Ok(length) = u32::try_from(stride) else {
        return build_element_pointer(context, builder, pointer, index, stride, name);
    };

    // SAFETY: LLVM can only reject indexes that do not fit the element type. The element type is an array of bytes
    // behind the pointer, which accepts exactly one index of any integer value. The caller guarantees that the address
    // doesn't leave the array or slice, which `inbounds` requires.
    unsafe { builder.build_in_bounds_gep(context.i8_type().array_type(length), pointer, &[index], name) }
}

#[cfg(test)]
mod tests {
    use bray_codegen::CodegenTarget;
    use bray_target::NativeTarget;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::values::InstructionOpcode;

    use super::build_element_pointer;
    use crate::machine::LlvmTargetMachine;

    /// A loop that calculates each number from the one before it.
    const SERIES: &str = "
        declare ptr @element(ptr, i64) alwaysinline
        define void @series(ptr noalias %numbers, i64 %count) {
            br label %round
        round:
            %index = phi i64 [ 0, %0 ], [ %next, %round ]
            %source = call ptr @element(ptr %numbers, i64 %index)
            %number = load i64, ptr %source
            %following = xor i64 %number, 5
            %next = add nuw i64 %index, 1
            %destination = call ptr @element(ptr %numbers, i64 %next)
            store i64 %following, ptr %destination
            %continues = icmp ult i64 %next, %count
            br i1 %continues, label %round, label %done
        done:
            ret void
        }
    ";

    #[test]
    fn a_loop_does_not_read_the_element_that_its_previous_round_wrote() {
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(SERIES.as_bytes(), "fixture");
        let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");
        let element = module.get_function("element").expect("the fixture declares the address");
        let builder = context.create_builder();

        builder.position_at_end(context.append_basic_block(element, "entry"));

        let [first, index] = element.get_params()[..] else {
            panic!("the address has a pointer and an index");
        };

        let address = build_element_pointer(
            &context,
            &builder,
            first.into_pointer_value(),
            index.into_int_value(),
            8,
            "address",
        )
        .expect("the address can be built");

        builder.build_return(Some(&address)).expect("the address can be returned");

        let target = CodegenTarget::for_native(NativeTarget::X86_64LinuxGnu);
        let machine = LlvmTargetMachine::create(&target).expect("native target is supported");

        machine.configure_module(&module);

        // This is how the preparation of a unit and the link find values that memory already gave.
        machine
            .run_passes(&module, "always-inline,function(gvn)")
            .expect("the passes accept the fixture");

        let round = module
            .get_function("series")
            .expect("the fixture defines the loop")
            .get_basic_blocks()
            .into_iter()
            .find(|block| block.get_name() == c"round")
            .expect("the loop has a round");

        assert!(
            round
                .get_instructions()
                .all(|instruction| instruction.get_opcode() != InstructionOpcode::Load),
            "{}",
            module.print_to_string().to_string()
        );
    }
}
