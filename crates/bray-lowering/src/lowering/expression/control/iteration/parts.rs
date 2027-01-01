use bray_bound_tree::{BoundExpressionId, BoundStructuredExpression};
use bray_compiler_known::RepresentationRole;
use bray_ir::{
    MirAggregate, MirAggregateKind, MirBlockId, MirOperand, MirOperationKind, MirPlace, MirSourceAnchor,
    MirStorageKind, MirStoreKind,
};

use super::super::super::super::LoweringError;
use super::super::super::super::block::LoweredExpression;
use super::super::super::super::lowerer::{Lowerer, YieldTarget};

impl Lowerer<'_> {
    /// Lowers the construction of a value from one value for each of its parts.
    ///
    /// The builder stands for the values so far. Its type only says how they end, because the parts aren't known yet.
    pub(in super::super) fn lower_parts_construction(
        &mut self,
        id: BoundExpressionId,
        expression: &BoundStructuredExpression,
        current: MirBlockId,
    ) -> Result<LoweredExpression, LoweringError> {
        let source = self.source(expression.origin());
        let whole = self.expression_type(id);

        let [iteration_id] = expression.operands() else {
            panic!("a construction from parts has one iteration: {id:?}");
        };

        let unit = self.input.unit();

        let part = unit
            .view()
            .expression(*iteration_id)
            .and_then(|iteration| unit.view().iterated_part(iteration))
            .unwrap_or_else(|| panic!("a construction from parts goes over parts: {id:?}"));

        let integer = self.representation_type(RepresentationRole::ScalarUsize)?;
        let builder = bray_ir::parts_builder_type(self.input.semantic_values(), part)?;

        let mut storage = |ty| {
            self.builder
                .push_storage(Self::retained_source(&source), MirStorageKind::Temporary, ty)
                .map(|storage| MirPlace::new(storage, [], ty))
        };

        let builder = storage(builder)?;
        let yields = storage(integer)?;
        let retained = self.input_temporaries.len();

        self.fill_parts_builder(current, &source, Self::retained_place(&builder), [])?;
        self.track_parts_builder(&source, Self::retained_place(&builder));

        self.yield_targets.push(YieldTarget::Parts {
            region: *iteration_id,
            syntax: expression.origin().source_anchor(),
            whole,
            part,
            builder: Self::retained_place(&builder),
            yields,
        });

        let iteration = self.lower_expression(*iteration_id, current);

        self.yield_targets.pop();
        self.input_temporaries.truncate(retained);

        let Some(completed) = iteration?.block else {
            return Ok(LoweredExpression::terminated(source));
        };

        let value = self.push_typed_value_operation(
            id,
            completed,
            Self::retained_source(&source),
            MirOperationKind::Aggregate(MirAggregate::new(MirAggregateKind::FromParts, [MirOperand::Move(builder)])),
            whole,
        )?;

        let slot = self
            .input
            .storage_plan()
            .value_slot(id)
            .expect("a construction from parts retains its planned slot");

        // The blocks that follow say nothing about the parts, so that no copy of them is necessary for each case.
        let destination = self.place_for_identity(slot, whole, expression.origin())?;

        self.builder.push_operation(
            completed,
            Self::retained_source(&source),
            MirOperationKind::Store {
                kind: MirStoreKind::Initialize,
                destination: Self::retained_place(&destination),
                value,
            },
            None,
        )?;

        Ok(LoweredExpression::continuing(
            completed,
            Some(MirOperand::Move(destination)),
            source,
        ))
    }

    /// Stores a builder that has no value yet, or one more than before.
    pub(in super::super) fn fill_parts_builder(
        &mut self,
        block: MirBlockId,
        source: &MirSourceAnchor,
        builder: MirPlace,
        values: impl IntoIterator<Item = MirOperand>,
    ) -> Result<(), LoweringError> {
        let aggregate = MirAggregate::new(MirAggregateKind::PartsBuilder, values);

        let filled = self
            .builder
            .push_operation(
                block,
                Self::retained_source(source),
                MirOperationKind::Aggregate(aggregate),
                Some(builder.ty()),
            )?
            .result()
            .expect("an aggregate is a value");

        self.builder.push_operation(
            block,
            Self::retained_source(source),
            MirOperationKind::Store {
                kind: MirStoreKind::Initialize,
                destination: builder,
                value: MirOperand::Value(filled),
            },
            None,
        )?;

        Ok(())
    }
}
