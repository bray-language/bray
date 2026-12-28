//! Keeps the growth of a buffer apart from the code that adds elements to it.

use bray_codegen::{CodegenFailure, CodegenFieldLayout};
use bray_ir::{MirCall, MirCallArgument, MirGrowth};
use bray_symbols::TypeId;
use inkwell::values::{BasicValueEnum, PointerValue};
use std::sync::Arc;

use super::super::core::UnitTranslator;

/// A buffer or a collection whose growth runs on a copy.
pub(in crate::translation::unit) struct LentStorage<'context> {
    growth: MirGrowth,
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
        growth: MirGrowth,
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

        if growth == MirGrowth::Collection {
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
