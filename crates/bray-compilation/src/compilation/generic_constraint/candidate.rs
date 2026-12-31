use bray_binder::SymbolQueryProvider;
use bray_diagnostics::DiagnosticBag;
use bray_symbols::{
    CheckedConstraintKind, GenericConstraintObligationKey, GenericConstraintTemplate, GenericConstraintsQuery,
    GenericSubstitutionId, ImplementationCandidate, ImplementationRequirementKey, ImplementationSelection,
    PredicateSemanticSummary, ProofOutcome, SemanticValueStore, SymbolOrdinal, SymbolQueryRequest, TraitApplicationId,
    TypeCondition, TypeExpressionTemplate, TypeId,
};

use super::super::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::trait_refinement::applied_refined_trait_application;
use crate::fact::{CancellationToken, FactQueryError};

/// The constraints that a search for an implementation can rely on.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::compilation) struct ConstraintEvidence<'search> {
    /// The constraints of the generic declarations around the place that needs the implementation.
    declared: &'search [CheckedConstraintKind],
    /// The substitutions of the implementations whose constraints the search already checks.
    pending: &'search [GenericSubstitutionId],
}

impl<'search> ConstraintEvidence<'search> {
    pub(in crate::compilation) const fn new(declared: &'search [CheckedConstraintKind]) -> Self {
        Self { declared, pending: &[] }
    }

    /// Whether a declared constraint states the predicate that a candidate requires with `substitution`.
    fn declares_predicate(
        self,
        compilation: &Compilation,
        predicate: PredicateSemanticSummary,
        substitution: bray_symbols::GenericSubstitutionId,
    ) -> Result<bool, FactQueryError> {
        let Some(condition) = predicate.condition() else {
            return Ok(false);
        };

        let condition = compilation
            .semantic_value_store()?
            .substitute_constant_term(condition, substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(self.declared.iter().any(|declared| {
            matches!(declared, CheckedConstraintKind::Predicate(declared)
                if declared.domain() == predicate.domain() && declared.condition() == Some(condition))
        }))
    }
}

impl Compilation {
    pub(in crate::compilation) fn implementation_candidate_constraint_outcome_with_evidence(
        &self,
        candidate: &ImplementationCandidate,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<ProofOutcome, FactQueryError> {
        if self.implementation_candidate_constraints_are_established(candidate, evidence, cancellation)? {
            return Ok(ProofOutcome::Proven);
        }

        let values = self.semantic_value_store()?;

        let substitution = values.generic_substitution_data(candidate.substitution());

        let obligation = GenericConstraintObligationKey::new(substitution.owner(), candidate.substitution());

        match self.generic_constraint_satisfaction_with_cancellation(obligation, cancellation) {
            Ok(result) => {
                diagnostics.add_range(result.diagnostics().clone());

                Ok(*result.value())
            }
            Err(FactQueryError::Cycle(_)) => Ok(ProofOutcome::Unknown),
            Err(error) => Err(error),
        }
    }

    fn implementation_candidate_constraints_are_established(
        &self,
        candidate: &ImplementationCandidate,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        if candidate.constraints().is_empty() {
            return Ok(true);
        }

        // A search that needs an implementation again, for the same or larger types, can't establish it.
        if evidence.pending.contains(&candidate.substitution())
            || self.grows_from_any(candidate.substitution(), evidence.pending)?
        {
            return Ok(false);
        }

        // The constraints of a built-in implementation for types with parts hold for each part.
        for substitution in
            self.element_substitutions(candidate.implementation().into_any(), candidate.substitution(), cancellation)?
        {
            if !self.candidate_constraints_are_established_under(candidate, substitution, evidence, cancellation)? {
                return Ok(false);
            }
        }

        Ok(true)
    }

    fn candidate_constraints_are_established_under(
        &self,
        candidate: &ImplementationCandidate,
        substitution: GenericSubstitutionId,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        for constraint in candidate.constraints() {
            if !self.evidence_establishes_constraint(candidate, constraint, substitution, evidence, cancellation)?
                && !self.constraint_holds_alone(constraint, substitution, evidence, cancellation)?
            {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Whether a constraint holds without the declared constraints. A search that has none decides that for all
    /// constraints of a candidate together.
    fn constraint_holds_alone(
        &self,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        if evidence.declared.is_empty() {
            return Ok(false);
        }

        let owner = self.semantic_value_store()?.generic_substitution_data(substitution).owner();

        match self.evaluate_constraint_once(owner, constraint, substitution, cancellation) {
            Ok(outcome) => Ok(*outcome.value() == ProofOutcome::Proven),
            Err(FactQueryError::Cycle(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether the declared constraints show one that a candidate requires.
    fn evidence_establishes_constraint(
        &self,
        candidate: &ImplementationCandidate,
        constraint: &GenericConstraintTemplate,
        substitution: GenericSubstitutionId,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        let (subject, application) = match constraint {
            GenericConstraintTemplate::Resolved(constraint) => match constraint.kind() {
                CheckedConstraintKind::TraitSatisfaction { subject, application } => {
                    let subject = values
                        .substitute_type(subject, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?;

                    let application = values
                        .substitute_trait_application(application, substitution)
                        .map_err(FactQueryError::SemanticValueStore)?;

                    (subject, application)
                }
                CheckedConstraintKind::Predicate(predicate) => {
                    return evidence.declares_predicate(self, predicate, substitution);
                }
                CheckedConstraintKind::TypeEquality { left, right } => {
                    return declares_equality(values, evidence, (left, right), substitution);
                }
                CheckedConstraintKind::Condition { condition, subject } => {
                    return self.declares_condition(evidence, (condition, subject), substitution, cancellation);
                }
            },
            GenericConstraintTemplate::TraitSatisfaction { subject, application, .. } => {
                let resolved =
                    self.resolve_trait_satisfaction_constraint(subject, application, substitution, cancellation)?;

                let Some(resolved) = resolved.value() else {
                    return Ok(false);
                };

                *resolved
            }
            GenericConstraintTemplate::Source { ordinal, .. } => {
                return match self.source_constraint_predicate(candidate, *ordinal, evidence, cancellation)? {
                    Some(predicate) => evidence.declares_predicate(self, predicate, substitution),
                    None => Ok(false),
                };
            }
            GenericConstraintTemplate::TypeEquality {
                left: TypeExpressionTemplate::Resolved(left),
                right: TypeExpressionTemplate::Resolved(right),
                ..
            } => {
                return declares_equality(values, evidence, (*left, *right), substitution);
            }
            GenericConstraintTemplate::Condition {
                condition,
                subject: TypeExpressionTemplate::Resolved(subject),
                ..
            } => {
                return self.declares_condition(evidence, (*condition, *subject), substitution, cancellation);
            }
            GenericConstraintTemplate::TypeEquality { .. } | GenericConstraintTemplate::Condition { .. } => {
                return Ok(false);
            }
        };

        Ok(evidence
            .declared
            .contains(&CheckedConstraintKind::TraitSatisfaction { subject, application })
            || self.evidence_shows_copyable(evidence, subject, application, cancellation)?
            || self.evidence_selects_implementation(candidate, subject, application, evidence, cancellation)?)
    }

    /// Whether an implementation needs a copyable type, and the types that the declared constraints call copyable make
    /// that type copyable.
    fn evidence_shows_copyable(
        &self,
        evidence: ConstraintEvidence<'_>,
        subject: TypeId,
        application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let copyable = values.trait_application_data(application).definition();

        if !self.is_copyable_trait(copyable)? {
            return Ok(false);
        }

        let known = evidence
            .declared
            .iter()
            .filter_map(|declared| match declared {
                CheckedConstraintKind::TraitSatisfaction { subject, application }
                    if values.trait_application_data(*application).definition() == copyable =>
                {
                    Some(*subject)
                }
                _ => None,
            })
            .collect::<Vec<_>>();

        if known.is_empty() {
            return Ok(false);
        }

        // The declarations of the types report their own errors.
        let mut reported = DiagnosticBag::new();

        bray_checker::type_is_copyable_with(&self.checker_context(cancellation)?, &known, subject, &mut reported)
            .map_err(FactQueryError::from)
    }

    /// Whether the type conditions that the declared constraints state show the one that a candidate requires.
    fn declares_condition(
        &self,
        evidence: ConstraintEvidence<'_>,
        (condition, subject): (TypeCondition, TypeId),
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let premises = evidence
            .declared
            .iter()
            .filter_map(|declared| self.condition_stated_by(*declared).transpose())
            .collect::<Result<Vec<_>, _>>()?;

        if premises.is_empty() {
            return Ok(false);
        }

        let subject = self
            .semantic_value_store()?
            .substitute_type(subject, substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        self.type_condition_holds(condition, subject, &premises, cancellation)
    }

    /// Returns the predicate that a candidate's source constraint states, when a declared constraint could state it too.
    fn source_constraint_predicate(
        &self,
        candidate: &ImplementationCandidate,
        ordinal: SymbolOrdinal,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<Option<PredicateSemanticSummary>, FactQueryError> {
        if !evidence
            .declared
            .iter()
            .any(|declared| matches!(declared, CheckedConstraintKind::Predicate(_)))
        {
            return Ok(None);
        }

        let owner = self
            .semantic_value_store()?
            .generic_substitution_data(candidate.substitution())
            .owner();

        let constraints = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        Ok(constraints
            .value()
            .constraints()
            .iter()
            .find(|constraint| constraint.ordinal() == ordinal)
            .and_then(|constraint| match constraint.kind() {
                CheckedConstraintKind::Predicate(predicate) => Some(predicate),
                _ => None,
            }))
    }

    /// Whether an implementation exists for a type that is still open because the declared constraints say enough about
    /// its parts.
    fn evidence_selects_implementation(
        &self,
        candidate: &ImplementationCandidate,
        subject: TypeId,
        application: TraitApplicationId,
        evidence: ConstraintEvidence<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        // Nothing implements a refinement. A type meets it when its implementation of the refined trait promises enough.
        let refined = applied_refined_trait_application(&self.binding_context(cancellation)?, application)
            .map_err(binding_query_error)?;

        let requirement = ImplementationRequirementKey::new(subject, refined.unwrap_or(application));

        if evidence.declared.is_empty() || self.requirement_is_concrete(requirement)? {
            return Ok(false);
        }

        let pending = [evidence.pending, &[candidate.substitution()]].concat();

        let nested = ConstraintEvidence { declared: evidence.declared, pending: &pending };

        let selection = self.compute_implementation_selection(requirement, nested, cancellation)?;

        let ImplementationSelection::Selected(implementation) = selection.value() else {
            return Ok(false);
        };

        if refined.is_none() {
            return Ok(true);
        }

        self.implementation_meets_refinement((subject, application), *implementation, evidence.declared, cancellation)
    }
}

/// Whether two types are equal for some generic arguments, or a declared constraint says that they are.
fn declares_equality(
    values: &SemanticValueStore,
    evidence: ConstraintEvidence<'_>,
    (left, right): (TypeId, TypeId),
    substitution: GenericSubstitutionId,
) -> Result<bool, FactQueryError> {
    let left = values
        .substitute_type(left, substitution)
        .map_err(FactQueryError::SemanticValueStore)?;

    let right = values
        .substitute_type(right, substitution)
        .map_err(FactQueryError::SemanticValueStore)?;

    // A declared equality holds either way around.
    Ok(left == right
        || evidence.declared.contains(&CheckedConstraintKind::TypeEquality { left, right })
        || evidence
            .declared
            .contains(&CheckedConstraintKind::TypeEquality { left: right, right: left }))
}
