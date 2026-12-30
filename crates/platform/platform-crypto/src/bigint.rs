//! Arbitrary-precision signed integers, a port of `fc::bigint`.
//!
//! The C++ wraps OpenSSL's `BIGNUM`. This port keeps sign and magnitude
//! explicitly: `negative` plus little-endian 32-bit limbs, normalized so the
//! top limb is never zero and zero is never negative.
//!
//! Semantics follow OpenSSL where BitShares observes them:
//! - division truncates toward zero (like C++ `/`),
//! - the remainder has the dividend's sign (like C++ `%`),
//! - byte conversion is the magnitude, big-endian, with no leading zeros
//!   (the C++ `BN_bn2bin` ignores the sign),
//! - shifts act on the magnitude and keep the sign.

use std::cmp::Ordering;

/// A signed arbitrary-precision integer.
#[derive(Clone, Debug, Default)]
pub struct BigInt {
    negative: bool,
    limbs: Vec<u32>,
}

impl BigInt {
    pub fn zero() -> Self {
        Self::default()
    }

    pub fn from_u64(value: u64) -> Self {
        let mut limbs = Vec::new();
        if value != 0 {
            limbs.push(value as u32);
            let high = (value >> 32) as u32;
            if high != 0 {
                limbs.push(high);
            }
        }
        Self {
            negative: false,
            limbs,
        }
    }

    /// A signed value, unlike the C++ `bigint(uint64_t)` constructor, which
    /// reads a negative `i64` modulo 2^64. This is the convenient form for
    /// tests and for callers that already have a signed number.
    pub fn from_i64(value: i64) -> Self {
        if value < 0 {
            let magnitude = (value as u64).wrapping_neg();
            Self::from_parts(true, Self::from_u64(magnitude).limbs)
        } else {
            Self::from_u64(value as u64)
        }
    }

    /// Like `bigint(const char*, uint32_t)`: big-endian unsigned bytes.
    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        let mut start = 0;
        while start < bytes.len() && bytes[start] == 0 {
            start += 1;
        }
        let significant = &bytes[start..];
        let mut limbs = Vec::new();
        let mut end = significant.len();
        while end > 0 {
            let begin = end.saturating_sub(4);
            let mut word = 0u32;
            for &byte in &significant[begin..end] {
                word = (word << 8) | byte as u32;
            }
            limbs.push(word);
            end = begin;
        }
        let mut out = Self {
            negative: false,
            limbs,
        };
        out.normalize();
        out
    }

    /// Like `operator std::vector<char>()`: magnitude, big-endian, minimal.
    pub fn to_bytes_be(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = self.limbs.len();
        let mut started = false;
        while i > 0 {
            i -= 1;
            let word = self.limbs[i];
            let bytes = word.to_be_bytes();
            let mut skip = 0;
            if !started {
                while skip < 4 && bytes[skip] == 0 {
                    skip += 1;
                }
                if skip < 4 {
                    started = true;
                }
            }
            out.extend_from_slice(&bytes[skip..]);
        }
        out
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Like `operator bool()`: true when nonzero.
    pub fn is_nonzero(&self) -> bool {
        !self.is_zero()
    }

    /// Like `log2()`: the bit length (`BN_num_bits`), zero for zero.
    pub fn bit_len(&self) -> u32 {
        match self.limbs.last() {
            None => 0,
            Some(&top) => {
                (self.limbs.len() as u32 - 1) * 32 + (32 - top.leading_zeros())
            }
        }
    }

    /// Like `to_int64()`: panics unless the magnitude fits in 63 bits.
    pub fn to_i64(&self) -> i64 {
        assert!(self.bit_len() <= 63, "bigint does not fit in int64");
        let mut magnitude = 0u64;
        let mut i = self.limbs.len();
        while i > 0 {
            i -= 1;
            magnitude = (magnitude << 32) | self.limbs[i] as u64;
        }
        if self.negative {
            -(magnitude as i64)
        } else {
            magnitude as i64
        }
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.negative = false;
        }
    }

    fn from_parts(negative: bool, limbs: Vec<u32>) -> Self {
        let mut out = Self { negative, limbs };
        out.normalize();
        out
    }

    pub fn neg(&self) -> Self {
        let mut out = self.clone();
        if !out.is_zero() {
            out.negative = !out.negative;
        }
        out
    }

    fn cmp_magnitude(&self, other: &Self) -> Ordering {
        if self.limbs.len() != other.limbs.len() {
            return self.limbs.len().cmp(&other.limbs.len());
        }
        let mut i = self.limbs.len();
        while i > 0 {
            i -= 1;
            if self.limbs[i] != other.limbs[i] {
                return self.limbs[i].cmp(&other.limbs[i]);
            }
        }
        Ordering::Equal
    }

    fn add_magnitude(&self, other: &Self) -> Vec<u32> {
        let n = std::cmp::max(self.limbs.len(), other.limbs.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        let mut i = 0;
        while i < n {
            let a = if i < self.limbs.len() { self.limbs[i] } else { 0 } as u64;
            let b = if i < other.limbs.len() { other.limbs[i] } else { 0 } as u64;
            let sum = a + b + carry;
            out.push(sum as u32);
            carry = sum >> 32;
            i += 1;
        }
        if carry != 0 {
            out.push(carry as u32);
        }
        out
    }

    /// Requires `self >= other` in magnitude.
    fn sub_magnitude(&self, other: &Self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        let mut i = 0;
        while i < self.limbs.len() {
            let a = self.limbs[i] as i64;
            let b = if i < other.limbs.len() { other.limbs[i] } else { 0 } as i64;
            let mut diff = a - b - borrow;
            if diff < 0 {
                diff += 1 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(diff as u32);
            i += 1;
        }
        out
    }

    pub fn add(&self, other: &Self) -> Self {
        if self.negative == other.negative {
            Self::from_parts(self.negative, self.add_magnitude(other))
        } else {
            match self.cmp_magnitude(other) {
                Ordering::Less => Self::from_parts(other.negative, other.sub_magnitude(self)),
                Ordering::Greater => Self::from_parts(self.negative, self.sub_magnitude(other)),
                Ordering::Equal => Self::zero(),
            }
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        self.add(&other.neg())
    }

    pub fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u32; self.limbs.len() + other.limbs.len()];
        let mut i = 0;
        while i < self.limbs.len() {
            let mut carry = 0u64;
            let mut j = 0;
            while j < other.limbs.len() {
                let cur = out[i + j] as u64
                    + (self.limbs[i] as u64) * (other.limbs[j] as u64)
                    + carry;
                out[i + j] = cur as u32;
                carry = cur >> 32;
                j += 1;
            }
            let mut k = i + other.limbs.len();
            while carry != 0 {
                let cur = out[k] as u64 + carry;
                out[k] = cur as u32;
                carry = cur >> 32;
                k += 1;
            }
            i += 1;
        }
        Self::from_parts(self.negative != other.negative, out)
    }

    fn bit(&self, index: u32) -> bool {
        let limb = (index / 32) as usize;
        if limb >= self.limbs.len() {
            return false;
        }
        (self.limbs[limb] >> (index % 32)) & 1 == 1
    }

    fn set_bit(limbs: &mut [u32], index: u32) {
        limbs[(index / 32) as usize] |= 1 << (index % 32);
    }

    fn shl_one(limbs: &mut Vec<u32>) {
        let mut carry = 0u32;
        for limb in limbs.iter_mut() {
            let next = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            limbs.push(carry);
        }
    }

    fn divmod_magnitude(&self, other: &Self) -> (Vec<u32>, Vec<u32>) {
        assert!(!other.is_zero(), "bigint division by zero");
        if self.cmp_magnitude(other) == Ordering::Less {
            return (Vec::new(), self.limbs.clone());
        }
        let mut quotient = vec![0u32; self.limbs.len()];
        let mut remainder: Vec<u32> = Vec::new();
        let mut bit = self.bit_len();
        while bit > 0 {
            bit -= 1;
            Self::shl_one(&mut remainder);
            if self.bit(bit) {
                if remainder.is_empty() {
                    remainder.push(1);
                } else {
                    remainder[0] |= 1;
                }
            }
            let mut rem = Self::from_parts(false, remainder.clone());
            if rem.cmp_magnitude(other) != Ordering::Less {
                let diff = rem.sub_magnitude(other);
                remainder = diff;
                Self::set_bit(&mut quotient, bit);
            }
            // Drop the temporary's borrow of the normalized value.
            rem = BigInt::zero();
            let _ = rem;
        }
        let mut rem = Self::from_parts(false, remainder);
        rem.normalize();
        (quotient, rem.limbs)
    }

    /// Truncating division and remainder, like C++ `/` and `%`.
    pub fn div_rem(&self, other: &Self) -> (Self, Self) {
        let (q, r) = self.divmod_magnitude(other);
        (
            Self::from_parts(self.negative != other.negative, q),
            Self::from_parts(self.negative, r),
        )
    }

    pub fn div(&self, other: &Self) -> Self {
        self.div_rem(other).0
    }

    pub fn rem(&self, other: &Self) -> Self {
        self.div_rem(other).1
    }

    pub fn shl(&self, bits: u32) -> Self {
        if self.is_zero() {
            return Self::zero();
        }
        let words = (bits / 32) as usize;
        let rest = bits % 32;
        let mut limbs = vec![0u32; words];
        if rest == 0 {
            limbs.extend_from_slice(&self.limbs);
        } else {
            let mut carry = 0u32;
            for &limb in &self.limbs {
                limbs.push((limb << rest) | carry);
                carry = limb >> (32 - rest);
            }
            if carry != 0 {
                limbs.push(carry);
            }
        }
        Self::from_parts(self.negative, limbs)
    }

    pub fn shr(&self, bits: u32) -> Self {
        let words = (bits / 32) as usize;
        if words >= self.limbs.len() {
            return Self::zero();
        }
        let rest = bits % 32;
        let source = &self.limbs[words..];
        let mut limbs = Vec::with_capacity(source.len());
        if rest == 0 {
            limbs.extend_from_slice(source);
        } else {
            let mut carry = 0u32;
            let mut i = source.len();
            while i > 0 {
                i -= 1;
                let limb = source[i];
                limbs.push((limb >> rest) | carry);
                carry = limb << (32 - rest);
            }
            limbs.reverse();
        }
        Self::from_parts(self.negative, limbs)
    }

    /// Exponentiation by squaring. The exponent must be nonnegative.
    pub fn exp(&self, exponent: &Self) -> Self {
        assert!(!exponent.negative, "bigint exponent must be nonnegative");
        let mut result = Self::from_u64(1);
        let mut base = self.clone();
        let mut bit = 0;
        let bits = exponent.bit_len();
        while bit < bits {
            if exponent.bit(bit) {
                result = result.mul(&base);
            }
            base = base.mul(&base);
            bit += 1;
        }
        result
    }

    pub fn increment(&mut self) {
        *self = self.add(&Self::from_u64(1));
    }

    pub fn decrement(&mut self) {
        *self = self.sub(&Self::from_u64(1));
    }

    /// Decimal text, as `BN_bn2dec` prints it (with a leading `-`).
    pub fn to_decimal(&self) -> String {
        if self.is_zero() {
            return "0".to_string();
        }
        let mut magnitude = self.limbs.clone();
        let mut digits = Vec::new();
        while !magnitude.is_empty() {
            let mut rem = 0u64;
            let mut i = magnitude.len();
            while i > 0 {
                i -= 1;
                let cur = (rem << 32) | magnitude[i] as u64;
                magnitude[i] = (cur / 10) as u32;
                rem = cur % 10;
            }
            digits.push(b'0' + rem as u8);
            while magnitude.last() == Some(&0) {
                magnitude.pop();
            }
        }
        if self.negative {
            digits.push(b'-');
        }
        digits.reverse();
        String::from_utf8(digits).expect("decimal digits are ASCII")
    }

    /// Parse decimal text, with an optional sign. Not in the C++ API, but the
    /// inverse of `to_decimal` and useful for tests and configuration.
    pub fn parse_decimal(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return None;
        }
        let mut i = 0;
        let mut negative = false;
        if bytes[0] == b'-' || bytes[0] == b'+' {
            negative = bytes[0] == b'-';
            i = 1;
            if bytes.len() == 1 {
                return None;
            }
        }
        let mut out = Self::zero();
        while i < bytes.len() {
            if !bytes[i].is_ascii_digit() {
                return None;
            }
            out = out.mul(&Self::from_u64(10)).add(&Self::from_u64((bytes[i] - b'0') as u64));
            i += 1;
        }
        if negative {
            out = out.neg();
        }
        Some(out)
    }
}

impl PartialEq for BigInt {
    fn eq(&self, other: &Self) -> bool {
        self.negative == other.negative && self.limbs == other.limbs
    }
}

impl Eq for BigInt {}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => self.cmp_magnitude(other),
            (true, true) => other.cmp_magnitude(self),
        }
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::ops::Add for &BigInt {
    type Output = BigInt;
    fn add(self, other: &BigInt) -> BigInt {
        BigInt::add(self, other)
    }
}

impl std::ops::Sub for &BigInt {
    type Output = BigInt;
    fn sub(self, other: &BigInt) -> BigInt {
        BigInt::sub(self, other)
    }
}

impl std::ops::Mul for &BigInt {
    type Output = BigInt;
    fn mul(self, other: &BigInt) -> BigInt {
        BigInt::mul(self, other)
    }
}

impl std::ops::Div for &BigInt {
    type Output = BigInt;
    fn div(self, other: &BigInt) -> BigInt {
        BigInt::div(self, other)
    }
}

impl std::ops::Rem for &BigInt {
    type Output = BigInt;
    fn rem(self, other: &BigInt) -> BigInt {
        BigInt::rem(self, other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small(value: i64) -> BigInt {
        BigInt::from_i64(value)
    }

    #[test]
    fn matches_i64_for_small_values() {
        let values = [
            0i64, 1, -1, 2, -2, 7, -7, 12345, -12345, 1 << 30, -(1 << 30), 999_999_999,
        ];
        for &a in &values {
            for &b in &values {
                let (x, y) = (small(a), small(b));
                assert_eq!((&x + &y).to_i64(), a + b, "{a} + {b}");
                assert_eq!((&x - &y).to_i64(), a - b, "{a} - {b}");
                assert_eq!((&x * &y).to_i64(), a * b, "{a} * {b}");
                assert_eq!(x.cmp(&y), a.cmp(&b), "cmp {a} {b}");
                if b != 0 {
                    assert_eq!((&x / &y).to_i64(), a / b, "{a} / {b}");
                    assert_eq!((&x % &y).to_i64(), a % b, "{a} % {b}");
                }
            }
        }
    }

    #[test]
    fn bytes_round_trip() {
        let values: &[&[u8]] = &[
            &[],
            &[0],
            &[0, 0, 1],
            &[1],
            &[0xff],
            &[1, 2, 3, 4, 5],
            &[0x80, 0, 0, 0, 0],
        ];
        for &bytes in values {
            let value = BigInt::from_bytes_be(bytes);
            let mut expect = bytes.to_vec();
            while expect.first() == Some(&0) {
                expect.remove(0);
            }
            assert_eq!(value.to_bytes_be(), expect);
        }
    }

    #[test]
    fn shifts() {
        let one = BigInt::from_u64(1);
        assert_eq!(one.shl(0).to_decimal(), "1");
        assert_eq!(one.shl(32).to_decimal(), "4294967296");
        assert_eq!(one.shl(64).to_decimal(), "18446744073709551616");
        assert_eq!(one.shl(100).shr(100), one);
        assert_eq!(small(-5).shl(3).to_i64(), -40);
        assert_eq!(small(-40).shr(3).to_i64(), -5);
        assert_eq!(one.shl(100).shr(200), BigInt::zero());
    }

    #[test]
    fn factorial_and_powers() {
        let mut factorial = BigInt::from_u64(1);
        let mut n = 1u64;
        while n <= 100 {
            factorial = factorial.mul(&BigInt::from_u64(n));
            n += 1;
        }
        assert_eq!(
            factorial.to_decimal(),
            "93326215443944152681699238856266700490715968264381621468592963895217599993229915608941463976156518286253697920827223758251185210916864000000000000000000000000"
        );

        let two = BigInt::from_u64(2);
        let pow = two.exp(&BigInt::from_u64(256));
        assert_eq!(
            pow.to_decimal(),
            "115792089237316195423570985008687907853269984665640564039457584007913129639936"
        );

        let three = BigInt::from_u64(3);
        assert_eq!(
            three.exp(&BigInt::from_u64(100)).to_decimal(),
            "515377520732011331036461129765621272702107522001"
        );
    }

    #[test]
    fn division_identity() {
        let a = BigInt::parse_decimal("123456789012345678901234567890123456789").unwrap();
        let b = BigInt::parse_decimal("9876543210987654321").unwrap();
        let (q, r) = a.div_rem(&b);
        assert_eq!(&(&q * &b) + &r, a);
        assert!(r.cmp(&b) == Ordering::Less);
        assert!(!r.is_negative());
    }

    #[test]
    fn negative_division_matches_cpp() {
        // C++ truncates toward zero and the remainder takes the dividend's sign.
        assert_eq!(small(-7).div(&small(2)).to_i64(), -3);
        assert_eq!(small(-7).rem(&small(2)).to_i64(), -1);
        assert_eq!(small(7).div(&small(-2)).to_i64(), -3);
        assert_eq!(small(7).rem(&small(-2)).to_i64(), 1);
    }

    #[test]
    fn decimal_round_trip() {
        for text in [
            "0",
            "1",
            "-1",
            "123456789012345678901234567890",
            "-999999999999999999999999999999999999999999999",
        ] {
            assert_eq!(BigInt::parse_decimal(text).unwrap().to_decimal(), text);
        }
        assert_eq!(BigInt::parse_decimal("12a"), None);
        assert_eq!(BigInt::parse_decimal("-"), None);
        assert_eq!(BigInt::parse_decimal(""), None);
    }

    #[test]
    fn bit_length() {
        assert_eq!(BigInt::zero().bit_len(), 0);
        assert_eq!(BigInt::from_u64(1).bit_len(), 1);
        assert_eq!(BigInt::from_u64(255).bit_len(), 8);
        assert_eq!(BigInt::from_u64(256).bit_len(), 9);
        assert_eq!(small(-256).bit_len(), 9);
    }
}
