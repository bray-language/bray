use std::collections::BTreeMap;

use bray_bound_tree::BoundOperator;
use bray_compiler_known::{IntegerRepresentation, RepresentationRole};
use bray_ir::{MirCall, MirCallableReference, MirCapacityError, MirOperationId, MirUnit, MirUnitKey};
use bray_symbols::{
    ConstantTermId, ConstantValueId, ConstantValueKind, IntegerConstant, NamedTypeSymbolId, SemanticValueStore,
    SemanticValueStoreError, TypeId,
};

/// Demanded semantic inputs for rewriting the MIR of concrete specializations.
///
/// An instance names one specialization whose substitution applies to the requested inputs.
/// Implementations resolve queries only and own caching and cancellation.
pub trait ConcreteMirContext {
    /// One concrete specialization.
    type Instance;

    /// Query failures retain their original cause alongside MIR and semantic value failures.
    type Error: From<MirCapacityError> + From<SemanticValueStoreError>;

    /// Returns the semantic values shared with the selected compilation.
    fn semantic_values(&self) -> &SemanticValueStore;

    /// Returns the exact representation role of a source or imported type.
    fn representation_role(&self, definition: NamedTypeSymbolId) -> Option<RepresentationRole>;

    /// Folds a machine integer unary operation for the selected target.
    fn fold_integer_unary(
        &self,
        operator: BoundOperator,
        operand: &IntegerConstant,
        role: RepresentationRole,
    ) -> ConstantValueKind;

    /// Folds a machine integer binary operation for the selected target.
    /// Returns `None` for an operation that traps or is undefined at run time.
    fn fold_integer_binary(
        &self,
        operator: BoundOperator,
        left: &IntegerConstant,
        right: &IntegerConstant,
        representation: IntegerRepresentation,
    ) -> Option<ConstantValueKind>;

    /// Converts a machine integer between representations for the selected target.
    fn fold_integer_truncate(
        &self,
        operand: &IntegerConstant,
        source: IntegerRepresentation,
        target: IntegerRepresentation,
    ) -> ConstantValueKind;

    /// Fails when the request that demanded this rewrite was cancelled.
    fn check_cancelled(&self) -> Result<(), Self::Error>;

    /// Applies an instance's generic substitution to a template type.
    fn substituted_type(&self, instance: &Self::Instance, ty: TypeId) -> Result<TypeId, Self::Error>;

    /// Returns the value that a template constant term of a template type has in an instance.
    fn concrete_constant(
        &self,
        instance: &Self::Instance,
        term: ConstantTermId,
        ty: TypeId,
    ) -> Result<ConstantValueId, Self::Error>;
}

/// Demanded specialization inputs for inlining direct calls into concrete MIR.
pub trait InliningContext: ConcreteMirContext {
    /// Stable identity used to stop recursive expansion.
    type InstanceKey: Eq;

    /// Returns the stable identity of an instance.
    fn instance_key(&self, instance: &Self::Instance) -> Self::InstanceKey;

    /// Returns the MIR template an instance specializes.
    fn instance_template<'instance>(&self, instance: &'instance Self::Instance) -> &'instance MirUnitKey;

    /// Returns whether an instance receives a panic report context.
    fn has_panic_report_context(&self, instance: &Self::Instance) -> Result<bool, Self::Error>;

    /// Selects the concrete executable instance a direct call reaches from its owner.
    /// Returns `None` when the call reaches no executable instance body.
    fn direct_callee(
        &self,
        owner: &Self::Instance,
        operation: MirOperationId,
        call: &MirCall,
    ) -> Result<Option<Self::Instance>, Self::Error>;

    /// Returns an instance's body after basic realization, ready for expansion.
    fn prepared_body(&self, instance: &Self::Instance) -> Result<MirUnit, Self::Error>;

    /// Resolves a template type to its concrete code generation type in an instance.
    fn concrete_type(&self, instance: &Self::Instance, ty: TypeId) -> Result<TypeId, Self::Error>;

    /// Returns whether an instance's substitution binds any generic parameter.
    fn has_substitution_bindings(&self, instance: &Self::Instance) -> bool;

    /// Returns the concrete callable references retained by an instance's body.
    fn concrete_callables(
        &self,
        instance: &Self::Instance,
        body: &MirUnit,
    ) -> Result<BTreeMap<MirCallableReference, MirCallableReference>, Self::Error>;
}

/// Which direct call sites the inliner may expand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineSitePolicy {
    /// Any eligible call site within the work budget.
    AllCalls,
    /// Only calls whose arguments are all constants, to limit code growth.
    ConstantArguments,
}
