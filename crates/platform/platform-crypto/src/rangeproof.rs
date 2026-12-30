//! Borromean-ring range proofs over secp256k1.
//!
//! Ports `fc::ecc::{range_proof_sign, verify_range, range_get_info,
//! verify_range_proof_rewind}` from
//! `libraries/fc/src/crypto/elliptic_secp256k1.cpp` (trust-ledger entry
//! TL-0001), which wrap secp256k1-zkp's `secp256k1_rangeproof_sign`,
//! `secp256k1_rangeproof_verify`, `secp256k1_rangeproof_info` and
//! `secp256k1_rangeproof_rewind`.
//!
//! A proof shows that a Pedersen commitment [`super::pedersen::commit`]
//! hides a value in `[min_value, max_value]` without revealing it. The value
//! is written in base 4 with one Borromean ring per digit: every ring has a
//! real signature for the digit's digit and forged ones for the rest, all
//! tied together by one challenge. The range is encoded in a header:
//!
//! - `exp` (0 to 18): the value is scaled by `10^exp`, so the proven range is
//!   `[min_value, min_value + (2^mantissa - 1) * 10^exp]`.
//! - `mantissa` (1 to 64): the number of bits proven, in radix 4.
//! - `min_value`: the public lower bound.
//!
//! The prover's nonces come from an RFC 6979 HMAC-SHA-256 generator seeded
//! with the nonce, the commitment and the proof header, so signing is
//! deterministic.

use super::hmac::hmac_sha256;
use super::pedersen::{self, GENERATOR_H};
use super::secp256k1::{self, AffinePoint, PublicKey, GENERATOR, ORDER};
use super::sha256::Sha256;
use super::u256;

/// The proof buffer `fc::ecc::range_proof_sign` allocates (`proof_len = 5134`).
pub const MAX_PROOF_LEN: usize = 5134;

/// The most public keys one proof can hold: 32 rings of 4.
const MAX_PUBKEYS: usize = 128;
/// The most rings: one per two bits of a 64-bit mantissa.
const MAX_RINGS: usize = 32;

/// `fc::ecc::range_proof_info`: the header of a proof.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RangeProofInfo {
    /// The base-10 exponent, or -1 when the proof has no range (an exact value).
    pub exp: i64,
    /// The number of bits proven in the scaled value.
    pub mantissa: i64,
    /// The proven lower bound.
    pub min_value: u64,
    /// The proven upper bound.
    pub max_value: u64,
}

/// `fc::ecc::verify_range_proof_rewind`'s results: the witness recovered
/// with the nonce, and the proven bounds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RangeProofRewind {
    /// The commitment's blind factor.
    pub blind: [u8; 32],
    /// The committed value.
    pub value: u64,
    /// The message embedded in the proof, if the caller asked for one.
    pub message: Vec<u8>,
    /// The proven lower bound.
    pub min_value: u64,
    /// The proven upper bound.
    pub max_value: u64,
}

// ---------------------------------------------------------------------------
// RFC 6979 HMAC-SHA-256 generator
// ---------------------------------------------------------------------------

/// The deterministic generator of `hash_impl.h`, seeded like RFC 6979.
struct Rfc6979 {
    v: [u8; 32],
    k: [u8; 32],
    retry: bool,
}

/// `HMAC(key, v || byte || seed)`.
fn hmac_with_byte(key: &[u8], v: &[u8], byte: u8, seed: &[u8]) -> [u8; 32] {
    let mut message = Vec::new();
    message.extend_from_slice(v);
    message.push(byte);
    message.extend_from_slice(seed);
    hmac_sha256(key, &message)
}

impl Rfc6979 {
    /// `secp256k1_rfc6979_hmac_sha256_initialize(key, msg, rnd)`.
    fn new(key: &[u8], msg: &[u8], rnd: &[u8]) -> Self {
        let mut rng = Self {
            v: [1u8; 32],
            k: [0u8; 32],
            retry: false,
        };
        let mut seed = Vec::new();
        seed.extend_from_slice(key);
        seed.extend_from_slice(msg);
        seed.extend_from_slice(rnd);
        rng.k = hmac_with_byte(&rng.k, &rng.v, 0, &seed);
        rng.v = hmac_sha256(&rng.k, &rng.v);
        rng.k = hmac_with_byte(&rng.k, &rng.v, 1, &seed);
        rng.v = hmac_sha256(&rng.k, &rng.v);
        rng
    }

    /// `secp256k1_rfc6979_hmac_sha256_generate`.
    fn generate(&mut self, out: &mut [u8]) {
        if self.retry {
            let mut message = Vec::new();
            message.extend_from_slice(&self.v);
            message.push(0);
            self.k = hmac_sha256(&self.k, &message);
            self.v = hmac_sha256(&self.k, &self.v);
        }
        let mut at = 0;
        while at < out.len() {
            self.v = hmac_sha256(&self.k, &self.v);
            let take = core::cmp::min(32, out.len() - at);
            out[at..at + take].copy_from_slice(&self.v[..take]);
            at += take;
        }
        self.retry = true;
    }
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

/// What `secp256k1_rangeproof_getheader_impl` reads from a proof.
struct Header {
    offset: usize,
    exp: i32,
    mantissa: i32,
    scale: u64,
    min_value: u64,
    max_value: u64,
}

/// Parse the proof header; `None` on a malformed one.
fn header(proof: &[u8]) -> Option<Header> {
    if proof.len() < 65 || proof[0] & 128 != 0 {
        return None;
    }
    let has_nz_range = proof[0] & 64 != 0;
    let has_min = proof[0] & 32 != 0;
    let mut offset = 0;
    let mut exp: i32 = -1;
    let mut mantissa: i32 = 0;
    let mut max_value: u64 = 0;
    if has_nz_range {
        exp = (proof[0] & 31) as i32;
        offset += 1;
        if exp > 18 {
            return None;
        }
        mantissa = proof[offset] as i32 + 1;
        if mantissa > 64 {
            return None;
        }
        max_value = u64::MAX >> (64 - mantissa);
    }
    offset += 1;
    let mut scale: u64 = 1;
    let mut i = 0;
    while i < exp {
        if max_value > u64::MAX / 10 {
            return None;
        }
        max_value *= 10;
        scale *= 10;
        i += 1;
    }
    let mut min_value: u64 = 0;
    if has_min {
        if proof.len() - offset < 8 {
            return None;
        }
        let mut j = 0;
        while j < 8 {
            min_value = (min_value << 8) | proof[offset + j] as u64;
            j += 1;
        }
        offset += 8;
    }
    if max_value > u64::MAX - min_value {
        return None;
    }
    max_value += min_value;
    Some(Header {
        offset,
        exp,
        mantissa,
        scale,
        min_value,
        max_value,
    })
}

/// `fc::ecc::range_get_info`: the header fields, `None` when malformed.
pub fn get_info(proof: &[u8]) -> Option<RangeProofInfo> {
    let header = header(proof)?;
    Some(RangeProofInfo {
        exp: header.exp as i64,
        mantissa: header.mantissa as i64,
        min_value: header.min_value,
        max_value: header.max_value,
    })
}

// ---------------------------------------------------------------------------
// Prover parameters
// ---------------------------------------------------------------------------

/// The layout of a proof, from `secp256k1_range_proveparams`.
struct ProofParams {
    /// The scaled value that the rings encode.
    v: u64,
    rings: usize,
    rsizes: [usize; MAX_RINGS],
    /// The number of public keys.
    npub: usize,
    /// The real digit in each ring.
    secidx: [usize; MAX_RINGS],
    /// The public lower bound, adjusted to the masked value.
    min_value: u64,
    /// The number of bits proven.
    mantissa: usize,
    /// `10^exp`.
    scale: u64,
    /// The base-10 exponent.
    exp: i32,
}

/// Choose the exponent, mantissa and ring sizes for a proof.
///
/// Returns `None` for the combinations `secp256k1_range_proveparams`
/// rejects.
fn prove_params(
    mut min_value: u64,
    mut exp: i32,
    mut min_bits: u32,
    value: u64,
) -> Option<ProofParams> {
    let mut params = ProofParams {
        v: 0,
        rings: 1,
        rsizes: [0; MAX_RINGS],
        npub: 0,
        secidx: [0; MAX_RINGS],
        min_value,
        mantissa: 0,
        scale: 1,
        exp,
    };
    params.rsizes[0] = 1;
    if min_value == u64::MAX {
        // No range can be coded when the minimum is the maximal value.
        exp = -1;
    }
    if exp >= 0 {
        if (min_value != 0 && value > i64::MAX as u64)
            || (value != 0 && min_value >= i64::MAX as u64)
        {
            // One of the two would overflow the proven range.
            return None;
        }
        let max_bits = if min_value != 0 {
            min_value.leading_zeros()
        } else {
            64
        };
        if min_bits > max_bits {
            min_bits = max_bits;
        }
        if min_bits > 61 || value > i64::MAX as u64 {
            // Ten is not a power of two: for big values, drop the exponent.
            exp = 0;
        }
        let mut v = value.wrapping_sub(min_value);
        // Mask off the least significant digits, as requested.
        let mut v2 = if min_bits != 0 {
            u64::MAX >> (64 - min_bits)
        } else {
            0
        };
        let mut i = 0;
        while i < exp && v2 <= u64::MAX / 10 {
            v /= 10;
            v2 = v2.wrapping_mul(10);
            i += 1;
        }
        exp = i;
        v2 = v;
        let mut scale = 1u64;
        i = 0;
        while i < exp {
            v2 = v2.wrapping_mul(10);
            scale = scale.wrapping_mul(10);
            i += 1;
        }
        // If the masked number is not precise, the rest is public.
        min_value = value.wrapping_sub(v2);
        let mut mantissa = if v != 0 {
            (64 - v.leading_zeros()) as usize
        } else {
            1
        };
        if min_bits as usize > mantissa {
            mantissa = min_bits as usize;
        }
        let rings = (mantissa + 1) >> 1;
        let mut rsizes = [0usize; MAX_RINGS];
        let mut secidx = [0usize; MAX_RINGS];
        let mut npub = 0;
        let mut ring = 0;
        while ring < rings {
            rsizes[ring] = if ring < rings - 1 || mantissa % 2 == 0 { 4 } else { 2 };
            npub += rsizes[ring];
            secidx[ring] = ((v >> (ring * 2)) & 3) as usize;
            ring += 1;
        }
        params = ProofParams {
            v,
            rings,
            rsizes,
            npub,
            secidx,
            min_value,
            mantissa,
            scale,
            exp,
        };
    } else {
        // A proof for an exact value.
        params.exp = 0;
        params.min_value = value;
        params.v = 0;
        params.npub = 2;
    }
    Some(params)
}

// ---------------------------------------------------------------------------
// Prover
// ---------------------------------------------------------------------------

/// `fc::ecc::range_proof_sign`: prove that `commit`, which hides
/// `actual_value` under `commit_blind`, hides a value in
/// `[min_value, min_value + range]`, with `10^base10_exp` scaling and at
/// least `min_bits` bits of precision.
///
/// Returns `None` when the library rejects the request (a minimum above the
/// value, an exponent outside -1..=18, more than 64 bits, a blind factor that
/// is not a scalar, or a proof larger than [`MAX_PROOF_LEN`]).
pub fn sign(
    min_value: u64,
    commit: &[u8; 33],
    commit_blind: &[u8; 32],
    nonce: &[u8; 32],
    base10_exp: i8,
    min_bits: u8,
    actual_value: u64,
) -> Option<Vec<u8>> {
    sign_with_capacity(
        min_value,
        commit,
        commit_blind,
        nonce,
        base10_exp,
        min_bits,
        actual_value,
        MAX_PROOF_LEN,
    )
}

/// [`sign`] with an explicit proof buffer size, like the `plen` argument.
pub fn sign_with_capacity(
    min_value: u64,
    commit: &[u8; 33],
    commit_blind: &[u8; 32],
    nonce: &[u8; 32],
    base10_exp: i8,
    min_bits: u8,
    actual_value: u64,
    capacity: usize,
) -> Option<Vec<u8>> {
    if capacity < 65
        || min_value > actual_value
        || min_bits > 64
        || base10_exp < -1
        || base10_exp > 18
    {
        return None;
    }
    let params = prove_params(
        min_value,
        base10_exp as i32,
        min_bits as u32,
        actual_value,
    )?;
    let mut proof = vec![0u8; capacity];
    let mut len = 0;
    proof[0] = (if params.rsizes[0] > 1 {
        64 | params.exp as u8
    } else {
        0
    }) | (if params.min_value != 0 { 32 } else { 0 });
    len += 1;
    if params.rsizes[0] > 1 {
        proof[len] = (params.mantissa - 1) as u8;
        len += 1;
    }
    if params.min_value != 0 {
        let mut i = 0;
        while i < 8 {
            proof[len + i] = ((params.min_value >> ((7 - i) * 8)) & 255) as u8;
            i += 1;
        }
        len += 8;
    }
    // Is there enough room for the proof?
    if capacity - len
        < 32 * (params.npub + params.rings - 1) + 32 + ((params.rings + 6) >> 3)
    {
        return None;
    }
    let mut sha = Sha256::new();
    sha.update(commit);
    sha.update(&proof[..len]);

    let mut prep = [0u8; 4096];
    // The data corresponding to the blinding factors must be zero.
    if params.rsizes[params.rings - 1] > 1 {
        // The value encoding is a side channel for rewind.
        let mut idx = params.rsizes[params.rings - 1] - 1;
        if params.secidx[params.rings - 1] == idx {
            idx -= 1;
        }
        idx = ((params.rings - 1) * 4 + idx) * 32;
        let mut i = 0;
        while i < 8 {
            let byte = ((params.v >> (56 - i * 8)) & 255) as u8;
            prep[8 + i + idx] = byte;
            prep[16 + i + idx] = byte;
            prep[24 + i + idx] = byte;
            prep[i + idx] = 0;
            i += 1;
        }
        prep[idx] = 128;
    }
    let mut sec = [[0u64; 4]; MAX_RINGS];
    let mut s = [[0u64; 4]; MAX_PUBKEYS];
    if !genrand(
        &mut sec,
        &mut s,
        &mut prep,
        &params.rsizes,
        params.rings,
        nonce,
        commit,
        &proof[..len],
    ) {
        return None;
    }
    prep = [0u8; 4096];
    let mut k = [[0u64; 4]; MAX_RINGS];
    let mut i = 0;
    while i < params.rings {
        // The real signature is overwritten below; keep its nonce.
        k[i] = s[i * 4 + params.secidx[i]];
        s[i * 4 + params.secidx[i]] = u256::ZERO;
        i += 1;
    }
    // `genrand` returns the last blinding factor as the negation of the rest,
    // and adding the commitment's blind factor gives the last digit's blind.
    let (blind, overflow) = secp256k1::scalar_from_b32(commit_blind);
    sec[params.rings - 1] = ORDER.add(&sec[params.rings - 1], &blind);
    if overflow || u256::is_zero(&sec[params.rings - 1]) {
        return None;
    }
    let signs = len;
    let sign_bytes = (params.rings + 6) >> 3;
    let mut i = 0;
    while i < sign_bytes {
        proof[signs + i] = 0;
        i += 1;
    }
    len += sign_bytes;
    let mut pubs = [AffinePoint::infinity(); MAX_PUBKEYS];
    let mut npub = 0;
    i = 0;
    while i < params.rings {
        let digit = (params.secidx[i] as u64)
            .wrapping_mul(params.scale)
            .wrapping_shl((i * 2) as u32);
        let point = GENERATOR
            .mul(&sec[i])
            .add(&GENERATOR_H.mul(&u256::from_u64(digit)));
        if point.is_infinity() {
            return None;
        }
        pubs[npub] = point;
        if i < params.rings - 1 {
            let tmp = secp256k1::serialize_compressed(&point)?;
            sha.update(&tmp);
            proof[signs + (i >> 3)] |= ((tmp[0] == 3) as u8) << (i & 7);
            proof[len..len + 32].copy_from_slice(&tmp[1..]);
            len += 32;
        }
        npub += params.rsizes[i];
        i += 1;
    }
    pub_expand(&mut pubs, params.exp, &params.rsizes, params.rings);
    let m = sha.finalize();
    let e0 = borromean_sign(
        &mut s,
        &pubs,
        &k,
        &sec,
        &params.rsizes,
        &params.secidx,
        params.rings,
        &m,
    )?;
    proof[len..len + 32].copy_from_slice(&e0);
    len += 32;
    i = 0;
    while i < npub {
        proof[len..len + 32].copy_from_slice(&secp256k1::scalar_to_b32(&s[i]));
        len += 32;
        i += 1;
    }
    proof.truncate(len);
    Some(proof)
}

/// `secp256k1_rangeproof_genrand`: the prover's deterministic nonces.
///
/// `sec[i]` is each ring's secret digit (the last one is the negation of the
/// rest), `s` the signature values, and `message` is XORed with and replaced
/// by the generated stream (the value encoding channel).
fn genrand(
    sec: &mut [[u64; 4]; MAX_RINGS],
    s: &mut [[u64; 4]; MAX_PUBKEYS],
    message: &mut [u8],
    rsizes: &[usize],
    rings: usize,
    nonce: &[u8; 32],
    commit: &[u8; 33],
    proof: &[u8],
) -> bool {
    let mut rng = Rfc6979::new(nonce, commit, proof);
    let mut acc = u256::ZERO;
    let mut ret = true;
    let mut npub = 0;
    let mut tmp = [0u8; 32];
    let mut i = 0;
    while i < rings {
        if i < rings - 1 {
            rng.generate(&mut tmp);
            loop {
                rng.generate(&mut tmp);
                let (scalar, overflow) = secp256k1::scalar_from_b32(&tmp);
                sec[i] = scalar;
                if !overflow && !u256::is_zero(&scalar) {
                    break;
                }
            }
            acc = ORDER.add(&acc, &sec[i]);
        } else {
            acc = ORDER.neg(&acc);
            sec[i] = acc;
        }
        let mut j = 0;
        while j < rsizes[i] {
            rng.generate(&mut tmp);
            let at = (i * 4 + j) * 32;
            let mut b = 0;
            while b < 32 {
                tmp[b] ^= message[at + b];
                message[at + b] = tmp[b];
                b += 1;
            }
            let (scalar, overflow) = secp256k1::scalar_from_b32(&tmp);
            s[npub] = scalar;
            ret = ret && !overflow && !u256::is_zero(&scalar);
            npub += 1;
            j += 1;
        }
        i += 1;
    }
    ret
}

/// `secp256k1_rangeproof_pub_expand`: fills the candidate digit points.
///
/// The C context precomputes the table `j * 4^i * 10^exp * (-H)`; this
/// computes the same points on the fly from one scalar multiple of `H` and
/// repeated doubles.
fn pub_expand(pubs: &mut [AffinePoint], exp: i32, rsizes: &[usize], rings: usize) {
    let exp = if exp < 0 { 0 } else { exp as u32 };
    let mut scale = u256::ONE;
    let ten = u256::from_u64(10);
    let mut i = 0;
    while i < exp {
        scale = ORDER.mul(&scale, &ten);
        i += 1;
    }
    let mut basis = pedersen::mul_h(&scale).negate();
    let mut npub = 0;
    let mut ring = 0;
    while ring < rings {
        let doubled = basis.double();
        let tripled = basis.add(&doubled);
        let mut j = 1;
        while j < rsizes[ring] {
            let step = if j == 1 {
                basis
            } else if j == 2 {
                doubled
            } else {
                tripled
            };
            pubs[npub + j] = pubs[npub].add(&step);
            j += 1;
        }
        npub += rsizes[ring];
        basis = doubled.double();
        ring += 1;
    }
}

// ---------------------------------------------------------------------------
// Borromean ring signatures
// ---------------------------------------------------------------------------

/// `ens * point + s * G`.
fn ecmult(point: &AffinePoint, ens: &[u64; 4], s: &[u64; 4]) -> AffinePoint {
    point.mul(ens).add(&GENERATOR.mul(s))
}

/// `secp256k1_borromean_hash`: `sha256(e || m || be32(ridx) || be32(eidx))`.
fn borromean_hash(e: &[u8], m: &[u8; 32], ridx: usize, eidx: usize) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(e);
    sha.update(m);
    sha.update(&(ridx as u32).to_be_bytes());
    sha.update(&(eidx as u32).to_be_bytes());
    sha.finalize()
}

/// `secp256k1_borromean_sign`: fills the forged signature values in `s` and
/// returns the shared challenge `e0`.
fn borromean_sign(
    s: &mut [[u64; 4]; MAX_PUBKEYS],
    pubs: &[AffinePoint],
    k: &[[u64; 4]; MAX_RINGS],
    sec: &[[u64; 4]; MAX_RINGS],
    rsizes: &[usize],
    secidx: &[usize],
    rings: usize,
    m: &[u8; 32],
) -> Option<[u8; 32]> {
    let mut sha = Sha256::new();
    let mut count = 0;
    let mut i = 0;
    while i < rings {
        let rge = GENERATOR.mul(&k[i]);
        if rge.is_infinity() {
            return None;
        }
        let mut point = secp256k1::serialize_compressed(&rge)?;
        let mut j = secidx[i] + 1;
        while j < rsizes[i] {
            let hash = borromean_hash(&point, m, i, j);
            let (ens, overflow) = secp256k1::scalar_from_b32(&hash);
            if overflow || u256::is_zero(&ens) {
                return None;
            }
            let rge = ecmult(&pubs[count + j], &ens, &s[count + j]);
            if rge.is_infinity() {
                return None;
            }
            point = secp256k1::serialize_compressed(&rge)?;
            j += 1;
        }
        sha.update(&point);
        count += rsizes[i];
        i += 1;
    }
    sha.update(m);
    let e0 = sha.finalize();
    count = 0;
    i = 0;
    while i < rings {
        let mut hash = borromean_hash(&e0, m, i, 0);
        let (mut ens, mut overflow) = secp256k1::scalar_from_b32(&hash);
        if overflow || u256::is_zero(&ens) {
            return None;
        }
        let mut j = 0;
        while j < secidx[i] {
            let rge = ecmult(&pubs[count + j], &ens, &s[count + j]);
            if rge.is_infinity() {
                return None;
            }
            let point = secp256k1::serialize_compressed(&rge)?;
            hash = borromean_hash(&point, m, i, j + 1);
            let parsed = secp256k1::scalar_from_b32(&hash);
            ens = parsed.0;
            overflow = parsed.1;
            if overflow || u256::is_zero(&ens) {
                return None;
            }
            j += 1;
        }
        let mut sig = ORDER.neg(&ORDER.mul(&ens, &sec[i]));
        sig = ORDER.add(&sig, &k[i]);
        s[count + secidx[i]] = sig;
        if u256::is_zero(&sig) {
            return None;
        }
        count += rsizes[i];
        i += 1;
    }
    Some(e0)
}

/// `secp256k1_borromean_verify`: checks the rings against the challenge `e0`.
///
/// When `save_evalues` is set, the per-key challenges are stored in `evalues`
/// for [`rewind_inner`].
fn borromean_verify(
    save_evalues: bool,
    evalues: &mut [[u64; 4]; MAX_PUBKEYS],
    e0: &[u8; 32],
    s: &[[u64; 4]; MAX_PUBKEYS],
    pubs: &[AffinePoint],
    rsizes: &[usize],
    rings: usize,
    m: &[u8; 32],
) -> bool {
    let mut sha = Sha256::new();
    let mut count = 0;
    let mut i = 0;
    while i < rings {
        let mut tmp = borromean_hash(e0, m, i, 0);
        let (mut ens, mut overflow) = secp256k1::scalar_from_b32(&tmp);
        let mut j = 0;
        while j < rsizes[i] {
            if overflow
                || u256::is_zero(&s[count])
                || u256::is_zero(&ens)
                || pubs[count].is_infinity()
            {
                return false;
            }
            if save_evalues {
                evalues[count] = ens;
            }
            let rge = ecmult(&pubs[count], &ens, &s[count]);
            if rge.is_infinity() {
                return false;
            }
            let tmp_point = match secp256k1::serialize_compressed(&rge) {
                Some(bytes) => bytes,
                None => return false,
            };
            if j != rsizes[i] - 1 {
                tmp = borromean_hash(&tmp_point, m, i, j + 1);
                let parsed = secp256k1::scalar_from_b32(&tmp);
                ens = parsed.0;
                overflow = parsed.1;
            } else {
                sha.update(&tmp_point);
            }
            count += 1;
            j += 1;
        }
        i += 1;
    }
    sha.update(m);
    let challenge = sha.finalize();
    challenge == *e0
}

// ---------------------------------------------------------------------------
// Verifier and rewind
// ---------------------------------------------------------------------------

/// What a successful check learns.
struct Verified {
    min_value: u64,
    max_value: u64,
    rewound: Option<RangeProofRewind>,
}

/// `fc::ecc::verify_range`: check `proof` against `commit`.
///
/// Returns the proven `(min_value, max_value)` bounds, or `None` when the
/// proof is malformed or does not verify.
pub fn verify(commit: &[u8; 33], proof: &[u8]) -> Option<(u64, u64)> {
    verify_inner(commit, proof, None, 0).map(|verified| (verified.min_value, verified.max_value))
}

/// `fc::ecc::verify_range_proof_rewind`: verify, then recover the blind
/// factor and value with the prover's `nonce`.
///
/// Returns `None` when the proof does not verify or the recovered witness
/// does not reproduce `commit`. The C++ wrapper passes a zero-length message
/// buffer, so [`RangeProofRewind::message`] is empty; use
/// [`rewind_with_capacity`] to recover message bytes.
pub fn rewind(
    nonce: &[u8; 32],
    commit: &[u8; 33],
    proof: &[u8],
) -> Option<RangeProofRewind> {
    rewind_with_capacity(nonce, commit, proof, 0)
}

/// [`rewind`] with an explicit message capacity, the `outlen` argument of
/// `secp256k1_rangeproof_rewind`.
pub fn rewind_with_capacity(
    nonce: &[u8; 32],
    commit: &[u8; 33],
    proof: &[u8],
    outlen: usize,
) -> Option<RangeProofRewind> {
    verify_inner(commit, proof, Some(nonce), outlen)?.rewound
}

/// The shared body of [`verify`] and [`rewind`], `secp256k1_rangeproof_verify_impl`.
fn verify_inner(
    commit: &[u8; 33],
    proof: &[u8],
    nonce: Option<&[u8; 32]>,
    outlen: usize,
) -> Option<Verified> {
    let head = header(proof)?;
    let offset_post_header = head.offset;
    let exp = head.exp;
    let mantissa = head.mantissa;
    let scale = head.scale;
    let min_value = head.min_value;
    let max_value = head.max_value;
    let mut offset = head.offset;

    let mut rings = 1;
    let mut rsizes = [0usize; MAX_RINGS];
    rsizes[0] = 1;
    let mut npub = 1;
    if mantissa != 0 {
        rings = (mantissa >> 1) as usize;
        let mut i = 0;
        while i < rings {
            rsizes[i] = 4;
            i += 1;
        }
        npub = rings << 2;
        if mantissa & 1 != 0 {
            rsizes[rings] = 2;
            npub += rsizes[rings];
            rings += 1;
        }
    }
    if proof.len() - offset < 32 * (npub + rings - 1) + 32 + ((rings + 6) >> 3) {
        return None;
    }
    let mut sha = Sha256::new();
    sha.update(commit);
    sha.update(&proof[..offset]);
    let mut signs = [false; MAX_RINGS];
    let mut i = 0;
    while i < rings - 1 {
        signs[i] = proof[offset + (i >> 3)] & (1 << (i & 7)) != 0;
        i += 1;
    }
    offset += (rings + 6) >> 3;
    if (rings - 1) & 7 != 0 {
        // The coded points are not a multiple of eight: force the extra
        // sign bits to zero so that mutations are rejected.
        if (proof[offset - 1] >> ((rings - 1) & 7)) != 0 {
            return None;
        }
    }
    npub = 0;
    let mut accj = AffinePoint::infinity();
    if min_value != 0 {
        accj = pedersen::mul_h(&u256::from_u64(min_value));
    }
    let mut pubs = [AffinePoint::infinity(); MAX_PUBKEYS];
    i = 0;
    while i < rings - 1 {
        let mut m = [0u8; 33];
        m[1..].copy_from_slice(&proof[offset..offset + 32]);
        m[0] = 2 + signs[i] as u8;
        let c = PublicKey::from_compressed(&m)?.point();
        sha.update(&m);
        pubs[npub] = c;
        accj = accj.add(&c);
        offset += 32;
        npub += rsizes[i];
        i += 1;
    }
    accj = accj.negate();
    let c = PublicKey::from_compressed(commit)?.point();
    pubs[npub] = accj.add(&c);
    if pubs[npub].is_infinity() {
        return None;
    }
    pub_expand(&mut pubs, exp, &rsizes, rings);
    npub += rsizes[rings - 1];
    let mut e0 = [0u8; 32];
    e0.copy_from_slice(&proof[offset..offset + 32]);
    offset += 32;
    let mut s = [[0u64; 4]; MAX_PUBKEYS];
    i = 0;
    while i < npub {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&proof[offset..offset + 32]);
        let (scalar, overflow) = secp256k1::scalar_from_b32(&raw);
        if overflow {
            return None;
        }
        s[i] = scalar;
        offset += 32;
        i += 1;
    }
    if offset != proof.len() {
        // Extra data: reject.
        return None;
    }
    let m = sha.finalize();
    let mut evalues = [[0u64; 4]; MAX_PUBKEYS];
    if !borromean_verify(
        nonce.is_some(),
        &mut evalues,
        &e0,
        &s,
        &pubs,
        &rsizes,
        rings,
        &m,
    ) {
        return None;
    }
    let mut rewound = None;
    if let Some(nonce) = nonce {
        // With the nonce, try rewinding the witness to recover its state.
        let (blind, vv, message) = rewind_inner(
            &evalues,
            &s,
            &rsizes,
            rings,
            nonce,
            commit,
            proof,
            offset_post_header,
            outlen,
        )?;
        // Check that the recovered witness rebuilds the commitment.
        let vv = vv.wrapping_mul(scale).wrapping_add(min_value);
        let point = pedersen::commit_point(&blind, vv)?;
        let commitrec = secp256k1::serialize_compressed(&point)?;
        if commitrec != *commit {
            return None;
        }
        rewound = Some(RangeProofRewind {
            blind: secp256k1::scalar_to_b32(&blind),
            value: vv,
            message,
            min_value,
            max_value,
        });
    }
    Some(Verified {
        min_value,
        max_value,
        rewound,
    })
}

/// `x = (k - s) * e^-1`, the ring's blind factor.
fn recover_x(k: &[u64; 4], e: &[u64; 4], s: &[u64; 4]) -> [u64; 4] {
    ORDER.mul(&ORDER.add(&ORDER.neg(s), k), &ORDER.inv(e))
}

/// `k = s + x * e`, the ring's nonce.
fn recover_k(x: &[u64; 4], e: &[u64; 4], s: &[u64; 4]) -> [u64; 4] {
    ORDER.add(s, &ORDER.mul(x, e))
}

/// `secp256k1_rangeproof_rewind_inner`: recover the witness and message.
///
/// `outlen` is the capacity of the message buffer; with zero, no message is
/// extracted.
fn rewind_inner(
    ev: &[[u64; 4]; MAX_PUBKEYS],
    s: &[[u64; 4]; MAX_PUBKEYS],
    rsizes: &[usize],
    rings: usize,
    nonce: &[u8; 32],
    commit: &[u8; 33],
    proof: &[u8],
    len: usize,
    outlen: usize,
) -> Option<([u64; 4], u64, Vec<u8>)> {
    let mut s_orig = [[0u64; 4]; MAX_PUBKEYS];
    let mut sec = [[0u64; 4]; MAX_RINGS];
    let mut prep = [0u8; 4096];
    // Reconstruct the prover's random values.
    genrand(&mut sec, &mut s_orig, &mut prep, rsizes, rings, nonce, commit, &proof[..len]);
    let mut value = u64::MAX;
    let mut blind = u256::ZERO;
    if rings == 1 && rsizes[0] == 1 {
        // With only a single proof, only the blind factor is recoverable.
        blind = recover_x(&s_orig[0], &ev[0], &s[0]);
        return Some((blind, 0, Vec::new()));
    }
    let last_npub = (rings - 1) << 2;
    let mut found = false;
    let mut j = 0;
    while j < 2 {
        // Look for the value encoding in the last ring.
        let idx = last_npub + rsizes[rings - 1] - 1 - j;
        let mut tmp = secp256k1::scalar_to_b32(&s[idx]);
        let mut b = 0;
        while b < 32 {
            tmp[b] ^= prep[idx * 32 + b];
            b += 1;
        }
        if tmp[0] & 128 != 0 && tmp[16..24] == tmp[24..32] && tmp[8..16] == tmp[16..24] {
            let mut parsed = 0u64;
            let mut i = 0;
            while i < 8 {
                parsed = (parsed << 8) + tmp[24 + i] as u64;
                i += 1;
            }
            value = parsed;
            prep[idx * 32..idx * 32 + 32].copy_from_slice(&tmp);
            found = true;
            break;
        }
        j += 1;
    }
    if !found {
        // Could not extract a value.
        return None;
    }
    let skip1 = rsizes[rings - 1] - 1 - j;
    let skip2 = ((value >> ((rings - 1) << 1)) & 3) as usize;
    if skip1 == skip2 {
        // The value is in the wrong position.
        return None;
    }
    let skip1 = skip1 + ((rings - 1) << 2);
    let skip2 = skip2 + ((rings - 1) << 2);    // The one signature that was not forged recovers the blind factor.
    let stmp = recover_x(&s_orig[skip2], &ev[skip2], &s[skip2]);
    blind = ORDER.add(&stmp, &ORDER.neg(&sec[rings - 1]));
    if outlen == 0 {
        return Some((blind, value, Vec::new()));
    }
    let mut message = Vec::new();
    let mut npub = 0;
    let mut i = 0;
    while i < rings {
        let idx = ((value >> (i << 1)) & 3) as usize;
        let mut j = 0;
        while j < rsizes[i] {
            if npub == skip1 || npub == skip2 {
                npub += 1;
                j += 1;
                continue;
            }
            // For the real signatures, recover the prover's nonces instead of
            // the random values: the message is hidden in them.
            let stmp = if idx == j {
                recover_k(&sec[i], &ev[npub], &s[npub])
            } else {
                s[npub]
            };
            let mut tmp = secp256k1::scalar_to_b32(&stmp);
            let mut b = 0;
            while b < 32 {
                tmp[b] ^= prep[npub * 32 + b];
                b += 1;
            }
            b = 0;
            while b < 32 && message.len() < outlen {
                message.push(tmp[b]);
                b += 1;
            }
            npub += 1;
            j += 1;
        }
        i += 1;
    }
    Some((blind, value, message))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("not a hex digit"),
        }
    }

    fn bytes<const N: usize>(text: &str) -> [u8; N] {
        let raw = text.as_bytes();
        assert_eq!(raw.len(), 2 * N, "expected {N} bytes of hex");
        let mut out = [0u8; N];
        let mut i = 0;
        while i < N {
            out[i] = (nibble(raw[2 * i]) << 4) | nibble(raw[2 * i + 1]);
            i += 1;
        }
        out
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

    struct Rewound {
        blind: &'static str,
        value: u64,
        min_value: u64,
        max_value: u64,
        message: &'static str,
    }

    struct RangeProofVector {
        min_value: u64,
        value: u64,
        blind: &'static str,
        nonce: &'static str,
        exp: i32,
        min_bits: i32,
        commit: &'static str,
        proof: &'static str,
        proof_len: usize,
        info: Option<RangeProofInfo>,
        verify: Option<(u64, u64)>,
        rewind: Option<Rewound>,
        rewind64_message: Option<&'static str>,
    }

    struct RangeProofFailure {
        min_value: u64,
        value: u64,
        blind: &'static str,
        exp: i32,
        min_bits: i32,
        sign_ok: bool,
    }

    struct MutationVector {
        label: &'static str,
        commit: &'static str,
        nonce: &'static str,
        proof: &'static str,
        verify: Option<(u64, u64)>,
        info: Option<RangeProofInfo>,
        rewind: Option<Rewound>,
    }

    fn check_rewind(got: Option<RangeProofRewind>, want: Option<Rewound>, context: &str) {
        match (got, want) {
            (Some(got), Some(want)) => {
                assert_eq!(hex(&got.blind), want.blind, "{context}: blind");
                assert_eq!(got.value, want.value, "{context}: value");
                assert_eq!(got.min_value, want.min_value, "{context}: min");
                assert_eq!(got.max_value, want.max_value, "{context}: max");
                assert_eq!(hex(&got.message), want.message, "{context}: message");
            }
            (None, None) => {}
            (got, want) => panic!(
                "{context}: rewind got {} want {}",
                if got.is_some() { "Some" } else { "None" },
                if want.is_some() { "Some" } else { "None" }
            ),
        }
    }

    const RANGE_PROOF_VECTORS: [RangeProofVector; 23] = [
        RangeProofVector { min_value: 0, value: 0, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d", proof: "400050d066af91d3e7622d2e76360ae2ae859e393c199b390ee0ad670b0981c0eacbd8ea3ccd106becf7a58abcabc80127859a7db770835aee871803781e961a090b47d4f3d23310a8d1585e0e32271f4ed29f7b924c1ad626ae466d7af2f93f155b", proof_len: 98, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), verify: Some((0, 1)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 0, min_value: 0, max_value: 1, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 1, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", proof_len: 98, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), verify: Some((0, 1)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 1, min_value: 0, max_value: 1, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 9223372036854775807, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "02d966e4ac5a3a1bb3e00e4a20c36596c50f234fa31e7d1b404af1bfd6503ba854", proof: "403ea5e1ae4a8495233fbf320aa5f9195211063146d091d9ff9cc0bd5539be58bac41bcdbcec42adc8a931e82352ed90425fc599b90a31471eff9f4523551a922adab760fcb7d1f1573921c9d272af92c352c98475c053317cd4f580730da5e5eac15ac4e7910a0de5e0517668a627a149449f7f473a4a996de42ae02cbc0015df8b89c8dc38beebe2b27b382de1429a7123379afe1779239805c8c549843617b078a603e1262bea1dba7884ab71116e7b1ea22bae4a1adea93aa7ccfc3d7f79ef586d4c65a6e02a2472a240c4e1aad9f691916100d1a0c3f6f306c948a91e8b9903248a2d4906d6282ab0eb712e8151b5754473ffd4de7c4feab4b2519b185ab3268e16aa7016c7f9bf9f84d57754eaf468e1639f2080af166bb147d7d9cd927180acd0f5dffd9fc929ffd985678e6e92e298b73b4037ed82e8f163c7fe5ee3ffac5e06c06b5826296bce72ad4004f3e5bffe727f0a9edf9cd4c400a0a568b1626973a5e296c22e6138f9a1289dea8d17122387517508e7a47e939bd53244d27c26077fd1c8220543873c0cdf52357abbcf23703caa4f015b042dcf99fb2c42e3668fa420e98e5344086f4899bec4f9fc0d956102cdb6c96d05a7ce31a9f030e49a95c8462936821ec4e8b7ab0d46ed912c4b8d4d60fd423e7dd7e5b2d65b753edb2fb1aadab82769f5af70dc5329ea26d955d417bfbe8c65ce3b184424ce2d548800fe66dbcc2173d187a9b9d67e6040cbdd9f13d6131974e28fda7507ea92e199289b6cbc0e78dbeb4133f78689ed7f0847e4b6c745d2d5ecbc7060f2ee9d5ae062a686e15af4821f957f535e1116bbd9ad9ec818b02e397412255e1ddd51869ed792c0a595d05cb945b2396bf5a07bf64962c2b5d0c242411beac0891daa7c6bbf875fc1eb1cf94d2f2e9dedd67846d30ec1c8d30b4a7fb60601a9872b935f8a7bb69dd9ea884153160bd0362cf5e6bda5ea11d3caa9b5d1f15f2ce36a33f2b41472ca50819ab6b6d928ddfb6ce7fb50c4bdf82624d0ccf0408c498f0611fb714b0bcc75578be89034c638508e7ffa9e456c5cfa00814a409ccda5af33cd0cc1ed62c92c89e0e7aeb11d0134b5f3f763b5a98842ad0d1291b1c77e16ad75f7b1c200c82b874c15309579686d4d9e0b32f6f2d49ca4896091fd74d825c9d5d26a100366076e47d0b4a26f3af1ac8cab36aafb8e0b750a001210a669866b2d7838df65911c70fe4e4b5a8b5b67e65d94b52226adb30864492adbb209c84e1fbb5e35eebe5036aa34dfeebd5ccd79f3830ceba3f4ea5c4b035d1ccc97fee03fbe4dd28255422c6dc80d4104a2883c3083d5e07a9dc69c2abb156916fa105f36b3d4d78310f4ebbccc639f8e5d6a24c2c2029bedfae6414e3bc6c03cdb346c9cdf794b8b914692369003e457e857cd3b327229b64f0551d0dde362d3697f44247402e8ebce27e9a4eca6413e6e96686e4e47c12be2c0fd3f3ea9920ccdbbce7b530a4205e9b44db4dbdb04e59297d1e9545afc142d88e6ce3007b7dbcee90ac0530baadc88b4b8db8629f2336e5afc31c774da3276e8275c6057e1bc78f8aef27e40eeea7f046bd26f4789f1e917909465f092737dc83bac8b5e4649d889d7f8a92cd6275018c16289f58ea9c54362522d95f62a28866c8f57930615718111bd97c6a431b306fe55f63fb93f932aaa287c91ca930dc63ff05d66d7705cda7069bb45581c0e6a62c6519687deb32c20e6031591bc052230f037e2816dcdfada6e6f0ed51063a498c60a75c2a28dbc6201a227af28d92bfc366c311a64ea8f3c78d06abedf8eb8d2c91e9150c3e40a139838075d6476d5fdb0254b80a64db6bf75c31a922aba9511e80dc6f954154e10860c7c1a14ac1faafecb7b93df894d4a4f898640896858dd826e54341e63f1f68ab5e225d84dddb7adecea8f1b5f3dcad8220c800ebdfeb90eaf76f9eeae3dbb48d6fa274aa540e2ee943060b1051c94ab6610a23d50693917a8dfbad137845dcf9c5c80edb77fa7833bd5452d18f8b15a470576be016fe84b87804ff3751c8dc00bc0763cc11b127a8b6df2076892eb5a5d3354002e2a5d4ed1b873eaa817dba76b6b8adcc0b388286fa424af6d3cf189327ae018f2b233fd9a018187d69bb7823a83c57a32650eaee9749ec5d207102fb2ccc5b8e1402866387f18d3e1ea93c7bdd8d41ed8becf22e31904e3bd6ab2ddef8f39a6dc5d10dc957a3b2afba4cbae789a55b9a96f5fa6a5a9dee15c4f26fbcf9dcde0aaec6f414929fc42ab7ce24aeec8e89e31bdfacfe063d593d02dfe4397332814096f48a148072db6fa941aadcb723f5d78a84d595323d38a9a5de0e3208226b5e9f62f599b05e9c8be1317b66bd8218346f215413a80b2ff7b5ea64270157ac837233f69af8a3f800abe48eaa3c9b22611e6f228b23e24a358409618c39273fdf492b4061e584bf1511792f736a0911c57c6bce35bdb350811f14bec3bc04bd782c0c368eecdf4630aad08f8046888796b39c0b3b1a97b076801d15269b82689671886439b6f6015ce3d16671eba5527829fc96d70489b371c05ea0738c1d4a88f0b432f34eb207030d66e687bcba31f44b29fd10a2f0162254c265f66e7b74ddf56434cf3259b944592ff530f826eeed8b1c0cce30e22f4a7503cc6b11c3f242527d820f9633b0d2017f2769a26e7cb7186898f82893354a0c3865fd45e74220e998bba28d76d3be8e9677a0cbf0c65d7eb15e5797341b116c33cb13b50e3a894319e1bc0d66c620c239a329f8e3c90f086053a9b479f32460d22ebdc802a67313cdf8a8d39ec118849c388494c5b306c89ed01f1325e676d7d13f706cf62e92165d67d2ae4d758c934a9f4364e539b91e10262a43484e700318cffe09bd1295e1b6a461042f80607417689c92e7b9655eb3a9af774759564e13afbc7caf7891fde15265bbc0ee64f2fbc94dc2e2b663dcf476a01ffecab131fd7a2c646133a78bcc2fd95d3f0ad4bcb3e5c70df690d753ab0a33f90e45fe54f0650354c476a53348b10e99ee1aeaf724b8bd995b99f01c29bd14b7d554f1be1d3c4f101c0f119b464e0efba56646b4419908b08f7f0912aefa94cb9cd8394385af19adc9de3bdc5dd0f2d4557bc193c414e114cc3840b60012431a285db9a7425d6bdd38b4fa594f99b6b3a9c924981d5f5587b62676bb92746725dca14ac883ddd0a9a9c26febd2590f1a37f7c090cf25d21754f941cfa12c3cd61fe2c2529ea6e8acadffdac97894509b35c39e47a444e7299fe6e7a89a0dad43d25c47a9f742889814236a9667430451c157d56ab0429c030c05f95dd9b7074e520cddbfbc145398c8ec0f47214e9318775575268037ff4fcb604c5a2b106ad68209ed963f4efe7cf49cb09309b05e21cf2ce20cadcc2209303a47ff8c2ac704bb132ec72e1a3773c8a3f4fbe09df3b4b712f1e0590c608d31fcae66493230aa5ce97681cc5e6672d3489e7cb7af35691c196f2410f0cf4ec755706a74ad422f54a7b16ad1740f669185be99d3035ee9569a9d7b2f052bcaafd711370d58d087a70a6226cf7e62eb3f8b824595d8884dae12ad6cd8457e2110592ac458ecbecd07958f325117e3aa4b6675d4ab5c3c5852033e4904b7a5e77362d42225605b73d38267cd79a5f9627191c803a9812f1e625777a76d3e2ded7b647952b6e75a64f622d50268f6b08b947a381a56da6348a38f42b775279c3d1e8e0ad5910310f9118f65bf1da24bac20727f3b0225ea518918ce74a04728e1a715519b45dd32431f9683c8f81c91cb6fd237e73f33cb1bf421637614694b740d00dbab8a1dfe6d2317754038a5bff23ff32d230859d27885057bc6da7278fcb3eaaf5cc10e1ec95cd91343c6887268668e7e2b1e8a2a19523cd0308e1533b5aa105b6110dec5c950a2eadd082a27ee562b83f01cbad013c21d83f0489542c09d90fbc0451866ad53eb8dba19c84a94c3b51d7bbbfffc3354ae32a90ec64d217a6e43c6dfae84a4535f81d1c5d5e3a14fe869e606fc8050ad7cc7ae3ffba4b0c418e26917c1d72eb852782c32e78377f09a39c5168a8050c46ecb38b666649a1e8413a1139483b9d0596428cee20787a12f7a11be511155ede6b5b00bd5d2cf348d3dd60ae4d3ae833bf4b457983002a824dddf47c59a9eb2b49d38c2e986784693ec7ce16576eb4546ee7b2a31d0d5740f516f29127b17ba4fb612000b605be5d93a511192547334687bfd7a46798e29714011dc90a4f2d9592bd7a3f5b2e7d535af9e080544156e95cf9f4162ecaeb5732b111213e3f8f91f8afc939af8afa0e8b1c1ca907fb7b525fc75c61eed473604acdfa9898dd8423bfdade9083d117c3cdcb0250621d6f87d71b02e0765e1947a6b57879afeb7ae58c76de00f90c8c13179e4586a4c533a2fff45ccb9d42d29f31f2f135550da86d6f524b2c93580787d0255c23eb4bf167b49ed2a95f377100bf8577d9394de1d2bb4d9c894875c0f3f8e3600a0499d0074f677a015424abebc2949dde9e25e420cf0b28b22381055e151a1d1fdcb689aeac13a85c4bd9e417c4e2effc537851726127d072067adde09e84009ee226f6219659ac44ef852593185fe0f3c1e4dccc42baae11276f4d4cc2ec44e11bd0300bbfda66924b547d38344d95e14b5b120e036208544a86a4c0150534b928808d2da69458d36c89634f3b5c7334a6aced1cd7b4b579b5428c2ea3d1861f0a03b3508a1266cb036aedeb422cce18233ab487fb28c9ce8d4b4f1e2601004731313d84bfc1b41b8861cabc8001f3e4979ddd8259f84da0de5a10384b3c02e2ed2a30a35f39c602096a7367cb01299e0cc4c9f49484ddf4615dc24f6c3b02d3a7591aa0ddfe7ff79cdabba32f40f8df64aaa76f12fce24a99cd3921eb8048339e46fb892e42cea0c5512ff6198a36d61f0bc38c64c39440a302875446f0f9384f75f36020bd6c4585501c9610d3b89119fdde363887e453f070c80629f3e7b30cc3d2e54e2489551fe64aa563e90c17b2c7a1e671eef987c2a28c3675ea5e538e2d50ce585b1e01856515731d23c16284178fd0d4bb417bceb7f7a8e1fb6f15bf1ab75b99110801c43f1843ccb581008a7b34a4f0baf72dc4f016235dbc514ec6a614c41e9acdaa17e1c44a608e40f854e505b61a7e848a2b7b3eeaefc6cc80eacc925a993683557bbec53b38e7ec590961a763f9e30a823ea3695fa75ccafc4a2a2d3df07e3c5769a757906a6033dfb9d2f33af6453f108bba61021b489d0d98ee441e0c5f1e5b65c0fcd1a5af5f88a6aa1b7b89c47ad6ae6227f7f700f128ee2e4c53ccb2282f4b01a9acaa4d0acc590b9766f8d7fb00b30dc6e2ab1884b10e0cbe6b61718138938276ec547492fe661cc308d7f073fa38d3d336c8ab12991a43fa2b935706f80454061e70c0e7140c00b02baca302a2cc1295e326cb0f7867340b58b1a0fdde23815319ecc8cee58f8cb34bdc939a5d3de1bda7ce75c07276e28dc35147b743c4d335e4a152f4f582d959a76c9d66fada9bbcb2b5167398f9058c4305340d04c0b9fde7efaf15ec462a10c7d252f05d821d9a641a502ff34c70f5e2844328535b1d17839a2e254ddedb7a504be56a0a9704a75750af8e744cb007533a618e8e24510f9e77e963d4672a1cb4d452d9b965a8a0e05a48e79e38eb5bae2f176480ea4a6333c5f742c7974a661fea113650e06fd807acdb4df64efe1a9335bf1a25c84c97e830e385ba5eb05801e5c935b24a41ea5b2b8664c5d2ab9452941e29f49d08b2d2a8c71e844893595924fec1a6e3f1c027d2550655a2321f7284bd05d6b02949aebe96648353e139f356a07250925c8ba92dfcf7dc4dd5d1df0b44d564f969e071470fa885ec2ab5b18527eac50fcb2a7b0a98f568af1538c734a88f909762a540566b3e26d417876d3d280abb61359e67b1cb19db19b917fdddb231f04875534e375eb2ad066839bdf3c79d29893d8f450f6e9fde90c79f4e8738577e1e058a02859b82293460a6b0a1a940720745ad438573f2d7913d7f7acc072ef4a4416c4dfcda23ae4980c4818413530b3fa7d82a0db439a3239ae1aa52ebcd7e25a91b4fcd7982ca73a44dfb25b3e7d05bc0842b740c6f67b824bfdc496188c6fe0e7e18a148689488d5c0ca5a60368def022d8cdfd80a762c7074d95b88e8567469933076ea2deaf1247c05b7f6b0d9fbebce0ecb3eff39e9de63a929a18c531fc3cc7aee1a03b294fe2ece30143c29321d52ee42719d2d50a91de9208268dfef653f8f0a9ab6e4f5acb9be53e03b0dc6e6b25f0f3163c870153b46565b0e1119180d2d547e50bcc9e2b60dfbd7e6e55102371f1613cb1fcf2add20a83fd006d3315c3a9628681ae4039ff6ffe8e71461f5a067b8b604d7cd0fa232cb0d35bdb9568b991272ccdf31e73b5f8547b1f4936eab2280158b2faa5cf3f62300f66bb07fd0d8da8d57d3a304582380bce602589881a569eb4e7cea48eddcb2e3cd8365b5e9ad15dc707c0b7aff3f80ed499f7186cefb0f3654e3f9d056661c2e30d24fc9765c299b3f21f46738582cba667994ad8cfba3215a9de2c42a8c102ea8129454c5dce404ed3014fbb911cbc44907a0e8fc32305f3bb19f541321fd384ac8aedf458269e82a4dbd7de81d9ab44d3e8e1c301261fa0a377dbe33bfc637a21a57b22b4124bd0023ea735bdd3aa37fd9f3dc83a518e3d2063fdec36f3ad9f70398d147176226c1670611a04858281716d4aa2860828d6352677d55e87591f89750b21994a78cbba9dcb9385290b7c495a06b84d903bcc719750c4d0518f63c7ef637fc042042f07dd64cbfbac5d9bae3463d1fb6a52e5893b7d64157825f3cc9f91e69a1513c21022ab4f579ce82ee582d59348530af54c876c451b9e1d9b6ab211b1ef9d8dea363f291b926fa84f248fe3c4e33b50e6f1d51f04c560791d69db29e42fdfacb4472470072f86ca5642d6e258f15a2ba93a5f3d1b4ad3a3eea00e66fe3ac894c32631ec7e8fbf591414ee8c52111f04c9ecbc20aa14181a15029e3eba81a94f89bb87328a1d7d464f570563b17034550bd36dde244b27f58c230226f8053d1a46866f9eadbe533a702bbfb4eedb7d38a52a1956cca96160b720a069425aad787db", proof_len: 5062, info: Some(RangeProofInfo { exp: 0, mantissa: 63, min_value: 0, max_value: 9223372036854775807 }), verify: Some((0, 9223372036854775807)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 9223372036854775807, min_value: 0, max_value: 9223372036854775807, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 9223372036854775808, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "024c4996c27aa28b9d0017d756ed39a6853ac781df014e97cc701693e4f8677065", proof: "403f742777616a84dda9ef69c536be6e8223508e9a2beb7b521ae5a293ede5c8c734b4ca149977092ab6aeb84cc77cd9c611e5b3003127809d2ede719da87d53fdec73f0ad66d7611ff3f828e2d7c02c6680c72482db10efc2f2bd6a54ed657fe1ff9244877c44dee19a4c4c53d088e8c724fab1b213c741ed317d3ee0806ea18998cfec7bc1c3974d25ab992b236732f383125e5ad801112a464ed21d458186e05fcd9107a3bff5ce5398d4ff53b99213d6ea05247b85cd75834e5dc5e38ebdcf54aeafee8f2837bbd01969c28db28f35740768e693b3e65269fb929a80b98f91805211f1317e07da6ea2994c43cebaf7857f9e677f226660f13663fcbebd9f12a0117873c76216d843ffbb0cc6dc63da3bac1109730e3a3be689792c0212dedb313e3a8a9c3bc83277fcfc480312895e192eb2e869e42e2a4b006edb132b55e7a94abf7081b2f062d8a2972490c021414e85c50b330e212924cb0ca69077d054e03ca4f89c08a305e52941fdfb4d14977dd7565e03d176ed2497a3c9cfa2242a955fb40422a2016e2df135ab12a8dc72d1bd85409651833f01cdeaec948bcf6f35caa93e066ac06727499ae0ecb0d2a8acf4d62584895041cc518c1fb6d259df7e12e8a02c579e1fe7ab0ea4a641cce4ce6739b4ef31786bc855c5c80cb76668adbb96462e6cf51d9a481541261a4808d0f364988f13b0458cba38dea76cac3eac712c0750b5d4694c853ac8678b15a288562b18f1847378e0477428e6ae1336265bf622dfeab2800079d907dc2565dcac44ba45299a8182c72793e5188868d82f9ae0fc98010628d9545381162aa824b5d85812efc9294fb436c767ab46a375b2cb7f96de5f72eeb07845db67346ca3268799103e2ecf70717235d0a5ccac97331975cbbdb8ed76fb69a4919310295ef5495811960ee617b1588edc7a30aa20e47ef2ad07f250d53b5e5c3ce9f02c87541db1c2d2bb447d9634e17b624130597f10ce360d514b9d0f709cf752729e834cb79b7d7e8017a982db66eef388d35b1568a67f2663512e213ed16ad544e1f79933ca64dfb4d39b3488c8b0a15d7ec28907f485be7f015b5990f831600de768db942e7e54bfd1475b5abe78719cc06068cbaf493ba687499b54ce6204c5a975c224f31b728e28c6b72c18f3513457e7b73508fee7e4c7b6641b264963c92b08d47241038f7c070231fef7b51a073b157083c68f0ea1bfac02902081313db05a53be031f0aea7571347332a3fb886fcd8435e6fa330ad0f8c2757ace51a55bf3b8a43dd13edb646e0d583de957053090efa8a8bd86a8fd1dd5a6b07578576967777ed5801f3636ee3c0325bfcdab02f689c78c29ebdda55e00061108d7144e6882d8d445c41a2cc1dc2df4b3e656bca6c32fdcf0269fc3419aea75a1b952e0e3f306b9b4735b86ce67a65d4aea5dfd94ab4d34eaf184fdd7c5a93097807349884d2bce36f0f08bb316de8974d6c6ef43490d847d65f269454b4748444a9d5da0c3b5d5c0340f2faffd9781f21af99c7e59a17a2c860e8631e383604874d46854913845e3aac58d19e491dbce6e0da69d44974c2423dcfa01a6af75e8b8eb9bfd55d717f1e96fd748692cf89bb9ba5f9eaadfda7406a958f01a073c4e8c4da479d0c018896be35193f4af94ca39debdfe6fc272f98faa469bd63ed3da3949c278aa7a5e9012833846b5ddb005fe014226ad0ab44eb3a744f47787809b862fc5e7f4fddd3fce5bd89a79f6d11ba1d1bdd7c53b5f976f89308dd8163f52a05ebbe0c9e8e97e7db121fd845bea3ea7820b0f429d59403d6f405a8e8b149b6016cba1d3bd7c6bac50471fd7ed146225ec6d281e4583daef6e956085b12e0f0852ef9055bfa7b08843d966e20153bd35a7fd04696ce7fe67fee0cc7777d5f82ce612173651c8fbbfa72784c4c0ac14d5b51263706f35c5d0a125f650acb7a0929bd485705b786f6c336713fdcb4409bc988413c84883a6e8e41b865e23b9cbd6d93f41468fd7d7d898e73919ad817e34b883ee38fbf2a729fd59b63ac18b9d60d01922a2b9980f04f08a8cf9ef7b21a51bd4f30b7213f73ae7700b7aa7f53f19635256d90deff6f2a1ccc48cdda7f76a16ed9c4f4e6784df237e3f3f36ac1910a8a79d008164b006ce137e58430a12d5f1fd9e16a5e4895b9da44baef5e36a65a2efa889e3b28cd2514719b51e41644301e1c5183ea315c288296bf9d0747ab1d0684298c6cf37dfc6f9d90563872969c940fde48282d1925f83689e78bb7936ae8dd03522640cb60e82b94a37cc55fb7d1002a6d33bfb48e37d5f6a78f0956bb486ad59518cf711649027204387e606873bd59cd568dda7e2a0a87298b36febcb9a3a17513fd2e61c48df06e21992a26fbe65a25cb32c71311c1d143fec3e778222096cdbc4c54da55639e6c993c78a3fa2a4ac97056283d446119748927b739250fe3d4410dfe3fcd8299ba48ec214bb9977bf0ae21024d4f33afcb7e28f48b8f0e06af9ba7befbe8c65a26eb85bb5c24de2897b15b93e44e038596ed91c7f3c20fa6daeed9e0493242472b3023831070f5188f4f56fe7329f82a98e948bf9d22b01d2d7f5de4b0f61217e54a72f8cd32b81dc348d0615198b43fc8f19bb7656437408534648250795accd5585c14747aaca1a0ce64cabb0a2cf8107adb5c33323d172eff8d1c48d9bcec23da33102bdf2ea9493a42afc44f637a33aada911a79de4a7ba4a49514517769bcfd19038c47ecf1f07423ae3ce14aaf030b03eb1843f839684efd5ae1d345120e606bd5b20391f68967380c8d1eee2e64e12a680ccabf4d58f7a975a47145d19ab6ad22673242b0ddb9dbdc13200b77310e675c124acbeb422bf19162f6f38300a85846fab0b47d499efa3c09dc106245e3bf8a26214e43e4847c1d05dd754d0c5167a4042c216cb1c03438ec5e15ab85f984cc228a2e4324de0b4683e94ec2ae19ece351d74a60293777feb6e660a810a3ea8fad2d4762f3c3566c27b960d7eea76299757bd3fe2a4d5c4cf37217dee04df9d38f590c75e411ea192cc5d67a6b4c3746ab77c49fe978a7de133d0f1f23b19cda710bb7950c0c7ebe5bedf8b936d4b4669582dc40c3029be7758bc9500db5fb57d3b187b3dd084aa38705059fa91529a275d1c0d5416a25a947f6ab572cc5fedb762666a43623a572b963e4dbd1ced535e6ec8d10d425191420ddb6a7eb080badee414a587a9cfbcda6237cc1c692d7dbb17b48ffde0205496831639843b139bcd42199308e6da2b4a3aa9a6d2a416ee8a8016270e6de0b9fc89dcd51ba0d08cd4c8f43a02065875a4b162a37a1b935e8787897d3672d886977832aaec59129f8d4c03fbb657c9493b84b955f7719220337865b9db4b675c4db4ed51bf27226d08883a40f2b9bdb660ae497a9dc3df82a5e6d630c8973362b6e7d87c5e4ccd40bfd19ff8f7ed13d0fbc1180a8a69d219be45d40a09496f8b8d2f3bd7127c3d612e12018a5a680787c6d614623749cdb4298fc847d784dddef2510b0c65b6c254f1ae9757264d45b0ac61c3adb2e33e1b4d94575e8f51abbca53512ca5e3e60c36ef00414494c77469f92f5531c48ac1288c076b3f4c67e23194c12dde0c11532f45052861eb1dbcaabf723d6ebfbfd8047e91062c10a1ced7b55bcdc606716f5ead8d5d4914a2bed0efc050a65f808b8fe95cb2dd15bb20deb25058591d81e82b5fd32f16b4342fe9db1048c6f2595cc9ab83d12936395557e5face791246321cd200caa274a05ea84349ea863ec55a25aa348cd74b07bbb335fb7092932152197a567bf987fae581093b66327242206d37d3c93dca50d80c7f93cb77c097bba7eb3de789b3ced5a4db7c332a732fb7037cddfabf3f2edf9b25acdcc8eeff1f83d189d2f3a11152aa5f16d4e0e4ab7c738795cc42ed0360cf6fa1dc5dcf864f3da369fbfbdc5666afe9a0c0b94b3f7d18d36a594503f36d85114c5f053e0cea8f9febcbdab0327352e5d9c2133d6a0062857bb6bdf1473404dc6d6b7e1b7885849ad1cf661514933b49b00b52739014ca128e333e00d611b6d1bac375983c2c5a7b1c576c6100a52b180c0898554843319d4aff1fd6502209f1705729db4de6c3e7d7c04047ed44d7242be93bcac5d87d827bccabf5396aa7750d2915a86e0da2684b78046cff4d8e3d4dc48cdfab83d8d15e1e3265bd681b70bc5a9c2cb3e7ce26f7264a39a4b967a8b0c5ece35937acd9a56a9ffd7ac192e93e4b520be26670bbdfa3940f99824d772915b5a688738fbb479e9d2ce384786d6d15ee8e302de41b3083dbbe1cea337e108ea96c506227ab112264b686d2d6e1140b028b49321bd8e39663e9fcd5edc7faa202aae115b221552ea64dffc788aa24585c7f2c9bf9d80fa50c91135676f4433e2756568e52ddead4ba7a833947c5c3518c4ec581ff302c1f362c2a6353eaad836ad00a77a2a850f3c58179271eaec93c3ce9730d17646e904cbe694ff31014b553f5f4752cf4cf3dd1b29653f2a4c61ab4750a4e129551418c5c6c4f128900538c0db8bed48f8a51425a416dbd832170f23094ee333678f2c89b14bf39a3127ad0e48074edab784a62927425400d5d6ebeac4fcecdd09e24f2f2e149ad5d1d8d941c2f8a9d956e141458a2ce7ea5faa103db93dd28d6fba0b66cb9d1dde4d3db4469bb1d3225006edbdec7ceb921667772ede8d534426929d2f2dcb68e88a06d1c749160102c5d43b6b5f5b41ad91401e0002811f814eb64cb3e104350416ed219516929273c0248a27944e4e2b2797c414d215246749ec593f0331210acdce4fc6948e55244017e4a2d3406593c06bb2b03e8ddb643ca37b27c402e6e276a097f2f1dac3423681e4b46f589b92fc1239f2b4e09c00f7bbbec0d7e874b52513f482a5bef01168136fb906e45274cca4398929c318d55ca4312490e599d6e18a21cca8b33801bf7a3aa24acf5e28cf3c15cae74cc81c34582dfce96adadb3c07b6f6c10febab32d1538904ad90c17daf1e60b49e2b23a577f0c8bad7dade158a86eecabe87ae625dce3fdbd1b3364322274ee73da53bdcd47f4da2061605c53e5b2e0aaed21d4f55e927a004333405755988d94af630b95d69856914a6c4534ea567ef28cb88a62838f85cfb136fed3ce9a9a4618a4310a330867887d6034bd7d50863b53ee72fe60c5808388525e1b4f2962976c3f311786608af865c18bbfb3f911f4d1dc5f244688ca88648b13c6eab0ad7b49619b081e505354fc84e3a5d80daaa8c2ed9c2647dcc29604d88990f25deedf2013039131ecaf14eec304edc62fe0f3ad1a7b919ce23c9be42d1a3cf95d14d330b5f3a3dfada0d54bb1c7ada3e10e8b3616de3c081dcef9e6d0c4013eb5b6a780563d8e4db5370887cc6d18bee0c7d33f05caaa8abad93fa3f0bd88f5b3ec7a0446aaa2c29343664928d6cfe104ddf44a178c789e8c53fa9e04363fef77af43aa71bae49097b76b00ea37dec1097c2abe43fe10bfa561a29838ac1d2210634c82cb7173cde0d333e433597324df428c56fe8c16702303ba7fc801570b0472491a02363c1b5854a5a08cf197edbcb1b145f80a8947b09c1fd3690583d27d028cc0a6e6e08aa966c29d9bce8c9a42565ebea642dceb33c8eca0b8621efea5198ec70ec90606479d51c0ffe9b880f84adc8d9dc3b3de08d4d465690826e3bf9faf88981dbfd9ce4d8eca9f546de16aef8f553637b735d5a3635f7e6bdd37a14be01e991925d5f051e48eccb02e358a101e40a6c6a7dc114b9f7b7d1a18fe366b67efc23847a94230b6d8eebbafcb1d113c4fa1bf00ec5494bf6ae9e4cba9b5dd6f912ed8d9d9c796dad94b965d3e8259dfd1cda608eaab115bcb88a0f7037cccbf5c3f94703941e5dc765381ba6d3f276451f68a5e7578a5dd914c223713a67c4d99803a60deff5d45ee04ddca0d86204f5001148af35be8b59852cfc0e436d1a3303bad8e9d0af1057384548f5d73503c96a13c37b0f814d3e686e69c2cf32d091d550bf5ce74d6656227468018de3d24e4ee55d7eac1d981e791d74173b174c3668c2cc575ee025a695ce59524d1b10fab23e67ad29ffbfe43d662f2bfcd066c9c7d55cf72a3f996b00ee31fdccca3cbcdb8e5a1989160bd78fab262caf5a6d545b6669e62b8d32382975cb8406930d42fff2c6aeabec3a35c451901e7d0b1f4077e34fc9c8c8899e0e6b0190504a981cc0cb0af91cfcb479d062cce9397eba829d822220f16b26d8a57b11f21401d6e6f95d952425bc4ccf8aaf470eb497284b77d8ad5db918da681095ade04cb2f23529ef859072a2c52892b6f13271fa148e4a0016297207d7f97931b04cce79089a87544dd54d19ef2ae7951d7996a2028fa6e62bdf956479f1fc57f8c5f908fc64036bf39c99e80f97174c05a20c7583e3d88e5ce5e344759d180402d95b40e5150e9bd4127faaedc640fa0682bda493a68df4c1e0d4f72e5f32b9c237c89192fdae65bd3f413b8e530d80ba613f27cee327fa2a5465239ef0d8fc387ec1323948948da18c82e2a7da4fef6c71e8650a2da50f71ccc3a9a73469ef683788666604ca822d9a06865840648915a7daa32370b373f4a977cc7842818b47f24439943756122da1d0fd31709f5ea2c54b983739a3c751e18f2bddf955498ac947e438f90ef7b3ba792fe9f9741ed1130de1f3c1f2248267087811b8c169763c3c858122f9455b63e8c3e32a181cbe7ce9f09b186064a35a887fa96162a64b0fedfb474c29bca8cf1debbaf4106c5e4ae402592ccc42404ba1841f21673cc58254a52e93c9c48db99add7fff90577fa09109e6875a9567c37ede9b4ebef16d431aefb9ea5abba83039ed7da5cdf60c38e9451b2a76ea09e29aa1850f0d8e46eb6343481d9a65b24012fef9fe4558e29a2c0f63e8766d5e8cc1a1072b8c5286c9e3f35fa62e0a366e5d7e5e5f24188c91b792e1fa969108be6d08bf4ce03e634ee2897ff0b0d439d68f36e716cc082f563f2830466d90804a83d37479544de5da96f865bf39247098ad94cef1d070c549c51ef028be8b89758c2e556c85d01af654186878730f6b4217135507a47817cffd046b75e3e9a4ae80d66f9a15c2a1e9c2fb9e6a20536c1ceb5dee2840e0845fd447ca5371b0178057dbf5ef52bfa2e156a7fe22cdfe6db3039d95d7e441b476c5bdf1857c7174b376237224e421b30576517c1de2a3f66f81fdb5b9f44f", proof_len: 5126, info: Some(RangeProofInfo { exp: 0, mantissa: 64, min_value: 0, max_value: 18446744073709551615 }), verify: Some((0, 18446744073709551615)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 9223372036854775808, min_value: 0, max_value: 18446744073709551615, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 18446744073709551615, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "02189faee53689c0de890e55390bb24bef26cd104ad0e7e44085018852645e2d4e", proof: "403ffa6d2f011c8dfe7e0c7fcbd619cdf5579cd2f5533dd4dee69a076f1eaf735412b0809efc3f9048850a693e850e21d2b3fe2271f6740896416fcc600cc2320df8b1b73adbb3ea1e508377b6c92e9a3b2e3eaa69e59636db9e1dce5831f030b3526a18acdc8563faca3f91c6114dfd30d35900151a8d5c23e3e46753737e4799291fe4f389f92e40023decba8ec0fbc1760befd5505991b96c9b9df3708345ca77cb679a1b862483d71d8da74fc3acccbd4cc488c4287838815d4247e03b94d5b455f862942822a1b01a67687369a0be1c56866d81a91da472b29554462b173b7ddc40aa8be60ee8640ae996e3aaa6f6e068563a35eb9e8b3eb3e955d131bcc7d4fec2b72317740fe6cf74ccfd9e7f19e7613165c1a9d5463ef62e5ce311c05eabee6f7533e2e74de07cb579caff134c212fe093944494aa3d75a7841525e5cc652b39c5c8b81568375dd798782a643a58705eebb321fb438a6c00c67d699c8dbc2feeb01651b4b6b2fe4f30e492da2fc24c5fb1cf73ef4028bd94b1a231ef4838049ed213090e7e8c2904230a8adc22b6479e14ffffc3fd850d532322b943f937d989ccae40d5e3fabc229ec76e1e24e1ef32b3748e3fea8ea99a3066c7b7fa782a6343e043a6aee10da47df11106264fe0fbc15e076e7bd26641ab3b24b60e64977889039c7af7f582cd978ae0b1289e29af391bef0c8bda74088fae31cf5de3e3dcafffbb7b48d2087c0d0a41d6940558a13db63e1b3f3894d9f9b2f7b91ac12ddbe3ec1f1f79a6ef4bc632a19440b10b9dfe3a913e789961f4489eb2a28a7932451894b9fe3b96ec85fc25d14390ad09d27729679a4adbe4f90f5d77c5a2be4ed9b6689e561fb2ff2153cb5ea648bc478bbdceca16da878ffaaaffd4b67e501a5ace7cf2fd9b5389c55fd550e132cbcd1eeee3050dc30c7a371b7da6e440a56b5fd708044222c0540560e7e970c5c2122c1db45707a9c632604a4a853a16f8bcd88977aade61b1cca9b3d196eb2ec443a8cc5c02bdfbb2971f3ccb9d7f887105120727934fd9c44959c50f20913ab156510567ab4275b71aaae8699fc3b5b716455e068bb361275882a1eeb3643c1bdd2c4e2a2363a71d5f526bb9fe9add66c7d95dd982da506e4e86372ba2ccb46d7f93bca89e5a001f88d90b9266c943f82791a53e7a0bf86171ebe005eb79f9e03a39b482b4c179aa8bdceea0773461b2c9616aa3942654fbd8298c898237200e675eee37e493a63786c3b6b7d114eca6b6a97f5a56e063373caf5f28e973d2ae33e47150935bc1a165bbe60541b63866e81b31636dc59f4309365547a82b105f104a5776a63d4b081731cc4b7f5df67e70f0155d3908477bf0495c50d066e21ae34f6c89d168a7feb0b862bada2ebdab62c3de8914f3d3957c3efdc393c0fff3a4162665f7e3378d2661b4c5f5da027043c9c4b367d514eed6dd1ee36ef4b63e465a079be4a2cde1e2f170604b7188edb2d35a245beee994ec4622fd356c2044cf89a48f52df9e79f6fd89fa0249a9c844bc963a8865dce527ff919f2e70413a892f4d586490102a829e83495ca5ca7348fb45c189e70061390fc698710dd232c70a4a95fa381c99f684103b987ed9ec2b65eaf5463453a551c6e0844dbf78df748f62642bcdcd1ced481c5344a71cd8aa55789c3bcea2decb3989003f68625d496d1b83774e066b20f4f796dfcbf10b5608370b124d2aadd92eceb94bba4dccbc51fe27a2883a382b33e4ea0e41cf6b3a66634e03f8a9aa014561d368a7dc56dd1bc34e8aaeba6805bb0d4a678921995c3b0d8409160194bcf990218080b40931bec57183211473013a4ffd5eef5a410a9e6ae2ff7731154708190ec556535a32becabe181a5b32ac1a52d2b2af5b945d6441e7dfd016d395aa309a2dfceb4914c8556ea2573d5dab55e9742e2623d44118a76eff39c2e219b7426a33b357451c36a29643cda36c3574b1ba9a07db2c8d314f7846395306cdbb4762bac4ff15476789d968fe6c8af6a632e3e732ddf08a31cd59e67ac5fefba4920bd44d6cfaf413644ce799aa89c956acf663e773aace65a97e63267b6db3cca99851a403c52559d281d9f1e1193c3fd4d670a5a155191dcca448d9696b9c4f32647999074c58d03250c50fe8fb7536c168aebc5e6c73082639b1863a4f7098945fc0e902f0d47872a5239bd509499e1fc0aded87accece7f5ec5dac0d0ea3e4ce80d0e49d149605428ec120cab73526e4cc1fd5cd6cc56d109fcbfa1ce3a4e5886f65fedc59a6efed11a0221f0353534559b8894131eafad449a159d42f832696ab472a81b0c5038d8ad88daa5162eea76beac04884c87940067e0f0495c6dbe2619d3ef26c1fe3b94cff02821932df0a444ebe8be37b7a0a5b9de0195a823e3cdd2e09993494a2d76565cac79d59c0e7f788ac3c55c3c1b95534ee9fb2fbae2d6200b5922e2e7a58350b48f230415d8df3eb171d4234b475e22d27042cf8cc6bf6c13aba29742a2ff8baa5a9d6e83e0c250f71564ab20e63635ac0a8021f3da83f05ac120dc975f0a9adb5b0a83eed22bb6dc05812bf099469a63788e404873b16c8399f6da493d42008b6ed34fe9fd961724d767a81b0fb8b4178d97228b4b642fac259cd792d2885576a2e3a39c7b17da2a60d41fb33554d5e8b00ffbe1d13f93603d27ee6eff8802658e67b70733100222b43e3faaaca0cc41bb53ff7b5b68a10234ec7e6ef77dba5e65524798bd8292b21e2958c4c1276ba19dbec2295b6c92bb84b09b4cb596f99c7741fe8867de8966d4c72ad569904084cca7d7eeb86a5daf3e9c7e3d38327d77e382b59d9de1a22d50242e7e40c2449ed8821ef64e42d98fbbf44d7bf66bb225bfd3fa8001ad5338a6dbe8a65887d6b0d1fc160c8f7a9acefc247e9e3097eac05bf75363fb2a602452d800b683f0a9e8aace9fd3066aa36d5a94273d55e3ab05e1a0ff70292778121ac7f0b63df73d1a6aec949533560ce44591488966d7708a5ac0487daac580b46fd40a9678dbe99e3126bb14e472b793743108aa79b6efc9865de5276ba460f5278ccb2d18fec04aec9ace4e1a341b8e6cb24f71fee86e4232789d25e8de139442cd798e2ca2c97ad5ca7ece019bef5fd67f351fd0e631bb6daec24a4ae063e380239a732f458972e46a3c7ed7e24709b2dc79e127b695bcc289b2f3f5c30a0bc055dfb8dda25ab742012a2551d75e3ee9e4abbdb24bdab2e61d958f929aaaaadcb0ddcd807250118e862ecc4ee47bbf3b5e840aa13d7ee53163114df7a6b2e2b349457e8b4cf4ac323741553dcb03123ab29d23bd063bd880025d2cc6859f3ee272187f0226214b0a7d2177bc05348abbea1f1ad9d75cea5fd81da08aa9ac7af066aaf1e92050c065b9207997db460e62b37b6dac411fbca94eb68df062cf0226e2d3cb6c503a96ffb3b658273a0d5876ba3c0773a5856209522e658c084d6784439aea85716c8eee75c1e665b505b50c0a76c6d258bda3ff8843e38844c14902025c960ae72aa58d4cc07061375b81dab5b726937ef127465c9783b2eeac26e106e5119dcfe4abcea7aab97e86ceeb9a63c2cc8ef765e9f73ca719eaaa22cbe6281cf61365121278c71b0caaedde87be7b77c208ed86d1b4eb8e5b4b957e0b1407adcd9fc670c4248ba1e85027afa8dd6ab4bbd36c038d08ba825cb653e1f4a257c228568daa1a58ffe9b50a43476bce33b50d40fba00d4e1f2ff62b6b5a74336ab33a72e6d8b0d3c2631d8d65166cb456c9a680114d5e03a6d83688c48c94c9e2a440113380c88de51a213d28abfebe3a1d3695ff994d4be89fb278bfa283a1005c384a26ef3b9c5df00c63e70cd7c5649816eb54459a6c0e6204277decd41f9bd920911a55ed75a76aa2d85e472386c1f53ba93abf302e66324c7adda673f33b7d5e42ae5185f0c218c378be019f098c122e1182cce7156c3ff87a7318459da65cf3e17a51801878c0c8c91af0a2e3b805f977923e37e499f3bcd9262083b222dcea7e17185468b6aa023b6966839f920ca1fd99cb3441c0a6d5094a8a8946ed5d0338baf2bf9e7fb98a9deef8a371bd56e06a5f412e9edae064ec1ca2884d9ef80ecba557de77fc2864a00ad5a65c2df8b376e5913ff8d3a4c65a26ae73baf22c056ec321bdf835d90762d78ba8d5e28906fd0e457b60bea013b8a31bc631e03a3535c6eb73a16cc53d71c9e5d3c174cba4b9c7aa36d4da833c9b1caae45cbba01bb82ca3b7ab4cd2f074be969c88638382105b59ba7ab3f35777b43c04a1068c8e43e91f1d11d0831460d1c8f15f7c284e3672ea5d9e80e989b6d63a32d5aa54ccbbeda4a43e3e691a5341258dc20bf2e645b719f1a175430d8ab8064fac70541be8f23f45adb7f8c65f46b3f7c57070a69fed16cddc5f3e57c46c5eb8c681d0b292e9b5df7511016fb072fd3090e0e294bc88429f0cf9b675de592ac02232a64b5884e71e61a623ad4528ba60ce20be68d8d4844a5d8d105103863c06abc3f54b474950a601f04f0c4fd12478810930cace2043d8b37da1ccb0197720da8a4f1ed58355e050675b3b5dddd30b22eec60793416b3e38496142e70bd214a18db7429e89d6ea587b13f92a58491312b4aca18015b9f27b18e0c9b6a7f211619d726f0be9d3233788d2af5916e1e08387f1037f4e115f3199ec8cb5d250e6f65fa3e02400e0969579db4f914716c33a0685fb78b96eb859a45cf58c59b0aa7bcd417061c7686268bd60b4d05b2f00ca0946fbcfea02272ba332ac1b67532d7318b16a794a713dbdd0835d203b08e681e9a3b15aaebb3cf1982fe851de87ca7a7df5a205ac18d652b95c0264c666a67739738279ada17eeedeeea8e1de4d8fdb201255b57f26e0e5eed63d7c432103fdfce6caba3f0c03bc1bdbf945b9eb108c27eba7394be3b7f5bfb2d39cec9a709bb15935473a2cf435f899badc0ee5845be05a67a3f1269cc801cd9084e31432e5e8f750b28076405b33bc345d1d0814b1044286a4be6c28417023718a03287cd937e59e23d79bbff6fc05a5554172ec026377ce1684709b387a96f71c6d7468c6dbf7c206ccc4b28d216bfca2f886aa338af3ffdc9805d6437131902916d592892b9048a7a3efc9496f69ece0d41bd3b6c657d4648500cce8595e0694d51d0f91dd25d8b1857b3732756498bf6feeaa4ca0037bd1064104bbb5552e0b44c8f308a23c8f3e08c4fb559ec03fdd993a9e162f42039899b25d615deb4df9403147b3e4cfae8ccc042449131a083e5d2f9ea29bac29c974f0ad906c9073332c8bbd8a23e63af00b5ad68f5ad6b0d3c1eb05aa789475f9ec5c391a333673f6b0bf67bff1a14b4bdf15d8d813d851c6906b5487d4fe013d9cc88708ccdcacbb6ce178b858fa7364f034762aa187920a4f8499b8639ecd41a698a2816b954a7aebb0bf9fca4579d64ffe08e9ae8056c6ae859fe6c2d45768583e8737efdd35e1236cb827be93d878c05529bab03073bc3e17d5fc66b65bb7d7fd675cdb7454b5521f355d0a0729edf8ceba57e7c7eef213b440517af8129e3937d2f97004e3b58d02573aaa4c456f088f4b0bea91a8377f54270a76fc3ea627bd2b5fb399b9ba943301f6f35a7a6edf63b5d47c40a69c71e68c800850a4a02dfc263ede31b8a39eb4fd63d4d3e3353560419637a96f158dafadb9eeb9173473daf2ae8da7ccb755dda1aa514b85c97c87d76bebebf8b71f01044d07c568a399862ae28f73add9a2ae5aa4d3e101b6507ddb88983d45db6e9cea1b533e2518809aea8c3bebbfcb15a04d49f2d8f0707288909edad6c148b50773451060cbfb1e650a027d0a62615c9ff54f4d10d344bb267946bf849ec4ba433df9c39bc11cd860a1a1313105d2c00a195b2d9a4741e89abbe401b31def4bcf0f1f663fac6ff30cd6a5f69357dce5cd19f0f3800e8621109ca115aa5ed0c191f46a26a2627df27b9ab12f3c0bf7355b8c67d42e54c89790e62b1afe951b4f8a7a7452601d622086b8267866dda16a47f18265187edad4ddbc6699d47c982e95341936eba3515af451ca942ebfe0365ae6c7da5ba38bea5398d18c3e0e1daf8afe0cb2dc947e1ce0df3eb68523e6bbaaa683b91815a5ef87f958b1d2e19d1be8485100d4f8b414ca42e8853187bca3776392ffb893bbf40b29d67713fc1a0234819388f5900d160a0b97604f834fe8483a0c1ff06709f4084abaf168add47707e1d93296d2fc34f68059aeacd9a2943f6b532e0719514a61c7463c98f805bbae686433d4ea9553ad81b3ae464923c51e797b0095dc4d557616d6d3ba178c75d129746f017e128c942af84f1bacb2e154ecd17ad6d14675dde9d128cb0ea119efa3ea1fae2db8a22453b95285c278b35cff94e48dbbc73f0b9f6d0c46dcea8a43e0dd4e4900ee7d82cf51fb61c3941cc303fb79d8e3d1df18438a6d4e57197a65dcff21d63bd1ac1896bb79bb43ff350f2052194cbc1019b2965c7c08ccbbbb06ff0b9fe7bdd155e004eb2889b568c0f82d6c8498656bddb25a6aa08f8db994ebead8d5ac72d79d852439b6ee57c71c09ae58645ee6e2bef95a555af59c20f8546b9773e269a350ecf0243c57ddf75ea5e768bc43f7d3f424877ad077955c5b574cf1f464044ec5169c88b540885e57540985fbbecef9a691c645a037be4a63a57d9c32d1d3fe445a428ab00db3ed5c696463acafd3f4c7a351a01b30ca7394015794ea59aaa63a0d7e687861d72ffb689df2a6d1674c8e3f38ca3204701c89a5d48084441de684d2958302d882a42c271a58cec1ffe7c9fa64f10ccfa303ac76a64abd72555d975910afc5ad51b12cb04ac833e9537c751e832357f4aad85024537733f2057b5e83d3deedd8c98018ec47835ff87d5b3743b44aae6244767199f4dcbbc2f4c73f46cb155c9812a2e3b5f1296cd3f0b8a3940a39c7a325161f4556148a7ac29cadf4afd8d38db51c346ca372bf197e4e1b4afdb981deb9e57866b10e49016a32ab7488dd14fe34632821212d019911968ccef37e71e6eb2f5add2fb7f2cce29f023de2052534d9711e1280f1cf2b76d025a9d2b94b664826b344532dda12dbe00de631c5780e8d791d1432210c5ee0869af4e5c939c5ea94faba1cae2576db7dd734e170dde11ea46ed2be3e57ce591e1cfc61b11c3f69159d289b0781986e7cac20d7e1258942bf9503a241b9eb847a6ce10a53c84609488bbc6394e48a9b7cf2", proof_len: 5126, info: Some(RangeProofInfo { exp: 0, mantissa: 64, min_value: 0, max_value: 18446744073709551615 }), verify: Some((0, 18446744073709551615)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 18446744073709551615, min_value: 0, max_value: 18446744073709551615, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 5, value: 5, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "0315b1827cad5bfe0968e31afc53ac5a0b83e7b523321a32bbd0fe0df7f1b13bd4", proof: "60000000000000000005229c9b1d9365bd367e6c4aa7ee8d14801574624fc12920277c98e28482bd6426e7f3ce2a973e5eefc9d0647da5b9b96a5be88ab8085b727345d32e2f8ca877d17ae08103d36abde85225b73de5b0b2d2b1fff84f669e000f2cb5b1ef4bc821ad", proof_len: 106, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 5, max_value: 6 }), verify: Some((5, 6)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 5, min_value: 5, max_value: 6, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 5, value: 10, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "037f724f2a728dfb94188b52c9829a9c3dcdd7053f6418dd427df28e87342ad412", proof: "6002000000000000000500bfbf2a0db2d3a3ac0f1cca831d4fd36e2826f13bb293ed0f35f09ae389ba932bdc70c3950754987ac23e1f0a0bb2296b7cc58c3a05605a3b444cb3495fa11b7f719300d2e759d69a09f818c3bbb2354f08c3f0a6851b9029efacb4a1c109fddeff591cfb223452c2fc8e548c2f2c1dd763571fc3853aa79906003bf254cd61cb3bf298c89b302115076800c10d4cc0a94b7bfdff0ba5bb1e412fa6ea134b92d56df8b8624644e87cc80ff37f271cc2c9e6c8f65dcb885356dc55fe0ff438bf40201035fc172b52e09f88c341472335dc2cab3a08d57909072e26a57860b09c2c73cd2ee313a33d08c9da5097f65d44b6dab7f225ffb79da5a92cb82fb2dd2c27", proof_len: 267, info: Some(RangeProofInfo { exp: 0, mantissa: 3, min_value: 5, max_value: 12 }), verify: Some((5, 12)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 10, min_value: 5, max_value: 12, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 5, value: 9223372036854775807, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "02d966e4ac5a3a1bb3e00e4a20c36596c50f234fa31e7d1b404af1bfd6503ba854", proof: "603e0000000000000005ed738e7ef4a8f1cb14874a8e4855a1f1b4ae02de1b769bf4749757a41d9004d41a9f6849d875696b0a68f12e7928d34df4ea6e445014f2e513aba6b8530c951b41c0bedfa84429e88b42e76bad0133acb820a5afdc3dcd71e0d46d30f6d40cf424c1fa464b5c889d5d639f00fd3730fff27dc37dc087f0bfc58604d4c822296b045db6b7b59e96116bd2080ad43e6d30f4466f2fdbe47612bcb922c7237f998c7159ee6f81c66fbc3f367d1c6de0a06dfdc10d01057e1eeceb226e0ccfe74d3a186b11f2e54702d083e73d6d1b2778a846485182f9e84e8aa26f4ba8f848d46742e94fa07ddc84615866f0d6e7123c904be5a96dde4184fa554b458955324eb8f9781b86a84bd7c4e1dfdaf5052f8660b0882a4fb832325e733cb2189823f38e23c8fc5cf036321b6be347c9ef843b42360ea2ac265c255824c75877a67a95abd53bd3111bf3ff6a005cd60ac2163c7e516e1a215a5009e002d0bf0a4cd07cb8ec73f3f3207b9b18e9463aadb1d6fa532804fe370ef64aa0610222bfd2565543fc2c748e7fbb60418f422d5d216ddaba95873dfe071746ba70ae76b52c055185c07b89878e46d26e883dcc01ddf00c87bea03e8c1117ede4bd567ad9a7c266eed0850b2bb68648b260b2bbba7d4d4c4b9af13b208d67e65faef103eee85348ceb3e0a06960e0f3114bd8a9937d7cdd000fc53e0fe70b67ba8f2b1ecd07495eabfcc3ec4d3ca63fccb9349475e742cd2f337ba4f26019a8b6f6981346c0e858c5a7217b331d6e8de2e7ad4a52f3d81f92791a4ee6360200ee97ef6acd09cb660822b8b07fa3252257bf12c6863c826a4984be7734198a3d6d33ae8a18adaecaebf085a6a92f42e03ddc8460119ca447177d536b37b92fc8022ce717ed29d42c7ba89805cace1e741ce665e1035e7d2d834af81c153e445999abc72d4329f3840416d2b847ba19397917c4013b28e41d8318485bb577489545293f7a0c938895844c5e408cf96d7b1c5798316d19f0aa33854be5def0c35caac18d415d9d5e9d76ee563517d79f783fb30b5ff0dc78e2c81b17dea852d1d283cc31fe451f28d443ef14c12d6ce828e6e0cf17a5948c1cc9b8845a11d667601a4025a66d86d43ec0d0ed55c2ed9e0eddfa20eaa30801098d30b6b4a907e2ffd9454ed743479cd761bb684de640c438225ed7631623bc63cfedddcda74780d323e9de5c50decaf5558ae821d56ec4dd64db5f3d908acd1a683a08710934cd321ecaa64f2a02ac72aeee30ef1b1fbd4e2f7de7090d4b95c2d6e709a9d803dd3a13d96e713520d88a934c38375f89237e15d4f436424df46043c6084a475263b0b607a10ae0ae0424dbe4ba7b32c1b5716c156ce56665d14c502a7e1341a72a1c5a308c07d10049410253c4af98152526d548d22b76bab129620f286760ded6ede7a4e05c9b289be121eb04e79ee51558ba7783165a51de82b212ec6e14e8c335865626c75b75e88958bc203647eff71d3369d6039ef87253253d58ece2d155c1aa85869c412ed96702d30a4cea4ea8d647a71c40aa656a67507c77c825d760b001097efb6da3501474834494ad0fc3904cf13be25488050f0172ab9acbbc01373f695f95d5c40087423a701d10f9da95c17d6770980782ab78c68799890c0ffce933eb602e97b9d077966abb0a20a478053d4290fc8b34655df6035d67c11adfa53e59467d8317c91c0b0ff628f836a43b38973a8100c3f52b1db21ef4895bd31c4d1b0ffd02ebd1420f5804b940d377615a8776759b942f59d759385ad48ba64dd26c29b967bb9a2ab6bca8cbb52065753c57abfaaa7f97784e4312708525710edd2020ce271c9134ddbbd37817a29d21ac4f9699d67c5a81621b9873767724aded5276015496ad5e7548438c512e64b723157061499470b75c7324d31d22e553f5b90db39ca9cf09a177d812035a402becfb93656e532d42fafd396eb8352303abbd723740d8eec74c235a0fa3b23a13f24e17046c55e59994c32032bc00122802757e19f9cba7023961c273c175921616aa8e73b875629fa8587d9ff43596353931cd6ada350381176c25f25f83d5a6084d85b2e0f2ede4e02e3b7fd86ca8205f76eadbe9ae24c5b833a32bb6b99207cbca0f8122e9f4120c583a3744f3153ed44f251b813735ce4f505323ffce0050f1e2dba195ae1cedc2ceba4d672134a98bbfe03885b3d163ac6b1f07b0ebc7293377e75358874b4ed8a9515eb12ed6c4d85e549d0700d3ecc8b7ef5229afb443684d69dcf3a0c261fa7564f57d964075613ef555de0b777c5f5ef585c98023a8999545a06f01bdd6d13e527ba4166d66dc4b6ec0365b287eaf48a07da161aba81f8c14191db95cfb2ce9cb5a96140c9d1b3b9ae9f398f02aabcfedeb0a63adf0f9f8bc9a7b4090e8aa1a236457f45c1a94a1ee8c43255861702f4b4f4d98af0cd70165a47123d1e7f0316696c23eafeef88164db15569647268606085fda252e7363078888895b1a66db3ecd6ee46f2ad0de160f6b7baacba7b9aa43ae15e5675d006822aad632290b7b7fbcdd5c47f283d7891776fe080d9493b22a42c61188e92269b1093c7e9643131fc3735be92b93303e16acb32fda6ea70eef555ff217e6eaf81857e06ef8c4965b5ba6f67984163170cace511040ddc864d24461009635613fd23aeeae13f3320c82e6d2ce84b6ee15264faa8136b9a5b83f85cc29a82b850deb556beda9ae270af1a9ecb26109d1faae14f43c7c7860ebf6ea64ac1494a5705bbb665af9ee8fa7df92632c6da39fb4b7b1e919d7ed0caba3deb96778d6984d6fd21eced4aac097ebba1374f2a5828da4e36556cf31a1e8c77cbd3b9f5a7554f14a87bc4e91039db71a47ad49c780fd98860a5f0be90965e0cb95fb0f1dfe929e4b49dc4e16850a1e251cdb4400008dd48d1e0e459f11e83a7f5ef00474237528e70aaf33167d51e5c68a94cb8a9a5dc83d06d7ea8d44bf6b477eb4edaa4ee8298f51b64dd564940cfb31811d5a8aa8482f87ef47e80d91ce40ec7271cb0efdaaa10d370b48507b4241f7979340daf7761e051124148aa74ead42550daeda7e56611ae8e90a2ce791618d60ef443d037d38727490544dc93852e1d0ff77e3a692f9561ad240d5e6fb4e5e453a3c8e517e22549534a34c8561cef7d4f9fbe6618a23fee048c01571545617eef08bd5cab9a9f87b29fa2e5f5080b3782066b22fcfe80393861bd3a94290ef19c6d1fb3ff239ec9a8b26f65fd0f25928c575aaf3a8d246c665a4a5da0c50da421a9c0f5e749c2849434cde5b45cfeade00bb25f6590c10317c4a7e51079e02f89a33f63fda8b64f13193989c7d982563b1fdec65aee5b8216421583a64ba74c4028e63045d173f6d3a1173c6bb054e4813462d64b0fb5a8999921721fa3121939813dbd3c85ef99baf8025fbcab851c9e62c82beb671bffdd1c35f23f067f6c496ee3729a4964198532700e069eb57dde2d2ef7f47cb487aeb1098b1d8baf89bb9b910e166ab89b4163a29284907309286f4ff25f89b29cd01aae055001f69540d951ae5b8eaf11918a7ad03ebd5422bdfff71d4eae40237649f083f59877b5ddc0b7b54380eb57a4a61c36db57019f0f3c6886dcfb597ad82a8d5cdfbec4aae5952c1c49fc08983da81b52cdae2a2a212e6a4c0e84912e3329e979a57ec580e7c0b5b3f658eb523f1e6928711254138ab8ba72d8bf80353f89af4b0d1305360c2fb46ece4434d3e00efa4524e83728f2faf3e5293e51b6f4323d806b836effcc35d12928d815219d1039b1e4f306b0088e57f08d19eb112ecdd6a250bea85f68db19518497dabbbc073cf703f13479d21624d619b54cd17bd0dd72a441e452646033deb7e73a1524d37032c3e0a09f806393d1b92c7bf611a114b4513be3fcaf79bdf3d92471b2fba5eaa7bbc5688a16adecad06e9d14279190b697550fed90806a14c5692d85b024c74d671f0bbcf16475575dd2745abcc0fd0110f870515848034eadd7d70338da5c7f435d68b42844478e9eb1b33f4f1b168aac7f9c9ba922d91eb789117294c62824090038b6c25fe7df1f56115e7fe5dd002d652757e8c5e5894185231177475e18e55ac1e7580fae75f3c65abef99b8d02c67a7d46e852e2259c2b636ccaa776a1f11c45755d62faeb4b8148b45bdfff840e2f3cbab308f8dac339c077a37aed1d1e2527bf4c5874022260933327b6048dc4dde26d03f0e72da09f6d2029641314de2cb6ccbc3d93b4c855e8188d6b824aa0f92059194e4a94fcebfbc98f8898ea7630883044d34047629dd3a9caf55d37e36d1674f51e435f9b85afbaa94072545fa09a7a2b2b43616071eeac0d506a34c26597e1535f95b49c35866ff31212ed4954b1e6eb8c56f39b8a2ccb9dd295fb3dbad5586a2ce2c7fa728f37a0a08de13ea4955ca313244a401a911b15cfd8049c9ec51ead5ef9c6583ce3dfdd705688aa3556360881ee8ffd5291615fecfe2d3e9b9f4fe1a27844fbdede8494ba08ea6f570012dfc5b1077584d863fe74eff1568901a0b2e5839b4d9746df6745fc3cd463d2097a1e03ee304401de49dc8fa1b5169c536116ab07e49892d749c1eea3fab3cfd1b5b723abb3e7df8df6af66e92ff9bec0fc55a97ec63c6cb5cb8520a97f2c7bbdc35681919aae44357c361410af882951a1b2788e2bb262543331e7caedba85cf8e13005ec2d6d5e9fa21504e24d145518a1b3d9730050f5a0ba684662c808faa09b90e9e2a5dfa4c52bf1c55baef971e52788a9e645de4f22c90fd9a75e589553faefcf113ada717a7dabd7141f85b1dc964ac5ab8e6141c6f46a93700366a29e14b6aeeab15a5384aadd6be818806e5e2c080cab9e33d278beba483c9314cf1c302b02cd3c3bde6a1022336f584671402b6f2a5d908d88c30dfcfe9579a81918a885ecf09220386489e6771f26f008966b13dd7a7874763558c880d4f6677af9a4c6b8f84149d37d041d45ea7472a5947bddb55bce569548a8cda40d88013835404faf856053a3a16b84dfda972f098f651ae8a26d7bbd1d91a2be6344f1bf4db0d41f1679bd34f1b1c29ed055e432bbd1cc77458d9bd8cce618b3948476843f46f7a3751abc87e2ce7f2ee3ae802656538e6e08bf2841eabeb2d47550cd8e61e0f07aa01ddb99f058e081ae9b9b437628c77a9000cbc2c4d90e3ab6d9caa0aecb3d1b19ace33f40488f1909f134f762bc6109d3a026a1de630f434e5bbbcc189c3e5d3f5826793f6bebe2e563358e27e9c676306b0732680526325b8d533b0179531044960671d4eb406165a2bc80e34971f187ce93fbd95db0a9cf8bfcdd3f48a62398cff6fdd2155821d5f50ece411df65cca4a3cd36efeac12f94fc6c589b5add48ccba8fa8b202f115c3c8acb990f71016a909ae16ed24f538799ac881f2dd4f4d02c771ebd0d0cb65f917bc40b0c2e918eabf53b9cd34102141f0fac2d0b454319a7ec063dae2521f35d73f7f497fc390e42a3fca7a18552d7432da103b65fcbf2aecb88891fa79e30c69e0b7ebb2c8041b3689e886270ebafe9958850bf9c9f63ea54a079db687d980f6bd9f9596948814e1563140fda464128000f2e0823a22d0a1eaaa1dfda7c55d39948dd3b44d413b24f683e9e698b8f58bd306512074748dff53ab44b29ef0382b0d08d9d6ab8e60c638c22000902e01023da1e34250593047f7a281ea4932034ed30fa03c353e53abd940d40dfaca7008d2fcc853f126d4b8027448eecd4ca307b04436a735270ed2206fc5df90e6251a15bfd28a56a45f720ec71706efb017491bb2f866b4d11ed9588302ee1ff97837ceca7d66cb525190921af3fdf4620d0d77141eb3bf5d905182e995b2eb15b101d497a9c77a62f9ac5bccd0e0dfc2cad218a6812af08568e77b795522e488c6753a2c0fc602be7456e01bddbd1e595ee4a3a4ddc2e45032723e9429d8760806a3be10ef912c8bba630660821fa1e7205f49953e988e0b3d597e53d544f7390140ba3b49bdf2fd4eecf7f87ddb00e61865372c6fd2800274dc9798797f2ea40f0050a4d8a4fd2f033c1d370df6203282614967dfd8b349c67e21633100920ddca7f703113c49eeaace3e395b860e25643654b70a69740e1c2fb16bd82de95d7f49d12f830ebbe787084edcf21d41f5444d7c7210e812059c0ebcee59615118bcbd4dd0344a4d2c6be8d7b336888460d37236fa6655859672b8fe93273403fcab44f41b4fa4cd0da10f2103fe609d6167e26d64b59be566de8566d7eb16ec2c94d41ab925cd28b109c72528b740227d704b396c1e7cd9c952a28729988baf42164eacb97d36cba3bf84671ea24ac7a72ba2eb45451f9bd6b2255c47d14eec255ba80b1791d3a4afcf364c4042b4a962916c7928418341ceab722bc5640090963da33bdd680bd1ab8586bac473cd73556e230761bcd00bbb88ef248315379b6efa1298385b5321c454e7c141b5af72cd1b4a07027a45b797d9ef88216e3dbc54626481a8a8ce99719ce9dce08b418c47e24af31fa75dcf6cb8e3239f99e313feb0768705d2f2ff962974b69f609dc9cabfdbf62a47730ca815d1298e73cf92ae3f8e7742e2cac63c5224ffd4e27e7bc834741b072679b01fb0a5aa0dc1c47e7aecfd82f12725aed86c39e0d388a6a1f963e2a16be9bd4a7ef385adcfb6681a0825e05e177c27364f86965a9e4984dc1ceb3bd6f514c483e52ee0f757757c02807abc96ede9db7ea2aafcb1927d2159ea3c66e437b71e698564b5cba4ee70917d109baf20a109bdb09e4bba378c5495ec3aa643640fa74d69f8f2c90e27628932d6a9584c88885f6da7887614cf13184cc28c0c054fc22bc37a3220dbb8e9293ced912e35972a2581c8054657f2f1db66f231e60cde8d4eca0beddfe36520e8841a6900cac4f4264d2ae0db88b7f78d5a8bf579083b7a5c14c49c56e5c3b9fda465b3e90a1a23c5cd34cd99dc8d0cb302ccab9ae84178cbf0f0d5a7df069a68090087dbc8cc0e7cc1d4175ab328eb4e28b6591b33a7be4f4626fd4529a4245cd16151c90e3fc5bda9f76ded621cb8affdc3c9ce548ee169a4ca0c5e56c5a6d29ffcf25586e95facc31fc4ec67680c32d0d6aaabd7452b7d3138223f492d4e443bd17a", proof_len: 5070, info: Some(RangeProofInfo { exp: 0, mantissa: 63, min_value: 5, max_value: 9223372036854775812 }), verify: Some((5, 9223372036854775812)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 9223372036854775807, min_value: 5, max_value: 9223372036854775812, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 123456789, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 32, commit: "03bd973ebdc8582434480faf0208310f21b08811a9e7d0dcb5e6dcf26221013718", proof: "401f3d218c13c92d43b5c0a64bad9b75ab73f512f7c08446d4146d2337eb87bb2082b6ea9fd24ce4a22ace0ff5acee8e87f76eef88c8828e01564f67fcb6b0c15abc1c26cc7f9bef7776a27ae3f8ce6c77a942e216c2c84124b0ce7b843edb99fef50272a793fdc276afc7ca65334b89d1d90afb95bb239b0d1f8a19151040607d6f98f8066c8a0d353e7a0a2c15891949e59fe3a9c727b7fc6d2cf9b27b7bbf6bb3b4aed18064b913c4b16eccc24447b7ca9b797bf4b43fa77deae22621696cab4f210146aa3ea17b798480a18d91551cc8fa2d80e59e5eb64804cc7e3479bfa1f7eaf909793ab7bcd5d4cecc8be29304f0467d978f5eb0f48556d6768f718e905506ae2bdc1e02276405cf241d1036c33cd1468e84c15738b67cd3fdd2a400558d39b6fdf3aefec2d973e6acd060e32e1521fe9e641da5adcd33b561bf7c52d5853fd1a9699fecc4cf6a075fea0fceac71d81d338541affcd6ab89f48c6fefdb62b7b54a4a3a13cc1ceb6cde235f49af0d2419ce8c15d707a7443d9c5ef637149c0a34097a7a70aa6cef83225c544e5c0841c4b5e73d07b39fe41019f570b0978f385bc1a9d163ede477ec0f14339af5fb1679ae36e84c4e99794fcd23f1139381816f9fdaf9c1e738d97b2ad3906716320b37d4ea0a7f16adf1cdcba196f7c1bbdeb593375b8e1252979af32f67e7cf20436ec01efda65b09d26b823f91ddb7c775e1b9b2073c154136c6fc5f32a94f5039e729ae20a5babc58fd1d3b7015adc7b6f87c130fac835ec30962a46cda7c01515fe19b9e64ddd8c51e201c0a586ba471cebd0500d3d33371e05e7bca7ca899bb0f41bd9f2875c90aa86340f46cc1425baf9f2cc718d9c273f10e4c08462db79e898a72a54ffe3e221a7e74782268cce35c01bff5ebf629ef760222fc9b4ec43fddc08d5fe91a5556d36791fc22e4f014304c45c508f5e53d7f3b762b8e64dcf0b34a323be22d29df259d49cc32063e7270b6856dd7444bded6fa5dc1b22d23a8edeccd8d19c183c061ce39d603809bab62080b4438221da17910d7a5e31b02592311ae4d849c26bdaf34e41990924215e992742c9650285fc80b43a0c992a31af971173a80cd0b9c6b0c6c71905ed6c186cac8d9d0add2fe8301e70d1094b43ed6ed47f2316f77205d80328798afcd14dbda5ac5dfbb067970a294d25c63bc4e6d0f18bed59786bd38655b456c8aee54f44ce227759a89d34db04e364daa0f9be59fc710b01d1cf573bf546fc899fb693bd64dfb6614d9dd823b7c08a9fdaef56c32156d710de468f342d884ae0800bb838cd13e85d29efb5dad0a12774cda9f0f5051eabc3c8d15723d43f9953e9869d4cbe9ca8371da89a8f3e2358ebdda8d579f1639ca3dfdde9923347cfec420049298a9d72dce00247ebb21ec6eda6aff650ab83a14cc58e0410f997c68e2d74807847cd5160ad89881d456c35d1d845fb3fb97671154f1b8a9019687719423b68c2077974cf886356d838135646f685aab9aa4c1571effcf2d8b1abe0be2d9f354411c36909ee5a8bed5681c682bb1c333c5fead90e9e0a48c261d33e91460ef012dfd76a35ca1f5f650d84a3997c786a8d2790d630b07325f1592b75393e7eb2032b2ab38a86483e59dbf5c15660d9b3a7b2c2c92f612b5c3f4a1486371737a7e0110d0046ff68867f2a54b8286102e48c7e7aa8e0af65ebf1d6eb4b54102be9b36f0e383718493eb9050677d9f5685b9249c70651c23d1f157cfddbeb5f177cedcf5aad8abea79f381a6771dc230f094cf547aed80c0b85a149daaa79676594a21c96ff51f7b153992851c00dc0f6b4d6d0f0c63e1504f8e1a15709eb3467c20e844800da5e21e69215cb6ad127c4082a0c73b4992dbf380d055adfa68ddfbfd6d6607e1a45961233129f403eb9f24ce58b185e75213203e6d7d19d728e06b0838c899c98fa9c57fd90b67d3be80e1aae6449c7eb8d5c5e4929b3dabfd754a48116dc78bf539450630f707aa93b4a6b48cd31cb2fe70ec5f2770f484d5cdc6fc197b221f3bbac9a65d5062738eb3c74269d767a598d6c29ca7273e16d3a2ce01430f84a86e08a4a8d865ebfc7643a885ad344eaec89d6cac2f53e9c56578f33e2bcfdb9fb7704c24786c05f34d9c75f0cacb6cf607d77d94f5179b24d8b300d448e5244fe4d3ae23daf945f4fa5bb8994f82938da60d186b82c997ee536a540a67c987fd86459b2583241b1b56cc34b6b390b9da2a407ccd857bd62e733a150c64b845e8a788d12d8bc495c701a80e07459012747e4a377072556a2ff099c489002ebef7320c87b76f458fe0e064c22a16cdde5b44f14a57426f27c499956404355aceea98f3d5b30db465ea5214351bbbc95d4ca21a98db4fc494278717611b93dbedd342a94426522a98e573fb9c83d62d51aae0727a0f10a4820e2c671e08811649717c9d86a36a1697f69b3241f9dc271dc49b1c191fe8c4e498fa842f0e6afce61e4c0ef6e50a10c645703ce68f2fccfca3ff403b275a24afc7e98b51a1d3cff2c0ffb340612ae779c8cc2eaac158c628fcd36336d1214d40a691f5ee1dfa5027a6d570381b1698f36964dcf73dc80b98153c35154ce7e394810616ad23106ce40ffc1c825b87611cd7d6074818a264a516eaea5673a38e40e477fb1c036c054d953ba6400f291cc6300f95412ac2c7261b078d630570f8a932093bc1a9f213242090ed0a7d2fe0c9edcc8180e6e116fbd5efc327351a422c064e0ab460eef309d39ecdbb4adfc9dc409c122c2681f1126d62c08d9701c1b029eb50f919ea7964c75268dc79e16445a49943ce179bcf8c6bede47a562048ee5b51f5bc5c0cc71e9b37c8988f2884c56587f40a42a37542f3e29235f8222b91777b0026a659263f26d4799c467fd865d69598f59b5933bf39958d4ce7e519c73ca7921d8a40fc9fa537337ffa60be9c0d1f5b07d65ba75b02410f14c2159a595404a641a2307e592ee1cb342f2eb1b0746ad6a951ec2985d7aa5eda7a1da1a96cd8d13fc4927466223b53f0f53f809b7ef71d4a7355a080534368689d87e78a19f6c0a1c20e8ee69c285e556e630807cf3fa5f744500a7a2b7d88540092005581ac4034d48ed61ee86ca96a51cd50226f239c8c9a4694fe9fbb30a0c396980db052a97f4742a7f8095c81f2cc4b9e9fef1b76553a79b54577dc28d3ce736c63bfab76cb0be023ec9bb47549f68a8d112406d6f382fbc77efc3c35e14c4f89d3abdbd334cdee3ef88cfa13018bb1a6e7f65323d6a0a5722c8ca5de451c76d3892b45ca7a22dc96daa981af2cf5db857ea650cd58c2f75c9bcbf9f8470affdac326a1e46da3f3ea7b2fffc271be2e82b5b60ba93e1ec620af4b0a7f91c324d266f2e1456ed69eb8dea7f5caad4e10a7de6f8c46243992e9a13566649705d4aa7cdbea5e7a461337f5189e85768fca3ef6daabef8ca4409eb3370682c9b1a33fdd4fc48d2c42f8cf36d0a4f48d4a290bfc25d8cd27ce07087f50ca4eb630f1dee539ae3a72fbd715d0b77360780c21cebe1c9b5ad05bf90316fec9d59aa05511bf85976f55db86fe4ea6cbf2406acbba5e5a891aa5e12d9297ed54a6e6c7708030edd90162ba", proof_len: 2564, info: Some(RangeProofInfo { exp: 0, mantissa: 32, min_value: 0, max_value: 4294967295 }), verify: Some((0, 4294967295)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 123456789, min_value: 0, max_value: 4294967295, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 123456789, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 1, min_bits: 0, commit: "03bd973ebdc8582434480faf0208310f21b08811a9e7d0dcb5e6dcf26221013718", proof: "611700000000000000092601c91f3c0daa3a47e6570764121c3bb2c474f589f264916d20a0a5ba6887d971841a51eb976f651b6abfbc9354f997eae90939dfd82e480497b0836fc416c3bac8218ba7b1cd11e312411d6b7d227dbce72881cf84d6059cc28d898bd5c7740647289882de87cace9a19bd3eed8984b7beae2b4fb289ce17dd42377c7d7c64fd105fef57d5f88a938280012e8aef4c54fe1d582d28fa76850ad6a84c7140c132db39a856d4495eda337a1826e9075c99ce0541158d3f152db100fb3d57473b067c736a8b30055ffe9d3e3bbe219fc27fc38eca0b70d4e32da3c914ca2af769231db8e804c88186aa9e2cfb4e3c6c788c3fc16269b5a7d6f2f3b17c8f614084aa02109c1bd03f8ec900bd86ae974b984db080f127a60772c2e4d5da3cf7faa0910d599c02be5d78f58dc356a12879d81cc04a567197640896ff6cd3774fa2e5da47a3643f776477fefe2bb6ad744c16f2cc5aa22a3e64dd639755143f8a0ea7cef827a92fed1ec080c2960047c5b3b69b1553dc2e201bca48841a9c152d0b46b96b024445447cdc4215c73dd681645f26e57ac97843ce6e2b846b8926030ca8bc3595b45d174299c076f2918e492579c954f6d7c26df7e056200a3f5f5d83c57438e397b9e7a3a3fe0f3ef606f5c2bb903c5a8990b45ccbc4c32e6cca06933a177f8c07733788414c08cf028c8c301cc993e1664d2d1709f7bf9025bfb97365f2d46802d8de083d5377f9bbc8ea4426596c26bde51bbd96869b8174107ac824bb09fa840f4bafb1c4e533d7505223db1d9984b772d545efb32f32e53c0d564a691dc1f0b540140ddaf999f9e5c62cdb9f924393a52a8784f08ff9cf703885d146a6ebb0fc04d5af706a01b61ae3275e00f47a51315c214eaf0eabdbb75ba0dad909d2ea322770eb7f266582720df622b88f41b4043ac4ee25a30c20bbb5fe791383defcf3f936ae12deb0cead55ff5b0f7b9819f69890f443d491b8db2097e6b991d890c0b22e35005b4c85e9c17bc98eda9a8fbab2d8822dacbc54c199c8e340712fd3eec1b282eaa5d5ce1e648a3d2dc2689c84483634c15411383f18bffb748f30aa40bdd3a089fd3f51f8b479eb49adf3972576d5eabdb021dc814cb623855816efc1d5981e521c19b4c7f2217149ef14595decbe323ecad3f4bac1677465d49781edfd5a4b93f8fe9680b8eb41ac190f185f2351bb52f165c93d78ce31876d6eb2688b26bf7f2e7bc430e1587398a10b33247b701d8e23ca6676dde6bd58020778b454e713c7832695c9fc8dda1a8ec1966cd2184e8ac4c9640a067b548525c929c82fb944001c39518d70bd4ba3710ff36d66876a7b68a6777493cfcfba26de3f445bfde985887d8a6c26e97c012d58e94bc20347e3b94068fa7f22089ba5d4b49344bea1cf404ff9cb63b039fcaf2ac84efbb783f5e72fcba2da286d9ed0bf6a4df6596262245433be3ddd74bb6cca7c9db14ce3f43853577251f04b3c89688c3e293c4006f0d32d438ce15c6415aee215a26dfa8e181955f9ae52edfbe2a2af79417d3efee89c870d01ad7796d01c6862894fcf021b8d16ee1300333b466513c85b18b97a07832c28dff3799ef852e65ca6de977665226b2f590b686ad796b82e6dfd1bea15fc971880929d825ee3ea2951e005a2ef45ee0dd79cdeb549a23d8247e89ba9ad159d9440dda3fbd1626da5e08e23dd7eef9918c10218d8c65dd2dd81ca0165dd6820f7aa1c541154d33933db23047ab5955b916fc0b9a8c561fecb2bca6cc976cd9661e32231169981b07aeed6eece3f776c8ae689ba97c36b7243eb127a0a51bdd500b54d2f9a932b946b96e7525ed409da416e73d6f7c3debe82337299fcd652712247703d73af2ca93f802693eb4756214129fa15d2bbfcb7c220ee4ceede240d0a553922219a6ca509f016943f226d91ee24b9ab038109ccefef882baeaa63b0b15aa6513a6848a60281e2f19218e850952a73e945da85e1837d8acc914c7f2763594c8b095ed44aa911e385b2c45a9c84d43d4a3b17e080c943dbd2b00a4fb7046d806e3581c711463dcb9ba32519f8dfd01aeb9a0b49dcc6ce0ab5814404512440b4a0e02e76b340dcc20951577ac0783759296cd0c91e5f7d7956684e249751b4fb68c7ebff971a2722ac11b4ab855c5fde754e089f1658731a4ec62e66e49fb7e820ab1621d3ee8f6674d700329a90e03e992f40a45510f7883db0e1c8906401b6836113221f153fe01fe57238ee4153af812382b04895c4e21457464bd3cfca1aac6285614bd62d8aa0a16e2c0df42760eb2aba6ace7da1e5b0bed5b9bc739af6ec92850d553d2cfe358b35767ac21aa7595f3aa7389356e52105d9b43fe119f73eb48040b9178b79567acd13c87183864c2fb4c76d57fbeb431f85356a45034a4f09ba804a8fbe5ca0e1de657ae6664f5463d9fb2b437bd6d3c6ef1cbb49d78e284b54f1e9699309a0b8b638d39b7cbabc4affd0982597be80ba5d9e14164bd0bb6c3ef3ab58b98a27d042a603a829c5f55a421ada31df7dbe51a8e5db695150737d724725f586dc9f99246e341622ef4201dfb799df4d6580df796eb261a96e61c96f9cc94a0becc151bf3d170939c20d2cecce54503530c411d43e86753087f9cceacb780fcf87e9156658aa3ea87cfadf486360693b43d5b5deb109f212ae550bf1a759a98ac7d85ada111e1402a5d07f7c", proof_len: 1932, info: Some(RangeProofInfo { exp: 1, mantissa: 24, min_value: 9, max_value: 167772159 }), verify: Some((9, 167772159)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 123456789, min_value: 9, max_value: 167772159, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 123456789, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 2, min_bits: 8, commit: "03bd973ebdc8582434480faf0208310f21b08811a9e7d0dcb5e6dcf26221013718", proof: "62140000000000000059de01a0896ae2d0df729a13c93ba7e4d8d320fc3d0a9a04d52e45c21ede3396b539cbffceb835a538b789e2b69f72680d40cfb1f7f17ee29247bdb79859ac54c41af2a3c1620afd9be46c780b84754c962d1f2f61f9447cf2e1d9cbcbe6207d38fcc6355c950d07bda0f8ba7b0acb58625bb82de5401afae9353d37d148f94526e6d174af58c94f5b933a32d5f26e5b79184614556e793e27bf4f3bbcd7b1feaf6d596d86db04df9528af505ae12176dd8161e0bc114ba290c1f092a7149a2b57ccf352b69af3e65fd3d6f747741d905d972fa3159e4a77454b667a4188390d4102573d2085457e6b931c81734cb4c0d57deb6167172e2b5730040da62517bd67e5c9254fb684b8851f04b2e121ef823ff875380e2179d081f2f7d8798aff7df4c5a271cbc569452631a14fa57dac99f40f473d755c0368ebbbd37366e4916e7a6238a9756363c5a5a13f6ab2eda175bb43bf5f40f45ac9c6dc481083c9103ab4927a49dc5a31bd3e1b111d48cadaaa47e66aa1b27eaf35966e74ddf117197664c6d69a4ee1adc55e91af14f7716ce7d4166f367fe68a82542c756c0d0e9876b5ae859020038ce6605e4f799fbf0b04afe830a4a756595e62af9bce2fb196abd252afa9acd09929542211e80a4c37dcae080e24128d21c5ac0e0d181f67d3cae5ed2372c33e1d7b12fa6efe15f6170436fa4c648b27e082d38ecbac7d28b0fc866b3dd66d4a92927af8aae1beea38da98d70c6a2ebf013bec904dc2926af8be029fc0a548fcda5509a11d6118941b6a8054b318fcb1fc13cb9771b7243dbe3c707ac2e175a65b067ccda9affeaa128216a3b4c3d39d247aa1454ffe6e7c10cd0206fb961ccd6369424829fcb92b31f17c5c4a4eb97292c4577dba7b40f909bd8d2dd04a38c36e401bdf0615717fe9db18a935d2fc2c7161c59bf3c1c68467b0337f039cefee130462c43706cefd8906a0252bd7360961ccdaeadb4fdec625b4a516f6e7d44f2d3671329d92c625aa20c1c00ce093ed8da55663fd92093c469e4515f37b9e1a3073f5f68175576707e6163fe2843906629c1fd4067c8365a18bd61d1d42547501f0c0f150b52a58ab9f04c229b017b00f8f19977b59127bf1dda5c16b9991e6dba626b9ee13d7fbccb53c88d51c77848f90cad3d110c82484616140b5a21d4e25dec77cb59948ea0f69ab5fd646e2c446c629da8f7053ff4c601350b456345d74bdd8e40a7943fcb31e842814e0af0903c193ad92cbca0c669ea3b5d56debfbbe5a91b1749e0b6bd3765086b09f15f85129c9f9032a105c5640c0ab94f4e01c4b70d6856770999b994c575668af114dcaf5208c2c2cc1939f04a9c1a0bc68a7a80e2e5305a44ac89cd3a044777ede47d8733c3365c333cf4d522f5ba73c17271d27f7917d35db68cb8d131ccdf7a6b2e598c146104bc5af6f5a4b0dbb4d423b116b953b39a69053aba34cd4c22f09d205a84244c4fb08760bd399e14e517c015cb22e1ebff88f5e7aadfb28c94051f9fd7ee91f024824ad652f7f0c0b78171dd30b68ffbbc92351590d80bc4cb5a7ae4358db988be6d5e99cb6c78b30697d4f10e12510971fab320579540fa368782aa84df5207a7face2dab97766631a1341228760825ea793a19fe607bbd753d425323302959a5241121f5dc617a110c937f2c18feb943e8d18ec05c50d83fbb70e7a896b6f9a2552207828d8ff3d17828055b30dbc2307036aa4bcda4253b66b426bfa8baa3799d9a5b86857f588abeb28f0eaaa5b5b276f61437cbba2df88a4c51ef281b2039008f1aee6a778a8ce684fc5f333277883c19b34f8b73775700b25ef05b7cb967f970a5919e60cd449043d1ad28a19ed6d3dad808a6429240ec3a37b5be1ef7a800bfae0d836c75722fbf99791f4025e0fd61debfe392459ab2d122540c5a3e3dd67aa48008597882bafcf9afefc869651c37469d2e3c45bc3bc919ab99bef64bc3b9a2d3da6456a032c76e1c1b1ffc7fe6829094ac29b1e1e04de6efcdb5ce3d2fc4293ca9214e4d177715fb949d93e63f0785ac961f8676eaab62c9287943c2b53fb3ee23831f995fe40cf80006a34bfc9865c8e969ac92f28b56e5cf8db2db7ce68e33c5c98ab9c3efd3f92bde97929cf9556264ab2aaa3d7ec137394e92b932fa74268c0c066124eaa56cefc7e3b76691fb8c2888d735ea4a50133ba38c6b4cc53976d6e059722991f011358b7f1aeeff9dcb43fc3a21407fd6815394d74c4e6aead8b29b05da3ea56f7fb9fb8d0a24ccee18bd0053d1656c89faf80e76e6dd76280c8e32e2dd0cefafc555aee936b0926331fdd4261052de95d25dca928d9f2ed9a6c93288c809135fb4c11dd9b6a383f679986082ac51229a367c659c1d232a276efc19245", proof_len: 1708, info: Some(RangeProofInfo { exp: 2, mantissa: 21, min_value: 89, max_value: 209715189 }), verify: Some((89, 209715189)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 123456789, min_value: 89, max_value: 209715189, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 123456789, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 18, min_bits: 0, commit: "03bd973ebdc8582434480faf0208310f21b08811a9e7d0dcb5e6dcf26221013718", proof: "720000000000075bcd1571b71514d9c4fb0c3ba243828e15b5432c54876d9f49f48c16a09c9eb0a36171f80869bf84144c6294620e884f3f78d23ab630a20bacf235d35a7b569500d9a55e970a5cea017129b56647a4191e5927ec1f9163b45b74e01fa4732df74c1eb5", proof_len: 106, info: Some(RangeProofInfo { exp: 18, mantissa: 1, min_value: 123456789, max_value: 1000000000123456789 }), verify: Some((123456789, 1000000000123456789)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 123456789, min_value: 123456789, max_value: 1000000000123456789, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 1, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 18, min_bits: 0, commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", proof: "72000000000000000001ee7d674421ad275137c4ec336108172fb60bb613c86852080c7cd9b2041b336f3171e178ffa40b972ae0901ff04c1e0ed4d514c3d848817ad304bf9f29f171ae9392a309fd637093312599fc936c7d3601ed4fbe7bf4afef739ef1690dda0f33", proof_len: 106, info: Some(RangeProofInfo { exp: 18, mantissa: 1, min_value: 1, max_value: 1000000000000000001 }), verify: Some((1, 1000000000000000001)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 1, min_value: 1, max_value: 1000000000000000001, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 0, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 18, min_bits: 0, commit: "02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d", proof: "5200fa4336c54ad98f3e2a8fc0e3f06fd50e783ab7ab5b6275e7ca8c47a84332e09bef407945ba68c83d538cce27d426d7f7fb4b57b58c12ed31555d86fd641ac7f69ac91350ae4369d99b428b18a769c4adc361224b75b1e766c174b844bdba5261", proof_len: 98, info: Some(RangeProofInfo { exp: 18, mantissa: 1, min_value: 0, max_value: 1000000000000000000 }), verify: Some((0, 1000000000000000000)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 0, min_value: 0, max_value: 1000000000000000000, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 9223372036854775807, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 5, min_bits: 0, commit: "02d966e4ac5a3a1bb3e00e4a20c36596c50f234fa31e7d1b404af1bfd6503ba854", proof: "652e000000000001281f5602203d31e02f1bd6e29b3307d87c0464acfc76f34f113cd2f92287dc9ce490826c7f524e7f01c689bb2184b9c3eeb3331824823a745c28dcd4d89ef9e9ce732240e259f06f0d73b29e1117fd6e3f89ebc1072dcc84cd7cf44decb507faba36b187a3acc1e3100ffca1b2dc646e721c18d09139eb6ad9f429fb05a20352709ec07d64e6bc572941269ce655d6c655c495744a832c9426c2beb4999d601126aff37083b4dea71c28b377affdd1e3653a2d3251aa7024328b3f2c625590024a79a5947091a39f0f0330d34be3aa0269fea314c1dc566748ef4625a31502ceee96fa76b16b6a4b77396d0a00d7ff55ed218b96e26b873271dd571c0514b65b813ccb59f9e7789ac3358d42d7bf1f552c29523f234a192b0012774b9afd13b08fa782ae516f9d60ffb475d083a17b66b9e3deb2dedab971df9e5e19852469f024609cda2d8c48b7d7cf73ba1d8282bca6ef06953aac5552f2c1aad1b3adcd0102eeb45b265fc9fbd2c2d56fd92d8f0ddd2ccf1fd3764d9c8df69b0052488ed053d132ef851f93cacfff1df9489cc7452e8a843b9b3459cde9915077a5a765f5a1634b37a5a77eb9f39fbc42724f22fe786c5144e18cb947475f250f2cdefb97485e7f61116f699cc53bc9ab6d94dfbf5b4e3e9ac495db0865ef3fbc7b3ad67a872e8c96d72127fc013545679af962e6213fb3b625592f8c000b6375cdfbe7e77a9a3b394c4e7d9b0f424fe484ae44a5a79f471aa7ffe369fc6f0335b2f4aab936cce8d55783e5a6a9154b7acffc27a40f9367124468bd91135454063ad3c0593e1403d5f8f29d6f6e3d3779152fe3e26047e658551028b457a88d3a3c31390b45a4bfa18e887f7e4240163437bb7409c4678e6752e9cf2de38a6242ce0657952a17cb3185469793794403342cdac55eda78a0c2560bfc121d4665a5ab0271c0dfba210b674e46fc51ae5085c0ccf9ab76abe18d40916216ff1a247cb5403a33091f43ec0bf3ebfc66c0a71dfe60d6dace0c64b4076f693666ba5084807ebbdcd1a55c4f11ca38a3a532276bc89a278f90ea4c17c7eadf6e0119cf0e0f11fc7e0608e4a251815e965c9719953465eab34e8cb19b18216a5f6cd99ea0cae8c1069c2b3c85f68e563530a9c70cbd7fb1b8d2a5d5d6b247b098588cca8f8f96bc3a0c04f34098789e1c080329dd47246114863712b22d0a354f7667f221c0657b33522281ad0c0d592ec8e51a493b5d75291a1ad80562ed02683595270612530040764a7bb990cbc6bff9302bea0ca63209b850b28c418e0a72ae047552bd741b058e293f41fe2ee9cab9f88eaff198e0080f1495a2d7e866773dc91e241cf82f10812ad5b0f3aa19cb71e091c9a43def01d8b50049bf3f829132279291cc14fb33baad3f1067be453ebb39da730d76d38f6a83d192ff811add167c3dec33bb5a20cc1dbfb52095ad54a6720e660dc08c798d8c06ec27d1cc026fd578d99395b4ea9ce9814771a9b7b032e13ef3684fd13fb27f1cf727d51467dbec7c9aaa1a6ee98dcaeace33c58e22e8763f1e71159dcf68e3bd96e1ab809143a8c9d5efe85cd5db3c67101ec5b5ee2f13ee2530d32b9f96a7fadcc00b52bb1b9dbdaa6229fab4330a0b2efc25a9a1dc9f9427da00322ec42200383aef91cd73a6560e64e68d0a5873e6fe668d6f6b91360910bdc388f2d52b652c4665f82ac3a0138a09474124695207fef9dfa42df49a6d48898c5ebe0bf846819d40cbdcef8576be6895889904cba48c997a76c7fef1647e89e4352907a3c261f8b41039f561409c721b40d20237d3bb6d63f26a8386ee0611da375cf23aabcaa2798f68ef5b7cd0310f1cbd77830299df0fb31024f9f8db350d6b4642130dbd6b243809a83a4da413bade8a86f815bdf485916917742f031dc717b8059b8d8257d49185d88e20da2b806c03b235a94c11f211268aff360b6d11e7926ffdc9f6cc73113a6133da16a2f61739d410822490951f28bf34bc882783f06b7109ac10e4ae6b2614080759e44ad9aa836c92c116e82aa93331d70a35a0cffc753c81ffae17b3b73529b84934db226670526b4b3a8f802a20743b3700bd7c8df4fa4fd9f2dbd09b2bf72130e6963245fa1d1bd990b787d67206afb04d70a947d92266877b94292abee8ab4ed3193481d988f1c831eb92d73da6cb193b7e400de21cf8014827431024c96b3606c48387e0a07b3120e899b88504254a28fdb129ca5e23635ecfb653ceb6a8237eac88c39b777ede554791fe31a0c0c0855357ab00f289469890d09bcee408bd0ad8806b83be61e4e21b47ddc661e0e4160f3a4cfe05e44017803f76bf9748bbc0ff5d26d00abf2de63ec6e3387313ef4ac0963b95a1866b9315ebc6eb4a00a9534de2edc486255bca7be52514d01a45de4c31c256c6afbe22709fdfa1b3f86547419a3b30de41b2eb5f30511d1114c3d814812382dc212fd83fe5f4da5e74841a16a077aefd7bd9b28d588df0039585bd0e9e9263f61ed823ee13fe56c421ab671a7c8b93d15dfa51c24eee6f09f83a3c4b93b4be15c07f2524fdd5ae61a394c26dc6dfbc960ffcccaf42e7b3c8f324193cab72f6ebaefffa78be61fc27938fedf40ff162af3b278f44941f0034aa08dc5a9f9d3267d7be14c72da7e4a915dce39ff9f881927f23e85560fbafffdd13bec66d9cfd8ad79515c43ee68464368a0914b64adb2b3dcf05914e42ac1b6eb82e110c9d5724b2a2869215861bee3895b40e50d9ec497258fe191d58e3a34075795334e35c6246ae442e4a506a6b9ea1701ac8ffbbd17bcc35fb60c133b23450d93fc7a01e8e7a97202030f994231b7009a395632c56c70ec86f33b158cf20823f32f594a32cf204779bb54e633b17f1f770ec9657176e22dced7ab6d094279e5d2e108c137f64285d3672952bf3cba019733945cdbea57f40543847e0d8232ded091de300f9f9e7012bf372cdd7e2a6be9351339c5e86f8f5da104d6933ad0b381fc9357ec0abf5422d0e8b9f005ec288941c780a1d2da54286a73792b068b370f8b837153dd2fda9db128651d11348f03d8cca83079dbd24a889d5c1e2e4052ad934795098d4e097da0e96fd3293ebe6dbb9089266af48116de7043d85745b5730ea78dbfc2fdf36132310a1896700c3f64b2554e7ffdf0770bc44632c4bd5984685a918f02c9895a9111e1390baac9fb0672eb21fb242d537a7aceec91217eb732e6cb67f374f105fcd5d59f227b0c6ea0a07cfd3b2649ef955b1efe751f9efa87940d6922b5aae7d7c2e06b4842bad8a8891821e7a3f5580aef13b153a7715f19ee0c4e2e61c5cb44cd73acbf5575da2d14076552e4f5918bb0a98baafd1f58ac369a6ea62d339c1184d78e1a1953ab40b1b23e739dc8685e119abcea5a83ab43c36dbac46f8d940ab797560c411652e38a4a3499c5b95749986150fa5697f6235971b7acc43beaa4089da81823ed0e4b6c257549d494bbed704f0b8fdd6a35d1c482a41e38823af973ed1e1255b52c53e2031bfb78e85e039892d781bb92f2341474936f5b7e574c33aa4f4d22bdc9fe642183de73367bbbbf636c7c5eb172f254f2679d8270e9697271dc9404b23db56a96b37f9b0a67523553d1da6cd06df9d027b50a27222aa4c970a38dc57927fddaa6cf6028946d6a0ddc21a0422210037c228d6ec84f9a98767b0aac3cf622700eaca1134a7a589a0a4386ceb1f8f7335759d72c64ebc51bbda5c5f3b0aeb50686a6c61c72cbb076b55a73a8abe162416e90146f3374c31a2164cc1024dad5f9d5b63a948652ccb30dcf03488d763de05fdcd8e6e138924f75a276de83788ebfc8b5fe13b51f9109fac7c29f230823698d7240b8e4263c75a2fdb581a20503735848b9850b1b00d8d702ae38456fa4cb996878e477209582afc44ab9f04a77bbd9440dcc274dadedcb381353ec5ea615c64153bbc5b1f22d3d15b34cf0b905b5f2a1db1a49294e4a5e30d4df7a5e8c75876ed9f9114812020d69b654f5940ad943ae5112ee79461d8181f13db22d5c7c2f44e2b026740a2c3e8dcc2580475af758d5f4d59062a9b657b0635979cdf76b1554eb8005ac42e58f37e232a9b10a0e223d3bbfc13561d5de0c4c372965455b7d418f55b75faff0d23f585ad3ce4f9c8a9851f934b664e32537bf2e880c02a6a93ca7330d8bbc2e22172715e21e3eff6f5bded366727d3efc40f1b4e6bd1b16c82f7863c67db80088a5385479b1ac5bcddd9f8d297ed156293ed7d3132d365e51ea6b26e2ed51df5589c78d4d26c5fd86246339e8946017415b371fa082f2c5e230c7daaa91a4687e2eb52548180c08d4870ba36ab48054f3068ace99dc67ea0e51435f327d0b14c36dcacfde61dacd62d2ee5c1647746ced81be6baebf5067bc388338dc05a3b1730aec76a01d70cdfc5519d1c8a24750d5b75f8ce02c9d5c8a2e77a924644a4e715634199b12ee54acb90326d0dea4415f63190d75b133d76359d07b633ed8e2aa97b67dc969468e61ef5469f6964d6c397b27605b8771af8f67ab5ae9b42db954034813eae4e97df002c25ac51e92f4492ddd38236d11c5f5e1250c7f257f1d6640d6d4335fda18dec21ac407676d7fbfbb08eb373a8a577e8b3efb9b85cb810c7482bb707098ab31c0080f67a38ac6d09ac8734e4a3c03b438367670c68a532cd772e7cbed83cbb3ef54cd86604db2803fb0554fd1c1c3db7c728fb12b492dd454c253f51a69d1fca55530884776adf4a837d62f062b348f18953fee69c789344aec9a62d777f857e6103b91ee177e97f377d5ffe2ecbfc7a0d53ce635faa74e46d6f983c7df6aecf4bcc12a5f1433eac0c4a1f293df8bf1fdbf5db1672ec0e4fe558657d53684a6198a623cb964c64f619aaf2b553bce10e1485bd504e3bf567ca6cfe6a8fe4415260e71157aee7be91e34c1ba9bf89f0b080b3f2287ca637bb916c57b8911674bd83e80c851af226ad89412811bc7f70af5d4817482bb1d0b0d218bc44747a0e387ad728022492897c7d6ffb3b37a4adf4204f53cdd51fe61f1376b0af210d7cac06ec6148d95fa82610d22c814ffd3ab8fd4e7f69875b88e8c86a7f2a7d199e93695796575cd31239fadb5cda5b9dab24c661bc9086ade13e54de17e5a136028b4d63c97f1960b1d8cc879e2a9138916c250550f0487ca2c9b6025825fb5018d241e94a810e03688a842e62feb4225c4a937598424c514263d05b7b39fa7fc57d3ee4b26c4f6b148b36560ba72d90a7142d0975c70c4cc224cdff31494764d8778f5f84c70a70bca7a19d59211135f10432e42369287d079e09768c21d3cbaddb29b2975033", proof_len: 3789, info: Some(RangeProofInfo { exp: 5, mantissa: 47, min_value: 75807, max_value: 14073748835532775807 }), verify: Some((75807, 14073748835532775807)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 9223372036854775807, min_value: 75807, max_value: 14073748835532775807, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 0, value: 987654321, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: -1, min_bits: 0, commit: "0251ab3617de6637850e702aa3cbc8fa62b285face1e69d9d984b13a5b23f8ff77", proof: "20000000003ade68b113394409033260d28900d402f0a713572dfe1e80b1eb47aad0f85a5811b74cb414310e9ab3cc3568fbca18eb6fc6f2ea141d2a408deadece3f1cd359429977dd", proof_len: 73, info: Some(RangeProofInfo { exp: -1, mantissa: 0, min_value: 987654321, max_value: 987654321 }), verify: Some((987654321, 987654321)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 987654321, min_value: 987654321, max_value: 987654321, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 0, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: -1, min_bits: 0, commit: "02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d", proof: "00bbf2ddf70a9fbcdd35580bf3933128dce99f55f92681664bf69ad85c0d0f0598b97deacafaad6f1f8ea23a91fe30aaaae2a4b3582be99ae6c7edc926d8b9e19d", proof_len: 65, info: Some(RangeProofInfo { exp: -1, mantissa: 0, min_value: 0, max_value: 0 }), verify: Some((0, 0)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 0, min_value: 0, max_value: 0, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 0, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 64, commit: "02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d", proof: "403f357461188ca818a9bd7b05555cb35a274d9a7fce7fe13ef1ba04b1327707ed69e61396ee0121a294a23d38df9eec72132af10b0c837fa0b96a4446f18c502459ca4c779e1ce7dc937098fd616f6c7d497ed8cd66827561928820efbf66af4f193f599309ea2a3ee12e56c32243f4b717ff847b48ff89a9ee84143896e2c000a589fa909c866a95852fc06024af97d0b5dfbcfabe1a8432777d28570d1be45164a089ba6b8caa53af5598110b9db8f3313a9855a77a1c05872adf6ac8e3b1efa846d9504f6d04bfcb469f2351e9164bcac35e642ee753143800ac42dd286c96b6f37d0cecf36cfa2e42e04d42611f1e012ff76bbac46d4eb60b0443563933bcfbc044910f8a44f8c4259b7ecf72b579173a83f1619078e2bff77d89cc8e3e678295da85f8507b3248184aecb4deaa11eaeeb2b498f11ca7de42eb8153974b715492c50a7485855f552392147e9d9532fc86a2f4d5e44b3b35327820119889ede344f6af67d2c91f2ec6522b0d52382026232fddd00919d722b1c43a0e23be586b89e3afda7db1b4478f8af714acb614cd8fa7b46e763d5e9b85f9565698aae1320245751bdad0701d3a932a1d698f13386d37fb122bf9138c030260df2a7d12ae4a9a8924dbe20136f5aa4bfbab0b2320657518b3df482df6208b1707eab6b24b0d8c7c28bdcfa214edf8f031d7fdef672aeb5472aed5fd0dd770a9d8a4e5c3fdb26434d1daa7c1fbdeb457e1ed7d153c9b97806f8d8e72bc1cac8efc86087acccc022589081a540f36e41dfbe0ff9f069b940bbbd781c7d5549ee01afc65e5dde2f3bf7cd3de693f2ef603c531529f08514c690bd372bb7040738a71daf6f679061a7c63aa59b6c67e9af25bbfe92bcb4689178e4ba6e068dcfacbf287ef3ed0154d8d654c69ac53c14cbd47f7f6126bcfa883a9235c8ba7ed90da0a46be83f180c7b16a0fe433f982ed0afa94afcf9c41204274e4b938ad7c94537be285bc06fcd1f799674113ed5f7bb189ccee6425c198118fb3b7b3cd4fc3b346e0ee16b7d2846ddcbcaa613f60ab46b6fee020f191d3a5ba689d081e4a0ce6f3b9892475793dfb95f679b6c944bc6673c8e8e30a7a1f1e54fc283e7cc40038b9ad4209b446c7bbe5387671a6e0596263ea009dc9c60d55d4dcee9a137bbe316363631bd14a39d03cfd9771bf04c8f0f311c7aaf10d7f58b5de7457b5bdd8d0e33e9b3da2040715a63fb0ed9f0783ca3b84c1e3797dfd72f4f0992955916a0ec05bf858d0acf3daef23aa47ad68a51b1dda7449abd82cd15a961024d5ebe5bad00fdeb06fc7ab03bd306a97d0251d236388518e2a2edbabab3286490f433296df8ed532d5f5d5902416e9300c716f0550582aa0da443d7c5de8d79c549672278c4c32c43b72436cd6aebb36a420ef658fa4d20574010e96aa1d1b4227f46e1388f999c30b147b0a151231a549795901b480632005791b140392868c274075c7e270688970756bde65dbbde73e37356d71e5a0af87522c1d924e84f300a9f36376d75ba925fe468f8fdc21ec1d65e6c9e295fa7c1759095d11609d3309b3205e14c368497a2709380af0d6811669fa017933f124a7264bbd6e8d68fd3f9ce746db5b23554d9f6bb1d5977a74d4f11ea3fa58fb811aad1fa888345b0c3839f1648ac7071cc26b79717b65b9c85e95f151c4607bfc45eac3d39c9377b88b7cdf8157f34fbddb883cbe7bb62970c99ef17c5b4b212688623475c146f407a47bd1297e2f8fb35091529285205222adc7a32e624a9a5bee01ba95e2bf2c90c452f86fd58cd7fa9fadca27b43d3f9f3b965ddd7ce8ed15de819a638b0a813d45dd7e51d8b736582784c697fcae02899130915e48dba5897ef58649f564d11f00cde063e5b673a4f5345cee9844cf20b2ded72316b14c2f96b4e4aa5dc41b4e80860b4d56cee6cb2608ae17e397f9346a296098724cee459eef298040b86885c7f4053d19171406ab0998a38dc7940be530dc62dda94fb97b41f316bdd054969aa1a0378735df9c0d9fa41a44efd6f413f4bd0ce8e48de541c51e48279d0a4a5578c5a99dbd10fdd9262fccf80582fd917f0de2fb1d26b39d9cc9b46ca5e2b5485f2227582b69a749f399129894c36ba706a79b24665ddefed8cb38d5c99e49d7d85f51a7624c0a8f667c0031b994a75bcaaceb1396661678f66af1fa43c88f497741f04f34d4d75735ea05bfbe60c79700a1f6e2e2d8a4050ecacece2ce292187b3109b606b668eb327aa510fb0504953555dbccb96bdfe11682539b27d3d2d19ad44060e1d5c3e4e99251d7bb35f4dfeb883ea12a5b5e634edca092629bad09e1a4eac563727daea32b18e126b1fc0b4fbeb48cd3874bdb80a32065697cbc83052aa0b3b247a89c6a609feea958941a0f44267826087e4e9e3c85720333b3dad3926b45d857118caac0e6b688f7438653cd1dc087a20f3aa8d311dcdd37b3062b1172e341b673c8b28b487643f2cfe285a8b081f295e9a623f3e83d8510cb0aa97843db63dbc05a4c789cc0c77b3a9d90ef5941570605105ff80ced954379ba5f7aeaabf0f6776a9e508a971fd1c8f268fe0f2ef14ff4969791dddf6c770a70c52d34853904ae60b53c057cb376e37b6599ae60f8b2be42b4bf55dbf5873a795959a33a2babf30f44da9d1da1cc71db7e9a770051ad892d8119da0a79eedb15541a4610c7163cd9f9d3abef0d6dbfbee856b8556cb60a94d986d318b3c0b88864aae5ca380685e862d1a80bda3bf89ac87f9f557de506ee9c25bb8ed7f7843394e430300bff987ee2a1dc96fbf06ebbff54c6dcd525572805ebf3361d68a9680f7e59710dd519467dbbf7484d38761c6be8885378bc2ae595e20264cd32a71792fda6ae3ebb37d532cf7723e4d5edcfa8211c0f0184b24c98c221812a5820bd807f9f154707b9aba0aea953e9db8efe2c6c35eaf0af0cea9ff4fa03156948847c3ba3ec2bd1f1f46efffb98c8461e1d2553f5871e858dc3142f92dcb7f30159a564c1189be2d8bf1a040ec0b7a0c32f74abdea2b4118f8e2f78044f8daaf66bededa9da24179e33086d0f3a33a2fa43e5459695b69192e1edd4cc89727c64a0e352539a11a79faef0d1a5d6d9e393bed1be084111c8a4fa542c79fca7f54cb57d35c892ad171ffd10d5c2974f05fcbbf7c1d2b2dd82a87fad28ef400c924f7ea3bf9fec8d52e05b30ec5248c87bdb7aa20cba08b70ce93d2354f0306999059af48a3c869f7e9c9a868ddf174983504994c368923f419d36839f4a13a95f3412590db2810df7219b7ef774032dbb99c7dd8594fbee58e23f0418e0fcbeb9dd60d05aca26554cff885926a9c70dcb94412092166f2ddc0fd7548bf02f3d4693e5a7946bb1416db48433a412039f856d69fd40140805a98b56456c641fa8e052044d3d9419f050e4d9d0121c36aaaf1727a67331f6d2bb9b704bf47a53c05f1dc2988d2d6256196f03c715d44f49fdb4712629046930468d6d6a805b875bd69ec19321ab836b9cd84596d50950eaac52f6d28dbe7ec5ac661ed388585ddb5039fbae11e97273c974bacfa0f81feadc8ab357b192636f37dd6dbe01fd829139c26b7d23fd8bdaf089f4f349cb8f566efd3e0313ed0b437c0bfb49d4c40e87796ca50de571788caf2924aa5cd4971956400a96bba108cd6a59e14ac731168d81a2b6e24b5419a365b56a927cde514c908175095a3bbbf77e3990a621e2e12eb6d285915c7f57b3a1f84feaeea68709e50e625b1251b47e90483955b76c2b8917ccae790e8dbaed9b4331aa0a12cfad4551afd16db9492804c429b5b9326aceb85d47ed682d4efd96b1cd5cf777b30ae7a300c208b70786c0d2ff8e97ca80d65244e99d3c39cb356067ac3d2df1fcd6666c774fa19c8510945613900e1c20731b7a82acb5a3270c57b208fee8c4a677feb81c453b47e2ee5ab481707e7f035394917708dacd606fff508d6868542f8ff7672ddf8f32171c90d48cf9eddfbe6d80364c1a266093cecf02bda9d6c705ed4df3b419d8583bd40e320742706ef4622fb3703cbcb02d91483fd2b8b921c05dab72508e5c4cf8f7c1264c5618b72c043e62834882dec8aaa53121f20424e6ebb423dc8278e94c1293e42e9043c96f71d68526d25b28fb9d43a06c5329ccb3c8a5f2d1344005c97877bf6e155d39205454ae92f4636368bc8187f7f5c8f4f2da805dff297a4d837b3c6dc637222643d1239e9b6e2a474d9b863cecc085b5c74cd6ca186132acf520ce9f98c41f53cce5c6bc83e590d0feea0adcb64283bad7dddd4a84f24fc9dd58c0e61506e2be8ebf325de01bb2c28963add2e537c74c5ed5a3f0ff32edbeda880b70f4ccd13e55ef9e3b55cb626e8863643318a1373ec09a1f48ce7c64cdc66a9afe671bbf9131db5e4d0b06d4c24025a774aa1646c75296e821e43c63bdef87f052dcc25da8160c8b0efe91a9c40a1fbb5b48ad78e5e4c72e666e3ae2675a506484f6d887823e942958d0da8bff5236249517b73e9a3ebef3762ec15954b0f5eaa3d7d5b2b03f38387fe4420654bc634a491e800a604797f787142e23e89f6af71f5475af4ba8b8ebeec6429d6ae4d08433cdcef4d3f0f3458cb284710c58ad0d947149364fa924ce6010f2b02da82bc91767e1d813b7edc02597d1959465341b34531340690d567c8c66ecbc630f2ae3cd6b00c7313a13827df4bc6197aed5e0227e8b14c46b19e8516bf78e242764248a2a8b495e531b280d57e6cba835eed1d2d87b7353713c999b89b5bc120a66e2a06bc3f3b762556eb298e3e71289c309ccade2fa02629d947007c5d85809c9f61cab7bce49da07dae56c80e5941a32be3271b5bbb53d93f285c8adb51cac0e8a0f4efadc924a39167047eba34821a05326b8f6c94e51a4712613cb94e9359914e75b64be55791c0ab0f45f6826361b86180d35825cbce5991abaa3ee11d986df24dafb68c4848cbc66a368498da297df20965674c3e42f3b7484e85f723c759fc9342926d2d84c7529e95930f1696c73baf1fefc80b830eadabd13c2dbaf5d4d22cf883b60220e743e55340e4d46e5e59598c2c1b1a8cac1f51dda78ad029588d672b0f9630f9f9edde6eeee22872a03adb26ccede0b10ec787ddd31666774321d55f90ad9541708daaf53a67a8e6ddc6a54fde3e01ed03f0f4f095e0535ead9c0095cbb43fa24b37e1112b4ede8d2e990b69fb704e69c70842d7b44038043f1f9cb9dfbc3b6eb41fac479734988e1acbf00df4f308d22d92671009a8536540033b84db33dabb2cca08941fb47de5fa1d9b440d6988c14d17120707241dfe7074f8ca611abdafa2052a9efa7ea13dc5c36dffa9892517ddcd1d82de28d362150d69568ecb3f72fad210c64fb0de0bdfeeb85ff57913e68c75c33e70fded83ad7052744a725f8b66c682aa726f543077a531ddb5ed2eb4b3ca64a3ea6534b94924fdd973d3ca21b112ee06d2e1df6382e4c86877e2ec64b4067117389e2864b66f60f1e1483af43b4be1dde65df690a5dba3c64cc6252650e5edd3133e8d49ea493c689c0d0b100058e53d1bcaad29d69954b4504489c838c21270d580662bea4d4cb7441e9615abef19c5a11394d256aaea34a1445f0d9003e2c7a2880dff7faf8a7c7070ad5352a76c1b43d43a99ff93ebb325993113282b1fa59817dd1af9695f0fd82b13d58cd6af17bf6df627c29760d30dc9a61643054c44e13a8687875b46e9d97395365703d2e86d590fc493bf03a588f697cee040a4714ea6b39d795db2cdc4dc9b943ee71eb53fc1e769925e826f5483117e42ff5def35a4d3a736edf90a25a7cc1f0ba848b4cac0cd3a5abc2d9431057bf38847e239740b731a84140fc1e158cbeab6431b32c944f98dfbd79c7de6fe4fffa4f4b17f9defd04b7568b95b19a300ba2b7b673aa9eace1841eafc0dc46badad2ab6d6205e1bde578cc0a22f619d283e93a1e69d6db3058bd19973a80e557a8bd11dc01e2725a53805a90217ca3446809747c2a9ed7b1c7e9fdf9d017b9375bc3e0478b8be55f78479adfaadad30af9bd04f024b9e3fe4b5cdc3d35ea1005bd6a6d0c043c6d98d55dc9da829081a2c57a96b5394dbb12c9d1222af47f1ba03048b99fedbad8806beff620670b186e3e92373351f0d818d9441923c398415780ac5864f733d30a8ba7c4df1334cf8b2f4998afaab03cb7181a608168caf89a25c82e3fd9d28af7967d1e7b3221bb39d50b9d4421db2a04f3d0cf8e7c8c57464fe9bfb3ee5be1bae9a3eeb0ba5cc66d0a1cfd858aac1e5c204831036414720d495107e57711f00fcff9736af9d2707ace4baf8829f045b397ec5a5a1a9d6d95573a76ad1719bbeb4834c1c6951b5d95f19667ad74e04e2915cdd02d484811f8e5e847b17eb90d07645d024fe64f5918a233de56eebad2f277194977092dce1817053a901d4713b529bdafcae45cbb730a0b5846d48aa3f2103c2b0ec2c454de20de3dcfa9cf713bacd77021c8fef7d7ccf720eedd8ed86ce4ad6cd1bd03170f5ed511ede5502946c95b0b4f064439f501d203f4f5c2ee2e453e3eb3e91dc63eb9b2f6ef16ce3310b6dbd9710adbfcdb1f1765a1019c1cfef04c351292f76f073bb7600a26eba3d713b14235d9529bd590fdff2562d02ad8a6a40f546c50a087c023055cef18528fe6bd31f484685c2d817ac65fadadef300db7d4918cb0d5b7ae69bca866dd4143698758932169badea030393c282d5d29876351c52ef93fdd8630169c7db61bb2669a74b083fb2ae630fdaf7faac2da32e681b54465931110540a1df5af26556f0f01ea2010b7e243cff6d5a5605d0e27cce5fb61ad9878528390b7a250788dfc85ce10e1a956ed268fd5166ba3674a813671277fc475f4b900bfe86a4b46c439f7d34aa0bf4f1e98ee69793e9347d8ccc9df75a2a55c12b798b8fd67363d9c20e7483683f6e666942d9dc5401e8c14d0e71156c244ff6c3fb0240ef1ae7bcc60a7ceeeece206f80a54a14d7de64d0b73abb9b4e8ad279c38cca94f5b24187b8abc79360e3cf34f0c18a804ddad177d454500e500dc735ba60573b6b5c506674cf0639ae59dba07e718fe6036b2bbcfcaf37a9e353b63ff8a8bb0a05742e71d81f18046e9860701baea5b9fae20e17c1d8d12e96309c07696196f66c3d53abc225c23c31889700e8a5862ade2fadde1f0a718f9f0c034246a588931d366a5bd79a6ec3843b29646eae3", proof_len: 5126, info: Some(RangeProofInfo { exp: 0, mantissa: 64, min_value: 0, max_value: 18446744073709551615 }), verify: Some((0, 18446744073709551615)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 0, min_value: 0, max_value: 18446744073709551615, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 100, value: 100, blind: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", exp: 0, min_bits: 0, commit: "030ba5a151863130648ee10b1ab04a5dec7496bc3ab795d27ef3989d89f840203d", proof: "600000000000000000649e8bbe04e804f08c90b5ebcfff09b715940edc46cb7b50370e465e00316f3310c8ae10d9d237ce56eb0590179e950909d1a1892066de3ea8454780b221db7f2f0438d278d124fa15643ee6db5775b6b23529a2a1a631bf855fb445c4e3364164", proof_len: 106, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 100, max_value: 101 }), verify: Some((100, 101)), rewind: Some(Rewound { blind: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", value: 100, min_value: 100, max_value: 101, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 42, blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", exp: 0, min_bits: 0, commit: "034393c33626755096587a8e8fbaf86a4e53cff30e939050322bf80363fe7c5c40", proof: "400500e626c52063985e22285d344562d28ae5d93c5337f8078bc55c387c3bb4b1f8825f2055b4a5522eee2baf75bb8b88863fc240cd4f54aab148f621f7e738ddf5631d818811e4606abecd2761d1ff587a3185917c21dd61a2832bd00c214cbc45675fa8d2e44d287052fc06f7601f20773c0fbff65ad9c48d1d79009f216146d740ab6bd1b80ad008ee2dd2d4d7906ff421eff8e1bacb985069939493de59a1a657ad42fbb593b6a4fe00ab2b870d7eb32f5678b8beaf35cabb76ec94cc57fef125686dfbd9aa02512fd3b281cb127d39e2f51f7b2c5271e231b1850159b8b8f282be9185370b09838fc1aabd5c536390a872ccba687173e3c143fdf55705f2045393e3feea769781b45d6e3dd772e7f6476d64bbca240ad2dcbbb4c381e5981fe6fa6f196a9283b957db463d0b59aeeb08edbb8e908b31d9a6292041137b4076677a23dca0adcaee1f963cf4ed6647a0f07144b71ece6ddbcac3cf9c9d972d223c4a16ccd3ac6201e110a9c6561f360445e66a5941de05bfccf915f8284f0a9bc37221fc393610b1fbd08b791f996f24ae8b8b0a817134c0391f3edc5febeb386b0e445fe203c5735f086349777c2611c7f78afbe4156c867e970c4dd2127efdf6d90290260563b15af10a56534c554eef2cb665a390e98fb07d32f6d6bd23b8bc", proof_len: 483, info: Some(RangeProofInfo { exp: 0, mantissa: 6, min_value: 0, max_value: 63 }), verify: Some((0, 63)), rewind: Some(Rewound { blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", value: 42, min_value: 0, max_value: 63, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 1000, value: 123456, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 3, min_bits: 0, commit: "0202d31bc8931ae4976463fa158a86d19bd9a7642b53c6a7b8ad27530ce60f3a43", proof: "630600000000000005b00799f701f1b8983926fa273f9bdea2e6b8cf72ff793d2e72e880bfbaff73e5ba58081f5eed60372a4f431ce8fde82e790b29e5c7d85ffba6d8383695244de0a2273f28acb02754bb5e477480aa58c6426d354e64b67e39e50819fc13accd75d151f54dfacf1f225925bd71e9465dc48fe219b5b5edff0302a9e24eb8e2195264c6db306462606191c9187acd3865d669afbf6c00814b770ea600683bc8ccdfee6f1b75da9811f886267a449dc6835ebc56798f90fe0ae121b3a16bc76942e982308a8fc009dd635750209c131a77a6ac2bb6fc7ef35b7c5d55ba98a73ecfc6ee58cd9a060cea95e40693cee07984976073bb62fb8cec8f2d4159c74b412f33b898df5f4a071139eee231640b8048743db9b8fc2631820a37b3b311ec0c63bbf8633884f0b70ec95262d924b99462488730d24bf7c01e113a9133846040b366311327c8657a998e71b012cf5ab055e38b44f742c5c25d757117ac13b23a9ac98f90e133a330636ca6055ffd1f51ef693bc766b2a8d5932e59fe044a425ab0eef96a9379c3a3319f854cdf276a73132dbd907bd31dd88dd26ddf612de87480c6e2b729d8e1b81bc3257fee4d58a09a1977dc4acfa480d5b7725907bd70c5513005eec245338e406baddad8cefaa57c52f30f78ef5012ccd14ae22b51c3390cfb30072b75ead7713fbcb22830709fdd06ce3d8509aa9d781a046ec6edeb13425b1f31832b251edc4df96c3db7f4b2a8d00d7d0ae8a07c7ef33e254fb1f69c5dd3ae369512eef6a13d249c5872b5b805f1c5ea748f1bbb22b7731e624f3896eae20a47", proof_len: 587, info: Some(RangeProofInfo { exp: 3, mantissa: 7, min_value: 1456, max_value: 128456 }), verify: Some((1456, 128456)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 123456, min_value: 1456, max_value: 128456, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
        RangeProofVector { min_value: 18446744073709551615, value: 18446744073709551615, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 0, min_bits: 0, commit: "02189faee53689c0de890e55390bb24bef26cd104ad0e7e44085018852645e2d4e", proof: "20ffffffffffffffffda88ec0c0b05f9b39207296728cfe8060a79449214e290c7b70cbfb121d69fa191a5296b39c27c7be99f392f5da4911d36b22a213b730ec3530f974fa80527f5", proof_len: 73, info: Some(RangeProofInfo { exp: -1, mantissa: 0, min_value: 18446744073709551615, max_value: 18446744073709551615 }), verify: Some((18446744073709551615, 18446744073709551615)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 18446744073709551615, min_value: 18446744073709551615, max_value: 18446744073709551615, message: "" }), rewind64_message: Some("") },
        RangeProofVector { min_value: 0, value: 18446744073709551615, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", exp: 18, min_bits: 0, commit: "02189faee53689c0de890e55390bb24bef26cd104ad0e7e44085018852645e2d4e", proof: "403ffa6d2f011c8dfe7e0c7fcbd619cdf5579cd2f5533dd4dee69a076f1eaf735412b0809efc3f9048850a693e850e21d2b3fe2271f6740896416fcc600cc2320df8b1b73adbb3ea1e508377b6c92e9a3b2e3eaa69e59636db9e1dce5831f030b3526a18acdc8563faca3f91c6114dfd30d35900151a8d5c23e3e46753737e4799291fe4f389f92e40023decba8ec0fbc1760befd5505991b96c9b9df3708345ca77cb679a1b862483d71d8da74fc3acccbd4cc488c4287838815d4247e03b94d5b455f862942822a1b01a67687369a0be1c56866d81a91da472b29554462b173b7ddc40aa8be60ee8640ae996e3aaa6f6e068563a35eb9e8b3eb3e955d131bcc7d4fec2b72317740fe6cf74ccfd9e7f19e7613165c1a9d5463ef62e5ce311c05eabee6f7533e2e74de07cb579caff134c212fe093944494aa3d75a7841525e5cc652b39c5c8b81568375dd798782a643a58705eebb321fb438a6c00c67d699c8dbc2feeb01651b4b6b2fe4f30e492da2fc24c5fb1cf73ef4028bd94b1a231ef4838049ed213090e7e8c2904230a8adc22b6479e14ffffc3fd850d532322b943f937d989ccae40d5e3fabc229ec76e1e24e1ef32b3748e3fea8ea99a3066c7b7fa782a6343e043a6aee10da47df11106264fe0fbc15e076e7bd26641ab3b24b60e64977889039c7af7f582cd978ae0b1289e29af391bef0c8bda74088fae31cf5de3e3dcafffbb7b48d2087c0d0a41d6940558a13db63e1b3f3894d9f9b2f7b91ac12ddbe3ec1f1f79a6ef4bc632a19440b10b9dfe3a913e789961f4489eb2a28a7932451894b9fe3b96ec85fc25d14390ad09d27729679a4adbe4f90f5d77c5a2be4ed9b6689e561fb2ff2153cb5ea648bc478bbdceca16da878ffaaaffd4b67e501a5ace7cf2fd9b5389c55fd550e132cbcd1eeee3050dc30c7a371b7da6e440a56b5fd708044222c0540560e7e970c5c2122c1db45707a9c632604a4a853a16f8bcd88977aade61b1cca9b3d196eb2ec443a8cc5c02bdfbb2971f3ccb9d7f887105120727934fd9c44959c50f20913ab156510567ab4275b71aaae8699fc3b5b716455e068bb361275882a1eeb3643c1bdd2c4e2a2363a71d5f526bb9fe9add66c7d95dd982da506e4e86372ba2ccb46d7f93bca89e5a001f88d90b9266c943f82791a53e7a0bf86171ebe005eb79f9e03a39b482b4c179aa8bdceea0773461b2c9616aa3942654fbd8298c898237200e675eee37e493a63786c3b6b7d114eca6b6a97f5a56e063373caf5f28e973d2ae33e47150935bc1a165bbe60541b63866e81b31636dc59f4309365547a82b105f104a5776a63d4b081731cc4b7f5df67e70f0155d3908477bf0495c50d066e21ae34f6c89d168a7feb0b862bada2ebdab62c3de8914f3d3957c3efdc393c0fff3a4162665f7e3378d2661b4c5f5da027043c9c4b367d514eed6dd1ee36ef4b63e465a079be4a2cde1e2f170604b7188edb2d35a245beee994ec4622fd356c2044cf89a48f52df9e79f6fd89fa0249a9c844bc963a8865dce527ff919f2e70413a892f4d586490102a829e83495ca5ca7348fb45c189e70061390fc698710dd232c70a4a95fa381c99f684103b987ed9ec2b65eaf5463453a551c6e0844dbf78df748f62642bcdcd1ced481c5344a71cd8aa55789c3bcea2decb3989003f68625d496d1b83774e066b20f4f796dfcbf10b5608370b124d2aadd92eceb94bba4dccbc51fe27a2883a382b33e4ea0e41cf6b3a66634e03f8a9aa014561d368a7dc56dd1bc34e8aaeba6805bb0d4a678921995c3b0d8409160194bcf990218080b40931bec57183211473013a4ffd5eef5a410a9e6ae2ff7731154708190ec556535a32becabe181a5b32ac1a52d2b2af5b945d6441e7dfd016d395aa309a2dfceb4914c8556ea2573d5dab55e9742e2623d44118a76eff39c2e219b7426a33b357451c36a29643cda36c3574b1ba9a07db2c8d314f7846395306cdbb4762bac4ff15476789d968fe6c8af6a632e3e732ddf08a31cd59e67ac5fefba4920bd44d6cfaf413644ce799aa89c956acf663e773aace65a97e63267b6db3cca99851a403c52559d281d9f1e1193c3fd4d670a5a155191dcca448d9696b9c4f32647999074c58d03250c50fe8fb7536c168aebc5e6c73082639b1863a4f7098945fc0e902f0d47872a5239bd509499e1fc0aded87accece7f5ec5dac0d0ea3e4ce80d0e49d149605428ec120cab73526e4cc1fd5cd6cc56d109fcbfa1ce3a4e5886f65fedc59a6efed11a0221f0353534559b8894131eafad449a159d42f832696ab472a81b0c5038d8ad88daa5162eea76beac04884c87940067e0f0495c6dbe2619d3ef26c1fe3b94cff02821932df0a444ebe8be37b7a0a5b9de0195a823e3cdd2e09993494a2d76565cac79d59c0e7f788ac3c55c3c1b95534ee9fb2fbae2d6200b5922e2e7a58350b48f230415d8df3eb171d4234b475e22d27042cf8cc6bf6c13aba29742a2ff8baa5a9d6e83e0c250f71564ab20e63635ac0a8021f3da83f05ac120dc975f0a9adb5b0a83eed22bb6dc05812bf099469a63788e404873b16c8399f6da493d42008b6ed34fe9fd961724d767a81b0fb8b4178d97228b4b642fac259cd792d2885576a2e3a39c7b17da2a60d41fb33554d5e8b00ffbe1d13f93603d27ee6eff8802658e67b70733100222b43e3faaaca0cc41bb53ff7b5b68a10234ec7e6ef77dba5e65524798bd8292b21e2958c4c1276ba19dbec2295b6c92bb84b09b4cb596f99c7741fe8867de8966d4c72ad569904084cca7d7eeb86a5daf3e9c7e3d38327d77e382b59d9de1a22d50242e7e40c2449ed8821ef64e42d98fbbf44d7bf66bb225bfd3fa8001ad5338a6dbe8a65887d6b0d1fc160c8f7a9acefc247e9e3097eac05bf75363fb2a602452d800b683f0a9e8aace9fd3066aa36d5a94273d55e3ab05e1a0ff70292778121ac7f0b63df73d1a6aec949533560ce44591488966d7708a5ac0487daac580b46fd40a9678dbe99e3126bb14e472b793743108aa79b6efc9865de5276ba460f5278ccb2d18fec04aec9ace4e1a341b8e6cb24f71fee86e4232789d25e8de139442cd798e2ca2c97ad5ca7ece019bef5fd67f351fd0e631bb6daec24a4ae063e380239a732f458972e46a3c7ed7e24709b2dc79e127b695bcc289b2f3f5c30a0bc055dfb8dda25ab742012a2551d75e3ee9e4abbdb24bdab2e61d958f929aaaaadcb0ddcd807250118e862ecc4ee47bbf3b5e840aa13d7ee53163114df7a6b2e2b349457e8b4cf4ac323741553dcb03123ab29d23bd063bd880025d2cc6859f3ee272187f0226214b0a7d2177bc05348abbea1f1ad9d75cea5fd81da08aa9ac7af066aaf1e92050c065b9207997db460e62b37b6dac411fbca94eb68df062cf0226e2d3cb6c503a96ffb3b658273a0d5876ba3c0773a5856209522e658c084d6784439aea85716c8eee75c1e665b505b50c0a76c6d258bda3ff8843e38844c14902025c960ae72aa58d4cc07061375b81dab5b726937ef127465c9783b2eeac26e106e5119dcfe4abcea7aab97e86ceeb9a63c2cc8ef765e9f73ca719eaaa22cbe6281cf61365121278c71b0caaedde87be7b77c208ed86d1b4eb8e5b4b957e0b1407adcd9fc670c4248ba1e85027afa8dd6ab4bbd36c038d08ba825cb653e1f4a257c228568daa1a58ffe9b50a43476bce33b50d40fba00d4e1f2ff62b6b5a74336ab33a72e6d8b0d3c2631d8d65166cb456c9a680114d5e03a6d83688c48c94c9e2a440113380c88de51a213d28abfebe3a1d3695ff994d4be89fb278bfa283a1005c384a26ef3b9c5df00c63e70cd7c5649816eb54459a6c0e6204277decd41f9bd920911a55ed75a76aa2d85e472386c1f53ba93abf302e66324c7adda673f33b7d5e42ae5185f0c218c378be019f098c122e1182cce7156c3ff87a7318459da65cf3e17a51801878c0c8c91af0a2e3b805f977923e37e499f3bcd9262083b222dcea7e17185468b6aa023b6966839f920ca1fd99cb3441c0a6d5094a8a8946ed5d0338baf2bf9e7fb98a9deef8a371bd56e06a5f412e9edae064ec1ca2884d9ef80ecba557de77fc2864a00ad5a65c2df8b376e5913ff8d3a4c65a26ae73baf22c056ec321bdf835d90762d78ba8d5e28906fd0e457b60bea013b8a31bc631e03a3535c6eb73a16cc53d71c9e5d3c174cba4b9c7aa36d4da833c9b1caae45cbba01bb82ca3b7ab4cd2f074be969c88638382105b59ba7ab3f35777b43c04a1068c8e43e91f1d11d0831460d1c8f15f7c284e3672ea5d9e80e989b6d63a32d5aa54ccbbeda4a43e3e691a5341258dc20bf2e645b719f1a175430d8ab8064fac70541be8f23f45adb7f8c65f46b3f7c57070a69fed16cddc5f3e57c46c5eb8c681d0b292e9b5df7511016fb072fd3090e0e294bc88429f0cf9b675de592ac02232a64b5884e71e61a623ad4528ba60ce20be68d8d4844a5d8d105103863c06abc3f54b474950a601f04f0c4fd12478810930cace2043d8b37da1ccb0197720da8a4f1ed58355e050675b3b5dddd30b22eec60793416b3e38496142e70bd214a18db7429e89d6ea587b13f92a58491312b4aca18015b9f27b18e0c9b6a7f211619d726f0be9d3233788d2af5916e1e08387f1037f4e115f3199ec8cb5d250e6f65fa3e02400e0969579db4f914716c33a0685fb78b96eb859a45cf58c59b0aa7bcd417061c7686268bd60b4d05b2f00ca0946fbcfea02272ba332ac1b67532d7318b16a794a713dbdd0835d203b08e681e9a3b15aaebb3cf1982fe851de87ca7a7df5a205ac18d652b95c0264c666a67739738279ada17eeedeeea8e1de4d8fdb201255b57f26e0e5eed63d7c432103fdfce6caba3f0c03bc1bdbf945b9eb108c27eba7394be3b7f5bfb2d39cec9a709bb15935473a2cf435f899badc0ee5845be05a67a3f1269cc801cd9084e31432e5e8f750b28076405b33bc345d1d0814b1044286a4be6c28417023718a03287cd937e59e23d79bbff6fc05a5554172ec026377ce1684709b387a96f71c6d7468c6dbf7c206ccc4b28d216bfca2f886aa338af3ffdc9805d6437131902916d592892b9048a7a3efc9496f69ece0d41bd3b6c657d4648500cce8595e0694d51d0f91dd25d8b1857b3732756498bf6feeaa4ca0037bd1064104bbb5552e0b44c8f308a23c8f3e08c4fb559ec03fdd993a9e162f42039899b25d615deb4df9403147b3e4cfae8ccc042449131a083e5d2f9ea29bac29c974f0ad906c9073332c8bbd8a23e63af00b5ad68f5ad6b0d3c1eb05aa789475f9ec5c391a333673f6b0bf67bff1a14b4bdf15d8d813d851c6906b5487d4fe013d9cc88708ccdcacbb6ce178b858fa7364f034762aa187920a4f8499b8639ecd41a698a2816b954a7aebb0bf9fca4579d64ffe08e9ae8056c6ae859fe6c2d45768583e8737efdd35e1236cb827be93d878c05529bab03073bc3e17d5fc66b65bb7d7fd675cdb7454b5521f355d0a0729edf8ceba57e7c7eef213b440517af8129e3937d2f97004e3b58d02573aaa4c456f088f4b0bea91a8377f54270a76fc3ea627bd2b5fb399b9ba943301f6f35a7a6edf63b5d47c40a69c71e68c800850a4a02dfc263ede31b8a39eb4fd63d4d3e3353560419637a96f158dafadb9eeb9173473daf2ae8da7ccb755dda1aa514b85c97c87d76bebebf8b71f01044d07c568a399862ae28f73add9a2ae5aa4d3e101b6507ddb88983d45db6e9cea1b533e2518809aea8c3bebbfcb15a04d49f2d8f0707288909edad6c148b50773451060cbfb1e650a027d0a62615c9ff54f4d10d344bb267946bf849ec4ba433df9c39bc11cd860a1a1313105d2c00a195b2d9a4741e89abbe401b31def4bcf0f1f663fac6ff30cd6a5f69357dce5cd19f0f3800e8621109ca115aa5ed0c191f46a26a2627df27b9ab12f3c0bf7355b8c67d42e54c89790e62b1afe951b4f8a7a7452601d622086b8267866dda16a47f18265187edad4ddbc6699d47c982e95341936eba3515af451ca942ebfe0365ae6c7da5ba38bea5398d18c3e0e1daf8afe0cb2dc947e1ce0df3eb68523e6bbaaa683b91815a5ef87f958b1d2e19d1be8485100d4f8b414ca42e8853187bca3776392ffb893bbf40b29d67713fc1a0234819388f5900d160a0b97604f834fe8483a0c1ff06709f4084abaf168add47707e1d93296d2fc34f68059aeacd9a2943f6b532e0719514a61c7463c98f805bbae686433d4ea9553ad81b3ae464923c51e797b0095dc4d557616d6d3ba178c75d129746f017e128c942af84f1bacb2e154ecd17ad6d14675dde9d128cb0ea119efa3ea1fae2db8a22453b95285c278b35cff94e48dbbc73f0b9f6d0c46dcea8a43e0dd4e4900ee7d82cf51fb61c3941cc303fb79d8e3d1df18438a6d4e57197a65dcff21d63bd1ac1896bb79bb43ff350f2052194cbc1019b2965c7c08ccbbbb06ff0b9fe7bdd155e004eb2889b568c0f82d6c8498656bddb25a6aa08f8db994ebead8d5ac72d79d852439b6ee57c71c09ae58645ee6e2bef95a555af59c20f8546b9773e269a350ecf0243c57ddf75ea5e768bc43f7d3f424877ad077955c5b574cf1f464044ec5169c88b540885e57540985fbbecef9a691c645a037be4a63a57d9c32d1d3fe445a428ab00db3ed5c696463acafd3f4c7a351a01b30ca7394015794ea59aaa63a0d7e687861d72ffb689df2a6d1674c8e3f38ca3204701c89a5d48084441de684d2958302d882a42c271a58cec1ffe7c9fa64f10ccfa303ac76a64abd72555d975910afc5ad51b12cb04ac833e9537c751e832357f4aad85024537733f2057b5e83d3deedd8c98018ec47835ff87d5b3743b44aae6244767199f4dcbbc2f4c73f46cb155c9812a2e3b5f1296cd3f0b8a3940a39c7a325161f4556148a7ac29cadf4afd8d38db51c346ca372bf197e4e1b4afdb981deb9e57866b10e49016a32ab7488dd14fe34632821212d019911968ccef37e71e6eb2f5add2fb7f2cce29f023de2052534d9711e1280f1cf2b76d025a9d2b94b664826b344532dda12dbe00de631c5780e8d791d1432210c5ee0869af4e5c939c5ea94faba1cae2576db7dd734e170dde11ea46ed2be3e57ce591e1cfc61b11c3f69159d289b0781986e7cac20d7e1258942bf9503a241b9eb847a6ce10a53c84609488bbc6394e48a9b7cf2", proof_len: 5126, info: Some(RangeProofInfo { exp: 0, mantissa: 64, min_value: 0, max_value: 18446744073709551615 }), verify: Some((0, 18446744073709551615)), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 18446744073709551615, min_value: 0, max_value: 18446744073709551615, message: "" }), rewind64_message: Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000") },
    ];

    const RANGE_PROOF_FAILURES: [RangeProofFailure; 6] = [
        RangeProofFailure { min_value: 100, value: 50, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", exp: 0, min_bits: 0, sign_ok: false },
        RangeProofFailure { min_value: 0, value: 5, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", exp: 19, min_bits: 0, sign_ok: false },
        RangeProofFailure { min_value: 9223372036854775807, value: 1, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", exp: 0, min_bits: 0, sign_ok: false },
        RangeProofFailure { min_value: 9223372036854775808, value: 9223372036854775808, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", exp: 0, min_bits: 0, sign_ok: false },
        RangeProofFailure { min_value: 0, value: 5, blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", exp: 0, min_bits: 65, sign_ok: false },
        RangeProofFailure { min_value: 0, value: 5, blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141", exp: 0, min_bits: 0, sign_ok: false },
    ];

    const SHORT_BUFFER_PROOF_LEN: usize = 64;
    const SHORT_BUFFER_SIGN_OK: bool = false;

    const MUTATION_VECTORS: [MutationVector; 40] = [
        MutationVector { label: "value-1/base", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: Some((0, 1)), info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: Some(Rewound { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 1, min_value: 0, max_value: 1, message: "" }) },
        MutationVector { label: "value-1/header-bit-0", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "41009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 1, mantissa: 1, min_value: 0, max_value: 10 }), rewind: None },
        MutationVector { label: "value-1/header-bit-1", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40019b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 2, min_value: 0, max_value: 3 }), rewind: None },
        MutationVector { label: "value-1/header-high-bit", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "c0009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: None, rewind: None },
        MutationVector { label: "value-1/header-range-bit", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "00009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: -1, mantissa: 0, min_value: 0, max_value: 0 }), rewind: None },
        MutationVector { label: "value-1/header-min-bit", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "60009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 11192552012903097788, max_value: 11192552012903097789 }), rewind: None },
        MutationVector { label: "value-1/header-exp", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "5f009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: None, rewind: None },
        MutationVector { label: "value-1/sign-flags", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b51eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/point-byte-4", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53aec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/point-byte-11", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9ed9c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/point-byte-18", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f3dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/e0", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c94873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/last-s", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3d", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/second-last-s", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95073a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/last-s-max", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/last-s-zero", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c950000000000000000000000000000000000000000000000000000000000000000", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/truncated", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/extended", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c00", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-1/empty", commit: "03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "", verify: None, info: None, rewind: None },
        MutationVector { label: "value-1/wrong-commit", commit: "024d783ee3923e5aab933fece82455845ca70ecc00e902e237ffa6deccddc3f260", nonce: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", proof: "40009b53eec14b2c25bc9e99c6473dc27e8f7dbf97900751230ab22eea9464f63c7c7e52c76c6ee8c773d413896218358b017c70d886bf885ea37cc21023386b7c95873a0c16b5db0388667b7f8f047e91510b3a26ebb18190b490984dcff0457b3c", verify: None, info: Some(RangeProofInfo { exp: 0, mantissa: 1, min_value: 0, max_value: 1 }), rewind: None },
        MutationVector { label: "value-0-exp2/base", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: Some((0, 25500)), info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: Some(Rewound { blind: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", value: 0, min_value: 0, max_value: 25500, message: "" }) },
        MutationVector { label: "value-0-exp2/header-bit-0", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "43070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 3, mantissa: 8, min_value: 0, max_value: 255000 }), rewind: None },
        MutationVector { label: "value-0-exp2/header-bit-1", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42060081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 7, min_value: 0, max_value: 12700 }), rewind: None },
        MutationVector { label: "value-0-exp2/header-high-bit", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "c2070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: None, rewind: None },
        MutationVector { label: "value-0-exp2/header-range-bit", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "02070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: -1, mantissa: 0, min_value: 0, max_value: 0 }), rewind: None },
        MutationVector { label: "value-0-exp2/header-min-bit", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "62070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 36584128085762769, max_value: 36584128085788269 }), rewind: None },
        MutationVector { label: "value-0-exp2/header-exp", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "5f070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: None, rewind: None },
        MutationVector { label: "value-0-exp2/sign-flags", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070083f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/point-byte-4", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081b91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/point-byte-11", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddb5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/point-byte-18", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0e9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/e0", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992872a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/last-s", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0cb", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/second-last-s", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873295d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/last-s-max", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/last-s-zero", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d609928730000000000000000000000000000000000000000000000000000000000000000", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/truncated", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/extended", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca00", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
        MutationVector { label: "value-0-exp2/empty", commit: "0297855f402631f09e602e5ccadc219503f07cdd4c73b2215b5418f52a7fdbfcd9", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "", verify: None, info: None, rewind: None },
        MutationVector { label: "value-0-exp2/wrong-commit", commit: "0354397824e1fa70cc26fbcad9707087fc7ea323ccf66a4ec2a7bbd06186598630", nonce: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", proof: "42070081f91216f822d1ddf5b888efb23af0a9c618577cf21b1abe93082f76163964cc2713875dc2c6fde10e20b221bbf20ccebb19cddc7b245af03e048603d7447372273dd609dd946daea47d9b1a880de5e9cddaf93993aa6533102ff561f888e2209d80110c1e8e85ba78dae0c6ee50ec745e61c33cf2a3093ff4a9862ff72810ae3af7ac3747b7d160dd7f3801c9ab6501b841f518af8ecb97a78d975d4c279573de92b74b76fdfdc49455ea5ef8290dbf5f3fbeda442e57da3407bf5907eb46fbb1922804b3c4f51a0ee8fccce307e0ea0b06740f91aa3dd3ecedca9ab22ce3810af5c8a740b4068e5061b5e235973ba95900da6701dda72b86508547bdf23cdcd454413d504d0c90266b0418df1272eece70bde336c8b64d84d6e740cedac0f4e82955f469e3a4610d6801d32a6e5c6d79ce8f6124e264af43ee9c317829ea7fac1f999212079ed0ee1e06c8dfd21c984a12e784710419366a61a2fbc7785c74e873b114e021f2e444d0e280cafdc800bd585055c9b7578d900ffa46c4b35d6005ac2bc2a210d67a4259817254b319a9efd128f9856f965b6401ed9e52c8e3b4adf247a4ca20419bbd1a3a6be6a6e3d1782e8b709ab5e625b1c10e4ab3ae142925fcc8d802b1dcf11324945630b31f4cd3553c1b6bd3c9c73ffa57f808a64cdbab6448bb85a9a5c52e55609396d3f8766081c37f7591177deaad268a3e3e48e45df2fa0e0032cca5343805875c91c871daa6bbc49660bbb1410cb83175e5e1eaf4799ba67aaa2dc97c7dff4469c99d8f440c179f065a679272b0356cc2f796f1badaadc2048a851335c03119a445be729a6f423793274caeb0b3fd4d60992873a95d05b6b7707f7d9950b499eed3c3022a72fe7f722c7749f2d78736d74bd0ca", verify: None, info: Some(RangeProofInfo { exp: 2, mantissa: 8, min_value: 0, max_value: 25500 }), rewind: None },
    ];

    #[test]
    fn oracle_range_proofs() {
        for vector in RANGE_PROOF_VECTORS {
            let blind = bytes::<32>(vector.blind);
            let nonce = bytes::<32>(vector.nonce);
            let commit = bytes::<33>(vector.commit);
            assert_eq!(pedersen::commit(&blind, vector.value), Some(commit));
            let proof = sign(
                vector.min_value,
                &commit,
                &blind,
                &nonce,
                vector.exp as i8,
                vector.min_bits as u8,
                vector.value,
            );
            let proof = match proof {
                Some(proof) => proof,
                None => panic!("value {}: sign failed", vector.value),
            };
            assert_eq!(hex(&proof), vector.proof, "value {}", vector.value);
            assert_eq!(proof.len(), vector.proof_len);
            assert_eq!(get_info(&proof), vector.info);
            let bounds = verify(&commit, &proof);
            assert_eq!(bounds, vector.verify);
            let (min, max) = bounds.unwrap();
            assert!(min <= vector.value && vector.value <= max);
            check_rewind(rewind(&nonce, &commit, &proof), vector.rewind, "proof");
            // A 64-byte message buffer exercises the message extraction path.
            assert_eq!(
                rewind_with_capacity(&nonce, &commit, &proof, 64)
                    .map(|rewound| hex(&rewound.message)),
                vector.rewind64_message.map(|text| text.to_string()),
                "value {}",
                vector.value
            );
            // The same proof against a different commitment fails.
            let other = pedersen::commit(&nonce, vector.value).unwrap();
            assert_eq!(verify(&other, &proof), None);
        }
    }

    #[test]
    fn oracle_sign_failures() {
        for vector in RANGE_PROOF_FAILURES {
            let blind = bytes::<32>(vector.blind);
            let nonce = bytes::<32>(
                "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
            );
            let commit = pedersen::commit(&blind, vector.value).unwrap_or([0u8; 33]);
            assert_eq!(
                sign(
                    vector.min_value,
                    &commit,
                    &blind,
                    &nonce,
                    vector.exp as i8,
                    vector.min_bits as u8,
                    vector.value
                ),
                None,
                "min {} value {} blind {} exp {} min_bits {}",
                vector.min_value,
                vector.value,
                vector.blind,
                vector.exp,
                vector.min_bits
            );
            assert!(!vector.sign_ok);
        }
    }

    #[test]
    fn oracle_short_buffer() {
        let blind = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let nonce = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let commit = pedersen::commit(&blind, 1).unwrap();
        assert_eq!(SHORT_BUFFER_PROOF_LEN, 64);
        assert_eq!(
            sign_with_capacity(0, &commit, &blind, &nonce, 0, 0, 1, SHORT_BUFFER_PROOF_LEN)
                .is_some(),
            SHORT_BUFFER_SIGN_OK
        );
        // 98 bytes is exactly the proof for value 1 with exp 0.
        let full = sign(0, &commit, &blind, &nonce, 0, 0, 1).unwrap();
        assert_eq!(full.len(), 98);
        assert!(sign_with_capacity(0, &commit, &blind, &nonce, 0, 0, 1, 98).is_some());
        assert_eq!(
            sign_with_capacity(0, &commit, &blind, &nonce, 0, 0, 1, 97),
            None
        );
    }

    #[test]
    fn oracle_mutations() {
        for vector in MUTATION_VECTORS {
            let commit = bytes::<33>(vector.commit);
            let nonce = bytes::<32>(vector.nonce);
            let proof = hex_decode(vector.proof);
            assert_eq!(get_info(&proof), vector.info, "{}", vector.label);
            assert_eq!(verify(&commit, &proof), vector.verify, "{}", vector.label);
            check_rewind(rewind(&nonce, &commit, &proof), vector.rewind, vector.label);
        }
    }

    #[test]
    fn wrong_nonce_verifies_but_does_not_rewind() {
        let blind = bytes::<32>(
            "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100",
        );
        let nonce = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let commit = pedersen::commit(&blind, 123456789).unwrap();
        let proof = sign(0, &commit, &blind, &nonce, 1, 0, 123456789).unwrap();
        assert!(verify(&commit, &proof).is_some());
        let mut bad = nonce;
        bad[0] ^= 1;
        assert_eq!(rewind(&bad, &commit, &proof), None);
        assert_eq!(rewind(&nonce, &commit, &proof).unwrap().value, 123456789);
    }

    #[test]
    fn sign_rejects_out_of_range_parameters() {
        let blind = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let nonce = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let commit = pedersen::commit(&blind, 5).unwrap();
        // The minimum is above the value.
        assert_eq!(sign(6, &commit, &blind, &nonce, 0, 0, 5), None);
        // The exponent is outside -1..=18.
        assert_eq!(sign(0, &commit, &blind, &nonce, 19, 0, 5), None);
        assert_eq!(sign(0, &commit, &blind, &nonce, -2, 0, 5), None);
        // More than 64 bits.
        assert_eq!(sign(0, &commit, &blind, &nonce, 0, 65, 5), None);
        // The blind factor is not a scalar.
        let order = secp256k1::scalar_to_b32(&secp256k1::CURVE_ORDER);
        assert_eq!(sign(0, &commit, &order, &nonce, 0, 0, 5), None);
        // A zero blind is fine: the last ring's blind is the negation of the rest.
        assert!(sign(0, &commit, &[0u8; 32], &nonce, 0, 0, 5).is_some());
    }

    #[test]
    fn get_info_rejects_malformed_headers() {
        assert_eq!(get_info(&[]), None);
        assert_eq!(get_info(&[0u8; 64]), None);
        let blind = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let nonce = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let commit = pedersen::commit(&blind, 1).unwrap();
        let proof = sign(0, &commit, &blind, &nonce, 0, 0, 1).unwrap();
        assert!(get_info(&proof).is_some());
        // The high bit marks an invalid header.
        let mut bad = proof.clone();
        bad[0] |= 0x80;
        assert_eq!(get_info(&bad), None);
        // An exponent above 18 is rejected.
        let mut bad = proof.clone();
        bad[0] |= 0x40 | 19;
        assert_eq!(get_info(&bad), None);
        // A mantissa above 64 is rejected.
        let mut bad = proof.clone();
        bad[0] = 0x44;
        bad[1] = 64;
        assert_eq!(get_info(&bad), None);
    }

    #[test]
    fn exact_value_proof_has_no_range() {
        let blind = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let nonce = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let value = 987654321u64;
        let commit = pedersen::commit(&blind, value).unwrap();
        // exp = -1 proves an exact value: the header has no range bit, and
        // min = max = value.
        let proof = sign(0, &commit, &blind, &nonce, -1, 0, value).unwrap();
        assert_eq!(proof[0] & 0x40, 0);
        assert_eq!(get_info(&proof).unwrap().mantissa, 0);
        assert_eq!(verify(&commit, &proof), Some((value, value)));
        assert_eq!(rewind(&nonce, &commit, &proof).unwrap().value, value);
        // A commitment to another value fails.
        let other = pedersen::commit(&blind, value + 1).unwrap();
        assert_eq!(verify(&other, &proof), None);
    }
}
