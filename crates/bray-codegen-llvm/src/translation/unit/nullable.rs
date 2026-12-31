use bray_codegen::{CodegenBitPattern, CodegenFailure, CodegenTypeKind};
use bray_ir::{MirImmediateValue, MirOperand};
use bray_symbols::{ConstantValueKind, TypeId};
use inkwell::IntPredicate;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, IntValue, PointerValue};

use crate::optimization::optimizes_for_speed;

use super::core::UnitTranslator;
use super::packed::PlacePointer;
use super::support::{assume, int_value, llvm, nonzero_integer};

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    /// Returns whether a nullable value is present.
    pub(super) fn nullable_present(
        &mut self,
        subject: BasicValueEnum<'context>,
        ty: TypeId,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        match *self.nullable_kind(ty) {
            CodegenTypeKind::Nullable { absent, .. } => {
                let scalar = match (subject, self.pattern_type(absent)) {
                    (BasicValueEnum::PointerValue(_), BasicTypeEnum::PointerType(_))
                        if !self.types.is_address_value(ty)? =>
                    {
                        subject
                    }
                    (BasicValueEnum::IntValue(value), BasicTypeEnum::IntType(scalar)) if value.get_type() == scalar => {
                        subject
                    }
                    _ => {
                        let storage = self.value_storage(subject, ty)?;

                        self.load_pattern(PlacePointer::aligned(storage), absent)?
                    }
                };

                self.differs_from_pattern(scalar, absent)
            }
            _ => {
                let state = self.aggregate_field_value(subject, ty, 0)?;
                let state = int_value(state).expect("a nullable value has an integer state");

                nonzero_integer(&self.builder, state, "nullable.present")
            }
        }
    }

    /// Returns whether the nullable value at a place is present, without reading the rest of the value.
    pub(super) fn nullable_present_at(
        &mut self,
        subject: PlacePointer<'context>,
        ty: TypeId,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        match *self.nullable_kind(ty) {
            CodegenTypeKind::Nullable { absent, .. } => {
                let scalar = self.load_pattern(subject, absent)?;

                self.differs_from_pattern(scalar, absent)
            }
            _ => {
                let fields = self.aggregate_fields(ty);
                let state = fields.first().expect("a nullable value has a state");

                let state_pointer = llvm(self.builder.build_struct_gep(
                    self.types.map(ty)?,
                    subject.pointer,
                    self.aggregate_element(&fields, 0)?,
                    "nullable.state.address",
                ))?;

                let state_type = self.types.map(state.ty())?;
                let state = self.load(subject.part(state_pointer), state_type, "nullable.state")?;
                let state = int_value(state).expect("a nullable value has an integer state");

                nonzero_integer(&self.builder, state, "nullable.present")
            }
        }
    }

    /// Returns the place of the element of a present nullable value.
    pub(super) fn nullable_value_place(
        &self,
        source: PlacePointer<'context>,
        ty: TypeId,
    ) -> Result<PlacePointer<'context>, CodegenFailure> {
        match self.nullable_kind(ty) {
            CodegenTypeKind::Nullable { .. } => Ok(source),
            _ => {
                let fields = self.aggregate_fields(ty);

                self.part_place(source, fields.last().expect("a nullable value has an element"))
            }
        }
    }

    /// Returns the element of a present nullable value.
    pub(super) fn nullable_value(
        &mut self,
        subject: BasicValueEnum<'context>,
        ty: TypeId,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        match *self.nullable_kind(ty) {
            CodegenTypeKind::Nullable { element, .. } => {
                if self.types.map(element)? == self.types.map(ty)? {
                    return Ok(subject);
                }

                let storage = self.value_storage(subject, ty)?;

                self.read_place(PlacePointer::aligned(storage), element, "nullable.value")
            }
            _ => {
                let element = self.aggregate_fields(ty).len() - 1;

                self.aggregate_field_value(subject, ty, element)
            }
        }
    }

    /// Tells the optimization that the pointer of a present value isn't null.
    ///
    /// LLVM doesn't know this about a borrow that comes from memory. It would keep the check for `none` in each round of a
    /// loop that calls `next` on a cursor over borrowed elements.
    fn state_present(&mut self, value: BasicValueEnum<'context>, ty: TypeId) -> Result<(), CodegenFailure> {
        let BasicValueEnum::PointerValue(pointer) = value else {
            return Ok(());
        };

        if self.types.is_address_value(ty)? || !optimizes_for_speed(*self.request.options()) {
            return Ok(());
        }

        let present = llvm(self.builder.build_is_not_null(pointer, "nullable.present"))?;

        assume(self.module, &self.builder, present, &[])
    }

    /// Returns where a nullable value in `storage` keeps an element of type `element`, if it keeps one in memory.
    pub(super) fn nullable_element_storage(
        &mut self,
        storage: PointerValue<'context>,
        ty: TypeId,
        element: TypeId,
    ) -> Result<Option<PointerValue<'context>>, CodegenFailure> {
        match self.type_mapping(ty).expect("a nullable type has its mapping").kind() {
            CodegenTypeKind::Nullable { element: stored, .. } if *stored == element => Ok(Some(storage)),
            CodegenTypeKind::Aggregate(fields) => match fields.as_ref() {
                [_, field] if field.ty() == element => {
                    let place = self.field_place(storage, field)?;

                    Ok((!place.packed).then_some(place.pointer))
                }
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// Builds a present nullable value. A value with parts rests in `destination` if there is one.
    pub(super) fn construct_nullable_present(
        &mut self,
        ty: TypeId,
        child: BasicValueEnum<'context>,
        destination: Option<PointerValue<'context>>,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        if let CodegenTypeKind::Nullable { element, .. } = *self.nullable_kind(ty) {
            if self.types.is_address_value(ty)? {
                let value = match destination {
                    Some(destination) => destination,
                    None => self.unwritten_value(ty, "nullable.value")?,
                };

                self.store_value(value, child, ty)?;

                return Ok(value.into());
            }

            if self.types.map(element)? == self.types.map(ty)? {
                self.state_present(child, ty)?;

                return Ok(child);
            }

            let storage = self.value_storage(child, element)?;
            let mapped = self.types.map(ty)?;

            return llvm(self.builder.build_load(mapped, storage, "nullable.value"));
        }

        let fields = self.aggregate_fields(ty);

        let BasicTypeEnum::IntType(state) = self.types.map(fields[0].ty())? else {
            panic!("a nullable value has an integer state");
        };

        let value = match destination {
            Some(destination) => destination,
            None => self.unwritten_value(ty, "nullable.value")?,
        };

        self.store_aggregate_field(value, &fields, 0, state.const_int(1, false).into())?;
        self.store_aggregate_field(value, &fields, 1, child)?;

        Ok(value.into())
    }

    /// Builds an absent nullable value. A value with parts leaves the bytes of its element unwritten.
    pub(super) fn construct_nullable_absent(&mut self, ty: TypeId) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        if self.types.is_address_value(ty)? {
            let storage = self.unwritten_value(ty, "nullable.absent")?;

            self.store_nullable_absent(storage, ty)?;

            return Ok(storage.into());
        }

        let mapped = self.types.map(ty)?;
        let zero = mapped.const_zero();

        // The null pointer is zero as well.
        let CodegenTypeKind::Nullable { absent, .. } = *self.nullable_kind(ty) else {
            return Ok(zero);
        };

        if absent.value() == 0 {
            return Ok(zero);
        }

        if let BasicTypeEnum::IntType(scalar) = mapped
            && self.pattern_type(absent) == mapped
        {
            return Ok(scalar.const_int(absent.value(), false).into());
        }

        let storage = self.value_storage(zero, ty)?;

        self.store_nullable_absent(storage, ty)?;

        self.place_value(storage, ty, "nullable.absent")
    }

    /// Writes an absent value to the storage of a nullable value with parts. Nothing reads the element of such a value.
    fn store_nullable_absent(&mut self, destination: PointerValue<'context>, ty: TypeId) -> Result<(), CodegenFailure> {
        if let CodegenTypeKind::Nullable { absent, .. } = *self.nullable_kind(ty) {
            let state = match self.pattern_type(absent) {
                BasicTypeEnum::IntType(scalar) => scalar.const_int(absent.value(), false).into(),
                pointer => pointer.const_zero(),
            };

            let destination = self.representation_offset_pointer(destination, absent.offset_bytes())?;

            llvm(self.builder.build_store(destination, state))?;

            return Ok(());
        }

        let fields = self.aggregate_fields(ty);
        let absent = self.types.map(fields[0].ty())?.const_zero();

        self.store_aggregate_field(destination, &fields, 0, absent)
    }

    /// Stores an operand that is an absent value with parts, without a copy of all its bytes. Returns whether it did.
    pub(super) fn store_absent_operand(
        &mut self,
        destination: PlacePointer<'context>,
        operand: &MirOperand,
        ty: TypeId,
    ) -> Result<bool, CodegenFailure> {
        let stores = !destination.packed
            && self.operand_type(operand) == ty
            && self.is_nullable_absent(operand)
            && self.types.is_address_value(ty)?;

        if stores {
            self.store_nullable_absent(destination.pointer, ty)?;
        }

        Ok(stores)
    }

    fn is_nullable_absent(&self, operand: &MirOperand) -> bool {
        let mappings = self.request.mappings();

        let constant = match operand {
            MirOperand::Immediate { value, .. } => return *value == MirImmediateValue::NullableAbsent,
            MirOperand::Constant { value, ty } => mappings.constant_with_representation(*value, *ty),
            _ => None,
        };

        constant.is_some_and(|constant| matches!(constant.data().kind(), ConstantValueKind::NullableAbsent))
    }

    /// Compares two nullable values, whose elements are only comparable when both are present.
    pub(super) fn equal_nullable_values(
        &mut self,
        left: BasicValueEnum<'context>,
        right: BasicValueEnum<'context>,
        ty: TypeId,
        element: TypeId,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        let left_present = self.nullable_present(left, ty)?;
        let right_present = self.nullable_present(right, ty)?;

        let same =
            llvm(
                self.builder
                    .build_int_compare(IntPredicate::EQ, left_present, right_present, "pattern.equal.state"),
            )?;

        let both = llvm(self.builder.build_and(left_present, right_present, "pattern.equal.present"))?;

        let source = self.builder.get_insert_block().expect("comparison has its source block");

        let context = self.types.context();
        let inspect = context.append_basic_block(self.function, "pattern.equal.element");
        let done = context.append_basic_block(self.function, "pattern.equal.done");

        llvm(self.builder.build_conditional_branch(both, inspect, done))?;
        self.builder.position_at_end(inspect);

        let left = self.nullable_value(left, ty)?;
        let right = self.nullable_value(right, ty)?;
        let equal = self.equal_pattern_values(left, right, element)?;
        let end = self.builder.get_insert_block().expect("comparison has its last block");

        llvm(self.builder.build_unconditional_branch(done))?;
        self.builder.position_at_end(done);

        let result = llvm(self.builder.build_phi(context.bool_type(), "pattern.equal.nullable"))?;

        result.add_incoming(&[(&same, source), (&equal, end)]);

        Ok(result.as_basic_value().into_int_value())
    }

    fn nullable_kind(&self, ty: TypeId) -> &CodegenTypeKind {
        let mapping = self.type_mapping(ty).expect("a nullable type has its mapping");

        match mapping.kind() {
            kind @ CodegenTypeKind::Nullable { .. } => kind,
            kind @ CodegenTypeKind::Aggregate(fields) if fields.len() == 2 => kind,
            unexpected => panic!("{ty:?} has no nullable representation: {unexpected:?}"),
        }
    }

    /// Returns the type that reads the scalar of a bit pattern. A Boolean's byte has more values than the LLVM type of a
    /// Boolean.
    fn pattern_type(&self, pattern: CodegenBitPattern) -> BasicTypeEnum<'context> {
        crate::mapping::pattern_scalar_type(self.types.context(), pattern)
    }

    fn load_pattern(
        &self,
        place: PlacePointer<'context>,
        pattern: CodegenBitPattern,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let pointer = self.representation_offset_pointer(place.pointer, pattern.offset_bytes())?;

        self.load(place.part(pointer), self.pattern_type(pattern), "nullable.state")
    }

    fn differs_from_pattern(
        &self,
        scalar: BasicValueEnum<'context>,
        pattern: CodegenBitPattern,
    ) -> Result<IntValue<'context>, CodegenFailure> {
        match scalar {
            BasicValueEnum::PointerValue(pointer) => llvm(self.builder.build_is_not_null(pointer, "nullable.present")),
            BasicValueEnum::IntValue(value) => llvm(self.builder.build_int_compare(
                IntPredicate::NE,
                value,
                value.get_type().const_int(pattern.value(), false),
                "nullable.present",
            )),
            unexpected => panic!("a bit pattern belongs to a pointer or an integer: {unexpected:?}"),
        }
    }
}
