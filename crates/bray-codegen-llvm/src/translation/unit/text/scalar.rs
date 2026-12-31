use bray_codegen::{CodegenFailure, CodegenResultMapping, CodegenTypeKind};
use bray_ir::{MirHelperReference, MirOperationId, MirStandardLibraryHelper, MirTextOperation};
use inkwell::IntPredicate;
use inkwell::values::{BasicValueEnum, IntValue, PointerValue};

use super::super::core::UnitTranslator;
use super::super::support::{llvm, next_helper, pointer_value};

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(super) fn text_scalar_count(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let (data, length) = self.only_string_view(operation)?;

        self.invoke_text_helper(
            operation_id,
            MirStandardLibraryHelper::StringScalarCount,
            &[data.into(), length.into()],
        )
    }

    pub(super) fn text_is_empty(
        &mut self,
        operation: &MirTextOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let (_, length) = self.only_string_view(operation)?;

        let empty = llvm(self.builder.build_int_compare(
            IntPredicate::EQ,
            length,
            length.get_type().const_zero(),
            "string.empty",
        ))?;

        Ok(empty.into())
    }

    /// Compares the bytes of two strings, arrays or slices with `helper`, which returns whether they are equal or how they are ordered.
    pub(super) fn text_comparison(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
        helper: MirStandardLibraryHelper,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let operands = self.text_operands(operation)?;

        let [(left, left_type), (right, right_type)] = operands.as_slice() else {
            panic!("checked MIR text translation violated an established compiler contract");
        };

        let (left_data, left_length) = self.compared_bytes(*left, *left_type)?;

        let (right_data, right_length) = self.compared_bytes(*right, *right_type)?;

        self.invoke_text_helper(
            operation_id,
            helper,
            &[
                left_data.into(),
                left_length.into(),
                right_data.into(),
                right_length.into(),
            ],
        )
    }

    /// Returns the start and the number of the bytes that a string or a borrowed string, array or slice has.
    fn compared_bytes(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(PointerValue<'context>, IntValue<'context>), CodegenFailure> {
        let kind = |ty| self.type_mapping(ty).expect("a compared value has a mapping").kind();

        let (data, length, element) = match kind(ty) {
            CodegenTypeKind::Pointer { target, .. }
                if let CodegenTypeKind::Array { element, length } = kind(*target) =>
            {
                let length = self.pointer_integer_type().const_int(*length, false);

                (
                    pointer_value(value).expect("the borrow of an array is its address"),
                    length,
                    *element,
                )
            }
            CodegenTypeKind::Aggregate(fields)
                if let [data, _] = &**fields
                    && let CodegenTypeKind::Pointer { target, .. } = kind(data.ty()) =>
            {
                let element = *target;

                let (data, length) = self.slice_parts_value(value, ty)?;

                (data, length, element)
            }
            _ => {
                let (data, length, _) = self.string_view_parts(value, ty)?;

                return Ok((data, length));
            }
        };

        let size = length.get_type().const_int(self.mapped_type_size(element), false);

        Ok((data, llvm(self.builder.build_int_nuw_mul(length, size, "compared.bytes"))?))
    }

    pub(super) fn text_scalar_at(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let operands = self.text_operands(operation)?;

        let [(text, text_type), (index, _)] = operands.as_slice() else {
            panic!("checked MIR text translation violated an established compiler contract");
        };

        let (data, length, _) = self.string_view_parts(*text, *text_type)?;

        let index = self.pointer_sized_integer(*index)?;

        self.invoke_nullable_text_helper(
            operation_id,
            operation,
            MirStandardLibraryHelper::StringScalarAt,
            &[data.into(), length.into(), index.into()],
        )
    }

    pub(super) fn invoke_text_helper(
        &mut self,
        operation_id: MirOperationId,
        helper: MirStandardLibraryHelper,
        arguments: &[BasicValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        self.invoke_text_helper_result(operation_id, helper, arguments)
            .map(|(value, _)| value)
    }

    pub(super) fn invoke_text_helper_result(
        &mut self,
        operation_id: MirOperationId,
        helper: MirStandardLibraryHelper,
        arguments: &[BasicValueEnum<'context>],
    ) -> Result<(BasicValueEnum<'context>, bray_symbols::TypeId), CodegenFailure> {
        let reference = MirHelperReference::StandardLibrary(helper);
        let helpers = self.operation_helpers(operation_id)?;
        let mut helpers = helpers.iter();
        let helper = next_helper(&mut helpers, &reference);

        if helpers.next().is_some() {
            panic!("checked MIR text translation violated an established compiler contract");
        }

        let result_type = helper
            .symbol()
            .and_then(|key| self.request.mappings().symbol(key))
            .and_then(|symbol| match symbol.signature().result() {
                CodegenResultMapping::Direct { ty, .. } => Some(*ty),
                CodegenResultMapping::Indirect { pointee, .. } => Some(*pointee),
                CodegenResultMapping::Void => None,
            })
            .expect("checked MIR text translation requires an established mapping or value");

        let result = self
            .invoke_helper(helper, arguments)?
            .expect("checked MIR text translation requires an established mapping or value");

        Ok((result, result_type))
    }

    pub(super) fn invoke_nullable_text_helper(
        &mut self,
        operation_id: MirOperationId,
        operation: &MirTextOperation,
        helper: MirStandardLibraryHelper,
        arguments: &[BasicValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let (value, source_type) = self.invoke_text_helper_result(operation_id, helper, arguments)?;

        let result_type = operation
            .result_type()
            .expect("checked MIR text translation requires an established mapping or value");

        if self.types.map(source_type)? == self.types.map(result_type)? {
            return Ok(value);
        }

        let present = self.nullable_present(value, source_type)?;
        let payload = self.nullable_value(value, source_type)?;
        let present_value = self.construct_nullable_present(result_type, payload, None)?;
        let absent_value = self.construct_nullable_absent(result_type)?;

        llvm(
            self.builder
                .build_select(present, present_value, absent_value, "text.nullable.result"),
        )
    }

    pub(super) fn owned_text(
        &mut self,
        operation: &MirTextOperation,
        text: BasicValueEnum<'context>,
        text_type: bray_symbols::TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let data = self.aggregate_field_value(text, text_type, 0)?;
        let data = pointer_value(data).expect("text aggregates must contain a data pointer");

        let length = self.aggregate_field_value(text, text_type, 1)?.into_int_value();

        let owner = self.aggregate_field_value(text, text_type, 2)?;
        let owner = pointer_value(owner).expect("text aggregates must contain an owner pointer");

        let result = operation
            .result_type()
            .expect("checked MIR text translation requires an established mapping or value");

        self.string_value(result, data, length, owner)
    }
}
