use super::model::SelectedRecords;
use crate::InterfaceValidationError;
use crate::implementation::selected_index;
use crate::semantic::model::{
    InterfaceCallableInstanceId, InterfaceConstantTermId, InterfaceConstantValueId, InterfaceGenericSubstitutionId,
    InterfaceImplementationInstanceId, InterfaceTraitApplicationId, InterfaceTypeId, RenumberIds,
};

/// The file indexes of the selected records in ascending order. A record's position is its index in the selection.
pub(super) struct RecordMaps {
    substitutions: Vec<u32>,
    trait_applications: Vec<u32>,
    callable_instances: Vec<u32>,
    implementation_instances: Vec<u32>,
    types: Vec<u32>,
    constant_values: Vec<u32>,
    constant_terms: Vec<u32>,
}

impl RecordMaps {
    pub(super) fn new(records: &SelectedRecords) -> Self {
        Self {
            substitutions: records.substitutions.indexes(),
            trait_applications: records.trait_applications.indexes(),
            callable_instances: records.callable_instances.indexes(),
            implementation_instances: records.implementation_instances.indexes(),
            types: records.types.indexes(),
            constant_values: records.constant_values.indexes(),
            constant_terms: records.constant_terms.indexes(),
        }
    }
}

impl RenumberIds for RecordMaps {
    type Error = InterfaceValidationError;

    fn substitution_id(
        &self,
        id: InterfaceGenericSubstitutionId,
    ) -> Result<InterfaceGenericSubstitutionId, InterfaceValidationError> {
        remap_id(&self.substitutions, id.raw(), InterfaceGenericSubstitutionId::new)
    }

    fn trait_application_id(
        &self,
        id: InterfaceTraitApplicationId,
    ) -> Result<InterfaceTraitApplicationId, InterfaceValidationError> {
        remap_id(&self.trait_applications, id.raw(), InterfaceTraitApplicationId::new)
    }

    fn callable_instance_id(
        &self,
        id: InterfaceCallableInstanceId,
    ) -> Result<InterfaceCallableInstanceId, InterfaceValidationError> {
        remap_id(&self.callable_instances, id.raw(), InterfaceCallableInstanceId::new)
    }

    fn implementation_instance_id(
        &self,
        id: InterfaceImplementationInstanceId,
    ) -> Result<InterfaceImplementationInstanceId, InterfaceValidationError> {
        remap_id(&self.implementation_instances, id.raw(), InterfaceImplementationInstanceId::new)
    }

    fn type_id(&self, id: InterfaceTypeId) -> Result<InterfaceTypeId, InterfaceValidationError> {
        remap_id(&self.types, id.raw(), InterfaceTypeId::new)
    }

    fn constant_value_id(
        &self,
        id: InterfaceConstantValueId,
    ) -> Result<InterfaceConstantValueId, InterfaceValidationError> {
        remap_id(&self.constant_values, id.raw(), InterfaceConstantValueId::new)
    }

    fn constant_term_id(
        &self,
        id: InterfaceConstantTermId,
    ) -> Result<InterfaceConstantTermId, InterfaceValidationError> {
        remap_id(&self.constant_terms, id.raw(), InterfaceConstantTermId::new)
    }
}

impl RecordMaps {
    /// The renumbering of the tables that executable templates reference by slot.
    pub(super) fn into_template_slots(self) -> crate::ExecutableTemplateSlots {
        crate::ExecutableTemplateSlots {
            tables: [
                self.types,
                self.constant_values,
                self.constant_terms,
                self.substitutions,
                self.trait_applications,
                self.implementation_instances,
            ],
        }
    }
}

fn remap_id<T>(indexes: &[u32], old: u32, constructor: fn(u32) -> T) -> Result<T, InterfaceValidationError> {
    let new = selected_index(indexes, old)
        .unwrap_or_else(|| panic!("selected record {old} must be scheduled before it is renumbered"));

    Ok(constructor(new))
}
