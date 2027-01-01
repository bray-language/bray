use crate::semantic::codec::missing_slot;
use crate::semantic::model::ValueTable;
use crate::{
    InterfaceCallableInstance, InterfaceCallableInstanceId, InterfaceConstantTerm, InterfaceConstantTermId,
    InterfaceConstantValue, InterfaceConstantValueId, InterfaceGenericSubstitution, InterfaceGenericSubstitutionId,
    InterfaceSemantics, InterfaceType, InterfaceTypeId, InterfaceValidationError, InterfaceValidationField,
};

/// Looks up one value of a table, or reports the slot that the table does not hold.
pub(in crate::semantic::validation) fn slot<T>(
    table: &ValueTable<T>,
    raw: u32,
    field: InterfaceValidationField,
) -> Result<&T, InterfaceValidationError> {
    table.get(raw).ok_or_else(|| missing_slot(field, raw, table.len()))
}

impl InterfaceSemantics {
    pub(in crate::semantic::validation) fn constant_term_at(
        &self,
        id: InterfaceConstantTermId,
    ) -> Result<&InterfaceConstantTerm, InterfaceValidationError> {
        slot(
            &self.constant_terms,
            id.raw(),
            InterfaceValidationField::ConstantTerm,
        )
    }

    pub(in crate::semantic::validation) fn constant_value_at(
        &self,
        id: InterfaceConstantValueId,
    ) -> Result<&InterfaceConstantValue, InterfaceValidationError> {
        slot(
            &self.constant_values,
            id.raw(),
            InterfaceValidationField::ConstantValue,
        )
    }

    pub(in crate::semantic::validation) fn type_at(
        &self,
        id: InterfaceTypeId,
    ) -> Result<&InterfaceType, InterfaceValidationError> {
        slot(&self.types, id.raw(), InterfaceValidationField::Type)
    }

    pub(in crate::semantic::validation) fn substitution_at(
        &self,
        id: InterfaceGenericSubstitutionId,
    ) -> Result<&InterfaceGenericSubstitution, InterfaceValidationError> {
        slot(
            &self.substitutions,
            id.raw(),
            InterfaceValidationField::Substitution,
        )
    }

    pub(in crate::semantic::validation) fn callable_instance_at(
        &self,
        id: InterfaceCallableInstanceId,
    ) -> Result<&InterfaceCallableInstance, InterfaceValidationError> {
        slot(
            &self.callable_instances,
            id.raw(),
            InterfaceValidationField::CallableInstance,
        )
    }
}

/// Names a local declaration as the subject of a broken rule. Other packages' declarations have no local number.
pub(in crate::semantic::validation) const fn declaration_subject(
    reference: &crate::InterfaceSymbolReference,
) -> Option<bray_diagnostics::DiagnosticInterfaceSemanticSubject> {
    match reference {
        crate::InterfaceSymbolReference::Local(symbol) => {
            Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Declaration(symbol.raw()))
        }
        crate::InterfaceSymbolReference::Dependency { .. } | crate::InterfaceSymbolReference::CompilerKnown(_) => None,
    }
}
