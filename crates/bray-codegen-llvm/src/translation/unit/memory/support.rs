use std::sync::Arc;

use bray_codegen::CodegenFieldLayout;
use bray_symbols::TypeId;
use inkwell::values::PointerValue;

/// The address and the type of a value that owns memory, with the layout of its fields.
pub(super) type OwnedMemory<'context> = (PointerValue<'context>, TypeId, Arc<[CodegenFieldLayout]>);
