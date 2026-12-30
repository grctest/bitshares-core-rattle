//! secp256k1 curve arithmetic and ECDSA, in pure Rust.
//!
//! This replaces the OpenSSL/libsecp256k1 FFI bridge of
//! `fc/src/crypto/elliptic_secp256k1.cpp` (trust-ledger entry TL-0001).
//!
//! - Field elements are integers modulo `p = 2^256 - 2^32 - 977`, and
//!   scalars are integers modulo the group order `n`. Both use four `u64`
//!   limbs and the folding reduction of [`super::u256`].
//! - Points are kept in Jacobian coordinates `(X, Y, Z)` for arithmetic and
//!   converted to affine with one inversion. `Z = 0` is the point at
//!   infinity.
//! - Signing is deterministic per RFC 6979 (HMAC-SHA-256 over the secret and
//!   the message), with low-`S` normalization like libsecp256k1.
//! - A compact signature is `header || r || s` with the recovery id in the
//!   header, as in `fc::ecc::compact_signature`.
//!
//! All operations are variable-time; this code is portable, not hardened
//! against timing side channels.

use super::hmac::hmac_sha256;
use super::u256;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// The field prime `p = 2^256 - 2^32 - 977`, little-endian limbs.
pub const FIELD_PRIME: [u64; 4] = [
    0xfffffffefffffc2f,
    0xffffffffffffffff,
    0xffffffffffffffff,
    0xffffffffffffffff,
];

/// `2^256 - p`.
const FIELD_DELTA: [u64; 4] = [0x1000003d1, 0, 0, 0];

/// The group order `n`, little-endian limbs.
pub const CURVE_ORDER: [u64; 4] = [
    0xbfd25e8cd0364141,
    0xbaaedce6af48a03b,
    0xfffffffffffffffe,
    0xffffffffffffffff,
];

/// `2^256 - n`.
const ORDER_DELTA: [u64; 4] = [
    0x402da1732fc9bebf,
    0x4551231950b75fc4,
    0x1,
    0,
];

/// The generator's x coordinate.
pub const GENERATOR_X: [u64; 4] = [
    0x59f2815b16f81798,
    0x029bfcdb2dce28d9,
    0x55a06295ce870b07,
    0x79be667ef9dcbbac,
];

/// The generator's y coordinate.
pub const GENERATOR_Y: [u64; 4] = [
    0x9c47d08ffb10d4b8,
    0xfd17b448a6855419,
    0x5da4fbfc0e1108a8,
    0x483ada7726a3c465,
];

// ---------------------------------------------------------------------------
// Modular arithmetic
// ---------------------------------------------------------------------------

/// Arithmetic modulo `m = 2^256 - delta` for a fixed odd modulus.
#[derive(Clone, Copy)]
pub struct Modulus {
    m: [u64; 4],
    delta: [u64; 4],
}

impl Modulus {
    /// The modulus itself.
    pub fn value(&self) -> [u64; 4] {
        self.m
    }

    /// Reduce a 256-bit value into `[0, m)`.
    pub fn normalize(&self, a: &[u64; 4]) -> [u64; 4] {
        let mut out = *a;
        while !u256::lt(&out, &self.m) {
            out = u256::sub(&out, &self.m).0;
        }
        out
    }

    /// Reduce a 512-bit value into `[0, m)`.
    pub fn reduce(&self, x: &[u64; 8]) -> [u64; 4] {
        self.normalize(&u256::fold_reduce(x, &self.delta))
    }

    /// `a + b` modulo `m`; both inputs must be reduced.
    pub fn add(&self, a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
        let (sum, carry) = u256::add(a, b);
        if carry != 0 || !u256::lt(&sum, &self.m) {
            u256::sub(&sum, &self.m).0
        } else {
            sum
        }
    }

    /// `a - b` modulo `m`; both inputs must be reduced.
    pub fn sub(&self, a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
        let (diff, borrow) = u256::sub(a, b);
        if borrow != 0 {
            u256::add(&diff, &self.m).0
        } else {
            diff
        }
    }

    /// `a * b` modulo `m`.
    pub fn mul(&self, a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
        self.reduce(&u256::mul_wide(a, b))
    }

    /// `a * a` modulo `m`.
    pub fn square(&self, a: &[u64; 4]) -> [u64; 4] {
        self.mul(a, a)
    }

    /// `-a` modulo `m`.
    pub fn neg(&self, a: &[u64; 4]) -> [u64; 4] {
        if u256::is_zero(a) {
            u256::ZERO
        } else {
            u256::sub(&self.m, a).0
        }
    }

    /// `base^exponent` modulo `m` by square-and-multiply.
    pub fn pow(&self, base: &[u64; 4], exponent: &[u64; 4]) -> [u64; 4] {
        let mut result = u256::ONE;
        let mut power = self.normalize(base);
        let bits = u256::bit_len(exponent);
        let mut i = 0;
        while i < bits {
            if u256::bit(exponent, i) {
                result = self.mul(&result, &power);
            }
            power = self.mul(&power, &power);
            i += 1;
        }
        result
    }

    /// The inverse by Fermat's little theorem, `a^(m-2)`; zero maps to zero.
    /// Both moduli used here are prime.
    pub fn inv(&self, a: &[u64; 4]) -> [u64; 4] {
        let exponent = u256::sub(&self.m, &u256::from_u64(2)).0;
        self.pow(a, &exponent)
    }
}

/// The secp256k1 field, modulo `p`.
pub const FIELD: Modulus = Modulus {
    m: FIELD_PRIME,
    delta: FIELD_DELTA,
};

/// The secp256k1 scalar field, modulo the group order `n`.
pub const ORDER: Modulus = Modulus {
    m: CURVE_ORDER,
    delta: ORDER_DELTA,
};

/// True when `a` is a scalar in `[1, n)`.
fn is_scalar(a: &[u64; 4]) -> bool {
    !u256::is_zero(a) && u256::lt(a, &CURVE_ORDER)
}

/// A scalar from 32 big-endian bytes, and whether the input was at least the
/// group order (in which case it has been reduced modulo `n`).
///
/// This is libsecp256k1's `secp256k1_scalar_set_b32` with its overflow flag.
pub fn scalar_from_b32(bytes: &[u8; 32]) -> ([u64; 4], bool) {
    let value = u256::from_be_bytes(bytes);
    if u256::lt(&value, &CURVE_ORDER) {
        (value, false)
    } else {
        (ORDER.normalize(&value), true)
    }
}

/// The 32 big-endian bytes of a scalar, `secp256k1_scalar_get_b32`.
pub fn scalar_to_b32(scalar: &[u64; 4]) -> [u8; 32] {
    u256::to_be_bytes(scalar)
}

/// The curve's `b`, from `y^2 = x^3 + 7`.
fn seven() -> [u64; 4] {
    u256::from_u64(7)
}

/// `x^3 + 7`, the right-hand side of the curve equation.
fn curve_rhs(x: &[u64; 4]) -> [u64; 4] {
    FIELD.add(&FIELD.mul(&FIELD.square(x), x), &seven())
}

/// A square root in the field, using `p = 3 (mod 4)`: `a^((p+1)/4)`.
///
/// The result is a root only when one exists; callers check by squaring.
fn field_sqrt(a: &[u64; 4]) -> [u64; 4] {
    let (plus_one, _) = u256::add(&FIELD_PRIME, &u256::from_u64(1));
    let exponent = u256::shr(&plus_one, 2);
    FIELD.pow(a, &exponent)
}

// ---------------------------------------------------------------------------
// Points
// ---------------------------------------------------------------------------

/// A point on the curve in affine coordinates, or the point at infinity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AffinePoint {
    pub x: [u64; 4],
    pub y: [u64; 4],
    pub infinity: bool,
}

impl AffinePoint {
    /// The identity of the group.
    pub fn infinity() -> Self {
        Self {
            x: u256::ZERO,
            y: u256::ZERO,
            infinity: true,
        }
    }

    /// True for the identity.
    pub fn is_infinity(&self) -> bool {
        self.infinity
    }

    /// True when the coordinates satisfy `y^2 = x^3 + 7`.
    pub fn on_curve(&self) -> bool {
        if self.infinity {
            return true;
        }
        if !u256::lt(&self.x, &FIELD_PRIME) || !u256::lt(&self.y, &FIELD_PRIME) {
            return false;
        }
        u256::eq(&FIELD.square(&self.y), &curve_rhs(&self.x))
    }

    /// The point with the given coordinates, if it is on the curve.
    pub fn from_coords(x: [u64; 4], y: [u64; 4]) -> Option<Self> {
        let point = Self {
            x,
            y,
            infinity: false,
        };
        if point.on_curve() { Some(point) } else { None }
    }

    /// Negation, `(x, -y)`; infinity stays infinity.
    pub fn negate(&self) -> Self {
        if self.infinity {
            *self
        } else {
            Self {
                x: self.x,
                y: FIELD.neg(&self.y),
                infinity: false,
            }
        }
    }

    /// Group addition through Jacobian coordinates.
    pub fn add(&self, other: &Self) -> Self {
        jacobian_add(&Jacobian::from_affine(self), &Jacobian::from_affine(other)).to_affine()
    }

    /// Group doubling through Jacobian coordinates.
    pub fn double(&self) -> Self {
        Jacobian::from_affine(self).double().to_affine()
    }

    /// `k * self` by double-and-add, most significant bit first.
    pub fn mul(&self, k: &[u64; 4]) -> Self {
        scalar_mul(k, self).to_affine()
    }
}

/// The generator `G`.
pub const GENERATOR: AffinePoint = AffinePoint {
    x: GENERATOR_X,
    y: GENERATOR_Y,
    infinity: false,
};

/// The 33-byte compressed encoding of a point, `02/03 || x`; `None` for the
/// identity, which has no encoding.
pub fn serialize_compressed(point: &AffinePoint) -> Option<[u8; 33]> {
    if point.infinity {
        return None;
    }
    let mut out = [0u8; 33];
    out[0] = if point.y[0] & 1 == 1 { 3 } else { 2 };
    out[1..].copy_from_slice(&u256::to_be_bytes(&point.x));
    Some(out)
}

/// A point in Jacobian coordinates: `(X / Z^2, Y / Z^3)`, or infinity when
/// `Z = 0`.
#[derive(Clone, Copy)]
struct Jacobian {
    x: [u64; 4],
    y: [u64; 4],
    z: [u64; 4],
}

impl Jacobian {
    fn infinity() -> Self {
        Self {
            x: u256::ONE,
            y: u256::ONE,
            z: u256::ZERO,
        }
    }

    fn is_infinity(&self) -> bool {
        u256::is_zero(&self.z)
    }

    fn from_affine(point: &AffinePoint) -> Self {
        if point.infinity {
            Self::infinity()
        } else {
            Self {
                x: point.x,
                y: point.y,
                z: u256::ONE,
            }
        }
    }

    /// Doubling on `y^2 = x^3 + 7` (`a = 0`).
    fn double(&self) -> Self {
        if self.is_infinity() || u256::is_zero(&self.y) {
            return Self::infinity();
        }
        let a = FIELD.square(&self.x);
        let b = FIELD.square(&self.y);
        let c = FIELD.square(&b);
        let x_plus_b = FIELD.add(&self.x, &b);
        let d = FIELD.mul(
            &u256::from_u64(2),
            &FIELD.sub(&FIELD.sub(&FIELD.square(&x_plus_b), &a), &c),
        );
        let e = FIELD.mul(&u256::from_u64(3), &a);
        let f = FIELD.square(&e);
        let x3 = FIELD.sub(&f, &FIELD.mul(&u256::from_u64(2), &d));
        let y3 = FIELD.sub(
            &FIELD.mul(&e, &FIELD.sub(&d, &x3)),
            &FIELD.mul(&u256::from_u64(8), &c),
        );
        let z3 = FIELD.mul(&FIELD.mul(&u256::from_u64(2), &self.y), &self.z);
        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    /// General addition, with the cases that collapse to doubling or
    /// infinity handled first.
    fn add(&self, other: &Self) -> Self {
        if self.is_infinity() {
            return *other;
        }
        if other.is_infinity() {
            return *self;
        }
        let z1z1 = FIELD.square(&self.z);
        let z2z2 = FIELD.square(&other.z);
        let u1 = FIELD.mul(&self.x, &z2z2);
        let u2 = FIELD.mul(&other.x, &z1z1);
        let s1 = FIELD.mul(&self.y, &FIELD.mul(&other.z, &z2z2));
        let s2 = FIELD.mul(&other.y, &FIELD.mul(&self.z, &z1z1));
        if u256::eq(&u1, &u2) {
            if u256::eq(&s1, &s2) {
                return self.double();
            }
            return Self::infinity();
        }
        let h = FIELD.sub(&u2, &u1);
        let i = FIELD.square(&FIELD.mul(&u256::from_u64(2), &h));
        let j = FIELD.mul(&h, &i);
        let r = FIELD.mul(&u256::from_u64(2), &FIELD.sub(&s2, &s1));
        let v = FIELD.mul(&u1, &i);
        let x3 = FIELD.sub(
            &FIELD.sub(&FIELD.square(&r), &j),
            &FIELD.mul(&u256::from_u64(2), &v),
        );
        let y3 = FIELD.sub(
            &FIELD.mul(&r, &FIELD.sub(&v, &x3)),
            &FIELD.mul(&u256::from_u64(2), &FIELD.mul(&s1, &j)),
        );
        let z_sum = FIELD.add(&self.z, &other.z);
        let z3 = FIELD.mul(
            &FIELD.sub(&FIELD.sub(&FIELD.square(&z_sum), &z1z1), &z2z2),
            &h,
        );
        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn to_affine(&self) -> AffinePoint {
        if self.is_infinity() {
            return AffinePoint::infinity();
        }
        let z_inv = FIELD.inv(&self.z);
        let z_inv2 = FIELD.square(&z_inv);
        let z_inv3 = FIELD.mul(&z_inv2, &z_inv);
        AffinePoint {
            x: FIELD.mul(&self.x, &z_inv2),
            y: FIELD.mul(&self.y, &z_inv3),
            infinity: false,
        }
    }
}

/// Add two Jacobian points.
fn jacobian_add(a: &Jacobian, b: &Jacobian) -> Jacobian {
    a.add(b)
}

/// `k * point` in Jacobian coordinates.
fn scalar_mul(k: &[u64; 4], point: &AffinePoint) -> Jacobian {
    let mut result = Jacobian::infinity();
    let base = Jacobian::from_affine(point);
    let bits = u256::bit_len(k);
    let mut i = bits;
    while i > 0 {
        i -= 1;
        result = result.double();
        if u256::bit(k, i) {
            result = result.add(&base);
        }
    }
    result
}

/// `k * G`.
fn scalar_mul_generator(k: &[u64; 4]) -> Jacobian {
    scalar_mul(k, &GENERATOR)
}

// ---------------------------------------------------------------------------
// Public keys
// ---------------------------------------------------------------------------

/// A secp256k1 public key: a non-identity point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PublicKey {
    point: AffinePoint,
}

impl PublicKey {
    /// Wrap a point, rejecting infinity and off-curve coordinates.
    pub fn from_point(point: AffinePoint) -> Option<Self> {
        if point.infinity || !point.on_curve() {
            return None;
        }
        Some(Self { point })
    }

    /// The underlying affine point.
    pub fn point(&self) -> AffinePoint {
        self.point
    }

    /// Parse a 33-byte compressed or 65-byte uncompressed key.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() == 33 {
            let mut compressed = [0u8; 33];
            compressed.copy_from_slice(bytes);
            Self::from_compressed(&compressed)
        } else if bytes.len() == 65 {
            let mut uncompressed = [0u8; 65];
            uncompressed.copy_from_slice(bytes);
            Self::from_uncompressed(&uncompressed)
        } else {
            None
        }
    }

    /// Parse a compressed key, `02/03 || x`.
    pub fn from_compressed(bytes: &[u8; 33]) -> Option<Self> {
        if bytes[0] != 2 && bytes[0] != 3 {
            return None;
        }
        let x = u256::from_be_slice(&bytes[1..]);
        if !u256::lt(&x, &FIELD_PRIME) {
            return None;
        }
        let rhs = curve_rhs(&x);
        let mut y = field_sqrt(&rhs);
        if !u256::eq(&FIELD.square(&y), &rhs) {
            return None;
        }
        let want_odd = bytes[0] == 3;
        if ((y[0] & 1) == 1) != want_odd {
            y = FIELD.neg(&y);
        }
        Self::from_point(AffinePoint {
            x,
            y,
            infinity: false,
        })
    }

    /// Parse an uncompressed key, `04 || x || y`.
    pub fn from_uncompressed(bytes: &[u8; 65]) -> Option<Self> {
        if bytes[0] != 4 {
            return None;
        }
        let x = u256::from_be_slice(&bytes[1..33]);
        let y = u256::from_be_slice(&bytes[33..]);
        Self::from_point(AffinePoint {
            x,
            y,
            infinity: false,
        })
    }

    /// Serialize to 33 bytes, `02/03 || x`.
    pub fn to_compressed(&self) -> [u8; 33] {
        let mut out = [0u8; 33];
        out[0] = if self.point.y[0] & 1 == 1 { 3 } else { 2 };
        let x = u256::to_be_bytes(&self.point.x);
        out[1..].copy_from_slice(&x);
        out
    }

    /// Serialize to 65 bytes, `04 || x || y`.
    pub fn to_uncompressed(&self) -> [u8; 65] {
        let mut out = [0u8; 65];
        out[0] = 4;
        let x = u256::to_be_bytes(&self.point.x);
        let y = u256::to_be_bytes(&self.point.y);
        out[1..33].copy_from_slice(&x);
        out[33..].copy_from_slice(&y);
        out
    }

    /// ECDSA verification against a 32-byte message hash.
    pub fn verify(&self, message: &[u8; 32], signature: &Signature) -> bool {
        if !is_scalar(&signature.r) || !is_scalar(&signature.s) {
            return false;
        }
        let z = ORDER.normalize(&u256::from_be_bytes(message));
        let w = ORDER.inv(&signature.s);
        let u1 = ORDER.mul(&z, &w);
        let u2 = ORDER.mul(&signature.r, &w);
        let sum = jacobian_add(&scalar_mul_generator(&u1), &scalar_mul(&u2, &self.point));
        let affine = sum.to_affine();
        if affine.infinity {
            return false;
        }
        u256::eq(&ORDER.normalize(&affine.x), &signature.r)
    }
}

// ---------------------------------------------------------------------------
// Secret keys and ECDSA
// ---------------------------------------------------------------------------

/// A secret scalar in `[1, n)`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SecretKey {
    scalar: [u64; 4],
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

impl SecretKey {
    /// From 32 big-endian bytes; rejects zero and values at least `n`.
    pub fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        let scalar = u256::from_be_bytes(bytes);
        if !is_scalar(&scalar) {
            return None;
        }
        Some(Self { scalar })
    }

    /// From four limbs; rejects zero and values at least `n`.
    pub fn from_limbs(scalar: [u64; 4]) -> Option<Self> {
        if !is_scalar(&scalar) {
            return None;
        }
        Some(Self { scalar })
    }

    /// The secret scalar's limbs.
    pub fn scalar(&self) -> [u64; 4] {
        self.scalar
    }

    /// The secret as 32 big-endian bytes.
    pub fn to_bytes(&self) -> [u8; 32] {
        u256::to_be_bytes(&self.scalar)
    }

    /// `secret * G`.
    pub fn public_key(&self) -> PublicKey {
        PublicKey {
            point: scalar_mul_generator(&self.scalar).to_affine(),
        }
    }

    /// Deterministic ECDSA (RFC 6979) with low-S normalization.
    pub fn sign(&self, message: &[u8; 32]) -> Signature {
        let mut attempt = 0u32;
        loop {
            if let Some((signature, _)) = self.sign_attempt(message, attempt) {
                return signature;
            }
            attempt += 1;
        }
    }

    /// Like [`SecretKey::sign`], but also returns the recovery id and the
    /// 65-byte compact form with `fc::ecc`'s header (`31 + recovery id`,
    /// which marks the key as compressed).
    pub fn sign_compact(&self, message: &[u8; 32]) -> CompactSignature {
        let mut attempt = 0u32;
        loop {
            if let Some((signature, recovery)) = self.sign_attempt(message, attempt) {
                return CompactSignature {
                    header: 31 + recovery,
                    r: signature.r,
                    s: signature.s,
                };
            }
            attempt += 1;
        }
    }

    /// `fc::ecc::private_key::sign_compact(require_canonical = true)`: retry
    /// until the DER-canonical predicate holds.
    ///
    /// The C++ starts its nonce counter at 1 (its nonce callback increments
    /// before the first call), so it visits the second RFC 6979 candidate
    /// first. This starts at 0, the RFC's first candidate.
    pub fn sign_canonical(&self, message: &[u8; 32]) -> CompactSignature {
        let mut attempt = 0u32;
        loop {
            if let Some((signature, recovery)) = self.sign_attempt(message, attempt) {
                let compact = CompactSignature {
                    header: 31 + recovery,
                    r: signature.r,
                    s: signature.s,
                };
                if compact.is_canonical() {
                    return compact;
                }
            }
            attempt += 1;
        }
    }

    /// One signing attempt with the given RFC 6979 retry counter.
    fn sign_attempt(&self, message: &[u8; 32], attempt: u32) -> Option<(Signature, u8)> {
        let k = u256::from_be_bytes(&rfc6979_nonce(&self.to_bytes(), message, attempt));
        if !is_scalar(&k) {
            return None;
        }
        let nonce_point = scalar_mul_generator(&k).to_affine();
        if nonce_point.infinity {
            return None;
        }
        let r = ORDER.normalize(&nonce_point.x);
        if u256::is_zero(&r) {
            return None;
        }
        let z = ORDER.normalize(&u256::from_be_bytes(message));
        let k_inv = ORDER.inv(&k);
        let s = ORDER.mul(&k_inv, &ORDER.add(&z, &ORDER.mul(&r, &self.scalar)));
        if u256::is_zero(&s) {
            return None;
        }
        let mut recovery = (nonce_point.y[0] & 1) as u8;
        if !u256::lt(&nonce_point.x, &CURVE_ORDER) {
            recovery |= 2;
        }
        let mut normalized = s;
        if u256::cmp(&normalized, &u256::shr(&CURVE_ORDER, 1)) > 0 {
            normalized = ORDER.neg(&normalized);
            recovery ^= 1;
        }
        Some((
            Signature {
                r,
                s: normalized,
            },
            recovery,
        ))
    }
}

/// An ECDSA signature `(r, s)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Signature {
    pub r: [u64; 4],
    pub s: [u64; 4],
}

impl Signature {
    /// True when both halves are valid scalars.
    pub fn is_valid(&self) -> bool {
        is_scalar(&self.r) && is_scalar(&self.s)
    }

    /// True when `s` is at most half the group order.
    pub fn is_low_s(&self) -> bool {
        u256::cmp(&self.s, &u256::shr(&CURVE_ORDER, 1)) <= 0
    }

    /// The same signature with `s` normalized to the lower half.
    pub fn normalized(&self) -> Self {
        if self.is_low_s() {
            *self
        } else {
            Self {
                r: self.r,
                s: ORDER.neg(&self.s),
            }
        }
    }

    /// DER `SEQUENCE { INTEGER r, INTEGER s }`.
    pub fn to_der(&self) -> Vec<u8> {
        let r = der_integer(&u256::to_be_bytes(&self.r));
        let s = der_integer(&u256::to_be_bytes(&self.s));
        let mut out = Vec::new();
        out.push(0x30);
        out.push((r.len() + s.len() + 4) as u8);
        out.push(0x02);
        out.push(r.len() as u8);
        out.extend_from_slice(&r);
        out.push(0x02);
        out.push(s.len() as u8);
        out.extend_from_slice(&s);
        out
    }

    /// Parse a short-form DER `SEQUENCE { INTEGER r, INTEGER s }`.
    pub fn from_der(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 || bytes[0] != 0x30 || bytes[1] & 0x80 != 0 {
            return None;
        }
        if bytes[1] as usize + 2 != bytes.len() {
            return None;
        }
        if bytes[2] != 0x02 {
            return None;
        }
        let r_len = bytes[3] as usize;
        if r_len == 0 || 4 + r_len + 2 > bytes.len() {
            return None;
        }
        let s_tag = 4 + r_len;
        if bytes[s_tag] != 0x02 {
            return None;
        }
        let s_len = bytes[s_tag + 1] as usize;
        if s_tag + 2 + s_len != bytes.len() {
            return None;
        }
        let r = der_limbs(&bytes[4..4 + r_len])?;
        let s = der_limbs(&bytes[s_tag + 2..])?;
        Some(Self { r, s })
    }
}

/// A minimal positive DER INTEGER for a 32-byte value.
fn der_integer(bytes: &[u8; 32]) -> Vec<u8> {
    let mut start = 0;
    while start < 31 && bytes[start] == 0 {
        start += 1;
    }
    let mut out = Vec::new();
    if bytes[start] & 0x80 != 0 {
        out.push(0);
    }
    out.extend_from_slice(&bytes[start..]);
    out
}

/// Read a positive DER INTEGER into limbs.
fn der_limbs(bytes: &[u8]) -> Option<[u64; 4]> {
    if bytes.is_empty() || bytes[0] & 0x80 != 0 {
        return None;
    }
    let mut start = 0;
    while start < bytes.len() && bytes[start] == 0 {
        start += 1;
    }
    let significant = &bytes[start..];
    if significant.len() > 32 {
        return None;
    }
    Some(u256::from_be_slice(significant))
}

/// `header || r || s`, 65 bytes, as `fc::ecc::compact_signature`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CompactSignature {
    pub header: u8,
    pub r: [u64; 4],
    pub s: [u64; 4],
}

impl CompactSignature {
    /// Parse 65 bytes; the header must be in `[27, 35)`.
    pub fn from_bytes(bytes: &[u8; 65]) -> Option<Self> {
        let header = bytes[0];
        if header < 27 || header >= 35 {
            return None;
        }
        let r = u256::from_be_slice(&bytes[1..33]);
        let s = u256::from_be_slice(&bytes[33..]);
        if !is_scalar(&r) || !is_scalar(&s) {
            return None;
        }
        Some(Self { header, r, s })
    }

    /// Serialize to 65 bytes.
    pub fn to_bytes(&self) -> [u8; 65] {
        let mut out = [0u8; 65];
        out[0] = self.header;
        let r = u256::to_be_bytes(&self.r);
        let s = u256::to_be_bytes(&self.s);
        out[1..33].copy_from_slice(&r);
        out[33..].copy_from_slice(&s);
        out
    }

    /// The plain signature without the header.
    pub fn signature(&self) -> Signature {
        Signature {
            r: self.r,
            s: self.s,
        }
    }

    /// The recovery id, 0 to 3.
    pub fn recovery_id(&self) -> u8 {
        self.header.wrapping_sub(27) & 3
    }

    /// True when the header marks the public key as compressed.
    pub fn is_compressed(&self) -> bool {
        self.header >= 31
    }

    /// `fc::ecc::public_key::is_canonical`: no high bit and no leading zero
    /// byte in either half.
    pub fn is_canonical(&self) -> bool {
        let r = u256::to_be_bytes(&self.r);
        let s = u256::to_be_bytes(&self.s);
        !(r[0] & 0x80 != 0)
            && !(r[0] == 0 && r[1] & 0x80 == 0)
            && !(s[0] & 0x80 != 0)
            && !(s[0] == 0 && s[1] & 0x80 == 0)
    }

    /// Recover the signing public key.
    pub fn recover(&self, message: &[u8; 32]) -> Option<PublicKey> {
        recover_public_key(self.recovery_id(), &self.r, &self.s, message)
    }
}

/// Public-key recovery: `Q = r^-1 (s R - z G)`, where `R` is the point with
/// x coordinate `r` (or `r + n` for recovery ids 2 and 3) and the parity in
/// the recovery id.
pub fn recover_public_key(
    recovery_id: u8,
    r: &[u64; 4],
    s: &[u64; 4],
    message: &[u8; 32],
) -> Option<PublicKey> {
    if recovery_id > 3 || !is_scalar(r) || !is_scalar(s) {
        return None;
    }
    let mut x = *r;
    if recovery_id & 2 != 0 {
        let (sum, carry) = u256::add(r, &CURVE_ORDER);
        if carry != 0 {
            return None;
        }
        x = sum;
    }
    if !u256::lt(&x, &FIELD_PRIME) {
        return None;
    }
    let rhs = curve_rhs(&x);
    let mut y = field_sqrt(&rhs);
    if !u256::eq(&FIELD.square(&y), &rhs) {
        return None;
    }
    if (y[0] & 1) != (recovery_id & 1) as u64 {
        y = FIELD.neg(&y);
    }
    let nonce_point = AffinePoint {
        x,
        y,
        infinity: false,
    };
    let z = ORDER.normalize(&u256::from_be_bytes(message));
    let r_inv = ORDER.inv(r);
    let u1 = ORDER.mul(&ORDER.neg(&z), &r_inv);
    let u2 = ORDER.mul(s, &r_inv);
    let sum = jacobian_add(&scalar_mul_generator(&u1), &scalar_mul(&u2, &nonce_point));
    let affine = sum.to_affine();
    if affine.infinity {
        return None;
    }
    PublicKey::from_point(affine)
}

// ---------------------------------------------------------------------------
// RFC 6979
// ---------------------------------------------------------------------------

/// The RFC 6979 deterministic nonce, HMAC-SHA-256, as libsecp256k1 derives
/// it: the seed is `secret || message` (the message is not reduced modulo
/// `n`, unlike RFC 6979's `bits2octets`), and `attempt` skips that many
/// rejected candidates.
pub fn rfc6979_nonce(secret: &[u8; 32], message: &[u8; 32], attempt: u32) -> [u8; 32] {
    let mut v = [1u8; 32];
    let mut k = [0u8; 32];
    let mut seed = [0u8; 64];
    seed[..32].copy_from_slice(secret);
    seed[32..].copy_from_slice(message);

    let mut buffer = [0u8; 97];
    buffer[..32].copy_from_slice(&v);
    buffer[32] = 0;
    buffer[33..].copy_from_slice(&seed);
    k = hmac_sha256(&k, &buffer);
    v = hmac_sha256(&k, &v);
    buffer[..32].copy_from_slice(&v);
    buffer[32] = 1;
    k = hmac_sha256(&k, &buffer);
    v = hmac_sha256(&k, &v);

    let mut retry = false;
    let mut i = 0;
    while i <= attempt {
        if retry {
            buffer[..32].copy_from_slice(&v);
            buffer[32] = 0;
            k = hmac_sha256(&k, &buffer[..33]);
            v = hmac_sha256(&k, &v);
        }
        v = hmac_sha256(&k, &v);
        retry = true;
        i += 1;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes32(text: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        let bytes = text.as_bytes();
        assert_eq!(bytes.len(), 64, "expected 32 bytes of hex");
        let mut i = 0;
        while i < 32 {
            out[i] = (nibble(bytes[2 * i]) << 4) | nibble(bytes[2 * i + 1]);
            i += 1;
        }
        out
    }

    fn limbs(text: &str) -> [u64; 4] {
        let raw = text.as_bytes();
        assert!(raw.len() <= 64, "expected at most 32 bytes of hex");
        let mut bytes = [0u8; 32];
        let mut i = 0;
        while i < raw.len() {
            let value = nibble(raw[raw.len() - 1 - i]);
            bytes[31 - i / 2] |= if i % 2 == 0 { value } else { value << 4 };
            i += 1;
        }
        u256::from_be_bytes(&bytes)
    }

    fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("not a hex digit"),
        }
    }

    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::new();
        for &b in bytes {
            out.push(DIGITS[(b >> 4) as usize] as char);
            out.push(DIGITS[(b & 0xf) as usize] as char);
        }
        out
    }

    fn point(x: &str, y: &str) -> AffinePoint {
        AffinePoint::from_coords(limbs(x), limbs(y)).expect("point is on the curve")
    }

    // -- field ------------------------------------------------------------

    #[test]
    fn field_edge_values() {
        let p = FIELD_PRIME;
        assert!(u256::eq(&FIELD.normalize(&p), &u256::ZERO));
        assert!(u256::eq(&FIELD.normalize(&[0xffffffffffffffff; 4]), &u256::from_u64(0x1000003d0)));
        let (one_more, _) = u256::add(&p, &u256::ONE);
        assert!(u256::eq(&FIELD.normalize(&one_more), &u256::ONE));
        assert!(u256::eq(&FIELD.add(&FIELD.sub(&u256::ZERO, &u256::ONE), &u256::ONE), &u256::ZERO));
        assert!(u256::eq(&FIELD.inv(&u256::ONE), &u256::ONE));
        assert!(u256::eq(&FIELD.inv(&FIELD.sub(&p, &u256::ONE)), &FIELD.sub(&p, &u256::ONE)));
        assert!(u256::eq(&FIELD.inv(&u256::ZERO), &u256::ZERO));
    }

    #[test]
    fn field_laws() {
        let values = [
            u256::from_u64(1),
            u256::from_u64(2),
            u256::from_u64(7),
            limbs("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"),
            limbs("fffffffffffffffffffffffffffffffffffffffffffffffffffffffefffffc2e"),
        ];
        for a in values {
            assert!(u256::eq(&FIELD.mul(&a, &FIELD.inv(&a)), &u256::ONE));
            assert!(u256::eq(&FIELD.square(&a), &FIELD.mul(&a, &a)));
            assert!(u256::eq(&FIELD.pow(&a, &FIELD.sub(&FIELD_PRIME, &u256::ONE)), &u256::ONE));
            let b = FIELD.add(&a, &u256::from_u64(3));
            assert!(u256::eq(&FIELD.mul(&a, &b), &FIELD.mul(&b, &a)));
            assert!(u256::eq(&FIELD.sub(&FIELD.add(&a, &b), &b), &a));
        }
    }

    #[test]
    fn field_square_roots() {
        let mut seed = u256::from_u64(9);
        let mut i = 0;
        while i < 8 {
            let square = FIELD.square(&seed);
            let root = field_sqrt(&square);
            assert!(u256::eq(&FIELD.square(&root), &square));
            seed = FIELD.add(&seed, &u256::from_u64(1));
            i += 1;
        }
    }

    // -- scalars ----------------------------------------------------------

    #[test]
    fn scalar_edge_values() {
        let n = CURVE_ORDER;
        assert!(u256::is_zero(&ORDER.normalize(&n)));
        assert!(u256::eq(&ORDER.normalize(&[0xffffffffffffffff; 4]), &u256::sub(&ORDER_DELTA, &u256::ONE).0));
        assert!(u256::eq(&ORDER.add(&ORDER.sub(&u256::ZERO, &u256::ONE), &u256::ONE), &u256::ZERO));
        assert!(u256::eq(&ORDER.inv(&u256::ONE), &u256::ONE));
        assert!(u256::eq(&ORDER.inv(&ORDER.sub(&n, &u256::ONE)), &ORDER.sub(&n, &u256::ONE)));
        assert!(u256::eq(&ORDER.mul(&limbs("1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef"),
                                    &ORDER.inv(&limbs("1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef"))),
                         &u256::ONE));
    }

    #[test]
    fn standard_constants() {
        assert_eq!(
            hex(&u256::to_be_bytes(&FIELD_PRIME)),
            "fffffffffffffffffffffffffffffffffffffffffffffffffffffffefffffc2f"
        );
        assert_eq!(
            hex(&u256::to_be_bytes(&CURVE_ORDER)),
            "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141"
        );
        assert_eq!(
            hex(&u256::to_be_bytes(&GENERATOR_X)),
            "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        );
        assert_eq!(
            hex(&u256::to_be_bytes(&GENERATOR_Y)),
            "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8"
        );
        // n is odd and p = 3 (mod 4), which the square root relies on.
        assert_eq!(CURVE_ORDER[0] & 1, 1);
        assert_eq!(FIELD_PRIME[0] & 3, 3);
    }

    #[test]
    fn scalar_and_point_encoding_helpers() {
        // The overflow flag is set at and above the group order, and the
        // value is reduced.
        let (scalar, overflow) = scalar_from_b32(&u256::to_be_bytes(&CURVE_ORDER));
        assert!(overflow);
        assert!(u256::is_zero(&scalar));
        let (scalar, overflow) = scalar_from_b32(&[0u8; 32]);
        assert!(!overflow);
        assert!(u256::is_zero(&scalar));
        let value = limbs("1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef");
        assert_eq!(scalar_from_b32(&u256::to_be_bytes(&value)), (value, false));
        assert_eq!(scalar_to_b32(&value), u256::to_be_bytes(&value));
        // Point serialization matches the public-key encoding.
        assert_eq!(serialize_compressed(&AffinePoint::infinity()), None);
        let point = GENERATOR.mul(&u256::from_u64(5));
        assert_eq!(
            serialize_compressed(&point),
            Some(PublicKey::from_point(point).unwrap().to_compressed())
        );
    }

    #[test]
    fn field_and_scalar_overflow_cases() {
        let p_minus_1 = FIELD.sub(&FIELD_PRIME, &u256::ONE);
        assert!(u256::eq(&FIELD.add(&p_minus_1, &p_minus_1), &FIELD.sub(&FIELD_PRIME, &u256::from_u64(2))));
        assert!(u256::eq(&FIELD.add(&p_minus_1, &u256::from_u64(2)), &u256::ONE));
        assert!(u256::eq(&FIELD.sub(&u256::ONE, &p_minus_1), &u256::from_u64(2)));
        assert!(u256::eq(&FIELD.mul(&p_minus_1, &p_minus_1), &u256::ONE));
        let n_minus_1 = ORDER.sub(&CURVE_ORDER, &u256::ONE);
        assert!(u256::eq(&ORDER.add(&n_minus_1, &n_minus_1), &ORDER.sub(&CURVE_ORDER, &u256::from_u64(2))));
        assert!(u256::eq(&ORDER.add(&n_minus_1, &u256::from_u64(2)), &u256::ONE));
        assert!(u256::eq(&ORDER.mul(&n_minus_1, &n_minus_1), &u256::ONE));
    }

    // -- points -----------------------------------------------------------

    #[test]
    fn generator_is_on_the_curve() {
        assert!(GENERATOR.on_curve());
        assert!(!GENERATOR.is_infinity());
    }

    #[test]
    fn group_identities() {
        let infinity = AffinePoint::infinity();
        assert!(u256::eq(&GENERATOR.add(&infinity).x, &GENERATOR.x));
        assert!(GENERATOR.add(&GENERATOR.negate()).is_infinity());
        assert!(GENERATOR.double().add(&GENERATOR.negate()).add(&GENERATOR.negate()).is_infinity());
        assert!(GENERATOR.double() == GENERATOR.add(&GENERATOR));
        assert!(GENERATOR.mul(&u256::from_u64(4)) == GENERATOR.double().double());
        assert!(GENERATOR.mul(&u256::ZERO).is_infinity());
        assert!(GENERATOR.mul(&CURVE_ORDER).is_infinity());
        assert!(GENERATOR.mul(&u256::sub(&CURVE_ORDER, &u256::ONE).0) == GENERATOR.negate());
    }

    #[test]
    fn known_generator_multiples() {
        let vectors: [(&str, &str, &str); 9] = [
            ("1", "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
             "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8"),
            ("2", "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
             "1ae168fea63dc339a3c58419466ceaeef7f632653266d0e1236431a950cfe52a"),
            ("3", "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
             "388f7b0f632de8140fe337e62a37f3566500a99934c2231b6cb9fd7584b8e672"),
            ("7", "5cbdf0646e5db4eaa398f365f2ea7a0e3d419b7e0330e39ce92bddedcac4f9bc",
             "6aebca40ba255960a3178d6d861a54dba813d0b813fde7b5a5082628087264da"),
            ("8", "2f01e5e15cca351daff3843fb70f3c2f0a1bdd05e5af888a67784ef3e10a2a01",
             "5c4da8a741539949293d082a132d13b4c2e213d6ba5b7617b5da2cb76cbde904"),
            ("10", "e60fce93b59e9ec53011aabc21c23e97b2a31369b87a5ae9c44ee89e2a6dec0a",
             "f7e3507399e595929db99f34f57937101296891e44d23f0be1f32cce69616821"),
            ("64", "ed3bace23c5e17652e174c835fb72bf53ee306b3406a26890221b4cef7500f88",
             "e57a6f571288ccffdcda5e8a7a1f87bf97bd17be084895d0fce17ad5e335286e"),
            ("deadbeefcafebabe", "7b516c10e892837032b70e618565a6bc510bdb48af9382db97da876979d51b5c",
             "ddbf4389bd716b8ca83adaad0d78c4ed1444c8c92c58fda261adf8700956437"),
            ("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140",
             "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
             "b7c52588d95c3b9aa25b0403f1eef75702e84bb7597aabe663b82f6f04ef2777"),
        ];
        for (k, x, y) in vectors {
            assert_eq!(GENERATOR.mul(&limbs(k)), point(x, y), "k = {k}");
        }
    }

    #[test]
    fn public_key_encodings_round_trip() {
        let key = PublicKey::from_point(GENERATOR.mul(&u256::from_u64(12345))).unwrap();
        let compressed = key.to_compressed();
        let uncompressed = key.to_uncompressed();
        assert_eq!(compressed[0], 2 + (key.point().y[0] & 1) as u8);
        assert_eq!(uncompressed[0], 4);
        assert_eq!(PublicKey::from_compressed(&compressed), Some(key));
        assert_eq!(PublicKey::from_uncompressed(&uncompressed), Some(key));
        assert_eq!(PublicKey::parse(&compressed), Some(key));
        assert_eq!(PublicKey::parse(&uncompressed), Some(key));
    }

    #[test]
    fn invalid_public_keys_are_rejected() {
        // A bad prefix.
        let mut bytes = PublicKey::from_point(GENERATOR).unwrap().to_compressed();
        bytes[0] = 5;
        assert_eq!(PublicKey::from_compressed(&bytes), None);
        // x = p is out of range.
        let mut bytes = [0u8; 33];
        bytes[0] = 2;
        bytes[1..].copy_from_slice(&u256::to_be_bytes(&FIELD_PRIME));
        assert_eq!(PublicKey::from_compressed(&bytes), None);
        // x = 5: x^3 + 7 = 132 is a quadratic non-residue.
        let mut bytes = [0u8; 33];
        bytes[0] = 2;
        bytes[32] = 5;
        assert_eq!(PublicKey::from_compressed(&bytes), None);
        // A wrong y in the uncompressed form.
        let mut bytes = PublicKey::from_point(GENERATOR).unwrap().to_uncompressed();
        bytes[64] ^= 1;
        assert_eq!(PublicKey::from_uncompressed(&bytes), None);
        // y = p is out of range.
        let mut bytes = PublicKey::from_point(GENERATOR).unwrap().to_uncompressed();
        bytes[33..].copy_from_slice(&u256::to_be_bytes(&FIELD_PRIME));
        assert_eq!(PublicKey::from_uncompressed(&bytes), None);
        // Wrong lengths.
        assert_eq!(PublicKey::parse(&[2u8; 32]), None);
        assert_eq!(PublicKey::parse(&[]), None);
    }

    #[test]
    fn affine_and_jacobian_agree() {
        let p = GENERATOR.mul(&limbs("deadbeefcafebabe"));
        let q = GENERATOR.mul(&limbs("1234567890abcdef"));
        assert_eq!(p.add(&q), p.double().add(&q).add(&p.negate()));
        assert_eq!(p.double(), p.add(&p));
        assert_eq!(p.negate().add(&p), AffinePoint::infinity());
    }

    // -- ECDSA ------------------------------------------------------------

    #[test]
    fn sign_verify_recover_round_trip() {
        let secret = SecretKey::from_bytes(&bytes32(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        ))
        .unwrap();
        let public = secret.public_key();
        let message = bytes32("cafebabedeadbeef0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f");
        let signature = secret.sign(&message);
        assert!(signature.is_valid());
        assert!(signature.is_low_s());
        assert!(public.verify(&message, &signature));
        let compact = secret.sign_compact(&message);
        assert_eq!(compact.header, 31 + compact.recovery_id());
        assert!(compact.is_compressed());
        assert_eq!(compact.recover(&message), Some(public));
        assert_eq!(CompactSignature::from_bytes(&compact.to_bytes()), Some(compact));
        let der = signature.to_der();
        assert_eq!(Signature::from_der(&der), Some(signature));
        assert!(public.verify(&message, &signature.normalized()));
    }

    #[test]
    fn tampering_is_rejected() {
        let secret = SecretKey::from_bytes(&bytes32(
            "1111111111111111111111111111111111111111111111111111111111111111",
        ))
        .unwrap();
        let public = secret.public_key();
        let message = bytes32("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let signature = secret.sign(&message);
        let mut other_message = message;
        other_message[0] ^= 1;
        assert!(!public.verify(&other_message, &signature));
        let mut bad = signature;
        bad.r = ORDER.add(&bad.r, &u256::ONE);
        assert!(!public.verify(&message, &bad));
        let mut bad = signature;
        bad.s = ORDER.add(&bad.s, &u256::ONE);
        assert!(!public.verify(&message, &bad));
        let zero = Signature::default();
        assert!(!public.verify(&message, &zero));
        let mut out_of_range = signature;
        out_of_range.r = CURVE_ORDER;
        assert!(!public.verify(&message, &out_of_range));
        let other = SecretKey::from_bytes(&bytes32(
            "2222222222222222222222222222222222222222222222222222222222222222",
        ))
        .unwrap();
        assert!(!other.public_key().verify(&message, &signature));
    }

    #[test]
    fn canonical_signing() {
        let secret = SecretKey::from_bytes(&bytes32(
            "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100",
        ))
        .unwrap();
        let public = secret.public_key();
        let mut message = bytes32("abcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd");
        let mut round = 0;
        while round < 8 {
            let compact = secret.sign_canonical(&message);
            assert!(compact.is_canonical());
            assert!(compact.is_compressed());
            assert_eq!(compact.recover(&message), Some(public));
            assert!(public.verify(&message, &compact.signature()));
            message[0] ^= 1;
            round += 1;
        }
    }

    #[test]
    fn secret_key_validation() {
        assert_eq!(SecretKey::from_bytes(&[0u8; 32]), None);
        assert_eq!(SecretKey::from_bytes(&u256::to_be_bytes(&CURVE_ORDER)), None);
        assert!(SecretKey::from_bytes(&u256::to_be_bytes(&u256::ONE)).is_some());
        let last = u256::sub(&CURVE_ORDER, &u256::ONE).0;
        let key = SecretKey::from_bytes(&u256::to_be_bytes(&last)).unwrap();
        assert_eq!(key.public_key(), PublicKey::from_point(GENERATOR.negate()).unwrap());
    }

    #[test]
    fn compact_signature_validation() {
        let secret = SecretKey::from_bytes(&u256::to_be_bytes(&u256::from_u64(7))).unwrap();
        let message = bytes32("0000000000000000000000000000000000000000000000000000000000000000");
        let compact = secret.sign_compact(&message);
        let mut bytes = compact.to_bytes();
        assert!(CompactSignature::from_bytes(&bytes).is_some());
        bytes[0] = 26;
        assert!(CompactSignature::from_bytes(&bytes).is_none());
        bytes[0] = 31;
        let mut i = 1;
        while i < 33 {
            bytes[i] = 0;
            i += 1;
        }
        assert!(CompactSignature::from_bytes(&bytes).is_none());
    }

    #[test]
    fn recovery_ids_match_parity() {
        let secret = SecretKey::from_bytes(&u256::to_be_bytes(&u256::from_u64(99))).unwrap();
        let message = bytes32("0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20");
        let compact = secret.sign_compact(&message);
        let recovered = compact.recover(&message).unwrap();
        assert_eq!(recovered, secret.public_key());
        // Flipping the low bit of the recovery id picks the other y.
        let flipped = CompactSignature {
            header: compact.header ^ 1,
            r: compact.r,
            s: compact.s,
        };
        assert_ne!(flipped.recover(&message), Some(secret.public_key()));
        // A recovery id of 2 or 3 adds n to x; it cannot give the same key.
        let mut high = compact;
        high.header = 27 + (compact.recovery_id() | 2);
        assert_ne!(high.recover(&message), Some(secret.public_key()));
    }

    #[test]
    fn recovery_range_edges() {
        let message = bytes32("1111111111111111111111111111111111111111111111111111111111111111");
        let s = u256::from_u64(1);
        // r + n overflows 256 bits.
        assert_eq!(
            recover_public_key(2, &u256::sub(&CURVE_ORDER, &u256::ONE).0, &s, &message),
            None
        );
        // r + n = p is out of range.
        assert_eq!(
            recover_public_key(2, &u256::sub(&FIELD_PRIME, &CURVE_ORDER).0, &s, &message),
            None
        );
        // Invalid recovery ids and zero scalars.
        assert_eq!(recover_public_key(4, &s, &s, &message), None);
        assert_eq!(recover_public_key(0, &u256::ZERO, &s, &message), None);
        assert_eq!(recover_public_key(0, &s, &u256::ZERO, &message), None);
    }

    #[test]
    fn der_parsing_rejects_malformed_input() {
        let secret = SecretKey::from_bytes(&u256::to_be_bytes(&u256::from_u64(42))).unwrap();
        let message = bytes32("2222222222222222222222222222222222222222222222222222222222222222");
        let signature = secret.sign(&message);
        let der = signature.to_der();
        assert_eq!(Signature::from_der(&der), Some(signature));
        assert_eq!(Signature::from_der(&[]), None);
        // Trailing byte.
        let mut longer = der.clone();
        longer.push(0);
        assert_eq!(Signature::from_der(&longer), None);
        // Wrong sequence tag.
        let mut wrong = der.clone();
        wrong[0] = 0x31;
        assert_eq!(Signature::from_der(&wrong), None);
        // Negative r.
        let negative = [0x30u8, 6, 0x02, 1, 0x80, 0x02, 1, 1];
        assert_eq!(Signature::from_der(&negative), None);
        // Truncated.
        assert_eq!(Signature::from_der(&der[..der.len() - 1]), None);
    }

    #[test]
    fn rfc6979_is_deterministic() {
        let secret = bytes32("0000000000000000000000000000000000000000000000000000000000000001");
        let message = bytes32("0000000000000000000000000000000000000000000000000000000000000000");
        let first = rfc6979_nonce(&secret, &message, 0);
        assert_eq!(first, rfc6979_nonce(&secret, &message, 0));
        assert_ne!(first, rfc6979_nonce(&secret, &message, 1));
        assert_ne!(first, rfc6979_nonce(&secret, &message, 2));
    }

    /// The field and scalar multiplication cross-checked against the
    /// arbitrary-precision [`crate::bigint::BigInt`].
    #[test]
    fn modular_arithmetic_matches_bigint() {
        use crate::bigint::BigInt;
        let mut seed = 0xfeed_face_dead_beefu64;
        let mut round = 0;
        while round < 64 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = [seed, seed.rotate_left(13), seed.rotate_left(31), seed.rotate_left(47)];
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let b = [seed, seed.rotate_left(7), seed.rotate_left(23), seed.rotate_left(41)];
            let moduli = [FIELD, ORDER];
            let mut i = 0;
            while i < 2 {
                let modulus = moduli[i];
                let a = modulus.normalize(&a);
                let b = modulus.normalize(&b);
                let product = BigInt::from_bytes_be(&u256::to_be_bytes(&a)).mul(
                    &BigInt::from_bytes_be(&u256::to_be_bytes(&b)),
                );
                let m = BigInt::from_bytes_be(&u256::to_be_bytes(&modulus.value()));
                let expect = product.rem(&m);
                let got = modulus.mul(&a, &b);
                assert_eq!(
                    BigInt::from_bytes_be(&u256::to_be_bytes(&got)),
                    expect,
                    "round {round}"
                );
                i += 1;
            }
            round += 1;
        }
    }

    fn hex_decode(text: &str) -> Vec<u8> {
        let raw = text.as_bytes();
        assert!(raw.len() % 2 == 0, "odd-length hex");
        let mut out = Vec::new();
        let mut i = 0;
        while i < raw.len() {
            out.push((nibble(raw[i]) << 4) | nibble(raw[i + 1]));
            i += 2;
        }
        out
    }

    struct OracleVector {
        secret: &'static str,
        message: &'static str,
        nonce: &'static str,
        r: &'static str,
        s: &'static str,
        s_low: &'static str,
        recovery: u8,
        recovery_low: u8,
        public_compressed: &'static str,
        public_uncompressed: &'static str,
        der: &'static str,
    }

    struct ForcedVector {
        secret: &'static str,
        message: &'static str,
        nonce: &'static str,
        r: &'static str,
        s: &'static str,
        s_low: &'static str,
        recovery: u8,
        recovery_low: u8,
        public_compressed: &'static str,
    }

    // BEGIN ORACLE VECTORS
    // Generated by .build/secp256k1-oracle/oracle.cpp -- do not edit.
    // Oracle: OpenSSL OpenSSL 3.5.10 1 Dec 2026
    const ORACLE_VECTORS: [OracleVector; 25] = [
    OracleVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "0000000000000000000000000000000000000000000000000000000000000000", nonce: "010497d369b3d525ca15ec29c104a694210bb59ff6cabfc10afe6df0283896df", r: "a0b37f8fba683cc68f6574cd43b39f0343a50008bf6ccea9d13231d9e7e2e1e4", s: "ee12372cf8dabd69d9b51403c23893260446a5aca818c9f55a1d5e8be63972ef", s_low: "11edc8d307254296264aebfc3dc76cd8b668373a072fd64665b50000e9fcce52", recovery: 0, recovery_low: 1, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", public_uncompressed: "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8", der: "3046022100a0b37f8fba683cc68f6574cd43b39f0343a50008bf6ccea9d13231d9e7e2e1e4022100ee12372cf8dabd69d9b51403c23893260446a5aca818c9f55a1d5e8be63972ef" },
    OracleVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "0000000000000000000000000000000000000000000000000000000000000001", nonce: "9a409dab05968059da3efb323dc67c96f234571b965fd39810ca0643fbb795ac", r: "6673ffad2147741f04772b6f921f0ba6af0c1e77fc439e65c36dedf4092e8898", s: "b3e568e9ad1f52577fedf107fda18f5ebb8e5c220badf23532bf6fbcc67fb4b8", s_low: "4c1a971652e0ada880120ef8025e709fff2080c4a39aae068d12eed009b68c89", recovery: 0, recovery_low: 1, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", public_uncompressed: "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8", der: "304502206673ffad2147741f04772b6f921f0ba6af0c1e77fc439e65c36dedf4092e8898022100b3e568e9ad1f52577fedf107fda18f5ebb8e5c220badf23532bf6fbcc67fb4b8" },
    OracleVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", nonce: "1a3bf84f9a0fd1fff4655ba0ec976b542621fd87b88c3ca6770d4183cbc0e741", r: "3f8fe493cf305a7f02b2d2c060ba66a8f7bd13a7a64d5200c0655ad069bd85b5", s: "1cf94236c3857e33a1023a5216cbc81b1dc3adcc1c71f4212df1997ffdfb140a", s_low: "1cf94236c3857e33a1023a5216cbc81b1dc3adcc1c71f4212df1997ffdfb140a", recovery: 1, recovery_low: 1, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", public_uncompressed: "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8", der: "304402203f8fe493cf305a7f02b2d2c060ba66a8f7bd13a7a64d5200c0655ad069bd85b502201cf94236c3857e33a1023a5216cbc81b1dc3adcc1c71f4212df1997ffdfb140a" },
    OracleVector { secret: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", message: "0000000000000000000000000000000000000000000000000000000000000000", nonce: "b582091f1f8e0be15b556fa56164e7dd27b4664b3bf3bc698be1e2a5d468c4d6", r: "919026f3e239ea52cf530eb6d345dc2b56ef0928f1e9ad20d8f360284dc65048", s: "14395e7137e2204f15b69239010f3c34fbb3c858a29b0d106b1fa65bc0047263", s_low: "14395e7137e2204f15b69239010f3c34fbb3c858a29b0d106b1fa65bc0047263", recovery: 0, recovery_low: 0, public_compressed: "0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", public_uncompressed: "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798b7c52588d95c3b9aa25b0403f1eef75702e84bb7597aabe663b82f6f04ef2777", der: "3045022100919026f3e239ea52cf530eb6d345dc2b56ef0928f1e9ad20d8f360284dc65048022014395e7137e2204f15b69239010f3c34fbb3c858a29b0d106b1fa65bc0047263" },
    OracleVector { secret: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", message: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", nonce: "757e9feb2053219bc94d34a730595d762f39dc9a4f5c8e1dfbcc12956287a271", r: "775b77bfac3c9bb88544cf7ba7da61a4e6123c820a7af482b207e82214e5a4de", s: "a8033b18734596178d718d208aa44d2503a267a0692b209a487db852bb292efc", s_low: "57fcc4e78cba69e8728e72df755bb2d9b70c7546461d7fa17754a63a150d1245", recovery: 1, recovery_low: 0, public_compressed: "0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", public_uncompressed: "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798b7c52588d95c3b9aa25b0403f1eef75702e84bb7597aabe663b82f6f04ef2777", der: "30450220775b77bfac3c9bb88544cf7ba7da61a4e6123c820a7af482b207e82214e5a4de022100a8033b18734596178d718d208aa44d2503a267a0692b209a487db852bb292efc" },
    OracleVector { secret: "f50115f2b65c4354ca173393d6f251b682c1aa5ac6829942e01272f4f2b3413c", message: "564b7ad0106d61c2a0b16a41eba5303c0d5d311de6e9f14e9e082b37acb8674c", nonce: "6f92a1a02add8bb88b78f354e62f2f33b0888845908a2224e53a4c64a915a401", r: "dea5a9f416703da412c112b2b340eb18eca6ccfbbeff6557032b9839e2b69613", s: "434b5fcad15b3e8d7743ca94d94b300e05b5bf01b36a9f24bcc80224e9d82fa3", s_low: "434b5fcad15b3e8d7743ca94d94b300e05b5bf01b36a9f24bcc80224e9d82fa3", recovery: 0, recovery_low: 0, public_compressed: "0227de33d103b36aeebf880762f04a1aacc864545965170570876b3ad9cd52bed7", public_uncompressed: "0427de33d103b36aeebf880762f04a1aacc864545965170570876b3ad9cd52bed7e20826e45da84258970676420a6851ea34bae101e8f714cc155e66c8af29a604", der: "3045022100dea5a9f416703da412c112b2b340eb18eca6ccfbbeff6557032b9839e2b696130220434b5fcad15b3e8d7743ca94d94b300e05b5bf01b36a9f24bcc80224e9d82fa3" },
    OracleVector { secret: "8945ad7ae60bea460ae02dfb5130f1d0df1b2105e14f0cf5b8b9df09ed6d44aa", message: "ac454de099fa5662b8a22826d0e5fb44de567807876f2f938d7a4bde179badd3", nonce: "c22a6c9c1465d0563ade41d2b5308254f7b76ef774eed8131b2113d024d46044", r: "65b429ffb75dc07ce0000015dec4ae2043a0ddd31e219f0298161740b79ed911", s: "a855fbee6a41e81d5b61741da5293e266220f42cc2960c7e5896b6dae3c68dda", s_low: "57aa041195be17e2a49e8be25ad6c1d8588de8b9ecb293bd673ba7b1ec6fb367", recovery: 0, recovery_low: 1, public_compressed: "02f818652eb8829ae6615c09e9c3bd1e4ae93ca0c81c924eee4391dbb6ceb8f99f", public_uncompressed: "04f818652eb8829ae6615c09e9c3bd1e4ae93ca0c81c924eee4391dbb6ceb8f99f6dd17522b423d93525746c2825e7f829e655ee2b5cb8336785fa550843745e44", der: "3045022065b429ffb75dc07ce0000015dec4ae2043a0ddd31e219f0298161740b79ed911022100a855fbee6a41e81d5b61741da5293e266220f42cc2960c7e5896b6dae3c68dda" },
    OracleVector { secret: "654aba2fe5d4b82f696e4bec9754ed77979ca396e02289774d35aef50cc09053", message: "b0abe309f6574365afc905269c162e69d7313d00bcf1308f3f54d769799e1cc5", nonce: "70003df5d0523b1011c08fa3429dc2a69abf882335152d8162a8bc7e3d79dd61", r: "ddd83cc176059da3346ce5532a7b3a2f8fbc1ccc1516e593eb15849acac00648", s: "11d3a8f78dbbacee7c0ba1a67596cf8e753168640cd08fdb2d430f73263d7dd0", s_low: "11d3a8f78dbbacee7c0ba1a67596cf8e753168640cd08fdb2d430f73263d7dd0", recovery: 1, recovery_low: 1, public_compressed: "03aae96dad3b54ee8f3bc4e4a97a09880aafb983e6759b3b24256e0180190cb688", public_uncompressed: "04aae96dad3b54ee8f3bc4e4a97a09880aafb983e6759b3b24256e0180190cb6880ead219aa61fceec90aa8e13f0a7e45ad74720496113daa5013e6b80402cdd79", der: "3045022100ddd83cc176059da3346ce5532a7b3a2f8fbc1ccc1516e593eb15849acac00648022011d3a8f78dbbacee7c0ba1a67596cf8e753168640cd08fdb2d430f73263d7dd0" },
    OracleVector { secret: "e019f8d01723fac6cb9801b8651b9f4a783297ff70a85e1786beaada09cb3274", message: "11e97908410582eaa2ed299e02caa0f17037b520e9dc8355696f2e1dcc8e71af", nonce: "6cb6ed949f9ccc591395e3dc29e18c7561affbd18902160b104274fed3edb0d4", r: "cd4eeefcac8e1257e5e9a273a31bc43e8ac73aa377c2974545beb68b552bb2d0", s: "6bb9554a4eb634575a7cdf7376daf02b9a1da2a1645385476095273933f105bf", s_low: "6bb9554a4eb634575a7cdf7376daf02b9a1da2a1645385476095273933f105bf", recovery: 1, recovery_low: 1, public_compressed: "0245068d890a9cceaf237996cde1c48105454a17bb473fb09f1f63066ab7210426", public_uncompressed: "0445068d890a9cceaf237996cde1c48105454a17bb473fb09f1f63066ab7210426c244c21888ffda9c7a0b2eba938edccd131cc469119d51e91005f2b9a929632a", der: "3045022100cd4eeefcac8e1257e5e9a273a31bc43e8ac73aa377c2974545beb68b552bb2d002206bb9554a4eb634575a7cdf7376daf02b9a1da2a1645385476095273933f105bf" },
    OracleVector { secret: "29141a4dc6052b6228d0200cd515e62aba40be14ec480565b11d15b91d3d59df", message: "2986392a3e86837a0d813d1600d7e3270c711fa5030b97f54b72d8b703987f29", nonce: "32c88fa2c8fdafbf458e84c29c5fbac2d14afb9fe7884cf911ec314a1fb8377d", r: "2102acb7da16bffcbe682ab2a293893a2655eaec822c65c6752896fede6a4459", s: "77526731b82b26e016ea103a6f12fc3911b3bbbcb4fe6f8b8cf5e75962c236d5", s_low: "77526731b82b26e016ea103a6f12fc3911b3bbbcb4fe6f8b8cf5e75962c236d5", recovery: 0, recovery_low: 0, public_compressed: "03fe2f3cefbd1fba2ff957a49e26a6eae1f87661da4c34b001edb9f220cbb08ad5", public_uncompressed: "04fe2f3cefbd1fba2ff957a49e26a6eae1f87661da4c34b001edb9f220cbb08ad546dee03755ceae74a1fd806991a0551577abc270690c54972284733854601609", der: "304402202102acb7da16bffcbe682ab2a293893a2655eaec822c65c6752896fede6a4459022077526731b82b26e016ea103a6f12fc3911b3bbbcb4fe6f8b8cf5e75962c236d5" },
    OracleVector { secret: "855ddda30570b0d79757faaf2fa034f7b044124b9c6769e9012aaa870c51c1b5", message: "b8f654af6b4f7dcc1c4e7fb12c475b981a9569302bf9845978588dcf673e51ab", nonce: "767f9e3c4af75efb1d621a7ca689a275b2a0c41c3b44c396c81b648915ffd94e", r: "a107a1fe9add6a9f7e9616b254cb4f2c7adb7bf0245fc1ab286b4e7b837210ae", s: "3af9339531cf7501c28c5b87e322281adb6e4659a4601b866215985fc886891c", s_low: "3af9339531cf7501c28c5b87e322281adb6e4659a4601b866215985fc886891c", recovery: 0, recovery_low: 0, public_compressed: "0367c7f9e2976c74866e26a884f9e3d127ca9875ddfde4bbbe79c12b6e11adac42", public_uncompressed: "0467c7f9e2976c74866e26a884f9e3d127ca9875ddfde4bbbe79c12b6e11adac42df1a503e7ffe3eab3fbc45b883e6105ab6fbeb5e5652addbdc0b0559392614ad", der: "3045022100a107a1fe9add6a9f7e9616b254cb4f2c7adb7bf0245fc1ab286b4e7b837210ae02203af9339531cf7501c28c5b87e322281adb6e4659a4601b866215985fc886891c" },
    OracleVector { secret: "ec1a1e067a1813c10a02a7f5d711614890851ef6c0673fbbd21a84ba427d19b5", message: "7888818b142e331eca6e284c535b3a41a339b935456d2c571178307d94ab491c", nonce: "980d45fa57ad47b6c531b5108699641f1558d61f06575e79ceca6ab5075b3c51", r: "1563a17e4258c3fe15d7bf64758ad8ee1249b8997d80cf86eb5cb790c8d3f6c9", s: "a541a5f631ccace58b3be8a7914742edc5aa8028f9319b145d182581e566bfcf", s_low: "5abe5a09ce33531a74c417586eb8bd10f5045cbdb617052762ba390aeacf8172", recovery: 1, recovery_low: 0, public_compressed: "02ed549e93921fbae457d3b883886d50affae7c7f5dadde6f0679371b6a6ebf5cb", public_uncompressed: "04ed549e93921fbae457d3b883886d50affae7c7f5dadde6f0679371b6a6ebf5cba86f47f7ce3d2f6789511e744553eb73cef1419abdf8094212e96bbf2952c890", der: "304502201563a17e4258c3fe15d7bf64758ad8ee1249b8997d80cf86eb5cb790c8d3f6c9022100a541a5f631ccace58b3be8a7914742edc5aa8028f9319b145d182581e566bfcf" },
    OracleVector { secret: "6080ac45e808f9de776618de6731b9bb466de93f3b2c9ace6c7938e1d540bcdc", message: "4a0a250e05aec132eecee49b8a27c20e3427d1724c3d9da847d7b6616e2d107c", nonce: "39e9809d14137ce63df1272ddd47190326a7c91833c5527f2230f01c239f188b", r: "d99fc0d8c127c3ce9c05b0396e376f27269c5f98eda6b2439be8b02e1f52bc97", s: "6f8c1b3f9ab387b0167d1c9a656e6411dc4b52c9b4c4de4a7acff2ce503e374c", s_low: "6f8c1b3f9ab387b0167d1c9a656e6411dc4b52c9b4c4de4a7acff2ce503e374c", recovery: 0, recovery_low: 0, public_compressed: "03ad287eb7dd953925971efeef0e7e0f50d00ca62de5ec9dfcf9dc8695b28ca349", public_uncompressed: "04ad287eb7dd953925971efeef0e7e0f50d00ca62de5ec9dfcf9dc8695b28ca3496864957532368e15fa7b566e7ad8e270538bc2aac90d16a099c4d2eba5228a49", der: "3045022100d99fc0d8c127c3ce9c05b0396e376f27269c5f98eda6b2439be8b02e1f52bc9702206f8c1b3f9ab387b0167d1c9a656e6411dc4b52c9b4c4de4a7acff2ce503e374c" },
    OracleVector { secret: "0d167a0d6712f9de9ddda5e03ca35d5b8271275ddc86c347ae120f62e55a1f89", message: "c575180138eaa91c9b0c5d17371b9ba2c40b4d3b0d621ddc494acb25bd782e1f", nonce: "2af7847f62be067eaf85b59e3be20c724b73836642af2a03318d160901e732ff", r: "fd31ff9a088be231a8224ef2de6d88d6ea940329a6123b6b3f68867ba2a803db", s: "b3ef268abc12611b71335894abd16cf7e29c36b5d6ed2102661b5ea12e028949", s_low: "4c10d97543ed9ee48ecca76b542e9306d812a630d85b7f3959b6ffeba233b7f8", recovery: 1, recovery_low: 0, public_compressed: "021d1891252c821e70715abc522a4b5a131816df36f22c529af4437a1779901abf", public_uncompressed: "041d1891252c821e70715abc522a4b5a131816df36f22c529af4437a1779901abf962369bb9347a220488c22d7a41acf2d5ee7e75a3c2d2da775f8d2c5ba2fd764", der: "3046022100fd31ff9a088be231a8224ef2de6d88d6ea940329a6123b6b3f68867ba2a803db022100b3ef268abc12611b71335894abd16cf7e29c36b5d6ed2102661b5ea12e028949" },
    OracleVector { secret: "532d7884a357ade0084ddda4d457482db9cde4806a904adfcfa2571262320fae", message: "d577afce15cf55482cd514c8f885d22a41fcccae2322ebf0d7988c3613de4a00", nonce: "5d44d593c65edef46676a2bf34776be53a734a6db5372263e28a36d494957d7c", r: "a84ba2def9826340ca50a41151c2652160b400271db27734baf6b7a1619ddfdf", s: "fb2f7d41c2e60bbfa8f26e9a4e13ac8c612d89938ca54c1294d83406108e7b4b", s_low: "04d082be3d19f440570d9165b1ec53725981535322a354292afa2a86bfa7c5f6", recovery: 0, recovery_low: 1, public_compressed: "02d578e38a0e14241fa08693381340eedce502867badc9bb5c762d313b7db4ca96", public_uncompressed: "04d578e38a0e14241fa08693381340eedce502867badc9bb5c762d313b7db4ca96c558bab1f8a6289f08694e6f52dd1eb4c5e6a06f488a06e36589039268870dc2", der: "3046022100a84ba2def9826340ca50a41151c2652160b400271db27734baf6b7a1619ddfdf022100fb2f7d41c2e60bbfa8f26e9a4e13ac8c612d89938ca54c1294d83406108e7b4b" },
    OracleVector { secret: "06ba1a69537f181eb590e48cbd14baf3755e01cab50b6ee77620f754d1b98f51", message: "faa71bb42177149161173fe9d3179b1658223504433ef3f253d00d188bfed52a", nonce: "6fdd70daa36dc70acdf641a701f25d0f1ebd18ba0690b84dade7f2b74d09506b", r: "2ee6c4643597bef5ee53bdef71c87062aa4e74b15239d3b60f00e3ebab9099ee", s: "b81b6ad5b15c3c7259e9dc5b648550e532a9785e05055badc7c22419fc5f521b", s_low: "47e4952a4ea3c38da61623a49b7aaf1988056488aa43448df8103a72d3d6ef26", recovery: 1, recovery_low: 0, public_compressed: "03d2cbec1b4615cc3ec2d943dfd4bef79277a13b7d80f744f1604936a92c30ceb2", public_uncompressed: "04d2cbec1b4615cc3ec2d943dfd4bef79277a13b7d80f744f1604936a92c30ceb2facd735274c70125f8d7085d63cf00840f5e973b1c44af55a8e885c90efb6c9d", der: "304502202ee6c4643597bef5ee53bdef71c87062aa4e74b15239d3b60f00e3ebab9099ee022100b81b6ad5b15c3c7259e9dc5b648550e532a9785e05055badc7c22419fc5f521b" },
    OracleVector { secret: "56aa1b4ca49d0ec2c2ca3966a580efc8aa391f4a70ffc2e2acec0e67538b8419", message: "cafbfcd82fdf306d880f345e79c47fe317e6bc928ecfe0ad0de561df14a6af6b", nonce: "9bd397a413202640682335a6e9e7064dd1e350053264bb4fabbe562fc0c75195", r: "e8658878414f3f68353f008d75b09be448c6a00352c2ad3ab1dc2cd826a6752e", s: "06f96737741bfe0e347f8fb9095eab4cc7a2c46f4eb73399fdfbcb0f14f5cb8d", s_low: "06f96737741bfe0e347f8fb9095eab4cc7a2c46f4eb73399fdfbcb0f14f5cb8d", recovery: 0, recovery_low: 0, public_compressed: "036dd590bfbce036f2996e67a9de88a1159a07a35f4a43c33d14e7a74e971c361a", public_uncompressed: "046dd590bfbce036f2996e67a9de88a1159a07a35f4a43c33d14e7a74e971c361aa2c07121133d08c8a6ad3ded9ea4f8f175b6f6130a8d851a1bdc4e860d35130d", der: "3045022100e8658878414f3f68353f008d75b09be448c6a00352c2ad3ab1dc2cd826a6752e022006f96737741bfe0e347f8fb9095eab4cc7a2c46f4eb73399fdfbcb0f14f5cb8d" },
    OracleVector { secret: "a8b31bec80da8bacf7a736642a07140a51ecac3adac14bc9c1828193f548e5a9", message: "2a553e60644a198751354b181223b382d94f16007aa6650116f08ed74e8cdfcf", nonce: "7f63812b65239de759e4b0ab92d3de5856ca3f6831f08916ae9c34d288593425", r: "e757136d5ba2d5bddfed5ab7bbd3996a474c7e171f42a4d6c16609c51d007919", s: "e4dec789f7ad195bcaaa81f17e8c5df4fd7e2162cd46b539ac5cad8b799bbd17", s_low: "1b2138760852e6a435557e0e8173a209bd30bb83e201eb021375b101569a842a", recovery: 0, recovery_low: 1, public_compressed: "03865187ff588fa88a8b81579a9f8a783db52aea38ffd973e56925a6e3d5ceecd8", public_uncompressed: "04865187ff588fa88a8b81579a9f8a783db52aea38ffd973e56925a6e3d5ceecd886e313b9e45824c0f11b4301564058d0d182a8202642260bcb1d8ac1a6021d37", der: "3046022100e757136d5ba2d5bddfed5ab7bbd3996a474c7e171f42a4d6c16609c51d007919022100e4dec789f7ad195bcaaa81f17e8c5df4fd7e2162cd46b539ac5cad8b799bbd17" },
    OracleVector { secret: "871e0496b3240aae8c1b0101dac4a767e7d77dae930c38284f5225647584b86b", message: "2183f1ea501ac586cd7be478226b38bde1e3804f5a5ba7e7546c910cc1d4889f", nonce: "5b799e53085abb3aafec96af67e12a31fb75a619b9f88c39be8aa862073e6fcf", r: "05b9ca0aa1ab10fee9cef7c1415192adbba3a7d7b555711fb15d349f018326b7", s: "6c943b284413765999e76afb036825205f7a7ecc6a994549efba11823267c16e", s_low: "6c943b284413765999e76afb036825205f7a7ecc6a994549efba11823267c16e", recovery: 0, recovery_low: 0, public_compressed: "0252266061821b93924b337193c1b7285590a939e4273ffc69f3798086f4896259", public_uncompressed: "0452266061821b93924b337193c1b7285590a939e4273ffc69f3798086f489625946bc648b48dda6c671bd3aa9ac1ba08a766f40782b3f660885c35027a2e2f866", der: "3044022005b9ca0aa1ab10fee9cef7c1415192adbba3a7d7b555711fb15d349f018326b702206c943b284413765999e76afb036825205f7a7ecc6a994549efba11823267c16e" },
    OracleVector { secret: "7fa605b6511b71ace7cac4b37a4c2b77f1834a86501d7262ef563f97bdcce753", message: "6a13dc9218a58a8cabd5f1e1935edb861ce45ef08d96da4129a624247def16cd", nonce: "5eb35fd4dd8ed252a1f51587bc970f05a75598182c645cffa7800979acf1ebe5", r: "fc3dc03e44a326258f30026386c3a2cbaf44faee1af3b498cdf61937ba1c017d", s: "fd79f413baf81cd9db06204f98a0e4646d5d2564bc055ee0108977bb744ff79a", s_low: "02860bec4507e32624f9dfb0675f1b9a4d51b781f343415baf48e6d15be649a7", recovery: 1, recovery_low: 0, public_compressed: "0302d7974da15fd5d48da0ff9813d97c04507aa74576c4dc537e51b4fc62e490ca", public_uncompressed: "0402d7974da15fd5d48da0ff9813d97c04507aa74576c4dc537e51b4fc62e490ca80b8efff9da90788def7f4f899e86991519fbbb49333c1052d8f084e70cc02ab", der: "3046022100fc3dc03e44a326258f30026386c3a2cbaf44faee1af3b498cdf61937ba1c017d022100fd79f413baf81cd9db06204f98a0e4646d5d2564bc055ee0108977bb744ff79a" },
    OracleVector { secret: "2723b3f6481003815fed867a433e3a3738935edcf4fb84289a1fd843b925e201", message: "b6704bf0f5a1563164dca276f51dfbe835263be1a50955ee0aaeb0f72144ea58", nonce: "fe3c62757db3b0a4ebffe5106481fa2f170b0e6dd2018c24ac310fee824bbc58", r: "01cb0c38aac95d59b90ded760ccaefe19a18003afac571db11576b91d72614b2", s: "1503c4a22a77872259a0062a198e1ee14a796fe7662bb3339ca3a55ea4fbe6f6", s_low: "1503c4a22a77872259a0062a198e1ee14a796fe7662bb3339ca3a55ea4fbe6f6", recovery: 1, recovery_low: 1, public_compressed: "03f3b1aaf06630b44b799c14f3628d2de0e4701cb9411c27b6da31a5e0b37dbdb2", public_uncompressed: "04f3b1aaf06630b44b799c14f3628d2de0e4701cb9411c27b6da31a5e0b37dbdb2048ca46bef124e1e62a1757530d2735cd3c7676a6fcc6795ad34be4ad9e1258f", der: "3044022001cb0c38aac95d59b90ded760ccaefe19a18003afac571db11576b91d72614b202201503c4a22a77872259a0062a198e1ee14a796fe7662bb3339ca3a55ea4fbe6f6" },
    OracleVector { secret: "f409c830341c5a35bfa94afc10a95b85f7916b04e3789950224ff33f5632b53b", message: "c0db8de25f6dc2cad1be487e0eaf404f7cbbb1abecd1cdb85e43e8916135d035", nonce: "2b65b584ab332fbdba7f8689caa16c7675a11ed32f8813f0bf0714a48f8fbeb2", r: "7f7724e971753f78750befc7f01d2fec8c8c5dc5eb31506669cf006cd04d0e14", s: "034b7ce461054ce2f0f3c4abdef4d293179887890ac85f82a971be7e5ee3539f", s_low: "034b7ce461054ce2f0f3c4abdef4d293179887890ac85f82a971be7e5ee3539f", recovery: 1, recovery_low: 1, public_compressed: "032fa541dd64fa4bad33fd01f7b042fd2f0e4d7b6781cc6db1d6c03ccc1e89263c", public_uncompressed: "042fa541dd64fa4bad33fd01f7b042fd2f0e4d7b6781cc6db1d6c03ccc1e89263c1e47cc39c72ba61f1e84d757a4c6b2efa8a059e231186f5bbf5f03a40d7ad5f5", der: "304402207f7724e971753f78750befc7f01d2fec8c8c5dc5eb31506669cf006cd04d0e140220034b7ce461054ce2f0f3c4abdef4d293179887890ac85f82a971be7e5ee3539f" },
    OracleVector { secret: "6d013b96ad9dc251b05b2c9f21cfc6c5e71ea3a5dfc93c321a12bb479e6358d8", message: "e0823c94f3db71709c8af521353e57d021b04c3364dd38b6f1726a5a630549c9", nonce: "2a68093fa259afff49560690bf92a1bd9f9f0027e39f4c560093d9fb7e4f8724", r: "3cde3d23c94cdc02b05c51d8e0d7b8301558674f3a2d8ed9fb05419b4f82c316", s: "51f80ab08ca9cd0fc20c0c0b2a55854289adf55fa937eab8f4ea6fe3a5872a73", s_low: "51f80ab08ca9cd0fc20c0c0b2a55854289adf55fa937eab8f4ea6fe3a5872a73", recovery: 0, recovery_low: 0, public_compressed: "02833e87becceb3f638b48f45e10134c2a29e8ec0ca6302046b13f92510a345bcb", public_uncompressed: "04833e87becceb3f638b48f45e10134c2a29e8ec0ca6302046b13f92510a345bcbf65b6d7c7ee9e9f7946a78fe7201a35c2be08acf9e1637a0c37cfa01d39083ec", der: "304402203cde3d23c94cdc02b05c51d8e0d7b8301558674f3a2d8ed9fb05419b4f82c316022051f80ab08ca9cd0fc20c0c0b2a55854289adf55fa937eab8f4ea6fe3a5872a73" },
    OracleVector { secret: "100139345f26b96814b48bdca69c09d5f0e6b05db36542717aee8da92a6dcb07", message: "e52ae3d4672d973ecd19edf62a82a9440219b71250f7e12652760f7188b2997b", nonce: "311e81ebb33a90dedbb141e8043925be4259ebe56414c07c8cc3aaf2816bffb8", r: "0335f6667604614e63cb694bd76e8e00dabdd0e286a6b0c5277b4cfcf813de48", s: "e1992f0c3eb3f8a213db0a592bc2fa5b292cf4569d127077564221bef54d3610", s_low: "1e66d0f3c14c075dec24f5a6d43d05a39181e89012362fc469903ccddae90b31", recovery: 1, recovery_low: 0, public_compressed: "02606746aac6d141a3bedf3338040b5723b7059f8cf937c7195d3818a782e3fed7", public_uncompressed: "04606746aac6d141a3bedf3338040b5723b7059f8cf937c7195d3818a782e3fed7c73a8d92ae046411a2fc49161e8cdef0e74bb15e511fe94d2f972c19da8c5d56", der: "304502200335f6667604614e63cb694bd76e8e00dabdd0e286a6b0c5277b4cfcf813de48022100e1992f0c3eb3f8a213db0a592bc2fa5b292cf4569d127077564221bef54d3610" },
    OracleVector { secret: "bf991e940a73eb6f1ed69ba5312415f82623b92d12a460af452bc515f3c8138c", message: "cd5ca8a0a91cf189d3e540a60cc4f1c996e88d89e0ce107949652b18904caa42", nonce: "96c5138bd5e182097ead4f119464b032f2f7ef67b53d57c4f61337b51e424dea", r: "a0b7dd789eac83826730d58596298ef705cd0e286cb2dcb87472ca9af9bd0921", s: "c9123761569d25efa70eab6815c7bb80ab4781fce9a2258378e093693462e7fb", s_low: "36edc89ea962da1058f15497ea38447e0f675ae9c5a67ab846f1cb239bd35946", recovery: 1, recovery_low: 0, public_compressed: "02eceb84d38638a6a1c7aeab9f397332bcf342b2c0e8b3ba505a1394e1c42ab7ae", public_uncompressed: "04eceb84d38638a6a1c7aeab9f397332bcf342b2c0e8b3ba505a1394e1c42ab7ae9b5aedaf5bc09ad9c00e49f2b5a3711bfe9255262a24dfdf42c0b29bd7a999e8", der: "3046022100a0b7dd789eac83826730d58596298ef705cd0e286cb2dcb87472ca9af9bd0921022100c9123761569d25efa70eab6815c7bb80ab4781fce9a2258378e093693462e7fb" },
    ];

    const FORCED_VECTORS: [ForcedVector; 4] = [
    ForcedVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "0000000000000000000000000000000000000000000000000000000000000000", nonce: "0000000000000000000000000000000000000000000000000000000000000001", r: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", s: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", s_low: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", recovery: 0, recovery_low: 0, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798" },
    ForcedVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "0000000000000000000000000000000000000000000000000000000000000001", nonce: "0000000000000000000000000000000000000000000000000000000000000001", r: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", s: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81799", s_low: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81799", recovery: 0, recovery_low: 0, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798" },
    ForcedVector { secret: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", message: "0000000000000000000000000000000000000000000000000000000000000000", nonce: "0000000000000000000000000000000000000000000000000000000000000002", r: "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5", s: "1cfdc035df09414967dd5fc8b51fc1932f1ba74d912cb1ca0a132a69b9e2d12e", s_low: "1cfdc035df09414967dd5fc8b51fc1932f1ba74d912cb1ca0a132a69b9e2d12e", recovery: 0, recovery_low: 0, public_compressed: "0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798" },
    ForcedVector { secret: "0000000000000000000000000000000000000000000000000000000000000001", message: "0000000000000000000000000000000000000000000000000000000000000001", nonce: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", r: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", s: "8641998106234453aa5f9d6a3178f4f7b812e00b817a776265dfdd31b93e29a8", s_low: "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81799", recovery: 1, recovery_low: 0, public_compressed: "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798" },
    ];

    const GENERATOR_MULTIPLES: [(&str, &str, &str); 16] = [
    ("0000000000000000000000000000000000000000000000000000000000000001", "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8"),
    ("0000000000000000000000000000000000000000000000000000000000000002", "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5", "1ae168fea63dc339a3c58419466ceaeef7f632653266d0e1236431a950cfe52a"),
    ("0000000000000000000000000000000000000000000000000000000000000003", "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9", "388f7b0f632de8140fe337e62a37f3566500a99934c2231b6cb9fd7584b8e672"),
    ("0000000000000000000000000000000000000000000000000000000000000004", "e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13", "51ed993ea0d455b75642e2098ea51448d967ae33bfbdfe40cfe97bdc47739922"),
    ("0000000000000000000000000000000000000000000000000000000000000005", "2f8bde4d1a07209355b4a7250a5c5128e88b84bddc619ab7cba8d569b240efe4", "d8ac222636e5e3d6d4dba9dda6c9c426f788271bab0d6840dca87d3aa6ac62d6"),
    ("0000000000000000000000000000000000000000000000000000000000000006", "fff97bd5755eeea420453a14355235d382f6472f8568a18b2f057a1460297556", "ae12777aacfbb620f3be96017f45c560de80f0f6518fe4a03c870c36b075f297"),
    ("0000000000000000000000000000000000000000000000000000000000000007", "5cbdf0646e5db4eaa398f365f2ea7a0e3d419b7e0330e39ce92bddedcac4f9bc", "6aebca40ba255960a3178d6d861a54dba813d0b813fde7b5a5082628087264da"),
    ("0000000000000000000000000000000000000000000000000000000000000008", "2f01e5e15cca351daff3843fb70f3c2f0a1bdd05e5af888a67784ef3e10a2a01", "5c4da8a741539949293d082a132d13b4c2e213d6ba5b7617b5da2cb76cbde904"),
    ("7168de5aa897632f622afb7a1b1a25e7c6ad8455af79ffb86a883c6ea30e0987", "0d6da672f41bcb13b006967624a30698f64069c5a820704f744344f8c9159d39", "4eedd804ff7bf7906b7f4d779884f6da398f5663908c4b31397a6dcf49aa2c68"),
    ("8b428a139fe1313ffca7374ca61499eb031a5762cd8b575abb3005ba3f8518b3", "d54ae40265226b2f5ccca740ffbaeb7db7f88f1823c72442d678819677ed8f6a", "927faeadf58f2705d084b06c2e234462c6fb46f139f41844044ecffab2222334"),
    ("af8b5c482cc51c7e7536a3b32f409642bff080062523d3864baf5e5ea7ec9633", "88173a64b9f4f74d6b2883f9b496abb9b53a0ebc4817d69f814c297a011180d7", "d89ad93a6abde30ce48636539864d0c2224b4066d37493398d0098f2cce4db70"),
    ("1e43bdf4a1e47509705318d8666e5ab7e16edd19ee2ad0ad9860835b9f8248f5", "eabca3e60f376ee114616459a4076717b20ffed89eacd0acd85be31f5cbe65e8", "7b93de059b382ec60345a9e016c5f0e7d820c6109932239eaa90583d956e5c2d"),
    ("836446e0f9349358dfe3d41d9f18898e4ec3820fda7cbab9fe53b0de4e13285b", "03684e939c729b808facfd510437d9886c1030d2b4993ee6c9d5418c0530ed64", "3582e4b05f74b680e62fe31d312be78396b55dccae788fa785cd6276151eaae7"),
    ("1ba0f4f6a3d2d604235097898516e177deab6167902afadc0cf420a836902b0e", "8e6062d9d3f214debc31c34713c6f6b15f876622a8f8afbbd6a098c8199ddf24", "1111aaf87505a7b1ea0f4603f47a53420d1933b2bec7b801548d7aa5082f9a3b"),
    ("a5dff5c72a916ab3170c4a7b9233c9d9fbcbeed87509c7185d276b29c91b1ac5", "af55a0cd9f201418bdea7f2c8c0718623276609fcbcd3521367b322af1006aba", "d0e6d52623da9a6fc94a17788663d3af6a04837c866f271c2bcec8c9a6008a64"),
    ("be1bd3fb36b4e18918f80048ec3a39bf9de624bfc4a72cc70b478573bb09986a", "bc9efa87771947bde0dfc36ad6c198ea7ff9ed2627e4954ff76eb3f1ed6bd37e", "d4d5ba4e6b1571a2227d1b7cfbffbd3cc73a553f5abc6581c01fc585ce83c7f5"),
    ];
    // END ORACLE VECTORS

    /// Every generated signature, nonce and key encoding; the fixture comes
    /// from OpenSSL in `.build/secp256k1-oracle`.
    #[test]
    fn oracle_sign_verify_recover() {
        for vector in ORACLE_VECTORS {
            let secret_bytes = bytes32(vector.secret);
            let secret = SecretKey::from_bytes(&secret_bytes).unwrap();
            let public = secret.public_key();
            let message = bytes32(vector.message);

            assert_eq!(hex(&public.to_compressed()), vector.public_compressed);
            assert_eq!(hex(&public.to_uncompressed()), vector.public_uncompressed);
            assert_eq!(
                PublicKey::from_compressed(&public.to_compressed()),
                Some(public)
            );
            assert_eq!(
                PublicKey::from_uncompressed(&public.to_uncompressed()),
                Some(public)
            );

            assert_eq!(hex(&rfc6979_nonce(&secret_bytes, &message, 0)), vector.nonce);

            let r = limbs(vector.r);
            let s = limbs(vector.s);
            let s_low = limbs(vector.s_low);
            let signature = Signature { r, s };
            let low = Signature { r, s: s_low };
            assert_eq!(signature.normalized(), low);
            assert!(public.verify(&message, &signature));
            assert!(public.verify(&message, &low));
            assert_eq!(Signature::from_der(&hex_decode(vector.der)), Some(signature));

            let compact = CompactSignature { header: 31 + vector.recovery, r, s };
            assert_eq!(compact.recover(&message), Some(public));
            let compact_low = CompactSignature { header: 31 + vector.recovery_low, r, s: s_low };
            assert_eq!(compact_low.recover(&message), Some(public));

            // Our deterministic signer reproduces the low-S signature.
            assert_eq!(secret.sign(&message), low);
            let signed = secret.sign_compact(&message);
            assert_eq!(signed.header, 31 + vector.recovery_low);
            assert_eq!(signed.recover(&message), Some(public));
            assert!(public.verify(&message, &signed.signature()));
        }
    }

    /// Nonces chosen by hand: k = 1, 2 and n - 1, with d and z at their
    /// extremes.
    #[test]
    fn oracle_forced_nonces() {
        for vector in FORCED_VECTORS {
            let secret = SecretKey::from_bytes(&bytes32(vector.secret)).unwrap();
            let public = secret.public_key();
            let message = bytes32(vector.message);
            assert_eq!(hex(&public.to_compressed()), vector.public_compressed);
            let r = limbs(vector.r);
            let s = limbs(vector.s);
            let s_low = limbs(vector.s_low);
            assert_eq!(ORDER.normalize(&GENERATOR.mul(&limbs(vector.nonce)).x), r);
            assert!(public.verify(&message, &Signature { r, s }));
            assert!(public.verify(&message, &Signature { r, s: s_low }));
            assert_eq!(
                (CompactSignature { header: 31 + vector.recovery, r, s }).recover(&message),
                Some(public)
            );
            assert_eq!(
                (CompactSignature { header: 31 + vector.recovery_low, r, s: s_low })
                    .recover(&message),
                Some(public)
            );
        }
    }

    #[test]
    fn oracle_generator_multiples() {
        for (k, x, y) in GENERATOR_MULTIPLES {
            assert_eq!(GENERATOR.mul(&limbs(k)), point(x, y), "k = {k}");
        }
    }
}
