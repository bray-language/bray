use bray_codegen::CodegenTarget;
use inkwell::{AddressSpace, context::Context, types::StructType};

pub(crate) fn descriptor_type<'context>(context: &'context Context, target: &CodegenTarget) -> StructType<'context> {
    let word = super::pointer_integer_type(context, target);
    let pointer = context.ptr_type(AddressSpace::default());

    context.struct_type(
        &[
            crate::mapping::cleanup::descriptor_type(context, target).into(),
            word.into(),
            word.into(),
            word.into(),
            context.i32_type().into(),
            pointer.into(),
            pointer.into(),
            pointer.into(),
            pointer.into(),
            pointer.into(),
            pointer.into(),
        ],
        false,
    )
}

/// Index of the record for a panic of the frame in [`header_type`].
pub(crate) const HEADER_RECORD_FIELD: u32 = 13;

/// Index of how the last child of the frame ended in [`header_type`].
pub(crate) const HEADER_INCOMING_FIELD: u32 = 15;

/// Index of whether the end of the frame must give its storage back to a reservation in [`header_type`].
pub(crate) const HEADER_SECURED_FIELD: u32 = 17;

/// Mirrors the runtime's `bray.runtime.bootstrap.activation.Header` field for field.
pub(crate) fn header_type<'context>(context: &'context Context, target: &CodegenTarget) -> StructType<'context> {
    let word = super::pointer_integer_type(context, target);
    let records = context.struct_type(&[word.into(), word.into(), word.into()], false);
    let discriminant = context.i32_type();

    let outcome = context.struct_type(
        &[
            discriminant.into(),
            discriminant.into(),
            word.into(),
            records.into(),
        ],
        false,
    );

    context.struct_type(
        &[
            context.ptr_type(AddressSpace::default()).into(),
            word.into(),
            word.into(),
            word.into(),
            word.into(),
            context.i64_type().into(),
            context.i64_type().into(),
            context.i32_type().into(),
            context.i32_type().into(),
            context.i32_type().into(),
            context.i32_type().into(),
            context.i32_type().into(),
            outcome.into(),
            word.into(),
            word.into(),
            outcome.into(),
            context.i32_type().into(),
            context.i32_type().into(),
        ],
        false,
    )
}

/// Returns the thread affinity and the lane bits that tell the runtime where a frame with these requirements may run.
pub(crate) fn frame_placement(
    requirements: &[bray_runtime_interface::ExecutionLaneRequirement],
) -> (bray_runtime_interface::ProtectedFrameAffinity, u32) {
    use bray_runtime_interface::{ExecutionLaneRequirement, ProtectedFrameAffinity};

    let affinity = if requirements.contains(&ExecutionLaneRequirement::MainThread) {
        ProtectedFrameAffinity::MainThread
    } else if requirements.contains(&ExecutionLaneRequirement::SameThread) {
        ProtectedFrameAffinity::OriginThread
    } else {
        ProtectedFrameAffinity::Movable
    };

    let lanes = requirements.iter().fold(0, |bits, lane| {
        bits | match lane {
            bray_runtime_interface::ExecutionLaneRequirement::MainThread => {
                bray_runtime_abi::NativeLaneRequirements::MAIN_THREAD.bits()
            }
            // Every lane keeps a frame on one thread, so only the affinity states it.
            bray_runtime_interface::ExecutionLaneRequirement::SameThread => 0,
        }
    });

    (affinity, lanes)
}

#[cfg(test)]
mod tests {
    use bray_runtime_abi::NativeLaneRequirements;
    use bray_runtime_interface::ExecutionLaneRequirement::{MainThread, SameThread};
    use bray_runtime_interface::ProtectedFrameAffinity;

    use super::frame_placement;

    #[test]
    fn a_frame_moves_between_threads_unless_its_requirements_name_one() {
        let main = NativeLaneRequirements::MAIN_THREAD.bits();

        for (requirements, affinity, lanes) in [
            (&[][..], ProtectedFrameAffinity::Movable, 0),
            (&[SameThread], ProtectedFrameAffinity::OriginThread, 0),
            (&[MainThread], ProtectedFrameAffinity::MainThread, main),
            (&[MainThread, SameThread], ProtectedFrameAffinity::MainThread, main),
        ] {
            assert_eq!(frame_placement(requirements), (affinity, lanes), "{requirements:?}");
        }
    }
}
