use bray_ir::{
    MirBinaryOperator, MirBlockId, MirBlockKind, MirEdge, MirOperand, MirOperationKind, MirPlace, MirProjectionKind,
    MirSourceAnchor, MirStorageKind, MirTargetContract, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitId,
};
use bray_symbols::{CallableInstanceData, ConstantValueId, SemanticValueStore, TypeData, TypeId, UnionVariantSymbolId};

use super::ordering::branch;
use crate::SyntheticLoweringError;
use crate::operand::integer_constant;

/// What a function that describes a value returns while the value has one variant, or for every value of another type.
#[derive(Clone, Debug)]
pub struct DescribedCase {
    /// The variant, or nothing when the type isn't a union or the variant doesn't matter.
    pub variant: Option<UnionVariantSymbolId>,
    /// The result for each position. A function without a position has one.
    pub results: Vec<ConstantValueId>,
}

/// Builds the body of a function that describes a value. The parameters are the borrowed value and, when the description
/// is about one part, its position. The result is `absent` where no case has one.
#[expect(
    clippy::too_many_arguments,
    reason = "the body joins the semantic values, its place in the unit, the function and its described cases"
)]
pub fn lower_description(
    values: &SemanticValueStore,
    unit: MirUnitId,
    callable: CallableInstanceData,
    parameters: &[TypeId],
    result: TypeId,
    target: &MirTargetContract,
    boolean: TypeId,
    cases: &[DescribedCase],
    absent: ConstantValueId,
) -> Result<MirUnit, SyntheticLoweringError> {
    let source = MirSourceAnchor::CompilerProvidedCallable(callable.definition());

    let mut builder = MirUnitBuilder::for_compiler_provided_callable(
        bray_mir_construction::MirConstructionCapability::obtain(),
        unit,
        callable.definition(),
        target.clone(),
    );

    let entry = builder
        .push_block(source.clone(), MirBlockKind::Ordinary)
        .map_err(SyntheticLoweringError::Capacity)?;

    let places = (0..)
        .zip(parameters)
        .map(|(position, ty)| {
            builder
                .push_storage(source.clone(), MirStorageKind::Parameter(position), *ty)
                .map(|storage| MirPlace::new(storage, [], *ty))
                .map_err(SyntheticLoweringError::Capacity)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let [value, position @ ..] = places.as_slice() else {
        panic!("a description is about a value");
    };

    let &TypeData::Borrow { target: whole, .. } = values.type_data(value.ty()) else {
        panic!("a description borrows its value");
    };

    let mut body = Description {
        values,
        builder,
        source,
        result,
        boolean,
        position: position.first().cloned(),
        absent,
    };

    let value = value.project(MirProjectionKind::Dereference, whole);

    let Some((last, _)) = cases.split_last() else {
        body.ret(entry, absent);

        return Ok(body.builder.finish(entry));
    };

    let mut block = entry;

    for case in cases {
        let mut matched = block;

        // Every other variant is ruled out for the last one.
        if let Some(variant) = case.variant
            && case.variant != last.variant
        {
            let [holds, other] = branch(&mut body.builder, &body.source, block, &value, variant)?;

            matched = holds;
            block = other;
        }

        body.return_result(matched, &case.results)?;
    }

    Ok(body.builder.finish(entry))
}

struct Description<'values> {
    values: &'values SemanticValueStore,
    builder: MirUnitBuilder,
    source: MirSourceAnchor,
    result: TypeId,
    boolean: TypeId,
    position: Option<MirPlace>,
    absent: ConstantValueId,
}

impl Description<'_> {
    /// Returns the result for the position that the caller asks for.
    fn return_result(
        &mut self,
        mut block: MirBlockId,
        results: &[ConstantValueId],
    ) -> Result<(), SyntheticLoweringError> {
        // The place is only a few numbers and shared types.
        let Some(position) = self.position.clone() else {
            let [result] = results else {
                panic!("a description without a position has one result, not {results:?}");
            };

            self.ret(block, *result);

            return Ok(());
        };

        for (index, result) in (0..).zip(results) {
            let index =
                integer_constant(self.values, position.ty(), index).map_err(SyntheticLoweringError::SemanticValue)?;

            let is_asked = self
                .builder
                .push_operation(
                    block,
                    self.source.clone(),
                    MirOperationKind::Binary {
                        operator: MirBinaryOperator::Equal,
                        left: MirOperand::Copy(position.clone()),
                        right: index,
                    },
                    Some(self.boolean),
                )
                .map_err(SyntheticLoweringError::Capacity)?
                .result()
                .expect("a comparison has a result");

            let mut push = || {
                self.builder
                    .push_block(self.source.clone(), MirBlockKind::Ordinary)
                    .map_err(SyntheticLoweringError::Capacity)
            };

            let [asked, other] = [push()?, push()?];

            self.builder.set_terminator(
                block,
                self.source.clone(),
                MirTerminatorKind::Branch {
                    condition: MirOperand::Value(is_asked),
                    then_edge: MirEdge::new(asked, []),
                    else_edge: MirEdge::new(other, []),
                },
            );

            self.ret(asked, *result);

            block = other;
        }

        self.ret(block, self.absent);

        Ok(())
    }

    fn ret(&mut self, block: MirBlockId, value: ConstantValueId) {
        let value = MirOperand::Constant { value, ty: self.result };

        self.builder
            .set_terminator(block, self.source.clone(), MirTerminatorKind::Return { value: Some(value) });
    }
}
