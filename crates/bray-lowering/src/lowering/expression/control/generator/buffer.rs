use bray_bound_tree::{BoundExpressionId, CheckedMemoryOperationKind, MemoryLayoutQueryKind};
use bray_compiler_known::RepresentationRole;
use bray_ir::{
    MirBinaryOperator, MirBlockId, MirBlockKind, MirEdge, MirMemoryOperation, MirOperand, MirOperationKind,
    MirPanicCause, MirPlace, MirSourceAnchor, MirTerminatorKind,
};
use bray_symbols::{BorrowKind, TypeData, TypeId};

use crate::lowering::{LoweringError, lowerer::Lowerer};

impl Lowerer<'_> {
    pub(in crate::lowering::expression::control) fn push_generator_element(
        &mut self,
        expression: BoundExpressionId,
        current: MirBlockId,
        source: &MirSourceAnchor,
        destination: MirPlace,
        element: TypeId,
        value: MirOperand,
    ) -> Result<MirBlockId, LoweringError> {
        let retained = self.input_temporaries.len();
        let value = self.materialize_owned_input(current, source, value, element)?;
        let integer = self.representation_type(RepresentationRole::ScalarUsize)?;
        let boolean = self.representation_type(RepresentationRole::ScalarBool)?;
        let buffer = self.generator_buffer_borrow(expression, current, source, destination)?;

        let mut fields = Vec::new();

        for kind in [
            CheckedMemoryOperationKind::RawBufferInitializedCount,
            CheckedMemoryOperationKind::RawBufferCapacity,
        ] {
            let field = self.generator_memory_value(
                expression,
                current,
                source,
                MirMemoryOperation::new(
                    kind,
                    [MirOperand::Copy(Self::retained_place(&buffer))],
                    [buffer.ty()],
                    Some(integer),
                ),
            )?;

            fields.push(self.materialize_synthetic_place(current, Self::retained_source(source), field, integer)?);
        }

        let [initialized, capacity]: [MirPlace; 2] = fields
            .try_into()
            .expect("generator growth observes its initialized prefix and capacity");

        let spare = self.push_typed_value_operation(
            expression,
            current,
            Self::retained_source(source),
            MirOperationKind::Binary {
                operator: MirBinaryOperator::LessThan,
                left: MirOperand::Copy(Self::retained_place(&initialized)),
                right: MirOperand::Copy(Self::retained_place(&capacity)),
            },
            boolean,
        )?;

        let ready = self.builder.push_block(Self::retained_source(source), MirBlockKind::Ordinary)?;

        let grow = self.builder.push_block(Self::retained_source(source), MirBlockKind::Ordinary)?;

        self.builder.set_terminator(
            current,
            Self::retained_source(source),
            MirTerminatorKind::Branch {
                condition: spare,
                then_edge: MirEdge::new(ready, []),
                else_edge: MirEdge::new(grow, []),
            },
        );

        let grown = self.grow_generator_buffer(expression, grow, source, &buffer, element, capacity)?;

        self.builder.set_terminator(
            grown,
            Self::retained_source(source),
            MirTerminatorKind::Goto(MirEdge::new(ready, [])),
        );

        let buffer_type = buffer.ty();

        self.builder.push_operation(
            ready,
            Self::retained_source(source),
            MirOperationKind::Memory(Box::new(MirMemoryOperation::new(
                CheckedMemoryOperationKind::RawBufferPush { element },
                [MirOperand::Copy(buffer), value],
                [buffer_type, element],
                None,
            ))),
            None,
        )?;

        self.input_temporaries.truncate(retained);

        Ok(ready)
    }

    /// Gives a full buffer more memory, and returns the block that continues with a free slot.
    fn grow_generator_buffer(
        &mut self,
        expression: BoundExpressionId,
        block: MirBlockId,
        source: &MirSourceAnchor,
        buffer: &MirPlace,
        element: TypeId,
        capacity: MirPlace,
    ) -> Result<MirBlockId, LoweringError> {
        let integer = capacity.ty();
        let boolean = self.representation_type(RepresentationRole::ScalarBool)?;
        let zero = crate::operand::integer_constant(self.input.semantic_values(), integer, 0)?;

        let grown = self.generator_memory_value(
            expression,
            block,
            source,
            MirMemoryOperation::new(
                CheckedMemoryOperationKind::LayoutQuery {
                    ty: element,
                    kind: MemoryLayoutQueryKind::GrownCapacity,
                },
                [MirOperand::Copy(capacity)],
                [integer],
                Some(integer),
            ),
        )?;

        let grown = self.materialize_synthetic_place(block, Self::retained_source(source), grown, integer)?;

        let possible = self.push_typed_value_operation(
            expression,
            block,
            Self::retained_source(source),
            MirOperationKind::Binary {
                operator: MirBinaryOperator::NotEqual,
                left: MirOperand::Copy(Self::retained_place(&grown)),
                right: zero,
            },
            boolean,
        )?;

        let allocate = self.builder.push_block(Self::retained_source(source), MirBlockKind::Ordinary)?;
        let ready = self.builder.push_block(Self::retained_source(source), MirBlockKind::Ordinary)?;
        let failure = self.builder.push_block(Self::retained_source(source), MirBlockKind::Ordinary)?;

        self.builder.set_terminator(
            block,
            Self::retained_source(source),
            MirTerminatorKind::Branch {
                condition: possible,
                then_edge: MirEdge::new(allocate, []),
                else_edge: MirEdge::new(failure, []),
            },
        );

        let allocated = self.generator_memory_value(
            expression,
            allocate,
            source,
            MirMemoryOperation::new(
                CheckedMemoryOperationKind::RawBufferGrow { element },
                [
                    MirOperand::Copy(Self::retained_place(buffer)),
                    MirOperand::Copy(grown),
                ],
                [buffer.ty(), integer],
                Some(boolean),
            ),
        )?;

        self.builder.set_terminator(
            allocate,
            Self::retained_source(source),
            MirTerminatorKind::Branch {
                condition: allocated,
                then_edge: MirEdge::new(ready, []),
                else_edge: MirEdge::new(failure, []),
            },
        );

        let text = self.representation_type(RepresentationRole::String)?;

        // The standard library reports a failed allocation with the same words.
        let message = crate::operand::text_constant(self.input.semantic_values(), text, "memory allocation failed")?;
        let report_type = self.representation_type(RepresentationRole::PanicReport)?;

        let report = self.push_panic_report(
            expression,
            failure,
            source,
            MirPanicCause::Assertion(Some(message)),
            report_type,
        )?;

        self.finish_panic_to_active_catch(failure, source, report, report_type)?;

        Ok(ready)
    }

    fn generator_buffer_borrow(
        &mut self,
        expression: BoundExpressionId,
        block: MirBlockId,
        source: &MirSourceAnchor,
        place: MirPlace,
    ) -> Result<MirPlace, LoweringError> {
        let kind = BorrowKind::Mutable;

        let ty = self
            .input
            .semantic_values()
            .intern_type(TypeData::Borrow { kind, target: place.ty() })?;

        let borrowed = self.push_typed_value_operation(
            expression,
            block,
            Self::retained_source(source),
            MirOperationKind::Borrow { kind, place },
            ty,
        )?;

        self.materialize_synthetic_place(block, Self::retained_source(source), borrowed, ty)
    }

    fn generator_memory_value(
        &mut self,
        expression: BoundExpressionId,
        block: MirBlockId,
        source: &MirSourceAnchor,
        memory: MirMemoryOperation,
    ) -> Result<MirOperand, LoweringError> {
        let ty = memory.result_type().expect("generator memory observation publishes a value");

        self.push_typed_value_operation(
            expression,
            block,
            Self::retained_source(source),
            MirOperationKind::Memory(Box::new(memory)),
            ty,
        )
    }
}
