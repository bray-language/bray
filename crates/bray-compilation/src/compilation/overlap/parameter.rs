use bray_symbols::{GenericTypeParameterSymbolId, SemanticValueStore, TypeId};

use super::semantic::SemanticUnifier;

/// Whether two types can be equal for some choice of the generic parameters that they name.
pub(in crate::compilation) fn types_may_be_equal(values: &SemanticValueStore, left: TypeId, right: TypeId) -> bool {
    SemanticUnifier::new(&[], &[], values).types_may_be_equal(left, right)
}

/// Whether a type parameter can stand for a type. It can't when the type itself mentions the parameter.
pub(in crate::compilation) fn type_parameter_may_be(
    values: &SemanticValueStore,
    parameter: GenericTypeParameterSymbolId,
    ty: TypeId,
) -> bool {
    SemanticUnifier::new(&[parameter.into()], &[], values).bind_type_parameter(parameter, ty)
}
