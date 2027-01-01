use super::bundle::section;
use super::model::EncodedSemanticSection;
use crate::semantic::codec::record::encode_record_table;
use crate::tag::WireTag;
use crate::{InterfaceSectionTag, InterfaceSemanticRecord, InterfaceSemantics};
use bray_base::WireEncoder;

/// Encodes one record for each symbol, up to the last one that owns a semantic record.
pub(super) fn encode_semantic_directory(semantics: &InterfaceSemantics) -> EncodedSemanticSection {
    let entries = semantics.semantic_directory();
    let mut entries_of_owners = entries.chunk_by(|left, right| left.owner() == right.owner()).peekable();

    let owner_count = entries.last().map_or(0, |last| last.owner().raw() + 1);

    let owners = (0..owner_count)
        .map(|owner| {
            entries_of_owners
                .next_if(|entries| entries[0].owner().raw() == owner)
                .unwrap_or_default()
        })
        .collect::<Vec<&[InterfaceSemanticRecord]>>();

    let mut encoder = WireEncoder::new();

    encode_record_table(&mut encoder, &owners, |encoder, entries| {
        for entry in *entries {
            encoder.write_number(entry.kind().to_wire());
            encoder.write_number(entry.record());
        }
    });

    section(InterfaceSectionTag::SemanticRecordDirectory, owners.len(), encoder)
}
