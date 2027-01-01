use crate::framing::malformed;
use crate::tag::WireTag;
use crate::{InterfaceMalformedCause, InterfaceValidationContext, InterfaceValidationError, InterfaceValidationField};
use bray_base::{WireDecodeError, WireReader};

pub(crate) fn read_optional_number(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<Option<u32>, InterfaceValidationError> {
    match read_number(reader, context, field)? {
        0 => Ok(None),
        1 => Ok(Some(read_number(reader, context, field)?)),
        actual => Err(invalid_discriminant(context, field, actual)),
    }
}

pub(crate) fn read_tag<T: WireTag>(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<T, InterfaceValidationError> {
    let actual = read_number(reader, context, field)?;

    T::from_wire(actual).ok_or_else(|| invalid_discriminant(context, field, actual))
}

pub(crate) const fn invalid_discriminant(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    actual: u32,
) -> InterfaceValidationError {
    malformed(
        context,
        InterfaceMalformedCause::InvalidDiscriminant { field, actual: actual as u64 },
    )
}

pub(crate) fn read_number(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<u32, InterfaceValidationError> {
    reader.read_number().map_err(wire_error(context, field))
}

pub(crate) fn wire_error(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> impl FnOnce(WireDecodeError) -> InterfaceValidationError {
    move |error| map_wire_error(context, field, error)
}

pub(crate) const fn map_wire_error(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    error: WireDecodeError,
) -> InterfaceValidationError {
    match error {
        WireDecodeError::Truncated { offset, expected_length, actual_length } => InterfaceValidationError::Truncated {
            context,
            field,
            offset: offset as u64,
            expected_length: expected_length as u64,
            actual_length: actual_length as u64,
        },
        WireDecodeError::TrailingBytes { offset, count } => InterfaceValidationError::TrailingBytes {
            context,
            offset: offset as u64,
            count: count as u64,
        },
        WireDecodeError::InvalidNumber { .. } => InterfaceValidationError::Malformed {
            context,
            cause: InterfaceMalformedCause::InvalidValue { field },
        },
    }
}

/// Allocates room for items that each take at least one byte of the rest of the input. A count that is larger than that
/// is rejected before it can ask for memory, so what a file makes the reader allocate stays in proportion to its length.
pub(crate) fn allocate_items<T>(
    reader: &WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    count: usize,
) -> Result<Vec<T>, InterfaceValidationError> {
    allocate_items_with_minimum(reader, context, field, count, 1)
}

/// Allocates room for items that each take at least `minimum_item_wire_bytes` of the rest of the input.
pub(crate) fn allocate_items_with_minimum<T>(
    reader: &WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    count: usize,
    minimum_item_wire_bytes: usize,
) -> Result<Vec<T>, InterfaceValidationError> {
    let expected_length = count.saturating_mul(minimum_item_wire_bytes);

    if expected_length > reader.remaining() {
        return Err(InterfaceValidationError::Truncated {
            context,
            field,
            offset: reader.position() as u64,
            expected_length: expected_length as u64,
            actual_length: reader.remaining() as u64,
        });
    }

    crate::framing::allocate_items(context, field, count)
}
