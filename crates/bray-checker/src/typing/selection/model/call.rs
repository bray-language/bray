use std::collections::BTreeSet;
use std::sync::Arc;

use bray_base::shared_slice;
use bray_bound_tree::{BoundCallExpression, BoundExpressionId, BoundResolvedCall, DeclaredValueTypeTerm, MemberTarget};
use bray_symbols::{
    CallableContractTemplate, CallableParameterDefaultProviderSymbolId, CallableParameterSymbolId, CallableSignature,
    GenericSubstitutionId, ImplementationRequirementKey, ImplementationSelection, TypeId,
};

use super::SelectionCandidateKey;

/// Receiver authority relevant to method candidate applicability.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ReceiverCapability {
    /// Shared observation only.
    Shared,
    /// Exclusive mutation without ownership transfer.
    Mutable,
    /// Ownership without mutable local authority.
    Owned,
    /// Ownership with mutable local authority.
    OwnedMutable,
}

/// The receiver occurrence and authority supplied by method-call syntax.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ReceiverSelection {
    expression: BoundExpressionId,
    capability: ReceiverCapability,
    /// Only a field without `mut` keeps the code from changing the receiver.
    is_fixed_by_field: bool,
}

impl ReceiverSelection {
    /// Creates a method receiver selection input.
    pub const fn new(expression: BoundExpressionId, capability: ReceiverCapability) -> Self {
        Self { expression, capability, is_fixed_by_field: false }
    }

    /// Creates the input for a receiver in a field that isn't declared with `mut`. `capability` is the authority that the
    /// receiver would have in a field that is.
    pub const fn in_fixed_field(expression: BoundExpressionId, capability: ReceiverCapability) -> Self {
        let (capability, is_fixed_by_field) = match capability {
            ReceiverCapability::Mutable => (ReceiverCapability::Shared, true),
            ReceiverCapability::OwnedMutable => (ReceiverCapability::Owned, true),
            ReceiverCapability::Shared | ReceiverCapability::Owned => (capability, false),
        };

        Self { expression, capability, is_fixed_by_field }
    }

    /// Returns the receiver expression occurrence.
    pub const fn expression(self) -> BoundExpressionId {
        self.expression
    }

    /// Returns the receiver authority available to candidate selection.
    pub const fn capability(self) -> ReceiverCapability {
        self.capability
    }

    /// Returns whether the code could change the receiver if each field on the way to it was declared with `mut`.
    pub const fn is_fixed_by_field(self) -> bool {
        self.is_fixed_by_field
    }
}

/// Non-type participation state for one callable candidate.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CallableCandidateState {
    /// The candidate is visible.
    Available,
    /// The candidate exists but is not visible from the requesting context.
    Inaccessible,
    /// The candidate signature or declaration contains prior recovery.
    Recovered,
}

/// One typed implementation-selection result supplied with a candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImplementationSelectionEvidence {
    requirement: ImplementationRequirementKey,
    selection: ImplementationSelection,
}

impl ImplementationSelectionEvidence {
    /// Creates evidence for one exact implementation requirement.
    pub const fn new(requirement: ImplementationRequirementKey, selection: ImplementationSelection) -> Self {
        Self { requirement, selection }
    }

    /// Returns the exact implementation requirement.
    pub const fn requirement(&self) -> ImplementationRequirementKey {
        self.requirement
    }

    /// Returns the typed implementation-selection result.
    pub const fn selection(&self) -> &ImplementationSelection {
        &self.selection
    }
}

/// One callable target considered by exact argument and receiver applicability checking.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallableCandidate {
    key: SelectionCandidateKey,
    resolution: BoundResolvedCall,
    callable_type: TypeId,
    declaration_signature: Option<CallableSignature>,
    parameter_borrows: Option<Arc<[Option<bray_symbols::BorrowKind>]>>,
    contract: Option<Arc<CallableContractTemplate>>,
    result: TypeId,
    defaults: Arc<[(CallableParameterSymbolId, CallableParameterDefaultProviderSymbolId)]>,
    generic_substitution: Option<GenericSubstitutionId>,
    implementation_selections: Arc<[ImplementationSelectionEvidence]>,
    state: CallableCandidateState,
    arm: Option<bray_symbols::CallImplementation>,
}

impl CallableCandidate {
    /// Creates a callable candidate and its available runtime defaults.
    pub fn new(
        key: impl Into<SelectionCandidateKey>,
        resolution: BoundResolvedCall,
        signature: CallableSignature,
        defaults: impl IntoIterator<Item = (CallableParameterSymbolId, CallableParameterDefaultProviderSymbolId)>,
        state: CallableCandidateState,
    ) -> Self {
        let mut defaults = defaults.into_iter().collect::<Vec<_>>();

        let substitution = match resolution.target() {
            bray_bound_tree::BoundCallableTarget::Declaration(instance)
            | bray_bound_tree::BoundCallableTarget::TraitView { member: instance, .. } => Some(instance.substitution()),
            _ => None,
        };

        defaults.sort_unstable_by_key(|(parameter, _)| *parameter);

        Self {
            key: key.into(),
            resolution,
            callable_type: signature.callable_type(),
            result: signature.result(),
            declaration_signature: Some(signature),
            parameter_borrows: None,
            contract: None,
            defaults: defaults.into(),
            generic_substitution: substitution,
            implementation_selections: Arc::new([]),
            state,
            arm: None,
        }
    }

    /// Creates a candidate from a value whose converged type is callable.
    pub(crate) fn value(
        key: DeclaredValueTypeTerm,
        resolution: BoundResolvedCall,
        callable_type: TypeId,
        result: TypeId,
        state: CallableCandidateState,
    ) -> Self {
        Self {
            key: SelectionCandidateKey::Value(key),
            resolution,
            callable_type,
            declaration_signature: None,
            parameter_borrows: None,
            contract: None,
            result,
            defaults: Arc::new([]),
            generic_substitution: None,
            implementation_selections: Arc::new([]),
            state,
            arm: None,
        }
    }

    /// Retains the declaration semantics available for a directly selected callable member.
    pub(crate) fn with_declaration(
        mut self,
        signature: CallableSignature,
        defaults: impl IntoIterator<Item = (CallableParameterSymbolId, CallableParameterDefaultProviderSymbolId)>,
    ) -> Self {
        let substitution = match self.resolution.target() {
            bray_bound_tree::BoundCallableTarget::Declaration(instance)
            | bray_bound_tree::BoundCallableTarget::TraitView { member: instance, .. } => instance.substitution(),
            _ => unreachable!("declaration semantics require a declaration target"),
        };

        let mut defaults = defaults.into_iter().collect::<Vec<_>>();

        defaults.sort_unstable_by_key(|(parameter, _)| *parameter);

        self.declaration_signature = Some(signature);
        self.defaults = defaults.into();
        self.generic_substitution = Some(substitution);

        self
    }

    /// Creates a compile-time predicate candidate with a concrete callable surface.
    pub(crate) fn predicate(
        key: impl Into<SelectionCandidateKey>,
        resolution: BoundResolvedCall,
        callable_type: TypeId,
        result: TypeId,
        substitution: GenericSubstitutionId,
        state: CallableCandidateState,
    ) -> Self {
        Self {
            key: key.into(),
            resolution,
            callable_type,
            declaration_signature: None,
            parameter_borrows: None,
            contract: None,
            result,
            defaults: Arc::new([]),
            generic_substitution: Some(substitution),
            implementation_selections: Arc::new([]),
            state,
            arm: None,
        }
    }

    /// Preserves declared parameter borrowing before generic substitution.
    pub(crate) fn with_parameter_borrows(
        mut self,
        borrows: impl IntoIterator<Item = Option<bray_symbols::BorrowKind>>,
    ) -> Self {
        self.parameter_borrows = Some(shared_slice(borrows));

        self
    }

    pub(crate) fn parameter_borrows(&self) -> Option<&[Option<bray_symbols::BorrowKind>]> {
        self.parameter_borrows.as_deref()
    }

    pub(crate) const fn with_generic_substitution(mut self, substitution: GenericSubstitutionId) -> Self {
        self.generic_substitution = Some(substitution);

        self
    }

    /// Supplies source or imported contract clauses for a declaration candidate.
    pub(crate) fn with_contract(mut self, contract: CallableContractTemplate) -> Self {
        self.contract = Some(Arc::new(contract));

        self
    }

    /// Preserves abstract member dispatch, whose subject is what the trait's `Self` stands for in the member.
    pub(crate) fn with_trait_dispatch(
        mut self,
        values: &bray_symbols::SemanticValueStore,
        dispatch: bray_symbols::ImplementationRequirementKey,
    ) -> Self {
        self.resolution = self.resolution.with_trait_dispatch(dispatch);

        if let Some(substitution) = self.generic_substitution {
            self.generic_substitution = Some(
                values
                    .with_requirement_self(substitution, dispatch)
                    .expect("a dispatched member's substitution interns with its receiver type"),
            );
        }

        self
    }

    /// Adds typed implementation-selection results used by the callable target.
    pub fn with_implementation_selections(
        mut self,
        selections: impl IntoIterator<Item = ImplementationSelectionEvidence>,
    ) -> Self {
        let mut selections = selections.into_iter().collect::<Vec<_>>();

        if selections.is_empty() {
            return self;
        }

        let witnesses = self
            .resolution
            .implementation_witnesses()
            .iter()
            .copied()
            .chain(selections.iter().filter_map(|selection| match selection.selection() {
                ImplementationSelection::Selected(witness) => Some(*witness),
                ImplementationSelection::Deferred
                | ImplementationSelection::Unavailable
                | ImplementationSelection::Ambiguous(_) => None,
            }))
            .collect::<Vec<_>>();

        selections.extend(self.implementation_selections.iter().cloned());
        selections.sort_unstable_by_key(ImplementationSelectionEvidence::requirement);
        selections.dedup();

        self.resolution = self.resolution.clone().with_implementation_witnesses(witnesses);

        self.implementation_selections = selections.into();

        self
    }

    /// Makes this the candidate of one of several implementations that provide the called member.
    pub(crate) fn of_arm(mut self, arm: &bray_bound_tree::MemberArm) -> Self {
        // Implementations that take the body from the trait share its declaration.
        self.key = arm.key.clone().into();
        self.arm = arm.member.implementation();

        self
    }

    /// Returns the implementation that this candidate belongs to when several provide the called member.
    pub(in crate::typing::selection) const fn arm(&self) -> Option<bray_symbols::CallImplementation> {
        self.arm
    }

    /// Returns the stable semantic key used for deterministic ordering.
    pub const fn key(&self) -> &SelectionCandidateKey {
        &self.key
    }

    /// Returns the selected target and result this candidate would commit.
    pub const fn resolution(&self) -> &BoundResolvedCall {
        &self.resolution
    }

    /// Returns the canonical callable type.
    pub const fn callable_type(&self) -> TypeId {
        self.callable_type
    }

    /// Returns the declaration signature when the candidate names a declaration.
    pub(crate) const fn declaration_signature(&self) -> Option<&CallableSignature> {
        self.declaration_signature.as_ref()
    }

    pub(crate) fn contract(&self) -> Option<&CallableContractTemplate> {
        match &self.contract {
            Some(contract) => Some(contract.as_ref()),
            None => None,
        }
    }

    /// Returns the callable's checked result type before asynchronous wrapping.
    pub const fn result(&self) -> TypeId {
        self.result
    }

    /// Returns available parameter defaults in parameter-ID order.
    pub fn defaults(&self) -> &[(CallableParameterSymbolId, CallableParameterDefaultProviderSymbolId)] {
        &self.defaults
    }

    /// Returns this candidate's non-type participation state.
    pub const fn state(&self) -> CallableCandidateState {
        self.state
    }

    pub(crate) const fn generic_substitution(&self) -> Option<GenericSubstitutionId> {
        self.generic_substitution
    }

    pub(in crate::typing::selection) fn implementation_selections(&self) -> &[ImplementationSelectionEvidence] {
        &self.implementation_selections
    }

    /// Returns the candidates in the order that selection needs.
    pub(crate) fn in_canonical_order(candidates: impl IntoIterator<Item = Self>) -> Vec<Self> {
        let mut candidates = candidates.into_iter().collect::<Vec<_>>();

        // Two applications of one trait share the declaration of the member. They keep the order of their constraints.
        candidates.sort_by(|left, right| left.key().cmp(right.key()));

        candidates
    }
}

/// Inputs for selecting one exact callable and normalizing its argument mapping.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CallableSelectionRequest<'call> {
    pub(crate) expression: BoundExpressionId,
    pub(crate) call: &'call BoundCallExpression,
    /// The exact selected member when the callee is a member access.
    pub(crate) callee_member: Option<&'call MemberTarget>,
    pub(crate) receiver: Option<ReceiverSelection>,
    /// The values of the arguments that can become the trait view that a parameter names, each with that view.
    pub(crate) formed_views: BTreeSet<(BoundExpressionId, TypeId)>,
    /// Whether an argument that has no type by now never gets one.
    pub(crate) is_final: bool,
}
