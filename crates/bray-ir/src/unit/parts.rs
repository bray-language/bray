//! Loops over the parts of a type.

mod builder;
mod copies;
mod identities;
mod model;
mod semantics;
mod steps;

pub use copies::repeat_for_parts;
pub use model::{MirPart, MirParts, MirPartsCase, MirPartsError, parts_builder_type};
pub(crate) use semantics::PartSemantics;
