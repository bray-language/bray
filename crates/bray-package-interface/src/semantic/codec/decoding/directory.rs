use bray_base::WireReader;
use bray_symbols::InterfaceSymbolId;

use crate::semantic::codec::common::{SemanticDecodeContext, map_wire_error, read_number};
use crate::semantic::codec::record::RecordTable;
use crate::tag::WireTag;
use crate::{
    InterfaceSectionTag, InterfaceSemanticRecord, InterfaceSemanticRecordKind, InterfaceValidationError,
    InterfaceValidationField, ValidatedInterfaceSection,
};

/// The semantic records that each symbol of an interface owns. A lookup reads only the entries of one symbol.
pub(crate) struct SemanticDirectory<'bytes> {
    owners: RecordTable<'bytes>,
}

impl<'bytes> SemanticDirectory<'bytes> {
    pub(crate) fn read(section: ValidatedInterfaceSection<'bytes>) -> Result<Self, InterfaceValidationError> {
        let mut reader = WireReader::new(section.bytes());
        let owners = RecordTable::read_from(&mut reader, InterfaceSectionTag::SemanticRecordDirectory)?;

        reader.finish().map_err(map_wire_error)?;

        Ok(Self { owners })
    }

    /// Returns the records that a symbol owns. The symbols after the last owner have no entry in the directory.
    pub(super) fn records_of(
        &self,
        owner: InterfaceSymbolId,
        context: &mut SemanticDecodeContext,
    ) -> Result<Vec<InterfaceSemanticRecord>, InterfaceValidationError> {
        if owner.to_index().is_none_or(|index| index >= self.owners.len()) {
            return Ok(Vec::new());
        }

        self.owners
            .decode(owner.raw(), context, |reader, _| read_entries(owner, reader))
    }

    /// Returns the entries of every symbol.
    pub(super) fn entries(
        &self,
        context: &mut SemanticDecodeContext,
    ) -> Result<Vec<InterfaceSemanticRecord>, InterfaceValidationError> {
        let mut owner = 0;

        let entries = self.owners.decode_all(context, |reader, _| {
            let entries = read_entries(InterfaceSymbolId::new(owner), reader);

            owner += 1;

            entries
        })?;

        Ok(entries.into_iter().flatten().collect())
    }
}

fn read_entries(
    owner: InterfaceSymbolId,
    reader: &mut WireReader<'_>,
) -> Result<Vec<InterfaceSemanticRecord>, InterfaceValidationError> {
    let mut entries = Vec::new();

    while reader.remaining() > 0 {
        let kind = read_number(reader, InterfaceValidationField::SemanticRecordKind)?;

        let kind = InterfaceSemanticRecordKind::from_wire(kind).ok_or_else(|| {
            crate::semantic::codec::invalid_discriminant(InterfaceValidationField::SemanticRecordKind, kind)
        })?;

        let record = read_number(reader, InterfaceValidationField::Index)?;

        entries.push(InterfaceSemanticRecord { owner, kind, record });
    }

    Ok(entries)
}

/// Names the first part of a semantic directory entry that differs from the entry the semantics require there.
pub(super) fn entry_mismatch(
    index: usize,
    actual: &crate::InterfaceSemanticRecord,
    expected: &crate::InterfaceSemanticRecord,
) -> InterfaceValidationError {
    use crate::tag::WireTag;

    let value_mismatch = |field, expected: u32, actual: u32| crate::InterfaceMalformedCause::ValueMismatch {
        field,
        expected: u64::from(expected),
        actual: u64::from(actual),
    };

    let cause = if actual.kind() != expected.kind() {
        value_mismatch(
            crate::InterfaceValidationField::SemanticRecordKind,
            expected.kind().to_wire(),
            actual.kind().to_wire(),
        )
    } else if actual.owner() != expected.owner() {
        crate::InterfaceMalformedCause::DeclarationRule {
            rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule::DirectoryRecordOwner,
            subject: None,
        }
    } else {
        value_mismatch(crate::InterfaceValidationField::Index, expected.record(), actual.record())
    };

    InterfaceValidationError::Malformed {
        context: crate::InterfaceValidationContext::Record {
            section: crate::InterfaceSectionTag::SemanticRecordDirectory,
            index: index as u64,
        },
        cause,
    }
}

#[cfg(test)]
mod tests {
    use bray_symbols::InterfaceSymbolId;

    use crate::tag::WireTag;
    use crate::{InterfaceSectionTag, InterfaceSemanticRecordKind};

    #[test]
    fn directory_entry_mismatch_names_the_first_part_that_differs() {
        let expected = crate::InterfaceSemanticRecord {
            owner: InterfaceSymbolId::new(0),
            kind: InterfaceSemanticRecordKind::CallableSignature,
            record: 4,
        };

        let differ = |change: fn(&mut crate::InterfaceSemanticRecord)| {
            let mut actual = expected;

            change(&mut actual);

            match super::entry_mismatch(3, &actual, &expected) {
                crate::InterfaceValidationError::Malformed {
                    context:
                        crate::InterfaceValidationContext::Record {
                            section: InterfaceSectionTag::SemanticRecordDirectory,
                            index: 3,
                        },
                    cause,
                } => cause,
                error => panic!("a directory entry mismatch must name the directory record: {error:?}"),
            }
        };

        let value_mismatch = |field, expected: u32, actual: u32| crate::InterfaceMalformedCause::ValueMismatch {
            field,
            expected: u64::from(expected),
            actual: u64::from(actual),
        };

        assert_eq!(
            differ(|actual| actual.kind = InterfaceSemanticRecordKind::GenericDeclaration),
            value_mismatch(
                crate::InterfaceValidationField::SemanticRecordKind,
                InterfaceSemanticRecordKind::CallableSignature.to_wire(),
                InterfaceSemanticRecordKind::GenericDeclaration.to_wire(),
            )
        );

        assert_eq!(
            differ(|actual| actual.owner = InterfaceSymbolId::new(1)),
            crate::InterfaceMalformedCause::DeclarationRule {
                rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule::DirectoryRecordOwner,
                subject: None,
            }
        );

        assert_eq!(
            differ(|actual| actual.record = 5),
            value_mismatch(crate::InterfaceValidationField::Index, 4, 5)
        );
    }
}
