//! Traits that a type gets from its parts: a tuple from its elements, and a struct or a union from its fields when its
//! declaration names the trait in `@parts(...)`.

mod conditions;
mod copies;
mod model;
mod named;
mod repeated;
mod requirements;
mod substitutions;

pub(in crate::compilation) use copies::PartCopy;

pub(in crate::compilation) use named::PartTraits;
