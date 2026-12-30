//! Pedersen commitments over secp256k1.
//!
//! Ports `fc::ecc::blind`, `fc::ecc::blind_sum` and `fc::ecc::verify_sum` from
//! `libraries/fc/src/crypto/elliptic_secp256k1.cpp` (trust-ledger entry
//! TL-0001), which wrap secp256k1-zkp's `secp256k1_pedersen_commit`,
//! `secp256k1_pedersen_blind_sum` and `secp256k1_pedersen_verify_tally`.
//!
//! A commitment is `blind * G + value * H`, where `G` is the secp256k1
//! generator and `H` is zkp's second generator (`secp256k1_ge_const_g2` in
//! `group_impl.h`). `H` is "nothing up my sleeve": its x coordinate is the
//! SHA-256 of the uncompressed encoding of `G`, and its y is the even square
//! root of `x^3 + 7`, so nobody knows its discrete logarithm.
//!
//! The C++ types map as `commitment_type` = `[u8; 33]` (compressed point),
//! `blind_factor_type` = `[u8; 32]` (a scalar, big-endian) and
//! `range_proof_type` = `Vec<u8>`.

use super::secp256k1::{self, AffinePoint, PublicKey, GENERATOR, ORDER};
use super::u256;

/// The size of a `commitment_type`: a compressed point.
pub const COMMITMENT_SIZE: usize = 33;
/// The size of a `blind_factor_type`: a scalar in big-endian bytes.
pub const BLIND_FACTOR_SIZE: usize = 32;

/// The second generator `H` of the commitment, `secp256k1_ge_const_g2`.
///
/// `x = sha256(uncompressed G)`, `y` the even root:
/// `x = 50929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0`,
/// `y = 31d3c6863973926e049e637cb1b5f40a36dac28af1766968c30c2313f3a38904`.
pub const GENERATOR_H: AffinePoint = AffinePoint {
    x: [
        0x47bfee9ace803ac0,
        0x078a5a0f28ec96d5,
        0xb78b4b6035e97a5e,
        0x50929b74c1a04954,
    ],
    y: [
        0xc30c2313f3a38904,
        0x36dac28af1766968,
        0x049e637cb1b5f40a,
        0x31d3c6863973926e,
    ],
    infinity: false,
};

/// `k * H`.
pub fn mul_h(k: &[u64; 4]) -> AffinePoint {
    GENERATOR_H.mul(k)
}

/// `blind * G + value * H` as a point, or `None` when it is the identity.
pub fn commit_point(blind: &[u64; 4], value: u64) -> Option<AffinePoint> {
    let point = GENERATOR
        .mul(blind)
        .add(&GENERATOR_H.mul(&u256::from_u64(value)));
    if point.is_infinity() {
        None
    } else {
        Some(point)
    }
}

/// `fc::ecc::blind`: the 33-byte compressed commitment `blind * G + value * H`.
///
/// Fails when the blind factor is not a scalar in `[0, n)` or the commitment
/// is the point at infinity, like `secp256k1_pedersen_commit`.
pub fn commit(blind: &[u8; 32], value: u64) -> Option<[u8; 33]> {
    let (scalar, overflow) = secp256k1::scalar_from_b32(blind);
    if overflow {
        return None;
    }
    let point = commit_point(&scalar, value)?;
    secp256k1::serialize_compressed(&point)
}

/// `fc::ecc::blind_sum`: `sum(blinds[..non_neg]) - sum(blinds[non_neg..])`
/// modulo the group order.
///
/// The result is the blind factor that balances commitments whose values sum
/// to zero. Fails when any input is not a scalar in `[0, n)`.
pub fn blind_sum(blinds: &[[u8; 32]], non_neg: u32) -> Option<[u8; 32]> {
    let mut acc = u256::ZERO;
    let mut i = 0;
    while i < blinds.len() {
        let (mut x, overflow) = secp256k1::scalar_from_b32(&blinds[i]);
        if overflow {
            return None;
        }
        if i as u32 >= non_neg {
            x = ORDER.neg(&x);
        }
        acc = ORDER.add(&acc, &x);
        i += 1;
    }
    Some(u256::to_be_bytes(&acc))
}

/// Parse a 33-byte compressed commitment.
fn parse_commitment(bytes: &[u8; 33]) -> Option<AffinePoint> {
    PublicKey::from_compressed(bytes).map(|key| key.point())
}

/// `fc::ecc::verify_sum`: true when
/// `sum(commits) - sum(neg_commits) == excess * H`.
///
/// This is `secp256k1_pedersen_verify_tally`. It returns false when any
/// commitment is not a valid compressed point.
pub fn verify_sum(commits: &[[u8; 33]], neg_commits: &[[u8; 33]], excess: i64) -> bool {
    let mut acc = AffinePoint::infinity();
    if excess != 0 {
        let magnitude = if excess < 0 {
            excess.wrapping_neg() as u64
        } else {
            excess as u64
        };
        let point = mul_h(&u256::from_u64(magnitude));
        acc = if excess < 0 { point.negate() } else { point };
    }
    for commitment in neg_commits {
        match parse_commitment(commitment) {
            Some(point) => acc = acc.add(&point),
            None => return false,
        }
    }
    acc = acc.negate();
    for commitment in commits {
        match parse_commitment(commitment) {
            Some(point) => acc = acc.add(&point),
            None => return false,
        }
    }
    acc.is_infinity()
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

    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::new();
        for &b in bytes {
            out.push(DIGITS[(b >> 4) as usize] as char);
            out.push(DIGITS[(b & 0xf) as usize] as char);
        }
        out
    }

    #[test]
    fn generator_h_is_the_zkp_second_generator() {
        assert!(GENERATOR_H.on_curve());
        assert!(!GENERATOR_H.is_infinity());
        assert_ne!(GENERATOR_H, GENERATOR);
        assert_ne!(GENERATOR_H, GENERATOR.negate());
        // The compressed encoding of H from the oracle.
        assert_eq!(
            hex(&secp256k1::serialize_compressed(&GENERATOR_H).unwrap()),
            "0250929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0"
        );
        // H is not a small multiple of G, which the known multiples show.
        assert_ne!(GENERATOR_H, GENERATOR.mul(&u256::from_u64(2)));
        assert_ne!(GENERATOR_H, GENERATOR.mul(&u256::from_u64(3)));
        // n * H is the identity, and (n - 1) * H is -H.
        assert!(mul_h(&secp256k1::CURVE_ORDER).is_infinity());
        assert_eq!(
            mul_h(&ORDER.sub(&secp256k1::CURVE_ORDER, &u256::ONE)),
            GENERATOR_H.negate()
        );
    }

    #[test]
    fn commitments_add_like_their_witnesses() {
        let blind_a = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let blind_b = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let (a, overflow) = secp256k1::scalar_from_b32(&blind_a);
        assert!(!overflow);
        let (b, overflow) = secp256k1::scalar_from_b32(&blind_b);
        assert!(!overflow);
        let sum = ORDER.add(&a, &b);
        let left = commit_point(&a, 5).unwrap().add(&commit_point(&b, 7).unwrap());
        assert_eq!(left, commit_point(&sum, 12).unwrap());
        // The same blind and value give the same commitment.
        assert_eq!(commit(&blind_a, 9), commit(&blind_a, 9));
        // A blind of zero and value zero is the identity, which has no encoding.
        assert_eq!(commit(&[0u8; 32], 0), None);
        assert_eq!(commit_point(&u256::ZERO, 0), None);
        // H and G are independent: committing to the same value with
        // different blinds gives different points.
        assert_ne!(commit(&blind_a, 1), commit(&blind_b, 1));
    }

    #[test]
    fn blind_sum_balances_commitments() {
        let blind_a = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let blind_b = bytes::<32>(
            "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321",
        );
        let sum = blind_sum(&[blind_a, blind_b], 2).unwrap();
        // The summed blind is the scalar sum.
        let (s, overflow) = secp256k1::scalar_from_b32(&sum);
        assert!(!overflow);
        let (a, _) = secp256k1::scalar_from_b32(&blind_a);
        let (b, _) = secp256k1::scalar_from_b32(&blind_b);
        assert_eq!(s, ORDER.add(&a, &b));
        // The commitment to the summed values under the summed blind is the
        // sum of the commitments.
        let combined = commit_point(&a, 3)
            .unwrap()
            .add(&commit_point(&b, 4).unwrap());
        assert_eq!(commit(&sum, 7), secp256k1::serialize_compressed(&combined));
        // Negating the inputs is the same as asking for no positive ones.
        let negated = u256::to_be_bytes(&ORDER.neg(&s));
        assert_eq!(blind_sum(&[blind_a, blind_b], 0).unwrap(), negated);
        // Out-of-range blinds are rejected.
        let order = u256::to_be_bytes(&secp256k1::CURVE_ORDER);
        assert_eq!(blind_sum(&[order], 1), None);
        assert_eq!(blind_sum(&[blind_a, order], 1), None);
        // Empty input is zero.
        assert_eq!(blind_sum(&[], 0), Some([0u8; 32]));
    }

    #[test]
    fn verify_sum_accepts_balanced_and_rejects_the_rest() {
        let blind = bytes::<32>(
            "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef",
        );
        let commit_5 = commit(&blind, 5).unwrap();
        let commit_3 = commit(&blind, 3).unwrap();
        // 5 - 3 = 2.
        assert!(verify_sum(&[commit_5], &[commit_3], 2));
        assert!(!verify_sum(&[commit_5], &[commit_3], 3));
        assert!(!verify_sum(&[commit_5], &[commit_3], -2));
        // 5 - 5 = 0.
        assert!(verify_sum(&[commit_5], &[commit_5], 0));
        // Empty tallies balance only at zero.
        assert!(verify_sum(&[], &[], 0));
        assert!(!verify_sum(&[], &[], 1));
        // A wrong blind breaks the G part even with the right excess.
        let other = commit(&bytes::<32>(
            "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100",
        ), 5)
        .unwrap();
        assert!(!verify_sum(&[commit_5], &[other], 0));
        // Invalid commitments are rejected.
        assert!(!verify_sum(&[[0u8; 33]], &[], 0));
        let mut bad_prefix = commit_5;
        bad_prefix[0] = 4;
        assert!(!verify_sum(&[bad_prefix], &[], 0));
    }

    // BEGIN ORACLE VECTORS
    // Generated by .build/rangeproof-oracle/oracle.c -- do not edit.
    // Oracle: vendored secp256k1-zkp (bitshares fork, commit bd067945ead3b514fba884abd0de95fc4b5db9ae).

    struct CommitVector {
        blind: &'static str,
        value: u64,
        commit: Option<&'static str>,
    }

    struct BlindSumVector {
        blinds: &'static [&'static str],
        non_neg: u32,
        sum: Option<&'static str>,
    }

    struct TallyVector {
        commits: &'static [&'static str],
        neg_commits: &'static [&'static str],
        excess: i64,
        ok: bool,
    }

    const COMMIT_VECTORS: [CommitVector; 15] = [
        CommitVector { blind: "0000000000000000000000000000000000000000000000000000000000000000", value: 0, commit: None },
        CommitVector { blind: "0000000000000000000000000000000000000000000000000000000000000000", value: 1, commit: Some("0250929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0") },
        CommitVector { blind: "0000000000000000000000000000000000000000000000000000000000000001", value: 0, commit: Some("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798") },
        CommitVector { blind: "0000000000000000000000000000000000000000000000000000000000000001", value: 1, commit: Some("03337b7285fc31a330c3e05d10c1cbbc009bf37c9c5dcf192adfd221bc8450d79a") },
        CommitVector { blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", value: 0, commit: Some("0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798") },
        CommitVector { blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", value: 9223372036854775807, commit: Some("02d99e601ceb5390cb074a53a471393baeff7b085013ec3ef8d237010ee9e471df") },
        CommitVector { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 0, commit: Some("02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d") },
        CommitVector { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 1, commit: Some("03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a") },
        CommitVector { blind: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", value: 9223372036854775807, commit: Some("02818fdcd15f6e65c42cde82ce82876b0d7721a3d23c3f9e53a749e0b5d452c5b2") },
        CommitVector { blind: "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", value: 9223372036854775808, commit: Some("023b80059f8899c6eba9f705fb1071ceee5e8322ee6fded7ad4c7b2717ed830636") },
        CommitVector { blind: "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100", value: 18446744073709551615, commit: Some("02af617a9ff7bd5e7c3a68999372c353a81a8a3660bf2ca29c1d599fcdf10cd2c4") },
        CommitVector { blind: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", value: 16045690984503098046, commit: Some("03705064daefbdc72fc07baf3521950ce9ad132de013cbdb624510356983364d07") },
        CommitVector { blind: "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141", value: 5, commit: None },
        CommitVector { blind: "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a", value: 42, commit: Some("026f3a46c4b45ee8c278610723d6e97cade886fa6cf72aba00e5601f49456e869d") },
        CommitVector { blind: "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", value: 18446744073709551615, commit: Some("02189faee53689c0de890e55390bb24bef26cd104ad0e7e44085018852645e2d4e") },
    ];

    const BLIND_SUM_VECTORS: [BlindSumVector; 12] = [
        BlindSumVector { blinds: &[], non_neg: 0, sum: Some("0000000000000000000000000000000000000000000000000000000000000000") },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef"], non_neg: 1, sum: Some("1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef") },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef"], non_neg: 0, sum: Some("edcba9876f543210edcba9876f54320fa87a866e1e9cd24cad9e08143f8a7352") },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321"], non_neg: 2, sum: Some("111110821811111111111082181111125662339b68c870d5513eb1f547dacfcf") },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321"], non_neg: 1, sum: Some("13579c6f09468acd13579c6f09468acbce067955b88f2b08d329fafbd97ccc0f") },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", "fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", "0f0e0d0c0b0a090807060504030201000f0e0d0c0b0a09080706050403020100"], non_neg: 0, sum: Some("dfe0e271dce4e5e6e7e8ea79e4ecedec553e9c3f3b76265e678da79385597072") },
        BlindSumVector { blinds: &["fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", "0000000000000000000000000000000000000000000000000000000000000001"], non_neg: 2, sum: Some("0000000000000000000000000000000000000000000000000000000000000000") },
        BlindSumVector { blinds: &["fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140", "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140"], non_neg: 2, sum: Some("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd036413f") },
        BlindSumVector { blinds: &["fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141"], non_neg: 0, sum: None },
        BlindSumVector { blinds: &["1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef", "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141"], non_neg: 1, sum: None },
        BlindSumVector { blinds: &["0000000000000000000000000000000000000000000000000000000000000000", "0000000000000000000000000000000000000000000000000000000000000000", "0000000000000000000000000000000000000000000000000000000000000000"], non_neg: 0, sum: Some("0000000000000000000000000000000000000000000000000000000000000000") },
        BlindSumVector { blinds: &["fedcba0987654321fedcba0987654321fedcba0987654321fedcba0987654321", "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef"], non_neg: 1, sum: Some("eca86390f6b97532eca86390f6b97532eca86390f6b97532eca86390f6b97532") },
    ];

    const TALLY_VECTORS: [TallyVector; 14] = [
        TallyVector { commits: &[], neg_commits: &[], excess: 0, ok: true },
        TallyVector { commits: &[], neg_commits: &[], excess: 1, ok: false },
        TallyVector { commits: &["02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d"], neg_commits: &["02bb50e2d89a4ed70663d080659fe0ad4b9bc3e06c17a227433966cb59ceee020d"], excess: 0, ok: true },
        TallyVector { commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a"], neg_commits: &["02ebaeb8502f033c1b237353366c553275fa349241887a0f02949503ccb87fb68d"], excess: 0, ok: false },
        TallyVector { commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", "024d783ee3923e5aab933fece82455845ca70ecc00e902e237ffa6deccddc3f260"], neg_commits: &["0309dd34862d6a483e254ca30da0d11ce0f76d5a319a89273f8b4338e5098bf980"], excess: 0, ok: true },
        TallyVector { commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a", "024d783ee3923e5aab933fece82455845ca70ecc00e902e237ffa6deccddc3f260"], neg_commits: &["0309dd34862d6a483e254ca30da0d11ce0f76d5a319a89273f8b4338e5098bf980"], excess: 1, ok: false },
        TallyVector { commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a"], neg_commits: &[], excess: 0, ok: false },
        TallyVector { commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a"], neg_commits: &["03e20c4858090a9281e03b25c6b028268d967ac2fe20797be448babebe0c03046a"], excess: 1, ok: false },
        TallyVector { commits: &["022ed557f5ad336b31a49857e4e9664954ac33385aa20a93e2d64bfe7f08f51277"], neg_commits: &[], excess: 0, ok: false },
        TallyVector { commits: &["037368654ea18854080e8cac1ecc76274e5cb6d0ad97f0a97f367a7dc3b0e5b79f"], neg_commits: &[], excess: 3, ok: false },
        TallyVector { commits: &["037368654ea18854080e8cac1ecc76274e5cb6d0ad97f0a97f367a7dc3b0e5b79f"], neg_commits: &["0257f870bc136f4534b8cea78624e3c8d20ffffc1dc110edbb49c071a29eb0c7d0"], excess: -2, ok: true },
        TallyVector { commits: &["037368654ea18854080e8cac1ecc76274e5cb6d0ad97f0a97f367a7dc3b0e5b79f"], neg_commits: &["0257f870bc136f4534b8cea78624e3c8d20ffffc1dc110edbb49c071a29eb0c7d0"], excess: 2, ok: false },
        TallyVector { commits: &["000000000000000000000000000000000000000000000000000000000000000000"], neg_commits: &[], excess: 0, ok: false },
        TallyVector { commits: &["040000000000000000000000000000000000000000000000000000000000000000"], neg_commits: &[], excess: 0, ok: false },
    ];

    #[test]
    fn oracle_commitments() {
        for vector in COMMIT_VECTORS {
            let blind = bytes::<32>(vector.blind);
            assert_eq!(
                commit(&blind, vector.value).map(|c| hex(&c)),
                vector.commit.map(|text| text.to_string()),
                "blind {} value {}",
                vector.blind,
                vector.value
            );
        }
    }

    #[test]
    fn oracle_blind_sums() {
        for vector in BLIND_SUM_VECTORS {
            let mut blinds = Vec::new();
            for text in vector.blinds {
                blinds.push(bytes::<32>(text));
            }
            assert_eq!(
                blind_sum(&blinds, vector.non_neg).map(|b| hex(&b)),
                vector.sum.map(|text| text.to_string()),
                "blinds {:?} non_neg {}",
                vector.blinds,
                vector.non_neg
            );
        }
    }

    #[test]
    fn oracle_tallies() {
        for vector in TALLY_VECTORS {
            let mut commits = Vec::new();
            for text in vector.commits {
                commits.push(bytes::<33>(text));
            }
            let mut neg_commits = Vec::new();
            for text in vector.neg_commits {
                neg_commits.push(bytes::<33>(text));
            }
            assert_eq!(
                verify_sum(&commits, &neg_commits, vector.excess),
                vector.ok,
                "commits {:?} neg {:?} excess {}",
                vector.commits,
                vector.neg_commits,
                vector.excess
            );
        }
    }
    // END ORACLE VECTORS
}
