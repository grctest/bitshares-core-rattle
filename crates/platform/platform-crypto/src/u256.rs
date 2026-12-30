//! Fixed-width 256-bit unsigned arithmetic on four little-endian `u64` limbs.
//!
//! This is the arithmetic layer under [`super::secp256k1`]. Every operation
//! takes and returns plain `[u64; 4]` arrays, so there is no hidden state and
//! the same code serves both field elements (mod `p`) and scalars (mod `n`).
//!
//! Reduction exploits `m = 2^256 - delta`: for a 512-bit product
//! `hi * 2^256 + lo`, `2^256 ≡ delta (mod m)`, so `hi * delta + lo` is
//! congruent and much shorter. Folding repeats until the value fits in 256
//! bits; the caller then subtracts the modulus at most once.

/// The 256-bit zero.
pub const ZERO: [u64; 4] = [0, 0, 0, 0];
/// The 256-bit one.
pub const ONE: [u64; 4] = [1, 0, 0, 0];

/// A 256-bit value from a `u64`.
pub fn from_u64(value: u64) -> [u64; 4] {
    [value, 0, 0, 0]
}

/// True when all limbs are zero.
pub fn is_zero(a: &[u64; 4]) -> bool {
    (a[0] | a[1] | a[2] | a[3]) == 0
}

/// True when the two values are equal.
pub fn eq(a: &[u64; 4], b: &[u64; 4]) -> bool {
    a[0] == b[0] && a[1] == b[1] && a[2] == b[2] && a[3] == b[3]
}

/// Compare `a` with `b`: -1 when less, 0 when equal, 1 when greater.
pub fn cmp(a: &[u64; 4], b: &[u64; 4]) -> i32 {
    let mut i = 4;
    while i > 0 {
        i -= 1;
        if a[i] < b[i] {
            return -1;
        }
        if a[i] > b[i] {
            return 1;
        }
    }
    0
}

/// True when `a < b`.
pub fn lt(a: &[u64; 4], b: &[u64; 4]) -> bool {
    cmp(a, b) < 0
}

/// Addition; the second result is the carry out of bit 255.
pub fn add(a: &[u64; 4], b: &[u64; 4]) -> ([u64; 4], u64) {
    let mut out = ZERO;
    let mut carry = 0u128;
    let mut i = 0;
    while i < 4 {
        let sum = a[i] as u128 + b[i] as u128 + carry;
        out[i] = sum as u64;
        carry = sum >> 64;
        i += 1;
    }
    (out, carry as u64)
}

/// Subtraction; the second result is the borrow out of bit 255.
pub fn sub(a: &[u64; 4], b: &[u64; 4]) -> ([u64; 4], u64) {
    let mut out = ZERO;
    let mut borrow = 0i128;
    let mut i = 0;
    while i < 4 {
        let diff = a[i] as i128 - b[i] as i128 - borrow;
        if diff < 0 {
            out[i] = (diff + (1i128 << 64)) as u64;
            borrow = 1;
        } else {
            out[i] = diff as u64;
            borrow = 0;
        }
        i += 1;
    }
    (out, borrow as u64)
}

/// The full 512-bit product.
pub fn mul_wide(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut out = [0u64; 8];
    let mut i = 0;
    while i < 4 {
        let mut carry = 0u128;
        let mut j = 0;
        while j < 4 {
            let cur = out[i + j] as u128 + (a[i] as u128) * (b[j] as u128) + carry;
            out[i + j] = cur as u64;
            carry = cur >> 64;
            j += 1;
        }
        out[i + 4] = carry as u64;
        i += 1;
    }
    out
}

/// Reduce a 512-bit value modulo `m = 2^256 - delta`, leaving it below 2^256.
///
/// The caller still has to subtract `m` while the result is at least `m`.
pub fn fold_reduce(x: &[u64; 8], delta: &[u64; 4]) -> [u64; 4] {
    let mut cur = *x;
    while cur[4] != 0 || cur[5] != 0 || cur[6] != 0 || cur[7] != 0 {
        let hi = [cur[4], cur[5], cur[6], cur[7]];
        let product = mul_wide(&hi, delta);
        let mut next = [0u64; 8];
        let mut carry = 0u128;
        let mut i = 0;
        while i < 8 {
            let low = if i < 4 { cur[i] as u128 } else { 0 };
            let cur_sum = product[i] as u128 + low + carry;
            next[i] = cur_sum as u64;
            carry = cur_sum >> 64;
            i += 1;
        }
        cur = next;
    }
    [cur[0], cur[1], cur[2], cur[3]]
}

/// Bit `index` (0 is the least significant), false past 255.
pub fn bit(a: &[u64; 4], index: u32) -> bool {
    if index >= 256 {
        return false;
    }
    (a[(index / 64) as usize] >> (index % 64)) & 1 == 1
}

/// The number of significant bits; zero for zero.
pub fn bit_len(a: &[u64; 4]) -> u32 {
    let mut i = 4;
    while i > 0 {
        i -= 1;
        if a[i] != 0 {
            return (i as u32) * 64 + (64 - a[i].leading_zeros());
        }
    }
    0
}

/// Shift right by `bits`, filling with zeros.
pub fn shr(a: &[u64; 4], bits: u32) -> [u64; 4] {
    if bits >= 256 {
        return ZERO;
    }
    let words = (bits / 64) as usize;
    let rest = bits % 64;
    let mut out = ZERO;
    let mut i = words;
    while i < 4 {
        let mut value = a[i] >> rest;
        if rest != 0 && i + 1 < 4 {
            value |= a[i + 1] << (64 - rest);
        }
        out[i - words] = value;
        i += 1;
    }
    out
}

/// From big-endian bytes, right-aligned: at most 32 bytes are read.
pub fn from_be_slice(bytes: &[u8]) -> [u64; 4] {
    let mut out = ZERO;
    let len = bytes.len();
    let mut i = 0;
    while i < len && i < 32 {
        let byte = bytes[len - 1 - i];
        out[i / 8] |= (byte as u64) << ((i % 8) * 8);
        i += 1;
    }
    out
}

/// From 32 big-endian bytes.
pub fn from_be_bytes(bytes: &[u8; 32]) -> [u64; 4] {
    from_be_slice(bytes)
}

/// To 32 big-endian bytes.
pub fn to_be_bytes(a: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut limb = 0;
    while limb < 4 {
        let bytes = a[limb].to_be_bytes();
        let mut byte = 0;
        while byte < 8 {
            out[32 - (limb + 1) * 8 + byte] = bytes[byte];
            byte += 1;
        }
        limb += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_sub_round_trip() {
        let a = [0xffffffffffffffff, 5, 0, 0x8000000000000000];
        let b = [1, 3, 7, 0x7000000000000000];
        let (sum, carry) = add(&a, &b);
        assert_eq!(carry, 0);
        let (diff, borrow) = sub(&sum, &b);
        assert_eq!(borrow, 0);
        assert_eq!(diff, a);

        // The carry and borrow out of bit 255 wrap.
        let (wrapped, carry) = add(&[u64::MAX; 4], &[1, 0, 0, 0]);
        assert_eq!(carry, 1);
        assert_eq!(wrapped, ZERO);
        let (wrapped, borrow) = sub(&ZERO, &[1, 0, 0, 0]);
        assert_eq!(borrow, 1);
        assert_eq!(wrapped, [u64::MAX; 4]);
    }

    #[test]
    fn wide_product_matches_small_values() {
        let a = from_u64(0x123456789);
        let b = from_u64(0xfedcba987);
        let product = mul_wide(&a, &b);
        let expect = (0x123456789u128) * (0xfedcba987u128);
        assert_eq!(product[0], expect as u64);
        assert_eq!(product[1], (expect >> 64) as u64);
        assert_eq!(product[2], 0);
        assert_eq!(product[7], 0);
    }

    /// Long division of a 512-bit value by a 256-bit modulus, bit by bit.
    fn slow_remainder(product: &[u64; 8], m: &[u64; 4]) -> [u64; 4] {
        let mut remainder = ZERO;
        let mut bit_index = 512;
        while bit_index > 0 {
            bit_index -= 1;
            let next_bit = (product[(bit_index / 64) as usize] >> (bit_index % 64)) & 1;
            let mut next = ZERO;
            let mut carry = next_bit as u128;
            let mut i = 0;
            while i < 4 {
                let value = ((remainder[i] as u128) << 1) | carry;
                next[i] = value as u64;
                carry = value >> 64;
                i += 1;
            }
            remainder = next;
            if carry != 0 || cmp(&remainder, m) >= 0 {
                remainder = sub(&remainder, m).0;
            }
        }
        remainder
    }

    #[test]
    fn fold_reduce_matches_slow_reduction() {
        // m = 2^256 - 2^32 - 977, the secp256k1 field prime.
        let delta = [0x1000003d1u64, 0, 0, 0];
        let m = [
            0xfffffffefffffc2f,
            0xffffffffffffffff,
            0xffffffffffffffff,
            0xffffffffffffffff,
        ];
        let mut seed = 0x0123_4567_89ab_cdefu64;
        let mut round = 0;
        while round < 200 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = [seed, seed.rotate_left(17), seed.rotate_left(33), seed.rotate_left(49)];
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let b = [seed, seed.rotate_left(11), seed.rotate_left(29), seed.rotate_left(43)];
            let product = mul_wide(&a, &b);
            let mut reduced = fold_reduce(&product, &delta);
            while cmp(&reduced, &m) >= 0 {
                reduced = sub(&reduced, &m).0;
            }
            assert_eq!(reduced, slow_remainder(&product, &m), "round {round}");
            round += 1;
        }
    }

    #[test]
    fn bytes_round_trip() {
        let a = [1, 2, 3, 0xffffffffffffffff];
        let bytes = to_be_bytes(&a);
        assert_eq!(bytes[31], 1);
        assert_eq!(bytes[0], 0xff);
        assert_eq!(from_be_bytes(&bytes), a);
    }

    #[test]
    fn bit_helpers() {
        let a = [0, 1, 0, 0x8000000000000000];
        assert_eq!(bit_len(&a), 256);
        assert!(bit(&a, 64));
        assert!(bit(&a, 255));
        assert!(!bit(&a, 63));
        assert_eq!(shr(&a, 64), [1, 0, 0x8000000000000000, 0]);
        assert_eq!(shr(&from_u64(8), 2), from_u64(2));
        assert_eq!(bit_len(&ZERO), 0);
    }
}
