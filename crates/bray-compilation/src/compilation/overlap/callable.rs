use bray_symbols::{
    CallableParameterData, CallablePosition, CallableSignature, GenericDeclarationTemplate, SemanticValueStore,
    TypeData,
};

use super::super::Compilation;
use super::semantic::SemanticUnifier;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns whether one call can match two callables, given which of their parameters have defaults.
    ///
    /// It can when their parameters fit the same arguments, the `with(...)` clause
    /// of neither is disproven for them, and the types that both clauses state as equal can be equal together.
    pub(in crate::compilation) fn callables_conflict(
        &self,
        callables: [(&CallableSignature, &[bool], &GenericDeclarationTemplate); 2],
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        let [left, right] = callables.map(|(signature, _, _)| signature);

        let [left_parameters, right_parameters] =
            callables.map(|(signature, has_default, _)| selection_parameters(signature, has_default, values));

        let max_positional = positional_prefix_len(&left_parameters).min(positional_prefix_len(&right_parameters));

        for positional_count in 0..=max_positional {
            let [left_generic, right_generic] = callables.map(|(_, _, generic)| generic.parameters());

            let mut unifier = SemanticUnifier::new(left_generic, right_generic, values);

            let receivers_overlap = match (left.receiver(), right.receiver()) {
                (None, None) => true,
                (Some(left), Some(right)) => unifier.types_may_overlap(left.ty(), right.ty()),
                (None, Some(_)) | (Some(_), None) => false,
            };

            if receivers_overlap
                && call_shape_may_overlap([&left_parameters, &right_parameters], positional_count, &mut unifier)
                && self.constraints_may_hold_together(
                    callables.map(|(_, _, generic)| generic),
                    unifier,
                    cancellation,
                )?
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

/// A parameter of a callable, and whether a call can leave it out.
#[derive(Clone, Copy)]
struct SelectionParameter<'values> {
    data: &'values CallableParameterData,
    has_default: bool,
}

fn selection_parameters<'values>(
    signature: &CallableSignature,
    has_default: &[bool],
    values: &'values SemanticValueStore,
) -> Vec<SelectionParameter<'values>> {
    let TypeData::Callable(callable) = values.type_data(signature.callable_type()) else {
        panic!("a callable signature has a callable type");
    };

    callable
        .parameters()
        .iter()
        .zip(has_default)
        .map(|(data, &has_default)| SelectionParameter { data, has_default })
        .collect()
}

fn positional_prefix_len(parameters: &[SelectionParameter<'_>]) -> usize {
    parameters
        .iter()
        .take_while(|parameter| parameter.data.position() == CallablePosition::PositionalOrNamed)
        .count()
}

/// Returns whether a call with this many positional arguments can match both callables.
///
/// The other arguments of such a call name parameters. It has to name each parameter that one of the callables needs,
/// so the other callable must have it too. A call that names more only has more types that could tell them apart.
fn call_shape_may_overlap(
    parameters: [&[SelectionParameter<'_>]; 2],
    positional_count: usize,
    unifier: &mut SemanticUnifier<'_>,
) -> bool {
    let [
        (left_positional, left_named),
        (right_positional, right_named),
    ] = parameters.map(|parameters| parameters.split_at(positional_count));

    let positional = left_positional
        .iter()
        .zip(right_positional)
        .map(|(left, right)| (left, Some(right)));

    let named = left_named.iter().filter_map(|left| {
        let right = right_named.iter().find(|right| right.data.name() == left.data.name());
        let is_needed = !left.has_default || right.is_some_and(|right| !right.has_default);

        is_needed.then_some((left, right))
    });

    let right_has_its_own = right_named
        .iter()
        .any(|right| !right.has_default && left_named.iter().all(|left| left.data.name() != right.data.name()));

    !right_has_its_own
        && positional
            .chain(named)
            .all(|(left, right)| right.is_some_and(|right| unifier.types_may_overlap(left.data.ty(), right.data.ty())))
}
