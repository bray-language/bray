use bray_symbols::{CallableInstanceData, SelfTypeContext, TypeId};

/// A generic declaration with the arguments that one place gives it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum GenericUse {
    /// A named type or a trait view that applies the declaration.
    Type(TypeId),
    /// A callable with concrete arguments. The second part is what stands for `Self` in the body of a trait.
    Callable(CallableInstanceData, Option<(SelfTypeContext, TypeId)>),
}
