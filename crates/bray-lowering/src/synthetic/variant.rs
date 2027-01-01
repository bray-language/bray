use bray_ir::{
    MirBlockKind, MirOperand, MirPlace, MirProjectionKind, MirSourceAnchor, MirStorageKind, MirTargetContract,
    MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitId,
};
use bray_symbols::{
    CallableInstanceData, ConstantValueData, ConstantValueKind, IntegerConstant, SemanticValueStore, TypeData, TypeId,
    UnionVariantSymbolId,
};

use super::ordering::branch;
use crate::SyntheticLoweringError;

/// Builds the body that returns the position of the variant that a union has among all `variants` of its type, or `none`
/// for a type without variants.
pub fn lower_variant_index(
    values: &SemanticValueStore,
    unit: MirUnitId,
    callable: CallableInstanceData,
    parameter: TypeId,
    result: TypeId,
    target: &MirTargetContract,
    variants: &[UnionVariantSymbolId],
) -> Result<MirUnit, SyntheticLoweringError> {
    let (&TypeData::Nullable(number), &TypeData::Borrow { target: whole, .. }) =
        (values.type_data(result), values.type_data(parameter))
    else {
        panic!("the position of a variant is a nullable number that a borrowed value gives");
    };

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

    let value = builder
        .push_storage(source.clone(), MirStorageKind::Parameter(0), parameter)
        .map(|storage| MirPlace::new(storage, [], parameter).project(MirProjectionKind::Dereference, whole))
        .map_err(SyntheticLoweringError::Capacity)?;

    let constant = |ty, kind| {
        values
            .intern_constant_value(ConstantValueData::new(ty, kind))
            .map_err(SyntheticLoweringError::SemanticValue)
    };

    let ret = |builder: &mut MirUnitBuilder, block, kind| {
        let value = MirOperand::Constant { value: constant(result, kind)?, ty: result };

        builder.set_terminator(block, source.clone(), MirTerminatorKind::Return { value: Some(value) });

        Ok(())
    };

    let Some((last, _)) = variants.split_last() else {
        ret(&mut builder, entry, ConstantValueKind::NullableAbsent)?;

        return Ok(builder.finish(entry));
    };

    let mut block = entry;

    for (index, variant) in (0..).zip(variants) {
        let mut matched = block;

        // Every other variant is ruled out for the last one.
        if variant != last {
            let [holds, other] = branch(&mut builder, &source, block, &value, *variant)?;

            matched = holds;
            block = other;
        }

        let index = constant(number, ConstantValueKind::Integer(IntegerConstant::from_u64(index)))?;

        ret(&mut builder, matched, ConstantValueKind::NullablePresent(index))?;
    }

    Ok(builder.finish(entry))
}
