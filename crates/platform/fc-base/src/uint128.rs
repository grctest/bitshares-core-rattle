//! Port of `libraries/fc/include/fc/uint128.hpp`.
//!
//! The C++ header does not define a numeric type. On compilers with
//! `__SIZEOF_INT128__` it aliases `__int128_t`/`__uint128_t`; elsewhere it
//! falls back to Boost.Multiprecision. Rattle has native `i128`/`u128`, so the
//! aliases map directly and only the helper functions are ported:
//!
//! - [`uint128_lo64`] and [`uint128_hi64`], the low and high halves;
//! - [`uint128`], which joins a high and a low `u64`.
//!
//! The header's implicit conversions (`uint128_t(uint64_t)`,
//! `static_cast<uint64_t>(x)`, ...) are Rust casts, which already exist for
//! primitive integers. The named helpers below keep the C++ spellings where a
//! cast would be ambiguous, and add checked and byte-order conversions for the
//! serialization code that will need them.

/// `fc::int128_t`: `__int128_t` or Boost's signed 128-bit integer.
pub type Int128 = i128;

/// `fc::uint128_t`: `__uint128_t` or Boost's unsigned 128-bit integer.
pub type Uint128 = u128;

/// `uint128_lo64(x)`: the low 64 bits.
pub fn uint128_lo64(x: Uint128) -> u64 {
    (x & u64::MAX as u128) as u64
}

/// `uint128_hi64(x)`: the high 64 bits.
pub fn uint128_hi64(x: Uint128) -> u64 {
    (x >> 64) as u64
}

/// `uint128(hi, lo)`: `(hi << 64) + lo`.
pub fn uint128(hi: u64, lo: u64) -> Uint128 {
    ((hi as u128) << 64) + lo as u128
}

/// The two halves of a 128-bit value, `(hi, lo)`.
pub fn uint128_split(x: Uint128) -> (u64, u64) {
    (uint128_hi64(x), uint128_lo64(x))
}

/// `uint128_t(uint64_t)`.
pub fn uint128_from_u64(value: u64) -> Uint128 {
    value as u128
}

/// `static_cast<uint64_t>(uint128_t)`: truncates to the low 64 bits, like the
/// C++ cast.
pub fn uint128_to_u64(value: Uint128) -> u64 {
    value as u64
}

/// `static_cast<int128_t>(uint128_t)`: the two's-complement reinterpretation.
pub fn uint128_to_i128(value: Uint128) -> Int128 {
    value as i128
}

/// `uint128_t(int128_t)`.
pub fn int128_to_uint128(value: Int128) -> Uint128 {
    value as u128
}

/// `uint64_t` conversion that reports when the value does not fit.
pub fn uint128_checked_to_u64(value: Uint128) -> Option<u64> {
    u64::try_from(value).ok()
}

/// `int128_t` conversion that reports when the value does not fit.
pub fn uint128_checked_to_i128(value: Uint128) -> Option<Int128> {
    i128::try_from(value).ok()
}

/// `uint128_t` conversion from `int128_t` that reports negative values.
pub fn int128_checked_to_uint128(value: Int128) -> Option<Uint128> {
    u128::try_from(value).ok()
}

/// Big-endian bytes, the usual network/serialization order.
pub fn uint128_to_be_bytes(value: Uint128) -> [u8; 16] {
    value.to_be_bytes()
}

/// Read big-endian bytes.
pub fn uint128_from_be_bytes(bytes: [u8; 16]) -> Uint128 {
    u128::from_be_bytes(bytes)
}

/// Little-endian bytes.
pub fn uint128_to_le_bytes(value: Uint128) -> [u8; 16] {
    value.to_le_bytes()
}

/// Read little-endian bytes.
pub fn uint128_from_le_bytes(bytes: [u8; 16]) -> Uint128 {
    u128::from_le_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_and_join() {
        let value = uint128(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
        assert_eq!(uint128_hi64(value), 0x0123_4567_89ab_cdef);
        assert_eq!(uint128_lo64(value), 0xfedc_ba98_7654_3210);
        assert_eq!(uint128_split(value), (0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210));
        assert_eq!(value, (0x0123_4567_89ab_cdef_u128 << 64) | 0xfedc_ba98_7654_3210);
    }

    #[test]
    fn edge_values() {
        assert_eq!(uint128(0, 0), 0);
        assert_eq!(uint128(0, u64::MAX), u64::MAX as u128);
        assert_eq!(uint128(1, 0), 1 << 64);
        assert_eq!(uint128(u64::MAX, u64::MAX), u128::MAX);
        assert_eq!(uint128_lo64(u128::MAX), u64::MAX);
        assert_eq!(uint128_hi64(u128::MAX), u64::MAX);
    }

    #[test]
    fn truncating_and_checked_conversions() {
        let value = uint128_from_u64(u64::MAX);
        assert_eq!(uint128_to_u64(value), u64::MAX);
        assert_eq!(uint128_checked_to_u64(value), Some(u64::MAX));
        assert_eq!(uint128_checked_to_u64(value + 1), None);
        assert_eq!(uint128_to_u64(value + 1), 0);
        assert_eq!(uint128_checked_to_i128(u128::MAX), None);
        assert_eq!(uint128_checked_to_i128(i128::MAX as u128), Some(i128::MAX));
        assert_eq!(int128_checked_to_uint128(-1), None);
        assert_eq!(int128_checked_to_uint128(7), Some(7));
        assert_eq!(uint128_to_i128(u128::MAX), -1);
        assert_eq!(int128_to_uint128(-1), u128::MAX);
    }

    #[test]
    fn byte_order_round_trips() {
        let value = uint128(0x0011_2233_4455_6677, 0x8899_aabb_ccdd_eeff);
        assert_eq!(uint128_from_be_bytes(uint128_to_be_bytes(value)), value);
        assert_eq!(uint128_from_le_bytes(uint128_to_le_bytes(value)), value);
        assert_eq!(
            uint128_to_be_bytes(1),
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
        );
        assert_eq!(
            uint128_to_le_bytes(1),
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }
}
