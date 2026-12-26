use std::num::NonZeroU32;

use bray_codegen::{CodegenFailure, CodegenTypeKind};
use bray_ir::{MirBinaryOperator, MirElementOperation, MirElements, MirOperand, MirUnaryOperator};
use bray_symbols::TypeId;
use inkwell::types::{BasicTypeEnum, VectorType};
use inkwell::values::{BasicMetadataValueEnum, BasicValue, BasicValueEnum, IntValue, PointerValue, VectorValue};

use super::core::UnitTranslator;
use crate::translation::clear_storage;

use super::support::{extract_value, float_predicate, integer_predicate, llvm, pointer_value};

/// The elements of an array.
#[derive(Clone, Copy)]
struct Elements {
    /// The type of the array.
    array: TypeId,
    element: TypeId,
    count: u32,
    kind: ElementKind,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ElementKind {
    Boolean,
    Signed,
    Unsigned,
    Real,
}

impl Elements {
    const fn signed(self) -> bool {
        matches!(self.kind, ElementKind::Signed)
    }
}

/// Arrays stay in memory between two operations. Each operation loads its operands into LLVM vectors and stores its
/// result, and optimization removes the memory in between.
impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(super) fn translate_elements(
        &mut self,
        elements: &MirElements,
        result: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        use MirElementOperation as Operation;

        let operands = elements.operands();

        match (elements.operation(), operands) {
            (Operation::Load, [slice]) => {
                let slice = self.operand(slice)?;
                let data = extract_value(&self.builder, slice, 0)?;
                let data = pointer_value(data).expect("a borrowed slice starts with its data");
                let result = self.elements(result);
                let value = self.load_elements(data, result, result.element)?;

                self.store_elements(value, result)
            }
            (Operation::Splat, [value]) => {
                let address = self.operand(value)?;
                let address = pointer_value(address).expect("a borrow of a scalar is its address");
                let result = self.elements(result);
                let one = self.load_elements(address, Elements { count: 1, ..result }, result.element)?;
                let every = self.shuffle(one, one, std::iter::repeat_n(0, result.count as usize))?;

                self.store_elements(every, result)
            }
            (Operation::Reinterpret, [value]) => self.reinterpret_elements(value, self.elements(result)),
            (operation, operands) => {
                let types = operands
                    .iter()
                    .map(|operand| self.elements(self.operand_type(operand)))
                    .collect::<Vec<_>>();

                let mut values = Vec::with_capacity(operands.len());

                for (operand, elements) in operands.iter().zip(&types) {
                    let address = self.array_address(operand)?;

                    values.push(self.load_elements(address, *elements, elements.array)?);
                }

                self.vector_operation(operation, &values, &types, result)
            }
        }
    }

    fn vector_operation(
        &mut self,
        operation: MirElementOperation,
        values: &[VectorValue<'context>],
        types: &[Elements],
        result: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        use MirElementOperation as Operation;

        let of = types[0];

        let vector = match (operation, values) {
            (Operation::Unary(operator), [value]) => self.unary_elements(operator, *value, of)?,
            (Operation::Binary(operator), [left, right]) => self.binary_elements(operator, *left, *right, of)?,
            (Operation::Minimum | Operation::Maximum, [left, right]) => {
                let name = limit_intrinsic(of, operation == Operation::Minimum);

                self.call_overloaded(&format!("llvm.{name}"), *left, &[(*left).into(), (*right).into()])?
                    .into_vector_value()
            }
            (Operation::SaturatingAdd, [left, right]) => self.saturated_elements("add", *left, *right, of)?,
            (Operation::SaturatingSubtract, [left, right]) => self.saturated_elements("sub", *left, *right, of)?,
            (Operation::SaturatingMultiply, [left, right]) => self.saturated_product(*left, *right, of)?,
            (Operation::Select, [mask, when_true, when_false]) => {
                llvm(self.builder.build_select(*mask, *when_true, *when_false, "select"))?.into_vector_value()
            }
            (Operation::Permute, [value, positions]) => self.permute_elements(*value, *positions, of)?,
            (Operation::InterleaveLow | Operation::InterleaveHigh, [left, right]) => {
                let start = if operation == Operation::InterleaveLow {
                    0
                } else {
                    of.count / 2
                };

                let positions = (0..of.count).map(|index| start + index / 2 + index % 2 * of.count);

                self.shuffle(*left, *right, positions)?
            }
            (Operation::Convert, [value]) => self.convert_elements(*value, of, self.elements(result))?,
            (Operation::Any, [mask]) => return self.call_overloaded("llvm.vector.reduce.or", *mask, &[(*mask).into()]),
            (Operation::All, [mask]) => {
                return self.call_overloaded("llvm.vector.reduce.and", *mask, &[(*mask).into()]);
            }
            (Operation::Bits, [mask]) => return self.mask_bits(*mask, of.count, result),
            (Operation::Smallest | Operation::Largest, [value]) => {
                let name = limit_intrinsic(of, operation == Operation::Smallest);

                return self.call_overloaded(&format!("llvm.vector.reduce.{name}"), *value, &[(*value).into()]);
            }
            (Operation::Sum | Operation::SumOverflows, [value]) => {
                let (sum, overflows) = self.sum_elements(*value, of, operation == Operation::SumOverflows)?;

                return Ok(if operation == Operation::Sum {
                    sum
                } else {
                    overflows.into()
                });
            }
            (operation, values) => panic!("{operation:?} doesn't take {} arrays", values.len()),
        };

        self.store_elements(vector, self.elements(result))
    }

    fn unary_elements(
        &self,
        operator: MirUnaryOperator,
        value: VectorValue<'context>,
        of: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        match (operator, of.kind) {
            (MirUnaryOperator::Negate, ElementKind::Real) => llvm(self.builder.build_float_neg(value, "negate")),
            (MirUnaryOperator::Negate, _) => llvm(self.builder.build_int_neg(value, "negate")),
            (MirUnaryOperator::BitwiseNot, _) => llvm(self.builder.build_not(value, "not")),
            (operator, _) => panic!("{operator:?} doesn't work on the elements of arrays"),
        }
    }

    fn binary_elements(
        &self,
        operator: MirBinaryOperator,
        left: VectorValue<'context>,
        right: VectorValue<'context>,
        of: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        use MirBinaryOperator as Operator;

        if of.kind == ElementKind::Real {
            return match operator {
                Operator::Add => llvm(self.builder.build_float_add(left, right, "add")),
                Operator::Subtract => llvm(self.builder.build_float_sub(left, right, "subtract")),
                Operator::Multiply => llvm(self.builder.build_float_mul(left, right, "multiply")),
                Operator::Divide => llvm(self.builder.build_float_div(left, right, "divide")),
                Operator::Equal | Operator::LessThan | Operator::LessThanOrEqual => llvm(
                    self.builder
                        .build_float_compare(float_predicate(operator), left, right, "compare"),
                ),
                // A real operation has a result for every pair.
                Operator::AddOverflows | Operator::SubtractOverflows | Operator::MultiplyOverflows => {
                    Ok(self.types.context().bool_type().vec_type(of.count).const_zero())
                }
                operator => panic!("{operator:?} doesn't work on arrays of reals"),
            };
        }

        match operator {
            Operator::Add => llvm(self.builder.build_int_add(left, right, "add")),
            Operator::Subtract => llvm(self.builder.build_int_sub(left, right, "subtract")),
            Operator::Multiply => llvm(self.builder.build_int_mul(left, right, "multiply")),
            Operator::BitwiseAnd => llvm(self.builder.build_and(left, right, "and")),
            Operator::BitwiseOr => llvm(self.builder.build_or(left, right, "or")),
            Operator::BitwiseXor => llvm(self.builder.build_xor(left, right, "xor")),
            Operator::ShiftLeft | Operator::ShiftRight => {
                let element = right.get_type().get_element_type().into_int_type();
                let last = splat(element.const_int(u64::from(element.get_bit_width() - 1), false), of.count);
                let count = llvm(self.builder.build_and(right, last, "shift.count"))?;

                if operator == Operator::ShiftLeft {
                    llvm(self.builder.build_left_shift(left, count, "shift.left"))
                } else {
                    llvm(self.builder.build_right_shift(left, count, of.signed(), "shift.right"))
                }
            }
            Operator::Equal | Operator::LessThan | Operator::LessThanOrEqual => {
                llvm(
                    self.builder
                        .build_int_compare(integer_predicate(operator, of.signed()), left, right, "compare"),
                )
            }
            Operator::AddOverflows => self.checked_elements("add", left, right, of).map(|(_, overflows)| overflows),
            Operator::SubtractOverflows => {
                self.checked_elements("sub", left, right, of).map(|(_, overflows)| overflows)
            }
            Operator::MultiplyOverflows => {
                self.checked_elements("mul", left, right, of).map(|(_, overflows)| overflows)
            }
            operator => panic!("{operator:?} doesn't work on arrays of integers"),
        }
    }

    fn saturated_elements(
        &self,
        operation: &str,
        left: VectorValue<'context>,
        right: VectorValue<'context>,
        of: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let sign = if of.signed() {
            's'
        } else {
            'u'
        };

        self.call_overloaded(&format!("llvm.{sign}{operation}.sat"), left, &[left.into(), right.into()])
            .map(BasicValueEnum::into_vector_value)
    }

    /// Multiplies with a limited result. LLVM has this only as a fixed-point product, here without fraction bits.
    fn saturated_product(
        &self,
        left: VectorValue<'context>,
        right: VectorValue<'context>,
        of: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let sign = if of.signed() {
            's'
        } else {
            'u'
        };

        let fraction_bits = self.types.context().i32_type().const_zero();

        self.call_overloaded(
            &format!("llvm.{sign}mul.fix.sat"),
            left,
            &[left.into(), right.into(), fraction_bits.into()],
        )
        .map(BasicValueEnum::into_vector_value)
    }

    /// Returns the wrapped results of `operation` and where the exact ones are outside the element type.
    fn checked_elements(
        &self,
        operation: &str,
        left: VectorValue<'context>,
        right: VectorValue<'context>,
        of: Elements,
    ) -> Result<(VectorValue<'context>, VectorValue<'context>), CodegenFailure> {
        let sign = if of.signed() {
            's'
        } else {
            'u'
        };

        let checked = self
            .call_overloaded(
                &format!("llvm.{sign}{operation}.with.overflow"),
                left,
                &[left.into(), right.into()],
            )?
            .into_struct_value();

        let value = llvm(self.builder.build_extract_value(checked, 0, "wrapped"))?;
        let overflows = llvm(self.builder.build_extract_value(checked, 1, "overflows"))?;

        Ok((value.into_vector_value(), overflows.into_vector_value()))
    }

    /// Takes each element from a position. LLVM turns constant positions into one shuffle, and other positions into the
    /// table lookup of a CPU that has one.
    fn permute_elements(
        &self,
        value: VectorValue<'context>,
        positions: VectorValue<'context>,
        of: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let context = self.types.context();
        let position = context.i8_type();
        let index_type = context.i32_type();

        let last = splat(position.const_int(u64::from(of.count - 1), false), of.count);

        let bounded = llvm(self.builder.build_and(positions, last, "permute.position"))?;

        let mut result = value.get_type().get_poison();

        for index in 0..of.count {
            let index = index_type.const_int(u64::from(index), false);
            let from = llvm(self.builder.build_extract_element(bounded, index, "permute.from"))?.into_int_value();
            let element = llvm(self.builder.build_extract_element(value, from, "permute.element"))?;

            result = llvm(self.builder.build_insert_element(result, element, index, "permute"))?;
        }

        Ok(result)
    }

    fn convert_elements(
        &mut self,
        value: VectorValue<'context>,
        source: Elements,
        target: Elements,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let to = self.vector_type(target)?;

        match (source.kind, target.kind) {
            (ElementKind::Real, ElementKind::Real) => llvm(self.builder.build_float_cast(value, to, "convert")),
            (ElementKind::Real, _) => {
                let sign = if target.signed() {
                    's'
                } else {
                    'u'
                };

                self.call_intrinsic(
                    &format!("llvm.fpto{sign}i.sat"),
                    &[to.into(), value.get_type().into()],
                    &[value.into()],
                )
                .map(BasicValueEnum::into_vector_value)
            }
            (_, ElementKind::Real) if source.signed() => {
                llvm(self.builder.build_signed_int_to_float(value, to, "convert"))
            }
            (_, ElementKind::Real) => llvm(self.builder.build_unsigned_int_to_float(value, to, "convert")),
            _ => {
                let width = |ty: VectorType<'context>| ty.get_element_type().into_int_type().get_bit_width();

                match width(to).cmp(&width(value.get_type())) {
                    std::cmp::Ordering::Less => llvm(self.builder.build_int_truncate(value, to, "convert")),
                    std::cmp::Ordering::Equal => Ok(value),
                    std::cmp::Ordering::Greater if source.signed() => {
                        llvm(self.builder.build_int_s_extend(value, to, "convert"))
                    }
                    std::cmp::Ordering::Greater => llvm(self.builder.build_int_z_extend(value, to, "convert")),
                }
            }
        }
    }

    /// Adds the upper half of a vector to its lower half until one element is left. Also tells whether an integer
    /// addition overflowed, if `checked`.
    fn sum_elements(
        &self,
        value: VectorValue<'context>,
        of: Elements,
        checked: bool,
    ) -> Result<(BasicValueEnum<'context>, IntValue<'context>), CodegenFailure> {
        let mut value = value;
        let mut count = of.count;
        let mut overflows = self.types.context().bool_type().const_zero();

        while count > 1 {
            count /= 2;

            let low = self.shuffle(value, value, 0..count)?;
            let high = self.shuffle(value, value, count..2 * count)?;

            value = if checked && of.kind != ElementKind::Real {
                let (sum, outside) = self.checked_elements("add", low, high, of)?;

                let outside = self
                    .call_overloaded("llvm.vector.reduce.or", outside, &[outside.into()])?
                    .into_int_value();

                overflows = llvm(self.builder.build_or(overflows, outside, "overflows"))?;

                sum
            } else {
                self.binary_elements(MirBinaryOperator::Add, low, high, of)?
            };
        }

        let first = self.types.context().i32_type().const_zero();
        let sum = llvm(self.builder.build_extract_element(value, first, "sum"))?;

        Ok((sum, overflows))
    }

    fn mask_bits(
        &mut self,
        mask: VectorValue<'context>,
        count: u32,
        result: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let width = NonZeroU32::new(count).expect("a mask has elements");

        let packed = self
            .types
            .context()
            .custom_width_int_type(width)
            .expect("a mask has at most 64 elements");

        let bits = llvm(self.builder.build_bit_cast(mask, packed, "mask.bits"))?.into_int_value();
        let result = self.types.map(result)?.into_int_type();

        llvm(self.builder.build_int_z_extend_or_bit_cast(bits, result, "mask.bits")).map(Into::into)
    }

    fn reinterpret_elements(
        &mut self,
        value: &MirOperand,
        target: Elements,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let source = self.operand_type(value);
        let address = self.array_address(value)?;
        let array = self.types.map(target.array)?;
        let destination = self.allocate_temporary(array, "reinterpret")?;

        clear_storage(&self.builder, self.types, destination, array)?;

        let size = self.mapped_type_size(source).min(self.mapped_type_size(target.array));

        llvm(self.builder.build_memcpy(
            destination,
            1,
            address,
            1,
            self.pointer_integer_type().const_int(size, false),
        ))?;

        self.place_value(destination, target.array, "reinterpret")
    }

    fn shuffle(
        &self,
        left: VectorValue<'context>,
        right: VectorValue<'context>,
        positions: impl IntoIterator<Item = u32>,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let index = self.types.context().i32_type();

        let positions = positions
            .into_iter()
            .map(|position| index.const_int(u64::from(position), false))
            .collect::<Vec<_>>();

        llvm(
            self.builder
                .build_shuffle_vector(left, right, VectorType::const_vector(&positions), "shuffle"),
        )
    }

    /// Calls an LLVM intrinsic whose variants differ in the type of `value`.
    fn call_overloaded(
        &self,
        name: &str,
        value: VectorValue<'context>,
        arguments: &[BasicMetadataValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        self.call_intrinsic(name, &[value.get_type().into()], arguments)
    }

    fn call_intrinsic(
        &self,
        name: &str,
        types: &[BasicTypeEnum<'context>],
        arguments: &[BasicMetadataValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let function = inkwell::intrinsics::Intrinsic::find(name)
            .and_then(|intrinsic| intrinsic.get_declaration(self.module, types))
            .unwrap_or_else(|| panic!("LLVM supplies {name} for {types:?}"));

        llvm(self.builder.build_call(function, arguments, "elements"))
            .map(|call| call.try_as_basic_value().unwrap_basic())
    }

    /// Returns the type of a value in a register of inline assembly. An array fills a vector register.
    pub(super) fn register_type(&mut self, ty: TypeId) -> Result<BasicTypeEnum<'context>, CodegenFailure> {
        match self.vector_storage(ty) {
            Some(elements) => self.vector_type(elements).map(Into::into),
            None => self.types.map(ty),
        }
    }

    pub(super) fn register_value(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let Some(elements) = self.vector_storage(ty) else {
            return Ok(value);
        };

        let address = self.value_address(value, ty)?;

        self.load_elements(address, elements, ty).map(Into::into)
    }

    pub(super) fn value_from_register(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        match self.vector_storage(ty) {
            Some(elements) => self.store_elements(value.into_vector_value(), elements),
            None => Ok(value),
        }
    }

    /// Returns the elements of a type that is an array in storage, with the type itself as the array.
    fn vector_storage(&self, ty: TypeId) -> Option<Elements> {
        let mut storage = ty;

        loop {
            let mapping = self.type_mapping(storage).expect("an assembly operand has its mapping");

            match (mapping.kind(), mapping.transparent_field()) {
                (CodegenTypeKind::Array { .. }, _) => return Some(Elements { array: ty, ..self.elements(storage) }),
                (_, Some(field)) => storage = field,
                _ => return None,
            }
        }
    }

    fn elements(&self, array: TypeId) -> Elements {
        let kind = |ty| {
            self.type_mapping(ty)
                .expect("an array of an element operation has its mapping")
                .kind()
        };

        let CodegenTypeKind::Array { element, length } = kind(array) else {
            panic!("an element operation works on arrays, not on {:?}", kind(array));
        };

        Elements {
            array,
            element: *element,
            count: u32::try_from(*length).expect("an element operation has at most 64 elements"),
            kind: match kind(*element) {
                CodegenTypeKind::Boolean => ElementKind::Boolean,
                CodegenTypeKind::SignedInteger(_) => ElementKind::Signed,
                CodegenTypeKind::UnsignedInteger(_) => ElementKind::Unsigned,
                CodegenTypeKind::Float(_) => ElementKind::Real,
                other => panic!("an element operation works on scalars, not on {other:?}"),
            },
        }
    }

    /// Returns the type of the elements in memory. A Boolean has one byte there and one bit in a vector.
    fn vector_type(&mut self, of: Elements) -> Result<VectorType<'context>, CodegenFailure> {
        Ok(match self.types.map(of.element)? {
            BasicTypeEnum::IntType(_) if of.kind == ElementKind::Boolean => {
                self.types.context().i8_type().vec_type(of.count)
            }
            BasicTypeEnum::IntType(ty) => ty.vec_type(of.count),
            BasicTypeEnum::FloatType(ty) => ty.vec_type(of.count),
            other => panic!("an element operation works on scalars, not on {other:?}"),
        })
    }

    /// Loads elements from storage that is aligned for `aligned_for`.
    fn load_elements(
        &mut self,
        address: PointerValue<'context>,
        of: Elements,
        aligned_for: TypeId,
    ) -> Result<VectorValue<'context>, CodegenFailure> {
        let vector = self.vector_type(of)?;
        let load = llvm(self.builder.build_load(vector, address, "elements"))?.into_vector_value();

        load.as_instruction_value()
            .expect("a load is an instruction")
            .set_alignment(self.alignment_of(aligned_for))
            .map_err(CodegenFailure::backend_library)?;

        if of.kind != ElementKind::Boolean {
            return Ok(load);
        }

        let bits = self.types.context().bool_type().vec_type(of.count);

        llvm(self.builder.build_int_truncate(load, bits, "mask"))
    }

    fn store_elements(
        &mut self,
        value: VectorValue<'context>,
        of: Elements,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let value = if of.kind == ElementKind::Boolean {
            let bytes = self.vector_type(of)?;

            llvm(self.builder.build_int_z_extend(value, bytes, "mask.bytes"))?
        } else {
            value
        };

        let array = self.types.map(of.array)?;
        let storage = self.allocate_temporary(array, "elements.result")?;

        llvm(self.builder.build_store(storage, value))?
            .set_alignment(self.alignment_of(of.array))
            .map_err(CodegenFailure::backend_library)?;

        self.place_value(storage, of.array, "elements.result")
    }

    /// Returns where the elements of an array operand are. A small array is a value that needs storage first.
    fn array_address(&mut self, operand: &MirOperand) -> Result<PointerValue<'context>, CodegenFailure> {
        let value = self.operand(operand)?;

        self.value_address(value, self.operand_type(operand))
    }

    /// Returns where a value of `ty` is. A value outside memory gets storage first.
    fn value_address(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        if self.types.is_address_value(ty)? {
            return Ok(pointer_value(value).expect("an array value in memory is its address"));
        }

        let storage = self.allocate_temporary(value.get_type(), "elements.operand")?;

        llvm(self.builder.build_store(storage, value))?;

        Ok(storage)
    }

    fn alignment_of(&self, ty: TypeId) -> u32 {
        self.type_mapping(ty)
            .and_then(bray_codegen::CodegenTypeMapping::layout)
            .and_then(|layout| u32::try_from(layout.alignment().get()).ok())
            .expect("an array of scalars has an established layout")
    }
}

/// Returns the name of the LLVM operation that takes the smaller or larger integer.
fn limit_intrinsic(of: Elements, smaller: bool) -> &'static str {
    match (of.signed(), smaller) {
        (true, true) => "smin",
        (true, false) => "smax",
        (false, true) => "umin",
        (false, false) => "umax",
    }
}

fn splat(value: IntValue<'_>, count: u32) -> VectorValue<'_> {
    VectorType::const_vector(&vec![value; count as usize])
}
