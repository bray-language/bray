use std::collections::BTreeMap;

use super::core::UnitTranslator;
use super::support::{llvm, next_helper};
use bray_codegen::{CodegenFailure, CodegenTypeKind, CodegenUnionVariantLayout};
use bray_ir::{
    ConstructionInputId, ConstructionTarget, ConversionTarget, MirAggregate, MirAggregateKind, MirConstruction,
    MirHelperReference, MirOperation, SelectedConversion,
};
use bray_symbols::TypeId;
use inkwell::values::{BasicValueEnum, PointerValue};

/// The longest repeated array prefix that gets one store per element.
///
/// Separate stores let LLVM keep the elements of a small array in registers. A longer array doesn't fit there, and a
/// loop fills it with less code.
const MAXIMUM_DIRECT_ELEMENTS: u64 = 16;

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(super) fn translate_aggregate(
        &mut self,
        operation: &MirOperation,
        aggregate: &MirAggregate,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let result = self.operation_result_type(operation);

        // The mapping is immutable, but operand translation mutates task-local caches.
        let kind = self
            .type_mapping(result)
            .map(|mapping| mapping.kind().clone())
            .expect("checked MIR construction translation requires an established mapping or value");

        match aggregate.kind() {
            MirAggregateKind::Tuple => {
                let CodegenTypeKind::Aggregate(fields) = &kind else {
                    panic!("checked MIR construction translation violated an established compiler contract");
                };

                assert_eq!(aggregate.operands().len(), fields.len(), "an aggregate value has every field");

                let value = self.result_place(operation, "aggregate.value")?;

                for (index, operand) in aggregate.operands().iter().enumerate() {
                    let operand = self.operand(operand)?;

                    self.store_aggregate_field(value, fields, index, operand)?;
                }

                Ok(value.into())
            }
            MirAggregateKind::Array => {
                let CodegenTypeKind::Array { length, .. } = kind else {
                    panic!("checked MIR construction translation violated an established compiler contract");
                };

                assert_eq!(aggregate.operands().len() as u64, length, "an array value has every element");

                let value = self.result_place(operation, "aggregate.value")?;

                if let Some(elements) = self.constant_array(aggregate, result)? {
                    let elements = self.constant_global(result, elements);

                    self.store_value(value, elements.into(), result)?;

                    return Ok(value.into());
                }

                for (index, operand) in (0..length).zip(aggregate.operands()) {
                    let operand = self.operand(operand)?;

                    self.store_array_element(value, result, index, operand)?;
                }

                Ok(value.into())
            }
            MirAggregateKind::RepeatedArray => {
                let [element] = aggregate.operands() else {
                    panic!("a checked repeated array has exactly one element operand");
                };

                let CodegenTypeKind::Array { element: element_type, length } = kind else {
                    panic!("checked MIR construction translation violated an established compiler contract");
                };

                let element = self.operand(element)?;

                let storage = self.result_place(operation, "aggregate.repeated")?;

                self.fill_repeated_array(storage, element_type, length, element)?;

                Ok(storage.into())
            }
            MirAggregateKind::UnionVariant(variant) => {
                let (storage, layout) = self.start_union(operation, variant)?;

                assert_eq!(
                    aggregate.operands().len(),
                    layout.fields().len(),
                    "a union value has every field of its variant"
                );

                for (operand, field) in aggregate.operands().iter().zip(layout.fields()) {
                    let operand = self.operand(operand)?;
                    let destination = self.field_place(storage, field)?;

                    self.write_place(destination, operand, field.ty())?;
                }

                self.place_value(storage, result, "aggregate.union")
            }
            MirAggregateKind::PartsBuilder | MirAggregateKind::FromParts => {
                panic!("a body with known parts has no {:?}", aggregate.kind())
            }
            MirAggregateKind::NullablePresent => {
                let [operand] = aggregate.operands() else {
                    panic!("checked MIR construction translation violated an established compiler contract");
                };

                let operand = self.operand(operand)?;

                self.construct_nullable_present(result, operand, self.result_destination(operation))
            }
        }
    }

    /// Returns the storage that a result with parts moves to, so that the operation can build it there.
    pub(super) fn result_destination(&self, operation: &MirOperation) -> Option<PointerValue<'context>> {
        operation.result().and_then(|result| self.value_destination(result))
    }

    /// Returns the storage where an operation builds a result with parts, which the operation writes.
    fn result_place(&mut self, operation: &MirOperation, name: &str) -> Result<PointerValue<'context>, CodegenFailure> {
        match self.result_destination(operation) {
            Some(storage) => Ok(storage),
            None => self.unwritten_value(self.operation_result_type(operation), name),
        }
    }

    /// Fills an array whose elements all have the same value.
    ///
    /// The number of instructions must not depend on a large array length, because one store per element makes the
    /// optimization time of the unit grow much faster than the array.
    fn fill_repeated_array(
        &mut self,
        storage: PointerValue<'context>,
        element_type: TypeId,
        length: u64,
        element: BasicValueEnum<'context>,
    ) -> Result<(), CodegenFailure> {
        let stride = self.mapped_type_size(element_type);

        if let BasicValueEnum::IntValue(element) = element {
            let byte = self.types.context().i8_type();

            let repeated = if element.is_null() {
                Some(byte.const_zero())
            } else {
                (element.get_type() == byte).then_some(element)
            };

            if let Some(repeated) = repeated {
                let count = self.pointer_integer_type().const_int(array_offset(stride, length), false);

                llvm(self.builder.build_memset(storage, 1, repeated, count))?;

                return Ok(());
            }
        }

        let direct = length.min(MAXIMUM_DIRECT_ELEMENTS);

        for index in 0..direct {
            let destination = self.representation_offset_pointer(storage, array_offset(stride, index))?;

            self.store_value(destination, element, element_type)?;
        }

        // Every copy doubles the initialized prefix until it covers the array.
        let mut initialized = direct;

        while initialized < length {
            let copied = initialized.min(length - initialized);
            let destination = self.representation_offset_pointer(storage, array_offset(stride, initialized))?;
            let bytes = self.pointer_integer_type().const_int(array_offset(stride, copied), false);

            llvm(self.builder.build_memcpy(destination, 1, storage, 1, bytes))?;

            initialized += copied;
        }

        Ok(())
    }

    pub(super) fn translate_construction(
        &mut self,
        operation_id: bray_ir::MirOperationId,
        operation: &MirOperation,
        construction: &MirConstruction,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let helpers = self.operation_helpers(operation_id)?;
        let mut helpers = helpers.iter();
        let inputs = self.evaluate_construction_inputs(construction)?;

        let result = self.operation_result_type(operation);

        match construction.target() {
            ConstructionTarget::Struct(_) => {
                if helpers.next().is_some() {
                    panic!("checked MIR construction translation violated an established compiler contract");
                }

                let value = self.result_place(operation, "construction.product")?;

                self.construct_product(value, result, construction, &inputs)
            }
            ConstructionTarget::UnionVariant(variant) => {
                if helpers.next().is_some() {
                    panic!("checked MIR construction translation violated an established compiler contract");
                }

                self.construct_union(operation, variant, construction, &inputs)
            }
            ConstructionTarget::TypeForm { callable, .. } => {
                let helper = next_helper(&mut helpers, &MirHelperReference::TypeForm(callable));
                let value = self.invoke_operation_helper(operation_id, helper, &inputs)?;
                let value = self.materialize_call_result(value, result)?;

                if helpers.next().is_some() {
                    panic!("checked MIR construction translation violated an established compiler contract");
                }

                Ok(value)
            }
        }
    }

    fn evaluate_construction_inputs(
        &mut self,
        construction: &MirConstruction,
    ) -> Result<Vec<BasicValueEnum<'context>>, CodegenFailure> {
        let mut values = BTreeMap::new();

        for input in construction.inputs() {
            let value = self.operand(input.value())?;

            if values.insert(input.ordinal(), value).is_some() {
                panic!("checked MIR construction translation violated an established compiler contract");
            }
        }

        (0..construction.inputs().len())
            .map(|ordinal| {
                let ordinal = crate::conversion::resource_limit(
                    ordinal,
                    bray_diagnostics::DiagnosticCodegenResource::ConstructionFieldOrdinal,
                )?;

                Ok(values
                    .get(&ordinal)
                    .copied()
                    .expect("construction inputs must cover every ordinal"))
            })
            .collect()
    }

    fn construct_product(
        &mut self,
        value: PointerValue<'context>,
        result: bray_symbols::TypeId,
        construction: &MirConstruction,
        inputs: &[BasicValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let mapping = self
            .type_mapping(result)
            .expect("checked MIR construction translation requires an established mapping or value");

        let CodegenTypeKind::Aggregate(fields) = mapping.kind() else {
            panic!("checked MIR construction translation violated an established compiler contract");
        };

        // Field layout is shared and must outlive the mapping borrow during operand translation.
        let fields = fields.clone();

        assert_eq!(
            construction.inputs().len(),
            fields.len(),
            "a constructed product has every field"
        );

        for construction_input in construction.inputs() {
            let input = construction_input.input();

            let input_value = inputs
                .get(crate::conversion::resource_limit::<usize, _>(
                    construction_input.ordinal(),
                    bray_diagnostics::DiagnosticCodegenResource::ConstructionInputOrdinal,
                )?)
                .expect("checked MIR construction translation requires an established mapping or value");

            let ConstructionInputId::StructField(field) = input else {
                panic!("checked MIR construction translation violated an established compiler contract");
            };

            let index = fields
                .iter()
                .position(|layout| layout.reference() == Some(bray_ir::MirFieldReference::Struct(field)))
                .expect("checked MIR construction translation requires an established mapping or value");

            self.store_aggregate_field(value, &fields, index, *input_value)?;
        }

        Ok(value.into())
    }

    fn construct_union(
        &mut self,
        operation: &MirOperation,
        variant: bray_symbols::UnionVariantSymbolId,
        construction: &MirConstruction,
        inputs: &[BasicValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let result = self.operation_result_type(operation);

        let (storage, variant) = self.start_union(operation, variant)?;

        for construction_input in construction.inputs() {
            let input = construction_input.input();

            let input_value = inputs
                .get(crate::conversion::resource_limit::<usize, _>(
                    construction_input.ordinal(),
                    bray_diagnostics::DiagnosticCodegenResource::ConstructionInputOrdinal,
                )?)
                .expect("checked MIR construction translation requires an established mapping or value");

            let ConstructionInputId::UnionPayloadField(field) = input else {
                panic!("checked MIR construction translation violated an established compiler contract");
            };

            let layout = variant
                .payload_field(field)
                .expect("checked MIR construction translation requires an established mapping or value");

            let destination = self.field_place(storage, layout)?;

            self.write_place(destination, *input_value, layout.ty())?;
        }

        self.place_value(storage, result, "construction.union.value")
    }

    /// Returns the storage of a new union value that has the tag of a variant, and the layout of that variant.
    fn start_union(
        &mut self,
        operation: &MirOperation,
        variant: bray_symbols::UnionVariantSymbolId,
    ) -> Result<(PointerValue<'context>, CodegenUnionVariantLayout), CodegenFailure> {
        let result = self.operation_result_type(operation);

        let mapping = self
            .type_mapping(result)
            .expect("checked MIR construction translation requires an established mapping or value");

        let variant = mapping
            .kind()
            .union_variant(variant)
            .cloned()
            .expect("checked MIR construction translation requires an established mapping or value");

        let storage = if self.types.is_address_value(result)? {
            self.result_place(operation, "construction.union")?
        } else {
            let mapped = self.types.map(result)?;

            self.allocate_temporary(mapped, "construction.union")?
        };

        // Only the tag and active fields form the initialized union value. Clearing
        // inactive payload storage makes small variants pay for the largest variant.
        self.store_union_tag(storage, result, variant.tag())?;

        Ok((storage, variant))
    }

    /// Converts a value. A result with parts that needs a storage of its own rests in `destination` if there is one.
    pub(super) fn translate_conversion_plan(
        &mut self,
        value: BasicValueEnum<'context>,
        conversion: &SelectedConversion,
        destination: Option<PointerValue<'context>>,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        match conversion.target() {
            ConversionTarget::CallableContract => Ok(value),
            ConversionTarget::Identity | ConversionTarget::BuiltInScalar => {
                self.convert(value, conversion.source_type(), conversion.target_type())
            }
            ConversionTarget::CVariadicPromotion => {
                let mut value = value;
                let mut source = conversion.source_type();

                // A transparent wrapper receives the promotion of the scalar that it contains.
                while let Some(CodegenTypeKind::Aggregate(fields)) = self.type_mapping(source).map(|ty| ty.kind()) {
                    value = self.layout_field_value(value, fields, 0)?;
                    source = fields[0].ty();
                }

                self.convert(value, source, conversion.target_type())
            }
            ConversionTarget::NullablePresent => {
                self.construct_nullable_present(conversion.target_type(), value, destination)
            }
            ConversionTarget::Trait { .. } | ConversionTarget::TraitConstraint { .. } => {
                panic!("source conversion calls must be lowered through checked MIR outcomes before LLVM translation")
            }
            ConversionTarget::Composite(children) => {
                let target_fields = self.aggregate_fields(conversion.target_type());

                let result = match destination {
                    Some(destination) => destination,
                    None => self.unwritten_value(conversion.target_type(), "conversion.value")?,
                };

                for (index, child) in children.iter().enumerate() {
                    let child_value = self.aggregate_field_value(value, conversion.source_type(), index)?;

                    let child_value = self.translate_conversion_plan(child_value, child, None)?;

                    self.store_aggregate_field(result, &target_fields, index, child_value)?;
                }

                Ok(result.into())
            }
        }
    }
}

fn array_offset(stride: u64, index: u64) -> u64 {
    stride.checked_mul(index).expect("array element offset fits its checked layout")
}
