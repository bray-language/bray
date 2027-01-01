use std::collections::BTreeMap;

use crate::semantic::model::{
    InterfaceAbiDependency, InterfaceCallFacts, InterfaceCallableContract, InterfaceCallableInstance,
    InterfaceCallableParameterDefault, InterfaceCallableSignature, InterfaceConstantTerm, InterfaceConstantValue,
    InterfaceConstraint, InterfaceDeclarationTemplate, InterfaceDeclaredType, InterfaceGenericDeclaration,
    InterfaceGenericNeeds, InterfaceGenericSubstitution, InterfaceImplementationInstance,
    InterfaceImplementationRecord, InterfacePredicateDefinition, InterfaceRuntimeRequirement, InterfaceSemantics,
    InterfaceTargetPropertyDependency, InterfaceTraitApplication, InterfaceTraitRefinement, InterfaceType,
    InterfaceTypeRepresentation, InterfaceTypeRequirements, ValueTable,
};

pub(super) struct RecordSet<T> {
    values: BTreeMap<u32, T>,
}

impl<T> RecordSet<T> {
    pub(super) const fn new() -> Self {
        Self { values: BTreeMap::new() }
    }

    pub(super) fn insert(&mut self, index: u32, value: T) {
        self.values.insert(index, value);
    }

    pub(super) const fn values(&self) -> &BTreeMap<u32, T> {
        &self.values
    }

    /// Returns the records in the order of their indexes, for a table that no ID refers to.
    fn into_records(self) -> Vec<T> {
        self.values.into_values().collect()
    }

    fn into_table(self) -> ValueTable<T> {
        ValueTable::from_selected(self.values)
    }
}

pub(super) struct SelectedRecords {
    pub(super) type_representations: RecordSet<InterfaceTypeRepresentation>,
    pub(super) substitutions: RecordSet<InterfaceGenericSubstitution>,
    pub(super) trait_applications: RecordSet<InterfaceTraitApplication>,
    pub(super) callable_instances: RecordSet<InterfaceCallableInstance>,
    pub(super) implementation_instances: RecordSet<InterfaceImplementationInstance>,
    pub(super) types: RecordSet<InterfaceType>,
    pub(super) constant_values: RecordSet<InterfaceConstantValue>,
    pub(super) constant_terms: RecordSet<InterfaceConstantTerm>,
    pub(super) constraints: RecordSet<InterfaceConstraint>,
    pub(super) callable_signatures: RecordSet<InterfaceCallableSignature>,
    pub(super) callable_contracts: RecordSet<InterfaceCallableContract>,
    pub(super) call_facts: RecordSet<InterfaceCallFacts>,
    pub(super) type_requirements: RecordSet<InterfaceTypeRequirements>,
    pub(super) trait_refinements: RecordSet<InterfaceTraitRefinement>,
    pub(super) generic_needs: RecordSet<InterfaceGenericNeeds>,
    pub(super) generic_declarations: RecordSet<InterfaceGenericDeclaration>,
    pub(super) callable_parameter_defaults: RecordSet<InterfaceCallableParameterDefault>,
    pub(super) predicate_definitions: RecordSet<InterfacePredicateDefinition>,
    pub(super) declared_types: RecordSet<InterfaceDeclaredType>,
    pub(super) implementations: RecordSet<InterfaceImplementationRecord>,
    pub(super) target_dependencies: RecordSet<InterfaceTargetPropertyDependency>,
    pub(super) abi_dependencies: RecordSet<InterfaceAbiDependency>,
    pub(super) runtime_requirements: RecordSet<InterfaceRuntimeRequirement>,
    pub(super) declaration_templates: RecordSet<InterfaceDeclarationTemplate>,
}

impl SelectedRecords {
    pub(super) const fn new() -> Self {
        Self {
            type_representations: RecordSet::new(),
            substitutions: RecordSet::new(),
            trait_applications: RecordSet::new(),
            callable_instances: RecordSet::new(),
            implementation_instances: RecordSet::new(),
            types: RecordSet::new(),
            constant_values: RecordSet::new(),
            constant_terms: RecordSet::new(),
            constraints: RecordSet::new(),
            callable_signatures: RecordSet::new(),
            callable_contracts: RecordSet::new(),
            call_facts: RecordSet::new(),
            type_requirements: RecordSet::new(),
            trait_refinements: RecordSet::new(),
            generic_needs: RecordSet::new(),
            generic_declarations: RecordSet::new(),
            callable_parameter_defaults: RecordSet::new(),
            predicate_definitions: RecordSet::new(),
            declared_types: RecordSet::new(),
            implementations: RecordSet::new(),
            target_dependencies: RecordSet::new(),
            abi_dependencies: RecordSet::new(),
            runtime_requirements: RecordSet::new(),
            declaration_templates: RecordSet::new(),
        }
    }

    pub(super) fn into_semantics(self) -> InterfaceSemantics {
        InterfaceSemantics {
            substitutions: self.substitutions.into_table(),
            trait_applications: self.trait_applications.into_table(),
            callable_instances: self.callable_instances.into_table(),
            implementation_instances: self.implementation_instances.into_table(),
            types: self.types.into_table(),
            constant_values: self.constant_values.into_table(),
            constant_terms: self.constant_terms.into_table(),
            constraints: self.constraints.into_records(),
            callable_contracts: self.callable_contracts.into_records(),
            call_facts: self.call_facts.into_records(),
            type_requirements: self.type_requirements.into_records(),
            trait_refinements: self.trait_refinements.into_records(),
            generic_needs: self.generic_needs.into_records(),
            callable_signatures: self.callable_signatures.into_records(),
            generic_declarations: self.generic_declarations.into_records(),
            callable_parameter_defaults: self.callable_parameter_defaults.into_records(),
            predicate_definitions: self.predicate_definitions.into_records(),
            declared_types: self.declared_types.into_records(),
            type_representations: self.type_representations.into_records(),
            declaration_templates: self.declaration_templates.into_records(),
            implementations: self.implementations.into_records(),
            conditional_overlaps: Vec::new(),
            target_dependencies: self.target_dependencies.into_records(),
            abi_dependencies: self.abi_dependencies.into_records(),
            runtime_requirements: self.runtime_requirements.into_records(),
            provenance: Vec::new(),
        }
    }
}
