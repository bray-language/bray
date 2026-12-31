use bray_codegen::CodegenSpecialization;
use bray_symbols::GenericSubstitutionId;

use super::super::super::super::{CodegenPreparationError, Compilation};
use super::encoding::StructuralValueEncoder;

impl Compilation {
    pub(in crate::compilation::product) fn codegen_specialization(
        &self,
        substitution: GenericSubstitutionId,
    ) -> Result<CodegenSpecialization, CodegenPreparationError> {
        let values = self.semantic_value_store()?;

        let data = values.generic_substitution_data(substitution);

        if data.bindings().is_empty() && data.choices().is_empty() {
            return Ok(CodegenSpecialization::NonGeneric);
        }

        self.state.codegen_selections.specialization(substitution, || {
            let binding_context = self.binding_context(&self.state.cancellation)?;
            let choices = StructuralValueEncoder::choices_key(values, &binding_context, substitution)?;

            let arguments = data
                .bindings()
                .iter()
                .map(|binding| StructuralValueEncoder::argument_key(values, &binding_context, binding.argument()))
                .chain(choices.map(Ok))
                .collect::<Result<Vec<_>, _>>()?;

            Ok(CodegenSpecialization::generic(arguments))
        })
    }
}
