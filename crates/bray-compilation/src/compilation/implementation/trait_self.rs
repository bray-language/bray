//! What the `Self` of a trait stands for, with what satisfies the constraints of the trait.

use bray_binder::SymbolQueryProvider;
use bray_bound_tree::BoundUnitKey;
use bray_symbols::{
    AnySymbolId, ConstraintChoice, ConstraintReference, ConstraintSubject, GenericOwnerId, GenericSubstitutionData,
    GenericSubstitutionId, IdMap, ImplementationCoherenceQuery, ImplementationInstanceId, ImplementationRequirementKey,
    ImplementationSymbolId, SatisfiedConstraint, SelfTypeContext, SymbolQueryRequest, TraitSymbolId, TypeData,
};

use super::{implementation_instance_requirement, own_implementation_instance};
use crate::compilation::Compilation;
use crate::compilation::binder::{binding_query_error, imported_implementation, visible_generic_parameters};
use crate::compilation::generic_constraint::has_constraints_of;
use crate::compilation::substitution::identity_substitution;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns what `Self` stands for in a declaration that belongs to an implementation or to the trait that it is for.
    pub(in crate::compilation) fn implementation_self(
        &self,
        declaration: AnySymbolId,
        implementation: ImplementationInstanceId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, FactQueryError> {
        let binding = self.binding_context(cancellation)?;

        let context = binding.enclosing_self_type_context(declaration).map_err(binding_query_error)?;

        let Some(context) = context else {
            return Ok(None);
        };

        if matches!(context, SelfTypeContext::Trait(_)) {
            return self.trait_self(Some(context), implementation, cancellation).map(Some);
        }

        let requirement = implementation_instance_requirement(&binding, implementation)?;

        let substitution = GenericSubstitutionData::try_new(contextual_owner(context), [], [])
            .expect("no arguments fit no parameters")
            .with_contextual_self(context, requirement.subject());

        self.semantic_value_store()?
            .intern_generic_substitution(substitution)
            .map(Some)
            .map_err(FactQueryError::SemanticValueStore)
    }

    /// Returns what the `Self` of a trait stands for in the code that an implementation takes from it. `context` is the
    /// trait or a refinement of it.
    pub(in crate::compilation) fn trait_self(
        &self,
        context: Option<SelfTypeContext>,
        implementation: ImplementationInstanceId,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;

        let trait_self = self.state.codegen_selections.trait_self(implementation, || {
            let data = values.implementation_instance_data(implementation);

            let open = self
                .implemented_trait_self(data.definition(), cancellation)?
                .expect("the code of a trait runs for the implementation of a trait");

            values
                .substitute_generic_substitution(open, data.substitution())
                .map_err(FactQueryError::SemanticValueStore)
        })?;

        let data = values.generic_substitution_data(trait_self);

        let (implemented, subject) = data.contextual_self().expect("the implementation of a trait has a `Self`");

        let Some(refinement @ SelfTypeContext::Trait(_)) = context.filter(|context| *context != implemented) else {
            return Ok(trait_self);
        };

        // The conditions that a refinement restates speak of the refinement's `Self`, which implements the same trait.
        let owner = contextual_owner(refinement);

        let itself = data
            .choice(&ConstraintReference::of_trait_self(data.owner()))
            .map(|choice| SatisfiedConstraint::new(ConstraintReference::of_trait_self(owner), choice.clone()));

        let substitution = GenericSubstitutionData::try_new(owner, [], [])
            .expect("no arguments fit no parameters")
            .with_contextual_self(refinement, subject)
            .with_choices(data.choices().iter().cloned().chain(itself));

        values
            .intern_generic_substitution(substitution)
            .map_err(FactQueryError::SemanticValueStore)
    }

    /// Returns the `Self` of a trait as it stands for itself, for a unit that waits for an implementation. A
    /// part of the trait's own constraints can't rely on them.
    pub(in crate::compilation) fn open_trait_self(
        &self,
        definition: TraitSymbolId,
        unit: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = SelfTypeContext::Trait(definition);
        let owner = contextual_owner(context);

        let itself = values
            .intern_type(TypeData::ContextualSelf(context))
            .map_err(FactQueryError::SemanticValueStore)?;

        let substitution = GenericSubstitutionData::try_new(owner, [], [])
            .expect("no arguments fit no parameters")
            .with_contextual_self(context, itself);

        let mut choices = vec![satisfied_by_itself(
            ConstraintReference::of_trait_self(owner),
            context,
        )];

        if has_constraints_of(&self.binding_context(cancellation)?, unit, owner)? {
            let identity = self.identity_of(owner, cancellation)?;
            let requirements = self.constraint_requirements(owner, identity, cancellation)?;

            choices.extend(requirements.value().iter().map(|requirement| {
                satisfied_by_itself(ConstraintReference::new(owner, requirement.position), context)
            }));
        }

        values
            .intern_generic_substitution(substitution.with_choices(choices))
            .map_err(FactQueryError::SemanticValueStore)
    }

    /// Returns the generic arguments with which a declaration names itself. A trait's member that has constraints about
    /// `Self` leaves them to what satisfies them where it is used. `unit` is where it does so, and a part of the
    /// declaration's own constraints can't rely on them.
    pub(in crate::compilation) fn own_arguments(
        &self,
        owner: GenericOwnerId,
        unit: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let symbols = self.symbol_graph()?;
        let identity = identity_substitution(values, owner, &visible_generic_parameters(symbols, owner.symbol()))?;

        let Some(context @ SelfTypeContext::Trait(_)) = symbols.enclosing_self_type_context(owner.symbol()) else {
            return Ok(identity);
        };

        if !has_constraints_of(&self.binding_context(cancellation)?, unit, owner)? {
            return Ok(identity);
        }

        let mut choices = Vec::new();

        for requirement in self.constraint_requirements(owner, identity, cancellation)?.value() {
            if self.is_about_trait_self(requirement.constraint, cancellation)? {
                choices.push(satisfied_by_itself(
                    ConstraintReference::new(owner, requirement.position),
                    context,
                ));
            }
        }

        if choices.is_empty() {
            return Ok(identity);
        }

        // The arguments are shared.
        let substitution = values.generic_substitution_data(identity).clone().with_choices(choices);

        values
            .intern_generic_substitution(substitution)
            .map_err(FactQueryError::SemanticValueStore)
    }

    /// Returns what the `Self` of a trait stands for in an implementation, in terms of the implementation's own generic
    /// parameters, with what satisfies the constraints of the trait. The package that declares the implementation proves
    /// them, so code that uses the trait doesn't have to know them.
    pub(in crate::compilation) fn implemented_trait_self(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        let imported = context
            .imported_semantic_address(implementation.into_any())
            .map_err(binding_query_error)?;

        if let Some(address) = imported {
            let imported = imported_implementation(&context, address).map_err(binding_query_error)?;

            if let Some(trait_self) = imported.value().trait_self() {
                return Ok(Some(trait_self));
            }
        }

        let header = context
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
            .map_err(binding_query_error)?;

        let Some(application) = header.value().trait_application() else {
            return Ok(None);
        };

        let values = self.semantic_value_store()?;
        let application = values.trait_application_data(application);
        let definition = application.definition();
        let declaration = GenericOwnerId::try_new(definition.into()).expect("a trait is a generic declaration");
        let itself = own_implementation_instance(&context, implementation)?;

        let trait_self = GenericSubstitutionData::try_new(declaration, [], [])
            .expect("no arguments fit no parameters")
            .with_contextual_self(SelfTypeContext::Trait(definition), header.value().subject());

        let mut choices = self
            .implementation_choice(itself, None, cancellation)?
            .map(|choice| SatisfiedConstraint::new(ConstraintReference::of_trait_self(declaration), choice))
            .into_iter()
            .collect::<Vec<_>>();

        // A constraint of the trait can name a type member, which the implementation gives a type.
        let known = values
            .intern_generic_substitution(trait_self.clone().with_choices(choices.iter().cloned()))
            .map_err(FactQueryError::SemanticValueStore)?;

        // The interface of another package states what satisfies the constraints of the trait if it has any.
        if imported.is_some() {
            return Ok(Some(known));
        }

        let checker = self.checker_context(cancellation)?;
        let mut normalizer = bray_checker::TypeNormalizer::new(&checker, None);
        let mut stating = self.stating_map(declaration.symbol(), cancellation)?;

        for requirement in self
            .constraint_requirements(declaration, application.substitution(), cancellation)?
            .value()
        {
            let mut subject = requirement.constraint.subject();
            let mut application_of_trait = requirement.constraint.trait_application();

            if let Some(stating) = &mut stating {
                subject = stating.ty(&subject)?;
                application_of_trait = stating.trait_application(&application_of_trait)?;
            }

            for substitution in [application.substitution(), known] {
                subject = values.substitute_type(subject, substitution)?;
                application_of_trait = values.substitute_trait_application(application_of_trait, substitution)?;
            }

            let required = ImplementationRequirementKey::new(
                normalizer.normalize_type(subject)?,
                normalizer.normalize_trait_application(application_of_trait)?,
            );

            if let Some(choice) = self.constraint_choice(required, None, cancellation)? {
                let constraint = ConstraintReference::new(declaration, requirement.position);

                choices.push(SatisfiedConstraint::new(constraint, choice));
            }
        }

        values
            .intern_generic_substitution(trait_self.with_choices(choices))
            .map(Some)
            .map_err(FactQueryError::SemanticValueStore)
    }
}

pub(in crate::compilation) fn contextual_owner(context: SelfTypeContext) -> GenericOwnerId {
    GenericOwnerId::try_new(context.symbol()).expect("what has a `Self` is a generic declaration")
}

/// Leaves a constraint open that only the implementation of a trait satisfies.
fn satisfied_by_itself(constraint: ConstraintReference, context: SelfTypeContext) -> SatisfiedConstraint {
    let subject = ConstraintSubject::ContextualSelf(context);

    SatisfiedConstraint::new(constraint, ConstraintChoice::Constraint { constraint, subject })
}
