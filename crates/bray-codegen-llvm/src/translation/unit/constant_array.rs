use bray_codegen::{CodegenFailure, CodegenTypeKind, CodegenTypeMapping};
use bray_ir::{
    ConstructionInputId, ConstructionTarget, MirAggregate, MirAggregateKind, MirFieldReference, MirOperand,
    MirOperationKind, MirValueId, MirValueOrigin,
};
use bray_symbols::{ConstantValueId, TypeId};
use inkwell::values::BasicValueEnum;

use super::core::UnitTranslator;

impl<'context> UnitTranslator<'context, '_, '_, '_> {
    /// Returns the constant for an array of listed elements, or none when the program calculates one of them.
    ///
    /// An array of constants is copied from read-only memory. Storing each element would repeat the work of a whole table
    /// at every use, and LLVM leaves out the copy when nothing changes the array.
    pub(super) fn constant_array(
        &mut self,
        array: &MirAggregate,
        ty: TypeId,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let size = self.mapped_type_size(ty);

        let Some(stride) = size.checked_div(array.operands().len() as u64) else {
            return Ok(None);
        };

        let places = (0..array.operands().len() as u64).map(|index| (index * stride, stride));

        self.constant_parts(size, places.zip(array.operands()))
    }

    /// Returns the constant with the given parts, each with its offset and size, or none when one isn't a constant.
    fn constant_parts<'operand>(
        &mut self,
        size: u64,
        parts: impl IntoIterator<Item = ((u64, u64), &'operand MirOperand)>,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let mut constants = Vec::new();

        for ((offset, size), operand) in parts {
            let Some(constant) = self.constant_operand(operand)? else {
                return Ok(None);
            };

            constants.push((offset, size, constant));
        }

        crate::mapping::constant::physical_aggregate(self.types, size, constants).map(Some)
    }

    fn constant_operand(&mut self, operand: &MirOperand) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        match operand {
            MirOperand::Constant { value, ty } => self.constant_value(*value, *ty),
            MirOperand::ConstantTerm { term, .. } => {
                let value = self
                    .request
                    .mappings()
                    .constant_term(self.instance.key(), *term)
                    .expect("checked MIR term operand requires a concrete mapping");

                let constant = self
                    .request
                    .mappings()
                    .constant(value)
                    .expect("a concrete constant term has a mapped value");

                self.constant_value(value, constant.representation())
            }
            MirOperand::Value(value) => self.constant_composite(*value),
            // An element with a cleanup rests in a storage of its own until the array takes it.
            MirOperand::Move(place) => match self.placed_values.carried(place).cloned() {
                Some(stored) => self.constant_operand(&stored),
                None => Ok(None),
            },
            MirOperand::Immediate { .. } | MirOperand::Copy(_) => Ok(None),
        }
    }

    fn constant_value(
        &mut self,
        value: ConstantValueId,
        ty: TypeId,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let mapping = self
            .request
            .mappings()
            .constant_with_representation(value, ty)
            .expect("a constant operand has a mapped value");

        if self.holds_address_of(mapping, ty) {
            return Ok(None);
        }

        self.constant_initializer(value, ty).map(Some)
    }

    /// Returns the constant for a struct, a tuple or an array that the unit builds from constants only.
    fn constant_composite(&mut self, value: MirValueId) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let unit = self.unit;
        let value = unit.value(value).expect("a valid operand names a value of its unit");

        let MirValueOrigin::Operation(operation) = value.origin() else {
            return Ok(None);
        };

        let kind = unit
            .operation(operation)
            .expect("an operation result names an operation of its unit")
            .kind();

        let size = self.mapped_type_size(value.ty());

        let fields = match self.type_mapping(value.ty()).map(CodegenTypeMapping::kind) {
            Some(CodegenTypeKind::Aggregate(fields)) => fields,
            Some(CodegenTypeKind::Array { .. }) => {
                let MirOperationKind::Aggregate(array) = kind else {
                    return Ok(None);
                };

                return match array.kind() {
                    MirAggregateKind::Array => self.constant_array(array, value.ty()),
                    _ => Ok(None),
                };
            }
            _ => return Ok(None),
        };

        let parts = match kind {
            MirOperationKind::Aggregate(tuple) if tuple.kind() == MirAggregateKind::Tuple => {
                fields.iter().zip(tuple.operands()).collect::<Vec<_>>()
            }
            MirOperationKind::Construct(product) if matches!(product.target(), ConstructionTarget::Struct(_)) => {
                product
                    .inputs()
                    .iter()
                    .map(|input| {
                        let ConstructionInputId::StructField(name) = input.input() else {
                            panic!("a struct is built from its fields, not from {:?}", input.input());
                        };

                        let field = fields
                            .iter()
                            .find(|field| field.reference() == Some(MirFieldReference::Struct(name)))
                            .expect("the layout of a struct has every field");

                        (field, input.value())
                    })
                    .collect()
            }
            _ => return Ok(None),
        };

        let parts = parts
            .into_iter()
            .map(|(field, operand)| ((field.offset_bytes(), self.mapped_type_size(field.ty())), operand))
            .collect::<Vec<_>>();

        self.constant_parts(size, parts)
    }
}
