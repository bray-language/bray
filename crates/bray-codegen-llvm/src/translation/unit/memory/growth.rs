//! Keeps the growth of a buffer apart from the code that adds elements to it.

use bray_bound_tree::{CheckedMemoryOperationKind, MemoryLayoutQueryKind};
use bray_codegen::{CodegenFailure, CodegenFieldLayout};
use bray_ir::{MirCall, MirCallArgument, MirOperationKind, MirUnit};
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, PointerValue};
use std::sync::Arc;

use super::super::core::UnitTranslator;
use crate::translation::llvm;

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
    llvm_type: BasicTypeEnum<'context>,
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

        let (original, llvm_type, value, fields) =
            self.load_owned_memory(storage, self.operand_type(storage), "memory.storage")?;

        let copy = self.allocate_temporary(llvm_type, "memory.storage.lent")?;

        llvm(self.builder.build_store(copy, value))?;

        arguments[0] = copy.into();

        Ok(LentStorage { growth, original, copy, llvm_type, fields })
    }

    /// Takes over what a growth changed in the copy.
    pub(in crate::translation::unit) fn return_storage(
        &mut self,
        lent: LentStorage<'context>,
    ) -> Result<(), CodegenFailure> {
        let LentStorage { growth, original, copy, llvm_type, fields } = lent;
        let grown = llvm(self.builder.build_load(llvm_type, copy, "memory.storage.returned"))?;

        if growth == Growth::Collection {
            llvm(self.builder.build_store(original, grown))?;

            return Ok(());
        }

        // LLVM knows that the number of elements stays the same when only the memory and the capacity return.
        for index in [0, 1] {
            let element = self.aggregate_element(&fields, index)?;

            let value = llvm(self.builder.build_extract_value(
                grown.into_struct_value(),
                element,
                "memory.storage.returned.field",
            ))?;

            self.store_raw_buffer_field(original, llvm_type, &fields, index, value, "memory.storage.returned.target")?;
        }

        Ok(())
    }
}
