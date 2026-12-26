//! Decides conditions with the proof rules from the language specification.

mod facts;
mod graph;
mod interned;
mod order;
mod predicates;
mod range;
mod types;

// rust-style: allow(separate-test-module, reason = "the tests cover the solver, its graph and its facts together")
#[cfg(test)]
mod tests;

pub(crate) use facts::{FactGroups, Facts};
pub use predicates::LanguagePredicates;
pub(crate) use predicates::{Dependence, Reach};
pub(crate) use range::Range;
#[cfg(test)]
pub(crate) use types::ScalarType;
pub(crate) use types::{ValueTypes, is_arithmetic, literal_integer, only_type_argument};
