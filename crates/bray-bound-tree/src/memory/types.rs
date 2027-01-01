//! The types that a memory operation names.

use bray_symbols::TypeId;

use super::CheckedMemoryOperationKind;

impl CheckedMemoryOperationKind {
    /// Visits each type of the operation, except those that the contract of inline assembly states for its operands.
    pub fn for_each_type_mut(&mut self, mut visit: impl FnMut(&mut TypeId)) {
        match self {
            Self::UninitFrom { element: pointee }
            | Self::UninitNew { element: pointee }
            | Self::UninitPointer { element: pointee, .. }
            | Self::UninitWrite { element: pointee }
            | Self::UninitAssumeInitialized { element: pointee }
            | Self::UninitMove { element: pointee }
            | Self::BorrowFrom { pointee, .. }
            | Self::BorrowRangeFrom { element: pointee, .. }
            | Self::Address { pointee, .. }
            | Self::Null { pointee }
            | Self::IsNull { pointee }
            | Self::ByteAddress { pointee }
            | Self::Offset { pointee, .. }
            | Self::Read { pointee, .. }
            | Self::Write { pointee }
            | Self::Copy { pointee, .. }
            | Self::VolatileRead { pointee, .. }
            | Self::VolatileWrite { pointee, .. }
            | Self::ExposeAddress { pointee }
            | Self::FromExposedAddress { pointee }
            | Self::CompareAddress { pointee, .. } => {
                visit(pointee);
            }
            Self::Reinterpret { source, target } => {
                visit(source);
                visit(target);
            }
            Self::CallableFromPointer { callable } | Self::PointerFromCallable { callable } => {
                visit(callable);
            }
            Self::LayoutQuery { ty, .. } => {
                visit(ty);
            }
            Self::CallbackState { state } => {
                visit(state);
            }
            Self::InlineAssembly { inputs, output, labels, contract: _ } => {
                visit(inputs);

                for ty in output.iter_mut().chain(labels) {
                    visit(ty);
                }
            }
            Self::AtomicInitialize { value }
            | Self::AtomicLoad { value, .. }
            | Self::AtomicStore { value, .. }
            | Self::AtomicExchange { value, .. }
            | Self::AtomicCompareExchange { value, .. }
            | Self::AtomicFetch { value, .. }
            | Self::AtomicWait { value, .. }
            | Self::AtomicNotify { value, .. } => {
                visit(value);
            }
            Self::RawBufferPush { element }
            | Self::RawBufferPop { element }
            | Self::RawBufferSparePointer { element }
            | Self::RawBufferRelease { element }
            | Self::RawBufferReplace { element }
            | Self::RawBufferRelocate { element }
            | Self::RawBufferGrow { element } => {
                visit(element);
            }
            Self::RawAllocate
            | Self::RawDeallocate
            | Self::RawBufferAllocate
            | Self::RawBufferCapacity
            | Self::RawBufferInitializedCount
            | Self::RawBufferPointer
            | Self::RawBufferInitializedSlice
            | Self::RawBufferInitializedSliceMut
            | Self::RawBufferSetInitializedCount
            | Self::ByteBufferFill
            | Self::ByteBufferRead
            | Self::SequenceLength
            | Self::Fence { .. }
            | Self::CatastrophicAbort
            | Self::DebuggerTrap
            | Self::UnreachableTermination
            | Self::SpinLoopHint
            | Self::TargetFeatureEnabled { .. } => {}
        }
    }
}
