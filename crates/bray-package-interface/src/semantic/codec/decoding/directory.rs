use crate::semantic::codec::common::{SemanticDecodeContext, map_wire_error, read_number, read_symbol_reference};
use crate::tag::WireTag;
use crate::{
    InterfaceSemanticRecord, InterfaceSemanticRecordKind, InterfaceValidationError, ValidatedInterfaceSection,
};
use bray_base::WireReader;
use std::sync::Arc;

pub(crate) fn decode_semantic_directory(
    section: ValidatedInterfaceSection<'_>,
    context: &mut SemanticDecodeContext,
) -> Result<Arc<[InterfaceSemanticRecord]>, InterfaceValidationError> {
    let Some(index) = context.record_index().map(Arc::clone) else {
        return read_semantic_directory(section, context);
    };

    index
        .directory
        .get_or_init(|| read_semantic_directory(section, &mut SemanticDecodeContext::new()))
        .clone()
}

pub(super) fn records_for_owner<'records>(
    directory: &'records [InterfaceSemanticRecord],
    owner: &crate::InterfaceSymbolReference,
    kind: InterfaceSemanticRecordKind,
) -> &'records [InterfaceSemanticRecord] {
    let key = (owner, kind);
    let start = directory.partition_point(|entry| (entry.owner(), entry.kind()) < key);

    let end = start + directory[start..].partition_point(|entry| (entry.owner(), entry.kind()) == key);

    &directory[start..end]
}

fn read_semantic_directory(
    section: ValidatedInterfaceSection<'_>,
    context: &mut SemanticDecodeContext,
) -> Result<Arc<[InterfaceSemanticRecord]>, InterfaceValidationError> {
    let count = usize::try_from(section.record_count()).map_err(|_| {
        crate::semantic::codec::malformed(crate::InterfaceMalformedCause::NumericOverflow {
            field: crate::InterfaceValidationField::RecordCount,
            value: section.record_count(),
            target: crate::InterfaceIntegerTarget::Usize,
        })
    })?;

    let mut reader = WireReader::new(section.bytes());
    let mut entries = context.allocate_items(&reader, count)?;

    for _ in 0..count {
        let owner = read_symbol_reference(&mut reader, context)?;

        let kind_raw = read_number(&mut reader, crate::InterfaceValidationField::SemanticRecordKind)?;

        let kind = InterfaceSemanticRecordKind::from_wire(kind_raw).ok_or_else(|| {
            crate::semantic::codec::invalid_discriminant(crate::InterfaceValidationField::SemanticRecordKind, kind_raw)
        })?;

        let record = read_number(&mut reader, crate::InterfaceValidationField::Index)?;

        entries.push(InterfaceSemanticRecord { owner, kind, record });
    }

    reader.finish().map_err(map_wire_error)?;

    if let Some(index) = entries.windows(2).position(|pair| pair[0] >= pair[1]) {
        let field = crate::InterfaceValidationField::SemanticDirectoryEntry;
        let index = index as u64 + 1;

        let cause = if entries[index as usize - 1] == entries[index as usize] {
            crate::InterfaceMalformedCause::DuplicateAt { field, index }
        } else {
            crate::InterfaceMalformedCause::OrderingViolationAt { field, index }
        };

        return Err(crate::semantic::codec::malformed(cause));
    }

    Ok(entries.into())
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
    use std::sync::Arc;

    use super::decode_semantic_directory;
    use crate::semantic::SemanticRecordIndex;
    use crate::semantic::codec::common::{SemanticDecodeContext, write_symbol_reference};
    use crate::tag::WireTag;
    use crate::{
        InterfaceSectionTag, InterfaceSemanticRecordKind, InterfaceSymbolReference, ValidatedInterfaceSection,
    };
    use bray_base::WireEncoder;

    #[test]
    fn queries_share_one_decoded_directory() {
        let owner = InterfaceSymbolReference::Dependency {
            dependency: crate::DependencyInterfaceId::new(0),
            key: crate::test_support::module_key(
                bray_symbols::PackageIdentity::try_new("example.dependency").expect("test package must be valid"),
                "module",
            ),
        };

        let mut encoder = WireEncoder::new();

        write_symbol_reference(&mut encoder, &owner);

        encoder.write_number(InterfaceSemanticRecordKind::CallableSignature.to_wire());
        encoder.write_number(0);

        let section =
            ValidatedInterfaceSection::for_test(InterfaceSectionTag::SemanticRecordDirectory, 1, encoder.bytes());

        let index = Arc::new(SemanticRecordIndex::default());

        let [first, second] = [(); 2].map(|()| {
            decode_semantic_directory(section, &mut SemanticDecodeContext::with_index(Arc::clone(&index)))
                .unwrap_or_else(|error| panic!("directory must decode: {error:?}"))
        });

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn cached_directory_preserves_ordering_errors() {
        let mut encoder = WireEncoder::new();

        for _ in 0..2 {
            write_symbol_reference(
                &mut encoder,
                &InterfaceSymbolReference::Local(bray_symbols::InterfaceSymbolId::new(0)),
            );

            encoder.write_number(InterfaceSemanticRecordKind::CallableSignature.to_wire());
            encoder.write_number(0);
        }

        let section =
            ValidatedInterfaceSection::for_test(InterfaceSectionTag::SemanticRecordDirectory, 2, encoder.bytes());

        let mut context = SemanticDecodeContext::new();
        let expected = decode_semantic_directory(section, &mut context);

        assert_eq!(
            expected,
            Err(crate::semantic::codec::malformed(crate::InterfaceMalformedCause::DuplicateAt {
                field: crate::InterfaceValidationField::SemanticDirectoryEntry,
                index: 1,
            }))
        );

        let index = Arc::new(SemanticRecordIndex::default());

        for _ in 0..2 {
            let mut context = SemanticDecodeContext::with_index(Arc::clone(&index));

            assert_eq!(decode_semantic_directory(section, &mut context), expected);
        }
    }

    #[test]
    fn directory_entry_mismatch_names_the_first_part_that_differs() {
        let local = |id| InterfaceSymbolReference::Local(bray_symbols::InterfaceSymbolId::new(id));

        let expected = crate::InterfaceSemanticRecord {
            owner: local(0),
            kind: InterfaceSemanticRecordKind::CallableSignature,
            record: 4,
        };

        let differ = |change: fn(&mut crate::InterfaceSemanticRecord)| {
            let mut actual = expected.clone();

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
            differ(|actual| actual.owner = InterfaceSymbolReference::Local(bray_symbols::InterfaceSymbolId::new(1))),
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
