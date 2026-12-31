use std::num::NonZeroU16;

use bray_compiler_known::{IntegerRepresentation, RepresentationRole};
use bray_ir::{
    MirBinaryOperator, MirBlockId, MirBlockKind, MirEdge, MirFieldReference, MirImmediateValue, MirOperand,
    MirOperationKind, MirPlace, MirProjectionKind, MirTerminatorKind,
};
use bray_symbols::{TypeData, TypeId};

use super::iteration::{IterationLowerer, IterationStep};
use super::scalar::truncate;
use crate::lowering::LoweringError;

impl IterationLowerer<'_> {
    /// Ends a block by taking the next item of a range. The item goes to one block and the end of the range to another.
    pub(crate) fn range_step(&mut self, block: MirBlockId, cursor: &MirPlace) -> Result<IterationStep, LoweringError> {
        let (next, available) = self.range_position(block, cursor)?;

        self.step(block, available, |lowering, item| lowering.take_range_item(item, &next))
    }

    /// Takes the next item of a range as a nullable value of type `result`.
    pub(crate) fn range_next(
        &mut self,
        block: MirBlockId,
        cursor: &MirPlace,
        result: TypeId,
    ) -> Result<(MirBlockId, MirOperand), LoweringError> {
        let (next, available) = self.range_position(block, cursor)?;

        self.next_element(block, available, result, |lowering, item| {
            let value = lowering.take_range_item(item, &next)?;

            lowering.push_nullable_present(item, lowering.source.clone(), value, result)
        })
    }

    /// Counts the items that a range still gives, as a nullable value of type `result`. It is `none` when `usize` can't hold
    /// the number.
    pub(super) fn range_remaining(
        &mut self,
        block: MirBlockId,
        cursor: &MirPlace,
        result: TypeId,
    ) -> Result<(MirBlockId, MirOperand), LoweringError> {
        let source = self.source.clone();
        let pointer_width = self.builder.target().machine().pointer_width_bits().get();

        let TypeData::Nullable(integer) = *self.values.type_data(result) else {
            panic!("the count of a range is a nullable value");
        };

        let (next, available) = self.range_position(block, cursor)?;

        let [_, end] = self.range_bounds(cursor, next.ty());

        let wide = self.wide_integer(next.ty())?;

        let boolean = self.representation_type(RepresentationRole::ScalarBool)?;

        let [counted, empty, fits, join] =
            [0; 4].map(|_| self.builder.push_block(source.clone(), MirBlockKind::Ordinary));

        let (counted, empty, fits, join) = (counted?, empty?, fits?, join?);

        let output = self.builder.push_block_parameter(join, source.clone(), result)?;

        self.builder.set_terminator(
            block,
            source.clone(),
            MirTerminatorKind::Branch {
                condition: available,
                then_edge: MirEdge::new(counted, []),
                else_edge: MirEdge::new(empty, []),
            },
        );

        let zero = crate::operand::integer_constant(self.values, integer, 0)?;
        let none_left = self.push_nullable_present(empty, source.clone(), zero, result)?;

        self.builder
            .set_terminator(empty, source.clone(), MirTerminatorKind::Goto(MirEdge::new(join, [none_left])));

        let [_, count] = self.wide_range(counted, [next, end], wide)?;

        let maximum = crate::operand::integer_constant(self.values, wide, u64::MAX >> (64 - pointer_width))?;

        let is_counted = self.push_typed_value_operation(
            counted,
            source.clone(),
            MirOperationKind::Binary {
                operator: MirBinaryOperator::LessThanOrEqual,
                left: count.clone(),
                right: maximum,
            },
            boolean,
        )?;

        self.builder.set_terminator(
            counted,
            source.clone(),
            MirTerminatorKind::Branch {
                condition: is_counted,
                then_edge: MirEdge::new(fits, []),
                else_edge: MirEdge::new(
                    join,
                    [Self::immediate_operand(
                        result,
                        MirImmediateValue::NullableAbsent,
                    )],
                ),
            },
        );

        let count = self.push_typed_value_operation(fits, source.clone(), truncate(count), integer)?;
        let present = self.push_nullable_present(fits, source.clone(), count, result)?;

        self.builder
            .set_terminator(fits, source, MirTerminatorKind::Goto(MirEdge::new(join, [present])));

        Ok((join, MirOperand::Value(output)))
    }

    /// Passes up to `count` items of a range. Returns how many it passed.
    pub(super) fn range_advance(
        &mut self,
        block: MirBlockId,
        cursor: &MirPlace,
        count: MirOperand,
    ) -> Result<(MirBlockId, MirOperand), LoweringError> {
        let source = self.source.clone();
        let integer = self.representation_type(RepresentationRole::ScalarUsize)?;

        let (next, available) = self.range_position(block, cursor)?;

        let [_, end] = self.range_bounds(cursor, next.ty());

        let wide = self.wide_integer(next.ty())?;

        let passing = self.builder.push_block(source.clone(), MirBlockKind::Ordinary)?;
        let join = self.builder.push_block(source.clone(), MirBlockKind::Ordinary)?;
        let passed = self.builder.push_block_parameter(join, source.clone(), integer)?;

        let zero = crate::operand::integer_constant(self.values, integer, 0)?;

        self.builder.set_terminator(
            block,
            source.clone(),
            MirTerminatorKind::Branch {
                condition: available,
                then_edge: MirEdge::new(passing, []),
                else_edge: MirEdge::new(join, [zero]),
            },
        );

        let [start, left] = self.wide_range(passing, [next.clone(), end], wide)?;

        let count = self.push_typed_value_operation(passing, source.clone(), truncate(count), wide)?;

        let (passing, count) = self.smaller(passing, [count, left], wide)?;

        let position = self.binary(passing, MirBinaryOperator::Add, [start, count.clone()], wide)?;
        let position = self.push_typed_value_operation(passing, source.clone(), truncate(position), next.ty())?;

        self.move_to(passing, &next, position)?;

        let count = self.push_typed_value_operation(passing, source.clone(), truncate(count), integer)?;

        self.builder
            .set_terminator(passing, source, MirTerminatorKind::Goto(MirEdge::new(join, [count])));

        Ok((join, MirOperand::Value(passed)))
    }

    /// Returns an integer type that has each bound of a range, their difference and each value of `usize`.
    fn wide_integer(&self, bound: TypeId) -> Result<TypeId, LoweringError> {
        let pointer_width = self.builder.target().machine().pointer_width_bits().get();

        let representation = self
            .symbols
            .type_representation(self.values, bound)
            .and_then(|representation| representation.integer_representation())
            .expect("the bounds of a range are integers");

        let width = match representation {
            IntegerRepresentation::Signed(bits) | IntegerRepresentation::Unsigned(bits) => bits,
            IntegerRepresentation::TargetSigned | IntegerRepresentation::TargetUnsigned => pointer_width,
        };

        Ok(self.values.intern_type(TypeData::ExactInteger {
            bits: NonZeroU16::new(width.max(pointer_width) + 1).expect("a wide integer has bits"),
            signed: true,
        })?)
    }

    /// Returns the start of a range and how far its end is from there, as wide integers.
    fn wide_range(
        &mut self,
        block: MirBlockId,
        bounds: [MirPlace; 2],
        wide: TypeId,
    ) -> Result<[MirOperand; 2], LoweringError> {
        let [start, end] = bounds.map(|bound| {
            self.push_typed_value_operation(block, self.source.clone(), truncate(MirOperand::Copy(bound)), wide)
        });

        let start = start?;
        let distance = self.binary(block, MirBinaryOperator::Subtract, [end?, start.clone()], wide)?;

        Ok([start, distance])
    }

    /// Returns the places of the start and the end of a range.
    fn range_bounds(&self, range: &MirPlace, element: TypeId) -> [MirPlace; 2] {
        self.symbols
            .range_bounds()
            .map(|field| range.project(MirProjectionKind::Field(MirFieldReference::Struct(field)), element))
    }

    /// Returns the place of the next item of a range, and whether the range still has that item.
    fn range_position(
        &mut self,
        block: MirBlockId,
        cursor: &MirPlace,
    ) -> Result<(MirPlace, MirOperand), LoweringError> {
        let element_type = self
            .symbols
            .unary_representation_argument(self.values, RepresentationRole::Range, cursor.ty())
            .unwrap_or_else(|| panic!("a range step advances a range, not {:?}", cursor.ty()));

        let boolean = self.representation_type(RepresentationRole::ScalarBool)?;

        let [next, end] = self.range_bounds(cursor, element_type);

        let available = self.push_typed_value_operation(
            block,
            self.source.clone(),
            MirOperationKind::Binary {
                operator: MirBinaryOperator::LessThan,
                left: MirOperand::Copy(next.clone()),
                right: MirOperand::Copy(end),
            },
            boolean,
        )?;

        Ok((next, available))
    }

    /// Reads the item at `next` and moves the range past it. The item is below the end of the range, so the position
    /// after it fits its type.
    fn take_range_item(&mut self, block: MirBlockId, next: &MirPlace) -> Result<MirOperand, LoweringError> {
        let value =
            self.materialize_synthetic_place(block, self.source.clone(), MirOperand::Copy(next.clone()), next.ty())?;

        self.advance(block, next)?;

        Ok(MirOperand::Copy(value))
    }
}
