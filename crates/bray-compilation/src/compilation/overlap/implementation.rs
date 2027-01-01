use bray_symbols::{
    GenericSubstitutionId, SemanticReference, SemanticValueStore, SemanticValueStoreError, TraitApplicationId,
    TypeData, TypeId,
};

use super::semantic::SemanticUnifier;
use crate::compilation::implementation::ImplementationHeader;

/// The substitution of each header under which two implementation headers produce the same subject or coherence key.
/// The headers are disjoint when a `with(...)` clause is disproven under its substitution.
pub(in crate::compilation) type HeaderOverlap = [GenericSubstitutionId; 2];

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
        .map(|(header, substitution)| {
            Ok(!header.is_for_parts()
                || may_have_parts(values, values.substitute_type(header.subject(), substitution)?))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .all(|fits| fits);

    Ok(parts_fit.then_some(overlap))
}

/// Whether a type can have parts. A parameter that is still open can become any type.
fn may_have_parts(values: &SemanticValueStore, ty: TypeId) -> bool {
    matches!(
        values.type_data(ty),
        TypeData::Tuple(_) | TypeData::Named { .. } | TypeData::TypeParameter(_)
    )
}
