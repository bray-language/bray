use std::sync::Arc;

use bray_base::shared_slice;

use crate::{
    AnySymbolId, GenericTypeParameterSymbolId, IntegerConstant, NamedTypeSymbolId, SemanticIds, SemanticValue,
    SemanticValueStore, StructFieldSymbolId, SymbolIds, SymbolName, TraitSymbolId, TypeData, TypeExpressionTemplate,
    UnionPayloadFieldSymbolId, UnionVariantSymbolId,
};

/// What consumers know of the field that a storage member of a struct holds.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum DeclaredStructStorageField<I: SemanticIds = SymbolIds> {
    /// A field that consumers can use.
    #[semantic(tag = 1)]
    Visible(I::Symbol<StructFieldSymbolId>),
    /// The name of an internal field, which consumers can show but not use.
    #[semantic(tag = 2)]
    Hidden(SymbolName),
}

/// One product-type storage member retained for layout realization.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct DeclaredStructStorageMember<I: SemanticIds = SymbolIds> {
    field: DeclaredStructStorageField<I>,
    ty: I::DeclaredType,
}

impl<I: SemanticIds> DeclaredStructStorageMember<I> {
    /// Creates one storage member.
    pub const fn new(field: DeclaredStructStorageField<I>, ty: I::DeclaredType) -> Self {
        Self { field, ty }
    }

    /// Returns the name of a field that consumers can't use.
    pub const fn hidden_name(&self) -> Option<&SymbolName> {
        match &self.field {
            DeclaredStructStorageField::Visible(_) => None,
            DeclaredStructStorageField::Hidden(name) => Some(name),
        }
    }

    /// Returns the field identity when consumers may name this member.
    pub fn field(&self) -> Option<I::Symbol<StructFieldSymbolId>> {
        match &self.field {
            DeclaredStructStorageField::Visible(field) => Some(field.clone()),
            DeclaredStructStorageField::Hidden(_) => None,
        }
    }

    /// Returns the member type before generic substitution.
    pub const fn ty(&self) -> &I::DeclaredType {
        &self.ty
    }
}

/// What consumers know of the field that a storage member of a union holds.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum DeclaredUnionStorageField<I: SemanticIds = SymbolIds> {
    /// A field that consumers can use.
    #[semantic(tag = 1)]
    Visible(I::Symbol<UnionPayloadFieldSymbolId>),
    /// An internal field, which consumers can show but not use. A field with `pos` is shown without a name.
    #[semantic(tag = 2)]
    Hidden(Option<SymbolName>),
}

/// One union payload storage member retained for layout realization.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct DeclaredUnionStorageMember<I: SemanticIds = SymbolIds> {
    field: DeclaredUnionStorageField<I>,
    ty: I::DeclaredType,
}

impl<I: SemanticIds> DeclaredUnionStorageMember<I> {
    /// Creates one storage member.
    pub const fn new(field: DeclaredUnionStorageField<I>, ty: I::DeclaredType) -> Self {
        Self { field, ty }
    }

    /// Returns the name of a field that consumers can't use.
    pub const fn hidden_name(&self) -> Option<&SymbolName> {
        match &self.field {
            DeclaredUnionStorageField::Visible(_) => None,
            DeclaredUnionStorageField::Hidden(name) => name.as_ref(),
        }
    }

    /// Returns the field identity when consumers may name this member.
    pub fn field(&self) -> Option<I::Symbol<UnionPayloadFieldSymbolId>> {
        match &self.field {
            DeclaredUnionStorageField::Visible(field) => Some(field.clone()),
            DeclaredUnionStorageField::Hidden(_) => None,
        }
    }

    /// Returns the member type before generic substitution.
    pub const fn ty(&self) -> &I::DeclaredType {
        &self.ty
    }
}

/// One union variant's payload storage shape.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct DeclaredUnionStorageVariant<I: SemanticIds = SymbolIds> {
    variant: I::Symbol<UnionVariantSymbolId>,
    members: Arc<[DeclaredUnionStorageMember<I>]>,
}

impl<I: SemanticIds> DeclaredUnionStorageVariant<I> {
    /// Creates one variant payload shape in declaration order.
    pub fn new(
        variant: I::Symbol<UnionVariantSymbolId>,
        members: impl IntoIterator<Item = DeclaredUnionStorageMember<I>>,
    ) -> Self {
        Self { variant, members: shared_slice(members) }
    }

    /// Returns the represented variant.
    pub fn variant(&self) -> I::Symbol<UnionVariantSymbolId> {
        self.variant.clone()
    }

    /// Returns payload members in storage order.
    pub fn members(&self) -> &[DeclaredUnionStorageMember<I>] {
        &self.members
    }
}

/// A named type's complete storage shape.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum DeclaredStorageShape<I: SemanticIds = SymbolIds> {
    /// Product members in storage order.
    #[semantic(tag = 1)]
    Structure(Arc<[DeclaredStructStorageMember<I>]>),
    /// Union variants and their payload members in declaration order.
    #[semantic(tag = 2)]
    Union(Arc<[DeclaredUnionStorageVariant<I>]>),
}

impl<I: SemanticIds> DeclaredStorageShape<I> {
    /// Visits every product or union payload member type in declaration order.
    pub fn member_types(&self) -> impl Iterator<Item = &I::DeclaredType> {
        let (members, variants) = match self {
            Self::Structure(members) => (members.as_ref(), &[][..]),
            Self::Union(variants) => (&[][..], variants.as_ref()),
        };

        members.iter().map(DeclaredStructStorageMember::ty).chain(
            variants
                .iter()
                .flat_map(DeclaredUnionStorageVariant::members)
                .map(DeclaredUnionStorageMember::ty),
        )
    }
}

/// The source-level layout policy selected for one declared type.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum DeclaredLayoutMode {
    /// Compiler-defined layout with no cross-build stability promise.
    #[default]
    #[semantic(tag = 1)]
    Default,
    /// Bray's stable source-level layout contract.
    #[semantic(tag = 2)]
    Stable,
    /// The selected target's C-compatible layout contract.
    #[semantic(tag = 3)]
    C,
    /// The representation of a product type's single storage field.
    #[semantic(tag = 4)]
    Transparent,
}

/// The copy contract derived for one declared type.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum DeclaredCopyContract {
    /// The type does not declare implicit copying.
    #[default]
    #[semantic(tag = 1)]
    Absent,
    /// Every valid instantiation of the type is implicitly copyable.
    #[semantic(tag = 2)]
    Unconditional,
    /// Copyability depends on the type's generic arguments.
    #[semantic(tag = 3)]
    Conditional,
}

/// One union variant's source-level tag value.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct DeclaredUnionTag<I: SemanticIds = SymbolIds> {
    variant: I::Symbol<UnionVariantSymbolId>,
    value: IntegerConstant,
}

impl<I: SemanticIds> DeclaredUnionTag<I> {
    /// Creates one checked union tag.
    pub const fn new(variant: I::Symbol<UnionVariantSymbolId>, value: IntegerConstant) -> Self {
        Self { variant, value }
    }

    /// Returns the tagged union variant.
    pub fn variant(&self) -> I::Symbol<UnionVariantSymbolId> {
        self.variant.clone()
    }

    /// Returns the checked integer tag value.
    pub const fn value(&self) -> &IntegerConstant {
        &self.value
    }
}

/// A trait that a type gets from its parts, with what its implementation needs.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct DeclaredPartsImplementation<I: SemanticIds = SymbolIds> {
    definition: I::Symbol<TraitSymbolId>,
    conditions: Arc<[I::Ty]>,
    requirements: Arc<[I::TraitApplication]>,
}

impl<I: SemanticIds> DeclaredPartsImplementation<I> {
    /// Creates what one type needs to have a trait from its parts.
    pub fn new(
        definition: I::Symbol<TraitSymbolId>,
        conditions: impl IntoIterator<Item = I::Ty>,
        requirements: impl IntoIterator<Item = I::TraitApplication>,
    ) -> Self {
        Self {
            definition,
            conditions: shared_slice(conditions),
            requirements: shared_slice(requirements),
        }
    }

    /// Returns the trait.
    pub fn definition(&self) -> I::Symbol<TraitSymbolId> {
        self.definition.clone()
    }

    /// Returns the types that depend on the parameters of the type and have to implement the trait too.
    pub fn conditions(&self) -> &[I::Ty] {
        &self.conditions
    }

    /// Returns what the type of each part implements, in storage order. Each application states the implementation that
    /// the package of the type selects.
    pub fn requirements(&self) -> &[I::TraitApplication] {
        &self.requirements
    }
}

/// The immutable source-level representation contract of one named type.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
#[semantic(family = Declaration)]
pub struct DeclaredTypeRepresentation<I: SemanticIds = SymbolIds> {
    subject: I::Symbol<NamedTypeSymbolId>,
    layout: DeclaredLayoutMode,
    alignment: Option<u64>,
    packing: Option<u64>,
    opaque_size: Option<u64>,
    incomplete: bool,
    union_tag_type: Option<I::Ty>,
    tagless_union: bool,
    union_tags: Arc<[DeclaredUnionTag<I>]>,
    storage: DeclaredStorageShape<I>,
    copy: DeclaredCopyContract,
    copy_dependencies: Arc<[I::Symbol<GenericTypeParameterSymbolId>]>,
    parts_implementations: Arc<[DeclaredPartsImplementation<I>]>,
    plain_storage: bool,
    finite_size: bool,
    recovered: bool,
}

impl DeclaredTypeRepresentation {
    /// Creates the default contract for one named type.
    pub fn new(subject: NamedTypeSymbolId) -> Self {
        Self::with_storage(
            subject,
            match subject {
                NamedTypeSymbolId::Struct(_) => DeclaredStorageShape::Structure(Arc::from([])),
                NamedTypeSymbolId::Union(_) => DeclaredStorageShape::Union(Arc::from([])),
            },
        )
    }

    /// Returns this contract with only the names of the fields that `is_visible` rejects, as `name` gives them.
    pub fn with_visible_fields<E>(
        mut self,
        is_visible: impl Fn(AnySymbolId) -> bool,
        name: impl Fn(AnySymbolId) -> Result<Option<SymbolName>, E>,
    ) -> Result<Self, E> {
        self.storage = match &self.storage {
            DeclaredStorageShape::Structure(members) => DeclaredStorageShape::Structure(
                members
                    .iter()
                    .map(|member| {
                        let field = match &member.field {
                            DeclaredStructStorageField::Visible(field) if !is_visible((*field).into()) => {
                                DeclaredStructStorageField::Hidden(
                                    name((*field).into())?.expect("a field of a checked struct has a name"),
                                )
                            }
                            field => field.clone(),
                        };

                        Ok(DeclaredStructStorageMember::new(field, member.ty.clone()))
                    })
                    .collect::<Result<_, E>>()?,
            ),
            DeclaredStorageShape::Union(variants) => DeclaredStorageShape::Union(
                variants
                    .iter()
                    .map(|variant| {
                        let members = variant
                            .members
                            .iter()
                            .map(|member| {
                                let field = match &member.field {
                                    DeclaredUnionStorageField::Visible(field) if !is_visible((*field).into()) => {
                                        DeclaredUnionStorageField::Hidden(name((*field).into())?)
                                    }
                                    field => field.clone(),
                                };

                                Ok(DeclaredUnionStorageMember::new(field, member.ty.clone()))
                            })
                            .collect::<Result<Vec<_>, E>>()?;

                        Ok(DeclaredUnionStorageVariant::new(variant.variant, members))
                    })
                    .collect::<Result<_, E>>()?,
            ),
        };

        Ok(self)
    }

    /// Returns whether the structure ends in a flexible array member.
    pub fn has_flexible_trailing_member(&self, values: &SemanticValueStore) -> bool {
        let DeclaredStorageShape::Structure(fields) = &self.storage else {
            return false;
        };

        match fields.last().map(DeclaredStructStorageMember::ty) {
            Some(TypeExpressionTemplate::FlexibleArray(_)) => true,
            Some(TypeExpressionTemplate::Resolved(ty)) => {
                matches!(values.type_data(*ty), TypeData::FlexibleArray(_))
            }
            _ => false,
        }
    }
}

impl<I: SemanticIds> DeclaredTypeRepresentation<I> {
    /// Creates the default contract for one named type with a complete storage shape.
    pub fn with_storage(subject: I::Symbol<NamedTypeSymbolId>, storage: DeclaredStorageShape<I>) -> Self {
        Self {
            subject,
            layout: DeclaredLayoutMode::Default,
            alignment: None,
            packing: None,
            opaque_size: None,
            incomplete: false,
            union_tag_type: None,
            tagless_union: false,
            union_tags: Arc::from([]),
            storage,
            copy: DeclaredCopyContract::Absent,
            copy_dependencies: Arc::from([]),
            parts_implementations: Arc::from([]),
            plain_storage: false,
            finite_size: false,
            recovered: false,
        }
    }

    /// Returns this contract with a checked opaque byte size.
    pub const fn with_opaque_size(mut self, size: Option<u64>) -> Self {
        self.opaque_size = size;

        self
    }

    /// Returns this contract with its incomplete-type state.
    pub const fn with_incomplete(mut self, incomplete: bool) -> Self {
        self.incomplete = incomplete;

        self
    }

    /// Returns this contract with an unrepresented semantic union tag.
    pub const fn with_tagless_union(mut self, tagless: bool) -> Self {
        self.tagless_union = tagless;

        self
    }

    /// Returns this contract with its checked layout request.
    pub const fn with_layout(
        mut self,
        layout: DeclaredLayoutMode,
        alignment: Option<u64>,
        packing: Option<u64>,
        union_tag_type: Option<I::Ty>,
    ) -> Self {
        self.layout = layout;
        self.alignment = alignment;
        self.packing = packing;
        self.union_tag_type = union_tag_type;

        self
    }

    /// Returns this contract with union tags in declaration order.
    pub fn with_union_tags(mut self, union_tags: impl IntoIterator<Item = DeclaredUnionTag<I>>) -> Self {
        self.union_tags = shared_slice(union_tags);

        self
    }

    /// Returns this contract with its derived representation properties.
    pub const fn with_properties(
        mut self,
        copy: DeclaredCopyContract,
        plain_storage: bool,
        finite_size: bool,
        recovered: bool,
    ) -> Self {
        self.copy = copy;
        self.plain_storage = plain_storage;
        self.finite_size = finite_size;
        self.recovered = recovered;

        self
    }

    /// Returns this contract with the type parameters that determine copyability.
    pub fn with_copy_dependencies(
        mut self,
        dependencies: impl IntoIterator<Item = I::Symbol<GenericTypeParameterSymbolId>>,
    ) -> Self {
        self.copy_dependencies = shared_slice(dependencies);

        self
    }

    /// Returns this contract with the traits that the type gets from its parts, for other packages. The declaring package
    /// finds them itself.
    pub fn with_parts_implementations(
        mut self,
        implementations: impl IntoIterator<Item = DeclaredPartsImplementation<I>>,
    ) -> Self {
        self.parts_implementations = shared_slice(implementations);

        self
    }

    /// Returns the traits that a type of another package gets from its parts, in the order of its directive.
    pub fn parts_implementations(&self) -> &[DeclaredPartsImplementation<I>] {
        &self.parts_implementations
    }

    /// Returns the named type owning this contract.
    pub fn subject(&self) -> I::Symbol<NamedTypeSymbolId> {
        self.subject.clone()
    }

    /// Returns the selected source-level layout policy.
    pub const fn layout(&self) -> DeclaredLayoutMode {
        self.layout
    }

    /// Returns the requested minimum alignment when one was declared.
    pub const fn alignment(&self) -> Option<u64> {
        self.alignment
    }

    /// Returns the requested maximum field alignment when one was declared.
    pub const fn packing(&self) -> Option<u64> {
        self.packing
    }

    /// Returns the exact byte size of complete opaque storage.
    pub const fn opaque_size(&self) -> Option<u64> {
        self.opaque_size
    }

    /// Returns whether the declaration has no complete storage representation.
    pub const fn is_incomplete(&self) -> bool {
        self.incomplete
    }

    /// Returns the integer tag type fixed by the source-level union layout.
    pub const fn union_tag_type(&self) -> Option<I::Ty> {
        self.union_tag_type
    }

    /// Returns whether the union stores no represented discriminant.
    pub const fn is_tagless_union(&self) -> bool {
        self.tagless_union
    }

    /// Returns union variant tags in declaration order.
    pub fn union_tags(&self) -> &[DeclaredUnionTag<I>] {
        &self.union_tags
    }

    /// Returns the complete storage shape used for target layout realization.
    pub const fn storage(&self) -> &DeclaredStorageShape<I> {
        &self.storage
    }

    /// Returns the type's checked implicit-copy contract.
    pub const fn copy_contract(&self) -> DeclaredCopyContract {
        self.copy
    }

    /// Returns the generic type parameters whose arguments must be copyable.
    pub fn copy_dependencies(&self) -> &[I::Symbol<GenericTypeParameterSymbolId>] {
        &self.copy_dependencies
    }

    /// Returns whether the representation satisfies Bray's plain-storage contract.
    pub const fn is_plain_storage(&self) -> bool {
        self.plain_storage
    }

    /// Returns whether every represented value has a known finite outer size.
    pub const fn has_finite_size(&self) -> bool {
        self.finite_size
    }

    /// Returns whether recovery affected the derived contract.
    pub const fn is_recovered(&self) -> bool {
        self.recovered
    }
}
