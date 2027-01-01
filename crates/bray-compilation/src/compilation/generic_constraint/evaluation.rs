use std::collections::BTreeMap;

use bray_bound_tree::BoundUnitKey;
use bray_checker::{
    CheckedConstantTerms, closed_type_is_copyable, resolve_trait_application_template,
    resolve_type_expression_template, type_is_copyable_in_context, type_may_be_copyable,
};
use bray_compiler_known::CompilerKnownOperationRole;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    ConstantExpressionOccurrence, GenericConstraintTemplate, GenericDeclarationTemplate, GenericSubstitutionId,
    ImplementationRequirementKey, ImplementationSelection, ProofOutcome, TraitApplicationId, TraitApplicationTemplate,
    TraitSymbolId, TypeData, TypeExpressionTemplate, TypeId,
};

use super::super::Compilation;
use super::super::checker::{CompilationCheckerContext, checker_result};
use super::super::overlap::{implementation_may_satisfy, types_may_be_equal};
use super::super::substitution::identity_substitution;

use super::context::type_template_context;
use crate::compilation::implementation::has_overlap;
use crate::compilation::{SemanticDataKind, SemanticQueryContext, SemanticQueryFailure, SemanticQueryViolation};
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// The two types that a type equality states as equal, or nothing when an error in one of them was reported.
type EqualTypes = DiagnosticResult<Option<(TypeId, TypeId)>>;

impl Compilation {
    /// Returns whether some arguments can satisfy the constraints of a generic declaration.
    pub(in crate::compilation) fn generic_declaration_may_be_satisfied(
        &self,
        template: &GenericDeclarationTemplate,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let substitution =
            identity_substitution(self.semantic_value_store()?, template.owner(), template.parameters())?;

        Ok(!self.generic_declaration_disproven(template, substitution, cancellation)?)
    }

    /// Returns whether a constraint of a generic declaration is disproven under a substitution that may leave some of
    /// its parameters standing for themselves.
    ///
    /// A constraint about an open parameter can fail without being false for every type that the parameter stands for.
    /// So a trait constraint counts once it names only concrete types, a type condition once it holds for no choice of
    /// the open parameters, a type equality once no choice of them makes the types equal, and a predicate once it reads
    /// only known arguments.
    pub(in crate::compilation) fn generic_declaration_disproven(
        &self,
        template: &GenericDeclarationTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let substitutions = self.constraint_substitutions(template.owner().symbol(), substitution, cancellation)?;

        for constraint in template.constraints() {
            for substitution in substitutions.of_constraint(constraint).iter().copied() {
                if self.generic_constraint_disproven(template.owner(), constraint, substitution, cancellation)? {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// Returns whether no choice of the parameters that a substitution leaves open satisfies the constraints of a generic
    /// declaration, as far as the participating implementations tell.
    pub(in crate::compilation) fn generic_declaration_excluded(
        &self,
        template: &GenericDeclarationTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        if self.generic_declaration_disproven(template, substitution, cancellation)? {
            return Ok(true);
        }

        let substitutions = self.constraint_substitutions(template.owner().symbol(), substitution, cancellation)?;

        for constraint in template.constraints() {
            for substitution in substitutions.of_constraint(constraint).iter().copied() {
                if let Some((subject, application)) =
                    self.substituted_trait_constraint(constraint, substitution, cancellation)?
                    && self.is_never_implemented(subject, application, cancellation)?
                {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// Returns the types that the constraints of a generic declaration state as equal under a substitution.
    pub(in crate::compilation) fn stated_type_equalities(
        &self,
        template: &GenericDeclarationTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(TypeId, TypeId)>, FactQueryError> {
        let mut equalities = Vec::new();

        for constraint in template.constraints() {
            if let Some(equality) = self.substituted_type_equality(constraint, substitution, cancellation)? {
                equalities.extend(*equality.value());
            }
        }

        Ok(equalities)
    }

    /// Returns the subject and the trait of a trait constraint under a substitution, or nothing for another constraint.
    fn substituted_trait_constraint(
        &self,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Option<(TypeId, TraitApplicationId)>, FactQueryError> {
        let values = self.semantic_value_store()?;

        match constraint {
            GenericConstraintTemplate::TraitSatisfaction { subject, application, .. } => {
                let resolved =
                    self.resolve_trait_satisfaction_constraint(subject, application, substitution, cancellation)?;

                Ok(*resolved.value())
            }
            GenericConstraintTemplate::Resolved(resolved) => match resolved.kind() {
                bray_symbols::CheckedConstraintKind::TraitSatisfaction { subject, application } => Ok(Some((
                    values
                        .substitute_type(subject, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?,
                    values
                        .substitute_trait_application(application, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?,
                ))),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn generic_constraint_disproven(
        &self,
        owner: bray_symbols::GenericOwnerId,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        if let Some(equality) = self.substituted_type_equality(constraint, substitution, cancellation)? {
            return Ok(equality
                .value()
                .is_some_and(|(left, right)| !types_may_be_equal(values, left, right)));
        }

        let trait_constraint = self.substituted_trait_constraint(constraint, substitution, cancellation)?;

        let outcome = match trait_constraint {
            Some((subject, application))
                if values.type_is_concrete(subject)
                    && values.substitution_is_concrete(values.trait_application_data(application).substitution()) =>
            {
                self.evaluate_resolved_trait_satisfaction(
                    None,
                    subject,
                    application,
                    substitution,
                    cancellation,
                    DiagnosticBag::new(),
                )?
            }
            // The evaluation of these constraints decides what holds for no choice of the open parameters.
            _ if is_predicate_or_condition(constraint) => {
                self.evaluate_constraint_once(owner, constraint, substitution, cancellation)?
            }
            _ => return Ok(false),
        };

        Ok(*outcome.value() == ProofOutcome::Disproven)
    }

    /// Returns whether `constraint` of `owner` holds under `substitution`. A constraint on the parts of a type
    /// holds when it holds for each part.
    pub(super) fn evaluate_constraint(
        &self,
        owner: bray_symbols::GenericOwnerId,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        let mut outcome = ProofOutcome::Proven;
        let mut diagnostics = DiagnosticBag::new();

        let substitutions = self.constraint_substitutions(owner.symbol(), substitution, cancellation)?;

        for substitution in substitutions.of_constraint(constraint).iter().copied() {
            let (element, element_diagnostics) = self
                .evaluate_constraint_once(owner, constraint, substitution, cancellation)?
                .into_parts();

            outcome = outcome.and(element);
            diagnostics.add_range(element_diagnostics);
        }

        Ok(DiagnosticResult::new(outcome, diagnostics))
    }

    pub(super) fn evaluate_constraint_once(
        &self,
        owner: bray_symbols::GenericOwnerId,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        match constraint {
            GenericConstraintTemplate::Resolved(resolved) => match resolved.kind() {
                bray_symbols::CheckedConstraintKind::Predicate(predicate) => self
                    .evaluate_imported_predicate_constraint(
                        owner,
                        resolved.ordinal(),
                        predicate.condition(),
                        substitution,
                        cancellation,
                    ),
                bray_symbols::CheckedConstraintKind::TraitSatisfaction { subject, application } => {
                    let values = self.semantic_value_store()?;

                    let subject = values
                        .substitute_type(subject, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?;

                    let application = values
                        .substitute_trait_application(application, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?;

                    self.evaluate_resolved_trait_satisfaction(
                        None,
                        subject,
                        application,
                        substitution,
                        cancellation,
                        DiagnosticBag::new(),
                    )
                }
                bray_symbols::CheckedConstraintKind::TypeEquality { .. } => {
                    self.evaluate_type_equality(constraint, substitution, cancellation)
                }
                bray_symbols::CheckedConstraintKind::Condition { condition, subject } => {
                    let subject = self
                        .semantic_value_store()?
                        .substitute_type(subject, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?;

                    self.condition_outcome(condition, subject, DiagnosticBag::new(), cancellation)
                }
            },
            GenericConstraintTemplate::TraitSatisfaction { unit, subject, application, .. } => {
                self.evaluate_trait_satisfaction_constraint(*unit, subject, application, substitution, cancellation)
            }
            GenericConstraintTemplate::TypeEquality { .. } => {
                self.evaluate_type_equality(constraint, substitution, cancellation)
            }
            GenericConstraintTemplate::Condition { condition, subject, .. } => {
                let resolved = self.resolve_constraint_templates(
                    subject.constant_expressions(),
                    cancellation,
                    |values, constants| resolve_constraint_type(values, subject, constants, substitution),
                )?;

                let (resolved, diagnostics) = resolved.into_parts();

                let Some(subject) = resolved else {
                    return Ok(DiagnosticResult::new(ProofOutcome::Recovered, diagnostics));
                };

                self.condition_outcome(*condition, subject, diagnostics, cancellation)
            }
            GenericConstraintTemplate::Source { unit, expression, .. } => {
                self.evaluate_source_predicate_constraint(*unit, *expression, substitution, cancellation)
            }
        }
    }

    fn evaluate_type_equality(
        &self,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        let equality = self
            .substituted_type_equality(constraint, substitution, cancellation)?
            .expect("a type equality states two types");

        let values = self.semantic_value_store()?;

        Ok(equality.map(|types| match types {
            Some((left, right)) if values.type_has_error(left) || values.type_has_error(right) => {
                ProofOutcome::Recovered
            }
            Some((left, right)) if left == right => ProofOutcome::Proven,
            Some(_) => ProofOutcome::Disproven,
            None => ProofOutcome::Recovered,
        }))
    }

    /// Returns the two types of a type equality under a substitution, or nothing for another constraint.
    fn substituted_type_equality(
        &self,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Option<EqualTypes>, FactQueryError> {
        let resolved = match constraint {
            GenericConstraintTemplate::TypeEquality { left, right, .. } => self.resolve_constraint_templates(
                left.constant_expressions().into_iter().chain(right.constant_expressions()),
                cancellation,
                |values, constants| {
                    Ok((
                        resolve_constraint_type(values, left, constants, substitution)?,
                        resolve_constraint_type(values, right, constants, substitution)?,
                    ))
                },
            )?,
            GenericConstraintTemplate::Resolved(constraint) => {
                let bray_symbols::CheckedConstraintKind::TypeEquality { left, right } = constraint.kind() else {
                    return Ok(None);
                };

                let values = self.semantic_value_store()?;

                let left = values
                    .substitute_type(left, substitution)
                    .map_err(FactQueryError::SemanticValueStore)?;

                let right = values
                    .substitute_type(right, substitution)
                    .map_err(FactQueryError::SemanticValueStore)?;

                DiagnosticResult::new(Some((left, right)), DiagnosticBag::new())
            }
            _ => return Ok(None),
        };

        let (resolved, diagnostics) = resolved.into_parts();

        let Some((left, right)) = resolved else {
            return Ok(Some(DiagnosticResult::new(None, diagnostics)));
        };

        let left = self.normalize_constraint_type(left, cancellation)?;
        let right = self.normalize_constraint_type(right, cancellation)?;

        let diagnostics = diagnostics.merged(left.diagnostics()).merged(right.diagnostics());

        Ok(Some(DiagnosticResult::new(Some((*left.value(), *right.value())), diagnostics)))
    }

    /// Decides a type condition that a declaration requires of its generic arguments. A caller whose own arguments are
    /// still open can satisfy a condition that isn't disproven here, because what its declaration states isn't known.
    pub(super) fn condition_outcome(
        &self,
        condition: bray_symbols::TypeCondition,
        subject: TypeId,
        diagnostics: DiagnosticBag,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        let subject = self.normalize_constraint_type(subject, cancellation)?;
        let diagnostics = diagnostics.merged(subject.diagnostics());
        let subject = *subject.value();

        let outcome = if self.type_condition_holds(condition, subject, &[], cancellation)? {
            ProofOutcome::Proven
        } else if self.semantic_value_store()?.type_is_concrete(subject)
            || !self.type_condition_may_hold(condition, subject, cancellation)?
        {
            ProofOutcome::Disproven
        } else {
            ProofOutcome::Unknown
        };

        Ok(DiagnosticResult::new(outcome, diagnostics))
    }

    pub(super) fn normalize_constraint_type(
        &self,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<TypeId>, FactQueryError> {
        let context = CompilationCheckerContext::new(self.binding_context(cancellation)?);
        let mut diagnostics = DiagnosticBag::new();
        let ty = bray_checker::normalize_type_valued_members(&context, ty, &mut diagnostics)?;

        Ok(DiagnosticResult::new(ty, diagnostics))
    }

    fn evaluate_trait_satisfaction_constraint(
        &self,
        unit: bray_declarations::SyntaxAnchor,
        subject: &TypeExpressionTemplate,
        application: &TraitApplicationTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        let resolved = self.resolve_trait_satisfaction_constraint(subject, application, substitution, cancellation)?;

        let diagnostics = resolved.diagnostics().clone();

        let Some((subject, application)) = *resolved.value() else {
            return Ok(DiagnosticResult::new(ProofOutcome::Recovered, diagnostics));
        };

        self.evaluate_resolved_trait_satisfaction(
            Some(unit),
            subject,
            application,
            substitution,
            cancellation,
            diagnostics,
        )
    }

    /// Decides whether `subject` implements `application`. The answer is unknown while the types that they name depend on
    /// generic parameters.
    pub(super) fn trait_condition_outcome(
        &self,
        subject: TypeId,
        application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<ProofOutcome, FactQueryError> {
        let values = self.semantic_value_store()?;
        let arguments = values.trait_application_data(application).substitution();

        let outcome = self.evaluate_resolved_trait_satisfaction(
            None,
            subject,
            application,
            arguments,
            cancellation,
            DiagnosticBag::new(),
        )?;

        let is_concrete = values.type_is_concrete(subject) && values.substitution_is_concrete(arguments);

        Ok(match *outcome.value() {
            ProofOutcome::Disproven if !is_concrete => ProofOutcome::Unknown,
            outcome => outcome,
        })
    }

    pub(super) fn resolve_trait_satisfaction_constraint(
        &self,
        subject: &TypeExpressionTemplate,
        application: &TraitApplicationTemplate,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<(TypeId, TraitApplicationId)>>, FactQueryError> {
        self.resolve_constraint_templates(
            subject
                .constant_expressions()
                .into_iter()
                .chain(application.constant_expressions()),
            cancellation,
            |values, constants| {
                Ok((
                    resolve_constraint_type(values, subject, constants, substitution)?,
                    resolve_constraint_trait_application(values, application, constants, substitution)?,
                ))
            },
        )
    }

    fn resolve_constraint_templates<T>(
        &self,
        occurrences: impl IntoIterator<Item = ConstantExpressionOccurrence>,
        cancellation: &CancellationToken,
        resolve: impl FnOnce(&bray_symbols::SemanticValueStore, &CheckedConstantTerms) -> Result<T, FactQueryError>,
    ) -> Result<DiagnosticResult<Option<T>>, FactQueryError> {
        let mut terms = BTreeMap::new();
        let mut diagnostics = DiagnosticBag::new();

        for occurrence in occurrences {
            let result = self.embedded_constant_term_with_cancellation(&occurrence, cancellation)?;

            diagnostics = diagnostics.merged(result.diagnostics());
            terms.insert(occurrence.key(), *result.value());
        }

        if diagnostics.has_errors() {
            return Ok(DiagnosticResult::new(None, diagnostics));
        }

        let constants = CheckedConstantTerms::try_from_terms(terms)
            .unwrap_or_else(|cause| panic!("semantic CheckedConstantTerms construction failed: cause={:?}", cause));

        let value = resolve(self.semantic_value_store()?, &constants)?;

        Ok(DiagnosticResult::new(Some(value), diagnostics))
    }

    fn evaluate_resolved_trait_satisfaction(
        &self,
        unit: Option<bray_declarations::SyntaxAnchor>,
        subject: TypeId,
        application: TraitApplicationId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
        mut diagnostics: DiagnosticBag,
    ) -> Result<DiagnosticResult<ProofOutcome>, FactQueryError> {
        let values = self.semantic_value_store()?;

        // The subject can be a type that a trait implementation gives, such as `Source(Iterable).Cursor`.
        let subject = self.normalize_constraint_type(subject, cancellation)?;

        diagnostics = diagnostics.merged(subject.diagnostics());

        let subject = *subject.value();
        let application_data = values.trait_application_data(application);

        let binding_context = self.binding_context(cancellation)?;

        let refined =
            crate::compilation::trait_refinement::applied_refined_trait_application(&binding_context, application)
                .map_err(crate::compilation::binder::binding_query_error)?;

        let context = CompilationCheckerContext::new(binding_context);

        let outcome = if let Some(refined) = refined {
            // A type meets a refinement when the implementation of the refined application promises enough.
            let requirement = ImplementationRequirementKey::new(subject, refined);

            let selection = self.satisfying_implementation(substitution, requirement, cancellation)?;

            diagnostics = diagnostics.merged(selection.diagnostics());

            match selection.value() {
                ImplementationSelection::Selected(implementation) => {
                    if self.implementation_meets_refinement(
                        (subject, application),
                        *implementation,
                        &[],
                        cancellation,
                    )? {
                        ProofOutcome::Proven
                    } else {
                        ProofOutcome::Disproven
                    }
                }
                ImplementationSelection::Deferred => ProofOutcome::Unknown,
                // The overlap of the implementations has its own error, also when another implementation needs one of them.
                ImplementationSelection::Unavailable | ImplementationSelection::Ambiguous(_)
                    if has_overlap(selection.diagnostics()) =>
                {
                    ProofOutcome::Recovered
                }
                ImplementationSelection::Unavailable | ImplementationSelection::Ambiguous(_) => ProofOutcome::Disproven,
            }
        } else if bray_checker::is_built_in_conversion(&context, subject, application)? {
            ProofOutcome::Proven
        } else if self.is_copyable_trait(application_data.definition())? {
            self.evaluate_copyable_constraint(unit, subject, substitution, cancellation, &mut diagnostics)?
        } else {
            let requirement = ImplementationRequirementKey::new(subject, application);

            let selection = self.satisfying_implementation(substitution, requirement, cancellation)?;

            diagnostics = diagnostics.merged(selection.diagnostics());

            match selection.value() {
                ImplementationSelection::Selected(_) => ProofOutcome::Proven,
                ImplementationSelection::Deferred => ProofOutcome::Unknown,
                // The overlap of the implementations has its own error, also when another implementation needs one of them.
                ImplementationSelection::Unavailable | ImplementationSelection::Ambiguous(_)
                    if has_overlap(selection.diagnostics()) =>
                {
                    ProofOutcome::Recovered
                }
                ImplementationSelection::Unavailable | ImplementationSelection::Ambiguous(_) => ProofOutcome::Disproven,
            }
        };

        Ok(DiagnosticResult::new(outcome, diagnostics))
    }

    /// Whether no choice of the open parameters of a trait constraint satisfies it. Either it unifies with the head of no
    /// participating implementation, or its type can't have the copy contract that it requires. A constraint of a
    /// parameter itself isn't decided, because each package can implement the trait for types of its own.
    pub(in crate::compilation) fn is_never_implemented(
        &self,
        subject: TypeId,
        application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let definition = values.trait_application_data(application).definition();

        // A type that belongs to an implementation can be any type too.
        if matches!(
            values.type_data(subject),
            TypeData::TypeParameter(_) | TypeData::TypeValuedMemberProjection { .. }
        ) || self.is_conversion_trait(definition)
        {
            return Ok(false);
        }

        let binding_context = self.binding_context(cancellation)?;

        if self.is_copyable_trait(definition)? {
            let context = CompilationCheckerContext::new(binding_context);

            return Ok(!type_may_be_copyable(&context, subject)?);
        }

        // The implementations of a refinement are those of the trait that it refines.
        let refined =
            crate::compilation::trait_refinement::applied_refined_trait_application(&binding_context, application)
                .map_err(crate::compilation::binder::binding_query_error)?;

        let application = refined.unwrap_or(application);
        let definition = values.trait_application_data(application).definition();
        let headers = self.implementation_header_index(definition, cancellation)?;

        for header in headers.value().compatible_headers(subject, values) {
            if implementation_may_satisfy(header, subject, application, values)
                && self.covers_type(header, subject, cancellation)?
            {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Whether a trait is the one of plain conversions, some of which need no implementation.
    fn is_conversion_trait(&self, definition: TraitSymbolId) -> bool {
        self.available_compiler_known_symbols()
            .operation_contract(CompilerKnownOperationRole::PlainConversion)
            .is_some_and(|contract| contract.trait_definition() == definition)
    }

    fn evaluate_copyable_constraint(
        &self,
        unit: Option<bray_declarations::SyntaxAnchor>,
        subject: TypeId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<ProofOutcome, FactQueryError> {
        let values = self.semantic_value_store()?;

        let result = match unit {
            Some(unit) if !values.type_is_concrete(subject) => {
                let owner = values.generic_substitution_data(substitution).owner().symbol();

                let key = self.constraint_unit_key(owner, unit)?;

                let context = CompilationCheckerContext::new(self.binding_context_for(&key, cancellation)?);

                let semantic_context = bray_checker::SemanticUnitContext::Constraint(
                    bray_checker::DeclaredUnitContext::new(key, owner, owner),
                );

                checker_result(type_is_copyable_in_context(&context, &semantic_context, subject))?
            }
            Some(_) | None => {
                let context = CompilationCheckerContext::new(self.binding_context(cancellation)?);

                checker_result(closed_type_is_copyable(&context, subject))?
            }
        };

        *diagnostics = diagnostics.merged(result.diagnostics());

        Ok(if *result.value() {
            ProofOutcome::Proven
        } else {
            ProofOutcome::Disproven
        })
    }

    pub(in crate::compilation) fn is_copyable_trait(&self, definition: TraitSymbolId) -> Result<bool, FactQueryError> {
        let key = bray_compiler_known::CompilerKnownDeclarationKey::try_new("Copyable").ok_or_else(|| {
            SemanticQueryFailure::contract(
                SemanticQueryContext::Fact(CompilationFactKey::ProductSemantics),
                SemanticQueryViolation::Missing(SemanticDataKind::Symbol),
            )
        })?;

        Ok(self
            .available_compiler_known_symbols()
            .declaration_symbol::<TraitSymbolId>(&key)
            == Some(definition))
    }

    pub(in crate::compilation) fn constraint_unit_key(
        &self,
        owner: bray_symbols::AnySymbolId,
        syntax: bray_declarations::SyntaxAnchor,
    ) -> Result<BoundUnitKey, FactQueryError> {
        let symbols = self.symbol_graph()?;

        let owner_key = symbols.symbol_key(owner).ok_or_else(|| {
            SemanticQueryFailure::contract(
                SemanticQueryContext::Symbol(owner),
                SemanticQueryViolation::Missing(SemanticDataKind::Symbol),
            )
        })?;

        BoundUnitKey::constraint(owner_key.clone(), syntax).ok_or_else(|| {
            SemanticQueryFailure::located_contract(
                SemanticQueryContext::Symbol(owner),
                SemanticQueryViolation::Missing(SemanticDataKind::BoundUnit),
                syntax.span(),
            )
            .into()
        })
    }
}

fn resolve_constraint_type(
    values: &bray_symbols::SemanticValueStore,
    template: &TypeExpressionTemplate,
    constants: &CheckedConstantTerms,
    substitution: GenericSubstitutionId,
) -> Result<TypeId, FactQueryError> {
    let resolved = resolve_type_expression_template(values, template, constants).ok_or_else(|| {
        SemanticQueryFailure::contract(
            type_template_context(template),
            SemanticQueryViolation::Missing(SemanticDataKind::Type),
        )
    })?;

    values
        .substitute_type(resolved, substitution)
        .map_err(FactQueryError::SemanticValueStore)
}

fn is_predicate_or_condition(constraint: &GenericConstraintTemplate) -> bool {
    match constraint {
        GenericConstraintTemplate::Source { .. } | GenericConstraintTemplate::Condition { .. } => true,
        GenericConstraintTemplate::Resolved(constraint) => {
            constraint.predicate().is_some()
                || matches!(constraint.kind(), bray_symbols::CheckedConstraintKind::Condition { .. })
        }
        GenericConstraintTemplate::TraitSatisfaction { .. } | GenericConstraintTemplate::TypeEquality { .. } => false,
    }
}

fn resolve_constraint_trait_application(
    values: &bray_symbols::SemanticValueStore,
    template: &TraitApplicationTemplate,
    constants: &CheckedConstantTerms,
    substitution: GenericSubstitutionId,
) -> Result<TraitApplicationId, FactQueryError> {
    let resolved = resolve_trait_application_template(values, template, constants).ok_or_else(|| {
        SemanticQueryFailure::contract(
            SemanticQueryContext::Symbol(template.definition().into()),
            SemanticQueryViolation::Missing(SemanticDataKind::TraitApplication),
        )
    })?;

    values
        .substitute_trait_application(resolved, substitution)
        .map_err(FactQueryError::SemanticValueStore)
}
