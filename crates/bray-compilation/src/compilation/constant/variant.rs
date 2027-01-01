//! The position of the variant that a union has.

use bray_checker::{ConstantEvaluationUsage, EvaluatedConstantCall};
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    ConstantValueData, ConstantValueId, ConstantValueKind, DeclaredStorageShape, IntegerConstant, TypeData, TypeId,
    UnionVariantSymbolId,
};

use crate::compilation::Compilation;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the variants of a union, or of the union that a borrow reaches, in declaration order. There are none for a type whose values don't tell their
    /// variant: a type that isn't a union, and a union without a stored tag.
    pub(in crate::compilation) fn union_variants(
        &self,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<UnionVariantSymbolId>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let TypeData::Named { definition, .. } = *values.type_data(values.unborrowed_type(ty)) else {
            return Ok(Vec::new());
        };

        let representation = self.declared_type_representation_with_cancellation(definition, cancellation)?;

        if representation.value().is_tagless_union() {
            return Ok(Vec::new());
        }

        Ok(match representation.value().storage() {
            DeclaredStorageShape::Structure(_) => Vec::new(),
            DeclaredStorageShape::Union(variants) => variants.iter().map(|variant| variant.variant()).collect(),
        })
    }

    /// Evaluates the position of the variant that `value` has in its union, if the value is known.
    pub(super) fn variant_index_constant_call(
        &self,
        value: ConstantValueId,
        result_type: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<EvaluatedConstantCall>>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let value = values.constant_value_data(values.observed_constant_value(value));

        let &TypeData::Nullable(number) = values.type_data(result_type) else {
            panic!("the position of a variant is a nullable number, not {result_type:?}");
        };

        let variants = self.union_variants(value.ty(), cancellation)?;

        let kind = match value.kind() {
            ConstantValueKind::Union { variant, .. } if !variants.is_empty() => {
                let index = variants
                    .iter()
                    .position(|declared| declared == variant)
                    .expect("a union declares the variants of its values");

                let index = u64::try_from(index).expect("the number of variants fits u64");

                let index =
                    ConstantValueData::new(number, ConstantValueKind::Integer(IntegerConstant::from_u64(index)));

                ConstantValueKind::NullablePresent(values.intern_constant_value(index)?)
            }
            // The value of a union that isn't known here, such as one in a static, has no known variant either.
            ConstantValueKind::Error => return Ok(DiagnosticResult::without_diagnostics(None)),
            _ if !variants.is_empty() => return Ok(DiagnosticResult::without_diagnostics(None)),
            _ => ConstantValueKind::NullableAbsent,
        };

        let index = values.intern_constant_value(ConstantValueData::new(result_type, kind))?;

        Ok(DiagnosticResult::without_diagnostics(Some(EvaluatedConstantCall::new(
            index,
            ConstantEvaluationUsage::new(0, bray_symbols::TargetInputs::EMPTY),
        ))))
    }
}
