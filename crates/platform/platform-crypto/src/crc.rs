//! CRC-32C (Castagnoli), the checksum behind fc's `crc32cSlicingBy8`.
//!
//! The C++ uses an 8-slice lookup table and an SSE4.2 fast path. This port
//! uses the reflected polynomial directly; the table version is a later
//! optimization with the same result.

/// Reflected CRC-32C polynomial.
const POLY: u32 = 0x82f6_3b78;

/// Update a running CRC-32C with `data`.
///
/// Like the C++ `crc32cSlicingBy8`, this does no initial or final inversion:
/// callers that want the standard checksum start with `0xffff_ffff` and
/// invert the result.
pub fn crc32c(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
    }
    crc
}

/// The software fallback for `_mm_crc32_u64_impl`: CRC-32C over the eight
/// little-endian bytes of `value`, starting from `seed` truncated to 32 bits.
pub fn crc32c_u64(seed: u64, value: u64) -> u64 {
    crc32c(seed as u32, &value.to_le_bytes()) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_check_value() {
        // The usual CRC-32C("123456789") = 0xe3069283 with both inversions.
        assert_eq!(crc32c(0xffff_ffff, b"123456789") ^ 0xffff_ffff, 0xe306_9283);
    }

    #[test]
    fn empty_input_is_identity() {
        assert_eq!(crc32c(0, b""), 0);
        assert_eq!(crc32c(0x1234_5678, b""), 0x1234_5678);
    }

    #[test]
    fn incremental_matches_oneshot() {
        let data: Vec<u8> = (0..=255).cycle().take(4096).collect();
        let one = crc32c(0, &data);
        let split = crc32c(crc32c(0, &data[..1000]), &data[1000..]);
        assert_eq!(one, split);
    }

    #[test]
    fn u64_helper_matches_byte_slice() {
        let value = 0x0123_4567_89ab_cdefu64;
        assert_eq!(
            crc32c_u64(0xdead_beef, value),
            crc32c(0xdead_beef, &value.to_le_bytes()) as u64
        );
    }
}
