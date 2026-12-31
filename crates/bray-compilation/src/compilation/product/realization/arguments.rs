use bray_symbols::{
    CallableInstanceData, ConstantTermId, GenericSubstitutionId, IdMap, ImplementationInstanceId,
    ImplementationRequirementKey, PredicateInstanceData, SemanticReference, SemanticValue, SemanticValueStore,
    SemanticValueStoreError, TypeId,
};

use super::super::specialization::ConcreteCodegenInstance;
use crate::compilation::implementation::StatingMap;
use crate::compilation::{CodegenPreparationError, Compilation};
use crate::fact::{CancellationToken, FactQueryError};

/// What a concrete instance puts in place of the generic parameters and the `Self` of its declaration. What satisfies a
/// requirement is chosen before that, because the arguments alone don't tell which constraint a requirement comes from.
pub(in crate::compilation::product) struct InstanceArguments<'a> {
    compilation: &'a Compilation,
    values: &'a SemanticValueStore,
    stating: Option<StatingMap<'a>>,
    substitution: Option<GenericSubstitutionId>,
    instance: Option<&'a ConcreteCodegenInstance>,
    /// What gives `Self` its meaning, once a value names it. Most values don't.
    contextual_self: Option<Option<GenericSubstitutionId>>,
    cancellation: &'a CancellationToken,
}

impl Compilation {
    pub(in crate::compilation::product) fn instance_arguments<'a>(
        &'a self,
        instance: &'a ConcreteCodegenInstance,
        cancellation: &'a CancellationToken,
    ) -> Result<InstanceArguments<'a>, FactQueryError> {
        self.arguments_with(instance.substitution(), Some(instance), cancellation)
    }

    /// Returns what a member of a declaration gets in place of the generic parameters and the `Self` of the declaration.
    pub(in crate::compilation::product) fn member_arguments<'a>(
        &'a self,
        substitution: GenericSubstitutionId,
        cancellation: &'a CancellationToken,
    ) -> Result<InstanceArguments<'a>, FactQueryError> {
        self.arguments_with(Some(substitution), None, cancellation)
    }

    fn arguments_with<'a>(
        &'a self,
        substitution: Option<GenericSubstitutionId>,
        instance: Option<&'a ConcreteCodegenInstance>,
        cancellation: &'a CancellationToken,
    ) -> Result<InstanceArguments<'a>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let stating = match substitution {
            Some(substitution) => {
                self.stating_map(values.generic_substitution_data(substitution).owner().symbol(), cancellation)?
            }
            None => None,
        };

        Ok(InstanceArguments {
            compilation: self,
            values,
            stating,
            substitution,
            instance,
            contextual_self: None,
            cancellation,
        })
    }
}

impl<'a> InstanceArguments<'a> {
    pub(in crate::compilation::product) fn ty(&mut self, ty: TypeId) -> Result<TypeId, CodegenPreparationError> {
        self.replaced(ty, SemanticReference::Type, StatingMap::ty, SemanticValueStore::substitute_type)
    }

    pub(in crate::compilation::product) fn constant_term(
        &mut self,
        term: ConstantTermId,
    ) -> Result<ConstantTermId, CodegenPreparationError> {
        self.replaced(
            term,
            SemanticReference::ConstantTerm,
            StatingMap::constant_term,
            SemanticValueStore::substitute_constant_term,
        )
    }

    pub(in crate::compilation::product) fn substitution(
        &mut self,
        substitution: GenericSubstitutionId,
    ) -> Result<GenericSubstitutionId, CodegenPreparationError> {
        self.replaced(
            substitution,
            SemanticReference::Substitution,
            StatingMap::substitution,
            SemanticValueStore::substitute_generic_substitution,
        )
    }

    pub(in crate::compilation::product) fn implementation(
        &mut self,
        implementation: ImplementationInstanceId,
    ) -> Result<ImplementationInstanceId, CodegenPreparationError> {
        self.replaced(
            implementation,
            SemanticReference::ImplementationInstance,
            StatingMap::implementation_instance,
            SemanticValueStore::substitute_implementation_instance,
        )
    }

    pub(in crate::compilation::product) fn requirement(
        &mut self,
        requirement: ImplementationRequirementKey,
    ) -> Result<ImplementationRequirementKey, CodegenPreparationError> {
        self.replaced(
            requirement,
            SemanticReference::ImplementationRequirement,
            StatingMap::implementation_requirement,
            |values, requirement, substitution| {
                Ok(ImplementationRequirementKey::new(
                    values.substitute_type(requirement.subject(), substitution)?,
                    values.substitute_trait_application(requirement.trait_application(), substitution)?,
                ))
            },
        )
    }

    pub(in crate::compilation::product) fn callable(
        &mut self,
        callable: CallableInstanceData,
    ) -> Result<CallableInstanceData, CodegenPreparationError> {
        let substitution = self.substitution(callable.substitution())?;

        Ok(CallableInstanceData::new(callable.definition(), substitution))
    }

    /// Returns a trait's own declaration of a member that `requirement` provides.
    pub(in crate::compilation::product) fn member(
        &mut self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
    ) -> Result<GenericSubstitutionId, CodegenPreparationError> {
        let values = self.values;

        self.replaced(
            member,
            |member| used_member(values, member, Some(requirement)),
            |stating, member| stating.member(*member, requirement),
            SemanticValueStore::substitute_generic_substitution,
        )
    }

    pub(in crate::compilation::product) fn predicate(
        &mut self,
        predicate: PredicateInstanceData,
    ) -> Result<PredicateInstanceData, CodegenPreparationError> {
        let values = self.values;

        self.replaced(
            predicate,
            |predicate| used_member(values, predicate.substitution(), predicate.requirement()),
            |stating, predicate| predicate.map_ids(stating),
            |values, predicate, substitution| values.substitute_value(&predicate, substitution),
        )
    }

    fn replaced<T: Copy>(
        &mut self,
        value: T,
        reference: impl Fn(T) -> SemanticReference,
        state: impl FnOnce(&mut StatingMap<'a>, &T) -> Result<T, FactQueryError>,
        substitute: impl Fn(&SemanticValueStore, T, GenericSubstitutionId) -> Result<T, SemanticValueStoreError>,
    ) -> Result<T, CodegenPreparationError> {
        if !self.values.is_generic(reference(value)) {
            return Ok(value);
        }

        let mut value = match &mut self.stating {
            Some(stating) => state(stating, &value)?,
            None => value,
        };

        if let Some(substitution) = self.substitution {
            value = substitute(self.values, value, substitution).map_err(FactQueryError::SemanticValueStore)?;
        }

        if self.values.is_generic(reference(value))
            && let Some(contextual_self) = self.contextual_self()?
        {
            value = substitute(self.values, value, contextual_self).map_err(FactQueryError::SemanticValueStore)?;
        }

        Ok(value)
    }

    fn contextual_self(&mut self) -> Result<Option<GenericSubstitutionId>, CodegenPreparationError> {
        if let Some(contextual_self) = self.contextual_self {
            return Ok(contextual_self);
        }

        let contextual_self = match (self.instance, self.substitution) {
            (Some(instance), _) => self.compilation.codegen_instance_contextual_self(instance, self.cancellation)?,
            (None, Some(substitution)) => {
                let owner = self.values.generic_substitution_data(substitution).owner();

                self.compilation
                    .declared_contextual_self(owner.symbol(), Some(substitution), self.cancellation)?
            }
            (None, None) => None,
        };

        self.contextual_self = Some(contextual_self);

        Ok(contextual_self)
    }
}

/// Returns what decides whether the use of a member is open. A member without arguments can still belong to something open.
fn used_member(
    values: &SemanticValueStore,
    member: GenericSubstitutionId,
    requirement: Option<ImplementationRequirementKey>,
) -> SemanticReference {
    requirement
        .map(SemanticReference::ImplementationRequirement)
        .filter(|requirement| values.is_generic(requirement.clone()))
        .unwrap_or(SemanticReference::Substitution(member))
}
