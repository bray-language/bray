use std::collections::{BTreeMap, BTreeSet};

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_symbols::{
    ConstraintReference, GenericOwnerId, GenericSubstitutionData, GenericSubstitutionId, ImplementationCoherenceQuery,
    ImplementationInstanceId, ImplementationRequirementKey, ImplementationSymbolId, SatisfiedConstraint,
    SelfTypeContext, SemanticValueStore, SymbolQueryRequest, TraitApplicationId, TypeId,
};

use super::super::super::binder::{CompilationBindingContext, binding_query_error};
use super::super::super::implementation::implementation_instance_requirement;
use super::super::super::substitution::open_named_type;
use super::super::specialization::ConcreteCodegenInstance;
use crate::compilation::{
    CodegenPreparationError, Compilation, ProductDataKind, ProductQueryContext, ProductQueryFailure,
};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    pub(in crate::compilation::product) fn concrete_mir_callables(
        &self,
        instance: &ConcreteCodegenInstance,
        unit: &bray_ir::MirUnit,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<bray_ir::MirCallableReference, bray_ir::MirCallableReference>, CodegenPreparationError> {
        let values = self.semantic_value_store()?;
        let contextual_self = self.codegen_instance_contextual_self(instance, cancellation)?;
        let mut callables = BTreeMap::new();

        for demand in bray_codegen::demanded_callable_instances_for_mir(unit) {
            let reference = demand.reference();

            let callable =
                substitute_callable_instance(values, reference.instance(), instance.substitution(), contextual_self)?;

            let concrete = bray_ir::MirCallableReference::new(callable, reference.abi());

            if concrete != reference {
                callables.insert(reference, concrete);
            }
        }

        Ok(callables)
    }

    /// Returns the substitution that gives `Self` its meaning in the code of an instance. In the code of a trait it also
    /// has what satisfies the conditions about `Self`, because the package that names a type with `Self` states them.
    pub(in crate::compilation::product) fn codegen_instance_contextual_self(
        &self,
        instance: &ConcreteCodegenInstance,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, CodegenPreparationError> {
        let binding_context = &self.binding_context(cancellation)?;
        let values = binding_context.semantic_values();

        let declaration = match (instance.callable_instance(), instance.substitution()) {
            (Some(callable), _) => Some(callable.definition().symbol()),
            (None, Some(substitution)) => Some(values.generic_substitution_data(substitution).owner().symbol()),
            (None, None) => None,
        };

        let context = match declaration {
            Some(declaration) => match SelfTypeContext::try_new(declaration) {
                Some(context) => Some(context),
                None => binding_context
                    .enclosing_self_type_context(declaration)
                    .map_err(binding_query_error)?,
            },
            None => None,
        };

        if let Some(witness) = instance.contextual_self_witness() {
            let requirement = implementation_instance_requirement(binding_context, witness)?;

            let implemented =
                SelfTypeContext::Trait(values.trait_application_data(requirement.trait_application()).definition());

            assert!(
                instance.callable_instance().is_none() || context == Some(implemented),
                "a trait's own body runs for an implementation of that trait: {:?}",
                instance.key()
            );

            // A condition that a refinement restates speaks of the refinement's `Self`.
            let context = context
                .filter(|context| matches!(context, SelfTypeContext::Trait(_)))
                .unwrap_or(implemented);

            return self
                .codegen_trait_self(
                    context,
                    requirement,
                    instance.substitution(),
                    instance.implementation_witnesses(),
                    cancellation,
                )
                .map(Some);
        }

        let Some(context) = context else {
            return Ok(None);
        };

        let subject = match context {
            SelfTypeContext::NamedType(definition) => open_named_type(binding_context, definition)?,
            SelfTypeContext::Implementation(implementation) => implementation_subject(binding_context, implementation)?,
            SelfTypeContext::Trait(_) => {
                return Err(ProductQueryFailure::missing(
                    ProductQueryContext::Instance(instance.key().clone()),
                    ProductDataKind::ContextualSelfWitness,
                )
                .into());
            }
        };

        let subject = match instance.substitution() {
            Some(substitution) => values
                .substitute_type(subject, substitution)
                .map_err(FactQueryError::SemanticValueStore)?,
            None => subject,
        };

        contextual_self_substitution(values, context, subject, []).map(Some)
    }

    /// Returns the substitution that replaces the `Self` of a trait by the type that implements it. `implemented` is what
    /// the implementation is for, `member` has the generic arguments of the trait and of the member that is used, and
    /// `available` has the implementations that the code of the member knows.
    pub(in crate::compilation::product) fn codegen_trait_self(
        &self,
        context: SelfTypeContext,
        implemented: ImplementationRequirementKey,
        member: Option<GenericSubstitutionId>,
        available: &[ImplementationInstanceId],
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, CodegenPreparationError> {
        let values = self.semantic_value_store()?;
        let subject = implemented.subject();
        let application = values.trait_application_data(implemented.trait_application());

        // The implementation already says what satisfies the conditions about the parameters of its trait.
        let mut choices = values
            .generic_substitution_data(application.substitution())
            .choices()
            .iter()
            .filter(|choice| choice.constraint().declaration() == contextual_owner(context))
            .cloned()
            .collect::<Vec<_>>();

        let mut contextual_self = contextual_self_substitution(values, context, subject, choices.iter().cloned())?;

        // A type that names `Self` in the trait can need the implementation of the trait itself. The implementation knows
        // everything about its trait, also what the conditions on the parameters take.
        let mut pending = Vec::from_iter(self.trait_self_constraint(contextual_owner(context), cancellation)?);
        let is_of_context = context == SelfTypeContext::Trait(application.definition());

        if is_of_context {
            pending.iter_mut().for_each(|(_, required)| *required = implemented);
        }

        if let Some(member) = member {
            for (_, required) in pending.iter_mut().filter(|_| !is_of_context) {
                let application = values
                    .substitute_trait_application(required.trait_application(), member)
                    .map_err(FactQueryError::SemanticValueStore)?;

                *required = ImplementationRequirementKey::new(required.subject(), application);
            }

            let declarations = BTreeSet::from([
                contextual_owner(context),
                values.generic_substitution_data(member).owner(),
            ]);

            for declaration in declarations {
                for requirement in self.constraint_requirements(declaration, member, cancellation)?.value() {
                    if declaration == contextual_owner(context)
                        || self.is_about_trait_self(requirement.constraint, cancellation)?
                    {
                        pending.push((
                            ConstraintReference::new(declaration, requirement.position),
                            requirement.required,
                        ));
                    }
                }
            }
        }

        pending.retain(|(constraint, _)| choices.iter().all(|choice| choice.constraint() != constraint));

        // A condition can name a type that another condition is about, so a new choice can complete the others.
        loop {
            let known = choices.len();

            for (constraint, required) in std::mem::take(&mut pending) {
                let replaced = ImplementationRequirementKey::new(
                    substitute_contextual_self(values, required.subject(), Some(contextual_self))?,
                    substitute_contextual_self_in_application(
                        values,
                        required.trait_application(),
                        Some(contextual_self),
                    )?,
                );

                let replaced = self.normalize_codegen_requirement(available, replaced, cancellation)?;
                let replaced = self.realize_codegen_requirement(replaced)?;

                let Some(witness) =
                    self.concrete_codegen_matching_witness(available.iter().copied(), replaced, cancellation)?
                else {
                    pending.push((constraint, required));

                    continue;
                };

                if let Some(choice) = self.codegen_witness_choice(witness, available, cancellation)? {
                    choices.push(SatisfiedConstraint::new(constraint, choice));

                    contextual_self = contextual_self_substitution(values, context, subject, choices.iter().cloned())?;
                }
            }

            if choices.len() == known {
                break;
            }
        }

        Ok(contextual_self)
    }
}

fn contextual_owner(context: SelfTypeContext) -> GenericOwnerId {
    GenericOwnerId::try_new(context.symbol()).expect("what has a `Self` is a generic declaration")
}

fn contextual_self_substitution(
    values: &SemanticValueStore,
    context: SelfTypeContext,
    subject: TypeId,
    choices: impl IntoIterator<Item = SatisfiedConstraint>,
) -> Result<GenericSubstitutionId, CodegenPreparationError> {
    let substitution = GenericSubstitutionData::try_new(contextual_owner(context), [], [])
        .expect("no arguments fit no parameters")
        .with_contextual_self(context, subject)
        .with_choices(choices);

    values
        .intern_generic_substitution(substitution)
        .map_err(|error| FactQueryError::SemanticValueStore(error).into())
}

pub(in crate::compilation::product) fn substitute_contextual_self(
    values: &SemanticValueStore,
    ty: TypeId,
    contextual_self: Option<GenericSubstitutionId>,
) -> Result<TypeId, FactQueryError> {
    let Some(contextual_self) = contextual_self else {
        return Ok(ty);
    };

    values
        .substitute_type(ty, contextual_self)
        .map_err(FactQueryError::SemanticValueStore)
}

pub(in crate::compilation::product) fn substitute_contextual_self_in_application(
    values: &SemanticValueStore,
    application: TraitApplicationId,
    contextual_self: Option<GenericSubstitutionId>,
) -> Result<TraitApplicationId, FactQueryError> {
    let Some(contextual_self) = contextual_self else {
        return Ok(application);
    };

    values
        .substitute_trait_application(application, contextual_self)
        .map_err(FactQueryError::SemanticValueStore)
}

pub(in crate::compilation::product) fn substitute_contextual_self_in_substitution(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
    contextual_self: Option<GenericSubstitutionId>,
) -> Result<GenericSubstitutionId, FactQueryError> {
    let Some(contextual_self) = contextual_self else {
        return Ok(substitution);
    };

    values
        .substitute_generic_substitution(substitution, contextual_self)
        .map_err(FactQueryError::SemanticValueStore)
}

pub(in crate::compilation::product) fn substitute_callable_instance(
    values: &SemanticValueStore,
    callable: bray_symbols::CallableInstanceData,
    owner_substitution: Option<GenericSubstitutionId>,
    contextual_self: Option<GenericSubstitutionId>,
) -> Result<bray_symbols::CallableInstanceData, FactQueryError> {
    let substitution = match owner_substitution {
        Some(owner) => values
            .substitute_generic_substitution(callable.substitution(), owner)
            .map_err(FactQueryError::SemanticValueStore)?,
        None => callable.substitution(),
    };

    let substitution = substitute_contextual_self_in_substitution(values, substitution, contextual_self)?;

    Ok(bray_symbols::CallableInstanceData::new(callable.definition(), substitution))
}

pub(super) fn implementation_subject(
    binding_context: &CompilationBindingContext<'_>,
    implementation: ImplementationSymbolId,
) -> Result<TypeId, FactQueryError> {
    binding_context
        .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
        .map(|coherence| coherence.value().subject())
        .map_err(binding_query_error)
}

#[cfg(test)]
mod tests {
    use bray_symbols::{
        ImplementationSymbolId, InherentImplementationSymbolId, SelfTypeContext, SemanticValueStore, SymbolId, TypeData,
    };

    use super::{contextual_self_substitution, substitute_contextual_self};

    #[test]
    fn codegen_contextual_self_substitution_reaches_nested_type_forms() {
        let values = SemanticValueStore::try_new()
            .unwrap_or_else(|error| panic!("test semantic values must initialize: {error:?}"));

        let implementation =
            ImplementationSymbolId::Inherent(InherentImplementationSymbolId::from_symbol_id(SymbolId::new(1)));

        let context = SelfTypeContext::Implementation(implementation);

        let contextual = values
            .intern_type(TypeData::ContextualSelf(context))
            .unwrap_or_else(|error| panic!("test contextual type must intern: {error:?}"));

        let nested = values
            .intern_type(TypeData::Nullable(contextual))
            .unwrap_or_else(|error| panic!("test nested type must intern: {error:?}"));

        let replacement = values
            .intern_type(TypeData::tuple([]))
            .unwrap_or_else(|error| panic!("test replacement type must intern: {error:?}"));

        let contextual_self = contextual_self_substitution(&values, context, replacement, [])
            .unwrap_or_else(|error| panic!("test contextual substitution must intern: {error:?}"));

        let substituted = substitute_contextual_self(&values, nested, Some(contextual_self))
            .unwrap_or_else(|error| panic!("test contextual type must substitute: {error:?}"));

        let data = values.type_data(substituted);

        assert_eq!(data, &TypeData::Nullable(replacement));
    }
}
