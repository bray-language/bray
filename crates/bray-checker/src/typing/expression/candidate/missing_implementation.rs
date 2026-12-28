use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundExpressionId, CheckedExpressionTypes, MemberTarget};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{
    CallableSignatureQuery, CheckedConstraintKind, GenericConstraintObligationKey, GenericConstraintsQuery,
    GenericSubstitutionId, GenericTypeConstraintsQuery, ImplementationRequirementKey, ProofOutcome, SemanticReference,
    SemanticValueStore, SymbolQueryRequest, TraitApplicationId, TypeData, TypeId,
};

use super::constraints::{constrains_implementing_type, constraint_follows, copyable_subjects, copyable_trait};
use super::converge::select_prepared_call;
use super::prepare::PreparedCall;
use super::surrounding::active_generic_constraints;
use crate::diagnostic::{diagnostic_applied_trait, diagnostic_type, expression_span};
use crate::storage::uncopyable_part;
use crate::{
    CallableCandidate, CandidateSelection, CheckerOutcome, CheckerQueryError, CheckerQueryResult,
    CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView, unimported_implementation_diagnostic,
};

/// Names a trait that a type of the call doesn't implement, when the call would select one of the candidates with it.
///
/// An implementation of another package comes first, when an import brings in every one that the candidate lacks.
/// Otherwise the error is about what the first such candidate lacks, unless `is_explained` says that the caller knows
/// more. This looks at every implementation of every dependency, so only an error asks for it.
pub(super) fn missing_implementation_error<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, MemberTarget>,
    unmet: &[CallableCandidate],
    is_explained: bool,
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let span = expression_span(request, prepared.expression);
    let active = active_constraints(request)?;
    let mut first = None;

    for candidate in unmet {
        let candidates = std::slice::from_ref(candidate);

        let is_selected = match select_prepared_call(request, types, prepared, member_targets, candidates, true) {
            CheckerOutcome::Complete(selection) => matches!(selection.value(), CandidateSelection::Selected(_)),
            CheckerOutcome::Cancelled => return Err(CheckerQueryError::Cancelled),
            CheckerOutcome::UpstreamFailure(error) => return Err(CheckerQueryError::Upstream(error)),
        };

        let Some(substitution) = candidate.generic_substitution().filter(|_| is_selected) else {
            continue;
        };

        let Some(lacked) = lacked_constraints(request, substitution, &active)? else {
            continue;
        };

        let unimported = request.context().unimported_implementation(
            request.semantic_context(),
            &lacked.missing,
            &lacked.dependent,
        )?;

        if let Some((subject, implementation)) = unimported {
            return unimported_implementation_diagnostic(request.context(), span, implementation, subject).map(Some);
        }

        first = first.or(Some(lacked));
    }

    match first.filter(|_| !is_explained) {
        Some(lacked) => lacked_trait_diagnostic(request, span, &lacked, &active),
        None => Ok(None),
    }
}

/// Reports the first trait that no import can give, or else the first implementation that a part of a type needs an
/// import for.
fn lacked_trait_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    span: SourceSpan,
    lacked: &LackedConstraints,
    active: &BTreeSet<CheckedConstraintKind>,
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut unimported = None;

    for &(subject, application) in lacked.missing.iter().chain(&lacked.open_members) {
        let lack = innermost_lack(request, subject, application, active)?;

        let found = request
            .context()
            .unimported_implementation(request.semantic_context(), &[lack], &[])?;

        match found {
            // An import for the type itself doesn't help the call, or the search for all of them would have found it.
            Some(_) if lack == (subject, application) => {}
            Some(found) => unimported = unimported.or(Some(found)),
            None => return missing_trait_diagnostic(request.context(), span, lack.0, lack.1).map(Some),
        }
    }

    unimported
        .map(|(subject, implementation)| {
            unimported_implementation_diagnostic(request.context(), span, implementation, subject)
        })
        .transpose()
}

/// Returns the part of a type that keeps the type from implementing a trait, with the trait that this part lacks.
///
/// `List<Plain>` implements what its implementation gives it only when `Plain` meets the constraints of that
/// implementation. The type itself is the answer when nothing about its parts explains the lack.
fn innermost_lack<C>(
    request: CheckerUnitView<'_, C>,
    subject: TypeId,
    application: TraitApplicationId,
    active: &BTreeSet<CheckedConstraintKind>,
) -> CheckerQueryResult<(TypeId, TraitApplicationId), C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let context = request.context();
    let mut lack = (subject, application);
    let mut visited = BTreeSet::new();

    while visited.insert(lack) {
        let (subject, application) = lack;

        let definition = context.semantic_values().trait_application_data(application).definition();

        if Some(definition) == copyable_trait(context) {
            let known = copyable_subjects(context, active).collect::<Vec<_>>();

            return Ok((uncopyable_part(context, &known, subject)?, application));
        }

        let implemented = context.refined_trait_application(application)?.unwrap_or(application);
        let requirement = ImplementationRequirementKey::new(subject, implemented);

        let Some(substitution) = context.fitting_implementation(requirement)? else {
            return Ok(lack);
        };

        let inner = lacked_constraints(request, substitution, active)?
            .and_then(|lacked| lacked.missing.iter().chain(&lacked.open_members).next().copied());

        match inner {
            Some(inner) => lack = inner,
            None => return Ok(lack),
        }
    }

    // The implementations need each other.
    Ok((subject, application))
}

/// Says that a type lacks a trait that the call at `span` needs, and how the type can get it.
fn missing_trait_diagnostic<C>(
    context: &C,
    span: SourceSpan,
    subject: TypeId,
    application: TraitApplicationId,
) -> CheckerQueryResult<Diagnostic, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let values = context.semantic_values();
    let definition = values.trait_application_data(application).definition();
    let subject_data = values.type_data(subject);

    let note = if matches!(
        subject_data,
        TypeData::TypeParameter(_) | TypeData::TypeValuedMemberProjection { .. }
    ) {
        Some(DiagnosticNoteKind::ConstrainTypeParameter)
    } else if Some(definition) == copyable_trait(context) {
        // Only a declared type can get the directive.
        matches!(subject_data, TypeData::Named { .. }).then_some(DiagnosticNoteKind::DeclareCopyDirective)
    } else if context.refined_trait_application(application)?.is_some() {
        Some(DiagnosticNoteKind::ImplementRefinedTrait)
    } else {
        Some(DiagnosticNoteKind::ImplementTraitForCall)
    };

    let diagnostic = Diagnostic::new(DiagnosticKind::CheckingTypeLacksTrait, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
        .with_arg(DiagnosticArg::expected_type(diagnostic_applied_trait(context, application)?))
        .with_arg(DiagnosticArg::actual_type(diagnostic_type(context, subject)?));

    Ok(match note {
        Some(note) => diagnostic.with_note(DiagnosticNote::new(note)),
        None => diagnostic,
    })
}

/// Returns the constraints that hold around the call.
fn active_constraints<C>(
    request: CheckerUnitView<'_, C>,
) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    // The check of the candidate already reported what is wrong with a constraint.
    let mut reported = DiagnosticBag::new();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    active_generic_constraints(request.context(), request.semantic_context(), &mut reported, &mut normalizer)
}

/// The constraints that need another implementation.
struct LackedConstraints {
    /// The types that lack an implementation of a trait.
    missing: Vec<(TypeId, TraitApplicationId)>,
    /// The constraints on what such an implementation gives.
    dependent: Vec<CheckedConstraintKind>,
    /// The members of type parameters that lack a trait, when no type lacks an implementation. Only a constraint of the
    /// surrounding declaration can give them one.
    open_members: Vec<(TypeId, TraitApplicationId)>,
}

/// Returns the constraints that a generic instance lacks an implementation for, or `None` when another one doesn't hold
/// either.
fn lacked_constraints<C>(
    request: CheckerUnitView<'_, C>,
    substitution: GenericSubstitutionId,
    active: &BTreeSet<CheckedConstraintKind>,
) -> CheckerQueryResult<Option<LackedConstraints>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let values = request.semantic_values();
    let owner = values.generic_substitution_data(substitution).owner();
    let obligation = GenericConstraintObligationKey::new(owner, substitution);
    let required = request.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))?;

    // The check of the candidate already reported what is wrong with a constraint.
    let mut reported = DiagnosticBag::new();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    let mut missing = Vec::new();
    let mut dependent = Vec::new();

    for constraint in required.value().constraints() {
        if constrains_implementing_type(values, owner, constraint.kind()) {
            continue;
        }

        let kind = values
            .substitute_value(&constraint.kind(), substitution)
            .expect("a checked constraint belongs to its semantic store");

        if constraint_follows(request.context(), kind, active, &mut reported)?
            || *request.context().generic_constraint(obligation, constraint.ordinal())?.value() == ProofOutcome::Proven
        {
            continue;
        }

        match normalizer.normalize_constraint_types(kind)? {
            constraint @ CheckedConstraintKind::TypeEquality { left, right }
                if names_open_member(values, left) || names_open_member(values, right) =>
            {
                dependent.push(constraint);
            }
            constraint @ (CheckedConstraintKind::Condition { subject, .. }
            | CheckedConstraintKind::TraitSatisfaction { subject, .. })
                if names_open_member(values, subject) =>
            {
                dependent.push(constraint);
            }
            CheckedConstraintKind::TraitSatisfaction { subject, application } => missing.push((subject, application)),
            _ => return Ok(None),
        }
    }

    let open_members = if missing.is_empty() {
        dependent
            .iter()
            .filter_map(|constraint| match *constraint {
                CheckedConstraintKind::TraitSatisfaction { subject, application } => Some((subject, application)),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };

    Ok(Some(LackedConstraints { missing, dependent, open_members }))
}

/// Whether a normalized type names a member of a trait that no implementation gives.
fn names_open_member(values: &SemanticValueStore, ty: TypeId) -> bool {
    let mut pending = vec![SemanticReference::Type(ty)];

    while let Some(reference) = pending.pop() {
        if let SemanticReference::Type(ty) = &reference
            && matches!(values.type_data(*ty), TypeData::TypeValuedMemberProjection { .. })
        {
            return true;
        }

        values.written_references(reference, |reference| pending.push(reference));
    }

    false
}
