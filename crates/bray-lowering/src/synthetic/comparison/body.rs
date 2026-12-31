use bray_bound_tree::ConstructionTarget;
use bray_ir::{
    MirAggregate, MirAggregateKind, MirBinaryOperator, MirBlockId, MirBlockKind, MirConstruction, MirEdge, MirOperand,
    MirOperationKind, MirPlace, MirSourceAnchor, MirStorageKind, MirStoreKind, MirTerminatorKind, MirUnitBuilder,
};
use bray_symbols::{
    AvailableCompilerKnownSymbols, CompilerKnownOrderingRepresentation, ConstantValueData, ConstantValueKind,
    SemanticValueStore, TypeData, TypeId, UnionVariantSymbolId,
};

use super::form::TypeFormPart;
use crate::SyntheticLoweringError;

/// What a comparison returns when it ends without calling the part again.
#[derive(Clone, Copy)]
pub(super) enum Decided {
    /// The operands are equal: `true` from `equals`, `Equal` from `compare`.
    Equal,
    /// The left operand comes first: `false` from `equals`, `Less` from `compare`.
    Less,
    /// The left operand comes last: `false` from `equals`, `Greater` from `compare`.
    Greater,
}

pub(super) struct Body<'a> {
    pub(super) builder: &'a mut MirUnitBuilder,
    pub(super) values: &'a SemanticValueStore,
    pub(super) symbols: &'a AvailableCompilerKnownSymbols,
    pub(super) source: MirSourceAnchor,
    pub(super) boolean: TypeId,
    pub(super) length: TypeId,
    pub(super) report: TypeId,
    /// What the comparison of a part returns: `bool` or `Ordering?`.
    pub(super) result: TypeId,
    /// Whether the body returns `Ordering`, because the parts have an order for each pair.
    pub(super) is_total: bool,
    /// The `Ordering` representation and type for `compare`, and nothing for `equals`.
    pub(super) ordering: Option<(CompilerKnownOrderingRepresentation, TypeId)>,
    pub(super) parts: &'a [TypeFormPart],
}

impl Body<'_> {
    /// Ends `block` by returning the result that `decided` stands for.
    pub(super) fn decide(&mut self, block: MirBlockId, decided: Decided) -> Result<(), SyntheticLoweringError> {
        let Some((ordering, ordering_type)) = self.ordering else {
            let value = self
                .values
                .intern_constant_value(ConstantValueData::new(
                    self.boolean,
                    ConstantValueKind::Boolean(matches!(decided, Decided::Equal)),
                ))
                .map_err(SyntheticLoweringError::SemanticValue)?;

            self.ret(block, MirOperand::Constant { value, ty: self.boolean });

            return Ok(());
        };

        let variant: UnionVariantSymbolId = match decided {
            Decided::Equal => ordering.equal_variant(),
            Decided::Less => ordering.less_variant(),
            Decided::Greater => ordering.greater_variant(),
        };

        let variant = self.value(
            block,
            MirOperationKind::Construct(MirConstruction::new(ConstructionTarget::UnionVariant(variant), [])),
            ordering_type,
        )?;

        if self.is_total {
            self.ret(block, variant);

            return Ok(());
        }

        let present = self.value(
            block,
            MirOperationKind::Aggregate(MirAggregate::new(MirAggregateKind::NullablePresent, [variant])),
            self.result,
        )?;

        self.ret(block, present);

        Ok(())
    }

    /// Ends `block` with a branch on `condition` and returns the blocks for `true` and `false`.
    pub(super) fn branch(
        &mut self,
        block: MirBlockId,
        condition: MirOperand,
    ) -> Result<[MirBlockId; 2], SyntheticLoweringError> {
        let holds = self.block()?;
        let fails = self.block()?;

        self.builder.set_terminator(
            block,
            self.source.clone(),
            MirTerminatorKind::Branch {
                condition,
                then_edge: MirEdge::new(holds, []),
                else_edge: MirEdge::new(fails, []),
            },
        );

        Ok([holds, fails])
    }

    pub(super) fn less(
        &mut self,
        block: MirBlockId,
        left: MirOperand,
        right: MirOperand,
    ) -> Result<MirOperand, SyntheticLoweringError> {
        self.value(
            block,
            MirOperationKind::Binary { operator: MirBinaryOperator::LessThan, left, right },
            self.boolean,
        )
    }

    pub(super) fn integer(&self, value: u64) -> Result<MirOperand, SyntheticLoweringError> {
        crate::operand::integer_constant(self.values, self.length, value).map_err(SyntheticLoweringError::SemanticValue)
    }

    pub(super) fn ret(&mut self, block: MirBlockId, value: MirOperand) {
        self.builder
            .set_terminator(block, self.source.clone(), MirTerminatorKind::Return { value: Some(value) });
    }

    pub(super) fn block(&mut self) -> Result<MirBlockId, SyntheticLoweringError> {
        self.builder
            .push_block(self.source.clone(), MirBlockKind::Ordinary)
            .map_err(SyntheticLoweringError::Capacity)
    }

    pub(super) fn value(
        &mut self,
        block: MirBlockId,
        operation: MirOperationKind,
        ty: TypeId,
    ) -> Result<MirOperand, SyntheticLoweringError> {
        let commit = self
            .builder
            .push_operation(block, self.source.clone(), operation, Some(ty))
            .map_err(SyntheticLoweringError::Capacity)?;

        Ok(MirOperand::Value(
            commit.result().expect("a type form comparison operation has its value"),
        ))
    }

    /// Keeps `value` in a temporary, so later blocks can read it.
    pub(super) fn store(
        &mut self,
        block: MirBlockId,
        value: MirOperand,
        ty: TypeId,
    ) -> Result<MirPlace, SyntheticLoweringError> {
        let storage = self
            .builder
            .push_storage(self.source.clone(), MirStorageKind::Temporary, ty)
            .map_err(SyntheticLoweringError::Capacity)?;

        let place = MirPlace::new(storage, [], ty);

        self.builder
            .push_operation(
                block,
                self.source.clone(),
                MirOperationKind::Store {
                    kind: MirStoreKind::Initialize,
                    destination: place.clone(),
                    value,
                },
                None,
            )
            .map_err(SyntheticLoweringError::Capacity)?;

        Ok(place)
    }

    /// Returns the type that an operand borrows. Each operand of a comparison is a shared borrow.
    pub(super) fn borrowed(&self, ty: TypeId) -> TypeId {
        let TypeData::Borrow { target, .. } = self.values.type_data(ty) else {
            panic!("a type form comparison borrows its operands, not {ty:?}");
        };

        *target
    }
}
