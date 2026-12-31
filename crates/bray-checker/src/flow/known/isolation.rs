//! What a body knows about storage that nothing may point into.

mod calls;
mod changes;
mod evidence;
mod promises;
mod results;
mod storage;
mod writes;

pub use calls::UnprovenIsolation;
pub(super) use storage::Isolations;
