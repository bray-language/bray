use std::collections::BTreeMap;

use bray_symbols::{
    CallableParameterData, CallablePosition, CallableSignature, GenericDeclarationTemplate, SemanticValueStore,
    TypeData,
};

use super::super::Compilation;
use super::semantic::SemanticUnifier;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns whether one call can match two callables: their parameters fit the same arguments, the `with(...)` clause
    /// of neither is disproven for them, and the types that both clauses state as equal can be equal together.
    pub(in crate::compilation) fn callables_conflict(
        &self,
        callables: [(&CallableSignature, &GenericDeclarationTemplate); 2],
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        let [left, right] = callables.map(|(signature, _)| signature);

        let parameters = [left, right].map(|signature| selection_parameters(signature, values));
        let max_positional = parameters.map(positional_prefix_len).into_iter().min().unwrap_or(0);

        for positional_count in 0..=max_positional {
            let [left_generic, right_generic] = callables.map(|(_, generic)| generic.parameters());

            let mut unifier = SemanticUnifier::new(left_generic, right_generic, values);

            let receivers_overlap = match (left.receiver(), right.receiver()) {
                (None, None) => true,
                (Some(left), Some(right)) => unifier.types_may_overlap(left.ty(), right.ty()),
                (None, Some(_)) | (Some(_), None) => false,
            };

            if receivers_overlap
                && call_shape_may_overlap(parameters[0], parameters[1], positional_count, &mut unifier)
                && self.constraints_may_hold_together(callables.map(|(_, generic)| generic), unifier, cancellation)?
            {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Returns whether the constraints of two declarations can hold together for the arguments that a unifier found.
    fn constraints_may_hold_together(
        &self,
        declarations: [&GenericDeclarationTemplate; 2],
        mut unifier: SemanticUnifier<'_>,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        // The type equalities bind more parameters, but only the parameters of the callables select the arguments.
        let [left, right] = declarations.map(|generic| unifier.substitution(generic));

        let substitutions = [
            left.map_err(FactQueryError::SemanticValueStore)?,
            right.map_err(FactQueryError::SemanticValueStore)?,
        ];

        for (generic, substitution) in declarations.into_iter().zip(substitutions) {
            if self.generic_declaration_excluded(generic, substitution, cancellation)? {
                return Ok(false);
            }

            for (left, right) in self.stated_type_equalities(generic, substitution, cancellation)? {
                if !unifier.types_may_be_equal(left, right) {
                    return Ok(false);
                }
            }
        }

        Ok(true)
    }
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
