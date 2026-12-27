//! Keeps the growth of a buffer apart from the code that adds elements to it.

use bray_bound_tree::{CheckedMemoryOperationKind, MemoryLayoutQueryKind};
use bray_codegen::{CodegenFailure, CodegenFieldLayout};
use bray_ir::{MirCall, MirCallArgument, MirOperationKind, MirUnit};
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, PointerValue};
use std::sync::Arc;

use super::super::core::UnitTranslator;
use crate::translation::llvm;

/// Whether a body is the growth of a buffer that the standard library starts when an element doesn't fit any more.
///
/// A program does that rarely, however many elements it adds. As a part of the function that adds an element, the
/// growth would make this function too large to inline. A body that collects the values of a generator grows a buffer
/// too, but it asks for the new capacity itself.
pub(crate) fn only_grows_buffer(body: &MirUnit) -> bool {
    let has = |wanted: fn(&CheckedMemoryOperationKind) -> bool| {
        body.operations()
            .iter()
            .any(|operation| matches!(operation.kind(), MirOperationKind::Memory(memory) if wanted(memory.kind())))
    };

    has(|kind| matches!(kind, CheckedMemoryOperationKind::RawBufferGrow { .. }))
        && !has(|kind| {
            matches!(
                kind,
                CheckedMemoryOperationKind::LayoutQuery { kind: MemoryLayoutQueryKind::GrownCapacity, .. }
            )
        })
}

/// A buffer whose growth runs on a copy.
pub(in crate::translation::unit) struct LentBuffer<'context> {
    original: PointerValue<'context>,
    copy: PointerValue<'context>,
    llvm_type: BasicTypeEnum<'context>,
    fields: Arc<[CodegenFieldLayout]>,
}

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    /// Lets a growth work on a copy of the buffer that its first argument borrows.
    ///
    /// LLVM can keep the parts of the buffer in registers then, because their address doesn't leave the function that
    /// adds the elements. Nothing else can access the buffer while the growth has the only borrow of it.
    pub(in crate::translation::unit) fn lend_buffer(
        &mut self,
        call: &MirCall,
        arguments: &mut [BasicValueEnum<'context>],
    ) -> Result<LentBuffer<'context>, CodegenFailure> {
        let Some(MirCallArgument::Explicit { ordinal: 0, value: buffer, .. }) = call.arguments().first() else {
            panic!("the growth of a buffer gets the buffer first: {call:?}");
        };

        let (original, llvm_type, value, fields) = self.load_raw_buffer(buffer, self.operand_type(buffer))?;

        let copy = self.allocate_temporary(llvm_type, "memory.buffer.lent")?;

        llvm(self.builder.build_store(copy, value))?;

        arguments[0] = copy.into();

        Ok(LentBuffer { original, copy, llvm_type, fields })
    }

    /// Takes the memory over that a growth gave to the copy. The number of elements stays the same.
    pub(in crate::translation::unit) fn return_buffer(
        &mut self,
        lent: LentBuffer<'context>,
    ) -> Result<(), CodegenFailure> {
        let LentBuffer { original, copy, llvm_type, fields } = lent;
        let grown = llvm(self.builder.build_load(llvm_type, copy, "memory.buffer.returned"))?.into_struct_value();

        for index in [0, 1] {
            let element = self.aggregate_element(&fields, index)?;
            let value = llvm(self.builder.build_extract_value(grown, element, "memory.buffer.returned.field"))?;

            self.store_raw_buffer_field(original, llvm_type, &fields, index, value, "memory.buffer.returned.target")?;
        }

        Ok(())
    }
}
