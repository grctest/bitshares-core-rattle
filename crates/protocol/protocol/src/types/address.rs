//! BitShares addresses, ported from `libraries/protocol/address.cpp` and
//! `include/graphene/protocol/address.hpp`.
//!
//! An address is a 20-byte RIPEMD-160 hash rendered as
//! `BTS` + base58(hash || first 4 bytes of RIPEMD-160(hash)).
//! The public-key and PTS-address constructors are ported.

use std::fmt;
use std::io::{Read, Write};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_crypto::base58;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::sha512::Sha512;

use crate::types::config::ADDRESS_PREFIX;
use crate::types::pts_address::PtsAddress;
use crate::types::public_key::PublicKeyType;

/// The binary hash part of an address.
pub const ADDRESS_HASH_SIZE: usize = 20;
/// The checksum appended before base58 encoding.
pub const ADDRESS_CHECKSUM_SIZE: usize = 4;

/// Why an address could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    InvalidPrefix,
    Base58(base58::Base58Error),
    InvalidLength(usize),
    InvalidChecksum,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AddressError::InvalidPrefix => write!(f, "invalid address prefix"),
            AddressError::Base58(error) => write!(f, "invalid address: {error}"),
            AddressError::InvalidLength(length) => {
                write!(f, "invalid address length: {length}")
            }
            AddressError::InvalidChecksum => write!(f, "invalid address checksum"),
        }
    }
}

impl From<base58::Base58Error> for AddressError {
    fn from(error: base58::Base58Error) -> Self {
        AddressError::Base58(error)
    }
}

/// A BitShares address, equivalent to C++ `graphene::protocol::address`.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address {
    pub addr: [u8; ADDRESS_HASH_SIZE],
}

impl Address {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_hash(hash: [u8; ADDRESS_HASH_SIZE]) -> Self {
        Self { addr: hash }
    }

    /// `address(const fc::ecc::public_key_data&)`: `RIPEMD-160(SHA-512(key))`.
    pub fn from_public_key_bytes(key: &[u8; 33]) -> Self {
        Self::from_hash(Ripemd160::digest(&Sha512::digest(key)))
    }

    /// `address(const fc::ecc::public_key&)` / `address(const public_key_type&)`.
    pub fn from_public_key(key: &PublicKeyType) -> Self {
        Self::from_public_key_bytes(&key.key_data.0)
    }

    /// `address(const pts_address&)`: `RIPEMD-160` of the 25-byte PTS payload.
    pub fn from_pts_address(pts: &PtsAddress) -> Self {
        Self::from_hash(Ripemd160::digest(&pts.addr))
    }

    /// The four checksum bytes for a hash.
    fn checksum(hash: &[u8]) -> [u8; ADDRESS_CHECKSUM_SIZE] {
        let digest = Ripemd160::digest(hash);
        let mut out = [0u8; ADDRESS_CHECKSUM_SIZE];
        out.copy_from_slice(&digest[..ADDRESS_CHECKSUM_SIZE]);
        out
    }

    /// The C++ `is_valid(base58str, prefix)`: a pure predicate, no exceptions.
    pub fn is_valid(text: &str, prefix: &str) -> bool {
        if text.len() <= prefix.len() || !text.starts_with(prefix) {
            return false;
        }
        let decoded = match base58::from_base58(&text[prefix.len()..]) {
            Ok(bytes) => bytes,
            Err(_) => return false,
        };
        if decoded.len() != ADDRESS_HASH_SIZE + ADDRESS_CHECKSUM_SIZE {
            return false;
        }
        let check = Self::checksum(&decoded[..ADDRESS_HASH_SIZE]);
        decoded[ADDRESS_HASH_SIZE..] == check
    }

    /// The C++ `address(const std::string&)`: validate, decode, copy the hash.
    pub fn parse_with_prefix(text: &str, prefix: &str) -> Result<Self, AddressError> {
        if text.len() <= prefix.len() {
            return Err(AddressError::InvalidPrefix);
        }
        if !text.starts_with(prefix) {
            return Err(AddressError::InvalidPrefix);
        }
        let decoded = base58::from_base58(&text[prefix.len()..])?;
        if decoded.len() != ADDRESS_HASH_SIZE + ADDRESS_CHECKSUM_SIZE {
            // The C++ `is_valid` rejects this before the constructor copies;
            // the constructor's own `v.size()-4` would underflow on a short
            // vector, so the port returns an error instead.
            return Err(AddressError::InvalidLength(decoded.len()));
        }
        let check = Self::checksum(&decoded[..ADDRESS_HASH_SIZE]);
        if decoded[ADDRESS_HASH_SIZE..] != check {
            return Err(AddressError::InvalidChecksum);
        }
        let mut addr = [0u8; ADDRESS_HASH_SIZE];
        addr.copy_from_slice(&decoded[..ADDRESS_HASH_SIZE]);
        Ok(Self { addr })
    }

    /// Parse with the consensus address prefix.
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        Self::parse_with_prefix(text, ADDRESS_PREFIX)
    }

    pub fn to_base58(&self) -> String {
        let mut bytes = [0u8; ADDRESS_HASH_SIZE + ADDRESS_CHECKSUM_SIZE];
        bytes[..ADDRESS_HASH_SIZE].copy_from_slice(&self.addr);
        bytes[ADDRESS_HASH_SIZE..].copy_from_slice(&Self::checksum(&self.addr));
        base58::to_base58(&bytes)
    }

    pub fn to_string_with_prefix(&self, prefix: &str) -> String {
        format!("{prefix}{}", self.to_base58())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", ADDRESS_PREFIX, self.to_base58())
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({self})")
    }
}

impl ToVariant for Address {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.to_string().as_str()))
    }
}

impl FromVariant for Address {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::parse(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "address",
        })
    }
}

impl Pack for Address {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), PackError> {
        stream.write_all(&self.addr).map_err(PackError::Io)
    }
}

impl Unpack for Address {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, PackError> {
        let mut addr = [0u8; ADDRESS_HASH_SIZE];
        stream.read_exact(&mut addr).map_err(PackError::Io)?;
        Ok(Self { addr })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Address {
        Address::from_hash([0x5au8; ADDRESS_HASH_SIZE])
    }

    #[test]
    fn round_trips() {
        let address = sample();
        let text = address.to_string();
        assert!(text.starts_with(ADDRESS_PREFIX));
        assert!(Address::is_valid(&text, ADDRESS_PREFIX));
        assert_eq!(Address::parse(&text), Ok(address));
        assert_eq!(
            Address::parse_with_prefix(&address.to_string_with_prefix("PTS"), "PTS"),
            Ok(address)
        );
    }

    #[test]
    fn rejects_bad_prefix_checksum_and_length() {
        let address = sample();
        let text = address.to_string();
        assert!(!Address::is_valid(&text, "PTS"));
        assert_eq!(
            Address::parse_with_prefix(&text, "PTS"),
            Err(AddressError::InvalidPrefix)
        );

        let mut raw = [0u8; ADDRESS_HASH_SIZE + ADDRESS_CHECKSUM_SIZE];
        raw[..ADDRESS_HASH_SIZE].copy_from_slice(&address.addr);
        raw[ADDRESS_HASH_SIZE..].copy_from_slice(&Address::checksum(&address.addr));
        raw[ADDRESS_HASH_SIZE] ^= 0xff;
        let bad_text = format!("{ADDRESS_PREFIX}{}", base58::to_base58(&raw));
        assert!(!Address::is_valid(&bad_text, ADDRESS_PREFIX));
        assert_eq!(Address::parse(&bad_text), Err(AddressError::InvalidChecksum));

        let short = format!("{ADDRESS_PREFIX}{}", base58::to_base58(&[1, 2, 3]));
        assert!(!Address::is_valid(&short, ADDRESS_PREFIX));
        assert!(matches!(
            Address::parse(&short),
            Err(AddressError::InvalidLength(3))
        ));
    }

    #[test]
    fn wire_format_is_20_raw_bytes() {
        use fc_io::raw::{pack, unpack};
        let address = sample();
        let bytes = pack(&address).unwrap();
        assert_eq!(bytes, address.addr.to_vec());
        assert_eq!(unpack::<Address>(&bytes).unwrap(), address);
        assert!(unpack::<Address>(&bytes[..19]).is_err());
    }

    #[test]
    fn variant_is_the_prefixed_string() {
        use fc_base::variant::to_variant;
        let address = sample();
        let variant = to_variant(&address, 1).unwrap();
        assert_eq!(variant.as_string().unwrap(), address.to_string());
        assert_eq!(Address::from_variant(&variant, 1).unwrap(), address);
    }
}
