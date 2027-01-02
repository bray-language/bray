use std::collections::BTreeSet;

use bray_compiler_known::CompilerKnownDeclarationKey;
use bray_diagnostics::{DiagnosticBag, DiagnosticNoteKind};
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, ConstantTermId, GenericConstraintObligationKey, GenericConstraintsQuery,
    GenericOwnerId, GenericSubstitutionId, GenericTypeConstraintsQuery, ImplementationRequirementKey,
    ImplementationSelection, ProofOutcome, SelfTypeContext, SymbolQueryRequest, TraitSymbolId, TypeCondition, TypeData,
    TypeId,
};

use super::super::generic_inference::InferenceFailure;
use super::surrounding::{active_generic_constraints, declared_constraints};
use crate::{
    CallableCandidate, CheckerQueryError, CheckerQueryResult, CheckerRequestContext, CheckerSemanticQueryProvider,
    CheckerUnitView,
};

fn candidate_constraint_outcome<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    diagnostics: &mut DiagnosticBag,
) -> Result<ProofOutcome, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    // A callable value that names no declaration has no constraints.
    let Some(substitution_id) = candidate.generic_substitution() else {
        return Ok(ProofOutcome::Proven);
    };

    let substitution = request.semantic_values().generic_substitution_data(substitution_id);

    let obligation = GenericConstraintObligationKey::new(substitution.owner(), substitution_id);
    let outcome = generic_constraint_outcome(request, obligation, diagnostics)?;

    if outcome != ProofOutcome::Proven {
        return Ok(outcome);
    }

    constructor_implementation_outcome(request, candidate, substitution_id, diagnostics)
}

/// Proves the constraints of the implementation that declares a constructor. Every other member is found on its type,
/// where its implementation was already checked.
fn constructor_implementation_outcome<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    substitution: GenericSubstitutionId,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<ProofOutcome, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let bray_bound_tree::BoundCallableTarget::Declaration(instance) = candidate.resolution().target() else {
        return Ok(ProofOutcome::Proven);
    };

    let constructor = instance.definition().symbol();

    if !matches!(constructor, AnySymbolId::Constructor(_)) {
        return Ok(ProofOutcome::Proven);
    }

    let Some(SelfTypeContext::Implementation(implementation)) =
        request.context().enclosing_self_type_context(constructor)?
    else {
        return Ok(ProofOutcome::Proven);
    };

    let owner = GenericOwnerId::try_new(implementation.into_any()).expect("an implementation is a generic owner");

    let substitution = request
        .semantic_values()
        .inherit_generic_substitution(substitution, owner)
        .expect("a constructor's arguments include those of its implementation");

    generic_constraint_outcome(request, GenericConstraintObligationKey::new(owner, substitution), diagnostics)
}

/// Keeps a candidate whose constraints hold, with the implementations they select. A candidate whose constraints are
/// disproven can give the hint for the error when no candidate remains. A constraint that nothing decides doesn't hold. A
/// constraint with an error of its own doesn't rule out the candidate, so that the call has no other error.
pub(super) fn admit_candidate<C>(
    request: CheckerUnitView<'_, C>,
    candidate: CallableCandidate,
    admitted: &mut Vec<CallableCandidate>,
    rejections: &mut CandidateRejections,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<(), C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    match candidate_constraint_outcome(request, &candidate, diagnostics)? {
        ProofOutcome::Proven => {
            let selections = generic_constraint_implementation_selections(request, &candidate, diagnostics)?;

            admitted.push(candidate.with_implementation_selections(selections));
        }
        ProofOutcome::Disproven => {
            if rejections.hint.is_none() {
                rejections.hint = disproven_candidate_hint(request, &candidate, diagnostics)?;
            }

            rejections.unmet.push(candidate);
        }
        // What the enclosing declarations state doesn't give an open type the condition or the refinement.
        ProofOutcome::Unknown => {
            if rejections.hint.is_none() {
                rejections.hint = candidate_condition_rejection(request, &candidate, diagnostics)?;
            }

            if rejections.hint.is_none() {
                rejections.hint = unmet_constraint_rejection(request, &candidate, diagnostics)?;
            }

            rejections.unmet.push(candidate);
        }
        ProofOutcome::Recovered => admitted.push(candidate),
    }

    Ok(())
}

/// The candidates of a call that were left out because of their constraints.
#[derive(Clone, Default)]
pub(super) struct CandidateRejections {
    /// The hint for a call whose candidates were all left out, from the first candidate that has one, such as an integer
    /// arithmetic policy called with a type that isn't an integer type.
    pub(super) hint: Option<CandidateRejection>,
    /// The candidates whose constraints don't hold.
    pub(super) unmet: Vec<CallableCandidate>,
}

/// Why the only candidates of a call were rejected, when that says more than that none applies.
#[derive(Clone, Copy, Debug)]
pub(super) enum CandidateRejection {
    /// A hint for the error that no candidate applies.
    Hint(DiagnosticNoteKind),
    /// A type that the call gives doesn't satisfy a type condition of the candidate.
    Condition {
        condition: TypeCondition,
        subject: TypeId,
    },
    /// The call gives a type where a constraint of the candidate needs another one.
    UnequalTypes {
        actual: TypeId,
        expected: TypeId,
    },
    /// The generic arguments of the call don't meet this condition of the candidate.
    UnmetCondition {
        /// The condition for the generic arguments of the call.
        condition: ConstantTermId,
        /// The condition as the candidate declares it.
        declared: ConstantTermId,
    },
    /// The arguments of the call don't decide the generic arguments that it leaves out.
    GenericArguments(InferenceFailure),
}

/// Returns why a candidate whose constraints were disproven was rejected, or nothing when no more is known.
///
/// A candidate that asks for a trait refinement of a type that implements the refined trait gets a hint.
fn disproven_candidate_hint<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<Option<CandidateRejection>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    if !matches!(
        candidate.resolution().target(),
        bray_bound_tree::BoundCallableTarget::Declaration(_)
    ) {
        return Ok(None);
    }

    if let Some(rejection) = candidate_condition_rejection(request, candidate, diagnostics)? {
        return Ok(Some(rejection));
    }

    unmet_constraint_rejection(request, candidate, diagnostics)
}

/// Explains the first trait, type equality or constant condition that a candidate asks for and the call doesn't give.
///
/// A trait refinement gets a hint when the type implements the refined trait, or when the enclosing declarations require
/// that. Any other trait has no explanation of its own.
fn unmet_constraint_rejection<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<Option<CandidateRejection>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(substitution) = candidate.generic_substitution() else {
        return Ok(None);
    };

    let owner = request.semantic_values().generic_substitution_data(substitution).owner();

    let required = request.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))?;

    let values = request.semantic_values();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    let mut active = None;

    for required in required.value().constraints() {
        // Type conditions have an explanation of their own.
        if matches!(required.kind(), CheckedConstraintKind::Condition { .. }) {
            continue;
        }

        let constraint = values
            .substitute_value(&required.kind(), substitution)
            .expect("a checked constraint belongs to its semantic store");

        let constraint = normalizer.normalize_constraint_types(constraint)?;

        diagnostics.extend(normalizer.take_diagnostics());

        if active.is_none() {
            active = Some(active_generic_constraints(
                request.context(),
                request.semantic_context(),
                diagnostics,
                &mut normalizer,
            )?);
        }

        let active = active.as_ref().expect("the constraints were just found");

        if constraint_follows(request.context(), constraint, active, diagnostics)? {
            continue;
        }

        let (subject, application) = match constraint {
            CheckedConstraintKind::TraitSatisfaction { subject, application } => (subject, application),
            CheckedConstraintKind::TypeEquality { left: actual, right: expected } => {
                return Ok(Some(CandidateRejection::UnequalTypes { actual, expected }));
            }
            CheckedConstraintKind::Predicate(predicate) => {
                let obligation = GenericConstraintObligationKey::new(owner, substitution);
                let decided = request.context().generic_constraint(obligation, required.ordinal())?;

                diagnostics.extend(decided.diagnostics().iter().cloned());

                if *decided.value() == ProofOutcome::Proven {
                    continue;
                }

                let CheckedConstraintKind::Predicate(declared) = required.kind() else {
                    unreachable!("generic arguments don't change the kind of a constraint");
                };

                return Ok(predicate
                    .condition()
                    .zip(declared.condition())
                    .map(|(condition, declared)| CandidateRejection::UnmetCondition { condition, declared }));
            }
            CheckedConstraintKind::Condition { .. } => unreachable!("type conditions were left out"),
        };

        let Some(refined) = request.context().refined_trait_application(application)? else {
            return Ok(None);
        };

        let is_required = active.contains(&CheckedConstraintKind::TraitSatisfaction { subject, application: refined });

        // A type that implements the refined trait misses the refinement only through what its declarations promise.
        let selection = request.implementation_selection_with_constraint_evidence(
            ImplementationRequirementKey::new(subject, refined),
            &[],
        )?;

        diagnostics.extend(selection.diagnostics().iter().cloned());

        let has_refined = is_required || matches!(selection.value(), ImplementationSelection::Selected(_));

        return Ok(has_refined.then_some(CandidateRejection::Hint(DiagnosticNoteKind::MeetTraitRefinement)));
    }

    Ok(None)
}

/// Returns the first type condition of a candidate that a type of the call doesn't satisfy, where the constraints of
/// the enclosing declarations hold.
fn candidate_condition_rejection<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<Option<CandidateRejection>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(substitution) = candidate.generic_substitution() else {
        return Ok(None);
    };

    let owner = request.semantic_values().generic_substitution_data(substitution).owner();
    let required = request.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))?;
    let constraints = required.value().constraints();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);
    let mut premises = None;

    for constraint in constraints {
        let CheckedConstraintKind::Condition { condition, subject } = constraint.kind() else {
            continue;
        };

        let subject = request
            .semantic_values()
            .substitute_type(subject, substitution)
            .expect("checked condition substitution is valid");

        let subject = normalizer.normalize_type(subject)?;

        if premises.is_none() {
            let active = active_generic_constraints(
                request.context(),
                request.semantic_context(),
                diagnostics,
                &mut normalizer,
            )?;

            premises = Some((condition_premises(request.context(), &active), active));
        }

        let (premises, active) = premises.as_ref().expect("the premises were just found");

        if !request.context().type_condition_holds(condition, subject, premises)? {
            // A type without the trait has no such member. Then the trait is what the call lacks.
            if let TypeData::TypeValuedMemberProjection { subject, application, .. } =
                *request.semantic_values().type_data(subject)
                && !constraint_follows(
                    request.context(),
                    CheckedConstraintKind::TraitSatisfaction { subject, application },
                    active,
                    diagnostics,
                )?
            {
                continue;
            }

            diagnostics.extend(normalizer.take_diagnostics());

            return Ok(Some(CandidateRejection::Condition { condition, subject }));
        }
    }

    diagnostics.extend(normalizer.take_diagnostics());

    Ok(None)
}

/// Returns the type conditions that some constraints state, with copyable types as disposable.
fn condition_premises<C>(context: &C, constraints: &BTreeSet<CheckedConstraintKind>) -> Vec<(TypeCondition, TypeId)>
where
    C: CheckerRequestContext + ?Sized,
{
    let stated = constraints.iter().filter_map(|constraint| match *constraint {
        CheckedConstraintKind::Condition { condition, subject } => Some((condition, subject)),
        _ => None,
    });

    // A copyable type declares no finalizer or destructor, so it can end anywhere.
    let copyable = copyable_subjects(context, constraints).map(|subject| (TypeCondition::Disposable, subject));

    stated.chain(copyable).collect()
}

/// Proves the constraints of a generic declaration where a unit uses it.
pub fn generic_constraint_outcome<C>(
    request: CheckerUnitView<'_, C>,
    obligation: GenericConstraintObligationKey,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<ProofOutcome, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    constraint_outcome(request.context(), obligation, diagnostics, |normalizer, diagnostics| {
        active_generic_constraints(request.context(), request.semantic_context(), diagnostics, normalizer)
    })
}

/// Proves the constraints of a generic declaration where another declaration uses it, such as in its signature.
pub fn declared_constraint_outcome<C>(
    context: &C,
    declaration: AnySymbolId,
    obligation: GenericConstraintObligationKey,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<ProofOutcome, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    constraint_outcome(context, obligation, diagnostics, |normalizer, diagnostics| {
        declared_constraints(context, declaration, diagnostics, normalizer)
    })
}

/// Whether a constraint follows from what a unit can rely on.
pub fn constraint_follows_in_unit<C>(
    request: CheckerUnitView<'_, C>,
    constraint: CheckedConstraintKind,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<bool, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let context = request.context();
    let mut normalizer = crate::TypeNormalizer::new(context, None);
    let active = active_generic_constraints(context, request.semantic_context(), diagnostics, &mut normalizer)?;

    constraint_follows(context, constraint, &active, diagnostics)
}

/// Whether a constraint follows from what a declaration and the declarations around it state.
pub fn constraint_follows_in_declaration<C>(
    context: &C,
    declaration: AnySymbolId,
    constraint: CheckedConstraintKind,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<bool, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut normalizer = crate::TypeNormalizer::new(context, None);
    let active = declared_constraints(context, declaration, diagnostics, &mut normalizer)?;

    constraint_follows(context, constraint, &active, diagnostics)
}

/// Proves constraints from what the surrounding declarations state, and otherwise from the arguments themselves.
///
/// What the surrounding declarations state with an error could prove a constraint about their own type parameters, so
/// that constraint gets no error of its own.
fn constraint_outcome<'context, C>(
    context: &'context C,
    obligation: GenericConstraintObligationKey,
    diagnostics: &mut DiagnosticBag,
    surrounding: impl FnOnce(
        &mut crate::TypeNormalizer<'context, C>,
        &mut DiagnosticBag,
    ) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>,
) -> CheckerQueryResult<ProofOutcome, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let stated = stated_constraint_outcome(context, obligation, diagnostics, surrounding)?;

    if stated == ProofOutcome::Proven {
        return Ok(stated);
    }

    let result = context.generic_constraints(obligation)?;

    diagnostics.extend(result.diagnostics().iter().cloned());

    Ok(match (*result.value(), stated) {
        (ProofOutcome::Unknown | ProofOutcome::Disproven, ProofOutcome::Recovered) => stated,
        (outcome, _) => outcome,
    })
}

/// Returns whether what the surrounding declarations state proves constraints. The outcome is recovered when they don't,
/// but could without an error in what they state, and when the constraints themselves have an error.
fn stated_constraint_outcome<'context, C>(
    context: &'context C,
    obligation: GenericConstraintObligationKey,
    diagnostics: &mut DiagnosticBag,
    surrounding: impl FnOnce(
        &mut crate::TypeNormalizer<'context, C>,
        &mut DiagnosticBag,
    ) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>,
) -> CheckerQueryResult<ProofOutcome, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let required =
        context.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(obligation.owner()))?;

    if required.diagnostics().has_errors() {
        diagnostics.extend(required.diagnostics().iter().cloned());

        return Ok(ProofOutcome::Recovered);
    }

    if required.value().constraints().is_empty() {
        return Ok(ProofOutcome::Proven);
    }

    let mut normalizer = crate::TypeNormalizer::new(context, None);
    let mut reported = DiagnosticBag::new();
    let active = surrounding(&mut normalizer, &mut reported)?;

    let is_concrete = context.semantic_values().substitution_is_concrete(obligation.substitution());

    let unproven = if reported.has_errors() && !is_concrete {
        ProofOutcome::Recovered
    } else {
        ProofOutcome::Unknown
    };

    diagnostics.extend(reported);

    for constraint in required.value().constraints() {
        if constrains_implementing_type(context.semantic_values(), obligation.owner(), constraint.kind()) {
            continue;
        }

        let required = context
            .semantic_values()
            .substitute_value(&constraint.kind(), obligation.substitution())
            .expect("a checked constraint belongs to its semantic store");

        if constraint_follows(context, required, &active, diagnostics)? {
            continue;
        }

        // A predicate about arguments that are known holds or fails, whatever the other arguments are.
        if constraint.predicate().is_some_and(|predicate| predicate.condition().is_some()) {
            let decided = context.generic_constraint(obligation, constraint.ordinal())?;

            diagnostics.extend(decided.diagnostics().iter().cloned());

            if *decided.value() == ProofOutcome::Proven {
                continue;
            }
        }

        return Ok(unproven);
    }

    Ok(ProofOutcome::Proven)
}

/// Whether a constraint follows from the `known` ones, which are normalized. A constant predicate follows only when one
/// of them states it.
pub fn constraint_follows<C>(
    context: &C,
    constraint: CheckedConstraintKind,
    known: &BTreeSet<CheckedConstraintKind>,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<bool, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut normalizer = crate::TypeNormalizer::new(context, None);

    let constraint = normalizer.normalize_constraint_types(constraint)?;

    diagnostics.extend(normalizer.take_diagnostics());

    if known.contains(&constraint) {
        return Ok(true);
    }

    match constraint {
        CheckedConstraintKind::Predicate(predicate) => Ok(predicate.condition().is_some()
            && known.iter().any(|candidate| {
                matches!(candidate, CheckedConstraintKind::Predicate(candidate)
                    if candidate.domain() == predicate.domain() && candidate.condition() == predicate.condition())
            })),
        CheckedConstraintKind::TypeEquality { left, right } => Ok(left == right),
        CheckedConstraintKind::Condition { condition, subject } => {
            context.type_condition_holds(condition, subject, &condition_premises(context, known))
        }
        CheckedConstraintKind::TraitSatisfaction { subject, application } => {
            if crate::is_built_in_conversion(context, subject, application)? {
                return Ok(true);
            }

            let definition = context.semantic_values().trait_application_data(application).definition();

            if Some(definition) == copyable_trait(context) {
                let copyable = copyable_subjects(context, known).collect::<Vec<_>>();

                return crate::storage::type_is_copyable_with(context, &copyable, subject, diagnostics);
            }

            let known = known.iter().copied().collect::<Vec<_>>();
            let refined = context.refined_trait_application(application)?;

            let selection = context.implementation_selection_with_constraint_evidence(
                ImplementationRequirementKey::new(subject, refined.unwrap_or(application)),
                &known,
            )?;

            diagnostics.extend(selection.diagnostics().iter().cloned());

            match (selection.value(), refined) {
                (ImplementationSelection::Selected(implementation), Some(_)) => {
                    context.implementation_meets_refinement((subject, application), *implementation, &known)
                }
                (ImplementationSelection::Selected(_), None) => Ok(true),
                _ => Ok(false),
            }
        }
    }
}

pub(super) fn copyable_trait<C>(context: &C) -> Option<TraitSymbolId>
where
    C: CheckerRequestContext + ?Sized,
{
    let key = CompilerKnownDeclarationKey::try_new("Copyable")?;

    context.available_compiler_known_symbols().declaration_symbol(&key)
}

/// Returns the types that some constraints say are copyable.
pub(super) fn copyable_subjects<C>(
    context: &C,
    constraints: &BTreeSet<CheckedConstraintKind>,
) -> impl Iterator<Item = TypeId>
where
    C: CheckerRequestContext + ?Sized,
{
    let copyable = copyable_trait(context);

    constraints.iter().filter_map(move |constraint| match *constraint {
        CheckedConstraintKind::TraitSatisfaction { subject, application }
            if Some(context.semantic_values().trait_application_data(application).definition()) == copyable =>
        {
            Some(subject)
        }
        _ => None,
    })
}

/// Whether a constraint of a trait is about the type that implements the trait. Each implementation proves such a
/// constraint, so naming the trait doesn't have to.
pub fn constrains_implementing_type(
    values: &bray_symbols::SemanticValueStore,
    owner: GenericOwnerId,
    constraint: CheckedConstraintKind,
) -> bool {
    let AnySymbolId::Trait(definition) = owner.symbol() else {
        return false;
    };

    let other = values.intern_type(TypeData::Error).expect("the error type is always available");

    let replaced = values
        .substitute_contextual_self_in_value(&constraint, SelfTypeContext::Trait(definition), other)
        .expect("a checked constraint belongs to its semantic store");

    replaced != constraint
}

fn generic_constraint_implementation_selections<C>(
    request: CheckerUnitView<'_, C>,
    candidate: &CallableCandidate,
    diagnostics: &mut DiagnosticBag,
) -> Result<Vec<crate::ImplementationSelectionEvidence>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(substitution) = candidate.generic_substitution() else {
        return Ok(Vec::new());
    };

    let substitution_data = request.semantic_values().generic_substitution_data(substitution);

    let constraints =
        request.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(substitution_data.owner()))?;

    diagnostics.extend(constraints.diagnostics().iter().cloned());

    if constraints.diagnostics().has_errors() || constraints.value().constraints().is_empty() {
        return Ok(Vec::new());
    }

    let mut selections = Vec::new();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    let evidence =
        active_generic_constraints(request.context(), request.semantic_context(), diagnostics, &mut normalizer)?
            .into_iter()
            .collect::<Vec<_>>();

    for constraint in constraints.value().constraints() {
        let CheckedConstraintKind::TraitSatisfaction { subject, application } = constraint.kind() else {
            continue;
        };

        let subject = request
            .semantic_values()
            .substitute_type(subject, substitution).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in generic_constraint_implementation_selections: {error:?}"));

        let application = request
            .semantic_values()
            .substitute_trait_application(application, substitution).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in generic_constraint_implementation_selections: {error:?}"));

        let stated = request
            .context()
            .stated_implementation(substitution, ImplementationRequirementKey::new(subject, application))?;

        if let Some(stated) = stated {
            selections.push(crate::ImplementationSelectionEvidence::new(
                ImplementationRequirementKey::new(subject, application),
                ImplementationSelection::Selected(stated),
            ));

            continue;
        }

        let subject = normalizer.normalize_type(subject)?;
        let application = normalizer.normalize_trait_application(application)?;

        diagnostics.extend(normalizer.take_diagnostics());

        if crate::is_built_in_conversion(request.context(), subject, application)? {
            continue;
        }

        let requirement = ImplementationRequirementKey::new(subject, application);

        let selection = request.implementation_selection_with_constraint_evidence(requirement, &evidence)?;

        diagnostics.extend(selection.diagnostics().iter().cloned());

        if matches!(selection.value(), ImplementationSelection::Selected(_)) {
            selections.push(crate::ImplementationSelectionEvidence::new(
                requirement,
                selection.value().clone(),
            ));
        }
    }

    Ok(selections)
}
