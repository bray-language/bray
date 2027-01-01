mod control;
mod entry;
mod frame;
mod values;

pub use entry::{MirInlineParameters, inline_call};
pub use frame::{AwaitedMerge, merge_awaited_calls};
