//! Keeps the growth of a buffer apart from the code that adds elements to it.

use bray_bound_tree::{CheckedMemoryOperationKind, MemoryLayoutQueryKind};
use bray_codegen::{CodegenFailure, CodegenFieldLayout};
use bray_ir::{MirCall, MirCallArgument, MirOperationKind, MirUnit};
use bray_symbols::TypeId;
use inkwell::values::{BasicValueEnum, PointerValue};
use std::sync::Arc;

use super::super::core::UnitTranslator;

/// What a function gives new memory to when an element doesn't fit any more.
///
/// A program does that rarely, however many elements it adds. As a part of the function that adds an element, the
/// growth would make this function too large to inline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Growth {
    /// A buffer that keeps its elements and their number.
    Buffer,
    /// A collection that moves its elements to another buffer.
    Collection,
}

impl Growth {
    /// Returns the growth that a body is, if it is one.
    ///
    /// A body that collects the values of a generator grows a buffer too, but it asks for the new capacity itself.
    pub(crate) fn of_body(body: &MirUnit) -> Option<Self> {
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

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Buffer => "buffer",
            Self::Collection => "collection",
        }
    }
}

/// A buffer or a collection whose growth runs on a copy.
pub(in crate::translation::unit) struct LentStorage<'context> {
    growth: Growth,
    original: PointerValue<'context>,
    copy: PointerValue<'context>,
    ty: TypeId,
    fields: Arc<[CodegenFieldLayout]>,
}

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    /// Lets a growth work on a copy of the buffer or the collection that its first argument borrows.
    ///
    /// LLVM can keep the parts of the original in registers then, because their address doesn't leave the function that
    /// adds the elements. Nothing else can access the original while the growth has the only borrow of it.
    pub(in crate::translation::unit) fn lend_storage(
        &mut self,
        growth: Growth,
        call: &MirCall,
        arguments: &mut [BasicValueEnum<'context>],
    ) -> Result<LentStorage<'context>, CodegenFailure> {
        let storage = match call.arguments().first() {
            Some(MirCallArgument::Receiver { value, .. } | MirCallArgument::Explicit { ordinal: 0, value, .. }) => {
                value
            }
            _ => panic!("a growth gets what it grows first: {call:?}"),
        };

        let (original, ty, fields) = self.owned_memory(storage, self.operand_type(storage))?;

        let mapped = self.types.map(ty)?;
        let copy = self.allocate_temporary(mapped, "memory.storage.lent")?;

        self.store_value(copy, original.into(), ty)?;

        arguments[0] = copy.into();

        Ok(LentStorage { growth, original, copy, ty, fields })
    }

    /// Takes over what a growth changed in the copy.
    pub(in crate::translation::unit) fn return_storage(
        &mut self,
        lent: LentStorage<'context>,
    ) -> Result<(), CodegenFailure> {
        let LentStorage { growth, original, copy, ty, fields } = lent;

        if growth == Growth::Collection {
            return self.store_value(original, copy.into(), ty);
        }

        // LLVM knows that the number of elements stays the same when only the memory and the capacity return.
        for index in [0, 1] {
            let value = self.layout_field_value(copy.into(), &fields, index)?;

            self.store_aggregate_field(original, &fields, index, value)?;
        }

        Ok(())
    }
}
