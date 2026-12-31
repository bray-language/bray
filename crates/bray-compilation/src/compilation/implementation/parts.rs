//! Traits that a type gets from its parts: a tuple from its elements, and a struct or a union from its fields when its
//! declaration names the trait in `@parts(...)`.

mod built_in;
mod conditions;
mod named;
mod requirements;

pub(super) use built_in::whole_type;
pub(in crate::compilation) use named::PartTraits;
