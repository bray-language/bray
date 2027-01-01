use bray_bound_tree::{ConstructionInputId, ConstructionTarget};
use bray_ir::{
    MirBlockId, MirConstruction, MirConstructionInput, MirOperand, MirOperationKind, MirParts, MirPartsError, MirPlace,
    MirUnit,
};
use bray_symbols::{NamedTypeSymbolId, SemanticValueStore, TypeData, TypeId};

use super::SyntheticLoweringError;
use super::iteration::IterationLowerer;
use crate::lowering::LoweringError;

impl IterationLowerer<'_> {
    /// Creates the cursor over the parts of the value that `whole` borrows.
    pub(super) fn parts_cursor(
        &mut self,
        block: MirBlockId,
        whole: MirPlace,
        cursor: TypeId,
    ) -> Result<MirOperand, LoweringError> {
        let TypeData::Named {
            definition: NamedTypeSymbolId::Struct(definition), ..
        } = *self.values.type_data(cursor)
        else {
            panic!("the cursor over the parts of a value is a built-in struct");
        };

        let field = ConstructionInputId::StructField(self.cursor_field("PartsCursorWhole"));
        let input = MirConstructionInput::new(field, 0, MirOperand::Copy(whole));

        self.push_typed_value_operation(
            block,
            self.source.clone(),
            MirOperationKind::Construct(MirConstruction::new(ConstructionTarget::Struct(definition), [input])),
            cursor,
        )
    }
}

/// Replaces each loop over the parts of a type with one copy of its body for each part.
pub fn repeat_for_parts(
    values: &SemanticValueStore,
    unit: &MirUnit,
    parts: &MirParts,
) -> Result<MirUnit, SyntheticLoweringError> {
    let capability = bray_mir_construction::MirConstructionCapability::obtain();

    bray_ir::repeat_for_parts(capability, values, unit, parts).map_err(|error| match error {
        MirPartsError::SemanticValue(cause) => SyntheticLoweringError::SemanticValue(cause),
        MirPartsError::Capacity(cause) => SyntheticLoweringError::Capacity(cause),
    })
}
