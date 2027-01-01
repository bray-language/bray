mod comparison;
mod context;
mod description;
mod elements;
mod error;
mod expansion;
mod generator;
mod heap;
pub(crate) mod integer;
mod iteration;
mod lifecycle;
mod numeric;
mod operator;
mod ordering;
mod parts;
mod range;
mod rounding;
mod scalar;
mod sequence;

pub use comparison::{ComparedForm, TypeFormPart, lower_type_form_comparison};
pub use context::{DestructionBody, SyntheticLoweringContext};
pub use error::SyntheticLoweringError;
pub use heap::{HeapStorageLoweringInput, HeapStorageMethod, lower_heap_storage};
pub(crate) use iteration::IterationLowerer;
pub use iteration::lower_iteration_callable;
pub use lifecycle::{
    expand_boundary_owners, expand_lifecycle_continuations, lower_lifecycle, synchronous_resolution_waits,
};

pub(crate) use context::SyntheticLowerer;

pub use description::{DescribedCase, lower_description};
pub use expansion::expand_sequence_calls;
pub use numeric::lower_numeric_callable;
pub use parts::repeat_for_parts;
