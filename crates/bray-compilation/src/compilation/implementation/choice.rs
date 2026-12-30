//! The implementations that satisfy the trait constraints of generic instances, where a package states them.

use std::collections::BTreeSet;
use std::sync::Arc;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, ConstantTermData, ConstraintChoice, ConstraintReference, ConstraintSubject,
    GenericArgument, GenericConstraintsQuery, GenericDeclarationTemplateQuery, GenericOwnerId,
    GenericParameterSymbolId, GenericSubstitutionId, ImplementationCoherenceQuery, ImplementationInstanceData,
    ImplementationInstanceId, ImplementationRequirementKey, ImplementationSelection, ImplementationSymbolId,
    NamedTypeSymbolId, SatisfiedConstraint, SelfTypeContext, SemanticReference, SemanticValueStore, SymbolQueryRequest,
    TraitApplicationData, TypeData, TypeId,
};

use super::super::Compilation;
use super::super::substitution::identity_substitution;
use crate::compilation::binder::{binding_query_error, imported_implementation};
use crate::compilation::generic_constraint::implementation_header_constraints;
use crate::fact::{CancellationToken, FactQueryError};

/// Returns whether two requirements are the same, or can be once their type members and constants are resolved.
fn may_be_equal(
    values: &SemanticValueStore,
    first: ImplementationRequirementKey,
    second: ImplementationRequirementKey,
) -> bool {
    if first == second {
        return true;
    }

    let [first_application, second_application] =
        [first, second].map(|requirement| values.trait_application_data(requirement.trait_application()));

    let is_resolved = |requirement: ImplementationRequirementKey, application: &TraitApplicationData| {
        values.type_is_normal(requirement.subject())
            && values
                .generic_substitution_data(application.substitution())
                .bindings()
                .iter()
                .all(|binding| match binding.argument() {
                    GenericArgument::Type(ty) => values.type_is_normal(ty),
                    GenericArgument::Constant(_) => false,
                })
    };

    first_application.definition() == second_application.definition()
        && !(is_resolved(first, first_application) && is_resolved(second, second_application))
}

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

        if data.bindings().is_empty() {
            return Ok(Vec::new());
        }

        let mut choices = Vec::new();

        for declaration in self.constrained_declarations(data.owner().symbol(), cancellation)? {
            for requirement in self.constraint_requirements(declaration, substitution, cancellation)?.value() {
                // Only the call of a trait member knows what `Self` is there, so it hands over that implementation.
                if self.is_about_trait_self(requirement.constraint, cancellation)? {
                    continue;
                }

                let constraint = ConstraintReference::new(declaration, requirement.position);
                let required = self.with_self_subjects(requirement.required, cancellation)?;

                let choice = match data.choice(&constraint) {
                    Some(ConstraintChoice::Implementation { implementation, nested, .. }) => {
                        // The nested choices leave out what this package selects itself, which another package can't know.
                        let instance =
                            self.stated_implementation_instance(*implementation, nested, required, cancellation)?;

                        self.implementation_choice(instance, scope, cancellation)?
                    }
                    Some(choice @ ConstraintChoice::Constraint { .. }) => Some(choice.clone()),
                    None => self.constraint_choice(required, scope, cancellation)?,
                };

                choices.extend(choice.map(|choice| SatisfiedConstraint::new(constraint, choice)));
            }
        }

        Ok(choices)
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

    fn constraint_choice(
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

    fn implementation_choice(
        &self,
        instance: ImplementationInstanceId,
        scope: Option<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintChoice>, FactQueryError> {
        let instance = self.semantic_value_store()?.implementation_instance_data(instance);
        let nested = self.stated_choices(instance.substitution(), scope, cancellation)?;

        let is_built_in = self
            .available_compiler_known_symbols()
            .contains(instance.definition().into_any());

        if is_built_in && nested.is_empty() {
            return Ok(None);
        }

        Ok(Some(ConstraintChoice::Implementation {
            implementation: instance.definition(),
            nested: nested.into(),
            is_own: false,
        }))
    }

    /// Finds the constraint that asks for the same as a requirement about something open.
    fn satisfying_constraint(
        &self,
        requirement: ImplementationRequirementKey,
        declarations: &BTreeSet<GenericOwnerId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstraintReference>, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        for declaration in declarations.iter().copied() {
            let template = context
                .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(declaration))
                .map_err(binding_query_error)?;

            let identity =
                identity_substitution(self.semantic_value_store()?, declaration, template.value().parameters())?;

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

    /// Returns what a trait itself says about its `Self`, that it implements the trait. It has the last position, which no
    /// constraint that the trait states can have. Other declarations have none.
    pub(in crate::compilation) fn trait_self_constraint(
        &self,
        declaration: GenericOwnerId,
        cancellation: &CancellationToken,
    ) -> Result<Option<(ConstraintReference, ImplementationRequirementKey)>, FactQueryError> {
        let Some(context @ SelfTypeContext::Trait(definition)) = SelfTypeContext::try_new(declaration.symbol()) else {
            return Ok(None);
        };

        let values = self.semantic_value_store()?;

        let template = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(declaration))
            .map_err(binding_query_error)?;

        let identity = identity_substitution(values, declaration, template.value().parameters())?;

        let application = values
            .intern_trait_application(TraitApplicationData::new(definition, identity))
            .map_err(FactQueryError::SemanticValueStore)?;

        let subject = values
            .intern_type(TypeData::ContextualSelf(context))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(Some((
            ConstraintReference::new(declaration, u32::MAX),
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

    /// Returns the constraints of an implementation, in terms of its own generic parameters, with the implementations that
    /// it states for them. Constraints that can ask for the same requirement and don't state the same are left out, because
    /// the code of the implementation can't tell them apart, and its types have to agree with its code.
    pub(in crate::compilation) fn stated_implementations(
        &self,
        implementation: ImplementationInstanceId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(ImplementationRequirementKey, ImplementationInstanceId)>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let substitution = values.implementation_instance_data(implementation).substitution();
        let data = values.generic_substitution_data(substitution);
        let constraints = self.constraint_requirements(data.owner(), substitution, cancellation)?;
        let choice_of = |position| data.choice(&ConstraintReference::new(data.owner(), position));

        let mut stated = Vec::new();

        for constraint in constraints.value() {
            let choice = choice_of(constraint.position);

            let Some(ConstraintChoice::Implementation { implementation, nested, .. }) = choice else {
                continue;
            };

            let is_ambiguous = constraints.value().iter().any(|other| {
                choice_of(other.position) != choice && may_be_equal(values, other.required, constraint.required)
            });

            if !is_ambiguous {
                let instance =
                    self.stated_implementation_instance(*implementation, nested, constraint.required, cancellation)?;

                stated.push((constraint.constraint, instance));
            }
        }

        Ok(stated)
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

    /// Returns what the use of a trait's member with `member` states for the constraints of the declaration that
    /// implements the member with `fulfillment`. The two declarations can state equal constraints in another order.
    pub(in crate::compilation) fn fulfillment_choices(
        &self,
        member: GenericSubstitutionId,
        fulfillment: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<SatisfiedConstraint>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let member_data = values.generic_substitution_data(member);
        let declaration = member_data.owner();

        if member_data
            .choices()
            .iter()
            .all(|choice| choice.constraint().declaration() != declaration)
        {
            return Ok(Vec::new());
        }

        let stated = self.constraint_requirements(declaration, member, cancellation)?;
        let fulfilling = values.generic_substitution_data(fulfillment).owner();

        let choices = self
            .constraint_requirements(fulfilling, fulfillment, cancellation)?
            .value()
            .iter()
            .filter_map(|requirement| {
                let stated = stated.value().iter().find(|stated| stated.required == requirement.required)?;

                let choice = member_data.choice(&ConstraintReference::new(declaration, stated.position))?;

                // The nested choices are shared.
                Some(SatisfiedConstraint::new(
                    ConstraintReference::new(fulfilling, requirement.position),
                    choice.clone(),
                ))
            })
            .collect();

        Ok(choices)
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

    /// Returns the implementations that satisfy what a trait asks of the type that implements it, in terms of the
    /// implementation's own generic parameters. The package that declares the implementation proves this, so code that
    /// uses the trait doesn't have to know them. What a constraint of the implementation satisfies isn't among them.
    pub(in crate::compilation) fn trait_condition_implementations(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ImplementationInstanceId>, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        if let Some(address) = context
            .imported_semantic_address(implementation.into_any())
            .map_err(binding_query_error)?
        {
            let imported = imported_implementation(&context, address).map_err(binding_query_error)?;

            return Ok(imported.value().trait_conditions().to_vec());
        }

        let header = context
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
            .map_err(binding_query_error)?;

        let Some(application) = header.value().trait_application() else {
            return Ok(Vec::new());
        };

        let values = self.semantic_value_store()?;
        let application = values.trait_application_data(application);
        let definition = application.definition();
        let declaration = GenericOwnerId::try_new(definition.into()).expect("a trait is a generic declaration");
        let requirements = self.constraint_requirements(declaration, application.substitution(), cancellation)?;

        if requirements.value().is_empty() {
            return Ok(Vec::new());
        }

        let owner =
            GenericOwnerId::try_new(implementation.into_any()).expect("an implementation is a generic declaration");

        let template = context
            .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(owner))
            .map_err(binding_query_error)?;

        let instance = values
            .intern_implementation_instance(ImplementationInstanceData::new(
                implementation,
                identity_substitution(values, owner, template.value().parameters())?,
            ))
            .map_err(FactQueryError::SemanticValueStore)?;

        // A condition can name a type member, which the implementation gives a type.
        let checker = self.checker_context(cancellation)?.with_implementation_witnesses([instance]);

        let mut normalizer = bray_checker::TypeNormalizer::new(&checker, None);
        let promised = self.declared_constraints(&BTreeSet::from([owner]), cancellation)?;
        let mut implementations = Vec::new();

        for requirement in requirements.value() {
            if !self.is_about_trait_self(requirement.constraint, cancellation)? {
                continue;
            }

            let context = SelfTypeContext::Trait(definition);
            let implementing = header.value().subject();

            let subject = values
                .substitute_contextual_self(requirement.required.subject(), context, implementing)
                .map_err(FactQueryError::SemanticValueStore)?;

            let application = values
                .substitute_contextual_self_in_application(
                    requirement.required.trait_application(),
                    context,
                    implementing,
                )
                .map_err(FactQueryError::SemanticValueStore)?;

            let subject = normalizer.normalize_type(subject)?;
            let application = normalizer.normalize_trait_application(application)?;

            let selection = self.implementation_selection_with_constraint_evidence(
                ImplementationRequirementKey::new(subject, application),
                &promised,
                cancellation,
            )?;

            if let ImplementationSelection::Selected(instance) = selection.value() {
                implementations.push(*instance);
            }
        }

        Ok(implementations)
    }

    /// Returns the instance of an implementation that a package states for a constraint.
    pub(in crate::compilation) fn stated_implementation_instance(
        &self,
        implementation: ImplementationSymbolId,
        nested: &[SatisfiedConstraint],
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationInstanceId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let participating = self.implementation_headers_with(implementation, cancellation)?;

        let imported = match &participating {
            Some(_) => None,
            None => {
                let key = context
                    .symbol_key(implementation.into_any())
                    .map_err(binding_query_error)?
                    .expect("an imported implementation has a key");

                self.imported_implementation_header(&context, key, implementation)?
            }
        };

        let header = imported
            .as_ref()
            .or_else(|| participating.as_ref()?.value().header(implementation))
            .unwrap_or_else(|| panic!("a stated implementation has a header: {implementation:?}"));

        let substitution = self
            .match_implementation_header(header, requirement.subject(), requirement.trait_application(), cancellation)?
            .unwrap_or_else(|| {
                panic!("a stated implementation fits its constraint: {implementation:?}, {requirement:?}")
            });

        // The nested choices are shared.
        let substitution = values
            .intern_generic_substitution(
                values
                    .generic_substitution_data(substitution)
                    .clone()
                    .with_choices(nested.iter().cloned()),
            )
            .map_err(FactQueryError::SemanticValueStore)?;

        values
            .intern_implementation_instance(ImplementationInstanceData::new(implementation, substitution))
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
