//! Port of `libraries/utilities/key_conversion.cpp` and
//! `libraries/utilities/include/graphene/utilities/key_conversion.hpp`.
//!
//! The C++ code converts a 32-byte `fc::sha256` secret to and from Wallet
//! Import Format: the version byte `0x80`, the secret, and the first four
//! bytes of SHA-256d over both, encoded in base58.
//!
//! Two C++ behaviors are quirks and are preserved:
//!
//! - [`wif_to_key`] accepts a checksum that is the first four bytes of a
//!   *single* SHA-256 as well as the usual double SHA-256.
//! - It never checks the version byte: it drops the first byte whatever it
//!   is.
//!
//! The port works on the 32-byte secret; callers that need the fc key type use
//! `platform_crypto::ecc::PrivateKey` from the same secret. Base58 and SHA-256
//! come through [`WifPrimitives`]; see `wif_primitives` for the cross-crate
//! wiring.

use crate::wif_primitives::{WorkspacePrimitives, WifPrimitives};

/// The WIF version byte for a private key: Bitcoin's `0x80`.
pub const WIF_VERSION: u8 = 0x80;

/// Size of the checksum appended to a WIF string.
pub const WIF_CHECKSUM_SIZE: usize = 4;

/// Size of a private key secret.
pub const WIF_SECRET_SIZE: usize = 32;

/// `key_to_wif(const fc::sha256&)` with the local primitives.
pub fn key_to_wif(secret: &[u8; WIF_SECRET_SIZE]) -> String {
    key_to_wif_with(&WorkspacePrimitives, secret)
}

/// `key_to_wif(const fc::sha256&)`, over any primitive provider.
pub fn key_to_wif_with<P: WifPrimitives>(primitives: &P, secret: &[u8; WIF_SECRET_SIZE]) -> String {
    let mut payload = [0u8; 1 + WIF_SECRET_SIZE];
    payload[0] = WIF_VERSION;
    payload[1..].copy_from_slice(secret);

    let digest = primitives.sha256(&payload);
    let digest = primitives.sha256(&digest);

    let mut data = [0u8; 1 + WIF_SECRET_SIZE + WIF_CHECKSUM_SIZE];
    data[..payload.len()].copy_from_slice(&payload);
    data[payload.len()..].copy_from_slice(&digest[..WIF_CHECKSUM_SIZE]);
    primitives.base58_encode(&data)
}

/// `wif_to_key` with the local primitives.
pub fn wif_to_key(wif: &str) -> Option<[u8; WIF_SECRET_SIZE]> {
    wif_to_key_with(&WorkspacePrimitives, wif)
}

/// `wif_to_key`, over any primitive provider.
///
/// Returns the 32-byte secret. Anything the C++ would reject, or that would
/// make it throw while constructing the private key, is `None` here. Like the
/// C++ `private_key` storage, no scalar-range check is done in this conversion;
/// `platform_crypto::ecc::PrivateKey::from_bytes` performs range validation
/// when callers need a curve key.
pub fn wif_to_key_with<P: WifPrimitives>(
    primitives: &P,
    wif: &str,
) -> Option<[u8; WIF_SECRET_SIZE]> {
    let wif_bytes = match primitives.base58_decode(wif) {
        Ok(bytes) => bytes,
        Err(_) => return None,
    };
    // The C++ checks only for a version byte and a checksum.
    if wif_bytes.len() < 1 + WIF_SECRET_SIZE + WIF_CHECKSUM_SIZE {
        return None;
    }
    let payload_len = wif_bytes.len() - WIF_CHECKSUM_SIZE;
    // `fc::variant(key_bytes, 1).as<private_key>(1)` requires exactly 32 bytes.
    if payload_len != 1 + WIF_SECRET_SIZE {
        return None;
    }

    let mut secret = [0u8; WIF_SECRET_SIZE];
    secret.copy_from_slice(&wif_bytes[1..payload_len]);

    let check = primitives.sha256(&wif_bytes[..payload_len]);
    let check2 = primitives.sha256(&check);
    let checksum = &wif_bytes[payload_len..];

    let single = check[0] == checksum[0]
        && check[1] == checksum[1]
        && check[2] == checksum[2]
        && check[3] == checksum[3];
    let double = check2[0] == checksum[0]
        && check2[1] == checksum[1]
        && check2[2] == checksum[2]
        && check2[3] == checksum[3];
    if single || double { Some(secret) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wif_primitives::Base58Error;

    /// The well-known Bitcoin vector for this secret.
    const VECTOR_SECRET: [u8; 32] = [
        0x0c, 0x28, 0xfc, 0xa3, 0x86, 0xc7, 0xa2, 0x27, 0x60, 0x0b, 0x2f, 0xe5, 0x0b, 0x7c, 0xae,
        0x11, 0xec, 0x86, 0xd3, 0xbf, 0x1f, 0xbe, 0x47, 0x1b, 0xe8, 0x98, 0x27, 0xe1, 0x9d, 0x72,
        0xaa, 0x1d,
    ];
    const VECTOR_WIF: &str = "5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ";

    #[test]
    fn known_vector_round_trips() {
        assert_eq!(key_to_wif(&VECTOR_SECRET), VECTOR_WIF);
        assert_eq!(wif_to_key(VECTOR_WIF), Some(VECTOR_SECRET));
    }

    #[test]
    fn more_secrets_round_trip() {
        let mut secret = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            secret[i] = i as u8;
            i += 1;
        }
        assert_eq!(wif_to_key(&key_to_wif(&secret)), Some(secret));

        let zero = [0u8; 32];
        assert_eq!(wif_to_key(&key_to_wif(&zero)), Some(zero));

        let high = [0xffu8; 32];
        assert_eq!(wif_to_key(&key_to_wif(&high)), Some(high));
    }

    #[test]
    fn single_sha256_checksum_is_accepted() {
        // The C++ compares the trailing four bytes with the first four bytes
        // of either sha256(payload) or sha256(sha256(payload)).
        let primitives = WorkspacePrimitives;
        let mut payload = [0u8; 33];
        payload[0] = WIF_VERSION;
        payload[1..].copy_from_slice(&VECTOR_SECRET);
        let checksum = primitives.sha256(&payload);
        let mut data = [0u8; 37];
        data[..33].copy_from_slice(&payload);
        data[33..].copy_from_slice(&checksum[..4]);
        let wif = primitives.base58_encode(&data);
        assert_ne!(wif, VECTOR_WIF);
        assert_eq!(wif_to_key(&wif), Some(VECTOR_SECRET));
    }

    #[test]
    fn a_bad_checksum_is_rejected() {
        let primitives = WorkspacePrimitives;
        let mut payload = [0u8; 33];
        payload[0] = WIF_VERSION;
        payload[1..].copy_from_slice(&VECTOR_SECRET);
        let mut data = [0u8; 37];
        data[..33].copy_from_slice(&payload);
        data[33..].copy_from_slice(&[0, 0, 0, 0]);
        let wif = primitives.base58_encode(&data);
        assert_eq!(wif_to_key(&wif), None);
    }

    #[test]
    fn the_version_byte_is_not_checked() {
        // wif_to_key only drops the first byte; 0x81 decodes the same secret.
        let primitives = WorkspacePrimitives;
        let mut payload = [0u8; 33];
        payload[0] = 0x81;
        payload[1..].copy_from_slice(&VECTOR_SECRET);
        let digest = primitives.sha256(&primitives.sha256(&payload));
        let mut data = [0u8; 37];
        data[..33].copy_from_slice(&payload);
        data[33..].copy_from_slice(&digest[..4]);
        let wif = primitives.base58_encode(&data);
        assert_eq!(wif_to_key(&wif), Some(VECTOR_SECRET));
    }

    #[test]
    fn malformed_inputs_are_rejected() {
        // Invalid base58 character.
        assert_eq!(wif_to_key("0"), None);
        // Too short: fewer than version + secret + checksum bytes.
        assert_eq!(wif_to_key("jzid"), None);
        // A payload that is not 32 bytes: the C++ private_key conversion
        // would throw, so the port returns None. 34 payload bytes still pass
        // the length check, which only requires version + checksum.
        let primitives = WorkspacePrimitives;
        let wrong_payload = [WIF_VERSION; 34];
        let digest = primitives.sha256(&primitives.sha256(&wrong_payload));
        let mut data = [0u8; 38];
        data[..34].copy_from_slice(&wrong_payload);
        data[34..].copy_from_slice(&digest[..4]);
        assert_eq!(wif_to_key(&primitives.base58_encode(&data)), None);
    }

    #[test]
    fn error_type_mirrors_fc_crypto() {
        assert_eq!(
            Base58Error::InvalidCharacter { byte: b'!' }.to_string(),
            "invalid base58 character 0x21"
        );
    }
}
