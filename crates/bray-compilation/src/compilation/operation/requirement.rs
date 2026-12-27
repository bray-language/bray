use bray_binder::BindingQueryContext;
use bray_bound_tree::BoundUnitKey;
use bray_compiler_known::CompilerKnownOperationRole;
use bray_symbols::{
    CompilerKnownOperationContract, GenericArgument, GenericParameterSymbolId, ImplementationRequirementKey, TypeId,
};

use super::query::{symbol_contract_failure, unit_contract_failure};
use crate::compilation::binder::CompilationBindingContext;
use crate::compilation::implementation::implementation_requirement;
use crate::compilation::{Compilation, SemanticDataKind, SemanticQueryViolation};
use crate::fact::FactQueryError;

impl Compilation {
    /// Returns the trait behind an operation and the application of it that the first operand has to implement.
    pub(super) fn operation_requirement(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        unit: &BoundUnitKey,
        role: CompilerKnownOperationRole,
        subject: TypeId,
        trait_arguments: &[TypeId],
    ) -> Result<(CompilerKnownOperationContract, ImplementationRequirementKey), FactQueryError> {
        let owner = binding_context
            .symbols()
            .symbol_for_key(unit.declared_owner())
            .ok_or_else(|| unit_contract_failure(unit, SemanticQueryViolation::Missing(SemanticDataKind::Symbol)))?;

        let contract = self
            .available_compiler_known_symbols()
            .operation_contract(role)
            .ok_or_else(|| {
                symbol_contract_failure(owner, SemanticQueryViolation::Missing(SemanticDataKind::OperationSelection))
            })?;

        let trait_symbol = binding_context
            .symbols()
            .trait_symbol(contract.trait_definition())
            .ok_or_else(|| {
                symbol_contract_failure(
                    contract.trait_definition().into(),
                    SemanticQueryViolation::Missing(SemanticDataKind::Symbol),
                )
            })?;

        let parameters = trait_symbol
            .generic_type_parameters()
            .iter()
            .copied()
            .map(GenericParameterSymbolId::Type)
            .collect::<Vec<_>>();

        if parameters.len() != trait_arguments.len() {
            return Err(symbol_contract_failure(
                owner,
                SemanticQueryViolation::CountMismatch {
                    data: SemanticDataKind::GenericSubstitution,
                    expected: parameters.len(),
                    actual: trait_arguments.len(),
                },
            ));
        }

        let requirement = implementation_requirement(
            binding_context.semantic_values(),
            subject,
            contract.trait_definition(),
            parameters,
            trait_arguments.iter().copied().map(GenericArgument::Type),
        )?;

        Ok((contract, requirement))
    }
}
