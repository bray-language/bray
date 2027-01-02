use bray_diagnostics::DiagnosticBag;
use bray_ir::MirUnitKey;
use bray_symbols::{ConstantTermData, ConstantTermId, ConstantValueData, ConstantValueId, TypeData, TypeId};

use super::super::super::binder::binding_query_error;
use super::super::super::checker::{CompilationCheckerContext, checker_result};
use super::super::super::constant::CompilationConstantTemplateResolver;
use super::super::super::{CodegenPreparationError, Compilation};
use super::super::specialization::ConcreteCodegenInstance;
use crate::DependencyInterfaceInput;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns a constant that a body uses, with the arguments of one instance in place of the generic parameters.
    pub(in crate::compilation::product) fn substitute_codegen_constant_term(
        &self,
        term: ConstantTermId,
        instance: Option<&ConcreteCodegenInstance>,
        cancellation: &CancellationToken,
    ) -> Result<ConstantTermId, CodegenPreparationError> {
        let values = self.semantic_value_store()?;

        let term = match instance {
            Some(instance) => self.instance_arguments(instance, cancellation)?.constant_term(term)?,
            None => term,
        };

        if !matches!(
            values.constant_term_data(term),
            ConstantTermData::DefinitionApplication { .. }
                | ConstantTermData::TraitConstant { .. }
                | ConstantTermData::Code(_)
        ) {
            return self.realize_codegen_constant_argument(term);
        }

        let data = values.constant_term_data(term);

        if let ConstantTermData::Code(code) = data {
            let TypeData::Callable(callable) = values.type_data(code.ty) else {
                panic!("code has a callable type: {code:?}");
            };

            let value = self.evaluated_codegen_term(term, callable.result(), instance, cancellation)?;

            return values
                .intern_constant_term(ConstantTermData::Value(value))
                .map_err(|error| FactQueryError::SemanticValueStore(error).into());
        }

        let mut diagnostics = DiagnosticBag::new();

        let resolved = self.resolve_constant_term_reference(
            term,
            None,
            bray_checker::ConstantEvaluationLimits::default().call_depth(),
            cancellation,
            &mut diagnostics,
        )?;

        if diagnostics.has_errors() {
            return Err(CodegenPreparationError::Diagnostics(diagnostics));
        }

        let value = match resolved {
            bray_checker::ConstantReferenceResolution::Value(value) => value,
            bray_checker::ConstantReferenceResolution::Evaluated(value) => value.value(),
            _ => panic!(
                "checked native constant reference must resolve to a closed value: {term:?}, reference: {data:?}"
            ),
        };

        values
            .intern_constant_term(ConstantTermData::Value(value))
            .map_err(|error| FactQueryError::SemanticValueStore(error).into())
    }

    /// Returns the value of a constant that a body uses, for the arguments of one instance. `ty` is the type that the
    /// constant has in the body.
    pub(in crate::compilation::product) fn codegen_constant(
        &self,
        term: ConstantTermId,
        ty: TypeId,
        instance: &ConcreteCodegenInstance,
        cancellation: &CancellationToken,
    ) -> Result<ConstantValueId, CodegenPreparationError> {
        let term = self.substitute_codegen_constant_term(term, Some(instance), cancellation)?;
        let values = self.semantic_value_store()?;

        if let ConstantTermData::Value(value) = values.constant_term_data(term) {
            let data = values.constant_value_data(*value);
            let ty = self.concrete_codegen_type(ty, instance.substitution(), Some(instance), cancellation)?;

            if data.ty() == ty {
                return Ok(*value);
            }

            // One type can be written in several ways, such as with a literal or a value as the length of an array. The
            // value gets the form that the type has in the body. The store owns its shared parts.
            return values
                .intern_constant_value(ConstantValueData::new(ty, data.kind().clone()))
                .map_err(|error| FactQueryError::SemanticValueStore(error).into());
        }

        self.evaluated_codegen_term(term, ty, Some(instance), cancellation)
    }

    /// Returns the value of a term after the arguments of one instance replaced the generic parameters in it.
    fn evaluated_codegen_term(
        &self,
        term: ConstantTermId,
        ty: TypeId,
        instance: Option<&ConcreteCodegenInstance>,
        cancellation: &CancellationToken,
    ) -> Result<ConstantValueId, CodegenPreparationError> {
        let binding_context = self.binding_context(cancellation)?;

        // The check of a program reports a constant in its own source, so only an imported body can still have one that
        // fails. Its source belongs to the dependency.
        let span = match instance.map(|instance| instance.key().template()) {
            Some(MirUnitKey::ImportedExecutable(key)) => binding_context
                .imported_semantic_address(key.owner())
                .map_err(binding_query_error)?
                .and_then(|address| self.dependency_interface_input(address.interface()))
                .and_then(DependencyInterfaceInput::dependency_span),
            _ => None,
        };

        let substitution = instance.and_then(ConcreteCodegenInstance::substitution);
        let ty = self.concrete_codegen_type(ty, substitution, instance, cancellation)?;
        let context = CompilationCheckerContext::new(binding_context);
        let resolver = CompilationConstantTemplateResolver::new(self, cancellation);

        let evaluated = checker_result(bray_checker::evaluate_constant_term(&context, term, ty, &resolver, span))?;

        if evaluated.diagnostics().has_errors() {
            return Err(CodegenPreparationError::Diagnostics(evaluated.into_parts().1));
        }

        Ok(evaluated
            .value()
            .as_ref()
            .expect("an evaluation without an error has a value")
            .value())
    }
}
