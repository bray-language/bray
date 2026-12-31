use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use bray_codegen::{CodegenFailure, CodegenInstance};
use bray_ir::{MirBlockId, MirFrameStorages, MirStorageId};
use inkwell::types::StructType;

use super::support::{FRAME_COMPLETION_FIELD, frame_prefix};
use crate::mapping::LlvmTypeMappings;

/// A report that waits in a record while its frame is suspended. The frame keeps only the number of the record.
pub(crate) struct ParkedReport {
    pub(crate) storage: MirStorageId,
    /// The field for the number of the record, which is zero for an empty report.
    pub(crate) field: u32,
    /// The entries of the states in which the body can still read the report.
    pub(crate) readers: BTreeSet<MirBlockId>,
}

/// The type of one protected frame and the fields that hold storages of its body.
///
/// Every frame starts with the header of the runtime, so the address of the frame is the address of its header. The
/// completion separates the fields that a new frame clears into two parts: the ones that every frame has, and the
/// storages that the body can read before it writes them. The storages in between keep whatever the memory holds.
pub(crate) struct FrameLayout<'context> {
    context_type: StructType<'context>,
    fields: BTreeMap<MirStorageId, u32>,
    parked: Vec<ParkedReport>,
    first_cleared: u32,
}

impl<'context> FrameLayout<'context> {
    /// Gives each storage that outlives a run of the body a field.
    pub(super) fn new(
        name: &str,
        instance: &CodegenInstance,
        types: &mut LlvmTypeMappings<'context, '_>,
    ) -> Result<Self, CodegenFailure> {
        let context = types.context();
        let mir = instance.mir();

        let descriptor = mir
            .frame_descriptor()
            .expect("protected-frame translation requires an established mapping or value");

        let storages = MirFrameStorages::find(mir);

        let record = crate::native::pointer_integer_type(context, types.target());
        let mut kept = Vec::with_capacity(storages.kept().len());

        for id in storages.kept() {
            let ty = if storages.parked().contains_key(id) {
                record.into()
            } else {
                types.map(mir.storage(*id).expect("a frame keeps storages of its body").ty())?
            };

            let alignment = types.target_data().get_abi_alignment(&ty);

            kept.push((storages.starts_cleared(*id), Reverse(alignment), *id, ty));
        }

        // Descending alignments need no padding between the fields.
        kept.sort_by_key(|(cleared, alignment, id, _)| (*cleared, *alignment, *id));

        let mut members = Vec::with_capacity(kept.len() + 5);
        let mut fields = BTreeMap::new();
        let mut parked = Vec::with_capacity(storages.parked().len());

        let completion = types.map(descriptor.result_type())?;

        members.extend(frame_prefix(context, types.target(), completion));

        let uncleared = kept.iter().filter(|(cleared, ..)| !cleared).count();
        let first_cleared = field_index(members.len() + uncleared)?;

        for (_, _, id, ty) in kept {
            let field = field_index(members.len())?;

            match storages.parked().get(&id) {
                Some(readers) => parked.push(ParkedReport { storage: id, field, readers: readers.clone() }),
                None => {
                    fields.insert(id, field);
                }
            }

            members.push(ty);
        }

        let context_type = context.opaque_struct_type(&format!("{name}.context"));

        context_type.set_body(&members, false);

        Ok(Self { context_type, fields, parked, first_cleared })
    }

    /// Returns the type of the whole frame.
    pub(crate) const fn context_type(&self) -> StructType<'context> {
        self.context_type
    }

    /// Returns the field of a storage, or nothing when each run of the body has its own.
    pub(crate) fn field(&self, storage: MirStorageId) -> Option<u32> {
        self.fields.get(&storage).copied()
    }

    /// Returns the reports that the body can still read when a run starts at `entry`.
    pub(crate) fn parked_for(&self, entry: MirBlockId) -> impl Iterator<Item = &ParkedReport> {
        self.parked.iter().filter(move |report| report.readers.contains(&entry))
    }

    /// Returns the parts of a new frame that start as zero, as fields: from the first one up to the second one, or up to
    /// the end of the frame.
    pub(super) fn cleared(&self) -> impl Iterator<Item = (u32, Option<u32>)> {
        let storages = (self.first_cleared < self.context_type.count_fields()).then_some((self.first_cleared, None));

        std::iter::once((0, Some(FRAME_COMPLETION_FIELD))).chain(storages)
    }
}

fn field_index(index: usize) -> Result<u32, CodegenFailure> {
    crate::conversion::resource_limit(index, bray_diagnostics::DiagnosticCodegenResource::FrameStorageFieldIndex)
}
