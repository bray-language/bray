use bray_codegen::{CodegenImplementationWitness, CodegenInstanceKey, CodegenSpecialization};
use bray_ir::{MirGeneratedLifecycleRole, MirHelperReference, MirTargetContract, MirUnitKey};
use bray_symbols::{CallableInstanceData, GenericSubstitutionId, ImplementationInstanceId, StaticInstanceKey};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::compilation::product) struct ConcreteCodegenInstance {
    key: CodegenInstanceKey,
    callable: Option<CallableInstanceData>,
    anonymous_callable_type: Option<bray_symbols::TypeId>,
    static_initializer: Option<StaticInstanceKey>,
    lifecycle: Option<MirHelperReference>,
    substitution: Option<GenericSubstitutionId>,
    contextual_self_witness: Option<ImplementationInstanceId>,
}

/// The implementation that gives the code of a trait its `Self`, with its identity.
pub(super) type ContextualSelfWitness = (CodegenImplementationWitness, ImplementationInstanceId);

impl ConcreteCodegenInstance {
    pub(super) fn callable(
        template: MirUnitKey,
        callable: CallableInstanceData,
        specialization: CodegenSpecialization,
        contextual_self: Option<ContextualSelfWitness>,
        target: MirTargetContract,
    ) -> Self {
        Self {
            callable: Some(callable),
            ..Self::specialized_helper(template, callable.substitution(), specialization, contextual_self, target)
        }
    }

    pub(in crate::compilation::product) fn generated(key: CodegenInstanceKey) -> Self {
        Self {
            key,
            callable: None,
            anonymous_callable_type: None,
            static_initializer: None,
            lifecycle: None,
            substitution: None,
            contextual_self_witness: None,
        }
    }

    pub(in crate::compilation::product) fn anonymous_callable(
        owner: &Self,
        reference: &bray_ir::MirAnonymousCallableReference,
        callable_type: bray_symbols::TypeId,
    ) -> Self {
        let template = match reference {
            // The nested instance owns the source key beyond the parent MIR operation borrow.
            bray_ir::MirAnonymousCallableReference::Bound(key) => MirUnitKey::Bound(key.clone()),
            bray_ir::MirAnonymousCallableReference::Imported(key) => MirUnitKey::ImportedExecutable(*key),
        };

        // The nested instance shares its parent's immutable specialization context.
        Self {
            key: Self::inherited_key(owner, template, owner.key.specialization().clone()),
            callable: None,
            anonymous_callable_type: Some(callable_type),
            static_initializer: None,
            lifecycle: None,
            substitution: owner.substitution,
            contextual_self_witness: owner.contextual_self_witness,
        }
    }

    pub(in crate::compilation::product) fn inherited_helper(owner: &Self, template: MirUnitKey) -> Self {
        Self {
            key: Self::inherited_key(owner, template, owner.key.specialization().clone()),
            callable: None,
            anonymous_callable_type: None,
            static_initializer: None,
            lifecycle: None,
            substitution: owner.substitution,
            contextual_self_witness: owner.contextual_self_witness,
        }
    }

    /// Creates a helper whose reference is already fully instantiated.
    pub(in crate::compilation::product) fn closed_helper(owner: &Self, template: MirUnitKey) -> Self {
        Self {
            contextual_self_witness: owner.contextual_self_witness,
            ..Self::generated(Self::inherited_key(owner, template, CodegenSpecialization::NonGeneric))
        }
    }

    pub(in crate::compilation::product) fn static_initializer(
        template: MirUnitKey,
        instance: StaticInstanceKey,
        specialization: CodegenSpecialization,
        target: MirTargetContract,
    ) -> Self {
        let substitution = instance.substitution();

        Self {
            key: CodegenInstanceKey::new(template, specialization, target),
            callable: None,
            anonymous_callable_type: None,
            static_initializer: Some(instance),
            lifecycle: None,
            substitution: Some(substitution),
            contextual_self_witness: None,
        }
    }

    pub(in crate::compilation::product) fn specialized_helper(
        template: MirUnitKey,
        substitution: GenericSubstitutionId,
        specialization: CodegenSpecialization,
        contextual_self: Option<ContextualSelfWitness>,
        target: MirTargetContract,
    ) -> Self {
        let (identity, contextual_self_witness) = contextual_self.unzip();

        Self {
            key: CodegenInstanceKey::new(template, specialization, target).with_contextual_self_witness(identity),
            callable: None,
            anonymous_callable_type: None,
            static_initializer: None,
            lifecycle: None,
            substitution: Some(substitution),
            contextual_self_witness,
        }
    }

    pub(in crate::compilation::product) fn try_generated_lifecycle(
        key: CodegenInstanceKey,
        reference: MirHelperReference,
    ) -> Option<Self> {
        let MirUnitKey::GeneratedLifecycle(template) = key.template() else {
            return None;
        };

        if Some(template.role()) != MirGeneratedLifecycleRole::from_reference(&reference) {
            return None;
        }

        Some(Self {
            key,
            callable: None,
            anonymous_callable_type: None,
            static_initializer: None,
            lifecycle: Some(reference),
            substitution: None,
            contextual_self_witness: None,
        })
    }

    pub(in crate::compilation::product) const fn key(&self) -> &CodegenInstanceKey {
        &self.key
    }

    /// Selects the definition that calls enter through a trait.
    pub(in crate::compilation::product) fn with_entry_checks(self) -> Self {
        Self { key: self.key.with_entry_checks(), ..self }
    }

    /// Selects the ordinary function that runs the body of an async function which never suspends, or the async function.
    pub(in crate::compilation::product) fn with_direct_completion(self, completes_directly: bool) -> Self {
        Self {
            key: self.key.with_direct_completion(completes_directly),
            ..self
        }
    }

    pub(in crate::compilation::product) fn callable_instance(&self) -> Option<CallableInstanceData> {
        self.callable
    }

    pub(in crate::compilation::product) const fn anonymous_callable_type(&self) -> Option<bray_symbols::TypeId> {
        self.anonymous_callable_type
    }

    pub(in crate::compilation::product) fn static_declaration(&self) -> Option<bray_symbols::StaticSymbolId> {
        self.static_initializer
            .as_ref()
            .map(|instance| instance.template().declaration())
    }

    pub(in crate::compilation::product) fn static_instance(&self) -> Option<&StaticInstanceKey> {
        self.static_initializer.as_ref()
    }

    pub(in crate::compilation::product) fn substitution(&self) -> Option<GenericSubstitutionId> {
        self.substitution
    }

    pub(in crate::compilation::product) const fn generated_lifecycle_reference(&self) -> Option<&MirHelperReference> {
        self.lifecycle.as_ref()
    }

    /// Returns whether a concrete helper of this instance ends the box that a box of a trait view hides. Only the
    /// destruction and the storage release of such a box run on their own subject, and the box says at run time which
    /// code that is.
    pub(in crate::compilation::product) fn ends_hidden_box(
        &self,
        helper: &MirHelperReference,
        values: &bray_symbols::SemanticValueStore,
    ) -> bool {
        self.lifecycle.as_ref() == Some(helper) && helper.lifecycle_type().is_some_and(|ty| values.is_owned_view(ty))
    }

    pub(in crate::compilation::product) const fn contextual_self_witness(&self) -> Option<ImplementationInstanceId> {
        self.contextual_self_witness
    }

    fn inherited_key(owner: &Self, template: MirUnitKey, specialization: CodegenSpecialization) -> CodegenInstanceKey {
        CodegenInstanceKey::new(template, specialization, owner.key.target().clone())
            .with_contextual_self_witness(owner.key.contextual_self_witness().cloned())
    }
}
