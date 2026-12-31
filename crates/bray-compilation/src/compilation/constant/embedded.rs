use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bray_binder::BindingQueryContext;
use bray_bound_tree::BoundUnitKey;
use bray_checker::{
    CheckedConstantTerms, EvaluatedConstantCall, TemplateSource, evaluate_constant_expression_template,
    evaluate_constant_term, resolve_generic_argument_templates,
};
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    CallableDefinitionId, CallableInstanceData, ConstantExpressionExpectedType, ConstantExpressionOccurrence,
    ConstantTermData, ConstantTermId, GenericArgumentTemplate, GenericSubstitutionData, SelfTypeContext, TypeData,
    TypeExpressionTemplate, TypeId,
};

use super::super::Compilation;
use super::super::binder::binding_query_error;
use super::super::checker::{CompilationCheckerContext, checker_result};

use super::CompilationConstantTemplateResolver;
use crate::compilation::{SemanticDataKind, SemanticQueryContext, SemanticQueryFailure, SemanticQueryViolation};
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// Reports a constant expression whose type or value needs the type that it stands in.
fn cyclic_constant_diagnostics(occurrence: &ConstantExpressionOccurrence) -> DiagnosticBag {
    let syntax = occurrence.key().syntax();
    let mut diagnostics = DiagnosticBag::new();

    diagnostics.add(bray_checker::constant_cycle_diagnostic(syntax.span()));

    diagnostics
}

impl Compilation {
    /// Returns the unit that checks a constant expression against the type that its surroundings expect.
    pub(in crate::compilation) fn embedded_constant_key(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        cancellation: &CancellationToken,
    ) -> Result<BoundUnitKey, FactQueryError> {
        let expected = self.expected_constant_type(occurrence, cancellation)?;

        self.embedded_constant_key_of_type(occurrence, expected)
    }

    fn embedded_constant_key_of_type(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        expected: TypeId,
    ) -> Result<BoundUnitKey, FactQueryError> {
        let owner = self.symbol_graph()?.symbol_key(occurrence.key().owner()).ok_or_else(|| {
            SemanticQueryFailure::contract(
                SemanticQueryContext::Symbol(occurrence.key().owner()),
                SemanticQueryViolation::Missing(SemanticDataKind::Symbol),
            )
        })?;

        let syntax = occurrence.key().syntax();

        // Stable symbol keys are Arc-backed identities retained by the bound unit key.
        BoundUnitKey::embedded_constant(owner.clone(), syntax, Some(expected)).ok_or_else(|| {
            SemanticQueryFailure::located_contract(
                SemanticQueryContext::Symbol(occurrence.key().owner()),
                SemanticQueryViolation::Missing(SemanticDataKind::BoundUnit),
                syntax.span(),
            )
            .into()
        })
    }

    /// Returns the type that a constant expression is checked against. The declared type of a const parameter can name the
    /// parameters before it, so it is taken for their arguments.
    ///
    /// The type is an error type when the declared type or one of these arguments has an error, which its own check
    /// reports.
    pub(in crate::compilation) fn expected_constant_type(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        cancellation: &CancellationToken,
    ) -> Result<TypeId, FactQueryError> {
        self.expected_constant_type_after(occurrence, &mut CheckedConstantTerms::new(), cancellation)
    }

    /// Returns the expected type with the terms of the constants before the expression. The types of these constants can
    /// depend on each other in the same way, so each of them is checked once and its term goes into `terms`.
    fn expected_constant_type_after(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        terms: &mut CheckedConstantTerms,
        cancellation: &CancellationToken,
    ) -> Result<TypeId, FactQueryError> {
        let (parameter, inherited, arguments) = match occurrence.expected_type() {
            ConstantExpressionExpectedType::Resolved(ty) => return Ok(*ty),
            ConstantExpressionExpectedType::GenericParameter { parameter, inherited, arguments } => {
                (*parameter, *inherited, arguments)
            }
        };

        let binding = self.binding_context(cancellation)?;
        let values = self.semantic_value_store()?;
        let error = || values.intern_type(TypeData::Error).map_err(FactQueryError::SemanticValueStore);

        let declared = self.declared_constant_type(&binding, parameter.into(), cancellation)?;

        match declared.value() {
            Some(ty) if !declared.diagnostics().has_errors() => {
                if arguments.is_empty() && inherited.is_none() || values.type_is_concrete(*ty) {
                    return Ok(*ty);
                }
            }
            _ => return error(),
        }

        // The templates share their parts.
        let (parameters, arguments): (Vec<_>, Vec<_>) = arguments.iter().cloned().unzip();

        for constant in GenericArgumentTemplate::constant_expressions(&arguments) {
            if terms.term(constant.key()).is_some() {
                continue;
            }

            let term = self
                .expected_constant_type_after(&constant, terms, cancellation)
                .and_then(|expected| self.embedded_constant_key_of_type(&constant, expected))
                .and_then(|key| self.embedded_unit_term(key, cancellation));

            match term {
                Ok(term) if !term.diagnostics().has_errors() => terms.insert(constant.key(), *term.value()),
                Ok(_) | Err(FactQueryError::Cycle(_)) => return error(),
                Err(error) => return Err(error),
            }
        }

        let arguments = resolve_generic_argument_templates(values, &arguments, terms)
            .expect("every constant expression in the arguments has been checked");

        let owner = binding
            .generic_const_parameter(parameter)
            .map_err(binding_query_error)?
            .expect("a const parameter has a symbol")
            .owner();

        let inherited = inherited.map(|inherited| values.generic_substitution_data(inherited));

        let (parameters, arguments): (Vec<_>, Vec<_>) = inherited
            .iter()
            .flat_map(|inherited| inherited.bindings())
            .map(|binding| (binding.parameter(), binding.argument()))
            .chain(parameters.into_iter().zip(arguments))
            .unzip();

        let substitution = GenericSubstitutionData::try_new(owner, parameters, arguments)
            .expect("each argument was bound for its parameter");

        let substitution = values
            .intern_generic_substitution(substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        // The declared type names the parameters of an implementation, not those of the type that it is for.
        let substitution = match CallableDefinitionId::try_new(owner.symbol()) {
            Some(callable) => *self
                .inherited_callable_substitution(&binding, CallableInstanceData::new(callable, substitution))?
                .value(),
            None => Some(substitution),
        };

        // The callable belongs to an implementation for other type arguments, so the call can't select it.
        let Some(substitution) = substitution else {
            return error();
        };

        let contextual_self = match binding.symbols().enclosing_self_type_context(owner.symbol()) {
            Some(SelfTypeContext::Trait(_)) => inherited.and_then(GenericSubstitutionData::contextual_self),
            Some(context) => {
                let declared = values
                    .intern_type(TypeData::ContextualSelf(context))
                    .map_err(FactQueryError::SemanticValueStore)?;

                let subject = values
                    .substitute_type(self.self_subject(declared, cancellation)?, substitution)
                    .map_err(FactQueryError::SemanticValueStore)?;

                Some((context, subject))
            }
            None => None,
        };

        let ty = CompilationCheckerContext::new(binding)
            .constant_parameter_type(parameter, substitution, contextual_self)
            .map_err(FactQueryError::from)?;

        match ty.value() {
            Some(expected) if !ty.diagnostics().has_errors() => Ok(*expected),
            _ => error(),
        }
    }

    /// Returns the checked symbolic term for one source constant expression embedded in a type.
    pub fn embedded_constant_term(
        &self,
        occurrence: &ConstantExpressionOccurrence,
    ) -> Result<Arc<DiagnosticResult<ConstantTermId>>, FactQueryError> {
        self.embedded_constant_term_with_cancellation(occurrence, &self.state.cancellation)
    }

    pub(in crate::compilation) fn embedded_constant_term_with_cancellation(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<ConstantTermId>>, FactQueryError> {
        let term = self
            .embedded_constant_key(occurrence, cancellation)
            .and_then(|key| self.embedded_unit_term(key, cancellation));

        match term {
            Ok(term) => Ok(Arc::new(term)),
            Err(FactQueryError::Cycle(_)) => self
                .failed_embedded_constant(occurrence, cyclic_constant_diagnostics(occurrence))
                .map(Arc::new),
            Err(error) => Err(error),
        }
    }

    /// Returns the term of a constant expression in a type or a block. The value stands in for a term that can't express
    /// it.
    pub(in crate::compilation) fn embedded_unit_term(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ConstantTermId>, FactQueryError> {
        // Published query keys share the Arc-backed unit identity.
        let published = self.symbolic_constant_term_with_cancellation(key.clone(), cancellation)?;

        if let Some(term) = *published.value() {
            return Ok(DiagnosticResult::new(term, published.diagnostics().clone()));
        }

        let evaluated = self.embedded_constant_evaluation(key, cancellation)?;

        let term = self
            .semantic_value_store()?
            .intern_constant_term(ConstantTermData::Value(evaluated.value().value()))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(DiagnosticResult::new(term, evaluated.diagnostics().clone()))
    }

    /// Returns the result of a constant expression that has no value. Its term is an error value, so that nothing that
    /// uses the type around it evaluates the expression again.
    fn failed_embedded_constant(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        diagnostics: DiagnosticBag,
    ) -> Result<DiagnosticResult<ConstantTermId>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let ty = match occurrence.expected_type() {
            ConstantExpressionExpectedType::Resolved(ty) => *ty,
            ConstantExpressionExpectedType::GenericParameter { .. } => values
                .intern_type(TypeData::Error)
                .map_err(FactQueryError::SemanticValueStore)?,
        };

        let term = values
            .intern_constant_term(ConstantTermData::Value(self.error_constant(ty)?.value()))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(DiagnosticResult::new(term, diagnostics))
    }

    /// Returns the checked term of a constant expression in a written type, with the errors of evaluating it.
    pub(in crate::compilation) fn valued_embedded_constant_term(
        &self,
        occurrence: &ConstantExpressionOccurrence,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ConstantTermId>, FactQueryError> {
        let term = self.embedded_constant_term_with_cancellation(occurrence, cancellation)?;

        let diagnostics = self
            .embedded_constant_key(occurrence, cancellation)
            .and_then(|key| self.embedded_constant_value_diagnostics(key, cancellation));

        let diagnostics = match diagnostics {
            Ok(diagnostics) => diagnostics,
            // The term exists, so the cycle runs through the value.
            Err(FactQueryError::Cycle(_)) => term.diagnostics().merged(&cyclic_constant_diagnostics(occurrence)),
            Err(error) => return Err(error),
        };

        if diagnostics.has_errors() {
            return self.failed_embedded_constant(occurrence, diagnostics);
        }

        Ok(DiagnosticResult::new(*term.value(), diagnostics))
    }

    /// Returns the value of one constant expression that depends on no generic parameter.
    pub(in crate::compilation) fn embedded_constant_evaluation(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<EvaluatedConstantCall>>, FactQueryError> {
        // Independently cached results retain the same Arc-backed unit identity.
        self.unit_query(
            &self.state.embedded_constant_values,
            CompilationFactKey::EmbeddedConstantValue(key.clone()),
            key.clone(),
            cancellation,
            |cancellation| self.evaluate_embedded_constant(&key, cancellation),
        )
    }

    fn evaluate_embedded_constant(
        &self,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<EvaluatedConstantCall>, FactQueryError> {
        let term = self.symbolic_constant_term_with_cancellation(key.clone(), cancellation)?;
        let ty = self.initializer_type(key, cancellation)?;

        if term.diagnostics().has_errors() {
            return Ok(DiagnosticResult::new(self.error_constant(ty)?, term.diagnostics().clone()));
        }

        let context = self.checker_context_for(key, cancellation)?;
        let resolver = CompilationConstantTemplateResolver::new(self, cancellation);
        let syntax = key.source();

        let span = syntax.span();

        let mut evaluated = match *term.value() {
            Some(term) => checker_result(evaluate_constant_term(&context, term, ty, &resolver, Some(span)))?,
            None => DiagnosticResult::without_diagnostics(None),
        };

        // A term doesn't know which code it comes from, so the template also finds the code that fails.
        if evaluated.value().is_none() {
            let template = self.constant_body_template(key.clone(), cancellation)?;
            let diagnostics = template.diagnostics();

            evaluated = match template.value() {
                Some(built) => {
                    let (value, evaluated) = checker_result(evaluate_constant_expression_template(
                        &context,
                        &built.template,
                        ty,
                        &resolver,
                        TemplateSource::new(span, &built.sources),
                    ))?
                    .into_parts();

                    DiagnosticResult::new(value, diagnostics.merged(&evaluated))
                }
                None => DiagnosticResult::new(None, diagnostics.clone()),
            };
        }

        let (value, diagnostics) = evaluated.into_parts();

        let diagnostics = self.evaluation_errors(key, diagnostics, cancellation)?;

        let value = match value {
            Some(value) => value,
            None => self.error_constant(ty)?,
        };

        Ok(DiagnosticResult::new(value, term.diagnostics().merged(&diagnostics)))
    }

    /// Returns the errors of evaluating a constant expression, or none while it depends on a generic parameter.
    pub(in crate::compilation) fn embedded_constant_value_diagnostics(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let term = self.embedded_unit_term(key.clone(), cancellation)?;
        let values = self.semantic_value_store()?;

        if !term.diagnostics().has_errors()
            && !values.constant_term_is_closed(*term.value())
            && matches!(values.constant_term_data(*term.value()), ConstantTermData::Code(_))
        {
            // The code runs once the generic arguments are known, but its own errors don't depend on them.
            let template = self.constant_body_template(key, cancellation)?;

            return Ok(term.diagnostics().merged(template.diagnostics()));
        }

        if term.diagnostics().has_errors()
            || matches!(
                values.constant_term_data(*term.value()),
                ConstantTermData::IntegerLiteral { .. }
            )
            || !values.constant_term_is_closed(*term.value())
        {
            return Ok(term.diagnostics().clone());
        }

        Ok(self.embedded_constant_evaluation(key, cancellation)?.diagnostics().clone())
    }

    /// Reports the constant expressions in written types that have no value, and the errors of the lambdas in them.
    pub(in crate::compilation) fn report_constant_values(
        &self,
        occurrences: impl IntoIterator<Item = ConstantExpressionOccurrence>,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<(), FactQueryError> {
        for occurrence in occurrences.into_iter().collect::<BTreeSet<_>>() {
            let term = self.valued_embedded_constant_term(&occurrence, cancellation)?;

            diagnostics.extend(term.diagnostics().iter().cloned());

            if term.diagnostics().has_errors() {
                continue;
            }

            let key = self.embedded_constant_key(&occurrence, cancellation)?;

            let mut pending = self
                .bound_unit_with_cancellation(key, cancellation)?
                .value()
                .nested_units()
                .to_vec();

            while let Some(key) = pending.pop() {
                let (lambda, errors) = self.semantic_unit_diagnostic_sources(key, cancellation)?;

                pending.extend(lambda.value().nested_units().iter().cloned());
                diagnostics.extend(errors.iter().flat_map(DiagnosticBag::iter).cloned());
            }
        }

        Ok(())
    }

    /// Returns checked symbolic terms for all constants embedded in one type template.
    pub fn checked_constant_terms(
        &self,
        template: &TypeExpressionTemplate,
    ) -> Result<DiagnosticResult<CheckedConstantTerms>, FactQueryError> {
        self.checked_constant_terms_for_templates_with_cancellation([template], &self.state.cancellation)
    }

    pub(in crate::compilation) fn checked_constant_terms_for_templates_with_cancellation<'template>(
        &self,
        templates: impl IntoIterator<Item = &'template TypeExpressionTemplate>,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<CheckedConstantTerms>, FactQueryError> {
        self.checked_constant_terms_for_occurrences(
            templates.into_iter().flat_map(TypeExpressionTemplate::constant_expressions),
            cancellation,
        )
    }

    pub(in crate::compilation) fn checked_constant_terms_for_occurrences(
        &self,
        occurrences: impl IntoIterator<Item = ConstantExpressionOccurrence>,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<CheckedConstantTerms>, FactQueryError> {
        let mut terms = BTreeMap::new();
        let mut diagnostics = DiagnosticBag::new();

        for occurrence in occurrences {
            let result = self.embedded_constant_term_with_cancellation(&occurrence, cancellation)?;

            diagnostics.extend(result.diagnostics().iter().cloned());
            terms.insert(occurrence.key(), *result.value());
        }

        let checked = CheckedConstantTerms::try_from_terms(terms)
            .unwrap_or_else(|cause| panic!("semantic CheckedConstantTerms construction failed: cause={:?}", cause));

        Ok(DiagnosticResult::new(checked, diagnostics))
    }
}
