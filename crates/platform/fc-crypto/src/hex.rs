//! Port of `libraries/fc/src/crypto/hex.cpp` and `include/fc/crypto/hex.hpp`.

/// An invalid hexadecimal digit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HexError {
    pub byte: u8,
}

/// Decode one hexadecimal digit.
pub fn from_hex_digit(c: u8) -> Result<u8, HexError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(HexError { byte: c }),
    }
}

/// Encode bytes as lowercase hexadecimal.
pub fn to_hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::new();
    for &byte in data {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decode as much of `text` as fits in `out`.
///
/// Returns the number of bytes written. Like the C++ original it stops at the
/// end of either input, and a trailing half byte is written with its low
/// nibble zero. An invalid digit is an error; the C++ version throws.
pub fn from_hex(text: &[u8], out: &mut [u8]) -> Result<usize, HexError> {
    let mut written = 0;
    let mut i = 0;
    while i < text.len() && written < out.len() {
        let mut byte = from_hex_digit(text[i])? << 4;
        i += 1;
        if i < text.len() {
            byte |= from_hex_digit(text[i])?;
            i += 1;
        }
        out[written] = byte;
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lowercase() {
        assert_eq!(to_hex(&[]), "");
        assert_eq!(to_hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    #[test]
    fn decodes_what_fits() {
        let mut out = [0u8; 4];
        assert_eq!(from_hex(b"00ff10", &mut out), Ok(3));
        assert_eq!(out, [0x00, 0xff, 0x10, 0x00]);
        assert_eq!(from_hex(b"abc", &mut out), Ok(2));
        assert_eq!(out[..2], [0xab, 0xc0]);
    }

    #[test]
    fn rejects_bad_digits() {
        let mut out = [0u8; 4];
        assert_eq!(from_hex(b"zz", &mut out), Err(HexError { byte: b'z' }));
        assert_eq!(from_hex_digit(b'G'), Err(HexError { byte: b'G' }));
    }
}
