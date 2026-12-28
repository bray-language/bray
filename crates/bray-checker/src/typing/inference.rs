mod array;
mod box_view;
mod cardinality;
mod check;
mod conflict;
mod constraints;
mod context;
mod dependencies;
mod input;
mod literal;
mod open_call;
mod propagation;
mod region;
mod session;
mod unresolved;
mod values;
mod variables;

pub(crate) use array::{array_length, inferred_byte_array_type, inferred_byte_arrays};
pub(crate) use cardinality::{array_generator_diagnostic, iteration_problem, source_problem};
#[cfg(test)]
pub(crate) use check::check_expression_types;
pub(crate) use check::diagnostic_type;
pub(crate) use check::finish_expression_types_with_deferred;
pub(crate) use constraints::{
    contained_type, is_contextual_variant, makes_present_value, named_without_arguments, qualified_variant_union,
};
pub use input::{ExpressionTypeEvidence, ExpressionTypeExpectation, ExpressionTypeInput};
pub use literal::numeric_literal_types;
pub(crate) use literal::{
    contextual_numeric_kind, empty_braces_accept_type, has_default_type, is_literal_operation,
    numeric_literal_rejects_type, numeric_literals_accept_type,
};
pub(crate) use session::{ExpressionTypeSession, SessionProgress};
pub(crate) use unresolved::has_reported_part;
pub(crate) use values::{
    element_values, given_values, has_type_by_itself, is_absence, is_never, makes_value, part_values, possible_values,
    same_type_operands,
};
