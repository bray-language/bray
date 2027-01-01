use bray_symbols::{
    CallableInstanceId, ConstantTermId, ConstantValueId, GenericSubstitutionId, ImplementationInstanceId,
    ImplementationSubject, ImplementationSymbolId, SemanticValue, SymbolIds, TraitApplicationId, TypeId,
};

use crate::{
    InterfaceCallableInstanceId, InterfaceConstantTermId, InterfaceConstantValueId, InterfaceGenericSubstitutionId,
    InterfaceIds, InterfaceImplementationInstanceId, InterfaceSemantics, InterfaceTraitApplicationId, InterfaceTypeId,
};

use super::common::{finish_table, invalid_symbol, resolve_symbol};
use super::{
    ImportedGenericDeclaration, ImportedImplementation, ImportedRuntimeRequirement, ImportedSemantics,
    InterfaceSemanticInternError, InterfaceSymbolResolver, InternState,
};
use crate::semantic::model::ImportedTargetProperty;

impl InternState<'_> {
    pub(super) fn finish(
        self,
        semantics: InterfaceSemantics,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<ImportedSemantics, InterfaceSemanticInternError> {
        let constraints = self.convert_records(&semantics.constraints, symbols)?;
        let callable_signatures = self.convert_records(&semantics.callable_signatures, symbols)?;

        let generic_declarations = self.convert_generic_declarations(&semantics, symbols, &constraints)?;

        let callable_parameter_defaults = self.convert_records(&semantics.callable_parameter_defaults, symbols)?;

        let predicate_definitions = self.convert_records(&semantics.predicate_definitions, symbols)?;
        let declared_types = self.convert_records(&semantics.declared_types, symbols)?;
        let type_representations = self.convert_records(&semantics.type_representations, symbols)?;

        let callable_contracts = self.convert_records(&semantics.callable_contracts, symbols)?;
        let call_facts = self.convert_records(&semantics.call_facts, symbols)?;
        let type_requirements = self.convert_records(&semantics.type_requirements, symbols)?;
        let trait_refinements = self.convert_records(&semantics.trait_refinements, symbols)?;
        let generic_needs = self.convert_records(&semantics.generic_needs, symbols)?;
        let target_dependencies = self.convert_records(&semantics.target_dependencies, symbols)?;

        let implementations =
            self.convert_implementations(&semantics, symbols, &generic_declarations, &target_dependencies)?;

        let abi_dependencies = self.convert_records(&semantics.abi_dependencies, symbols)?;
        let runtime_requirements = self.convert_runtime_requirements(&semantics, symbols)?;
        let declaration_templates = self.convert_declaration_templates(&semantics, symbols)?;

        Ok(ImportedSemantics {
            interface_semantics: semantics,
            types: finish_table(self.types)?,
            constant_values: finish_table(self.constant_values)?,
            constant_terms: finish_table(self.constant_terms)?,
            trait_applications: finish_table(self.trait_applications)?,
            substitutions: finish_table(self.substitutions)?,
            implementation_instances: finish_table(self.implementation_instances)?,
            callable_instances: finish_table(self.callable_instances)?,
            callable_signatures,
            generic_declarations,
            callable_parameter_defaults,
            predicate_definitions,
            declared_types,
            type_representations,
            declaration_templates,
            constraints,
            callable_contracts,
            call_facts,
            type_requirements,
            trait_refinements,
            generic_needs,
            implementations,
            target_dependencies,
            abi_dependencies,
            runtime_requirements,
        })
    }

    /// Interns a record whose referenced values are all interned.
    pub(super) fn convert_record<T: SemanticValue<InterfaceIds>>(
        &self,
        record: &T,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<T::Mapped<SymbolIds>, InterfaceSemanticInternError> {
        self.convert_value(record, symbols)?
            .ok_or(InterfaceSemanticInternError::UnresolvedValueGraph)
    }

    pub(super) fn convert_records<T: SemanticValue<InterfaceIds>>(
        &self,
        records: &[T],
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<Vec<T::Mapped<SymbolIds>>, InterfaceSemanticInternError> {
        records.iter().map(|record| self.convert_record(record, symbols)).collect()
    }

    pub(super) fn convert_implementations(
        &self,
        semantics: &InterfaceSemantics,
        symbols: &impl InterfaceSymbolResolver,
        generic_declarations: &[ImportedGenericDeclaration],
        target_dependencies: &[ImportedTargetProperty],
    ) -> Result<Vec<ImportedImplementation>, InterfaceSemanticInternError> {
        semantics
            .implementations
            .iter()
            .map(|input| {
                let record = self.convert_record(input, symbols)?;

                let (implementation, trait_application) = (record.implementation, record.trait_application);

                if matches!(implementation, ImplementationSymbolId::Inherent(_)) != trait_application.is_none() {
                    return Err(invalid_symbol(&input.implementation));
                }

                let subject = ImplementationSubject::new(record.subject);

                let owner = implementation.into_any();

                let generic = generic_declarations
                    .iter()
                    .find(|declaration| declaration.owner.symbol() == owner)
                    .map(|declaration| declaration.declaration.clone())
                    .expect("a selected implementation comes with its generic declaration");

                // Header semantics retain shallow copies of shared semantic values independently.
                let target_dependencies = target_dependencies
                    .iter()
                    .filter(|dependency| dependency.owner == owner)
                    .map(|dependency| dependency.dependency)
                    .collect::<Vec<_>>()
                    .into();

                Ok(ImportedImplementation {
                    implementation,
                    subject,
                    trait_application,
                    trait_self: record.trait_self,
                    generic,
                    target_dependencies,
                })
            })
            .collect()
    }

    pub(super) fn convert_runtime_requirements(
        &self,
        semantics: &InterfaceSemantics,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<Vec<ImportedRuntimeRequirement>, InterfaceSemanticInternError> {
        semantics
            .runtime_requirements
            .iter()
            .map(|input| {
                // Runtime requirements and frame identities use shared immutable storage, so
                // these clones are shallow.
                let requirements = input.requirements.clone();

                Ok(ImportedRuntimeRequirement {
                    owner: resolve_symbol(symbols, &input.owner)?,
                    frames: input.frames.clone(),
                    requirements,
                })
            })
            .collect()
    }

    pub(super) fn type_id(&self, id: InterfaceTypeId) -> Option<TypeId> {
        self.types.get(id.raw()).copied().flatten()
    }

    pub(super) fn constant_value_id(&self, id: InterfaceConstantValueId) -> Option<ConstantValueId> {
        self.constant_values.get(id.raw()).copied().flatten()
    }

    pub(super) fn constant_term_id(&self, id: InterfaceConstantTermId) -> Option<ConstantTermId> {
        self.constant_terms.get(id.raw()).copied().flatten()
    }

    pub(super) fn substitution_id(&self, id: InterfaceGenericSubstitutionId) -> Option<GenericSubstitutionId> {
        self.substitutions.get(id.raw()).copied().flatten()
    }

    pub(super) fn trait_application_id(&self, id: InterfaceTraitApplicationId) -> Option<TraitApplicationId> {
        self.trait_applications.get(id.raw()).copied().flatten()
    }

    pub(super) fn callable_instance_id(&self, id: InterfaceCallableInstanceId) -> Option<CallableInstanceId> {
        self.callable_instances.get(id.raw()).copied().flatten()
    }

    pub(super) fn implementation_instance_id(
        &self,
        id: InterfaceImplementationInstanceId,
    ) -> Option<ImplementationInstanceId> {
        self.implementation_instances.get(id.raw()).copied().flatten()
    }
}
