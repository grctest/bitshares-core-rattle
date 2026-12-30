//! Port of `libraries/fc/src/crypto/base58.cpp` and
//! `libraries/fc/include/fc/crypto/base58.hpp`.
//!
//! The C++ original converts between bytes and base58 with OpenSSL's
//! `BIGNUM`. This port keeps the same alphabet, the same leading-zero rules
//! and the same acceptance rules for input, but carries the arbitrary
//! precision number in a `Vec<u8>` of little-endian base-256 limbs.

/// The Bitcoin base58 alphabet, `pszBase58` in the C++ original.
const ALPHABET: &[u8; 58] =
    b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// A base58 decoding error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base58Error {
    /// A byte outside the base58 alphabet.
    InvalidCharacter { byte: u8 },
    /// The decoded value does not fit in the caller's buffer. The C++
    /// four-argument overload rejects this with `FC_ASSERT`.
    OutputTooSmall { needed: usize, available: usize },
}

use std::fmt;

impl fmt::Display for Base58Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Base58Error::InvalidCharacter { byte } => {
                write!(f, "invalid base58 character 0x{byte:02x}")
            }
            Base58Error::OutputTooSmall { needed, available } => {
                write!(f, "base58 output needs {needed} bytes but has {available}")
            }
        }
    }
}

impl std::error::Error for Base58Error {}

/// The C++ `isspace` in the "C" locale.
fn is_space(byte: u8) -> bool {
    byte == b' '
        || byte == b'\t'
        || byte == b'\n'
        || byte == 0x0b
        || byte == 0x0c
        || byte == b'\r'
}

/// The index of `byte` in the base58 alphabet, or `None`.
fn alphabet_value(byte: u8) -> Option<u8> {
    let mut i = 0;
    while i < ALPHABET.len() {
        if ALPHABET[i] == byte {
            return Some(i as u8);
        }
        i += 1;
    }
    None
}

/// An unsigned arbitrary-precision integer as base-256 limbs, least
/// significant first.
///
/// This replaces the `CBigNum` wrapper around `BIGNUM` with just the
/// operations base58 uses: multiply and add a small value, divide by a small
/// value, and convert to and from big-endian bytes. The invariant is that the
/// most significant limb is never zero, so zero is the empty limb list.
struct BigUint {
    limbs: Vec<u8>,
}

impl BigUint {
    fn zero() -> BigUint {
        BigUint { limbs: Vec::new() }
    }

    fn from_be_bytes(bytes: &[u8]) -> BigUint {
        let mut limbs = Vec::new();
        let mut i = bytes.len();
        while i > 0 {
            i -= 1;
            limbs.push(bytes[i]);
        }
        let mut number = BigUint { limbs: limbs };
        number.trim();
        number
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Drop the most significant zero limbs, restoring the invariant.
    fn trim(&mut self) {
        while !self.limbs.is_empty() && self.limbs[self.limbs.len() - 1] == 0 {
            self.limbs.pop();
        }
    }

    /// `self = self * multiplier + addend`.
    fn mul_add_small(&mut self, multiplier: u32, addend: u32) {
        let mut carry = addend;
        let mut i = 0;
        while i < self.limbs.len() {
            let value = self.limbs[i] as u32 * multiplier + carry;
            self.limbs[i] = (value & 0xff) as u8;
            carry = value >> 8;
            i += 1;
        }
        while carry > 0 {
            self.limbs.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }

    /// Divide by `divisor`, returning the remainder.
    fn div_rem_small(&mut self, divisor: u32) -> u32 {
        let mut remainder = 0u32;
        let mut i = self.limbs.len();
        while i > 0 {
            i -= 1;
            let value = (remainder << 8) | self.limbs[i] as u32;
            self.limbs[i] = (value / divisor) as u8;
            remainder = value % divisor;
        }
        self.trim();
        remainder
    }

    /// The value as big-endian bytes, without leading zeros.
    fn to_be_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = self.limbs.len();
        while i > 0 {
            i -= 1;
            out.push(self.limbs[i]);
        }
        out
    }
}

/// Encode bytes as base58 (`EncodeBase58` in the C++ original).
///
/// Each leading zero byte becomes a leading `1`; the rest is the base58
/// representation of the big-endian number.
pub fn to_base58(data: &[u8]) -> String {
    let mut leading_zeros = 0;
    while leading_zeros < data.len() && data[leading_zeros] == 0 {
        leading_zeros += 1;
    }

    let mut number = BigUint::from_be_bytes(data);
    let mut digits = Vec::new();
    while !number.is_zero() {
        let remainder = number.div_rem_small(58);
        digits.push(ALPHABET[remainder as usize]);
    }

    let mut out = String::new();
    let mut i = 0;
    while i < leading_zeros {
        out.push(ALPHABET[0] as char);
        i += 1;
    }
    let mut i = digits.len();
    while i > 0 {
        i -= 1;
        out.push(digits[i] as char);
    }
    out
}

/// Decode a base58 string (`DecodeBase58` in the C++ original).
///
/// Leading whitespace is skipped and trailing whitespace is accepted, as in
/// the original: a byte outside the alphabet ends the input successfully
/// only if it is whitespace and the rest is whitespace too. An embedded NUL
/// ends the input just as it ends a C string. Leading `1`s are restored as
/// zero bytes.
pub fn from_base58(text: &str) -> Result<Vec<u8>, Base58Error> {
    let bytes = text.as_bytes();
    let mut start = 0;
    while start < bytes.len() && is_space(bytes[start]) {
        start += 1;
    }

    let mut number = BigUint::zero();
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == 0 {
            break;
        }
        match alphabet_value(byte) {
            Some(value) => {
                number.mul_add_small(58, value as u32);
                i += 1;
            }
            None => {
                while i < bytes.len() && is_space(bytes[i]) {
                    i += 1;
                }
                if i != bytes.len() {
                    return Err(Base58Error::InvalidCharacter { byte: bytes[i] });
                }
            }
        }
    }

    let magnitude = number.to_be_bytes();
    let mut leading_zeros = 0;
    while start + leading_zeros < bytes.len() && bytes[start + leading_zeros] == ALPHABET[0] {
        leading_zeros += 1;
    }

    let mut out = Vec::new();
    let mut z = 0;
    while z < leading_zeros {
        out.push(0);
        z += 1;
    }
    let mut k = 0;
    while k < magnitude.len() {
        out.push(magnitude[k]);
        k += 1;
    }
    Ok(out)
}

/// Decode `text` into `out`, returning the number of bytes written.
///
/// This is the four-argument C++ overload. The original asserts that the
/// decoded value fits; this returns `OutputTooSmall` instead.
pub fn from_base58_into(text: &str, out: &mut [u8]) -> Result<usize, Base58Error> {
    let decoded = from_base58(text)?;
    if decoded.len() > out.len() {
        return Err(Base58Error::OutputTooSmall {
            needed: decoded.len(),
            available: out.len(),
        });
    }
    let mut i = 0;
    while i < decoded.len() {
        out[i] = decoded[i];
        i += 1;
    }
    Ok(decoded.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < data.len() {
            out.push(data[i]);
            i += 1;
        }
        out
    }

    fn check(data: &[u8], encoded: &str) {
        assert_eq!(to_base58(data), encoded);
        assert_eq!(from_base58(encoded), Ok(bytes(data)));
    }

    #[test]
    fn encodes_known_vectors() {
        check(b"", "");
        check(b"\x00", "1");
        check(b"\x00\x00", "11");
        check(b"\x00\x01", "12");
        check(b"a", "2g");
        check(b"bbb", "a3gV");
        check(b"ccc", "aPEr");
        check(b"simply a long string", "2cFupjhnEsSn59qHXstmK2ffpLv2");
        check(
            &[
                0x00, 0xeb, 0x15, 0x23, 0x1d, 0xfc, 0xeb, 0x60, 0x92, 0x58, 0x86, 0xb6, 0x7d,
                0x06, 0x52, 0x99, 0x92, 0x59, 0x15, 0xae, 0xb1, 0x72, 0xc0, 0x66, 0x47,
            ],
            "1NS17iag9jJgTHD1VXjvLCEnZuQ3rJDE9L",
        );
        check(&[0x51, 0x6b, 0x6f, 0xcd, 0x0f], "ABnLTmg");
        check(
            &[0xbf, 0x4f, 0x89, 0x00, 0x1e, 0x67, 0x02, 0x74, 0xdd],
            "3SEo3LWLoPntC",
        );
        check(&[0x57, 0x2e, 0x47, 0x94], "3EFU7m");
        check(
            &[0xec, 0xac, 0x89, 0xca, 0xd9, 0x39, 0x23, 0xc0, 0x23, 0x21],
            "EJDM8drfXA6uyA",
        );
        check(&[0x10, 0xc8, 0x51, 0x1e], "Rt5zm");
        check(
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "1111111111",
        );
        check(b"Hello World!", "2NEpo7TZRRrLZSi2U");
    }

    #[test]
    fn handles_empty_input() {
        assert_eq!(to_base58(&[]), "");
        assert_eq!(from_base58(""), Ok(Vec::new()));
        // The C++ original skips whitespace, finds no digits and succeeds.
        assert_eq!(from_base58("   "), Ok(Vec::new()));
        assert_eq!(from_base58(" \t\r\n"), Ok(Vec::new()));
    }

    #[test]
    fn leading_zeroes_become_ones() {
        assert_eq!(to_base58(&[0]), "1");
        assert_eq!(to_base58(&[0, 0]), "11");
        assert_eq!(to_base58(&[0, 0, 1]), "112");
        assert_eq!(to_base58(&[0, 0, 0, 0]), "1111");
        assert_eq!(from_base58("1"), Ok(bytes(&[0])));
        assert_eq!(from_base58("111"), Ok(bytes(&[0, 0, 0])));
        assert_eq!(from_base58("112"), Ok(bytes(&[0, 0, 1])));
        // A high-bit byte still decodes to its minimal magnitude; the C++
        // version trims the MPI sign byte.
        assert_eq!(from_base58("3D"), Ok(bytes(&[0x80])));
        check(&[0x80], "3D");
        check(&[0x00, 0x80, 0x00], "1Ajy");
    }

    #[test]
    fn round_trips_pseudo_random_bytes() {
        // A fixed LCG keeps the test deterministic without an rng crate.
        let mut state: u64 = 0x0123_4567_89ab_cdef;
        let mut length = 0;
        while length <= 64 {
            let mut data = Vec::new();
            let mut i = 0;
            while i < length {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                data.push((state >> 33) as u8);
                i += 1;
            }
            let encoded = to_base58(&data);
            assert_eq!(from_base58(&encoded), Ok(data));
            length += 1;
        }
    }

    #[test]
    fn round_trips_long_values() {
        // Longer than one limb and full of high bytes, which exercise the
        // carry and the sign-byte handling.
        let mut data = Vec::new();
        let mut i = 0;
        while i < 300 {
            data.push((i * 37 + 11) as u8);
            i += 1;
        }
        let encoded = to_base58(&data);
        assert_eq!(from_base58(&encoded), Ok(data));
    }

    #[test]
    fn rejects_invalid_characters() {
        assert_eq!(
            from_base58("0"),
            Err(Base58Error::InvalidCharacter { byte: b'0' })
        );
        assert_eq!(
            from_base58("O"),
            Err(Base58Error::InvalidCharacter { byte: b'O' })
        );
        assert_eq!(
            from_base58("I"),
            Err(Base58Error::InvalidCharacter { byte: b'I' })
        );
        assert_eq!(
            from_base58("l"),
            Err(Base58Error::InvalidCharacter { byte: b'l' })
        );
        assert_eq!(
            from_base58("abc!def"),
            Err(Base58Error::InvalidCharacter { byte: b'!' })
        );
        // Whitespace in the middle is skipped while looking for the reason.
        assert_eq!(
            from_base58("2g 2g"),
            Err(Base58Error::InvalidCharacter { byte: b'2' })
        );
    }

    #[test]
    fn matches_cpp_whitespace_and_terminator_rules() {
        assert_eq!(from_base58(" 2g "), Ok(bytes(b"a")));
        assert_eq!(from_base58("2g\t\r\n"), Ok(bytes(b"a")));
        // A non-whitespace byte outside the alphabet is an error even when
        // whitespace follows it, exactly like the original loop.
        assert_eq!(
            from_base58("2g! "),
            Err(Base58Error::InvalidCharacter { byte: b'!' })
        );
        // An embedded NUL ends the string, as it does for `const char*`.
        assert_eq!(from_base58("2g\0!"), Ok(bytes(b"a")));
    }

    #[test]
    fn writes_into_output_buffer() {
        let mut out = [0u8; 16];
        assert_eq!(from_base58_into("2NEpo7TZRRrLZSi2U", &mut out), Ok(12));
        let expected = b"Hello World!";
        let mut i = 0;
        while i < expected.len() {
            assert_eq!(out[i], expected[i]);
            i += 1;
        }

        let mut small = [0u8; 4];
        assert_eq!(
            from_base58_into("2NEpo7TZRRrLZSi2U", &mut small),
            Err(Base58Error::OutputTooSmall {
                needed: 12,
                available: 4,
            })
        );
    }

    #[test]
    fn big_number_arithmetic_round_trips() {
        let original = BigUint::from_be_bytes(&[0xde, 0xad, 0xbe, 0xef, 0x01]);
        let mut number = BigUint::from_be_bytes(&[0xde, 0xad, 0xbe, 0xef, 0x01]);
        number.mul_add_small(58, 7);
        assert_eq!(number.div_rem_small(58), 7);
        assert_eq!(number.to_be_bytes(), original.to_be_bytes());

        let mut zero = BigUint::zero();
        assert!(zero.is_zero());
        assert_eq!(zero.div_rem_small(58), 0);
        assert_eq!(zero.to_be_bytes(), bytes(&[]));
    }
}
