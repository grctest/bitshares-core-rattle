//! `public_key_type`, ported from `libraries/protocol/types.cpp` and the
//! `public_key_type` part of `include/graphene/protocol/types.hpp`.
//!
//! The base58/checksum/wire/variant forms are fully ported. Key construction,
//! signing and recovery use `platform-crypto`'s native secp256k1; this type
//! remains the 33-byte key container, like the C++ `key_data`.

use std::fmt;
use std::io::{Read, Write};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_crypto::{base58, ecc::PublicKeyData};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use platform_crypto::{ripemd160::Ripemd160, sha512::Sha512};

use crate::types::address::Address;
use crate::types::config::ADDRESS_PREFIX;

/// Why a public key string could not be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicKeyError {
    InvalidPrefix,
    Base58(base58::Base58Error),
    InvalidLength(usize),
    InvalidChecksum,
}

impl fmt::Display for PublicKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PublicKeyError::InvalidPrefix => write!(f, "invalid public key prefix"),
            PublicKeyError::Base58(error) => write!(f, "invalid public key: {error}"),
            PublicKeyError::InvalidLength(length) => {
                write!(f, "invalid public key length: {length}")
            }
            PublicKeyError::InvalidChecksum => write!(f, "invalid public key checksum"),
        }
    }
}

impl From<base58::Base58Error> for PublicKeyError {
    fn from(error: base58::Base58Error) -> Self {
        PublicKeyError::Base58(error)
    }
}

/// A public key in its compressed wire form, equivalent to C++
/// `graphene::protocol::public_key_type`.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKeyType {
    pub key_data: PublicKeyData,
}

impl PublicKeyType {
    pub fn new(key_data: PublicKeyData) -> Self {
        Self { key_data }
    }

    /// The 4-byte checksum: the first bytes of RIPEMD-160(key).
    fn checksum(key: &[u8]) -> [u8; 4] {
        let digest = Ripemd160::digest(key);
        let mut out = [0u8; 4];
        out.copy_from_slice(&digest[..4]);
        out
    }

    /// Parse `BTS` + base58(key || checksum).
    pub fn from_base58(text: &str) -> Result<Self, PublicKeyError> {
        if !text.starts_with(ADDRESS_PREFIX) || text.len() <= ADDRESS_PREFIX.len() {
            return Err(PublicKeyError::InvalidPrefix);
        }
        let decoded = base58::from_base58(&text[ADDRESS_PREFIX.len()..])?;
        if decoded.len() != 33 + 4 {
            return Err(PublicKeyError::InvalidLength(decoded.len()));
        }
        let mut key = [0u8; 33];
        key.copy_from_slice(&decoded[..33]);
        if decoded[33..] != Self::checksum(&key) {
            return Err(PublicKeyError::InvalidChecksum);
        }
        Ok(Self {
            key_data: PublicKeyData(key),
        })
    }

    pub fn to_base58(&self) -> String {
        let mut payload = [0u8; 33 + 4];
        payload[..33].copy_from_slice(&self.key_data.0);
        payload[33..].copy_from_slice(&Self::checksum(&self.key_data.0));
        format!("{ADDRESS_PREFIX}{}", base58::to_base58(&payload))
    }

    /// The address of this key: RIPEMD-160(SHA-512(key)).
    pub fn to_address(&self) -> Address {
        let digest = Sha512::digest(&self.key_data.0);
        Address::from_hash(Ripemd160::digest(&digest))
    }
}

impl fmt::Display for PublicKeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base58())
    }
}

impl fmt::Debug for PublicKeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKeyType({})", self.to_base58())
    }
}

impl ToVariant for PublicKeyType {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.to_base58().as_str()))
    }
}

impl FromVariant for PublicKeyType {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::from_base58(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "public_key_type",
        })
    }
}

impl Pack for PublicKeyType {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), PackError> {
        stream.write_all(&self.key_data.0).map_err(PackError::Io)
    }
}

impl Unpack for PublicKeyType {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, PackError> {
        let mut key = [0u8; 33];
        stream.read_exact(&mut key).map_err(PackError::Io)?;
        Ok(Self {
            key_data: PublicKeyData(key),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed 33-byte key: 0x02, 31 bytes of 0x11, 0x22.
    fn sample() -> PublicKeyType {
        let mut key = [0x11u8; 33];
        key[0] = 0x02;
        key[32] = 0x22;
        PublicKeyType::new(PublicKeyData(key))
    }

    // Vectors computed independently with Python's hashlib and a big-int
    // base58 implementation.
    const SAMPLE_BASE58: &str = "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ";
    const SAMPLE_ADDRESS: &str = "BTS2TV2inGW5NqSQ5mUaSAu9GCV5mZ7azn3w";
    const SAMPLE_ADDRESS_HASH: &str = "0ffa56b9d73028b023819ec705c3307db4c18db4";

    #[test]
    fn base58_matches_the_independent_vector() {
        assert_eq!(sample().to_base58(), SAMPLE_BASE58);
        assert_eq!(PublicKeyType::from_base58(SAMPLE_BASE58), Ok(sample()));
        assert_eq!(sample().to_string(), SAMPLE_BASE58);
    }

    #[test]
    fn address_matches_the_independent_vector() {
        let address = sample().to_address();
        assert_eq!(address.to_string(), SAMPLE_ADDRESS);
        let mut hex = String::new();
        for byte in address.addr {
            hex.push_str(&format!("{byte:02x}"));
        }
        assert_eq!(hex, SAMPLE_ADDRESS_HASH);
    }

    #[test]
    fn rejects_bad_prefix_length_and_checksum() {
        assert_eq!(
            PublicKeyType::from_base58("PTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ"),
            Err(PublicKeyError::InvalidPrefix)
        );
        assert!(matches!(
            PublicKeyType::from_base58("BTS1111"),
            Err(PublicKeyError::InvalidLength(_))
        ));
        let mut chars: Vec<char> = SAMPLE_BASE58.chars().collect();
        let last = chars.len() - 1;
        chars[last] = if chars[last] == '1' { '2' } else { '1' };
        let corrupted: String = chars.into_iter().collect();
        assert_eq!(
            PublicKeyType::from_base58(&corrupted),
            Err(PublicKeyError::InvalidChecksum)
        );
    }

    #[test]
    fn wire_format_is_33_raw_bytes() {
        use fc_io::raw::{pack, unpack};
        let key = sample();
        let bytes = pack(&key).unwrap();
        assert_eq!(bytes, key.key_data.0.to_vec());
        assert_eq!(unpack::<PublicKeyType>(&bytes).unwrap(), key);
        assert!(unpack::<PublicKeyType>(&bytes[..32]).is_err());
    }

    #[test]
    fn variant_is_the_base58_string() {
        use fc_base::variant::to_variant;
        let key = sample();
        let variant = to_variant(&key, 1).unwrap();
        assert_eq!(variant.as_string().unwrap(), SAMPLE_BASE58);
        assert_eq!(PublicKeyType::from_variant(&variant, 1).unwrap(), key);
    }

    #[test]
    fn default_key_round_trips_too() {
        let key = PublicKeyType::default();
        assert!(key.key_data.is_empty());
        assert_eq!(PublicKeyType::from_base58(&key.to_base58()), Ok(key));
    }
}
