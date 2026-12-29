use std::array::TryFromSliceError;

/// Why a binary record could not be read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireDecodeError {
    /// The record ends within a value.
    Truncated {
        /// Position of the value.
        offset: usize,
        /// Bytes that the value needs.
        expected_length: usize,
        /// Bytes that the record still has.
        actual_length: usize,
    },
    /// The record continues after its last value.
    TrailingBytes {
        /// Position after the last value.
        offset: usize,
        /// Bytes that follow it.
        count: usize,
    },
    /// A number of variable length is too large, or longer than it has to be.
    InvalidNumber {
        /// Position of the number.
        offset: usize,
    },
}

impl WireDecodeError {
    /// Returns the position of the failure in the record.
    pub const fn offset(self) -> usize {
        match self {
            Self::Truncated { offset, .. } | Self::TrailingBytes { offset, .. } | Self::InvalidNumber { offset } => {
                offset
            }
        }
    }
}

/// Reads values from a binary record.
#[derive(Clone, Copy)]
pub struct WireReader<'bytes> {
    bytes: &'bytes [u8],
    position: usize,
}

impl<'bytes> WireReader<'bytes> {
    /// Starts at the first byte of a record.
    pub const fn new(bytes: &'bytes [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    /// Reads one `u8`.
    pub fn read_u8(&mut self) -> Result<u8, WireDecodeError> {
        Ok(u8::from_le_bytes(self.read_array()?))
    }

    /// Reads one little-endian `u16`.
    pub fn read_u16(&mut self) -> Result<u16, WireDecodeError> {
        Ok(u16::from_le_bytes(self.read_array()?))
    }

    /// Reads one little-endian `u32`.
    pub fn read_u32(&mut self) -> Result<u32, WireDecodeError> {
        Ok(u32::from_le_bytes(self.read_array()?))
    }

    /// Reads one little-endian `u64`.
    pub fn read_u64(&mut self) -> Result<u64, WireDecodeError> {
        Ok(u64::from_le_bytes(self.read_array()?))
    }

    /// Reads a number that [`WireEncoder::write_number`] wrote.
    ///
    /// Each number has only one valid encoding, so equal records have equal bytes.
    pub fn read_number(&mut self) -> Result<u32, WireDecodeError> {
        let offset = self.position;
        let mut value = 0;

        for (index, shift) in (0..u32::BITS).step_by(7).enumerate() {
            let Some(&byte) = self.bytes.get(offset + index) else {
                return Err(WireDecodeError::Truncated {
                    offset,
                    expected_length: index + 1,
                    actual_length: index,
                });
            };

            let digit = u32::from(byte & 0x7f);

            value |= digit << shift;

            if byte < 0x80 {
                let is_canonical = index == 0 || digit != 0;
                let fits = digit << shift >> shift == digit;

                if !is_canonical || !fits {
                    break;
                }

                self.position = offset + index + 1;

                return Ok(value);
            }
        }

        Err(WireDecodeError::InvalidNumber { offset })
    }

    /// Reads a number of bytes without copying them.
    pub fn read_bytes(&mut self, length: usize) -> Result<&'bytes [u8], WireDecodeError> {
        let Some(remaining) = self.bytes.get(self.position..) else {
            return Err(WireDecodeError::Truncated {
                offset: self.position,
                expected_length: length,
                actual_length: 0,
            });
        };

        let bytes = remaining.get(..length).ok_or(WireDecodeError::Truncated {
            offset: self.position,
            expected_length: length,
            actual_length: remaining.len(),
        })?;

        self.position += length;

        Ok(bytes)
    }

    /// Returns the number of bytes after the current position.
    pub const fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }

    /// Returns the current position in the record.
    pub const fn position(&self) -> usize {
        self.position
    }

    /// Requires that every byte was read.
    pub fn finish(self) -> Result<(), WireDecodeError> {
        if self.position == self.bytes.len() {
            Ok(())
        } else {
            Err(WireDecodeError::TrailingBytes {
                offset: self.position,
                count: self.bytes.len() - self.position,
            })
        }
    }

    /// Reads an array of bytes.
    pub fn read_array<const LENGTH: usize>(&mut self) -> Result<[u8; LENGTH], WireDecodeError> {
        let offset = self.position;
        let bytes = self.read_bytes(LENGTH)?;

        bytes.try_into().map_err(|_: TryFromSliceError| WireDecodeError::Truncated {
            offset,
            expected_length: LENGTH,
            actual_length: bytes.len(),
        })
    }
}

/// Writes values to a binary record.
#[derive(Default)]
pub struct WireEncoder {
    bytes: Vec<u8>,
}

impl WireEncoder {
    /// Starts an empty record.
    pub const fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    /// Writes one `u8`.
    pub fn write_u8(&mut self, value: u8) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    /// Writes one little-endian `u16`.
    pub fn write_u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    /// Writes one little-endian `u32`.
    pub fn write_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    /// Writes one little-endian `u64`.
    pub fn write_u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    /// Writes a number in as few bytes as it needs. Each byte holds seven bits, the lowest ones first, and its highest
    /// bit tells whether another byte follows.
    pub fn write_number(&mut self, mut value: u32) {
        while value >= 0x80 {
            self.bytes.push(value.to_le_bytes()[0] | 0x80);
            value >>= 7;
        }

        self.bytes.push(value.to_le_bytes()[0]);
    }

    /// Writes the number of items in a collection.
    pub fn write_count(&mut self, count: usize) {
        let count =
            u32::try_from(count).unwrap_or_else(|_| unreachable!("validated artifact counts fit the wire format"));

        self.write_number(count);
    }

    /// Writes whether there is a number, and then the number.
    pub fn write_optional_number(&mut self, value: Option<u32>) {
        self.write_number(u32::from(value.is_some()));

        if let Some(value) = value {
            self.write_number(value);
        }
    }

    /// Writes bytes as they are.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Returns the bytes written so far.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the finished record.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::{WireDecodeError, WireEncoder, WireReader};

    #[test]
    fn fixed_width_values_use_little_endian_encoding() {
        let mut encoder = WireEncoder::new();

        encoder.write_u8(0x11);
        encoder.write_u16(0x2233);
        encoder.write_u32(0x3344_5566);
        encoder.write_u64(0x7788_99aa_bbcc_ddee);

        assert_eq!(
            encoder.bytes(),
            &[
                0x11, 0x33, 0x22, 0x66, 0x55, 0x44, 0x33, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77,
            ]
        );

        let mut reader = WireReader::new(encoder.bytes());

        assert_eq!(reader.read_u8(), Ok(0x11));
        assert_eq!(reader.read_u16(), Ok(0x2233));
        assert_eq!(reader.read_u32(), Ok(0x3344_5566));
        assert_eq!(reader.read_u64(), Ok(0x7788_99aa_bbcc_ddee));
    }

    #[test]
    fn fixed_width_reads_reject_every_truncated_value() {
        for length in 0..8 {
            let mut reader = WireReader::new(&[0; 8][..length]);

            assert_eq!(
                reader.read_u64(),
                Err(WireDecodeError::Truncated {
                    offset: 0,
                    expected_length: 8,
                    actual_length: length,
                })
            );
        }
    }

    #[test]
    fn numbers_take_as_few_bytes_as_they_need() {
        for (value, bytes) in [
            (0, &[0][..]),
            (0x7f, &[0x7f]),
            (0x80, &[0x80, 0x01]),
            (0x3fff, &[0xff, 0x7f]),
            (0x4000, &[0x80, 0x80, 0x01]),
            (u32::MAX, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
        ] {
            let mut encoder = WireEncoder::new();

            encoder.write_number(value);

            assert_eq!(encoder.bytes(), bytes);

            let mut reader = WireReader::new(bytes);

            assert_eq!(reader.read_number(), Ok(value));
            assert_eq!(reader.finish(), Ok(()));

            for length in 0..bytes.len() {
                assert_eq!(
                    WireReader::new(&bytes[..length]).read_number(),
                    Err(WireDecodeError::Truncated {
                        offset: 0,
                        expected_length: length + 1,
                        actual_length: length,
                    })
                );
            }
        }
    }

    #[test]
    fn numbers_have_only_one_encoding() {
        for bytes in [
            // One and two bytes more than zero needs.
            &[0x80, 0x00][..],
            &[0x80, 0x80, 0x00],
            // One bit more than the largest number has.
            &[0xff, 0xff, 0xff, 0xff, 0x1f],
            &[0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
        ] {
            let mut reader = WireReader::new(bytes);

            assert_eq!(reader.read_number(), Err(WireDecodeError::InvalidNumber { offset: 0 }));
            assert_eq!(reader.position(), 0);
        }
    }

    #[test]
    fn length_delimited_reads_require_exact_consumption() {
        let mut reader = WireReader::new(&[1, 2, 3]);

        assert_eq!(reader.read_bytes(2), Ok(&[1, 2][..]));

        assert_eq!(reader.finish(), Err(WireDecodeError::TrailingBytes { offset: 2, count: 1 }));

        let mut reader = WireReader::new(&[1, 2, 3]);

        assert_eq!(reader.read_bytes(3), Ok(&[1, 2, 3][..]));
        assert_eq!(reader.finish(), Ok(()));
    }
}
