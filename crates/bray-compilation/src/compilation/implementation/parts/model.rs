//! The implementations for types that get a trait from their parts.

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_compiler_known::ImplementationHook;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, GenericArgument, GenericConstraintsQuery, GenericOwnerId,
    GenericParameterSymbolId, GenericSubstitutionId, GenericTypeParameterSymbolId, ImplementationCoherenceQuery,
    ImplementationRequirementKey, ImplementationSymbolId, NamedTraitImplementationSymbolId, SemanticValueStore,
    SemanticValueStoreError, SymbolQueryRequest, TraitApplicationId, TraitSymbolId, TypeData, TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::{binding_query_error, generic_parameter_ids, part_parameter};
use crate::fact::{CancellationToken, FactQueryError};

/// The implementation of a trait for every type that gets it from its parts. A declaration with `@parts` is one, and some
/// are built in.
///
/// Its subject is a parameter that stands for the whole type. Its constraint on another parameter applies to each part. A
/// built-in implementation has one parameter for both, because it can't confuse the whole type with a part.
///
/// The constraint also is what `@parts(...)` names. It can be a refinement of the trait, and the type then meets it.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct PartsImplementation {
    pub(super) symbol: ImplementationSymbolId,
    /// The parameters as their own arguments.
    identity: GenericSubstitutionId,
    whole: GenericParameterSymbolId,
    part: GenericParameterSymbolId,
    /// What a type implements, in terms of the parameter for the whole type.
    application: TraitApplicationId,
    /// What each part has to implement, in terms of the parameter for a part.
    needed: TraitApplicationId,
    /// Whether tuples get the trait too. An implementation that constructs a value from its parts names the type of that
    /// value, and a tuple has no name.
    pub(in crate::compilation::implementation) is_for_tuples: bool,
}

impl PartsImplementation {
    /// Returns the arguments of the implementation for one type. The other parameters stand for themselves.
    pub(super) fn arguments(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
        with_arguments(values, self.identity, |parameter| {
            (parameter == self.whole || parameter == self.part).then_some(GenericArgument::Type(ty))
        })
    }

    /// Returns the parameters as their own arguments.
    pub(super) const fn identity(self) -> GenericSubstitutionId {
        self.identity
    }

    /// Returns the type that some arguments of the implementation, or of a member of it, are for.
    pub(in crate::compilation::implementation) fn whole_type(
        self,
        values: &SemanticValueStore,
        substitution: GenericSubstitutionId,
    ) -> TypeId {
        match argument_of(values, substitution, self.whole) {
            Some(GenericArgument::Type(whole)) => whole,
            argument => panic!(
                "the arguments of {:?} say which type they are for, not {argument:?}",
                self.symbol
            ),
        }
    }

    /// Returns the same arguments of the implementation, or of a member of it, with a part of the type `ty`.
    pub(in crate::compilation::implementation) fn with_part(
        self,
        values: &SemanticValueStore,
        substitution: GenericSubstitutionId,
        ty: TypeId,
    ) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
        if self.has_own_part() {
            return with_arguments(values, substitution, |parameter| {
                (parameter == self.part).then_some(GenericArgument::Type(ty))
            });
        }

        // The arguments of a member also bind the parameters of the trait, which name the same type.
        with_arguments(values, substitution, |_| Some(GenericArgument::Type(ty)))
    }

    /// Whether some arguments of the implementation are for one part. Arguments for all parts give the parameter for a part
    /// the whole type too, which no part of a type has. A built-in implementation has no parameter that tells them apart.
    pub(super) fn names_part(self, values: &SemanticValueStore, substitution: GenericSubstitutionId) -> bool {
        self.has_own_part()
            && argument_of(values, substitution, self.part) != argument_of(values, substitution, self.whole)
    }

    /// Returns the requirement that one type implements the trait.
    pub(in crate::compilation::implementation) fn requirement(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<ImplementationRequirementKey, SemanticValueStoreError> {
        let application = values.substitute_trait_application(self.application, self.arguments(values, ty)?)?;

        Ok(ImplementationRequirementKey::new(ty, application))
    }

    /// Returns the trait that `@parts(...)` names to get this implementation.
    pub(in crate::compilation::implementation) fn named(self, values: &SemanticValueStore) -> TraitSymbolId {
        values.trait_application_data(self.needed).definition()
    }

    /// Returns what a part of the type `ty` has to meet.
    pub(super) fn part_requirement(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<ImplementationRequirementKey, SemanticValueStoreError> {
        let needed = values.substitute_trait_application(self.needed, self.arguments(values, ty)?)?;

        Ok(ImplementationRequirementKey::new(ty, needed))
    }

    /// Returns what the constraint on a part asks for, in terms of the parameters of the implementation.
    pub(super) fn part_constraint(
        self,
        values: &SemanticValueStore,
    ) -> Result<ImplementationRequirementKey, SemanticValueStoreError> {
        self.requirement(values, self.part_type(values))
    }

    /// Returns the parameter for a part as a type.
    pub(super) fn part_type(self, values: &SemanticValueStore) -> TypeId {
        let Some(GenericArgument::Type(part)) = argument_of(values, self.identity, self.part) else {
            panic!("the parameter for a part stands for a type: {:?}", self.part);
        };

        part
    }

    /// Whether the implementation has a parameter for a part beside the one for the whole type. Every constraint of an
    /// implementation that has none is about the parts.
    pub(super) fn has_own_part(self) -> bool {
        self.part != self.whole
    }

    /// Whether a constraint of the implementation is about the parts.
    pub(super) fn constrains_part(self, values: &SemanticValueStore, constraint: &CheckedConstraintKind) -> bool {
        matches!(
            constraint,
            CheckedConstraintKind::TraitSatisfaction { subject, .. }
                if matches!(
                    values.type_data(*subject),
                    TypeData::TypeParameter(parameter) if GenericParameterSymbolId::Type(*parameter) == self.part
                )
        )
    }

    /// Returns what is known of a part of the type `ty` that meets what it has to: that, and that it implements the trait.
    /// Both are the same unless the parts have to meet a refinement.
    pub(super) fn satisfactions(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<[CheckedConstraintKind; 2], SemanticValueStoreError> {
        let satisfaction = |requirement: ImplementationRequirementKey| CheckedConstraintKind::TraitSatisfaction {
            subject: requirement.subject(),
            application: requirement.trait_application(),
        };

        Ok([
            satisfaction(self.part_requirement(values, ty)?),
            satisfaction(self.requirement(values, ty)?),
        ])
    }
}

impl Compilation {
    /// Whether `implementation` is for types that get its trait from their parts.
    pub(in crate::compilation) fn is_parts_implementation(
        &self,
        implementation: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        Ok(self.part_parameter(implementation, cancellation)?.is_some())
    }

    /// Returns the parameter of an implementation for types with parts that stands for the type of a part.
    fn part_parameter(
        &self,
        implementation: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericTypeParameterSymbolId>, FactQueryError> {
        let Some(symbol) = ImplementationSymbolId::try_from_any(implementation) else {
            return Ok(None);
        };

        let context = self.binding_context(cancellation)?;

        if self.available_compiler_known_symbols().symbol_implementation(implementation)
            == Some(ImplementationHook::TypeParts)
        {
            let parameters = generic_parameter_ids(context.symbols(), implementation).map_err(binding_query_error)?;

            let [GenericParameterSymbolId::Type(parameter)] = parameters[..] else {
                panic!("a built-in implementation for types with parts has one type parameter: {parameters:?}");
            };

            return Ok(Some(parameter));
        }

        part_parameter(&context, symbol).map_err(binding_query_error)
    }

    /// Whether `@parts(...)` can give a type the trait of an application.
    pub(in crate::compilation) fn is_trait_from_parts(
        &self,
        subject: TypeId,
        application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let definition = values.trait_application_data(application).definition();

        let Some(parts) = self.parts_implementation(definition, cancellation)? else {
            return Ok(false);
        };

        let offered = parts.part_requirement(values, subject)?.trait_application();
        let own = values.generic_substitution_data(parts.identity).bindings();

        // A parameter that only the use decides, such as a sink, fits every argument.
        let is_open = |argument| own.iter().any(|binding| binding.argument() == argument);

        let [offered, asked] = [offered, application].map(|application| {
            let arguments = values.trait_application_data(application).substitution();

            values.generic_substitution_data(arguments).bindings()
        });

        Ok(offered
            .iter()
            .zip(asked)
            .all(|(offered, asked)| offered.argument() == asked.argument() || is_open(offered.argument())))
    }

    /// Returns the implementation for the types whose `@parts(...)` names `definition`, if a type can have that from its
    /// parts.
    pub(in crate::compilation) fn parts_implementation(
        &self,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<PartsImplementation>, FactQueryError> {
        let built_in = self
            .available_compiler_known_symbols()
            .implementation_symbols::<NamedTraitImplementationSymbolId>(ImplementationHook::TypeParts)
            .map(ImplementationSymbolId::from);

        for symbol in built_in {
            if let Some(parts) = self.as_parts_implementation(symbol, cancellation)?
                && parts.named(self.semantic_value_store()?) == definition
            {
                return Ok(Some(parts));
            }
        }

        match self.implemented_traits(cancellation)?.value().for_parts(definition) {
            Some(symbol) => self.as_parts_implementation(symbol, cancellation),
            None => Ok(None),
        }
    }

    /// Returns the type whose parts a type stands for, when it is the parameter for a part of a marked implementation of
    /// this package.
    pub(in crate::compilation) fn whole_of_part(
        &self,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<Option<TypeId>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let TypeData::TypeParameter(parameter) = *values.type_data(ty) else {
            return Ok(None);
        };

        let owner = self.symbol_graph()?.containing_symbol(parameter.into());

        let parts = match owner.and_then(ImplementationSymbolId::try_from_any) {
            Some(implementation) => self.as_parts_implementation(implementation, cancellation)?,
            None => None,
        };

        Ok(parts
            .filter(|parts| parts.has_own_part() && parts.part_type(values) == ty)
            .map(|parts| parts.whole_type(values, parts.identity)))
    }

    /// Returns what an implementation for types that get its trait from their parts says, or nothing for another one.
    pub(in crate::compilation::implementation) fn as_parts_implementation(
        &self,
        symbol: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<PartsImplementation>, FactQueryError> {
        let Some(part) = self.part_parameter(symbol.into_any(), cancellation)? else {
            return Ok(None);
        };

        let context = self.binding_context(cancellation)?;
        let values = self.semantic_value_store()?;
        let owner = GenericOwnerId::try_new(symbol.into_any()).expect("an implementation can be generic");

        let constraints = context
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        // A refinement also states the trait that it refines, after itself.
        let needed = constraints
            .value()
            .constraints()
            .iter()
            .filter_map(|constraint| constraint.trait_satisfaction_requirement())
            .find(|(subject, _)| *values.type_data(*subject) == TypeData::TypeParameter(part))
            .map(|(_, application)| application);

        let coherence = context
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(symbol))
            .map_err(binding_query_error)?;

        // An implementation without a valid header or with another subject has an error of its own.
        let (Some(needed), Some(application), TypeData::TypeParameter(whole)) = (
            needed,
            coherence.value().trait_application(),
            values.type_data(coherence.value().subject()),
        ) else {
            return Ok(None);
        };

        Ok(Some(PartsImplementation {
            symbol,
            identity: self.identity_of(owner, cancellation)?,
            whole: GenericParameterSymbolId::Type(*whole),
            part: GenericParameterSymbolId::Type(part),
            application,
            needed,
            is_for_tuples: !self.implemented_traits(cancellation)?.value().constructs_from_parts(symbol),
        }))
    }
}

fn argument_of(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
    parameter: GenericParameterSymbolId,
) -> Option<GenericArgument> {
    values
        .generic_substitution_data(substitution)
        .bindings()
        .iter()
        .find(|binding| binding.parameter() == parameter)
        .map(|binding| binding.argument())
}

fn with_arguments(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
    argument: impl Fn(GenericParameterSymbolId) -> Option<GenericArgument>,
) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
    let data = values.generic_substitution_data(substitution);

    let arguments = data
        .bindings()
        .iter()
        .map(|binding| argument(binding.parameter()).unwrap_or_else(|| binding.argument()));

    let replaced = data
        .with_arguments(arguments)
        .unwrap_or_else(|cause| panic!("other types keep the shape of {data:?}: {cause:?}"));

    values.intern_generic_substitution(replaced)
}
