use bray_codegen::{CodegenFailure, CodegenTypeBehavior, CodegenTypeKind};
use bray_ir::{MirOperationId, MirStandardLibraryHelper, MirTextOperation, MirTextOperationKind};
use inkwell::AtomicOrdering;
use inkwell::IntPredicate;
use inkwell::values::{BasicValue, BasicValueEnum, IntValue, PointerValue};

use super::super::core::UnitTranslator;
use super::super::support::llvm;

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(in super::super) fn translate_text(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let result = match operation.kind() {
            MirTextOperationKind::ScalarCount => self.text_scalar_count(operation_id, operation)?,
            MirTextOperationKind::IsEmpty => self.text_is_empty(operation)?,
            MirTextOperationKind::Equals => {
                self.text_comparison(operation_id, operation, MirStandardLibraryHelper::StringEquals)?
            }
            MirTextOperationKind::Compare => {
                self.text_comparison(operation_id, operation, MirStandardLibraryHelper::StringCompare)?
            }
            MirTextOperationKind::ScalarAt => self.text_scalar_at(operation_id, operation)?,
            MirTextOperationKind::Utf8 => self.text_utf8(operation)?,
            MirTextOperationKind::FromUtf8 => self.text_from_utf8(operation_id, operation)?,
            MirTextOperationKind::CharacterScalarValue => self.character_scalar_value(operation_id, operation)?,
            MirTextOperationKind::CharacterFromScalarValue => {
                self.character_from_scalar_value(operation_id, operation)?
            }
            MirTextOperationKind::CharacterUtf8Length => self.character_utf8_length(operation_id, operation)?,
            MirTextOperationKind::CharacterUtf8Byte => self.character_utf8_byte(operation_id, operation)?,
            MirTextOperationKind::CharacterIsAlphabetic => {
                self.character_predicate(operation_id, operation, MirStandardLibraryHelper::CharacterIsAlphabetic)?
            }
            MirTextOperationKind::CharacterIsNumeric => {
                self.character_predicate(operation_id, operation, MirStandardLibraryHelper::CharacterIsNumeric)?
            }
            MirTextOperationKind::CharacterIsWhitespace => {
                self.character_predicate(operation_id, operation, MirStandardLibraryHelper::CharacterIsWhitespace)?
            }
            MirTextOperationKind::Release => {
                self.release_string(operation_id, operation)?;

                return Ok(None);
            }
        };

        Ok(Some(result))
    }

    pub(in super::super) fn retain_string(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(), CodegenFailure> {
        if !self.string_type(ty) {
            return Ok(());
        }

        let (_, _, owner) = self.string_parts(value, ty)?;

        let retained = self.types.context().append_basic_block(self.function, "string.retain");

        let done = self.types.context().append_basic_block(self.function, "string.retained");

        let owned = llvm(self.builder.build_is_not_null(owner, "string.owned"))?;

        llvm(self.builder.build_conditional_branch(owned, retained, done))?;

        self.builder.position_at_end(retained);

        let one = self.pointer_integer_type().const_int(1, false);

        llvm(
            self.builder
                .build_atomicrmw(inkwell::AtomicRMWBinOp::Add, owner, one, AtomicOrdering::Monotonic),
        )?;

        llvm(self.builder.build_unconditional_branch(done))?;

        self.builder.position_at_end(done);

        Ok(())
    }

    fn text_utf8(&mut self, operation: &MirTextOperation) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let (data, length) = self.only_string_view(operation)?;

        let result = operation
            .result_type()
            .expect("checked MIR text translation requires an established mapping or value");

        self.construct_positional_product(result, &[data.into(), length.into()])
    }

    fn text_from_utf8(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let operands = self.text_operands(operation)?;

        let [(bytes, bytes_type)] = operands.as_slice() else {
            panic!("checked MIR text translation violated an established compiler contract");
        };

        let (data, length) = self.slice_parts_value(*bytes, *bytes_type)?;

        let (text, text_type) = self.invoke_text_helper_result(
            operation_id,
            MirStandardLibraryHelper::StringFromUtf8,
            &[data.into(), length.into()],
        )?;

        self.owned_text(operation, text, text_type)
    }

    fn release_string(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
    ) -> Result<(), CodegenFailure> {
        let operands = self.text_operands(operation)?;

        let [(value, ty)] = operands.as_slice() else {
            panic!("checked MIR text translation violated an established compiler contract");
        };

        let (_, length, owner) = self.string_parts(*value, *ty)?;

        let release = self.types.context().append_basic_block(self.function, "string.release");

        let leave = self.types.context().append_basic_block(self.function, "string.leave");

        let deallocate = self.types.context().append_basic_block(self.function, "string.deallocate");

        let done = self.types.context().append_basic_block(self.function, "string.released");

        let owned = llvm(self.builder.build_is_not_null(owner, "string.owned"))?;

        llvm(self.builder.build_conditional_branch(owned, release, done))?;

        self.builder.position_at_end(release);

        let integer = self.pointer_integer_type();
        let one = integer.const_int(1, false);

        // Only an owner can add another one. While this value is the only owner, a load is enough, and it costs a small part
        // of what the decrement does.
        let owners = llvm(self.builder.build_load(integer, owner, "string.owners"))?;

        owners
            .as_instruction_value()
            .expect("a load is an instruction")
            .set_atomic_ordering(AtomicOrdering::Acquire)
            .expect("an integer of the size of a pointer loads atomically");

        let only =
            llvm(
                self.builder
                    .build_int_compare(IntPredicate::EQ, owners.into_int_value(), one, "string.only_owner"),
            )?;

        llvm(self.builder.build_conditional_branch(only, deallocate, leave))?;

        self.builder.position_at_end(leave);

        let previous = llvm(self.builder.build_atomicrmw(
            inkwell::AtomicRMWBinOp::Sub,
            owner,
            one,
            AtomicOrdering::AcquireRelease,
        ))?;

        let last = llvm(
            self.builder
                .build_int_compare(IntPredicate::EQ, previous, one, "string.last_owner"),
        )?;

        llvm(self.builder.build_conditional_branch(last, deallocate, done))?;

        self.builder.position_at_end(deallocate);

        let bytes = llvm(self.builder.build_int_add(
            length,
            integer.const_int(u64::from(integer.get_bit_width() / 8), false),
            "string.allocation_size",
        ))?;

        let alignment = integer.const_int(u64::from(integer.get_bit_width() / 8), false);

        self.free_memory(operation_id, owner, bytes, alignment)?;

        llvm(self.builder.build_unconditional_branch(done))?;

        self.builder.position_at_end(done);

        Ok(())
    }

    pub(super) fn only_string_view(
        &mut self,
        operation: &MirTextOperation,
    ) -> Result<(PointerValue<'context>, IntValue<'context>), CodegenFailure> {
        let operands = self.text_operands(operation)?;

        let [(value, ty)] = operands.as_slice() else {
            panic!("checked MIR text translation violated an established compiler contract");
        };

        let (data, length, _) = self.string_view_parts(*value, *ty)?;

        Ok((data, length))
    }

    /// Reads the operands without another reference to the memory of a string, because no text operation keeps one.
    pub(super) fn text_operands(
        &mut self,
        operation: &MirTextOperation,
    ) -> Result<Vec<(BasicValueEnum<'context>, bray_symbols::TypeId)>, CodegenFailure> {
        if operation.operands().len() != operation.operand_types().len() {
            panic!("checked MIR text translation violated an established compiler contract");
        }

        operation
            .operands()
            .iter()
            .zip(operation.operand_types())
            .map(|(operand, ty)| self.observed_operand(operand).map(|value| (value, *ty)))
            .collect()
    }

    pub(in super::super) fn string_view_parts(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(PointerValue<'context>, IntValue<'context>, PointerValue<'context>), CodegenFailure> {
        let mapping = self
            .type_mapping(ty)
            .expect("checked MIR text translation requires an established mapping or value");

        let CodegenTypeKind::Pointer { target, .. } = mapping.kind() else {
            return self.string_parts(value, ty);
        };

        // The value of a string is its address too.
        self.string_parts(value, *target)
    }

    /// Compares the text of two strings.
    pub(in super::super) fn equal_strings(
        &mut self,
        left: BasicValueEnum<'context>,
        right: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        let (left_data, left_length, _) = self.string_parts(left, ty)?;

        let (right_data, right_length, _) = self.string_parts(right, ty)?;

        let context = self.types.context();
        let boolean = context.bool_type();
        let byte = context.i8_type();
        let count = left_length.get_type();
        let source = self.builder.get_insert_block().expect("comparison has its source block");
        let next = context.append_basic_block(self.function, "string.equal.next");
        let compare = context.append_basic_block(self.function, "string.equal.byte");
        let done = context.append_basic_block(self.function, "string.equal.done");

        let same_length =
            llvm(
                self.builder
                    .build_int_compare(IntPredicate::EQ, left_length, right_length, "string.equal.length"),
            )?;

        llvm(self.builder.build_conditional_branch(same_length, next, done))?;

        self.builder.position_at_end(next);

        let index = llvm(self.builder.build_phi(count, "string.equal.index"))?;
        let position = index.as_basic_value().into_int_value();

        let finished =
            llvm(
                self.builder
                    .build_int_compare(IntPredicate::EQ, position, left_length, "string.equal.finished"),
            )?;

        llvm(self.builder.build_conditional_branch(finished, done, compare))?;

        self.builder.position_at_end(compare);

        let mut bytes = Vec::with_capacity(2);

        for data in [left_data, right_data] {
            let place = self.dynamic_offset_pointer(data, position, 1)?;

            bytes.push(llvm(self.builder.build_load(byte, place, "string.equal.value"))?.into_int_value());
        }

        let same_byte =
            llvm(
                self.builder
                    .build_int_compare(IntPredicate::EQ, bytes[0], bytes[1], "string.equal.same"),
            )?;

        let following = llvm(self.builder.build_int_add(
            position,
            count.const_int(1, false),
            "string.equal.following",
        ))?;

        llvm(self.builder.build_conditional_branch(same_byte, next, done))?;

        index.add_incoming(&[(&count.const_zero(), source), (&following, compare)]);

        self.builder.position_at_end(done);

        let equal = llvm(self.builder.build_phi(boolean, "string.equal"))?;

        equal.add_incoming(&[
            (&boolean.const_zero(), source),
            (&boolean.const_int(1, false), next),
            (&boolean.const_zero(), compare),
        ]);

        Ok(equal.as_basic_value().into_int_value())
    }

    fn string_parts(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(PointerValue<'context>, IntValue<'context>, PointerValue<'context>), CodegenFailure> {
        let fields = self.text_aggregate_fields(ty, 3);

        let data = self.layout_field_value(value, &fields, 0)?.into_pointer_value();

        let owner = self.layout_field_value(value, &fields, 1)?.into_pointer_value();

        let length = self.layout_field_value(value, &fields, 2)?.into_int_value();

        Ok((data, length, owner))
    }

    pub(super) fn slice_parts_value(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(PointerValue<'context>, IntValue<'context>), CodegenFailure> {
        let fields = self.text_aggregate_fields(ty, 2);

        let data = self.layout_field_value(value, &fields, 0)?.into_pointer_value();

        let length = self.layout_field_value(value, &fields, 1)?.into_int_value();

        Ok((data, length))
    }

    pub(super) fn string_value(
        &mut self,
        ty: bray_symbols::TypeId,
        data: PointerValue<'context>,
        length: IntValue<'context>,
        owner: PointerValue<'context>,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        self.construct_positional_product(ty, &[data.into(), owner.into(), length.into()])
    }

    pub(super) fn string_type(&self, ty: bray_symbols::TypeId) -> bool {
        self.type_mapping(ty)
            .is_some_and(|mapping| mapping.behavior() == Some(CodegenTypeBehavior::String))
    }

    fn text_aggregate_fields(
        &self,
        ty: bray_symbols::TypeId,
        count: usize,
    ) -> std::sync::Arc<[bray_codegen::CodegenFieldLayout]> {
        let mapping = self
            .type_mapping(ty)
            .unwrap_or_else(|| panic!("text aggregate type {ty:?} has no codegen mapping"));

        let CodegenTypeKind::Aggregate(fields) = mapping.kind() else {
            panic!("text aggregate type {ty:?} maps to {:?}", mapping.kind());
        };

        assert_eq!(fields.len(), count, "text aggregate type {ty:?} must have {count} fields");

        fields.clone()
    }
}
