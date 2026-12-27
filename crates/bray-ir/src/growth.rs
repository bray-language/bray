use bray_bound_tree::{CheckedMemoryOperationKind, MemoryLayoutQueryKind};

use crate::{MirOperationKind, MirUnit};

/// What a function gives new memory to when an element doesn't fit any more.
///
/// A program does that rarely, however many elements it adds. As a part of the function that adds an element, the
/// growth would make this function too large to inline.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MirGrowth {
    /// A buffer that keeps its elements and their number.
    Buffer,
    /// A collection that moves its elements to another buffer.
    Collection,
}

impl MirGrowth {
    /// Returns the growth that a body is, if it is one.
    ///
    /// A body that collects the values of a generator grows a buffer too, but it asks for the new capacity itself.
    pub fn of_body(body: &MirUnit) -> Option<Self> {
        let has = |wanted: fn(&CheckedMemoryOperationKind) -> bool| {
            body.operations()
                .iter()
                .any(|operation| matches!(operation.kind(), MirOperationKind::Memory(memory) if wanted(memory.kind())))
        };

        if has(|kind| matches!(kind, CheckedMemoryOperationKind::RawBufferReplace { .. })) {
            return Some(Self::Collection);
        }

        let grows = has(|kind| matches!(kind, CheckedMemoryOperationKind::RawBufferGrow { .. }))
            && !has(|kind| {
                matches!(
                    kind,
                    CheckedMemoryOperationKind::LayoutQuery { kind: MemoryLayoutQueryKind::GrownCapacity, .. }
                )
            });

        grows.then_some(Self::Buffer)
    }
}
