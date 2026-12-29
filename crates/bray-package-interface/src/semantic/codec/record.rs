use super::common::{SemanticDecodeContext, read_count, write_count};
use crate::decode::wire_error;
use crate::{
    InterfaceIntegerTarget, InterfaceLimit, InterfaceMalformedCause, InterfaceSectionTag, InterfaceValidationContext,
    InterfaceValidationError, InterfaceValidationField,
};
use bray_base::{WireEncoder, WireReader};

/// Bytes of the end of a record. All ends have the same length, so that one record can be read without the others.
const END_LENGTH: usize = std::mem::size_of::<u32>();

/// Records that follow each other without gaps, after a list with the end of each one.
pub(super) struct RecordTable<'bytes> {
    payload: &'bytes [u8],
    ends: &'bytes [[u8; END_LENGTH]],
    section: InterfaceSectionTag,
}

impl<'bytes> RecordTable<'bytes> {
    pub(super) fn read_from(
        reader: &mut WireReader<'bytes>,
        context: &mut SemanticDecodeContext,
        section: InterfaceSectionTag,
    ) -> Result<Self, InterfaceValidationError> {
        let count = read_count(
            reader,
            context.limits(),
            InterfaceLimit::RecordCount,
            crate::InterfaceValidationField::RecordCount,
        )?;

        let framing = |field| wire_error(InterfaceValidationContext::Section(section), field);

        let ends = reader
            .read_bytes(count.saturating_mul(END_LENGTH))
            .map_err(framing(InterfaceValidationField::RecordOffset))?;

        let (ends, _) = ends.as_chunks();

        let payload = reader
            .read_bytes(end_of_first(ends, count))
            .map_err(framing(InterfaceValidationField::RecordPayload))?;

        Ok(Self { payload, ends, section })
    }

    pub(super) fn len(&self) -> usize {
        self.ends.len()
    }

    pub(super) fn record(&self, index: u32) -> Result<&'bytes [u8], InterfaceValidationError> {
        let validation = InterfaceValidationContext::Record { section: self.section, index: u64::from(index) };

        let index = usize::try_from(index)
            .map_err(|_| numeric_overflow(validation, InterfaceValidationField::Index, u64::from(index)))?;

        if index >= self.len() {
            return Err(InterfaceValidationError::Malformed {
                context: validation,
                cause: InterfaceMalformedCause::InvalidReference {
                    field: InterfaceValidationField::Index,
                    index: index as u64,
                    available: self.len() as u64,
                },
            });
        }

        let start = end_of_first(self.ends, index);
        let end = end_of_first(self.ends, index + 1);

        self.payload.get(start..end).ok_or_else(|| InterfaceValidationError::Malformed {
            context: validation,
            cause: InterfaceMalformedCause::OrderingViolation {
                field: InterfaceValidationField::RecordOffset,
                previous: start as u64,
                actual: end as u64,
            },
        })
    }

    pub(super) fn decode<T>(
        &self,
        index: u32,
        context: &mut SemanticDecodeContext,
        decode: impl FnOnce(&mut WireReader<'bytes>, &mut SemanticDecodeContext) -> Result<T, InterfaceValidationError>,
    ) -> Result<T, InterfaceValidationError> {
        let validation = InterfaceValidationContext::Record { section: self.section, index: u64::from(index) };

        let previous = context.replace_validation(validation);
        let mut reader = WireReader::new(self.record(index)?);
        let value = decode(&mut reader, context).map_err(|error| with_context(error, validation));

        context.replace_validation(previous);

        let value = value?;

        reader
            .finish()
            .map_err(wire_error(validation, InterfaceValidationField::RecordPayload))?;

        Ok(value)
    }

    pub(super) fn decode_all<T>(
        &self,
        context: &mut SemanticDecodeContext,
        mut decode: impl FnMut(&mut WireReader<'bytes>, &mut SemanticDecodeContext) -> Result<T, InterfaceValidationError>,
    ) -> Result<Vec<T>, InterfaceValidationError> {
        let reader = WireReader::new(self.payload);
        let mut values = context.allocate_items(&reader, self.len())?;

        for index in 0..self.len() {
            let index = u32::try_from(index).map_err(|_| {
                numeric_overflow(
                    InterfaceValidationContext::Section(self.section),
                    InterfaceValidationField::Index,
                    index as u64,
                )
            })?;

            values.push(self.decode(index, context, &mut decode)?);
        }

        Ok(values)
    }
}

/// Returns where the first `count` records of a table end.
fn end_of_first(ends: &[[u8; END_LENGTH]], count: usize) -> usize {
    ends[..count].last().map_or(0, |end| {
        usize::try_from(u32::from_le_bytes(*end)).expect("a record offset must fit the host size")
    })
}

const fn numeric_overflow(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    value: u64,
) -> InterfaceValidationError {
    InterfaceValidationError::Malformed {
        context,
        cause: InterfaceMalformedCause::NumericOverflow {
            field,
            value,
            target: InterfaceIntegerTarget::Usize,
        },
    }
}

fn with_context(error: InterfaceValidationError, context: InterfaceValidationContext) -> InterfaceValidationError {
    match error {
        InterfaceValidationError::Truncated { field, offset, expected_length, actual_length, .. } => {
            InterfaceValidationError::Truncated {
                context,
                field,
                offset,
                expected_length,
                actual_length,
            }
        }
        InterfaceValidationError::TrailingBytes { offset, count, .. } => {
            InterfaceValidationError::TrailingBytes { context, offset, count }
        }
        InterfaceValidationError::Malformed { cause, .. } => InterfaceValidationError::Malformed { context, cause },
        InterfaceValidationError::InvalidUtf8 { field, offset, length, cause, .. } => {
            InterfaceValidationError::InvalidUtf8 { context, field, offset, length, cause }
        }
        error => error,
    }
}

pub(super) fn encode_record_table<T>(
    encoder: &mut WireEncoder,
    records: &[T],
    mut encode: impl FnMut(&mut WireEncoder, &T),
) {
    let records = records
        .iter()
        .map(|record| {
            let mut encoder = WireEncoder::new();

            encode(&mut encoder, record);

            encoder.into_bytes()
        })
        .collect::<Vec<_>>();

    write_count(encoder, records.len());

    let mut end = 0_u32;

    for record in &records {
        end = u32::try_from(record.len())
            .ok()
            .and_then(|length| end.checked_add(length))
            .unwrap_or_else(|| unreachable!("validated semantic tables fit the wire format"));

        encoder.write_u32(end);
    }

    for record in records {
        encoder.write_bytes(&record);
    }
}

#[cfg(test)]
mod tests {
    use super::{RecordTable, encode_record_table};
    use crate::semantic::codec::common::SemanticDecodeContext;
    use crate::{InterfaceValidationError, InterfaceValidationLimits};
    use bray_base::{WireEncoder, WireReader};

    #[test]
    fn record_tables_do_not_allocate() {
        let mut encoder = WireEncoder::new();

        encode_record_table(&mut encoder, &(0..1_000_u32).collect::<Vec<_>>(), |encoder, value| {
            encoder.write_u32(*value);
        });

        let limits = InterfaceValidationLimits::default().with_decoded_allocation(0);
        let mut reader = WireReader::new(encoder.bytes());
        let mut context = SemanticDecodeContext::new(limits);

        let table = RecordTable::read_from(&mut reader, &mut context, crate::InterfaceSectionTag::SemanticTypes)
            .unwrap_or_else(|error| panic!("wire addressing must not allocate: {error:?}"));

        assert_eq!(table.record(999), Ok(&999_u32.to_le_bytes()[..]));
        assert!(table.record(1_000).is_err());
        assert_eq!(reader.finish(), Ok(()));
    }

    #[test]
    fn record_tables_reject_every_truncation() {
        let mut encoder = WireEncoder::new();

        encode_record_table(&mut encoder, &[11_u32, 22_u32], |encoder, value| {
            encoder.write_u32(*value);
        });

        for length in 0..encoder.bytes().len() {
            let mut reader = WireReader::new(&encoder.bytes()[..length]);
            let mut context = SemanticDecodeContext::new(InterfaceValidationLimits::default());

            assert!(matches!(
                RecordTable::read_from(&mut reader, &mut context, crate::InterfaceSectionTag::SemanticTypes),
                Err(InterfaceValidationError::Truncated { .. })
            ));
        }
    }

    #[test]
    fn record_tables_preserve_canonical_random_access() {
        let mut encoder = WireEncoder::new();

        encode_record_table(&mut encoder, &[11_u32, 22_u32], |encoder, value| {
            encoder.write_u32(*value);
        });

        let mut reader = WireReader::new(encoder.bytes());
        let mut context = SemanticDecodeContext::new(InterfaceValidationLimits::default());

        let table = RecordTable::read_from(&mut reader, &mut context, crate::InterfaceSectionTag::SemanticTypes)
            .unwrap_or_else(|error| panic!("record table must decode: {error:?}"));

        assert_eq!(table.len(), 2);
        assert_eq!(table.record(0), Ok(&11_u32.to_le_bytes()[..]));
        assert_eq!(table.record(1), Ok(&22_u32.to_le_bytes()[..]));
        assert_eq!(reader.finish(), Ok(()));
    }

    #[test]
    fn records_cannot_end_before_they_start_or_after_their_table() {
        let mut encoder = WireEncoder::new();

        encoder.write_number(3);
        encoder.write_u32(3);
        encoder.write_u32(1);
        encoder.write_u32(2);
        encoder.write_bytes(&[0; 2]);

        let mut reader = WireReader::new(encoder.bytes());
        let mut context = SemanticDecodeContext::new(InterfaceValidationLimits::default());

        let table = RecordTable::read_from(&mut reader, &mut context, crate::InterfaceSectionTag::SemanticTypes)
            .unwrap_or_else(|error| panic!("record table must decode: {error:?}"));

        for (index, previous, actual) in [(0, 0, 3), (1, 3, 1)] {
            assert_eq!(
                table.record(index),
                Err(InterfaceValidationError::Malformed {
                    context: crate::InterfaceValidationContext::Record {
                        section: crate::InterfaceSectionTag::SemanticTypes,
                        index: u64::from(index),
                    },
                    cause: crate::InterfaceMalformedCause::OrderingViolation {
                        field: crate::InterfaceValidationField::RecordOffset,
                        previous,
                        actual,
                    },
                })
            );
        }

        assert_eq!(table.record(2), Ok(&[0][..]));
    }
}
