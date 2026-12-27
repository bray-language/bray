use std::collections::BTreeMap;

use bray_symbols::{
    CallableParameterData, CallablePosition, CallableSignature, GenericDeclarationTemplate, GenericSubstitutionId,
    SemanticValueStore, SemanticValueStoreError, TypeData,
};

use super::semantic::SemanticUnifier;

/// One way to write a call that matches the parameters of two callables.
pub(in crate::compilation) struct CallableOverlap<'values> {
    /// What the generic parameters of either callable stand for.
    pub(in crate::compilation) substitutions: [GenericSubstitutionId; 2],
    /// What is known about the generic parameters of both callables together.
    pub(in crate::compilation) unifier: SemanticUnifier<'values>,
}

/// Returns how one call can match both callables.
pub(in crate::compilation) fn callable_selection_overlaps<'values>(
    left: &CallableSignature,
    left_generic: &GenericDeclarationTemplate,
    right: &CallableSignature,
    right_generic: &GenericDeclarationTemplate,
    values: &'values SemanticValueStore,
) -> Result<Vec<CallableOverlap<'values>>, SemanticValueStoreError> {
    let left_parameters = selection_parameters(left, values);
    let right_parameters = selection_parameters(right, values);
    let max_positional = positional_prefix_len(left_parameters).min(positional_prefix_len(right_parameters));
    let mut overlaps = Vec::new();

    for positional_count in 0..=max_positional {
        let mut unifier = SemanticUnifier::new(left_generic.parameters(), right_generic.parameters(), values);

        let receivers_overlap = match (left.receiver(), right.receiver()) {
            (None, None) => true,
            (Some(left), Some(right)) => unifier.types_may_overlap(left.ty(), right.ty()),
            (None, Some(_)) | (Some(_), None) => false,
        };

        if receivers_overlap
            && call_shape_may_overlap(left_parameters, right_parameters, positional_count, &mut unifier)
        {
            overlaps.push(CallableOverlap {
                substitutions: [
                    unifier.substitution(left_generic)?,
                    unifier.substitution(right_generic)?,
                ],
                unifier,
            });
        }
    }

    Ok(overlaps)
}

fn selection_parameters<'values>(
    signature: &CallableSignature,
    values: &'values SemanticValueStore,
) -> &'values [CallableParameterData] {
    let TypeData::Callable(callable) = values.type_data(signature.callable_type()) else {
        panic!("a callable signature has a callable type");
    };

    callable.parameters()
}

fn positional_prefix_len(parameters: &[CallableParameterData]) -> usize {
    parameters
        .iter()
        .take_while(|parameter| parameter.position() == CallablePosition::PositionalOrNamed)
        .count()
}

fn call_shape_may_overlap(
    left: &[CallableParameterData],
    right: &[CallableParameterData],
    positional_count: usize,
    unifier: &mut SemanticUnifier<'_>,
) -> bool {
    if left.len() != right.len() {
        return false;
    }

    for (left, right) in left.iter().take(positional_count).zip(right.iter().take(positional_count)) {
        if !unifier.types_may_overlap(left.ty(), right.ty()) {
            return false;
        }
    }

    let left_named = left[positional_count..]
        .iter()
        .map(|parameter| (parameter.name(), parameter.ty()))
        .collect::<BTreeMap<_, _>>();

    let right_named = right[positional_count..]
        .iter()
        .map(|parameter| (parameter.name(), parameter.ty()))
        .collect::<BTreeMap<_, _>>();

    if left_named.len() != left.len() - positional_count
        || right_named.len() != right.len() - positional_count
        || left_named.keys().ne(right_named.keys())
    {
        return false;
    }

    for ((_, left), (_, right)) in left_named.iter().zip(&right_named) {
        if !unifier.types_may_overlap(*left, *right) {
            return false;
        }
    }

    true
}
