use std::collections::BTreeMap;

use bray_checker::TypeNormalizer;
use bray_diagnostics::DiagnosticBag;
use bray_symbols::{GenericSubstitutionId, SelfTypeContext, TypeData, TypeExpressionTemplate, TypeId};

use super::check::CompatibilityContext;
use super::mismatch::TypeMismatch;
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::operation::enclosing_generic_constraints;
use crate::fact::FactQueryError;

/// Returns the type that a trait asks for and the type that a member of an implementation has where they differ. Both
/// declarations can write the same type in different ways, such as an array length, `Self` or a type member, so the
/// types they mean are compared and returned.
pub(super) fn type_mismatch(
    context: &CompatibilityContext<'_, '_>,
    fulfillment_context: Option<SelfTypeContext>,
    generic_substitution: Option<GenericSubstitutionId>,
    requirement: &TypeExpressionTemplate,
    fulfillment: &TypeExpressionTemplate,
) -> Result<Option<TypeMismatch>, FactQueryError> {
    let compilation = context.binding_context.compilation();

    let (Some(requirement), Some(fulfillment)) = (
        compilation.computed_type(context.binding_context, requirement)?,
        compilation.computed_type(context.binding_context, fulfillment)?,
    ) else {
        // A constant that can't be computed has an error of its own.
        return Ok(None);
    };

    let requirement = substitute_requirement_type(context, generic_substitution, requirement)?;
    let fulfillment = own_type(context, fulfillment_context, fulfillment)?;

    if requirement == fulfillment {
        return Ok(None);
    }

    let members = bound_members(context, fulfillment_context)?;
    let requirement = with_bound_members(context, &members, requirement)?;
    let fulfillment = with_bound_members(context, &members, fulfillment)?;

    if requirement == fulfillment {
        return Ok(None);
    }

    // The declaration around the member reports the errors in its constraints.
    let known = match fulfillment_context {
        Some(owner) => {
            enclosing_generic_constraints(context.binding_context, owner.symbol(), &mut DiagnosticBag::new())?
        }
        None => Vec::new(),
    };

    // Only an evaluated length says that a named constant and a number are the same.
    let checker = CompilationCheckerContext::new(*context.binding_context).with_type_constraints(&known);
    let mut normalizer = TypeNormalizer::new(&checker, None);

    let requirement = normalizer.normalize_type(requirement).map_err(FactQueryError::from)?;
    let fulfillment = normalizer.normalize_type(fulfillment).map_err(FactQueryError::from)?;

    // A type member without a valid type has an error of its own.
    let error = context
        .values
        .intern_type(TypeData::Error)
        .map_err(FactQueryError::SemanticValueStore)?;

    let is_compatible = requirement == fulfillment
        || [requirement, fulfillment]
            .iter()
            .any(|ty| context.values.contains_type(*ty, error));

    Ok((!is_compatible).then_some(TypeMismatch { required: requirement, provided: fulfillment }))
}

/// Writes a type of the implementation member with the implementing type for `Self`.
fn own_type(
    context: &CompatibilityContext<'_, '_>,
    fulfillment_context: Option<SelfTypeContext>,
    ty: TypeId,
) -> Result<TypeId, FactQueryError> {
    match fulfillment_context {
        Some(implementation) => Ok(context.values.substitute_contextual_self(ty, implementation, context.subject)?),
        None => Ok(ty),
    }
}

/// Returns the type that the implementation gives each type member of its trait. A trait refinement gives the members no
/// types of its own.
pub(super) fn bound_members(
    context: &CompatibilityContext<'_, '_>,
    fulfillment_context: Option<SelfTypeContext>,
) -> Result<BTreeMap<TypeId, TypeId>, FactQueryError> {
    let compilation = context.binding_context.compilation();
    let mut members = BTreeMap::new();

    for (member, bound) in context.type_bindings {
        let member = context
            .values
            .intern_type(TypeData::TypeValuedMemberProjection {
                subject: context.subject,
                application: context.trait_application,
                member: *member,
            })
            .map_err(FactQueryError::SemanticValueStore)?;

        if let Some(bound) = compilation.computed_type(context.binding_context, bound)? {
            members.insert(member, own_type(context, fulfillment_context, bound)?);
        }
    }

    Ok(members)
}

/// Replaces the type members in a type, also where the type of one member names another, and names each constant of the
/// implementation in one way.
fn with_bound_members(
    context: &CompatibilityContext<'_, '_>,
    members: &BTreeMap<TypeId, TypeId>,
    ty: TypeId,
) -> Result<TypeId, FactQueryError> {
    (0..=members.len()).try_fold(ty, |ty, _| {
        context
            .values
            .replace_members(ty, members, context.constant_names)
            .map_err(FactQueryError::SemanticValueStore)
    })
}

pub(super) fn substitute_requirement_type(
    context: &CompatibilityContext<'_, '_>,
    generic_substitution: Option<GenericSubstitutionId>,
    requirement: TypeId,
) -> Result<TypeId, FactQueryError> {
    let values = context.values;
    let subject = context.subject;
    let trait_application = context.trait_application;

    let application = values.trait_application_data(trait_application);

    let requirement = values
        .substitute_type(requirement, application.substitution())
        .map_err(FactQueryError::SemanticValueStore)?;

    let requirement = values
        .substitute_contextual_self(
            requirement,
            bray_symbols::SelfTypeContext::Trait(application.definition()),
            subject,
        )
        .map_err(FactQueryError::SemanticValueStore)?;

    match generic_substitution {
        Some(substitution) => values
            .substitute_type(requirement, substitution)
            .map_err(FactQueryError::SemanticValueStore),
        None => Ok(requirement),
    }
}
