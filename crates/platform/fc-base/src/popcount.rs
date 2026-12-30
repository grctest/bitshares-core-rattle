//! Port of `libraries/fc/include/fc/popcount.hpp` and
//! `libraries/fc/src/popcount.cpp`.
//!
//! The C++ has two overloads, `popcount(uint64_t)` and
//! `popcount(const uint128_t&)`. Rust has no overloading, so they become
//! [`popcount_u64`] and [`popcount_u128`]. The 128-bit version is the sum over
//! the two 64-bit halves, exactly like the C++.
//!
//! On GCC/Clang the C++ uses `__builtin_popcountll`; the Rust equivalent is
//! [`u64::count_ones`]. The portable bit-hack fallback from `popcount.cpp` is
//! kept as [`popcount_u64_bit_hack`] (and tested against `count_ones`), so the
//! algorithm is preserved even though the intrinsic is always available here.

/// `popcount(uint64_t)`: the number of set bits.
pub fn popcount_u64(value: u64) -> u8 {
    value.count_ones() as u8
}

/// `popcount(const uint128_t&)`: the sum over the high and low halves.
pub fn popcount_u128(value: u128) -> u8 {
    (popcount_u64((value >> 64) as u64) + popcount_u64(value as u64)) as u8
}

/// The public-domain bit-hack fallback of `popcount.cpp`.
pub fn popcount_u64_bit_hack(value: u64) -> u8 {
    // The accumulator is 64-bit: the last shifts are by 32 bits, which a u8
    // cannot represent.
    let shifts = [1u32, 2, 4, 8, 16, 32];
    let masks = [
        0x5555_5555_5555_5555u64,
        0x3333_3333_3333_3333,
        0x0F0F_0F0F_0F0F_0F0F,
        0x00FF_00FF_00FF_00FF,
        0x0000_FFFF_0000_FFFF,
        0x0000_0000_FFFF_FFFF,
    ];
    let mut count = value - ((value >> shifts[0]) & masks[0]);
    count = ((count >> shifts[1]) & masks[1]) + (count & masks[1]);
    count = ((count >> shifts[2]) + count) & masks[2];
    count = ((count >> shifts[3]) + count) & masks[3];
    count = ((count >> shifts[4]) + count) & masks[4];
    (((count >> shifts[5]) + count) & masks[5]) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(popcount_u64(0), 0);
        assert_eq!(popcount_u64(1), 1);
        assert_eq!(popcount_u64(0b1011), 3);
        assert_eq!(popcount_u64(u64::MAX), 64);
        assert_eq!(popcount_u64(1 << 63), 1);
    }

    #[test]
    fn u128_sums_the_halves() {
        assert_eq!(popcount_u128(0), 0);
        assert_eq!(popcount_u128(1), 1);
        assert_eq!(popcount_u128(u128::MAX), 128);
        assert_eq!(popcount_u128(1 << 127), 1);
        assert_eq!(
            popcount_u128((0b1011u128 << 64) | 0b11),
            5
        );
    }

    #[test]
    fn bit_hack_matches_count_ones() {
        let samples = [
            0u64,
            1,
            2,
            3,
            255,
            256,
            0xDEAD_BEEF,
            0x5555_5555_5555_5555,
            0xAAAA_AAAA_AAAA_AAAA,
            u64::MAX,
        ];
        for value in samples {
            assert_eq!(popcount_u64_bit_hack(value), popcount_u64(value), "{value:#x}");
        }
        for shift in 0..64 {
            let value = 1u64 << shift;
            assert_eq!(popcount_u64_bit_hack(value), 1, "{shift}");
        }
    }
}
