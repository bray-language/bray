mod application;
mod candidate;
mod condition;
mod context;
mod evaluation;
mod exported_needs;
mod failed_uses;
mod generic_needs;
mod growth;
mod header;
mod instantiation;
mod named_members;
mod predicate;
mod query;
mod use_needs;

// rust-style: allow(separate-test-module, reason = "the tests compile whole programs through constraint selection, caching and growth together")
#[cfg(test)]
mod tests;

pub(super) use candidate::ConstraintEvidence;
pub(super) use condition::KnownConditions;
pub(super) use context::{
    generic_constraint_scope, has_constraints_of, is_in_constrained_callable_type, lexical_type_equalities,
};
pub(super) use failed_uses::selected_callables;
pub(super) use generic_needs::WrittenNeeds;
pub(super) use header::{
    enclosing_header_constraints, enclosing_header_type_constraints, implementation_header_constraints,
};
pub(super) use use_needs::UseNeeds;
