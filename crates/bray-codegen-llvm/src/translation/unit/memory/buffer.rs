use bray_codegen::CodegenFailure;
use bray_ir::{MirMemoryOperation, MirOperation, MirOperationId};
use inkwell::IntPredicate;
use inkwell::values::{BasicValueEnum, PointerValue};

use super::super::core::UnitTranslator;
use super::super::support::llvm;
use super::support::OwnedMemory;
use crate::translation::clear_storage;

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(super) fn translate_raw_buffer_push(
        &mut self,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<(), CodegenFailure> {
        let [buffer, value] = memory.operands() else {
            panic!("checked raw buffer append retains its owner and value");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, memory.operand_types()[0])?;

        let pointer = self.memory_owner_address(buffer.into(), &fields)?;
        let initialized = self.memory_aggregate_integer(buffer.into(), &fields, 2)?;

        let pointer = self.dynamic_offset_pointer(pointer, initialized, self.memory_layout(element).size())?;

        let value = self.operand(value)?;

        self.store_value(pointer, value, element)?;

        let initialized = llvm(self.builder.build_int_add(
            initialized,
            self.pointer_integer_type().const_int(1, false),
            "memory.buffer.appended",
        ))?;

        self.store_aggregate_field(buffer, &fields, 2, initialized.into())
    }

    pub(super) fn translate_raw_buffer_pop(
        &mut self,
        operation: &MirOperation,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked raw buffer removal retains its owner");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, memory.operand_types()[0])?;

        let pointer = self.memory_owner_address(buffer.into(), &fields)?;
        let initialized = self.memory_aggregate_integer(buffer.into(), &fields, 2)?;

        let initialized = llvm(self.builder.build_int_sub(
            initialized,
            self.pointer_integer_type().const_int(1, false),
            "memory.buffer.removed",
        ))?;

        let pointer = self.dynamic_offset_pointer(pointer, initialized, self.memory_layout(element).size())?;

        let value = self.load_result(operation, pointer, element, "memory.buffer.value")?;

        self.store_aggregate_field(buffer, &fields, 2, initialized.into())?;

        Ok(value)
    }

    pub(super) fn translate_raw_buffer_address(
        &mut self,
        memory: &MirMemoryOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [buffer_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, *buffer_type)?;

        self.memory_owner_address(buffer.into(), &fields).map(Into::into)
    }

    pub(super) fn translate_raw_buffer_field(
        &mut self,
        memory: &MirMemoryOperation,
        field: usize,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [buffer_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, *buffer_type)?;

        self.layout_field_value(buffer.into(), &fields, field)
    }

    pub(super) fn translate_raw_buffer_slice(
        &mut self,
        operation: &MirOperation,
        memory: &MirMemoryOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [buffer_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, *buffer_type)?;

        let pointer = self.memory_owner_address(buffer.into(), &fields)?;
        let initialized = self.memory_aggregate_integer(buffer.into(), &fields, 2)?;
        let result = self.operation_result_type(operation);

        self.construct_positional_product(result, &[pointer.into(), initialized.into()])
    }

    pub(super) fn translate_raw_buffer_spare_pointer(
        &mut self,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [buffer_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, *buffer_type)?;

        let pointer = self.memory_owner_address(buffer.into(), &fields)?;
        let initialized = self.memory_aggregate_integer(buffer.into(), &fields, 2)?;
        let stride = self.memory_layout(element).size();

        self.dynamic_offset_pointer(pointer, initialized, stride)
    }

    pub(super) fn translate_raw_buffer_set_initialized_count(
        &mut self,
        memory: &MirMemoryOperation,
    ) -> Result<(), CodegenFailure> {
        let [buffer, count] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [buffer_type, _] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, *buffer_type)?;

        let count = self.operand(count)?;

        self.store_aggregate_field(buffer, &fields, 2, count)
    }

    pub(super) fn translate_raw_buffer_release(
        &mut self,
        operation: MirOperationId,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<(), CodegenFailure> {
        let [buffer] = memory.operands() else {
            panic!("checked raw buffer release retains its owner");
        };

        let (buffer, ty, fields) = self.raw_buffer(buffer, memory.operand_types()[0])?;

        let pointer = self.memory_owner_address(buffer.into(), &fields)?;
        let capacity = self.memory_aggregate_integer(buffer.into(), &fields, 1)?;
        let stride = self.memory_layout(element).size();

        let alignment = self
            .pointer_integer_type()
            .const_int(self.memory_layout(element).alignment().get(), false);

        let bytes = llvm(self.builder.build_int_mul(
            capacity,
            self.pointer_integer_type().const_int(stride, false),
            "memory.buffer.bytes",
        ))?;

        let present = llvm(self.builder.build_int_compare(
            IntPredicate::NE,
            capacity,
            self.pointer_integer_type().const_zero(),
            "memory.buffer.owns_storage",
        ))?;

        let release = self.types.context().append_basic_block(self.function, "memory.buffer.release");

        let done = self.types.context().append_basic_block(self.function, "memory.buffer.released");

        llvm(self.builder.build_conditional_branch(present, release, done))?;

        self.builder.position_at_end(release);

        self.free_memory(operation, pointer, bytes, alignment)?;

        llvm(self.builder.build_unconditional_branch(done))?;
        self.builder.position_at_end(done);

        let mapped = self.types.map(ty)?;

        clear_storage(&self.builder, self.types, buffer, mapped)?;

        Ok(())
    }

    pub(super) fn translate_raw_buffer_replace(&mut self, memory: &MirMemoryOperation) -> Result<(), CodegenFailure> {
        let [destination, source] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [_, source_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let destination = self.memory_pointer(destination)?;

        let (source, _) = self.memory_aggregate_operand(source, *source_type, 3)?;

        self.store_value(destination, source, *source_type)
    }

    pub(super) fn translate_raw_buffer_relocate(
        &mut self,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<(), CodegenFailure> {
        let [source, destination] = memory.operands() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let [source_type, destination_type] = memory.operand_types() else {
            panic!("checked MIR memory translation violated an established compiler contract");
        };

        let (source, _, source_fields) = self.raw_buffer(source, *source_type)?;

        let (destination, _, destination_fields) = self.raw_buffer(destination, *destination_type)?;

        let source_pointer = self.memory_owner_address(source.into(), &source_fields)?;
        let initialized = self.memory_aggregate_integer(source.into(), &source_fields, 2)?;

        let destination_pointer = self.memory_owner_address(destination.into(), &destination_fields)?;

        let layout = self.memory_layout(element);

        let bytes = llvm(self.builder.build_int_mul(
            initialized,
            self.pointer_integer_type().const_int(layout.size(), false),
            "memory.buffer.relocate.bytes",
        ))?;

        let alignment = crate::conversion::target_value(
            layout.alignment().get(),
            bray_diagnostics::DiagnosticTargetConstraint::MemoryBufferAlignment,
        )?;

        llvm(
            self.builder
                .build_memcpy(destination_pointer, alignment, source_pointer, alignment, bytes),
        )?;

        self.observe_memory_copy(bytes)?;

        self.store_aggregate_field(destination, &destination_fields, 2, initialized.into())?;

        self.store_aggregate_field(source, &source_fields, 2, self.pointer_integer_type().const_zero().into())
    }

    /// Gives a buffer memory for more elements. Without that memory the buffer stays as it is and the result is false.
    pub(super) fn translate_raw_buffer_grow(
        &mut self,
        operation: MirOperationId,
        memory: &MirMemoryOperation,
        element: bray_symbols::TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let [buffer, capacity] = memory.operands() else {
            panic!("checked raw buffer growth retains its owner and capacity");
        };

        let (buffer, _, fields) = self.raw_buffer(buffer, memory.operand_types()[0])?;

        let capacity = self.pointer_sized_memory_operand(capacity)?;
        let previous = self.memory_owner_address(buffer.into(), &fields)?;
        let initialized = self.memory_aggregate_integer(buffer.into(), &fields, 2)?;

        let layout = self.memory_layout(element);
        let stride = self.pointer_integer_type().const_int(layout.size(), false);
        let alignment = self.pointer_integer_type().const_int(layout.alignment().get(), false);
        let kept = llvm(self.builder.build_int_mul(initialized, stride, "memory.buffer.grow.kept"))?;
        let bytes = llvm(self.builder.build_int_mul(capacity, stride, "memory.buffer.grow.bytes"))?;

        let pointer = self.reallocate_memory(operation, previous, kept, bytes, alignment)?;
        let grown = llvm(self.builder.build_is_not_null(pointer, "memory.buffer.grown"))?;

        let store = self
            .types
            .context()
            .append_basic_block(self.function, "memory.buffer.grow.store");

        let done = self
            .types
            .context()
            .append_basic_block(self.function, "memory.buffer.grow.done");

        llvm(self.builder.build_conditional_branch(grown, store, done))?;

        self.builder.position_at_end(store);

        self.observe_memory_allocation(bytes)?;

        let owner = self.construct_positional_product(fields[0].ty(), &[pointer.into()])?;

        self.store_aggregate_field(buffer, &fields, 0, owner)?;
        self.store_aggregate_field(buffer, &fields, 1, capacity.into())?;

        llvm(self.builder.build_unconditional_branch(done))?;
        self.builder.position_at_end(done);

        Ok(grown.into())
    }

    pub(super) fn raw_buffer(
        &mut self,
        buffer: &bray_ir::MirOperand,
        buffer_type: bray_symbols::TypeId,
    ) -> Result<OwnedMemory<'context>, CodegenFailure> {
        let owned = self.owned_memory(buffer, buffer_type)?;

        assert_eq!(owned.2.len(), 3, "a buffer has a pointer, a capacity and a number of elements");

        Ok(owned)
    }
}
