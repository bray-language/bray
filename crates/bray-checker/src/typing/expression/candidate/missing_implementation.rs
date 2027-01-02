use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundExpressionId, CheckedExpressionTypes, MemberTarget};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{
    CallableSignatureQuery, CheckedConstraintKind, GenericConstraintObligationKey, GenericConstraintsQuery,
    GenericSubstitutionId, GenericTypeConstraintsQuery, ImplementationRequirementKey, ProofOutcome, SemanticReference,
    SemanticValueStore, SymbolKeyData, SymbolQueryRequest, TraitApplicationId, TypeData, TypeId,
};

use super::constraints::{constrains_implementing_type, constraint_follows, copyable_subjects, copyable_trait};
use super::converge::select_prepared_call;
use super::prepare::PreparedCall;
use super::surrounding::active_generic_constraints;
use crate::diagnostic::{diagnostic_applied_trait, diagnostic_type, expression_span};
use crate::representation::type_representation_for_context;
use crate::storage::uncopyable_part;
use crate::typing::selection::{failed_operator_note, tries_operation};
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

/// Names the trait that the first operand of an operator without an implementation lacks, or that a part of its type
/// lacks. Returns nothing when more is known about the operands, or when they have an error of their own. What the
/// surrounding declarations state with an error could give their type parameters the trait, so it's that error then.
pub fn lacked_operator_trait_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
    requirement: ImplementationRequirementKey,
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let operands = request
        .view()
        .expression(expression)
        .expect("an operator is an expression of its unit")
        .child_expressions();

    let is_known = operands.into_iter().all(|operand| {
        types
            .expression(operand)
            .is_some_and(|result| !result.is_recovered() && !request.semantic_values().type_has_error(result.ty()))
    });

    if !is_known || failed_operator_note(request, types, expression)?.is_some() {
        return Ok(None);
    }

    let mut reported = DiagnosticBag::new();
    let mut normalizer = crate::TypeNormalizer::new(request.context(), None);

    let active =
        active_generic_constraints(request.context(), request.semantic_context(), &mut reported, &mut normalizer)?;

    if !request.semantic_values().type_is_concrete(requirement.subject())
        && let Some(error) = reported
            .into_iter()
            .find(|diagnostic| diagnostic.severity() == SeverityKind::Error)
    {
        return Ok(Some(error));
    }

    let lacked = LackedConstraints {
        missing: vec![(requirement.subject(), requirement.trait_application())],
        dependent: Vec::new(),
        open_members: Vec::new(),
    };

    if tries_operation(request, types, expression) {
        return missing_trait_diagnostic(
            request.context(),
            expression_span(request, expression),
            requirement.subject(),
            requirement.trait_application(),
            Some(DiagnosticNoteKind::ParenthesizeTriedValue),
        )
        .map(Some);
    }

    lacked_trait_diagnostic(request, expression_span(request, expression), &lacked, &active)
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
        // The unresolved name in the type has its own error.
        if request.semantic_values().type_has_error(subject) {
            continue;
        }

        let lack = innermost_lack(request, subject, application, active)?;

        let found = request
            .context()
            .unimported_implementation(request.semantic_context(), &[lack], &[])?;

        match found {
            // An import for the type itself doesn't help the call, or the search for all of them would have found it.
            Some(_) if lack == (subject, application) => {}
            Some(found) => unimported = unimported.or(Some(found)),
            None => {
                let note = lacked_trait_note(request.context(), lack.0, lack.1)?;

                return missing_trait_diagnostic(request.context(), span, lack.0, lack.1, note).map(Some);
            }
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
///
/// A step goes to a strict part of the type, or to other types of the requirement. `Output` implements `Takes<Plain>`
/// only when `Plain` can be written to an output, so the search also gets from the one to the other. Such a step needs a
/// new requirement that isn't larger than the first one. There is only a limited number of those, so the search ends for
/// every implementation.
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
    let values = context.semantic_values();

    let (mut subject, mut application) = (subject, application);

    let first_size = requirement_size(values, subject, application);
    let mut visited = BTreeSet::from([(subject, application)]);

    loop {
        if Some(values.trait_application_data(application).definition()) == copyable_trait(context) {
            let known = copyable_subjects(context, active).collect::<Vec<_>>();

            return Ok((uncopyable_part(context, &known, subject)?, application));
        }

        let implemented = context.refined_trait_application(application)?.unwrap_or(application);
        let requirement = ImplementationRequirementKey::new(subject, implemented);

        let mut inner = None;

        for substitution in context.fitting_implementation(requirement)? {
            inner = lacked_constraints(request, substitution, active)?
                .and_then(|lacked| lacked.missing.iter().chain(&lacked.open_members).next().copied())
                .filter(|&(part, needed)| {
                    let is_part = |ty: TypeId, _: &TypeData| ty == part;

                    let is_other_type = || {
                        names_type(values, SemanticReference::TraitApplication(application), is_part)
                            && requirement_size(values, part, needed) <= first_size
                            && !visited.contains(&(part, needed))
                    };

                    part != subject
                        && (names_type(values, SemanticReference::Type(subject), is_part) || is_other_type())
                });

            if inner.is_some() {
                break;
            }
        }

        match inner {
            Some(inner) => {
                visited.insert(inner);
                (subject, application) = inner;
            }
            None => return Ok((subject, application)),
        }
    }
}

/// Says that a type lacks a trait that the expression at `span` needs. `note` is what the program can do about it.
fn missing_trait_diagnostic<C>(
    context: &C,
    span: SourceSpan,
    subject: TypeId,
    application: TraitApplicationId,
    note: Option<DiagnosticNoteKind>,
) -> CheckerQueryResult<Diagnostic, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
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

/// Returns how a type can get a trait that it lacks, or what the program can do without it.
fn lacked_trait_note<C>(
    context: &C,
    subject: TypeId,
    application: TraitApplicationId,
) -> CheckerQueryResult<Option<DiagnosticNoteKind>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let values = context.semantic_values();
    let definition = values.trait_application_data(application).definition();

    let definition_key = context.symbol_key(definition.into())?;

    let built_in_trait = definition_key.as_ref().and_then(|key| match key.data() {
        SymbolKeyData::CompilerKnownDeclaration { key, .. } => Some(key.as_str()),
        _ => None,
    });

    // The program can only change its own declarations.
    let is_own = match values.type_data(subject) {
        TypeData::TypeParameter(_) | TypeData::ContextualSelf(_) | TypeData::TypeValuedMemberProjection { .. } => {
            return Ok(Some(DiagnosticNoteKind::ConstrainTypeParameter));
        }
        TypeData::Nullable(_) if built_in_trait.is_some() => {
            return Ok(Some(DiagnosticNoteKind::UsePresentValue));
        }
        TypeData::Named { .. }
            if built_in_trait.is_some()
                && type_representation_for_context(context, subject) == Some(RepresentationRole::Result) =>
        {
            return Ok(Some(DiagnosticNoteKind::HandleResult));
        }
        TypeData::Named { definition, .. } => context
            .symbol_key(definition.into_any())?
            .is_some_and(|key| matches!(key.data(), SymbolKeyData::SourceDeclaration { .. })),
        _ => false,
    };

    let representation = type_representation_for_context(context, subject);
    let is_built_in_type = representation.is_some() || !matches!(values.type_data(subject), TypeData::Named { .. });

    Ok(if Some(definition) == copyable_trait(context) {
        is_own.then_some(DiagnosticNoteKind::DeclareCopyableParts)
    } else if is_own && context.is_trait_from_parts(subject, application)? {
        Some(DiagnosticNoteKind::TakeTraitFromParts)
    } else if built_in_trait == Some("Add") && representation == Some(RepresentationRole::String) {
        Some(DiagnosticNoteKind::JoinTextsWithTemplate)
    } else if built_in_trait.is_some() && is_built_in_type {
        None
    } else if context.refined_trait_application(application)?.is_some() {
        Some(DiagnosticNoteKind::ImplementRefinedTrait)
    } else {
        Some(DiagnosticNoteKind::ImplementLackedTrait)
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
    names_type(values, SemanticReference::Type(ty), |_, data| {
        matches!(data, TypeData::TypeValuedMemberProjection { .. })
    })
}

/// Returns how many types a requirement names, each as often as it does.
fn requirement_size(values: &SemanticValueStore, subject: TypeId, application: TraitApplicationId) -> usize {
    let size = Cell::new(0);

    let count = |_: TypeId, _: &TypeData| {
        size.set(size.get() + 1);

        false
    };

    names_type(values, SemanticReference::Type(subject), count);
    names_type(values, SemanticReference::TraitApplication(application), count);

    size.get()
}

/// Whether `reference` is or names a type that passes a test.
fn names_type(
    values: &SemanticValueStore,
    reference: SemanticReference,
    is_match: impl Fn(TypeId, &TypeData) -> bool,
) -> bool {
    let mut pending = vec![reference];

    while let Some(reference) = pending.pop() {
        if let SemanticReference::Type(ty) = &reference
            && is_match(*ty, values.type_data(*ty))
        {
            return true;
        }

        values.written_references(reference, |reference| pending.push(reference));
    }

    false
}
