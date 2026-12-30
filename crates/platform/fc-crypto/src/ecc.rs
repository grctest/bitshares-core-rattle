//! Key containers from `fc/crypto/elliptic.hpp`.
//!
//! Only the byte containers are here: a compressed public key is 33 bytes and
//! a compact signature is 65. Curve validation, signing and ECDH live in the
//! native `platform_crypto` implementations.

use std::fmt;

use platform_crypto::sha256::Sha256;

/// The size of a compressed public key.
pub const PUBLIC_KEY_SIZE: usize = 33;
/// The size of a compact (recoverable) signature.
pub const COMPACT_SIGNATURE_SIZE: usize = 65;

/// `fc::ecc::public_key_data`: a 33-byte compressed key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKeyData(pub [u8; PUBLIC_KEY_SIZE]);

impl Default for PublicKeyData {
    fn default() -> Self {
        Self([0u8; PUBLIC_KEY_SIZE])
    }
}

impl PublicKeyData {
    pub fn new(bytes: [u8; PUBLIC_KEY_SIZE]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; PUBLIC_KEY_SIZE] {
        &self.0
    }

    /// All-zero, as `zero_initialized_array` defaults.
    pub fn is_empty(&self) -> bool {
        self.0 == [0u8; PUBLIC_KEY_SIZE]
    }

    pub fn to_hex(&self) -> String {
        crate::hex::to_hex(&self.0)
    }

    pub fn from_hex(text: &str) -> Result<Self, crate::hex::HexError> {
        let mut out = [0u8; PUBLIC_KEY_SIZE];
        crate::hex::from_hex(text.as_bytes(), &mut out)?;
        Ok(Self(out))
    }
}

impl std::fmt::Debug for PublicKeyData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PublicKeyData({})", self.to_hex())
    }
}

impl std::fmt::Display for PublicKeyData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

/// `fc::ecc::compact_signature`: a 65-byte recoverable signature.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompactSignature(pub [u8; COMPACT_SIGNATURE_SIZE]);

impl Default for CompactSignature {
    fn default() -> Self {
        Self([0u8; COMPACT_SIGNATURE_SIZE])
    }
}

impl CompactSignature {
    pub fn new(bytes: [u8; COMPACT_SIGNATURE_SIZE]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; COMPACT_SIGNATURE_SIZE] {
        &self.0
    }
}

impl std::fmt::Debug for CompactSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CompactSignature({})", crate::hex::to_hex(&self.0))
    }
}

/// Why a base58 public key could not be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicKeyError {
    Base58(crate::base58::Base58Error),
    InvalidLength(usize),
    InvalidChecksum,
}

impl fmt::Display for PublicKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PublicKeyError::Base58(error) => write!(f, "{error}"),
            PublicKeyError::InvalidLength(length) => {
                write!(f, "public key is {length} bytes, expected 37")
            }
            PublicKeyError::InvalidChecksum => write!(f, "invalid public key checksum"),
        }
    }
}

impl From<crate::base58::Base58Error> for PublicKeyError {
    fn from(error: crate::base58::Base58Error) -> Self {
        PublicKeyError::Base58(error)
    }
}

/// `fc::ecc::public_key::to_base58`: base58(key || first 4 bytes of
/// SHA-256(key)), with no address prefix.
pub fn public_key_to_base58(key: &PublicKeyData) -> String {
    let check = Sha256::digest(&key.0);
    let mut data = [0u8; PUBLIC_KEY_SIZE + 4];
    data[..PUBLIC_KEY_SIZE].copy_from_slice(&key.0);
    data[PUBLIC_KEY_SIZE..].copy_from_slice(&check[..4]);
    crate::base58::to_base58(&data)
}

/// `fc::ecc::public_key::from_base58`.
pub fn public_key_from_base58(text: &str) -> Result<PublicKeyData, PublicKeyError> {
    let data = crate::base58::from_base58(text)?;
    if data.len() != PUBLIC_KEY_SIZE + 4 {
        return Err(PublicKeyError::InvalidLength(data.len()));
    }
    let check = Sha256::digest(&data[..PUBLIC_KEY_SIZE]);
    if data[PUBLIC_KEY_SIZE..] != check[..4] {
        return Err(PublicKeyError::InvalidChecksum);
    }
    let mut key = [0u8; PUBLIC_KEY_SIZE];
    key.copy_from_slice(&data[..PUBLIC_KEY_SIZE]);
    Ok(PublicKeyData(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_hex_round_trips() {
        let mut bytes = [0u8; PUBLIC_KEY_SIZE];
        bytes[0] = 0x02;
        bytes[1] = 0xab;
        bytes[32] = 0xff;
        let key = PublicKeyData::new(bytes);
        assert_eq!(key.to_hex(), crate::hex::to_hex(&bytes));
        assert_eq!(PublicKeyData::from_hex(&key.to_hex()), Ok(key));
        assert!(!key.is_empty());
        assert!(PublicKeyData::default().is_empty());
    }

    #[test]
    fn bad_hex_is_rejected() {
        assert!(PublicKeyData::from_hex("zz").is_err());
    }

    #[test]
    fn compact_signature_is_65_bytes() {
        let sig = CompactSignature::new([7u8; COMPACT_SIGNATURE_SIZE]);
        assert_eq!(sig.as_bytes().len(), 65);
        assert_eq!(sig.as_bytes()[0], 7);
    }

    #[test]
    fn public_key_base58_matches_the_independent_vector() {
        // Python hashlib.sha256 + big-int base58 for this fixed key.
        let mut key = [0x11u8; PUBLIC_KEY_SIZE];
        key[0] = 0x02;
        key[32] = 0x22;
        let key = PublicKeyData::new(key);
        let text = public_key_to_base58(&key);
        assert_eq!(text, "521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8raMGzVm");
        assert_eq!(public_key_from_base58(&text), Ok(key));
    }

    #[test]
    fn public_key_base58_rejects_bad_input() {
        assert!(matches!(
            public_key_from_base58("1111"),
            Err(PublicKeyError::InvalidLength(_))
        ));
        let mut key = [0x11u8; PUBLIC_KEY_SIZE];
        key[0] = 0x02;
        let text = public_key_to_base58(&PublicKeyData::new(key));
        let mut chars: Vec<char> = text.chars().collect();
        let last = chars.len() - 1;
        chars[last] = if chars[last] == '1' { '2' } else { '1' };
        let corrupted: String = chars.into_iter().collect();
        assert_eq!(
            public_key_from_base58(&corrupted),
            Err(PublicKeyError::InvalidChecksum)
        );
    }
}
