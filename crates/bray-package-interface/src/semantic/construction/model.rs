use bray_symbols::{IdMap, SemanticSymbol, SemanticValue};

use super::super::model::{
    InterfaceCallableInstanceId, InterfaceConstantTermId, InterfaceConstantValueId, InterfaceGenericSubstitutionId,
    InterfaceIds, InterfaceImplementationInstanceId, InterfaceSemanticRecordKind, InterfaceSemantics,
    InterfaceStaticReference, InterfaceTraitApplicationId, InterfaceTypeId,
};
use super::super::validation::{InterfaceTypeGraphError, interface_type_graph_depth};
use crate::InterfaceSymbolReference;

/// One artifact-local semantic table addressed by a fragment reference.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum InterfaceSemanticTableKind {
    GenericSubstitution,
    TraitApplication,
    CallableInstance,
    ImplementationInstance,
    Type,
    ConstantValue,
    ConstantTerm,
    Implementation,
    ConditionalOverlap,
    TargetDependency,
    AbiDependency,
    RuntimeRequirement,
    Provenance,
}

impl InterfaceSemanticTableKind {
    /// Returns the stable machine key for this semantic table category.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenericSubstitution => "generic_substitution",
            Self::TraitApplication => "trait_application",
            Self::CallableInstance => "callable_instance",
            Self::ImplementationInstance => "implementation_instance",
            Self::Type => "type",
            Self::ConstantValue => "constant_value",
            Self::ConstantTerm => "constant_term",
            Self::Implementation => "implementation",
            Self::ConditionalOverlap => "conditional_overlap",
            Self::TargetDependency => "target_dependency",
            Self::AbiDependency => "abi_dependency",
            Self::RuntimeRequirement => "runtime_requirement",
            Self::Provenance => "provenance",
        }
    }
}

/// Failure while committing independently built semantic fragments.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum InterfaceSemanticCommitError {
    /// A fragment reference has no package-wide replacement.
    MissingReference {
        table: InterfaceSemanticTableKind,
        reference: u32,
    },
    /// A fragment contains records that require whole-package construction.
    UnexpectedPackageRecord(InterfaceSemanticTableKind),
    /// Two fragments provide different records for one declaration-owned semantic key.
    ConflictingRecord {
        owner: InterfaceSymbolReference,
        kind: InterfaceSemanticRecordKind,
    },
    /// A fragment semantic table contains a recursive artifact-local reference.
    CyclicReference(InterfaceSemanticTableKind),
    /// Appending a fragment would exceed an artifact-local identity range.
    IdentityOverflow(InterfaceSemanticTableKind),
}

/// Package-wide replacements for one fragment's artifact-local semantic IDs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InterfaceSemanticIdRemap {
    substitutions: Box<[InterfaceGenericSubstitutionId]>,
    trait_applications: Box<[InterfaceTraitApplicationId]>,
    callable_instances: Box<[InterfaceCallableInstanceId]>,
    implementation_instances: Box<[InterfaceImplementationInstanceId]>,
    types: Box<[InterfaceTypeId]>,
    constant_values: Box<[InterfaceConstantValueId]>,
    constant_terms: Box<[InterfaceConstantTermId]>,
}

impl InterfaceSemanticIdRemap {
    /// Creates an empty remap for a fragment without value records.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces applied-declaration ID mappings in fragment table order.
    pub fn with_applications(
        mut self,
        substitutions: impl IntoIterator<Item = InterfaceGenericSubstitutionId>,
        trait_applications: impl IntoIterator<Item = InterfaceTraitApplicationId>,
        callable_instances: impl IntoIterator<Item = InterfaceCallableInstanceId>,
        implementation_instances: impl IntoIterator<Item = InterfaceImplementationInstanceId>,
    ) -> Self {
        self.substitutions = substitutions.into_iter().collect();
        self.trait_applications = trait_applications.into_iter().collect();
        self.callable_instances = callable_instances.into_iter().collect();
        self.implementation_instances = implementation_instances.into_iter().collect();

        self
    }

    /// Replaces value and dependency ID mappings in fragment table order.
    pub fn with_values(
        mut self,
        types: impl IntoIterator<Item = InterfaceTypeId>,
        constant_values: impl IntoIterator<Item = InterfaceConstantValueId>,
        constant_terms: impl IntoIterator<Item = InterfaceConstantTermId>,
    ) -> Self {
        self.types = types.into_iter().collect();
        self.constant_values = constant_values.into_iter().collect();
        self.constant_terms = constant_terms.into_iter().collect();

        self
    }

    pub(super) fn validate(&self, fragment: &InterfaceSemantics) -> Result<(), InterfaceSemanticCommitError> {
        let counts = [
            (
                fragment.substitutions.len(),
                self.substitutions.len(),
                InterfaceSemanticTableKind::GenericSubstitution,
            ),
            (
                fragment.trait_applications.len(),
                self.trait_applications.len(),
                InterfaceSemanticTableKind::TraitApplication,
            ),
            (
                fragment.callable_instances.len(),
                self.callable_instances.len(),
                InterfaceSemanticTableKind::CallableInstance,
            ),
            (
                fragment.implementation_instances.len(),
                self.implementation_instances.len(),
                InterfaceSemanticTableKind::ImplementationInstance,
            ),
            (fragment.types.len(), self.types.len(), InterfaceSemanticTableKind::Type),
            (
                fragment.constant_values.len(),
                self.constant_values.len(),
                InterfaceSemanticTableKind::ConstantValue,
            ),
            (
                fragment.constant_terms.len(),
                self.constant_terms.len(),
                InterfaceSemanticTableKind::ConstantTerm,
            ),
        ];

        for (records, mappings, table) in counts {
            if records != mappings {
                return Err(InterfaceSemanticCommitError::MissingReference {
                    table,
                    reference: u32::try_from(records.min(mappings)).unwrap_or(u32::MAX),
                });
            }
        }

        match interface_type_graph_depth(&fragment.types) {
            Ok(_) => {}
            Err(InterfaceTypeGraphError::MissingReference(reference)) => {
                return Err(InterfaceSemanticCommitError::MissingReference {
                    table: InterfaceSemanticTableKind::Type,
                    reference,
                });
            }
            Err(InterfaceTypeGraphError::Cycle(_)) => {
                return Err(InterfaceSemanticCommitError::CyclicReference(InterfaceSemanticTableKind::Type));
            }
        }

        Ok(())
    }
}

/// Renumbers every ID of a semantic value.
impl IdMap<InterfaceIds, InterfaceIds> for &InterfaceSemanticIdRemap {
    type Error = InterfaceSemanticCommitError;

    fn ty(&mut self, id: &InterfaceTypeId) -> Result<InterfaceTypeId, Self::Error> {
        mapped(&self.types, id.raw(), InterfaceSemanticTableKind::Type)
    }

    fn constant_value(&mut self, id: &InterfaceConstantValueId) -> Result<InterfaceConstantValueId, Self::Error> {
        mapped(&self.constant_values, id.raw(), InterfaceSemanticTableKind::ConstantValue)
    }

    fn constant_term(&mut self, id: &InterfaceConstantTermId) -> Result<InterfaceConstantTermId, Self::Error> {
        mapped(&self.constant_terms, id.raw(), InterfaceSemanticTableKind::ConstantTerm)
    }

    fn substitution(
        &mut self,
        id: &InterfaceGenericSubstitutionId,
    ) -> Result<InterfaceGenericSubstitutionId, Self::Error> {
        mapped(&self.substitutions, id.raw(), InterfaceSemanticTableKind::GenericSubstitution)
    }

    fn trait_application(
        &mut self,
        id: &InterfaceTraitApplicationId,
    ) -> Result<InterfaceTraitApplicationId, Self::Error> {
        mapped(&self.trait_applications, id.raw(), InterfaceSemanticTableKind::TraitApplication)
    }

    fn callable_instance(
        &mut self,
        id: &InterfaceCallableInstanceId,
    ) -> Result<InterfaceCallableInstanceId, Self::Error> {
        mapped(&self.callable_instances, id.raw(), InterfaceSemanticTableKind::CallableInstance)
    }

    fn implementation_instance(
        &mut self,
        id: &InterfaceImplementationInstanceId,
    ) -> Result<InterfaceImplementationInstanceId, Self::Error> {
        mapped(
            &self.implementation_instances,
            id.raw(),
            InterfaceSemanticTableKind::ImplementationInstance,
        )
    }

    fn implementation_requirement(
        &mut self,
        (subject, application): &(InterfaceTypeId, InterfaceTraitApplicationId),
    ) -> Result<(InterfaceTypeId, InterfaceTraitApplicationId), Self::Error> {
        Ok((self.ty(subject)?, self.trait_application(application)?))
    }

    fn symbol<S: SemanticSymbol>(
        &mut self,
        id: &InterfaceSymbolReference,
    ) -> Result<InterfaceSymbolReference, Self::Error> {
        // Interface references are Arc-backed.
        Ok(id.clone())
    }

    fn static_reference(&mut self, id: &InterfaceStaticReference) -> Result<InterfaceStaticReference, Self::Error> {
        id.map_ids(self)
    }
}

fn mapped<T: Copy>(
    mappings: &[T],
    reference: u32,
    table: InterfaceSemanticTableKind,
) -> Result<T, InterfaceSemanticCommitError> {
    mappings
        .get(reference as usize)
        .copied()
        .ok_or(InterfaceSemanticCommitError::MissingReference { table, reference })
}
