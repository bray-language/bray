use std::mem::Discriminant;

use bray_symbols::{
    GenericArgument, GenericParameterSymbolId, GenericSubstitutionId, NamedTypeSymbolId, SemanticReference,
    SemanticValueStore, SemanticValueStoreError, TraitApplicationId, TypeData, TypeId,
};

use super::semantic::SemanticUnifier;
use crate::compilation::implementation::ImplementationHeader;

/// The substitution of each header under which two implementation headers produce the same subject or coherence key.
/// The headers are disjoint when a `with(...)` clause is disproven under its substitution.
pub(in crate::compilation) type HeaderOverlap = [GenericSubstitutionId; 2];

/// The outer form of an implementation's subject.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::compilation) enum SubjectForm {
    Named(NamedTypeSymbolId),
    Structural(Discriminant<TypeData>),
}

/// Returns how two implementation headers can produce the same exact coherence key, or nothing when they can't.
pub(in crate::compilation) fn implementation_headers_overlap(
    left: &ImplementationHeader,
    right: &ImplementationHeader,
    values: &SemanticValueStore,
) -> Result<Option<HeaderOverlap>, SemanticValueStoreError> {
    let mut unifier = SemanticUnifier::new(left.parameters(), right.parameters(), values);

    if !unifier.types_may_overlap(left.subject(), right.subject())
        || !unifier.trait_applications_may_overlap(left.trait_application(), right.trait_application())
    {
        return Ok(None);
    }

    substitutions(&unifier, left, right, values)
}

/// The outer form of an implementation's subject, or nothing when the subject is a parameter of the implementation or a
/// type member, so that it can have any form. Two subjects of different forms never overlap.
pub(in crate::compilation) fn subject_form(
    header: &ImplementationHeader,
    values: &SemanticValueStore,
) -> Option<SubjectForm> {
    match values.type_data(header.subject()) {
        TypeData::TypeParameter(parameter)
            if header.parameters().contains(&GenericParameterSymbolId::Type(*parameter)) =>
        {
            None
        }
        TypeData::TypeValuedMemberProjection { .. } => None,
        TypeData::Named { definition, .. } => Some(SubjectForm::Named(*definition)),
        subject => Some(SubjectForm::Structural(std::mem::discriminant(subject))),
    }
}

/// Returns how two implementation headers can have the same subject, or nothing when they can't.
pub(in crate::compilation) fn implementation_subjects_overlap(
    left: &ImplementationHeader,
    right: &ImplementationHeader,
    values: &SemanticValueStore,
) -> Result<Option<HeaderOverlap>, SemanticValueStoreError> {
    let mut unifier = SemanticUnifier::new(left.parameters(), right.parameters(), values);

    if !unifier.types_may_overlap(left.subject(), right.subject()) {
        return Ok(None);
    }

    substitutions(&unifier, left, right, values)
}

/// Whether an implementation satisfies a trait constraint for some choice of the parameters that the constraint names.
pub(in crate::compilation) fn implementation_may_satisfy(
    header: &ImplementationHeader,
    subject: TypeId,
    application: TraitApplicationId,
    values: &SemanticValueStore,
) -> bool {
    let open = values.named_parameters([
        SemanticReference::Type(subject),
        SemanticReference::Substitution(values.trait_application_data(application).substitution()),
    ]);

    // The constraint can name parameters of this same implementation, and the two uses of one can differ.
    if header.parameters().iter().any(|parameter| open.contains(parameter)) {
        return true;
    }

    let mut unifier = SemanticUnifier::new(header.parameters(), &open, values);

    unifier.types_may_overlap(header.subject(), subject)
        && unifier.trait_applications_may_overlap(header.trait_application(), application)
}

fn substitutions(
    unifier: &SemanticUnifier<'_>,
    left: &ImplementationHeader,
    right: &ImplementationHeader,
    values: &SemanticValueStore,
) -> Result<Option<HeaderOverlap>, SemanticValueStoreError> {
    let overlap = [
        unifier.substitution(left.generic())?,
        unifier.substitution(right.generic())?,
    ];

    let parts_fit = [left, right]
        .into_iter()
        .zip(overlap)
        .all(|(header, substitution)| !header.is_for_parts() || may_bind_parts(values, substitution));

    Ok(parts_fit.then_some(overlap))
}

/// Whether a substitution of a built-in implementation for types with parts can bind its parameter to such a type. A
/// parameter that is still open can become any of them.
fn may_bind_parts(values: &SemanticValueStore, substitution: GenericSubstitutionId) -> bool {
    values
        .generic_substitution_data(substitution)
        .bindings()
        .iter()
        .all(|binding| match binding.argument() {
            GenericArgument::Type(ty) => {
                matches!(
                    values.type_data(ty),
                    TypeData::Tuple(_) | TypeData::Named { .. } | TypeData::TypeParameter(_)
                )
            }
            GenericArgument::Constant(_) => false,
        })
}
