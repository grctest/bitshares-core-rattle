//! The secp256k1 boundary of `fc::ecc` for the genesis tools.
//!
//! `fc::ecc::private_key::regenerate(secret)` does no curve work: the C++
//! (`elliptic_impl_priv.cpp`) stores the 32-byte secret unchanged, so the
//! regeneration and the `fc::sha256::hash(seed)` in front of it are ported
//! here in full ([`seed_secret`]).
//!
//! `private_key::get_public_key()` calls `secp256k1_ec_pubkey_create`; the
//! workspace's `platform-crypto` implements secp256k1, so [`Secp256k1`] does
//! the real scalar multiplication and returns the compressed
//! [`PublicKeyType`]. The public-key string, the address
//! (`protocol::types::public_key::PublicKeyType::to_address`) and WIF encoding
//! (`util_misc::key_conversion`) are complete as well.

use std::fmt;

use platform_crypto::sha256::Sha256;
use protocol::types::public_key::PublicKeyType;

/// `sizeof(fc::ecc::private_key_secret)`.
pub const PRIVATE_KEY_SECRET_SIZE: usize = 32;

/// `fc::ecc::private_key_secret`: the 32-byte scalar.
pub type PrivateKeySecret = [u8; PRIVATE_KEY_SECRET_SIZE];

/// Why a public key could not be derived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EccError {
    /// The 32-byte secret is zero or not below the secp256k1 group order.
    InvalidPrivateKey,
}

impl fmt::Display for EccError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EccError::InvalidPrivateKey => {
                f.write_str("invalid secp256k1 private key")
            }
        }
    }
}

impl std::error::Error for EccError {}

/// Derives a compressed secp256k1 public key from a private-key secret.
pub trait PublicKeyDeriver {
    /// `private_key::get_public_key()`.
    fn derive_public_key(&self, secret: &PrivateKeySecret) -> Result<PublicKeyType, EccError>;
}

/// The real deriver, over `platform_crypto::ecc`'s secp256k1 implementation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Secp256k1;

impl PublicKeyDeriver for Secp256k1 {
    fn derive_public_key(&self, secret: &PrivateKeySecret) -> Result<PublicKeyType, EccError> {
        let key = platform_crypto::ecc::PrivateKey::from_bytes(secret)
            .ok_or(EccError::InvalidPrivateKey)?;
        let compressed = key.get_public_key().serialize();
        Ok(PublicKeyType::new(fc_crypto::ecc::PublicKeyData::new(
            compressed,
        )))
    }
}

/// `fc::sha256::hash(seed)`: the private-key secret of a dev key.
pub fn seed_secret(seed: &str) -> PrivateKeySecret {
    Sha256::digest(seed.as_bytes())
}

/// `fc::ecc::private_key::regenerate(secret)`: keep the secret.
///
/// The C++ constructor stores the secret without validating it against the
/// curve order, so neither does this.
pub fn regenerate(secret: PrivateKeySecret) -> PrivateKeySecret {
    secret
}

#[cfg(test)]
pub mod test_keys {
    //! A deterministic stand-in for secp256k1, for tests only.
    //!
    //! [`DeterministicTestDeriver`] returns `0x02 || secret` as the compressed
    //! public key. That is *not* a curve point: it exists so the surrounding
    //! logic (dev-key naming, JSON, addresses, witness wiring) can be tested
    //! before the curve is ported. The address hash over these bytes is real.

    use super::*;
    use fc_crypto::ecc::PublicKeyData;

    /// A test-only deriver: the key is a fixed function of the secret.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DeterministicTestDeriver;

    impl PublicKeyDeriver for DeterministicTestDeriver {
        fn derive_public_key(
            &self,
            secret: &PrivateKeySecret,
        ) -> Result<PublicKeyType, EccError> {
            let mut key = [0u8; 33];
            key[0] = 0x02;
            key[1..].copy_from_slice(secret);
            Ok(PublicKeyType::new(PublicKeyData::new(key)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_keys::DeterministicTestDeriver;
    use super::*;

    #[test]
    fn seed_secret_is_sha256_of_the_seed() {
        // FIPS 180-4 / NIST vector for "abc".
        assert_eq!(
            seed_secret("abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                0xff, 0x61, 0xf2, 0x00, 0x15, 0xad
            ]
        );
        // "devkey-owner-0", computed independently with Python's hashlib.
        assert_eq!(
            seed_secret("devkey-owner-0"),
            [
                0xf6, 0xac, 0xe9, 0x09, 0x50, 0x1e, 0xca, 0x51, 0x49, 0xc3, 0xb7, 0xfd, 0xfa,
                0x0b, 0xf4, 0x31, 0x07, 0xef, 0x49, 0xbf, 0xf5, 0x8c, 0x26, 0x5b, 0xd8, 0x3c,
                0x96, 0xbe, 0xae, 0x2d, 0x36, 0xe9
            ]
        );
    }

    #[test]
    fn regenerate_keeps_the_secret() {
        let secret = seed_secret("x");
        assert_eq!(regenerate(secret), secret);
    }

    #[test]
    fn secp256k1_derives_the_real_public_key() {
        let secret = seed_secret("devkey-owner-0");
        let real = Secp256k1.derive_public_key(&secret).unwrap();
        let expected = platform_crypto::ecc::PrivateKey::from_bytes(&secret)
            .unwrap()
            .get_public_key()
            .serialize();
        assert_eq!(real.key_data.0, expected);
        // Zero and scalar >= n are rejected.
        assert_eq!(
            Secp256k1.derive_public_key(&[0u8; 32]),
            Err(EccError::InvalidPrivateKey)
        );
        assert_eq!(
            Secp256k1.derive_public_key(&[0xffu8; 32]),
            Err(EccError::InvalidPrivateKey)
        );
        assert_eq!(
            EccError::InvalidPrivateKey.to_string(),
            "invalid secp256k1 private key"
        );
        // The deterministic stand-in still has the documented test shape.
        let key = DeterministicTestDeriver.derive_public_key(&secret).unwrap();
        assert_eq!(key.key_data.0[0], 0x02);
        assert_eq!(&key.key_data.0[1..], &secret);
    }
}
