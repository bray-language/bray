//! The implementations that satisfy the trait constraints of generic instances, where a package states them.

use std::collections::BTreeSet;
use std::sync::Arc;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, ConstantTermData, ConstraintChoice, ConstraintReference, ConstraintSubject,
    GenericConstraintsQuery, GenericDeclarationTemplateQuery, GenericOwnerId, GenericParameterSymbolId,
    GenericSubstitutionId, IdMap, ImplementationInstanceId, ImplementationRequirementKey, ImplementationSelection,
    ImplementationSymbolId, NamedTypeSymbolId, SatisfiedConstraint, SelfTypeContext, SemanticReference,
    SymbolQueryRequest, TraitApplicationData, TypeData, TypeId,
};

use super::super::Compilation;
use super::super::substitution::identity_substitution;
use crate::compilation::binder::binding_query_error;
use crate::compilation::generic_constraint::implementation_header_constraints;
use crate::compilation::implementation::ConstraintRequirement;
use crate::compilation::trait_refinement::applied_refined_trait_application;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the declarations whose trait constraints a generic instance satisfies: its own one, and the type or the
    /// implementation that contains it.
    pub(in crate::compilation) fn constrained_declarations(
        &self,
        owner: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<impl Iterator<Item = GenericOwnerId> + use<>, FactQueryError> {
        let container = self
            .binding_context(cancellation)?
            .containing_symbol(owner)
            .map_err(binding_query_error)?
            .filter(|container| {
                NamedTypeSymbolId::try_from_any(*container).is_some()
                    || ImplementationSymbolId::try_from_any(*container).is_some()
            });

        Ok([Some(owner), container]
            .into_iter()
            .flatten()
            .filter_map(GenericOwnerId::try_new))
    }

    /// Returns the declaration whose constraints also say something about the generic parameters around it, if `symbol` is
    /// or belongs to one. A method can have a constraint about a parameter of its type.
    pub(in crate::compilation) fn constraining_scope(
        &self,
        symbol: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericOwnerId>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let mut current = Some(symbol);

        while let Some(symbol) = current {
            let container = context.containing_symbol(symbol).map_err(binding_query_error)?;

            let Some(declaration) = GenericOwnerId::try_new(symbol) else {
                current = container;

                continue;
            };

            if container.and_then(GenericOwnerId::try_new).is_none() {
                return Ok(None);
            }

            let constraints = context
                .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(declaration))
                .map_err(binding_query_error)?;

            return Ok((!constraints.value().constraints().is_empty()).then_some(declaration));
        }

        Ok(None)
    }

    /// Returns what satisfies the trait constraints of a generic instance, for a package that can select other
    /// implementations. A built-in implementation is the same in every package, so only its own constraints can need a
    /// choice.
    ///
    /// `scope` is the declaration that uses the instance, if its constraints add to those of the declarations that the
    /// generic parameters belong to.
    pub(in crate::compilation) fn stated_choices(
        &self,
        substitution: GenericSubstitutionId,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<SatisfiedConstraint>, FactQueryError> {
        cancellation.check()?;

        let data = self.semantic_value_store()?.generic_substitution_data(substitution);

        if data.bindings().is_empty() && data.choices().is_empty() {
            return Ok(Vec::new());
        }

        // What a trait's `Self` stands for has its choices from the implementation.
        if data.contextual_self().is_some() {
            return Ok(data.choices().to_vec());
        }

        let mut choices = Vec::new();

        for declaration in self.constrained_declarations(data.owner().symbol(), cancellation)? {
            for requirement in self.constraint_requirements(declaration, substitution, cancellation)?.value() {
                let constraint = ConstraintReference::new(declaration, requirement.position);

                // Only the use of a trait member knows what `Self` is there, so it states the implementation.
                if self.is_about_trait_self(requirement.constraint, cancellation)? {
                    // The nested choices are shared.
                    choices.extend(
                        data.choice(&constraint)
                            .map(|choice| SatisfiedConstraint::new(constraint, choice.clone())),
                    );

                    continue;
                }

                let required = self.normal_requirement(requirement, declaration, substitution, cancellation)?;
                let choice = self.stated_choice(data.choice(&constraint), required, scope, cancellation)?;

                choices.extend(choice.map(|choice| SatisfiedConstraint::new(constraint, choice)));
            }
        }

        // The application of a trait can belong to a requirement, which states its choice there.
        let requirement = ConstraintReference::of_trait_self(data.owner());

        // The nested choices are shared.
        choices.extend(
            data.choice(&requirement)
                .map(|choice| SatisfiedConstraint::new(requirement, choice.clone())),
        );

        Ok(choices)
    }

    /// Returns what a constraint requires of some generic arguments, with the types that the type members in it have.
    pub(super) fn normal_requirement(
        &self,
        requirement: &ConstraintRequirement,
        declaration: GenericOwnerId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationRequirementKey, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut required = requirement.required;

        let arguments = values.trait_application_data(required.trait_application()).substitution();

        if values.type_is_normal(required.subject()) && values.substitution_is_normal(arguments) {
            return Ok(required);
        }

        // Another constraint of the declaration can choose the implementation that gives a type member its type.
        if !values.is_generic(SemanticReference::ImplementationRequirement(required))
            && let Some(mut stating) = self.stating_map(declaration.symbol(), cancellation)?
        {
            let subject = stating.ty(&requirement.constraint.subject())?;
            let application = stating.trait_application(&requirement.constraint.trait_application())?;

            required = ImplementationRequirementKey::new(
                values.substitute_type(subject, substitution)?,
                values.substitute_trait_application(application, substitution)?,
            );
        }

        let checker = self.checker_context(cancellation)?;
        let mut normalizer = bray_checker::TypeNormalizer::new(&checker, None);

        Ok(ImplementationRequirementKey::new(
            normalizer.normalize_type(required.subject())?,
            normalizer.normalize_trait_application(required.trait_application())?,
        ))
    }

    /// Returns a requirement that states what satisfies it, for a package that can select another implementation or for
    /// the arguments that replace the generic parameters in it.
    pub(in crate::compilation) fn stated_requirement(
        &self,
        requirement: ImplementationRequirementKey,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationRequirementKey, FactQueryError> {
        let values = self.semantic_value_store()?;

        // Nothing implements a refinement. The implementation of the application that it refines provides its members.
        let application =
            applied_refined_trait_application(&self.binding_context(cancellation)?, requirement.trait_application())
                .map_err(binding_query_error)?
                .unwrap_or(requirement.trait_application());

        let plain = ImplementationRequirementKey::new(
            requirement.subject(),
            values
                .with_stated_choice(application, None)
                .map_err(FactQueryError::SemanticValueStore)?,
        );

        let choice = self.stated_choice(values.stated_choice(application), plain, scope, cancellation)?;

        values
            .with_stated_choice(application, choice)
            .map(|application| ImplementationRequirementKey::new(requirement.subject(), application))
            .map_err(FactQueryError::SemanticValueStore)
    }

    fn stated_choice(
        &self,
        known: Option<&ConstraintChoice>,
        requirement: ImplementationRequirementKey,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintChoice>, FactQueryError> {
        let required = self.with_self_subjects(requirement, cancellation)?;

        match known {
            Some(ConstraintChoice::Implementation { implementation, nested, .. }) => {
                // The nested choices leave out what this package selects itself, which another package can't know.
                let instance = self.stated_implementation_instance(*implementation, nested, required, cancellation)?;

                self.implementation_choice(instance, scope, cancellation)
            }
            Some(choice @ ConstraintChoice::Constraint { .. }) => Ok(Some(choice.clone())),
            None => self.constraint_choice(required, scope, cancellation),
        }
    }

    pub(in crate::compilation) fn is_about_trait_self(
        &self,
        constraint: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        Ok(self
            .open_subjects_of(constraint, cancellation)?
            .iter()
            .any(|(subject, _)| matches!(subject, ConstraintSubject::ContextualSelf(SelfTypeContext::Trait(_)))))
    }

    /// Replaces the `Self` of a named type or an implementation in a requirement with the type that it stands for.
    fn with_self_subjects(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationRequirementKey, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut subject = requirement.subject();
        let mut application = requirement.trait_application();

        for (open, _) in self.open_subjects_of(requirement, cancellation)? {
            let ConstraintSubject::ContextualSelf(context) = open else {
                continue;
            };

            let written = values
                .intern_type(TypeData::ContextualSelf(context))
                .map_err(FactQueryError::SemanticValueStore)?;

            let replacement = self.self_subject(written, cancellation)?;

            if replacement == written {
                continue;
            }

            subject = values
                .substitute_contextual_self(subject, context, replacement)
                .map_err(FactQueryError::SemanticValueStore)?;

            application = values
                .substitute_contextual_self_in_application(application, context, replacement)
                .map_err(FactQueryError::SemanticValueStore)?;
        }

        Ok(ImplementationRequirementKey::new(subject, application))
    }

    pub(super) fn constraint_choice(
        &self,
        requirement: ImplementationRequirementKey,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintChoice>, FactQueryError> {
        let subjects = self.open_subjects_of(requirement, cancellation)?;

        let mut declarations = subjects.iter().map(|(_, declaration)| *declaration).collect::<BTreeSet<_>>();

        // What holds wherever the parameters are known comes first, so that a type states the same in every declaration
        // that doesn't need more.
        if let Some(choice) = self.choice_with(requirement, &subjects, &declarations, scope, cancellation)? {
            return Ok(Some(choice));
        }

        // What a closed requirement selects doesn't depend on any constraint.
        if subjects.is_empty() || !scope.is_some_and(|scope| declarations.insert(scope)) {
            return Ok(None);
        }

        self.choice_with(requirement, &subjects, &declarations, scope, cancellation)
    }

    /// Returns what satisfies a requirement where the constraints of `declarations` hold. An erroneous requirement and
    /// one that a built-in implementation satisfies have no choice.
    fn choice_with(
        &self,
        requirement: ImplementationRequirementKey,
        subjects: &[(ConstraintSubject, GenericOwnerId)],
        declarations: &BTreeSet<GenericOwnerId>,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintChoice>, FactQueryError> {
        if let Some((subject, _)) = subjects.first()
            && let Some(constraint) = self.satisfying_constraint(requirement, declarations, cancellation)?
        {
            // Only the implementation of a trait knows what satisfies its conditions, also those about its parameters.
            let subject = SelfTypeContext::try_new(constraint.declaration().symbol())
                .filter(|context| matches!(context, SelfTypeContext::Trait(_)))
                .map_or(*subject, ConstraintSubject::ContextualSelf);

            return Ok(Some(ConstraintChoice::Constraint { constraint, subject }));
        }

        let promised = self.declared_constraints(declarations, cancellation)?;
        let selection = self.implementation_selection_with_constraint_evidence(requirement, &promised, cancellation)?;

        let ImplementationSelection::Selected(instance) = selection.value() else {
            return Ok(None);
        };

        self.implementation_choice(*instance, scope, cancellation)
    }

    pub(super) fn implementation_choice(
        &self,
        instance: ImplementationInstanceId,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintChoice>, FactQueryError> {
        let instance = self.semantic_value_store()?.implementation_instance_data(instance);
        let mut nested = self.stated_choices(instance.substitution(), scope, cancellation)?;

        // What the types of a use already state has only that one form.
        if !nested.is_empty() {
            let stated = self.header_constraints(instance.definition(), cancellation)?;

            nested.retain(|choice| !stated.contains(choice.constraint()));
        }

        let is_built_in = self
            .available_compiler_known_symbols()
            .contains(instance.definition().into_any());

        if is_built_in && nested.is_empty() {
            return Ok(None);
        }

        // Every implementation that participates in this package has a trait here.
        let is_own = self
            .implemented_traits(cancellation)?
            .value()
            .trait_of(instance.definition())
            .is_some();

        Ok(Some(ConstraintChoice::Implementation {
            implementation: instance.definition(),
            nested: nested.into(),
            is_own,
        }))
    }

    /// Finds the constraint that asks for the same as a requirement about something open.
    fn satisfying_constraint(
        &self,
        requirement: ImplementationRequirementKey,
        declarations: &BTreeSet<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintReference>, FactQueryError> {
        for declaration in declarations.iter().copied() {
            let identity = self.identity_of(declaration, cancellation)?;
            let requirements = self.constraint_requirements(declaration, identity, cancellation)?;

            if let Some(satisfying) = requirements
                .value()
                .iter()
                .find(|constraint| constraint.required == requirement)
            {
                return Ok(Some(ConstraintReference::new(declaration, satisfying.position)));
            }

            if let Some((constraint, own)) = self.trait_self_constraint(declaration, cancellation)?
                && own == requirement
            {
                return Ok(Some(constraint));
            }
        }

        Ok(None)
    }

    /// Returns the generic parameters of a declaration as their own arguments.
    pub(super) fn identity_of(
        &self,
        declaration: GenericOwnerId,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let template = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(declaration))
            .map_err(binding_query_error)?;

        identity_substitution(self.semantic_value_store()?, declaration, template.value().parameters())
    }

    /// Returns what a trait itself says about its `Self`, that it implements the trait, or the one that the trait refines.
    /// Other declarations have none.
    fn trait_self_constraint(
        &self,
        declaration: GenericOwnerId,
        cancellation: &CancellationToken,
    ) -> Result<Option<(ConstraintReference, ImplementationRequirementKey)>, FactQueryError> {
        let Some(context @ SelfTypeContext::Trait(definition)) = SelfTypeContext::try_new(declaration.symbol()) else {
            return Ok(None);
        };

        let values = self.semantic_value_store()?;

        let identity = self.identity_of(declaration, cancellation)?;

        let application = values
            .intern_trait_application(TraitApplicationData::new(definition, identity))
            .map_err(FactQueryError::SemanticValueStore)?;

        let application = applied_refined_trait_application(&self.binding_context(cancellation)?, application)
            .map_err(binding_query_error)?
            .unwrap_or(application);

        let subject = values
            .intern_type(TypeData::ContextualSelf(context))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(Some((
            ConstraintReference::of_trait_self(declaration),
            ImplementationRequirementKey::new(subject, application),
        )))
    }

    /// Returns what declarations promise about generic parameters.
    fn declared_constraints(
        &self,
        declarations: &BTreeSet<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<CheckedConstraintKind>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let mut declared = Vec::new();

        for declaration in declarations.iter().copied() {
            let constraints = context
                .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(declaration))
                .map_err(binding_query_error)?;

            declared.extend(constraints.value().constraints().iter().map(|constraint| constraint.kind()));

            if let Some(implementation) = ImplementationSymbolId::try_from_any(declaration.symbol()) {
                declared.extend(implementation_header_constraints(&context, implementation)?.into_parts().0);
            }
        }

        Ok(declared)
    }

    /// Returns the generic parameters and the `Self` that a requirement names, each with the declaration that it belongs to.
    fn open_subjects_of(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(ConstraintSubject, GenericOwnerId)>, FactQueryError> {
        let values = self.semantic_value_store()?;

        if !values.is_generic(SemanticReference::ImplementationRequirement(requirement)) {
            return Ok(Vec::new());
        }

        let context = self.binding_context(cancellation)?;
        let mut pending = vec![SemanticReference::ImplementationRequirement(requirement)];
        let mut visited = hashbrown::HashSet::new();
        let mut subjects = Vec::new();

        while let Some(reference) = pending.pop() {
            if !visited.insert(reference.clone()) {
                continue;
            }

            let subject: Option<ConstraintSubject> = match reference {
                SemanticReference::Type(ty) => match values.type_data(ty) {
                    TypeData::TypeParameter(parameter) => {
                        Some(ConstraintSubject::Parameter(GenericParameterSymbolId::Type(*parameter)))
                    }
                    TypeData::ContextualSelf(context) => Some(ConstraintSubject::ContextualSelf(*context)),
                    _ => None,
                },
                SemanticReference::ConstantTerm(term) => match values.constant_term_data(term) {
                    ConstantTermData::Parameter(parameter) => {
                        Some(ConstraintSubject::Parameter(GenericParameterSymbolId::Const(*parameter)))
                    }
                    _ => None,
                },
                _ => None,
            };

            if let Some(subject) = subject {
                let declaration = match subject {
                    ConstraintSubject::Parameter(parameter) => {
                        context.containing_symbol(parameter.into_any()).map_err(binding_query_error)?
                    }
                    ConstraintSubject::ContextualSelf(self_context) => Some(self_context.symbol()),
                };

                let declaration = declaration
                    .and_then(GenericOwnerId::try_new)
                    .expect("a constraint is about something of a generic declaration");

                subjects.push((subject, declaration));

                continue;
            }

            values.written_references(reference, |reference| pending.push(reference));
        }

        Ok(subjects)
    }

    /// Returns the implementation that a generic instance states for a requirement of its constraints.
    pub(in crate::compilation) fn stated_requirement_implementation(
        &self,
        substitution: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Option<ImplementationInstanceId>, FactQueryError> {
        let data = self.semantic_value_store()?.generic_substitution_data(substitution);

        if data.choices().is_empty() {
            return Ok(None);
        }

        for declaration in self.constrained_declarations(data.owner().symbol(), cancellation)? {
            for constraint in self
                .constraint_requirements(declaration, substitution, cancellation)?
                .value()
                .iter()
                .filter(|constraint| constraint.required == requirement)
            {
                let reference = ConstraintReference::new(declaration, constraint.position);

                if let Some(ConstraintChoice::Implementation { implementation, nested, .. }) = data.choice(&reference) {
                    return self
                        .stated_implementation_instance(*implementation, nested, requirement, cancellation)
                        .map(Some);
                }
            }
        }

        Ok(None)
    }

    /// Returns the implementation that a generic instance states for a requirement of its constraints, or the one that
    /// this package selects.
    pub(in crate::compilation) fn satisfying_implementation(
        &self,
        substitution: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<ImplementationSelection>>, FactQueryError> {
        match self.stated_requirement_implementation(substitution, requirement, cancellation)? {
            Some(stated) => Ok(Arc::new(DiagnosticResult::without_diagnostics(
                ImplementationSelection::Selected(stated),
            ))),
            None => self.implementation_selection_result_with_cancellation(requirement, cancellation),
        }
    }

    /// Returns the first two implementations that satisfy the same trait constraint of two types that don't differ in
    /// anything before it.
    pub(in crate::compilation) fn differing_implementations(
        &self,
        first: TypeId,
        second: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<Option<[ImplementationSymbolId; 2]>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut pair = [first, second].map(SemanticReference::Type);

        loop {
            if let [
                SemanticReference::Substitution(first),
                SemanticReference::Substitution(second),
            ] = pair
            {
                let [first_data, second_data] = [first, second].map(|id| values.generic_substitution_data(id));

                if first_data.owner() == second_data.owner() && first_data.bindings() == second_data.bindings() {
                    return Ok(first_difference(
                        &self.stated_choices(first, None, cancellation)?,
                        &self.stated_choices(second, None, cancellation)?,
                    ));
                }
            }

            let [first, second] = pair.map(|reference| {
                let mut references = Vec::new();

                values.written_references(reference, |reference| references.push(reference));

                references
            });

            let Some((first, second)) = first.into_iter().zip(second).find(|(first, second)| first != second) else {
                return Ok(None);
            };

            pair = [first, second];
        }
    }

    /// Returns the arguments of a trait's member for a use through `requirement`, with what satisfies the constraints that
    /// are about the `Self` of the trait. The use knows which type `Self` stands for, so it states them.
    pub(in crate::compilation) fn stated_member_use(
        &self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let data = values.generic_substitution_data(member);
        let mut choices = data.choices().to_vec();

        for constraint in self.constraint_requirements(data.owner(), member, cancellation)?.value() {
            let reference = ConstraintReference::new(data.owner(), constraint.position);

            if data.choice(&reference).is_some() || !self.is_about_trait_self(constraint.constraint, cancellation)? {
                continue;
            }

            let context = self
                .binding_context(cancellation)?
                .enclosing_self_type_context(data.owner().symbol())
                .map_err(binding_query_error)?
                .expect("a member of a trait has a `Self`");

            let required = ImplementationRequirementKey::new(
                values.substitute_contextual_self(constraint.required.subject(), context, requirement.subject())?,
                values.substitute_contextual_self_in_application(
                    constraint.required.trait_application(),
                    context,
                    requirement.subject(),
                )?,
            );

            let required = self.with_self_subjects(required, cancellation)?;
            let choice = self.constraint_choice(required, scope, cancellation)?;

            choices.extend(choice.map(|choice| SatisfiedConstraint::new(reference, choice)));
        }

        if choices.len() == data.choices().len() {
            return Ok(member);
        }

        values
            .intern_generic_substitution(data.clone().with_choices(choices))
            .map_err(FactQueryError::SemanticValueStore)
    }
}

/// Finds the first constraint that different implementations satisfy, also where one of them needs another one.
fn first_difference(
    first: &[SatisfiedConstraint],
    second: &[SatisfiedConstraint],
) -> Option<[ImplementationSymbolId; 2]> {
    first
        .iter()
        .zip(second)
        .find_map(|(first, second)| match (first.choice(), second.choice()) {
            (
                ConstraintChoice::Implementation { implementation: first, nested: first_nested, .. },
                ConstraintChoice::Implementation { implementation: second, nested: second_nested, .. },
            ) if first == second => first_difference(first_nested, second_nested),
            (
                ConstraintChoice::Implementation { implementation: first, .. },
                ConstraintChoice::Implementation { implementation: second, .. },
            ) => Some([*first, *second]),
            _ => None,
        })
}
