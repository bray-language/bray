use std::collections::BTreeMap;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_symbols::{
    AnySymbolId, GenericSubstitutionData, GenericSubstitutionId, ImplementationCoherenceQuery, ImplementationSymbolId,
    SelfTypeContext, SymbolQueryRequest, TypeId,
};

use super::super::super::binder::{CompilationBindingContext, binding_query_error};
use super::super::super::substitution::open_named_type;
use super::super::specialization::ConcreteCodegenInstance;
use crate::compilation::implementation::contextual_owner;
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
        let mut arguments = self.instance_arguments(instance, cancellation)?;
        let mut callables = BTreeMap::new();

        for demand in bray_codegen::demanded_callable_instances_for_mir(unit) {
            let reference = demand.reference();

            let callable = arguments.callable(reference.instance())?;

            let concrete = bray_ir::MirCallableReference::new(callable, reference.abi());

            if concrete != reference {
                callables.insert(reference, concrete);
            }
        }

        Ok(callables)
    }

    /// Returns the substitution that gives `Self` its meaning in the code of an instance. In the code of a trait it also
    /// has what satisfies the constraints of the trait, which only the implementation knows.
    pub(in crate::compilation::product) fn codegen_instance_contextual_self(
        &self,
        instance: &ConcreteCodegenInstance,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, CodegenPreparationError> {
        let values = self.semantic_value_store()?;

        let declaration = match (instance.callable_instance(), instance.substitution()) {
            (Some(callable), _) => Some(callable.definition().symbol()),
            (None, Some(substitution)) => Some(values.generic_substitution_data(substitution).owner().symbol()),
            (None, None) => None,
        };

        if let Some(witness) = instance.contextual_self_witness() {
            let context = match declaration {
                Some(declaration) => self.self_context(declaration, cancellation)?,
                None => None,
            };

            return Ok(Some(self.trait_self(context, witness, cancellation)?));
        }

        match declaration {
            Some(declaration) => self.declared_contextual_self(declaration, instance.substitution(), cancellation),
            None => Ok(None),
        }
    }

    fn self_context(
        &self,
        declaration: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<SelfTypeContext>, FactQueryError> {
        match SelfTypeContext::try_new(declaration) {
            Some(context) => Ok(Some(context)),
            None => self
                .binding_context(cancellation)?
                .enclosing_self_type_context(declaration)
                .map_err(binding_query_error),
        }
    }

    /// Returns the substitution that gives `Self` its meaning in a declaration that isn't in a trait.
    pub(super) fn declared_contextual_self(
        &self,
        declaration: AnySymbolId,
        substitution: Option<GenericSubstitutionId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, CodegenPreparationError> {
        let binding_context = &self.binding_context(cancellation)?;
        let values = binding_context.semantic_values();

        let Some(context) = self.self_context(declaration, cancellation)? else {
            return Ok(None);
        };

        let subject = match context {
            SelfTypeContext::NamedType(definition) => open_named_type(binding_context, definition)?,
            SelfTypeContext::Implementation(implementation) => implementation_subject(binding_context, implementation)?,
            SelfTypeContext::Trait(_) => {
                return Err(ProductQueryFailure::missing(
                    ProductQueryContext::Symbol(declaration),
                    ProductDataKind::ContextualSelfWitness,
                )
                .into());
            }
        };

        let subject = match substitution {
            Some(substitution) => values
                .substitute_type(subject, substitution)
                .map_err(FactQueryError::SemanticValueStore)?,
            None => subject,
        };

        let substitution = GenericSubstitutionData::try_new(contextual_owner(context), [], [])
            .expect("no arguments fit no parameters")
            .with_contextual_self(context, subject);

        values
            .intern_generic_substitution(substitution)
            .map(Some)
            .map_err(|error| FactQueryError::SemanticValueStore(error).into())
    }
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
