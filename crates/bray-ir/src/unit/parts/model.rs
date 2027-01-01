//! What a loop over the parts of a type runs for.

use bray_symbols::{
    CallableDefinitionId, GenericSubstitutionId, SemanticValueStore, SemanticValueStoreError, StructFieldSymbolId,
    TypeData, TypeId, UnionVariantSymbolId,
};

use crate::{MirCapacityError, MirProjectionKind};

/// Returns the type of a [`PartsBuilder`](crate::MirAggregateKind::PartsBuilder). The type only says that a value for a
/// part ends with the builder, and not how many of them it has.
pub fn parts_builder_type(values: &SemanticValueStore, part: TypeId) -> Result<TypeId, SemanticValueStoreError> {
    values.intern_type(TypeData::Tuple([part].into()))
}

/// One part of a type.
#[derive(Clone, Debug)]
pub struct MirPart {
    /// How the whole value reaches the part.
    pub projection: MirProjectionKind,
    pub ty: TypeId,
    /// What replaces the parameter for the type of a part, and what satisfies its constraint.
    pub substitution: GenericSubstitutionId,
}

/// The parts that a value has at the same time.
#[derive(Clone, Debug)]
pub struct MirPartsCase {
    /// The variant that has the parts, or nothing for a type with only one case.
    pub variant: Option<UnionVariantSymbolId>,
    pub parts: Vec<MirPart>,
}

/// What a loop over the parts of a type runs for.
#[derive(Clone, Debug)]
pub struct MirParts {
    /// The function that moves the cursor of such a loop to the next part.
    pub next: CallableDefinitionId,
    /// The field of the cursor that borrows the whole value.
    pub whole_field: StructFieldSymbolId,
    /// The type of a truth value.
    pub boolean: TypeId,
    /// Replaces the parameter for the type of a part with any other type. What this changes needs a copy for each part.
    pub probe: GenericSubstitutionId,
    /// The cases of the type. A struct or a tuple has one.
    pub cases: Vec<MirPartsCase>,
}

/// A failure to copy the body of a loop over parts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MirPartsError {
    /// A type or an implementation of a copy can't be stored.
    SemanticValue(SemanticValueStoreError),
    /// The copies exceed the identities of a unit.
    Capacity(MirCapacityError),
}

impl From<SemanticValueStoreError> for MirPartsError {
    fn from(error: SemanticValueStoreError) -> Self {
        Self::SemanticValue(error)
    }
}

impl From<MirCapacityError> for MirPartsError {
    fn from(error: MirCapacityError) -> Self {
        Self::Capacity(error)
    }
}
