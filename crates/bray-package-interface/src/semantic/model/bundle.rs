use super::{
    InterfaceAbiDependency, InterfaceCallFacts, InterfaceCallableContract, InterfaceCallableInstance,
    InterfaceCallableParameterDefault, InterfaceCallableSignature, InterfaceConditionalOverlap, InterfaceConstantTerm,
    InterfaceConstantValue, InterfaceConstraint, InterfaceDeclarationTemplate, InterfaceDeclaredType,
    InterfaceGenericDeclaration, InterfaceGenericNeeds, InterfaceGenericSubstitution, InterfaceImplementationInstance,
    InterfaceImplementationRecord, InterfacePredicateDefinition, InterfaceRuntimeRequirement, InterfaceSemanticRecord,
    InterfaceSemanticRecordKind, InterfaceSourceProvenance, InterfaceTargetPropertyDependency,
    InterfaceTraitApplication, InterfaceTraitRefinement, InterfaceType, InterfaceTypeRepresentation,
    InterfaceTypeRequirements, ValueTable,
};
use crate::InterfaceSymbolReference;

/// Complete immutable semantic record tables ready for package-interface encoding.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct InterfaceSemantics {
    pub(crate) substitutions: ValueTable<InterfaceGenericSubstitution>,
    pub(crate) trait_applications: ValueTable<InterfaceTraitApplication>,
    pub(crate) callable_instances: ValueTable<InterfaceCallableInstance>,
    pub(crate) implementation_instances: ValueTable<InterfaceImplementationInstance>,
    pub(crate) types: ValueTable<InterfaceType>,
    pub(crate) constant_values: ValueTable<InterfaceConstantValue>,
    pub(crate) constant_terms: ValueTable<InterfaceConstantTerm>,
    pub(crate) constraints: Vec<InterfaceConstraint>,
    pub(crate) callable_contracts: Vec<InterfaceCallableContract>,
    pub(crate) call_facts: Vec<InterfaceCallFacts>,
    pub(crate) type_requirements: Vec<InterfaceTypeRequirements>,
    pub(crate) trait_refinements: Vec<InterfaceTraitRefinement>,
    pub(crate) generic_needs: Vec<InterfaceGenericNeeds>,
    pub(crate) callable_signatures: Vec<InterfaceCallableSignature>,
    pub(crate) generic_declarations: Vec<InterfaceGenericDeclaration>,
    pub(crate) callable_parameter_defaults: Vec<InterfaceCallableParameterDefault>,
    pub(crate) predicate_definitions: Vec<InterfacePredicateDefinition>,
    pub(crate) declared_types: Vec<InterfaceDeclaredType>,
    pub(crate) type_representations: Vec<InterfaceTypeRepresentation>,
    pub(crate) declaration_templates: Vec<InterfaceDeclarationTemplate>,
    pub(crate) implementations: Vec<InterfaceImplementationRecord>,
    pub(crate) conditional_overlaps: Vec<InterfaceConditionalOverlap>,
    pub(crate) target_dependencies: Vec<InterfaceTargetPropertyDependency>,
    pub(crate) abi_dependencies: Vec<InterfaceAbiDependency>,
    pub(crate) runtime_requirements: Vec<InterfaceRuntimeRequirement>,
    pub(crate) provenance: Vec<InterfaceSourceProvenance>,
}

impl InterfaceSemantics {
    /// Creates an empty semantic record bundle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces substitutions and applied declaration instances.
    pub fn with_applications(
        mut self,
        substitutions: impl IntoIterator<Item = InterfaceGenericSubstitution>,
        trait_applications: impl IntoIterator<Item = InterfaceTraitApplication>,
        callable_instances: impl IntoIterator<Item = InterfaceCallableInstance>,
        implementation_instances: impl IntoIterator<Item = InterfaceImplementationInstance>,
    ) -> Self {
        self.substitutions = substitutions.into_iter().collect();
        self.trait_applications = trait_applications.into_iter().collect();
        self.callable_instances = callable_instances.into_iter().collect();
        self.implementation_instances = implementation_instances.into_iter().collect();

        self
    }

    /// Replaces canonical types, constants, and portable dependency contracts.
    pub fn with_values(
        mut self,
        types: impl IntoIterator<Item = InterfaceType>,
        constant_values: impl IntoIterator<Item = InterfaceConstantValue>,
        constant_terms: impl IntoIterator<Item = InterfaceConstantTerm>,
    ) -> Self {
        self.types = types.into_iter().collect();
        self.constant_values = constant_values.into_iter().collect();
        self.constant_terms = constant_terms.into_iter().collect();

        self
    }

    /// Replaces declaration-owned constraint and callable-contract semantics.
    pub fn with_contracts(
        mut self,
        constraints: impl IntoIterator<Item = InterfaceConstraint>,
        callable_contracts: impl IntoIterator<Item = InterfaceCallableContract>,
    ) -> Self {
        self.constraints = constraints.into_iter().collect();
        self.callable_contracts = callable_contracts.into_iter().collect();

        self
    }

    /// Replaces what callers know about visible bodies, in canonical owner order.
    pub fn with_call_facts(mut self, call_facts: impl IntoIterator<Item = InterfaceCallFacts>) -> Self {
        self.call_facts = call_facts.into_iter().collect();

        self
    }

    /// Replaces what is true of every value of types, in canonical owner order.
    pub fn with_type_requirements(
        mut self,
        type_requirements: impl IntoIterator<Item = InterfaceTypeRequirements>,
    ) -> Self {
        self.type_requirements = type_requirements.into_iter().collect();

        self
    }

    /// Replaces the trait applications that refinements refine, in canonical owner order.
    pub fn with_trait_refinements(
        mut self,
        trait_refinements: impl IntoIterator<Item = InterfaceTraitRefinement>,
    ) -> Self {
        self.trait_refinements = trait_refinements.into_iter().collect();

        self
    }

    /// Replaces what the bodies of generic callables need from their arguments, in canonical owner order.
    pub fn with_generic_needs(mut self, generic_needs: impl IntoIterator<Item = InterfaceGenericNeeds>) -> Self {
        self.generic_needs = generic_needs.into_iter().collect();

        self
    }

    /// Replaces source-independent declaration signature, default, and predicate semantics.
    pub fn with_declarations(
        mut self,
        callable_signatures: impl IntoIterator<Item = InterfaceCallableSignature>,
        generic_declarations: impl IntoIterator<Item = InterfaceGenericDeclaration>,
        callable_parameter_defaults: impl IntoIterator<Item = InterfaceCallableParameterDefault>,
        predicate_definitions: impl IntoIterator<Item = InterfacePredicateDefinition>,
    ) -> Self {
        self.callable_signatures = callable_signatures.into_iter().collect();
        self.generic_declarations = generic_declarations.into_iter().collect();
        self.callable_parameter_defaults = callable_parameter_defaults.into_iter().collect();
        self.predicate_definitions = predicate_definitions.into_iter().collect();

        self
    }

    /// Replaces declared type representation contracts in canonical owner order.
    pub fn with_type_representations(
        mut self,
        type_representations: impl IntoIterator<Item = InterfaceTypeRepresentation>,
    ) -> Self {
        self.type_representations = type_representations.into_iter().collect();

        self
    }

    /// Replaces declaration-owned checked types in canonical owner order.
    pub fn with_declared_types(mut self, declared_types: impl IntoIterator<Item = InterfaceDeclaredType>) -> Self {
        self.declared_types = declared_types.into_iter().collect();

        self
    }

    /// Replaces declaration-owned checked templates in canonical owner order.
    pub fn with_templates(
        mut self,
        declaration_templates: impl IntoIterator<Item = InterfaceDeclarationTemplate>,
    ) -> Self {
        self.declaration_templates = declaration_templates.into_iter().collect();

        self
    }

    /// Replaces implementation and conditional overlap semantics.
    pub fn with_implementations(
        mut self,
        implementations: impl IntoIterator<Item = InterfaceImplementationRecord>,
        conditional_overlaps: impl IntoIterator<Item = InterfaceConditionalOverlap>,
    ) -> Self {
        self.implementations = implementations.into_iter().collect();
        self.conditional_overlaps = conditional_overlaps.into_iter().collect();

        self
    }

    /// Replaces target and ABI compatibility semantics.
    pub fn with_target_dependencies(
        mut self,
        target_dependencies: impl IntoIterator<Item = InterfaceTargetPropertyDependency>,
        abi_dependencies: impl IntoIterator<Item = InterfaceAbiDependency>,
    ) -> Self {
        self.target_dependencies = target_dependencies.into_iter().collect();
        self.abi_dependencies = abi_dependencies.into_iter().collect();

        self
    }

    /// Replaces portable runtime compatibility requirements in canonical owner order.
    pub fn with_runtime_requirements(
        mut self,
        runtime_requirements: impl IntoIterator<Item = InterfaceRuntimeRequirement>,
    ) -> Self {
        self.runtime_requirements = runtime_requirements.into_iter().collect();

        self
    }

    /// Replaces optional source provenance excluded from semantic identity.
    pub fn with_provenance(mut self, provenance: impl IntoIterator<Item = InterfaceSourceProvenance>) -> Self {
        self.provenance = provenance.into_iter().collect();

        self
    }

    /// Returns the canonical semantic type table.
    pub fn types(&self) -> &[InterfaceType] {
        self.types.values()
    }

    /// Returns the canonical constant value table.
    pub fn constant_values(&self) -> &[InterfaceConstantValue] {
        self.constant_values.values()
    }

    /// Returns the canonical constant term table.
    pub fn constant_terms(&self) -> &[InterfaceConstantTerm] {
        self.constant_terms.values()
    }

    /// Returns generic constraints in canonical owner and ordinal order.
    pub fn constraints(&self) -> &[InterfaceConstraint] {
        &self.constraints
    }

    /// Returns callable contracts in canonical owner order.
    pub fn callable_contracts(&self) -> &[InterfaceCallableContract] {
        &self.callable_contracts
    }

    /// Returns what callers know about visible bodies, in canonical owner order.
    pub fn call_facts(&self) -> &[InterfaceCallFacts] {
        &self.call_facts
    }

    /// Returns what is true of every value of types, in canonical owner order.
    pub fn type_requirements(&self) -> &[InterfaceTypeRequirements] {
        &self.type_requirements
    }

    /// Returns the trait applications that refinements refine, in canonical owner order.
    pub fn trait_refinements(&self) -> &[InterfaceTraitRefinement] {
        &self.trait_refinements
    }

    /// Returns what the bodies of generic callables need from their arguments, in canonical owner order.
    pub fn generic_needs(&self) -> &[InterfaceGenericNeeds] {
        &self.generic_needs
    }

    /// Returns callable signatures in canonical owner order.
    pub fn callable_signatures(&self) -> &[InterfaceCallableSignature] {
        &self.callable_signatures
    }

    /// Returns generic declarations in canonical owner order.
    pub fn generic_declarations(&self) -> &[InterfaceGenericDeclaration] {
        &self.generic_declarations
    }

    /// Returns callable parameter defaults in canonical parameter order.
    pub fn callable_parameter_defaults(&self) -> &[InterfaceCallableParameterDefault] {
        &self.callable_parameter_defaults
    }

    /// Returns predicate definition states in canonical owner order.
    pub fn predicate_definitions(&self) -> &[InterfacePredicateDefinition] {
        &self.predicate_definitions
    }

    /// Returns declared type representation contracts in canonical owner order.
    pub fn type_representations(&self) -> &[InterfaceTypeRepresentation] {
        &self.type_representations
    }

    /// Returns declaration-owned checked types in canonical owner order.
    pub fn declared_types(&self) -> &[InterfaceDeclaredType] {
        &self.declared_types
    }

    /// Returns declaration-owned template semantics in canonical owner order.
    pub fn declaration_templates(&self) -> &[InterfaceDeclarationTemplate] {
        &self.declaration_templates
    }

    /// Returns public implementation records in canonical order.
    pub fn implementations(&self) -> &[InterfaceImplementationRecord] {
        &self.implementations
    }

    /// Returns the implementations that overlap apart from a constraint, in canonical order.
    pub fn conditional_overlaps(&self) -> &[InterfaceConditionalOverlap] {
        &self.conditional_overlaps
    }

    /// Returns target-property dependencies in canonical record order.
    pub fn target_dependencies(&self) -> &[InterfaceTargetPropertyDependency] {
        &self.target_dependencies
    }

    /// Returns ABI dependencies in canonical symbol order.
    pub fn abi_dependencies(&self) -> &[InterfaceAbiDependency] {
        &self.abi_dependencies
    }

    /// Returns portable runtime compatibility requirements in canonical owner order.
    pub fn runtime_requirements(&self) -> &[InterfaceRuntimeRequirement] {
        &self.runtime_requirements
    }

    /// Returns optional source provenance.
    pub fn provenance(&self) -> &[InterfaceSourceProvenance] {
        &self.provenance
    }

    /// Returns the directory of the records that symbols own, in canonical order.
    ///
    /// # Panics
    ///
    /// Panics when a record belongs to a symbol of another package. Validated semantics have no such record.
    pub fn semantic_directory(&self) -> Vec<InterfaceSemanticRecord> {
        let mut entries = Vec::new();

        self.visit_record_owners(|owner, kind, index| {
            let InterfaceSymbolReference::Local(owner) = *owner else {
                panic!("an interface describes only its own symbols: {kind:?} record {index} belongs to {owner:?}");
            };

            entries.push(InterfaceSemanticRecord { owner, kind, record: checked_record(index) });
        });

        entries.sort_unstable();

        entries
    }

    /// Visits the owner of each record that a symbol owns.
    pub(crate) fn visit_record_owners(
        &self,
        mut visit: impl FnMut(&InterfaceSymbolReference, InterfaceSemanticRecordKind, usize),
    ) {
        use InterfaceSemanticRecordKind as Kind;

        for (index, record) in self.constraints.iter().enumerate() {
            visit(&record.owner, Kind::GenericConstraint, index);
        }

        for (index, record) in self.callable_contracts.iter().enumerate() {
            visit(&record.owner, Kind::CallableContracts, index);
        }

        for (index, record) in self.call_facts.iter().enumerate() {
            visit(&record.owner, Kind::CallFacts, index);
        }

        for (index, record) in self.type_requirements.iter().enumerate() {
            visit(&record.owner, Kind::TypeRequirements, index);
        }

        for (index, record) in self.trait_refinements.iter().enumerate() {
            visit(&record.owner, Kind::TraitRefinement, index);
        }

        for (index, record) in self.generic_needs.iter().enumerate() {
            visit(&record.owner, Kind::GenericNeeds, index);
        }

        for (index, record) in self.callable_signatures.iter().enumerate() {
            visit(&record.owner, Kind::CallableSignature, index);
        }

        for (index, record) in self.generic_declarations.iter().enumerate() {
            visit(&record.owner, Kind::GenericDeclaration, index);
        }

        for (index, record) in self.callable_parameter_defaults.iter().enumerate() {
            visit(&record.parameter, Kind::CallableParameterDefault, index);
        }

        for (index, record) in self.predicate_definitions.iter().enumerate() {
            visit(&record.signature().owner(), Kind::PredicateDefinition, index);
        }

        for (index, record) in self.type_representations.iter().enumerate() {
            visit(&record.subject(), Kind::TypeRepresentation, index);
        }

        for (index, record) in self.declared_types.iter().enumerate() {
            visit(&record.owner, Kind::DeclaredType, index);
        }

        for (index, record) in self.declaration_templates.iter().enumerate() {
            visit(record.owner(), Kind::DeclarationTemplate, index);
        }

        for (index, record) in self.implementations.iter().enumerate() {
            visit(&record.implementation, Kind::Implementation, index);
        }

        for (index, record) in self.target_dependencies.iter().enumerate() {
            visit(&record.owner, Kind::TargetProperty, index);
        }

        for (index, record) in self.abi_dependencies.iter().enumerate() {
            visit(&record.symbol, Kind::Abi, index);
        }

        for (index, record) in self.runtime_requirements.iter().enumerate() {
            visit(&record.owner, Kind::Runtime, index);
        }
    }
}

fn checked_record(index: usize) -> u32 {
    match u32::try_from(index) {
        Ok(index) => index,
        Err(_) => unreachable!("validated interface record counts fit the wire representation"),
    }
}
