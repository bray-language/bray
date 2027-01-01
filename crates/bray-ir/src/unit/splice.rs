mod call;
mod cleanup;
mod mapping;

pub use call::{AwaitedMerge, MirInlineParameters, inline_call, merge_awaited_calls};
pub use cleanup::append_cleanup_continuation;
