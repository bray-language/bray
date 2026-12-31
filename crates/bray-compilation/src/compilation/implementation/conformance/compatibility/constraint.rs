use bray_binder::BindingQueryContext;
use bray_symbols::{
    CheckedConstraintKind, ConstantTermId, GenericConstraintSet, GenericSubstitutionId, ProofOutcome, SelfTypeContext,
};

use crate::fact::FactQueryError;

use super::check::CompatibilityContext;
use super::mismatch::{ConstraintCategory, GenericConstraintMismatch};
use super::types::bound_members;

/// Compares the constraints of both members in the terms of the implementation, where `Self` is the implementing type.
pub(super) fn constraints_are_compatible(
    context: &CompatibilityContext<'_, '_>,
    fulfillment_context: Option<SelfTypeContext>,
    generic_substitution: GenericSubstitutionId,
    requirement: &GenericConstraintSet,
    fulfillment: &GenericConstraintSet,
) -> Result<Option<GenericConstraintMismatch>, FactQueryError> {
    if requirement.constraints().len() != fulfillment.constraints().len() {
        return Ok(Some(GenericConstraintMismatch::Count {
            required: requirement.constraints().len(),
            provided: fulfillment.constraints().len(),
        }));
    }

    if requirement.constraints().is_empty() {
        return Ok(None);
    }

    let members = bound_members(context, fulfillment_context)?;

    for (index, (requirement, fulfillment)) in
        requirement.constraints().iter().zip(fulfillment.constraints()).enumerate()
    {
        if requirement.ordinal() != fulfillment.ordinal() {
            return Ok(Some(GenericConstraintMismatch::Ordinal { index }));
        }

        let requirement = required_constraint(context, generic_substitution, requirement.kind())?;

        let fulfillment = match fulfillment_context {
            Some(implementation) => context.values.substitute_contextual_self_in_value(
                &fulfillment.kind(),
                implementation,
                context.subject,
            )?,
            None => fulfillment.kind(),
        };

        if requirement == fulfillment {
            continue;
        }

        // The trait and the implementation can name a member of the implementation in different ways.
        let with_bound_members = |constraint| {
            (0..=members.len()).try_fold(constraint, |constraint, _| {
                context
                    .values
                    .replace_members_in_value(&constraint, &members, context.constant_names)
            })
        };

        let requirement = with_bound_members(requirement)?;
        let fulfillment = with_bound_members(fulfillment)?;

        let mismatch = match (requirement, fulfillment) {
            (CheckedConstraintKind::Predicate(required), CheckedConstraintKind::Predicate(provided)) => {
                let same = required.domain() == provided.domain()
                    && match (required.condition(), provided.condition()) {
                        (Some(required), Some(provided)) => {
                            required == provided || have_the_same_value(context, required, provided)?
                        }
                        _ => false,
                    };

                (!same).then_some(GenericConstraintMismatch::Predicate { index })
            }
            (requirement, fulfillment) if requirement == fulfillment => None,
            (CheckedConstraintKind::TraitSatisfaction { .. }, CheckedConstraintKind::TraitSatisfaction { .. }) => {
                Some(GenericConstraintMismatch::TraitSatisfaction { index })
            }
            (CheckedConstraintKind::TypeEquality { .. }, CheckedConstraintKind::TypeEquality { .. }) => {
                Some(GenericConstraintMismatch::TypeEquality { index })
            }
            (CheckedConstraintKind::Condition { .. }, CheckedConstraintKind::Condition { .. }) => {
                Some(GenericConstraintMismatch::Condition { index })
            }
            (requirement, fulfillment) => Some(GenericConstraintMismatch::Category {
                index,
                required: constraint_category(&requirement),
                provided: constraint_category(&fulfillment),
            }),
        };

        if mismatch.is_some() {
            return Ok(mismatch);
        }
    }

    Ok(None)
}

/// Whether two conditions depend on nothing and both hold or both fail. The condition of an implementation for one type
/// is a plain value where it reads only constants of that implementation.
fn have_the_same_value(
    context: &CompatibilityContext<'_, '_>,
    required: ConstantTermId,
    provided: ConstantTermId,
) -> Result<bool, FactQueryError> {
    let compilation = context.binding_context.compilation();
    let cancellation = context.binding_context.cancellation();
    let required = compilation.closed_predicate_outcome(required, cancellation)?;

    Ok(matches!(required, ProofOutcome::Proven | ProofOutcome::Disproven)
        && required == compilation.closed_predicate_outcome(provided, cancellation)?)
}

/// Writes a trait member's constraint for the implementation member.
fn required_constraint(
    context: &CompatibilityContext<'_, '_>,
    generic_substitution: GenericSubstitutionId,
    constraint: CheckedConstraintKind,
) -> Result<CheckedConstraintKind, FactQueryError> {
    let values = context.values;
    let application = values.trait_application_data(context.trait_application);
    let constraint = values.substitute_value(&constraint, application.substitution())?;

    let constraint = values.substitute_contextual_self_in_value(
        &constraint,
        SelfTypeContext::Trait(application.definition()),
        context.subject,
    )?;

    Ok(values.substitute_value(&constraint, generic_substitution)?)
}

const fn constraint_category(kind: &CheckedConstraintKind) -> ConstraintCategory {
    match kind {
        CheckedConstraintKind::Predicate(_) => ConstraintCategory::Predicate,
        CheckedConstraintKind::TraitSatisfaction { .. } => ConstraintCategory::TraitSatisfaction,
        CheckedConstraintKind::TypeEquality { .. } => ConstraintCategory::TypeEquality,
        CheckedConstraintKind::Condition { .. } => ConstraintCategory::Condition,
    }
}
