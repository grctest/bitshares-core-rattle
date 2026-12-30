//! Port of `libraries/fc/src/crypto/base64.cpp`.

const CHARS: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The C++ `is_base64`: ASCII alphanumerics plus `+` and `/`.
fn is_base64(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'+' || c == b'/'
}

/// The C++ `base64_chars().find(c)` cast back to `unsigned char`.
/// `npos` truncates to 255, which the original relies on for padding bytes.
fn mapped(c: u8) -> u8 {
    CHARS
        .iter()
        .position(|&x| x == c)
        .map(|p| p as u8)
        .unwrap_or(255)
}

/// Encode bytes as standard base64 with `=` padding.
pub fn encode(input: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= input.len() {
        let a = input[i];
        let b = input[i + 1];
        let c = input[i + 2];
        out.push(CHARS[(a >> 2) as usize] as char);
        out.push(CHARS[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        out.push(CHARS[(((b & 0x0f) << 2) | (c >> 6)) as usize] as char);
        out.push(CHARS[(c & 0x3f) as usize] as char);
        i += 3;
    }
    let rest = input.len() - i;
    if rest == 1 {
        let a = input[i];
        out.push(CHARS[(a >> 2) as usize] as char);
        out.push(CHARS[((a & 0x03) << 4) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rest == 2 {
        let a = input[i];
        let b = input[i + 1];
        out.push(CHARS[(a >> 2) as usize] as char);
        out.push(CHARS[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        out.push(CHARS[((b & 0x0f) << 2) as usize] as char);
        out.push('=');
    }
    out
}

/// Decode base64.
///
/// This deliberately keeps the C++ quirks: decoding stops at the first `=` or
/// non-base64 character, and it does not report an error for a malformed tail.
pub fn decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut group = [0u8; 4];
    let mut i = 0;
    let mut n = 0;
    while i < bytes.len() && bytes[i] != b'=' && is_base64(bytes[i]) {
        group[n] = mapped(bytes[i]);
        n += 1;
        i += 1;
        if n == 4 {
            out.push((group[0] << 2) | ((group[1] & 0x30) >> 4));
            out.push(((group[1] & 0x0f) << 4) | ((group[2] & 0x3c) >> 2));
            out.push(((group[2] & 0x03) << 6) | group[3]);
            n = 0;
        }
    }
    if n > 0 {
        for slot in group.iter_mut().skip(n) {
            *slot = 0;
        }
        // The group already holds mapped values; the C++ tail maps raw chars
        // once. Padding slots only feed bytes that are not emitted.
        let a = group[0];
        let b = group[1];
        let c = group[2];
        let d = group[3];
        let decoded = [
            (a << 2) | ((b & 0x30) >> 4),
            ((b & 0x0f) << 4) | ((c & 0x3c) >> 2),
            ((c & 0x03) << 6) | d,
        ];
        for &byte in decoded.iter().take(n - 1) {
            out.push(byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rfc4648_vectors() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn decodes_padded_and_unpadded() {
        assert_eq!(decode(""), b"");
        assert_eq!(decode("Zg=="), b"f");
        assert_eq!(decode("Zm8="), b"fo");
        assert_eq!(decode("Zm9v"), b"foo");
        assert_eq!(decode("Zm9vYg=="), b"foob");
        assert_eq!(decode("Zm9vYmE="), b"fooba");
        assert_eq!(decode("Zm9vYmFy"), b"foobar");
        // Unpadded tails, as the C++ loop accepts them.
        assert_eq!(decode("Zg"), b"f");
        assert_eq!(decode("Zm8"), b"fo");
    }

    #[test]
    fn stops_at_invalid_input_like_cpp() {
        assert_eq!(decode("Zm9v!!!!"), b"foo");
        assert_eq!(decode("Zm9v=Zm9v"), b"foo");
    }

    #[test]
    fn round_trips_every_byte() {
        let data: Vec<u8> = (0..=255).collect();
        assert_eq!(decode(&encode(&data)), data);
    }
}
