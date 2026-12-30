//! The `fc::ecc` key layer over [`super::secp256k1`].
//!
//! This ports the curve-facing parts of `fc::ecc::public_key` and
//! `fc::ecc::private_key` from `fc/src/crypto/elliptic_common.cpp`,
//! `elliptic_secp256k1.cpp` and `elliptic_impl_priv.cpp` (trust-ledger entry
//! TL-0001):
//!
//! - [`PublicKey`]: parse/serialize the compressed (33-byte) and
//!   uncompressed (65-byte) encodings, `fingerprint`, `child`/`add`, and
//!   recovery from a compact signature.
//! - [`PrivateKey`]: a 32-byte secret, its public key, and `sign_compact`
//!   with fc's nonce counter and canonical retry.
//!
//! The base58check form of a public key is not duplicated here: it belongs to
//! `graphene::protocol::public_key_type`, already ported in `protocol`'s
//! `types/public_key.rs` (with the `BTS` prefix), and `fc-crypto` owns the
//! `PublicKeyData`/`CompactSignature` byte containers that this module's
//! arrays correspond to.
//!
//! ## Differences from the C++ that the types make explicit
//!
//! - `fc::ecc::public_key` stores 33 raw bytes and `valid()` only checks that
//!   they are not all zero; a garbage prefix is "valid" until an operation
//!   asserts. [`PublicKey`] can only hold a point that is on the curve and
//!   not the identity, so invalid data is rejected by the constructors.
//! - `fc::ecc::private_key::regenerate(secret)` stores any 32 bytes, including
//!   zero and values at least the group order `n`; the failure surfaces later
//!   in `get_public_key()` or `sign_compact()`. [`PrivateKey::from_bytes`]
//!   rejects those up front, the same values the C++ operations reject.
//! - `public_key(compact_signature, digest, check_canonical)` always asks
//!   libsecp256k1 for a compressed key, whatever the header's compressed bit
//!   says; so does [`PublicKey::from_compact_signature`].

use super::ripemd160::Ripemd160;
use super::secp256k1::{
    self, AffinePoint, CompactSignature, PublicKey as CurvePublicKey, SecretKey, Signature,
    CURVE_ORDER, GENERATOR, ORDER,
};
use super::sha256::Sha256;
use super::u256;

/// The size of a compressed public key, `fc::ecc::public_key_data`.
pub const PUBLIC_KEY_SIZE: usize = 33;
/// The size of an uncompressed point, `fc::ecc::public_key_point_data`.
pub const PUBLIC_KEY_POINT_SIZE: usize = 65;
/// The size of a private key secret, `fc::ecc::private_key_secret`.
pub const PRIVATE_KEY_SECRET_SIZE: usize = 32;
/// The size of a compact signature, `fc::ecc::compact_signature`.
pub const COMPACT_SIGNATURE_SIZE: usize = 65;

// ---------------------------------------------------------------------------
// Public keys
// ---------------------------------------------------------------------------

/// `fc::ecc::public_key`: a secp256k1 point that is not the identity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PublicKey {
    point: CurvePublicKey,
}

impl PublicKey {
    /// Wrap an already-checked curve point.
    pub fn from_curve_key(point: CurvePublicKey) -> Self {
        Self { point }
    }

    /// The point as [`super::secp256k1::PublicKey`].
    pub fn to_curve_key(&self) -> CurvePublicKey {
        self.point
    }

    /// Wrap an affine point, rejecting the identity and off-curve coordinates.
    pub fn from_point(point: AffinePoint) -> Option<Self> {
        CurvePublicKey::from_point(point).map(Self::from_curve_key)
    }

    /// `public_key(const public_key_data&)`: parse the 33-byte compressed form.
    pub fn from_data(data: &[u8; PUBLIC_KEY_SIZE]) -> Option<Self> {
        Self::from_compressed(data)
    }

    /// Parse `02/03 || x`.
    pub fn from_compressed(bytes: &[u8; PUBLIC_KEY_SIZE]) -> Option<Self> {
        CurvePublicKey::from_compressed(bytes).map(Self::from_curve_key)
    }

    /// Parse `04 || x || y`.
    pub fn from_uncompressed(bytes: &[u8; PUBLIC_KEY_POINT_SIZE]) -> Option<Self> {
        CurvePublicKey::from_uncompressed(bytes).map(Self::from_curve_key)
    }

    /// `public_key(const public_key_point_data&)`: the 65-byte form.
    ///
    /// The C++ hands the bytes to OpenSSL, which also accepts other point
    /// encodings of that length; the uncompressed `04` form is the one that
    /// occurs in practice, and the only one accepted here.
    pub fn from_point_data(bytes: &[u8; PUBLIC_KEY_POINT_SIZE]) -> Option<Self> {
        Self::from_uncompressed(bytes)
    }

    /// Parse either the compressed or the uncompressed encoding.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        CurvePublicKey::parse(bytes).map(Self::from_curve_key)
    }

    /// `serialize()`: the 33-byte compressed key.
    pub fn serialize(&self) -> [u8; PUBLIC_KEY_SIZE] {
        self.point.to_compressed()
    }

    /// `serialize_ecc_point()`: the full 65-byte uncompressed point.
    pub fn serialize_ecc_point(&self) -> [u8; PUBLIC_KEY_POINT_SIZE] {
        self.point.to_uncompressed()
    }

    /// `valid()`: always true, since the constructors reject invalid points.
    ///
    /// The C++ only compares the stored bytes with the empty key.
    pub fn valid(&self) -> bool {
        let point = self.point.point();
        !point.is_infinity() && point.on_curve()
    }

    /// `fingerprint()`: the first four bytes of RIPEMD-160(SHA-256(serialized)),
    /// read as a big-endian `uint32` exactly as the C++ does:
    ///
    /// ```text
    /// (fp[0] << 24) | (fp[1] << 16) | (fp[2] << 8) | fp[3]
    /// ```
    ///
    /// Note that this is SHA-256 then RIPEMD-160, not the SHA-512-based
    /// address hash, and the uint32 is big-endian, not little-endian.
    pub fn fingerprint(&self) -> u32 {
        let serialized = self.serialize();
        let digest = Ripemd160::digest(&Sha256::digest(&serialized));
        u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
    }

    /// `child(offset)`: `sha256(serialize() || offset) * G + self`.
    ///
    /// `fc::raw::pack` writes the 33 compressed bytes followed by the 32
    /// offset bytes, then `add` tweaks by the digest.
    pub fn child(&self, offset: &[u8; 32]) -> Option<Self> {
        let mut material = [0u8; PUBLIC_KEY_SIZE + 32];
        material[..PUBLIC_KEY_SIZE].copy_from_slice(&self.serialize());
        material[PUBLIC_KEY_SIZE..].copy_from_slice(offset);
        self.add(&Sha256::digest(&material))
    }

    /// `add(offset)`: the point plus `offset * G`.
    ///
    /// Like `secp256k1_ec_pubkey_tweak_add`, the offset must be at most
    /// `n - 1` (a zero offset is the identity) and the sum must not be the
    /// point at infinity.
    pub fn add(&self, offset: &[u8; 32]) -> Option<Self> {
        let tweak = u256::from_be_bytes(offset);
        if !u256::lt(&tweak, &CURVE_ORDER) {
            return None;
        }
        let sum = self.point.point().add(&GENERATOR.mul(&tweak));
        Self::from_point(sum)
    }

    /// `public_key(compact_signature, digest, check_canonical)`: recover the
    /// signer from a recoverable signature.
    ///
    /// The header must be in `[27, 35)`; with `check_canonical`, fc's
    /// canonical predicate is enforced before recovery. The result is always
    /// compressed.
    pub fn from_compact_signature(
        signature: &CompactSignature,
        digest: &[u8; 32],
        check_canonical: bool,
    ) -> Option<Self> {
        if signature.header < 27 || signature.header >= 35 {
            return None;
        }
        if check_canonical && !signature.is_canonical() {
            return None;
        }
        signature.recover(digest).map(Self::from_curve_key)
    }
}

impl Ord for PublicKey {
    /// Orders by the compressed serialization, matching the byte-wise
    /// comparison of `fc::ecc::public_key_data` used by
    /// `public_key_type::operator<`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.serialize().cmp(&other.serialize())
    }
}

impl PartialOrd for PublicKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// `public_key::is_canonical(compact_signature)`: neither half has its top bit
/// set, and neither half is a zero byte followed by a byte below `0x80`.
///
/// The header byte is ignored, and the halves do not have to be valid scalars.
pub fn is_canonical(compact_signature: &[u8; COMPACT_SIGNATURE_SIZE]) -> bool {
    compact_signature[1] & 0x80 == 0
        && !(compact_signature[1] == 0 && compact_signature[2] & 0x80 == 0)
        && compact_signature[33] & 0x80 == 0
        && !(compact_signature[33] == 0 && compact_signature[34] & 0x80 == 0)
}

// ---------------------------------------------------------------------------
// Private keys
// ---------------------------------------------------------------------------

/// `fc::ecc::private_key`: a secret scalar in `[1, n)`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PrivateKey {
    secret: SecretKey,
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateKey(..)")
    }
}

impl PrivateKey {
    /// From 32 big-endian bytes.
    ///
    /// The C++ `regenerate` accepts any 32 bytes and only fails later, in
    /// `get_public_key()`/`sign_compact()`, for zero or a value at least `n`;
    /// this rejects exactly those values immediately.
    pub fn from_bytes(secret: &[u8; PRIVATE_KEY_SECRET_SIZE]) -> Option<Self> {
        SecretKey::from_bytes(secret).map(|secret| Self { secret })
    }

    /// Wrap an already-checked scalar.
    pub fn from_secret_key(secret: SecretKey) -> Self {
        Self { secret }
    }

    /// The scalar as [`super::secp256k1::SecretKey`].
    pub fn to_secret_key(&self) -> SecretKey {
        self.secret
    }

    /// `get_secret()`: the 32-byte secret.
    pub fn get_secret(&self) -> [u8; 32] {
        self.secret.to_bytes()
    }

    /// `get_public_key()`: `secret * G`.
    pub fn get_public_key(&self) -> PublicKey {
        PublicKey::from_curve_key(self.secret.public_key())
    }

    /// `fingerprint()`: that of the public key.
    pub fn fingerprint(&self) -> u32 {
        self.get_public_key().fingerprint()
    }

    /// `get_shared_secret(other)`: SHA-512 of the x coordinate of
    /// `secret * other`, as fc computes it for the encrypted peer transport.
    pub fn get_shared_secret(&self, other: &PublicKey) -> [u8; 64] {
        let shared = other
            .to_curve_key()
            .point()
            .mul(&self.to_secret_key().scalar());
        let x = crate::u256::to_be_bytes(&shared.x);
        crate::sha512::Sha512::digest(&x)
    }

    /// `sign_compact(digest, require_canonical)`: a 65-byte recoverable
    /// signature, `header || r || s`, with `header = 31 + recovery id`.
    ///
    /// fc's nonce callback increments its counter before the first call, so
    /// the first candidate is RFC 6979 attempt 1, not attempt 0. When
    /// `require_canonical` is set, non-canonical signatures are re-signed with
    /// the next candidate exactly like the C++ `do { .. } while` loop.
    pub fn sign_compact(
        &self,
        digest: &[u8; 32],
        require_canonical: bool,
    ) -> CompactSignature {
        let mut attempt = 1u32;
        loop {
            if let Some((signature, recovery)) =
                sign_attempt(&self.secret.scalar(), digest, attempt)
            {
                let compact = CompactSignature {
                    header: 31 + recovery,
                    r: signature.r,
                    s: signature.s,
                };
                if !require_canonical || compact.is_canonical() {
                    return compact;
                }
            }
            attempt = attempt.wrapping_add(1);
        }
    }

    /// `generate_from_seed(seed, offset)`: `(seed + offset) mod n`.
    ///
    /// Both inputs are reduced modulo `n` first, like `BN_mod`. The C++
    /// accepts a zero result and fails later; this returns `None`.
    pub fn generate_from_seed(seed: &[u8; 32], offset: &[u8; 32]) -> Option<Self> {
        let seed = ORDER.normalize(&u256::from_be_bytes(seed));
        let offset = ORDER.normalize(&u256::from_be_bytes(offset));
        SecretKey::from_limbs(ORDER.add(&seed, &offset)).map(|secret| Self { secret })
    }

    /// `private_key::child(offset)`: `generate_from_seed(secret,
    /// sha256(public_key().serialize() || offset))`.
    pub fn child(&self, offset: &[u8; 32]) -> Option<Self> {
        let mut material = [0u8; PUBLIC_KEY_SIZE + 32];
        material[..PUBLIC_KEY_SIZE].copy_from_slice(&self.get_public_key().serialize());
        material[PUBLIC_KEY_SIZE..].copy_from_slice(offset);
        Self::generate_from_seed(&self.get_secret(), &Sha256::digest(&material))
    }
}

impl Ord for PrivateKey {
    /// Orders by the secret bytes, matching `fc::sha256::operator<`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.get_secret().cmp(&other.get_secret())
    }
}

impl PartialOrd for PrivateKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// One ECDSA attempt with the given RFC 6979 retry counter.
///
/// [`super::secp256k1::SecretKey`] keeps its own attempt loop private, and
/// fc starts at a different counter, so the few lines are repeated here on
/// top of the public primitives.
fn sign_attempt(
    secret: &[u64; 4],
    message: &[u8; 32],
    attempt: u32,
) -> Option<(Signature, u8)> {
    let secret_bytes = u256::to_be_bytes(secret);
    let k = u256::from_be_bytes(&secp256k1::rfc6979_nonce(&secret_bytes, message, attempt));
    if u256::is_zero(&k) || !u256::lt(&k, &CURVE_ORDER) {
        return None;
    }
    let nonce_point = GENERATOR.mul(&k);
    if nonce_point.is_infinity() {
        return None;
    }
    let r = ORDER.normalize(&nonce_point.x);
    if u256::is_zero(&r) {
        return None;
    }
    let z = ORDER.normalize(&u256::from_be_bytes(message));
    let k_inv = ORDER.inv(&k);
    let s = ORDER.mul(&k_inv, &ORDER.add(&z, &ORDER.mul(&r, secret)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_secret_matches_the_openssl_vector() {
        // Oracle: OpenSSL 3.5 secp256k1, da = 0x11..11, db = 0x22..22.
        // pub_b = 02 466d7fca... ; shared x = 77e0510d... ; SHA-512(x) below.
        let secret = PrivateKey::from_bytes(&[0x11u8; 32]).unwrap();
        let peer_bytes =
            hex_decode("02466d7fcae563e5cb09a0d1870bb580344804617879a14949cf22285f1bae3f27");
        let mut compressed = [0u8; 33];
        compressed.copy_from_slice(&peer_bytes);
        let peer = PublicKey::from_compressed(&compressed).unwrap();
        assert_eq!(
            hex(&secret.get_public_key().serialize()),
            "034f355bdcb7cc0af728ef3cceb9615d90684bb5b2ca5f859ab0f0b704075871aa"
        );
        assert_eq!(
            hex(&secret.get_shared_secret(&peer)),
            "51b84da3f85e14a094ea5ecd813431a5fb8e3e7045d4f763575b7c6f9d3a1680\
             bf79f92149226daca335e61b7efa5b4a89e763edf464728e45dc7960530438c8"
                .replace(' ', "")
        );
    }

    #[test]
    fn shared_secret_is_symmetric() {
        let a = PrivateKey::from_bytes(&[0x11u8; 32]).unwrap();
        let b = PrivateKey::from_bytes(&[0x22u8; 32]).unwrap();
        assert_eq!(
            a.get_shared_secret(&b.get_public_key()),
            b.get_shared_secret(&a.get_public_key())
        );
    }

    fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("not a hex digit"),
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

    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::new();
        for &b in bytes {
            out.push(DIGITS[(b >> 4) as usize] as char);
            out.push(DIGITS[(b & 0xf) as usize] as char);
        }
        out
    }

    fn bytes32(text: &str) -> [u8; 32] {
        let raw = hex_decode(text);
        assert_eq!(raw.len(), 32, "expected 32 bytes of hex");
        let mut out = [0u8; 32];
        out.copy_from_slice(&raw);
        out
    }

    fn secret(text: &str) -> PrivateKey {
        PrivateKey::from_bytes(&bytes32(text)).expect("secret is in range")
    }

    fn order_minus_one() -> [u8; 32] {
        u256::to_be_bytes(&u256::sub(&CURVE_ORDER, &u256::ONE).0)
    }

    /// A message whose first fc candidate (attempt 1) is not canonical.
    fn noncanonical_first_attempt(key: &PrivateKey) -> ([u8; 32], CompactSignature) {
        let mut digest = [0u8; 32];
        let mut round = 0;
        while round < 512 {
            if let Some((signature, recovery)) = sign_attempt(&key.secret.scalar(), &digest, 1) {
                let compact = CompactSignature {
                    header: 31 + recovery,
                    r: signature.r,
                    s: signature.s,
                };
                if !compact.is_canonical() {
                    return (digest, compact);
                }
            }
            digest = Sha256::digest(&digest);
            round += 1;
        }
        panic!("no non-canonical first attempt found");
    }

    // -- public keys ------------------------------------------------------

    #[test]
    fn known_generator_multiples() {
        // x and y from the secp256k1 oracle table in `secp256k1.rs`.
        let vectors: [(&str, &str); 6] = [
            (
                "0000000000000000000000000000000000000000000000000000000000000001",
                "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            ),
            (
                "0000000000000000000000000000000000000000000000000000000000000002",
                "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
            ),
            (
                "0000000000000000000000000000000000000000000000000000000000000003",
                "02f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
            ),
            (
                "0000000000000000000000000000000000000000000000000000000000000007",
                "025cbdf0646e5db4eaa398f365f2ea7a0e3d419b7e0330e39ce92bddedcac4f9bc",
            ),
            (
                "0000000000000000000000000000000000000000000000000000000000000008",
                "022f01e5e15cca351daff3843fb70f3c2f0a1bdd05e5af888a67784ef3e10a2a01",
            ),
            (
                "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140",
                "0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            ),
        ];
        for (k, compressed) in vectors {
            let key = secret(k);
            assert_eq!(hex(&key.get_public_key().serialize()), compressed, "k = {k}");
            // The same point through the existing secp256k1 API.
            assert_eq!(
                key.get_public_key().to_curve_key().point(),
                GENERATOR.mul(&u256::from_be_bytes(&bytes32(k)))
            );
            assert!(key.get_public_key().valid());
        }
    }

    #[test]
    fn public_key_encodings_round_trip() {
        let key = secret(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        )
        .get_public_key();
        let compressed = key.serialize();
        let uncompressed = key.serialize_ecc_point();

        assert_eq!(
            compressed[0],
            2 + (key.to_curve_key().point().y[0] & 1) as u8
        );
        assert_eq!(uncompressed[0], 4);
        assert_eq!(&uncompressed[1..33], &compressed[1..]);
        assert_eq!(
            &uncompressed[33..],
            &u256::to_be_bytes(&key.to_curve_key().point().y)
        );

        assert_eq!(PublicKey::from_data(&compressed), Some(key));
        assert_eq!(PublicKey::from_compressed(&compressed), Some(key));
        assert_eq!(PublicKey::from_uncompressed(&uncompressed), Some(key));
        assert_eq!(PublicKey::from_point_data(&uncompressed), Some(key));
        assert_eq!(PublicKey::parse(&compressed), Some(key));
        assert_eq!(PublicKey::parse(&uncompressed), Some(key));

        // Cross-check with the existing secp256k1 encoders.
        assert_eq!(compressed, key.to_curve_key().to_compressed());
        assert_eq!(uncompressed, key.to_curve_key().to_uncompressed());

        // Equality and ordering follow the compressed bytes.
        let twin = secret(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        )
        .get_public_key();
        assert_eq!(key, twin);
        let other = secret(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdee",
        )
        .get_public_key();
        assert_ne!(key, other);
        assert_eq!(key.cmp(&other), key.serialize().cmp(&other.serialize()));
        assert_eq!(key.partial_cmp(&other), Some(key.cmp(&other)));
    }

    #[test]
    fn fingerprints_match_fc() {
        // Computed with OpenSSL: RIPEMD-160(SHA-256(compressed key)), first
        // four bytes as the C++ big-endian uint32.
        let vectors: [(&str, u32); 5] = [
            (
                "0000000000000000000000000000000000000000000000000000000000000001",
                0x751e_76e8,
            ),
            (
                "0000000000000000000000000000000000000000000000000000000000000002",
                0x06af_d46b,
            ),
            (
                "654aba2fe5d4b82f696e4bec9754ed77979ca396e02289774d35aef50cc09053",
                0x2c05_a663,
            ),
            (
                "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140",
                0xadde_4c73,
            ),
            (
                "6080ac45e808f9de776618de6731b9bb466de93f3b2c9ace6c7938e1d540bcdc",
                0xfdac_c382,
            ),
        ];
        for (k, expected) in vectors {
            let key = secret(k);
            assert_eq!(key.get_public_key().fingerprint(), expected, "k = {k}");
            assert_eq!(key.fingerprint(), expected, "k = {k}");
        }
    }

    #[test]
    fn invalid_public_keys_are_rejected() {
        let good = secret(
            "0000000000000000000000000000000000000000000000000000000000000001",
        )
        .get_public_key();

        // Bad prefix bytes, including fc's all-zero "empty" key.
        for prefix in [0u8, 1, 4, 5] {
            let mut data = good.serialize();
            data[0] = prefix;
            assert_eq!(PublicKey::from_data(&data), None, "prefix {prefix}");
        }
        assert_eq!(PublicKey::from_data(&[0u8; PUBLIC_KEY_SIZE]), None);

        // x = p is out of range.
        let mut data = [0u8; PUBLIC_KEY_SIZE];
        data[0] = 2;
        data[1..].copy_from_slice(&u256::to_be_bytes(&secp256k1::FIELD_PRIME));
        assert_eq!(PublicKey::from_data(&data), None);

        // x = 5: x^3 + 7 is a quadratic non-residue.
        let mut data = [0u8; PUBLIC_KEY_SIZE];
        data[0] = 2;
        data[32] = 5;
        assert_eq!(PublicKey::from_data(&data), None);

        // Uncompressed: wrong y, wrong prefix, out-of-range y.
        let mut point = good.serialize_ecc_point();
        point[64] ^= 1;
        assert_eq!(PublicKey::from_uncompressed(&point), None);
        let mut point = good.serialize_ecc_point();
        point[0] = 5;
        assert_eq!(PublicKey::from_uncompressed(&point), None);
        let mut point = good.serialize_ecc_point();
        point[33..].copy_from_slice(&u256::to_be_bytes(&secp256k1::FIELD_PRIME));
        assert_eq!(PublicKey::from_uncompressed(&point), None);

        // Wrong lengths.
        assert_eq!(PublicKey::parse(&[2u8; 32]), None);
        assert_eq!(PublicKey::parse(&[4u8; 64]), None);
        assert_eq!(PublicKey::parse(&[4u8; 66]), None);
        assert_eq!(PublicKey::parse(&[]), None);
    }

    // -- private keys -----------------------------------------------------

    #[test]
    fn invalid_secrets_are_rejected() {
        assert_eq!(PrivateKey::from_bytes(&[0u8; 32]), None);
        assert_eq!(
            PrivateKey::from_bytes(&u256::to_be_bytes(&CURVE_ORDER)),
            None
        );
        let over = u256::add(&CURVE_ORDER, &u256::ONE).0;
        assert_eq!(PrivateKey::from_bytes(&u256::to_be_bytes(&over)), None);
        assert_eq!(PrivateKey::from_bytes(&[0xffu8; 32]), None);

        let one = PrivateKey::from_bytes(&u256::to_be_bytes(&u256::ONE)).unwrap();
        assert_eq!(one.get_secret(), u256::to_be_bytes(&u256::ONE));

        // generate_from_seed reduces both inputs modulo n, like BN_mod.
        let seed = u256::to_be_bytes(&CURVE_ORDER); // ≡ 0
        let offset = u256::to_be_bytes(&u256::ONE);
        assert_eq!(
            PrivateKey::generate_from_seed(&seed, &offset)
                .unwrap()
                .get_secret(),
            offset
        );
        // (n - 1) + 1 ≡ 0: the C++ would store zero and fail later.
        let seed = order_minus_one();
        assert_eq!(PrivateKey::generate_from_seed(&seed, &offset), None);
        // n - 1 from n - 2 plus 1.
        let seed = u256::to_be_bytes(&u256::sub(&CURVE_ORDER, &u256::from_u64(2)).0);
        assert_eq!(
            PrivateKey::generate_from_seed(&seed, &offset)
                .unwrap()
                .get_secret(),
            order_minus_one()
        );
    }

    #[test]
    fn secret_order_matches_sha256_order() {
        let a = secret(
            "0000000000000000000000000000000000000000000000000000000000000001",
        );
        let b = secret(
            "0000000000000000000000000000000000000000000000000000000000000002",
        );
        assert!(a < b);
        assert!(b > a);
        assert_eq!(a.cmp(&b), a.get_secret().cmp(&b.get_secret()));
        assert_eq!(a.cmp(&a), std::cmp::Ordering::Equal);
    }

    // -- signing ----------------------------------------------------------

    #[test]
    fn fc_nonce_starts_at_attempt_one() {
        let key = secret(
            "0000000000000000000000000000000000000000000000000000000000000001",
        );
        let digest = [0u8; 32];
        let ours = key.sign_compact(&digest, false);
        let (signature, recovery) = sign_attempt(&key.secret.scalar(), &digest, 1).unwrap();
        assert_eq!(ours.r, signature.r);
        assert_eq!(ours.s, signature.s);
        assert_eq!(ours.header, 31 + recovery);

        // r is the x coordinate of the attempt-1 nonce point, reduced mod n.
        let nonce = u256::from_be_bytes(&secp256k1::rfc6979_nonce(&key.get_secret(), &digest, 1));
        assert_eq!(ORDER.normalize(&GENERATOR.mul(&nonce).x), ours.r);
        assert_ne!(
            secp256k1::rfc6979_nonce(&key.get_secret(), &digest, 1),
            secp256k1::rfc6979_nonce(&key.get_secret(), &digest, 0)
        );

        // The plain secp256k1 signer uses RFC 6979 attempt 0, which fc skips.
        let plain = key.secret.sign_compact(&digest);
        assert_ne!(ours.r, plain.r);
    }

    #[test]
    fn sign_recover_round_trip() {
        let secrets = [
            "0000000000000000000000000000000000000000000000000000000000000001",
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
            "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140",
        ];
        let messages = [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "cafebabedeadbeef0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        ];
        for k in secrets {
            let key = secret(k);
            let public = key.get_public_key();
            for m in messages {
                let digest = bytes32(m);
                let compact = key.sign_compact(&digest, false);
                assert!(compact.is_compressed());
                assert_eq!(compact.header, 31 + compact.recovery_id());
                assert_eq!(compact.signature().normalized(), compact.signature());
                assert_eq!(
                    PublicKey::from_compact_signature(&compact, &digest, false),
                    Some(public)
                );
                assert!(public.to_curve_key().verify(&digest, &compact.signature()));

                let canonical = key.sign_compact(&digest, true);
                assert!(canonical.is_canonical());
                assert_eq!(
                    PublicKey::from_compact_signature(&canonical, &digest, true),
                    Some(public)
                );
                assert!(public.to_curve_key().verify(&digest, &canonical.signature()));
            }
        }
    }

    #[test]
    fn canonical_retry_matches_fc() {
        let key = secret(
            "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100",
        );
        let (digest, first) = noncanonical_first_attempt(&key);
        assert!(!first.is_canonical());

        // require_canonical = false returns exactly fc's first candidate.
        assert_eq!(key.sign_compact(&digest, false), first);

        // require_canonical = true skips it and takes the next canonical one.
        let canonical = key.sign_compact(&digest, true);
        assert!(canonical.is_canonical());
        assert_ne!(canonical, first);
        let mut attempt = 1u32;
        loop {
            let (signature, recovery) =
                sign_attempt(&key.secret.scalar(), &digest, attempt).unwrap();
            let candidate = CompactSignature {
                header: 31 + recovery,
                r: signature.r,
                s: signature.s,
            };
            if candidate.is_canonical() {
                assert_eq!(canonical, candidate);
                break;
            }
            attempt += 1;
        }
    }

    #[test]
    fn compact_signature_checks() {
        let key = secret(
            "0000000000000000000000000000000000000000000000000000000000000007",
        );
        let digest = bytes32(
            "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
        );
        let compact = key.sign_compact(&digest, false);
        assert!(PublicKey::from_compact_signature(&compact, &digest, false).is_some());

        // Header outside [27, 35).
        let mut bad = compact;
        bad.header = 26;
        assert_eq!(
            PublicKey::from_compact_signature(&bad, &digest, false),
            None
        );
        bad.header = 35;
        assert_eq!(
            PublicKey::from_compact_signature(&bad, &digest, false),
            None
        );

        // The low two header bits are the recovery id: 27..30 and 31..34
        // agree, and both still recover a compressed key, since fc always
        // asks libsecp256k1 for one.
        for base in [27u8, 31u8] {
            let mut plain = compact;
            plain.header = base + compact.recovery_id();
            assert_eq!(
                PublicKey::from_compact_signature(&plain, &digest, false),
                Some(key.get_public_key())
            );
        }

        // The canonical gate runs before recovery.
        let (digest, non_canonical) = noncanonical_first_attempt(&key);
        assert_eq!(
            PublicKey::from_compact_signature(&non_canonical, &digest, true),
            None
        );
        assert_eq!(
            PublicKey::from_compact_signature(&non_canonical, &digest, false),
            Some(key.get_public_key())
        );

        // Zero halves are rejected by recovery.
        let zero = CompactSignature {
            header: 31,
            r: u256::ZERO,
            s: compact.s,
        };
        assert_eq!(
            PublicKey::from_compact_signature(&zero, &digest, false),
            None
        );
        let zero = CompactSignature {
            header: 31,
            r: compact.r,
            s: u256::ZERO,
        };
        assert_eq!(
            PublicKey::from_compact_signature(&zero, &digest, false),
            None
        );
    }

    #[test]
    fn is_canonical_matches_fc_bytes() {
        let key = secret(
            "1111111111111111111111111111111111111111111111111111111111111111",
        );
        let mut digest = [0u8; 32];
        let mut checked = 0;
        while checked < 16 {
            let compact = key.sign_compact(&digest, false);
            assert_eq!(
                is_canonical(&compact.to_bytes()),
                compact.is_canonical(),
                "digest {checked}"
            );
            digest = Sha256::digest(&digest);
            checked += 1;
        }

        // fc's byte-level edge cases; the header is ignored.
        let mut bytes = [0u8; COMPACT_SIGNATURE_SIZE];
        bytes[0] = 0xff;
        bytes[1] = 1;
        bytes[33] = 1;
        assert!(is_canonical(&bytes));

        bytes[1] = 0x80;
        assert!(!is_canonical(&bytes));
        bytes[1] = 0;
        bytes[2] = 0x00;
        assert!(!is_canonical(&bytes));
        bytes[2] = 0x80;
        assert!(is_canonical(&bytes));

        bytes[33] = 0x80;
        assert!(!is_canonical(&bytes));
        bytes[33] = 0;
        bytes[34] = 0x00;
        assert!(!is_canonical(&bytes));
        bytes[34] = 0x80;
        assert!(is_canonical(&bytes));
    }

    // -- derivation -------------------------------------------------------

    #[test]
    fn child_and_add_agree() {
        let parent = secret(
            "532d7884a357ade0084ddda4d457482db9cde4806a904adfcfa2571262320fae",
        );
        let offset = bytes32(
            "d577afce15cf55482cd514c8f885d22a41fcccae2322ebf0d7988c3613de4a00",
        );

        let child_private = parent.child(&offset).unwrap();
        let child_public = parent.get_public_key().child(&offset).unwrap();
        assert_eq!(child_private.get_public_key(), child_public);
        assert_eq!(parent.child(&offset), Some(child_private));

        // The public child is add(sha256(serialize() || offset)).
        let mut material = [0u8; PUBLIC_KEY_SIZE + 32];
        material[..PUBLIC_KEY_SIZE].copy_from_slice(&parent.get_public_key().serialize());
        material[PUBLIC_KEY_SIZE..].copy_from_slice(&offset);
        assert_eq!(
            parent
                .get_public_key()
                .add(&Sha256::digest(&material)),
            Some(child_public)
        );
    }

    #[test]
    fn add_rejects_out_of_range_and_infinity() {
        let one = secret(
            "0000000000000000000000000000000000000000000000000000000000000001",
        );
        let two = secret(
            "0000000000000000000000000000000000000000000000000000000000000002",
        );
        let public = one.get_public_key();

        // A zero tweak is the identity.
        assert_eq!(public.add(&[0u8; 32]), Some(public));
        // One gives G + G = 2G.
        assert_eq!(
            public.add(&u256::to_be_bytes(&u256::ONE)),
            Some(two.get_public_key())
        );
        // The order is out of range.
        assert_eq!(public.add(&u256::to_be_bytes(&CURVE_ORDER)), None);
        // G + (n - 1) G is infinity.
        assert_eq!(public.add(&order_minus_one()), None);
    }

    // -- oracle cross-checks ---------------------------------------------

    #[test]
    fn oracle_vectors_cross_check() {
        // From the ORACLE_VECTORS table in secp256k1.rs (OpenSSL oracle).
        let secret_hex = "0000000000000000000000000000000000000000000000000000000000000001";
        let message_hex = "0000000000000000000000000000000000000000000000000000000000000000";
        let public_hex = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
        let nonce_hex = "010497d369b3d525ca15ec29c104a694210bb59ff6cabfc10afe6df0283896df";
        let r_hex = "a0b37f8fba683cc68f6574cd43b39f0343a50008bf6ccea9d13231d9e7e2e1e4";
        let s_hex = "ee12372cf8dabd69d9b51403c23893260446a5aca818c9f55a1d5e8be63972ef";
        let s_low_hex = "11edc8d307254296264aebfc3dc76cd8b668373a072fd64665b50000e9fcce52";

        let key = secret(secret_hex);
        let digest = bytes32(message_hex);
        let public = key.get_public_key();
        assert_eq!(hex(&public.serialize()), public_hex);

        // Attempt 0 is the nonce the oracle published.
        assert_eq!(
            hex(&secp256k1::rfc6979_nonce(
                &key.get_secret(),
                &digest,
                0
            )),
            nonce_hex
        );

        // The oracle's high-S and low-S signatures both verify.
        let signature = Signature {
            r: u256::from_be_bytes(&bytes32(r_hex)),
            s: u256::from_be_bytes(&bytes32(s_hex)),
        };
        assert!(public.to_curve_key().verify(&digest, &signature));
        let low = Signature {
            r: signature.r,
            s: u256::from_be_bytes(&bytes32(s_low_hex)),
        };
        assert_eq!(signature.normalized(), low);
        assert!(public.to_curve_key().verify(&digest, &low));

        // Recovery from the oracle's compact forms.
        let compact = CompactSignature {
            header: 31,
            r: signature.r,
            s: signature.s,
        };
        assert_eq!(
            PublicKey::from_compact_signature(&compact, &digest, false),
            Some(public)
        );
        let compact_low = CompactSignature {
            header: 32,
            r: low.r,
            s: low.s,
        };
        assert_eq!(
            PublicKey::from_compact_signature(&compact_low, &digest, false),
            Some(public)
        );
    }
}
