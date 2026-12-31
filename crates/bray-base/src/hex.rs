/// Formats bytes as contiguous lowercase hexadecimal text.
pub fn lowercase_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().saturating_mul(2));

    for byte in bytes {
        text.push(hex_digit(byte >> 4));
        text.push(hex_digit(byte & 0xf));
    }

    text
}

/// Returns whether every byte is a lowercase hexadecimal digit.
pub fn is_lowercase_hex(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Decodes exact-width lowercase hexadecimal text.
pub const fn decode_lowercase_hex<const BYTE_COUNT: usize>(text: &str) -> Option<[u8; BYTE_COUNT]> {
    let (digits, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };

    if digits.len() != BYTE_COUNT {
        return None;
    }

    let mut bytes = [0_u8; BYTE_COUNT];
    let mut index = 0;

    // Constant evaluation supports no iterators and no `?`.
    while index < BYTE_COUNT {
        let [high, low] = digits[index];

        let (Some(high), Some(low)) = (decode_hex_digit(high), decode_hex_digit(low)) else {
            return None;
        };

        bytes[index] = high << 4 | low;
        index += 1;
    }

    Some(bytes)
}

const fn hex_digit(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        _ => (b'a' + value - 10) as char,
    }
}

const fn decode_hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lowercase_hex_preserves_every_byte_with_fixed_width() {
        assert_eq!(super::lowercase_hex(&[0, 10, 255]), "000aff");
    }

    #[test]
    fn lowercase_hex_validation_rejects_other_text() {
        assert!(super::is_lowercase_hex("0123456789abcdef"));
        assert!(!super::is_lowercase_hex("ABCDEF"));
        assert!(!super::is_lowercase_hex("not-hex"));
    }

    #[test]
    fn lowercase_hex_decoding_requires_exact_width_and_canonical_digits() {
        assert_eq!(super::decode_lowercase_hex::<3>("000aff"), Some([0, 10, 255]));

        assert_eq!(super::decode_lowercase_hex::<3>("000a"), None);
        assert_eq!(super::decode_lowercase_hex::<3>("000aFF"), None);
    }
}
