//! Adler-32, the checksum in the zlib wrapper (RFC 1950).

const MOD: u32 = 65521;

/// Adler-32 of `data`.
pub fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"abc"), 0x024d0127);
        assert_eq!(adler32(b"hello hello hello"), 0x3a2e067d);
    }

    #[test]
    fn large_input_wraps_correctly() {
        let data = vec![0xffu8; 100_000];
        // Cross-checked with Python zlib.adler32.
        assert_eq!(adler32(&data), 0x149a302c);
    }
}
