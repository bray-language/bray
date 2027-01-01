macro_rules! define_interface_value_ids {
    ($($name:ident),+ $(,)?) => {
        $(
            #[doc = concat!("Compact artifact-local reference into the `", stringify!($name), "` table.")]
            #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
            pub struct $name(u32);

            impl $name {
                /// Creates an artifact-local ID from its compact representation.
                pub const fn new(raw: u32) -> Self {
                    Self(raw)
                }

                /// Returns the compact representation.
                pub const fn raw(self) -> u32 {
                    self.0
                }
            }
        )+
    };
}

define_interface_value_ids! {
    InterfaceTypeId,
    InterfaceConstantValueId,
    InterfaceConstantTermId,
    InterfaceGenericSubstitutionId,
    InterfaceTraitApplicationId,
    InterfaceCallableInstanceId,
    InterfaceImplementationInstanceId,
}

/// Artifact-local identities of one package interface.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum InterfaceIds {}

impl bray_symbols::UncheckedIds for InterfaceIds {}

impl bray_symbols::SemanticIds for InterfaceIds {
    type Ty = InterfaceTypeId;
    type ConstantValue = InterfaceConstantValueId;
    type ConstantTerm = InterfaceConstantTermId;
    type Substitution = InterfaceGenericSubstitutionId;
    type TraitApplication = InterfaceTraitApplicationId;
    type CallableInstance = InterfaceCallableInstanceId;
    type ImplementationInstance = InterfaceImplementationInstanceId;
    type ImplementationRequirement = (InterfaceTypeId, InterfaceTraitApplicationId);
    type Symbol<S: bray_symbols::SemanticSymbol> = crate::InterfaceSymbolReference;
    type StaticReference = super::InterfaceStaticReference;
    type DeclaredType = InterfaceTypeId;

    fn declared_type(ty: InterfaceTypeId) -> InterfaceTypeId {
        ty
    }

    fn checked_type(ty: &InterfaceTypeId) -> Option<InterfaceTypeId> {
        Some(*ty)
    }

    fn any_symbol<S: bray_symbols::SemanticSymbol>(
        id: &crate::InterfaceSymbolReference,
    ) -> crate::InterfaceSymbolReference {
        id.clone()
    }
}
