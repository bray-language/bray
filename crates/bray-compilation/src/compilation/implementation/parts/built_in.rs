//! The built-in implementations for types that get a trait from their parts.

use bray_binder::SymbolQueryProvider;
use bray_compiler_known::ImplementationHook;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, GenericArgument, GenericConstraintsQuery, GenericOwnerId,
    GenericSubstitutionId, ImplementationCoherenceQuery, ImplementationRequirementKey, ImplementationSymbolId,
    NamedTraitImplementationSymbolId, SemanticValueStore, SemanticValueStoreError, SymbolQueryRequest,
    TraitApplicationId, TraitSymbolId, TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, FactQueryError};

/// The built-in implementation of a trait for every type that gets it from its parts. Its one parameter stands for the
/// type, and its constraint on the parameter applies to each part.
///
/// The constraint also is what `@parts(...)` names. It can be a refinement of the trait, and the type then meets it.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct PartsImplementation {
    pub(super) symbol: ImplementationSymbolId,
    /// The parameter as its own argument.
    identity: GenericSubstitutionId,
    /// What a type implements, in terms of the parameter.
    application: TraitApplicationId,
    /// What each part has to implement, in terms of the parameter.
    needed: TraitApplicationId,
}

impl PartsImplementation {
    /// Returns the arguments of the implementation for one type.
    pub(super) fn arguments(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
        with_every_argument(values, self.identity, ty)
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

    /// Returns what a part of the type `ty` has to meet.
    pub(super) fn part_requirement(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<ImplementationRequirementKey, SemanticValueStoreError> {
        let needed = values.substitute_trait_application(self.needed, self.arguments(values, ty)?)?;

        Ok(ImplementationRequirementKey::new(ty, needed))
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
    /// Whether `implementation` is a built-in implementation for types that get its trait from their parts.
    pub(in crate::compilation) fn is_parts_implementation(&self, implementation: AnySymbolId) -> bool {
        self.available_compiler_known_symbols().symbol_implementation(implementation)
            == Some(ImplementationHook::TypeParts)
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

        match self.parts_implementation(definition, cancellation)? {
            Some(parts) => Ok(parts.part_requirement(values, subject)?.trait_application() == application),
            None => Ok(false),
        }
    }

    /// Returns the implementation for the types whose `@parts(...)` names `definition`, if a type can have that from its
    /// parts.
    pub(in crate::compilation) fn parts_implementation(
        &self,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<PartsImplementation>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let values = self.semantic_value_store()?;

        for symbol in self
            .available_compiler_known_symbols()
            .implementation_symbols::<NamedTraitImplementationSymbolId>(ImplementationHook::TypeParts)
            .map(ImplementationSymbolId::from)
        {
            let needed = self.needed_of_parts(symbol, cancellation)?;

            if values.trait_application_data(needed).definition() != definition {
                continue;
            }

            let coherence = context
                .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(symbol))
                .map_err(binding_query_error)?;

            let application = coherence
                .value()
                .trait_application()
                .expect("a built-in implementation has a trait");

            let owner = GenericOwnerId::try_new(symbol.into_any()).expect("an implementation can be generic");

            return Ok(Some(PartsImplementation {
                symbol,
                identity: self.identity_of(owner, cancellation)?,
                application,
                needed,
            }));
        }

        Ok(None)
    }

    /// Returns what a built-in implementation for types with parts asks of each part, in terms of its parameter.
    fn needed_of_parts(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TraitApplicationId, FactQueryError> {
        let owner = GenericOwnerId::try_new(implementation.into_any()).expect("an implementation can be generic");

        let constraints = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        // A refinement also states the trait that it refines, after itself.
        let (_, application) = constraints
            .value()
            .constraints()
            .first()
            .and_then(|constraint| constraint.trait_satisfaction_requirement())
            .expect("an implementation for types with parts asks each part for a trait");

        Ok(application)
    }

    /// Returns what `@parts(...)` names to get a built-in implementation for types with parts.
    pub(in crate::compilation::implementation) fn named_for_parts(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TraitSymbolId, FactQueryError> {
        let needed = self.needed_of_parts(implementation, cancellation)?;

        Ok(self.semantic_value_store()?.trait_application_data(needed).definition())
    }
}

/// Returns the type that the arguments of a built-in implementation for types with parts stand for. The substitution of
/// a member also binds the trait's parameters, and they name the same type.
pub(in crate::compilation::implementation) fn whole_type(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
) -> TypeId {
    let data = values.generic_substitution_data(substitution);

    let mut arguments = data.bindings().iter().map(|binding| binding.argument());

    let Some(GenericArgument::Type(whole)) = arguments.next() else {
        panic!("the parameter of an implementation for types with parts is a type: {data:?}");
    };

    assert!(
        arguments.all(|argument| argument == GenericArgument::Type(whole)),
        "every parameter of an implementation for types with parts names the same type: {data:?}"
    );

    whole
}

pub(super) fn with_every_argument(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
    ty: TypeId,
) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
    let data = values.generic_substitution_data(substitution);

    let replaced = data
        .with_arguments(data.bindings().iter().map(|_| GenericArgument::Type(ty)))
        .unwrap_or_else(|cause| panic!("the arguments of a part keep the shape of {data:?}: {cause:?}"));

    values.intern_generic_substitution(replaced)
}
