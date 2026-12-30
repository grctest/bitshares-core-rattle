//! PTS addresses, ported from `libraries/protocol/pts_address.cpp` and
//! `include/graphene/protocol/pts_address.hpp`.
//!
//! A 25-byte payload: version, 20-byte hash, 4-byte double-SHA-256 checksum,
//! rendered as base58. The public-key constructor is ported over
//! `platform-crypto`'s secp256k1 implementation.

use std::fmt;
use std::io::{Read, Write};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_crypto::base58;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use platform_crypto::hash160::sha256d;
use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::sha256::Sha256;

use crate::types::public_key::PublicKeyType;

/// The version byte of a PTS address.
pub const DEFAULT_VERSION: u8 = 56;
/// The full binary address: version + hash + checksum.
pub const ADDRESS_SIZE: usize = 25;
/// The hash part of the address.
pub const HASH_SIZE: usize = 20;
/// The checksum part of the address.
pub const CHECKSUM_SIZE: usize = 4;

/// Why a PTS address could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtsAddressError {
    InvalidChecksum,
    Base58(base58::Base58Error),
}

impl fmt::Display for PtsAddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PtsAddressError::InvalidChecksum => write!(f, "invalid pts_address"),
            PtsAddressError::Base58(error) => write!(f, "invalid pts_address: {error}"),
        }
    }
}

impl From<base58::Base58Error> for PtsAddressError {
    fn from(error: base58::Base58Error) -> Self {
        PtsAddressError::Base58(error)
    }
}

/// A PTS address, equivalent to C++ `graphene::protocol::pts_address`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PtsAddress {
    pub addr: [u8; ADDRESS_SIZE],
}

impl Default for PtsAddress {
    fn default() -> Self {
        Self {
            addr: [0u8; ADDRESS_SIZE],
        }
    }
}

impl PtsAddress {
    /// The null address: all zero bytes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a valid address from a version and a 20-byte hash.
    pub fn from_hash(version: u8, hash: &[u8; HASH_SIZE]) -> Self {
        let mut addr = [0u8; ADDRESS_SIZE];
        addr[0] = version;
        addr[1..1 + HASH_SIZE].copy_from_slice(hash);
        let check = sha256d(&addr[..1 + HASH_SIZE]);
        addr[1 + HASH_SIZE..].copy_from_slice(&check[..CHECKSUM_SIZE]);
        Self { addr }
    }

    /// `pts_address(const fc::ecc::public_key& pub, bool compressed,
    /// uint8_t version)`.
    ///
    /// The public key must be a valid secp256k1 point; the `compressed` flag
    /// chooses the 33-byte or 65-byte serialization before hashing.
    pub fn from_public_key(
        key: &PublicKeyType,
        compressed: bool,
        version: u8,
    ) -> Option<Self> {
        let point = platform_crypto::ecc::PublicKey::from_compressed(&key.key_data.0)?;
        let serialized: Vec<u8> = if compressed {
            point.serialize().to_vec()
        } else {
            point.serialize_ecc_point().to_vec()
        };
        let sha2 = Sha256::digest(&serialized);
        let representative = Ripemd160::digest(&sha2);
        let mut hash = [0u8; HASH_SIZE];
        hash.copy_from_slice(&representative);
        Some(Self::from_hash(version, &hash))
    }

    /// Like the C++ string constructor: copy at most 25 bytes, then validate.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PtsAddressError> {
        let mut addr = [0u8; ADDRESS_SIZE];
        let take = core::cmp::min(bytes.len(), ADDRESS_SIZE);
        addr[..take].copy_from_slice(&bytes[..take]);
        let out = Self { addr };
        if out.is_valid() {
            Ok(out)
        } else {
            Err(PtsAddressError::InvalidChecksum)
        }
    }

    /// Parse a base58 address string.
    pub fn parse(text: &str) -> Result<Self, PtsAddressError> {
        Self::from_bytes(&base58::from_base58(text)?)
    }

    pub fn version(&self) -> u8 {
        self.addr[0]
    }

    /// Check the trailing double-SHA-256 checksum.
    pub fn is_valid(&self) -> bool {
        let check = sha256d(&self.addr[..1 + HASH_SIZE]);
        self.addr[1 + HASH_SIZE..] == check[..CHECKSUM_SIZE]
    }

    pub fn to_base58(&self) -> String {
        base58::to_base58(&self.addr)
    }
}

impl fmt::Display for PtsAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base58())
    }
}

impl fmt::Debug for PtsAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PtsAddress({})", self.to_base58())
    }
}

impl ToVariant for PtsAddress {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.to_base58().as_str()))
    }
}

impl FromVariant for PtsAddress {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::parse(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "pts_address",
        })
    }
}

// The C++ reflects `addr`, a std::array<char,25>, which packs as 25 raw bytes.
impl Pack for PtsAddress {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), PackError> {
        stream.write_all(&self.addr).map_err(PackError::Io)
    }
}

impl Unpack for PtsAddress {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, PackError> {
        let mut addr = [0u8; ADDRESS_SIZE];
        stream.read_exact(&mut addr).map_err(PackError::Io)?;
        Ok(Self { addr })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_address_is_invalid() {
        let null = PtsAddress::new();
        assert_eq!(null.version(), 0);
        assert!(!null.is_valid());
        assert_eq!(null.addr, [0u8; ADDRESS_SIZE]);
    }

    #[test]
    fn valid_address_round_trips() {
        let hash = [0x11u8; HASH_SIZE];
        let address = PtsAddress::from_hash(DEFAULT_VERSION, &hash);
        assert!(address.is_valid());
        assert_eq!(address.version(), DEFAULT_VERSION);
        let text = address.to_base58();
        assert_eq!(PtsAddress::parse(&text), Ok(address));
        assert_eq!(address.to_string(), text);
        assert_eq!(
            PtsAddress::from_bytes(&base58::from_base58(&text).unwrap()),
            Ok(address)
        );
    }

    #[test]
    fn a_bad_checksum_is_rejected() {
        let mut address = PtsAddress::from_hash(DEFAULT_VERSION, &[0x22; HASH_SIZE]);
        address.addr[24] ^= 0xff;
        assert!(!address.is_valid());
        assert_eq!(
            PtsAddress::parse(&address.to_base58()),
            Err(PtsAddressError::InvalidChecksum)
        );
    }

    #[test]
    fn longer_input_is_truncated_like_cpp() {
        let address = PtsAddress::from_hash(DEFAULT_VERSION, &[0x33; HASH_SIZE]);
        let mut bytes = address.addr.to_vec();
        bytes.extend_from_slice(&[1, 2, 3]);
        assert_eq!(PtsAddress::from_bytes(&bytes), Ok(address));
    }

    #[test]
    fn wire_format_is_25_raw_bytes() {
        use fc_io::raw::{pack, unpack};
        let address = PtsAddress::from_hash(DEFAULT_VERSION, &[0x44; HASH_SIZE]);
        let bytes = pack(&address).unwrap();
        assert_eq!(bytes, address.addr.to_vec());
        assert_eq!(unpack::<PtsAddress>(&bytes).unwrap(), address);
        assert!(unpack::<PtsAddress>(&bytes[..24]).is_err());
    }

    #[test]
    fn variant_is_the_base58_string() {
        use fc_base::variant::to_variant;
        let address = PtsAddress::from_hash(DEFAULT_VERSION, &[0x55; HASH_SIZE]);
        let variant = to_variant(&address, 1).unwrap();
        assert_eq!(variant.as_string().unwrap(), address.to_base58());
        assert_eq!(PtsAddress::from_variant(&variant, 1).unwrap(), address);
    }

    #[test]
    fn ordering_follows_the_bytes() {
        let a = PtsAddress::from_hash(1, &[0; HASH_SIZE]);
        let b = PtsAddress::from_hash(2, &[0; HASH_SIZE]);
        assert!(a < b);
    }
}
