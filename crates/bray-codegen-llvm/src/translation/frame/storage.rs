use bray_codegen::{CodegenFailure, CodegenRequest};
use inkwell::{AddressSpace, builder::Builder, values::PointerValue};

use super::layout::FrameLayout;
use crate::mapping::LlvmTypeMappings;

/// Starts the frame in the storage that the caller of its constructor has taken for it.
pub(super) fn initialize<'context>(
    request: CodegenRequest<'_>,
    layout: &FrameLayout<'context>,
    claim: PointerValue<'context>,
    activation: PointerValue<'context>,
    builder: &Builder<'context>,
    types: &LlvmTypeMappings<'context, '_>,
) -> Result<PointerValue<'context>, CodegenFailure> {
    let context = types.context();
    let context_type = layout.context_type();
    let claim_type = crate::mapping::frame::claim_type(context, request.target());

    let claim = builder
        .build_load(claim_type, claim, "frame.claimed")
        .map_err(CodegenFailure::backend_library)?
        .into_struct_value();

    let address = builder
        .build_extract_value(claim, 0, "frame.address")
        .map_err(CodegenFailure::backend_library)?
        .into_int_value();

    let record = builder
        .build_extract_value(claim, 1, "frame.record")
        .map_err(CodegenFailure::backend_library)?
        .into_int_value();

    let secured = builder
        .build_extract_value(claim, 2, "frame.secured")
        .map_err(CodegenFailure::backend_library)?
        .into_int_value();

    let storage = builder
        .build_int_to_ptr(address, context.ptr_type(AddressSpace::default()), "frame.storage")
        .map_err(CodegenFailure::backend_library)?;

    // A first-class zero store of the fields makes instruction selection expand every
    // padded one. Over-aligned members make that expansion crash the backend.
    let target_data = types.target_data();

    let offset = |field| {
        target_data
            .offset_of_element(&context_type, field)
            .expect("a frame layout names its own fields")
    };

    for (first, end) in layout.cleared() {
        let start = offset(first);
        let end = end.map_or_else(|| target_data.get_abi_size(&context_type), offset);

        let destination = builder
            .build_struct_gep(context_type, storage, first, "frame.cleared")
            .map_err(CodegenFailure::backend_library)?;

        // The alignment of the frame holds at its start, and at an offset only as far as the offset keeps it.
        let frame_alignment = target_data.get_abi_alignment(&context_type);
        let alignment = 1 << u64::from(frame_alignment).trailing_zeros().min(start.trailing_zeros());

        builder
            .build_memset(
                destination,
                alignment,
                context.i8_type().const_zero(),
                context.i64_type().const_int(end - start, false),
            )
            .map_err(CodegenFailure::backend_library)?;
    }

    // The header starts the frame, and its descriptor starts the header.
    builder
        .build_store(storage, activation)
        .map_err(CodegenFailure::backend_library)?;

    let header_type = crate::native::activation::header_type(context, request.target());

    // The record stays with the frame until its outcome is taken.
    for (field, value, name) in [
        (
            crate::native::activation::HEADER_RECORD_FIELD,
            record,
            "frame.report.record",
        ),
        (
            crate::native::activation::HEADER_SECURED_FIELD,
            secured,
            "frame.storage.secured",
        ),
    ] {
        let destination = builder
            .build_struct_gep(header_type, storage, field, name)
            .map_err(CodegenFailure::backend_library)?;

        builder
            .build_store(destination, value)
            .map_err(CodegenFailure::backend_library)?;
    }

    Ok(storage)
}
