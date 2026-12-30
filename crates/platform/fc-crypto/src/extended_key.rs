//! Extended (BIP32) keys from `fc/crypto/elliptic.hpp`.
//!
//! This ports `extended_key_data`, `extended_public_key` and
//! `extended_private_key` from `fc/src/crypto/elliptic_common.cpp` and
//! `elliptic_secp256k1.cpp` (trust-ledger entry TL-0001). The 78-byte
//! payload is
//!
//! ```text
//! version || depth || parent_fingerprint || child_number || chain_code || key_data
//!  4 bytes    1         4                   4              32           33
//! ```
//!
//! with `key_data` being `0x00 || secret` for a private key and the 33-byte
//! compressed point for a public key. The text form is the base58 of the
//! payload followed by the first four bytes of its double SHA-256 checksum.
//!
//! ## Differences from the C++
//!
//! - `_parse_extended_data` in the C++ copies at most 78 bytes out of the
//!   decoded base58 and never checks the length or the checksum: a truncated
//!   or corrupted string is accepted as long as the version bytes happen to
//!   match. This port verifies that the decoded payload is exactly 82 bytes
//!   and that the checksum matches, as BIP32 requires, and reports
//!   [`ExtendedKeyError::InvalidLength`] or
//!   [`ExtendedKeyError::InvalidChecksum`].
//! - The C++ `from_base58` ignores the `0x00` prefix of a private key and
//!   accepts any 32 bytes as a secret; this port rejects a non-zero prefix
//!   and a secret that is zero or at least the curve order. It also verifies
//!   that the 33 public key bytes are a curve point when parsing, where the
//!   C++ stores them unchecked and fails only when the key is used.
//! - The C++ accepts a zero-depth key with a non-zero parent fingerprint or
//!   child number; BIP32 says those are invalid, and this port rejects them
//!   with [`ExtendedKeyError::InvalidDepth`].
//! - The C++ throws `fc::exception`; this port returns [`ExtendedKeyError`].

use std::fmt;

use platform_crypto::ecc::{PrivateKey, PublicKey};
use platform_crypto::hmac::hmac_sha512;
use platform_crypto::secp256k1::CURVE_ORDER;
use platform_crypto::sha256::Sha256;
use platform_crypto::u256;

/// The size of the serialized extended key, `extended_key_data`.
pub const EXTENDED_KEY_DATA_SIZE: usize = 78;
/// The size of the double SHA-256 checksum in the text form.
pub const EXTENDED_KEY_CHECKSUM_SIZE: usize = 4;
/// The size of the decoded text form: payload plus checksum.
pub const EXTENDED_KEY_BASE58_SIZE: usize = EXTENDED_KEY_DATA_SIZE + EXTENDED_KEY_CHECKSUM_SIZE;
/// `BTC_EXT_PUB_MAGIC`: the version bytes of an extended public key.
pub const BTC_EXT_PUB_MAGIC: u32 = 0x0488_B21E;
/// `BTC_EXT_PRIV_MAGIC`: the version bytes of an extended private key.
pub const BTC_EXT_PRIV_MAGIC: u32 = 0x0488_ADE4;
/// `2^31`: the first hardened child index.
pub const HARDENED_BIT: u32 = 0x8000_0000;

/// `fc::ecc::extended_key_data`: the 78-byte serialized payload.
pub type ExtendedKeyData = [u8; EXTENDED_KEY_DATA_SIZE];

/// Why an extended key could not be parsed or derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendedKeyError {
    /// The text is not valid base58.
    Base58(crate::base58::Base58Error),
    /// The decoded text is not 82 bytes (78 payload plus 4 checksum).
    InvalidLength(usize),
    /// The checksum is not the first four bytes of the double SHA-256.
    InvalidChecksum,
    /// The version bytes are not the magic expected by this key type.
    InvalidVersion(u32),
    /// The depth is zero, but the parent fingerprint or child number is not.
    InvalidDepth,
    /// A private key payload whose prefix byte is not `0x00`.
    InvalidPrivateKeyPrefix(u8),
    /// The private key is zero or at least the curve order.
    InvalidPrivateKey,
    /// The public key is not a valid compressed curve point.
    InvalidPublicKey,
    /// A hardened index was requested from a public key.
    HardenedPublicDerivation,
    /// The tweak was out of range or the child key was invalid.
    InvalidChildKey,
}

impl fmt::Display for ExtendedKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtendedKeyError::Base58(error) => write!(f, "{error}"),
            ExtendedKeyError::InvalidLength(length) => {
                write!(f, "extended key is {length} bytes, expected 82")
            }
            ExtendedKeyError::InvalidChecksum => write!(f, "invalid extended key checksum"),
            ExtendedKeyError::InvalidVersion(version) => {
                write!(f, "invalid extended key version 0x{version:08x}")
            }
            ExtendedKeyError::InvalidDepth => {
                write!(f, "zero depth with a non-zero parent fingerprint or child number")
            }
            ExtendedKeyError::InvalidPrivateKeyPrefix(byte) => {
                write!(f, "invalid extended private key prefix 0x{byte:02x}")
            }
            ExtendedKeyError::InvalidPrivateKey => write!(f, "invalid extended private key"),
            ExtendedKeyError::InvalidPublicKey => write!(f, "invalid extended public key"),
            ExtendedKeyError::HardenedPublicDerivation => {
                write!(f, "Can't derive hardened public key!")
            }
            ExtendedKeyError::InvalidChildKey => write!(f, "invalid child key"),
        }
    }
}

impl From<crate::base58::Base58Error> for ExtendedKeyError {
    fn from(error: crate::base58::Base58Error) -> Self {
        ExtendedKeyError::Base58(error)
    }
}

/// The first four bytes of SHA-256(SHA-256(data)).
fn checksum(data: &[u8]) -> [u8; EXTENDED_KEY_CHECKSUM_SIZE] {
    let first = Sha256::digest(data);
    let second = Sha256::digest(&first);
    [second[0], second[1], second[2], second[3]]
}

/// The base58check text form of a 78-byte payload.
fn encode_extended(data: &ExtendedKeyData) -> String {
    let mut buffer = [0u8; EXTENDED_KEY_BASE58_SIZE];
    buffer[..EXTENDED_KEY_DATA_SIZE].copy_from_slice(data);
    buffer[EXTENDED_KEY_DATA_SIZE..].copy_from_slice(&checksum(data));
    crate::base58::to_base58(&buffer)
}

/// Decode base58check into a 78-byte payload, checking length and checksum.
fn decode_extended(text: &str) -> Result<ExtendedKeyData, ExtendedKeyError> {
    let decoded = crate::base58::from_base58(text)?;
    if decoded.len() != EXTENDED_KEY_BASE58_SIZE {
        return Err(ExtendedKeyError::InvalidLength(decoded.len()));
    }
    let check = checksum(&decoded[..EXTENDED_KEY_DATA_SIZE]);
    if decoded[EXTENDED_KEY_DATA_SIZE..] != check[..] {
        return Err(ExtendedKeyError::InvalidChecksum);
    }
    let mut data = [0u8; EXTENDED_KEY_DATA_SIZE];
    data.copy_from_slice(&decoded[..EXTENDED_KEY_DATA_SIZE]);
    Ok(data)
}

/// Split I into I_L and I_R.
fn split_hash(hash: &[u8; 64]) -> ([u8; 32], [u8; 32]) {
    let mut left = [0u8; 32];
    let mut right = [0u8; 32];
    left.copy_from_slice(&hash[..32]);
    right.copy_from_slice(&hash[32..]);
    (left, right)
}

/// `detail::_derive_message`: `first || key32 || ser32(i)`.
fn derive_message(first: u8, key32: &[u8; 32], index: u32) -> [u8; 37] {
    let mut data = [0u8; 37];
    data[0] = first;
    data[1..33].copy_from_slice(key32);
    data[33..].copy_from_slice(&index.to_be_bytes());
    data
}

/// Read a big-endian `u32` from four bytes, `detail::_get`.
fn get_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

// ---------------------------------------------------------------------------
// Extended public keys
// ---------------------------------------------------------------------------

/// `fc::ecc::extended_public_key`: a public key plus its chain code and
/// position in the BIP32 tree.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExtendedPublicKey {
    key: PublicKey,
    chain_code: [u8; 32],
    child_num: u32,
    parent_fp: u32,
    depth: u8,
}

impl fmt::Debug for ExtendedPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExtendedPublicKey({})", self.to_base58())
    }
}

impl ExtendedPublicKey {
    /// The C++ constructor `(k, c, child = 0, parent_fp = 0, depth = 0)`.
    pub fn new(
        key: PublicKey,
        chain_code: [u8; 32],
        child_num: u32,
        parent_fp: u32,
        depth: u8,
    ) -> Self {
        Self {
            key,
            chain_code,
            child_num,
            parent_fp,
            depth,
        }
    }

    /// A key at the root of a tree, with the constructor's defaults.
    pub fn from_key(key: PublicKey, chain_code: [u8; 32]) -> Self {
        Self::new(key, chain_code, 0, 0, 0)
    }

    /// The public key.
    pub fn key(&self) -> PublicKey {
        self.key
    }

    /// The 32-byte chain code.
    pub fn chain_code(&self) -> [u8; 32] {
        self.chain_code
    }

    /// The index of this key in its parent's children.
    pub fn child_num(&self) -> u32 {
        self.child_num
    }

    /// The fingerprint of the parent key, as stored in the payload.
    pub fn parent_fingerprint(&self) -> u32 {
        self.parent_fp
    }

    /// The depth in the tree, zero for a master key.
    pub fn depth(&self) -> u8 {
        self.depth
    }

    /// `fingerprint()`: the first four bytes of
    /// RIPEMD-160(SHA-256(compressed key)), big-endian.
    pub fn fingerprint(&self) -> u32 {
        self.key.fingerprint()
    }

    /// `derive_child(i)`: rejects hardened indices, then derives normally.
    pub fn derive_child(&self, index: u32) -> Result<Self, ExtendedKeyError> {
        if index & HARDENED_BIT != 0 {
            return Err(ExtendedKeyError::HardenedPublicDerivation);
        }
        self.derive_normal_child(index)
    }

    /// `derive_normal_child(i)`: `HMAC-SHA512(chain, ser_P(K) || ser32(i))`,
    /// with the left half tweak-added to the point.
    pub fn derive_normal_child(&self, index: u32) -> Result<Self, ExtendedKeyError> {
        let serialized = self.key.serialize();
        let mut key32 = [0u8; 32];
        key32.copy_from_slice(&serialized[1..]);
        let data = derive_message(serialized[0], &key32, index);
        let hash = hmac_sha512(&self.chain_code, &data);
        let (left, right) = split_hash(&hash);
        if !u256::lt(&u256::from_be_bytes(&left), &CURVE_ORDER) {
            return Err(ExtendedKeyError::InvalidChildKey);
        }
        let key = self
            .key
            .add(&left)
            .ok_or(ExtendedKeyError::InvalidChildKey)?;
        Ok(Self::new(
            key,
            right,
            index,
            self.fingerprint(),
            self.depth.wrapping_add(1),
        ))
    }

    /// `serialize_extended()`: the 78-byte payload.
    pub fn serialize_extended(&self) -> ExtendedKeyData {
        let mut out = [0u8; EXTENDED_KEY_DATA_SIZE];
        out[..4].copy_from_slice(&BTC_EXT_PUB_MAGIC.to_be_bytes());
        out[4] = self.depth;
        out[5..9].copy_from_slice(&self.parent_fp.to_be_bytes());
        out[9..13].copy_from_slice(&self.child_num.to_be_bytes());
        out[13..45].copy_from_slice(&self.chain_code);
        out[45..].copy_from_slice(&self.key.serialize());
        out
    }

    /// `deserialize(data)`: parse the 78-byte payload.
    pub fn deserialize(data: &ExtendedKeyData) -> Result<Self, ExtendedKeyError> {
        let version = get_u32(&data[..4]);
        if version != BTC_EXT_PUB_MAGIC {
            return Err(ExtendedKeyError::InvalidVersion(version));
        }
        let depth = data[4];
        let parent_fp = get_u32(&data[5..9]);
        let child_num = get_u32(&data[9..13]);
        if depth == 0 && (parent_fp != 0 || child_num != 0) {
            return Err(ExtendedKeyError::InvalidDepth);
        }
        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(&data[13..45]);
        let mut key_data = [0u8; 33];
        key_data.copy_from_slice(&data[45..]);
        let key = PublicKey::from_compressed(&key_data).ok_or(ExtendedKeyError::InvalidPublicKey)?;
        Ok(Self::new(key, chain_code, child_num, parent_fp, depth))
    }

    /// `str()`/`to_base58()`: the base58check text form.
    pub fn to_base58(&self) -> String {
        encode_extended(&self.serialize_extended())
    }

    /// `from_base58(base58)`.
    pub fn from_base58(text: &str) -> Result<Self, ExtendedKeyError> {
        let data = decode_extended(text)?;
        Self::deserialize(&data)
    }
}

// ---------------------------------------------------------------------------
// Extended private keys
// ---------------------------------------------------------------------------

/// `fc::ecc::extended_private_key`: a private key plus its chain code and
/// position in the BIP32 tree.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExtendedPrivateKey {
    key: PrivateKey,
    chain_code: [u8; 32],
    child_num: u32,
    parent_fp: u32,
    depth: u8,
}

impl fmt::Debug for ExtendedPrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExtendedPrivateKey(..)")
    }
}

impl ExtendedPrivateKey {
    /// The C++ constructor `(k, c, child = 0, parent_fp = 0, depth = 0)`.
    pub fn new(
        key: PrivateKey,
        chain_code: [u8; 32],
        child_num: u32,
        parent_fp: u32,
        depth: u8,
    ) -> Self {
        Self {
            key,
            chain_code,
            child_num,
            parent_fp,
            depth,
        }
    }

    /// A key at the root of a tree, with the constructor's defaults.
    pub fn from_key(key: PrivateKey, chain_code: [u8; 32]) -> Self {
        Self::new(key, chain_code, 0, 0, 0)
    }

    /// The private key.
    pub fn key(&self) -> PrivateKey {
        self.key
    }

    /// The 32-byte chain code.
    pub fn chain_code(&self) -> [u8; 32] {
        self.chain_code
    }

    /// The index of this key in its parent's children.
    pub fn child_num(&self) -> u32 {
        self.child_num
    }

    /// The fingerprint of the parent key, as stored in the payload.
    pub fn parent_fingerprint(&self) -> u32 {
        self.parent_fp
    }

    /// The depth in the tree, zero for a master key.
    pub fn depth(&self) -> u8 {
        self.depth
    }

    /// `fingerprint()`: that of the public key.
    pub fn fingerprint(&self) -> u32 {
        self.key.fingerprint()
    }

    /// `get_extended_public_key()`: the "neutered" key with the same chain
    /// code and position.
    pub fn get_extended_public_key(&self) -> ExtendedPublicKey {
        ExtendedPublicKey::new(
            self.key.get_public_key(),
            self.chain_code,
            self.child_num,
            self.parent_fp,
            self.depth,
        )
    }

    /// `derive_child(i)`: hardened when the top bit is set, normal otherwise.
    pub fn derive_child(&self, index: u32) -> Result<Self, ExtendedKeyError> {
        if index & HARDENED_BIT != 0 {
            self.derive_hardened_child(index)
        } else {
            self.derive_normal_child(index)
        }
    }

    /// `derive_normal_child(i)`: `HMAC-SHA512(chain, ser_P(K) || ser32(i))`.
    pub fn derive_normal_child(&self, index: u32) -> Result<Self, ExtendedKeyError> {
        let serialized = self.key.get_public_key().serialize();
        let mut key32 = [0u8; 32];
        key32.copy_from_slice(&serialized[1..]);
        let data = derive_message(serialized[0], &key32, index);
        let hash = hmac_sha512(&self.chain_code, &data);
        self.private_derive_rest(&hash, index)
    }

    /// `derive_hardened_child(i)`: `HMAC-SHA512(chain, 0x00 || secret ||
    /// ser32(i))`.
    pub fn derive_hardened_child(&self, index: u32) -> Result<Self, ExtendedKeyError> {
        let data = derive_message(0, &self.key.get_secret(), index);
        let hash = hmac_sha512(&self.chain_code, &data);
        self.private_derive_rest(&hash, index)
    }

    /// `private_derive_rest(hash, i)`: the child secret is
    /// `parse256(I_L) + k_par (mod n)`.
    fn private_derive_rest(
        &self,
        hash: &[u8; 64],
        index: u32,
    ) -> Result<Self, ExtendedKeyError> {
        let (left, right) = split_hash(hash);
        if !u256::lt(&u256::from_be_bytes(&left), &CURVE_ORDER) {
            return Err(ExtendedKeyError::InvalidChildKey);
        }
        // `secp256k1_ec_privkey_tweak_add`: (left + secret) mod n, failing
        // when the result is zero.
        let key = PrivateKey::generate_from_seed(&left, &self.key.get_secret())
            .ok_or(ExtendedKeyError::InvalidChildKey)?;
        Ok(Self::new(
            key,
            right,
            index,
            self.fingerprint(),
            self.depth.wrapping_add(1),
        ))
    }

    /// `serialize_extended()`: the 78-byte payload.
    pub fn serialize_extended(&self) -> ExtendedKeyData {
        let mut out = [0u8; EXTENDED_KEY_DATA_SIZE];
        out[..4].copy_from_slice(&BTC_EXT_PRIV_MAGIC.to_be_bytes());
        out[4] = self.depth;
        out[5..9].copy_from_slice(&self.parent_fp.to_be_bytes());
        out[9..13].copy_from_slice(&self.child_num.to_be_bytes());
        out[13..45].copy_from_slice(&self.chain_code);
        out[45] = 0;
        out[46..].copy_from_slice(&self.key.get_secret());
        out
    }

    /// `deserialize(data)`: parse the 78-byte payload.
    pub fn deserialize(data: &ExtendedKeyData) -> Result<Self, ExtendedKeyError> {
        let version = get_u32(&data[..4]);
        if version != BTC_EXT_PRIV_MAGIC {
            return Err(ExtendedKeyError::InvalidVersion(version));
        }
        let depth = data[4];
        let parent_fp = get_u32(&data[5..9]);
        let child_num = get_u32(&data[9..13]);
        if depth == 0 && (parent_fp != 0 || child_num != 0) {
            return Err(ExtendedKeyError::InvalidDepth);
        }
        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(&data[13..45]);
        if data[45] != 0 {
            return Err(ExtendedKeyError::InvalidPrivateKeyPrefix(data[45]));
        }
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&data[46..]);
        let key = PrivateKey::from_bytes(&secret).ok_or(ExtendedKeyError::InvalidPrivateKey)?;
        Ok(Self::new(key, chain_code, child_num, parent_fp, depth))
    }

    /// `str()`/`to_base58()`: the base58check text form.
    pub fn to_base58(&self) -> String {
        encode_extended(&self.serialize_extended())
    }

    /// `from_base58(base58)`.
    pub fn from_base58(text: &str) -> Result<Self, ExtendedKeyError> {
        let data = decode_extended(text)?;
        Self::deserialize(&data)
    }

    /// `generate_master(seed)`: `HMAC-SHA512("Bitcoin seed", seed)`, with the
    /// left half as the key and the right half as the chain code.
    pub fn generate_master(seed: &[u8]) -> Result<Self, ExtendedKeyError> {
        let hash = hmac_sha512(b"Bitcoin seed", seed);
        let (left, right) = split_hash(&hash);
        let key = PrivateKey::from_bytes(&left).ok_or(ExtendedKeyError::InvalidPrivateKey)?;
        Ok(Self::new(key, right, 0, 0, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode a hex string with the crate's own hex module.
    fn hex_bytes(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.resize(text.len() / 2, 0u8);
        crate::hex::from_hex(text.as_bytes(), &mut out).expect("valid hex");
        out
    }

    /// A BIP32 path segment such as `0H`, `1` or `1000000000`.
    fn parse_index(segment: &str) -> u32 {
        let bytes = segment.as_bytes();
        let mut end = bytes.len();
        let hardened = end > 0 && bytes[end - 1] == b'H';
        if hardened {
            end -= 1;
        }
        let mut value = 0u32;
        let mut i = 0;
        while i < end {
            value = value * 10 + (bytes[i] - b'0') as u32;
            i += 1;
        }
        if hardened {
            value + HARDENED_BIT
        } else {
            value
        }
    }

    struct Bip32Vector {
        seed: &'static str,
        path: &'static [&'static str],
        xprv: &'static [&'static str],
        xpub: &'static [&'static str],
    }

    /// Test vectors 1 to 4 of the BIP32 specification.
    const BIP32_VECTORS: &[Bip32Vector] = &[
        // Test vector 1.
        Bip32Vector {
            seed: "000102030405060708090a0b0c0d0e0f",
            path: &["m", "0H", "1", "2H", "2", "1000000000"],
            xprv: &[
                "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi",
                "xprv9uHRZZhk6KAJC1avXpDAp4MDc3sQKNxDiPvvkX8Br5ngLNv1TxvUxt4cV1rGL5hj6KCesnDYUhd7oWgT11eZG7XnxHrnYeSvkzY7d2bhkJ7",
                "xprv9wTYmMFdV23N2TdNG573QoEsfRrWKQgWeibmLntzniatZvR9BmLnvSxqu53Kw1UmYPxLgboyZQaXwTCg8MSY3H2EU4pWcQDnRnrVA1xe8fs",
                "xprv9z4pot5VBttmtdRTWfWQmoH1taj2axGVzFqSb8C9xaxKymcFzXBDptWmT7FwuEzG3ryjH4ktypQSAewRiNMjANTtpgP4mLTj34bhnZX7UiM",
                "xprvA2JDeKCSNNZky6uBCviVfJSKyQ1mDYahRjijr5idH2WwLsEd4Hsb2Tyh8RfQMuPh7f7RtyzTtdrbdqqsunu5Mm3wDvUAKRHSC34sJ7in334",
                "xprvA41z7zogVVwxVSgdKUHDy1SKmdb533PjDz7J6N6mV6uS3ze1ai8FHa8kmHScGpWmj4WggLyQjgPie1rFSruoUihUZREPSL39UNdE3BBDu76",
            ],
            xpub: &[
                "xpub661MyMwAqRbcFtXgS5sYJABqqG9YLmC4Q1Rdap9gSE8NqtwybGhePY2gZ29ESFjqJoCu1Rupje8YtGqsefD265TMg7usUDFdp6W1EGMcet8",
                "xpub68Gmy5EdvgibQVfPdqkBBCHxA5htiqg55crXYuXoQRKfDBFA1WEjWgP6LHhwBZeNK1VTsfTFUHCdrfp1bgwQ9xv5ski8PX9rL2dZXvgGDnw",
                "xpub6ASuArnXKPbfEwhqN6e3mwBcDTgzisQN1wXN9BJcM47sSikHjJf3UFHKkNAWbWMiGj7Wf5uMash7SyYq527Hqck2AxYysAA7xmALppuCkwQ",
                "xpub6D4BDPcP2GT577Vvch3R8wDkScZWzQzMMUm3PWbmWvVJrZwQY4VUNgqFJPMM3No2dFDFGTsxxpG5uJh7n7epu4trkrX7x7DogT5Uv6fcLW5",
                "xpub6FHa3pjLCk84BayeJxFW2SP4XRrFd1JYnxeLeU8EqN3vDfZmbqBqaGJAyiLjTAwm6ZLRQUMv1ZACTj37sR62cfN7fe5JnJ7dh8zL4fiyLHV",
                "xpub6H1LXWLaKsWFhvm6RVpEL9P4KfRZSW7abD2ttkWP3SSQvnyA8FSVqNTEcYFgJS2UaFcxupHiYkro49S8yGasTvXEYBVPamhGW6cFJodrTHy",
            ],
        },
        // Test vector 2.
        Bip32Vector {
            seed: "fffcf9f6f3f0edeae7e4e1dedbd8d5d2cfccc9c6c3c0bdbab7b4b1aeaba8a5a29f9c999693908d8a8784817e7b7875726f6c696663605d5a5754514e4b484542",
            path: &["m", "0", "2147483647H", "1", "2147483646H", "2"],
            xprv: &[
                "xprv9s21ZrQH143K31xYSDQpPDxsXRTUcvj2iNHm5NUtrGiGG5e2DtALGdso3pGz6ssrdK4PFmM8NSpSBHNqPqm55Qn3LqFtT2emdEXVYsCzC2U",
                "xprv9vHkqa6EV4sPZHYqZznhT2NPtPCjKuDKGY38FBWLvgaDx45zo9WQRUT3dKYnjwih2yJD9mkrocEZXo1ex8G81dwSM1fwqWpWkeS3v86pgKt",
                "xprv9wSp6B7kry3Vj9m1zSnLvN3xH8RdsPP1Mh7fAaR7aRLcQMKTR2vidYEeEg2mUCTAwCd6vnxVrcjfy2kRgVsFawNzmjuHc2YmYRmagcEPdU9",
                "xprv9zFnWC6h2cLgpmSA46vutJzBcfJ8yaJGg8cX1e5StJh45BBciYTRXSd25UEPVuesF9yog62tGAQtHjXajPPdbRCHuWS6T8XA2ECKADdw4Ef",
                "xprvA1RpRA33e1JQ7ifknakTFpgNXPmW2YvmhqLQYMmrj4xJXXWYpDPS3xz7iAxn8L39njGVyuoseXzU6rcxFLJ8HFsTjSyQbLYnMpCqE2VbFWc",
                "xprvA2nrNbFZABcdryreWet9Ea4LvTJcGsqrMzxHx98MMrotbir7yrKCEXw7nadnHM8Dq38EGfSh6dqA9QWTyefMLEcBYJUuekgW4BYPJcr9E7j",
            ],
            xpub: &[
                "xpub661MyMwAqRbcFW31YEwpkMuc5THy2PSt5bDMsktWQcFF8syAmRUapSCGu8ED9W6oDMSgv6Zz8idoc4a6mr8BDzTJY47LJhkJ8UB7WEGuduB",
                "xpub69H7F5d8KSRgmmdJg2KhpAK8SR3DjMwAdkxj3ZuxV27CprR9LgpeyGmXUbC6wb7ERfvrnKZjXoUmmDznezpbZb7ap6r1D3tgFxHmwMkQTPH",
                "xpub6ASAVgeehLbnwdqV6UKMHVzgqAG8Gr6riv3Fxxpj8ksbH9ebxaEyBLZ85ySDhKiLDBrQSARLq1uNRts8RuJiHjaDMBU4Zn9h8LZNnBC5y4a",
                "xpub6DF8uhdarytz3FWdA8TvFSvvAh8dP3283MY7p2V4SeE2wyWmG5mg5EwVvmdMVCQcoNJxGoWaU9DCWh89LojfZ537wTfunKau47EL2dhHKon",
                "xpub6ERApfZwUNrhLCkDtcHTcxd75RbzS1ed54G1LkBUHQVHQKqhMkhgbmJbZRkrgZw4koxb5JaHWkY4ALHY2grBGRjaDMzQLcgJvLJuZZvRcEL",
                "xpub6FnCn6nSzZAw5Tw7cgR9bi15UV96gLZhjDstkXXxvCLsUXBGXPdSnLFbdpq8p9HmGsApME5hQTZ3emM2rnY5agb9rXpVGyy3bdW6EEgAtqt",
            ],
        },
        // Test vector 3: retention of leading zeros.
        Bip32Vector {
            seed: "4b381541583be4423346c643850da4b320e46a87ae3d2a4e6da11eba819cd4acba45d239319ac14f863b8d5ab5a0d0c64d2e8a1e7d1457df2e5a3c51c73235be",
            path: &["m", "0H"],
            xprv: &[
                "xprv9s21ZrQH143K25QhxbucbDDuQ4naNntJRi4KUfWT7xo4EKsHt2QJDu7KXp1A3u7Bi1j8ph3EGsZ9Xvz9dGuVrtHHs7pXeTzjuxBrCmmhgC6",
                "xprv9uPDJpEQgRQfDcW7BkF7eTya6RPxXeJCqCJGHuCJ4GiRVLzkTXBAJMu2qaMWPrS7AANYqdq6vcBcBUdJCVVFceUvJFjaPdGZ2y9WACViL4L",
            ],
            xpub: &[
                "xpub661MyMwAqRbcEZVB4dScxMAdx6d4nFc9nvyvH3v4gJL378CSRZiYmhRoP7mBy6gSPSCYk6SzXPTf3ND1cZAceL7SfJ1Z3GC8vBgp2epUt13",
                "xpub68NZiKmJWnxxS6aaHmn81bvJeTESw724CRDs6HbuccFQN9Ku14VQrADWgqbhhTHBaohPX4CjNLf9fq9MYo6oDaPPLPxSb7gwQN3ih19Zm4Y",
            ],
        },
        // Test vector 4: retention of leading zeros.
        Bip32Vector {
            seed: "3ddd5602285899a946114506157c7997e5444528f3003f6134712147db19b678",
            path: &["m", "0H", "1H"],
            xprv: &[
                "xprv9s21ZrQH143K48vGoLGRPxgo2JNkJ3J3fqkirQC2zVdk5Dgd5w14S7fRDyHH4dWNHUgkvsvNDCkvAwcSHNAQwhwgNMgZhLtQC63zxwhQmRv",
                "xprv9vB7xEWwNp9kh1wQRfCCQMnZUEG21LpbR9NPCNN1dwhiZkjjeGRnaALmPXCX7SgjFTiCTT6bXes17boXtjq3xLpcDjzEuGLQBM5ohqkao9G",
                "xprv9xJocDuwtYCMNAo3Zw76WENQeAS6WGXQ55RCy7tDJ8oALr4FWkuVoHJeHVAcAqiZLE7Je3vZJHxspZdFHfnBEjHqU5hG1Jaj32dVoS6XLT1",
            ],
            xpub: &[
                "xpub661MyMwAqRbcGczjuMoRm6dXaLDEhW1u34gKenbeYqAix21mdUKJyuyu5F1rzYGVxyL6tmgBUAEPrEz92mBXjByMRiJdba9wpnN37RLLAXa",
                "xpub69AUMk3qDBi3uW1sXgjCmVjJ2G6WQoYSnNHyzkmdCHEhSZ4tBok37xfFEqHd2AddP56Tqp4o56AePAgCjYdvpW2PU2jbUPFKsav5ut6Ch1m",
                "xpub6BJA1jSqiukeaesWfxe6sNK9CCGaujFFSJLomWHprUL9DePQ4JDkM5d88n49sMGJxrhpjazuXYWdMf17C9T5XnxkopaeS7jGk1GyyVziaMt",
            ],
        },
    ];

    /// Test vector 5: invalid extended keys and why they are invalid.
    const INVALID_EXTENDED_KEYS: &[(&str, &str)] = &[
        (
            "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6LBpB85b3D2yc8sfvZU521AAwdZafEz7mnzBBsz4wKY5fTtTQBm",
            "pubkey version / prvkey mismatch",
        ),
        (
            "xprv9s21ZrQH143K24Mfq5zL5MhWK9hUhhGbd45hLXo2Pq2oqzMMo63oStZzFGTQQD3dC4H2D5GBj7vWvSQaaBv5cxi9gafk7NF3pnBju6dwKvH",
            "prvkey version / pubkey mismatch",
        ),
        (
            "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6Txnt3siSujt9RCVYsx4qHZGc62TG4McvMGcAUjeuwZdduYEvFn",
            "invalid pubkey prefix 04",
        ),
        (
            "xprv9s21ZrQH143K24Mfq5zL5MhWK9hUhhGbd45hLXo2Pq2oqzMMo63oStZzFGpWnsj83BHtEy5Zt8CcDr1UiRXuWCmTQLxEK9vbz5gPstX92JQ",
            "invalid prvkey prefix 04",
        ),
        (
            "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6N8ZMMXctdiCjxTNq964yKkwrkBJJwpzZS4HS2fxvyYUA4q2Xe4",
            "invalid pubkey prefix 01",
        ),
        (
            "xprv9s21ZrQH143K24Mfq5zL5MhWK9hUhhGbd45hLXo2Pq2oqzMMo63oStZzFAzHGBP2UuGCqWLTAPLcMtD9y5gkZ6Eq3Rjuahrv17fEQ3Qen6J",
            "invalid prvkey prefix 01",
        ),
        (
            "xprv9s2SPatNQ9Vc6GTbVMFPFo7jsaZySyzk7L8n2uqKXJen3KUmvQNTuLh3fhZMBoG3G4ZW1N2kZuHEPY53qmbZzCHshoQnNf4GvELZfqTUrcv",
            "zero depth with non-zero parent fingerprint",
        ),
        (
            "xpub661no6RGEX3uJkY4bNnPcw4URcQTrSibUZ4NqJEw5eBkv7ovTwgiT91XX27VbEXGENhYRCf7hyEbWrR3FewATdCEebj6znwMfQkhRYHRLpJ",
            "zero depth with non-zero parent fingerprint",
        ),
        (
            "xprv9s21ZrQH4r4TsiLvyLXqM9P7k1K3EYhA1kkD6xuquB5i39AU8KF42acDyL3qsDbU9NmZn6MsGSUYZEsuoePmjzsB3eFKSUEh3Gu1N3cqVUN",
            "zero depth with non-zero index",
        ),
        (
            "xpub661MyMwAuDcm6CRQ5N4qiHKrJ39Xe1R1NyfouMKTTWcguwVcfrZJaNvhpebzGerh7gucBvzEQWRugZDuDXjNDRmXzSZe4c7mnTK97pTvGS8",
            "zero depth with non-zero index",
        ),
        (
            "DMwo58pR1QLEFihHiXPVykYB6fJmsTeHvyTp7hRThAtCX8CvYzgPcn8XnmdfHGMQzT7ayAmfo4z3gY5KfbrZWZ6St24UVf2Qgo6oujFktLHdHY4",
            "unknown extended key version",
        ),
        (
            "DMwo58pR1QLEFihHiXPVykYB6fJmsTeHvyTp7hRThAtCX8CvYzgPcn8XnmdfHPmHJiEDXkTiJTVV9rHEBUem2mwVbbNfvT2MTcAqj3nesx8uBf9",
            "unknown extended key version",
        ),
        (
            "xprv9s21ZrQH143K24Mfq5zL5MhWK9hUhhGbd45hLXo2Pq2oqzMMo63oStZzF93Y5wvzdUayhgkkFoicQZcP3y52uPPxFnfoLZB21Teqt1VvEHx",
            "private key 0 not in 1..n-1",
        ),
        (
            "xprv9s21ZrQH143K24Mfq5zL5MhWK9hUhhGbd45hLXo2Pq2oqzMMo63oStZzFAzHGBP2UuGCqWLTAPLcMtD5SDKr24z3aiUvKr9bJpdrcLg1y3G",
            "private key n not in 1..n-1",
        ),
        (
            "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6Q5JXayek4PRsn35jii4veMimro1xefsM58PgBMrvdYre8QyULY",
            "invalid pubkey 020000000000000000000000000000000000000000000000000000000000000007",
        ),
        (
            "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHL",
            "invalid checksum",
        ),
    ];

    #[test]
    fn bip32_vectors_derive_every_depth() {
        for vector in BIP32_VECTORS {
            let seed = hex_bytes(vector.seed);
            let master = ExtendedPrivateKey::generate_master(&seed).unwrap();
            assert_eq!(master.to_base58(), vector.xprv[0]);
            assert_eq!(
                master.get_extended_public_key().to_base58(),
                vector.xpub[0]
            );
            assert_eq!(master.depth(), 0);
            assert_eq!(master.child_num(), 0);
            assert_eq!(master.parent_fingerprint(), 0);

            let mut parent_private = master;
            let mut parent_public = master.get_extended_public_key();
            let mut step = 1;
            while step < vector.path.len() {
                let index = parse_index(vector.path[step]);
                let child_private = parent_private.derive_child(index).unwrap();
                assert_eq!(child_private.to_base58(), vector.xprv[step]);
                let child_public = child_private.get_extended_public_key();
                assert_eq!(child_public.to_base58(), vector.xpub[step]);
                assert_eq!(child_private.depth() as usize, step);
                assert_eq!(child_private.child_num(), index);
                assert_eq!(
                    child_private.parent_fingerprint(),
                    parent_private.fingerprint()
                );

                if index & HARDENED_BIT == 0 {
                    // Public derivation from the parent's public key agrees.
                    let derived_public = parent_public.derive_child(index).unwrap();
                    assert_eq!(derived_public, child_public);
                    assert_eq!(derived_public.to_base58(), vector.xpub[step]);
                    parent_public = derived_public;
                } else {
                    parent_public = child_public;
                }
                parent_private = child_private;
                step += 1;
            }
        }
    }

    #[test]
    fn bip32_vectors_serialize_and_parse() {
        for vector in BIP32_VECTORS {
            let mut i = 0;
            while i < vector.xprv.len() {
                let private = ExtendedPrivateKey::from_base58(vector.xprv[i]).unwrap();
                assert_eq!(private.to_base58(), vector.xprv[i]);
                assert_eq!(
                    ExtendedPrivateKey::deserialize(&private.serialize_extended()),
                    Ok(private)
                );
                let public = ExtendedPublicKey::from_base58(vector.xpub[i]).unwrap();
                assert_eq!(public.to_base58(), vector.xpub[i]);
                assert_eq!(
                    ExtendedPublicKey::deserialize(&public.serialize_extended()),
                    Ok(public)
                );
                assert_eq!(private.get_extended_public_key(), public);
                i += 1;
            }
        }
    }

    #[test]
    fn bip32_invalid_vectors_are_rejected() {
        for (text, reason) in INVALID_EXTENDED_KEYS {
            assert!(
                ExtendedPrivateKey::from_base58(text).is_err(),
                "private parser accepted {reason}: {text}"
            );
            assert!(
                ExtendedPublicKey::from_base58(text).is_err(),
                "public parser accepted {reason}: {text}"
            );
        }
    }

    #[test]
    fn invalid_checksum_version_and_length() {
        let xprv = BIP32_VECTORS[0].xprv[0];
        let xpub = BIP32_VECTORS[0].xpub[0];

        // A corrupted checksum.
        let mut chars: Vec<char> = xprv.chars().collect();
        let last = chars.len() - 1;
        chars[last] = if chars[last] == '1' { '2' } else { '1' };
        let corrupted: String = chars.into_iter().collect();
        assert_eq!(
            ExtendedPrivateKey::from_base58(&corrupted),
            Err(ExtendedKeyError::InvalidChecksum)
        );
        assert_eq!(
            ExtendedPublicKey::from_base58(&corrupted),
            Err(ExtendedKeyError::InvalidChecksum)
        );

        // The wrong version for the key type.
        assert_eq!(
            ExtendedPublicKey::from_base58(xprv),
            Err(ExtendedKeyError::InvalidVersion(BTC_EXT_PRIV_MAGIC))
        );
        assert_eq!(
            ExtendedPrivateKey::from_base58(xpub),
            Err(ExtendedKeyError::InvalidVersion(BTC_EXT_PUB_MAGIC))
        );

        // Too few bytes, and one leading zero byte too many.
        assert_eq!(
            ExtendedPrivateKey::from_base58("1111"),
            Err(ExtendedKeyError::InvalidLength(4))
        );
        let mut padded = String::from("1");
        padded.push_str(xprv);
        assert_eq!(
            ExtendedPrivateKey::from_base58(&padded),
            Err(ExtendedKeyError::InvalidLength(EXTENDED_KEY_BASE58_SIZE + 1))
        );

        // Invalid base58 characters.
        assert!(matches!(
            ExtendedPublicKey::from_base58("xpub0OIl"),
            Err(ExtendedKeyError::Base58(_))
        ));
    }

    #[test]
    fn hardened_and_normal_children_differ() {
        let seed = hex_bytes(BIP32_VECTORS[0].seed);
        let master = ExtendedPrivateKey::generate_master(&seed).unwrap();

        let normal = master.derive_child(0).unwrap();
        let hardened = master.derive_child(HARDENED_BIT).unwrap();
        assert_ne!(normal, hardened);
        assert_eq!(normal.child_num(), 0);
        assert_eq!(hardened.child_num(), HARDENED_BIT);
        assert_eq!(
            master.derive_normal_child(0).unwrap(),
            normal
        );
        assert_eq!(
            master.derive_hardened_child(HARDENED_BIT).unwrap(),
            hardened
        );

        // The C++ `derive_normal_child` does not check the top bit, so an
        // index at or above 2^31 is a normal child with that bit pattern,
        // unlike `derive_child` or `derive_hardened_child`.
        let high_normal = master.derive_normal_child(HARDENED_BIT).unwrap();
        assert_eq!(high_normal.child_num(), HARDENED_BIT);
        assert_ne!(high_normal, hardened);
        assert_eq!(
            high_normal.get_extended_public_key(),
            master
                .get_extended_public_key()
                .derive_normal_child(HARDENED_BIT)
                .unwrap()
        );

        // A hardened index can't be derived publicly.
        assert_eq!(
            master.get_extended_public_key().derive_child(HARDENED_BIT),
            Err(ExtendedKeyError::HardenedPublicDerivation)
        );
        assert_eq!(
            master
                .get_extended_public_key()
                .derive_child(0xFFFF_FFFF),
            Err(ExtendedKeyError::HardenedPublicDerivation)
        );
    }

    #[test]
    fn boundary_child_indices() {
        let seed = hex_bytes(BIP32_VECTORS[0].seed);
        let master = ExtendedPrivateKey::generate_master(&seed).unwrap();
        let public = master.get_extended_public_key();
        let indices = [
            0u32,
            1,
            0x7FFF_FFFE,
            0x7FFF_FFFF,
            HARDENED_BIT,
            HARDENED_BIT + 1,
            0xFFFF_FFFF,
        ];
        for index in indices {
            let child = master.derive_child(index).unwrap();
            assert_eq!(child.child_num(), index);
            assert_eq!(child.depth(), 1);
            assert_eq!(child.parent_fingerprint(), master.fingerprint());
            // The child number sits big-endian at bytes 9..13.
            let data = child.serialize_extended();
            assert_eq!(&data[9..13], &index.to_be_bytes());

            if index < HARDENED_BIT {
                assert_eq!(
                    public.derive_child(index).unwrap(),
                    child.get_extended_public_key()
                );
            } else {
                assert_eq!(
                    public.derive_child(index),
                    Err(ExtendedKeyError::HardenedPublicDerivation)
                );
            }
        }
    }

    #[test]
    fn depth_wraps_like_the_cpp_uint8_t() {
        let seed = hex_bytes(BIP32_VECTORS[0].seed);
        let master = ExtendedPrivateKey::generate_master(&seed).unwrap();
        let deep = ExtendedPrivateKey::new(master.key(), master.chain_code(), 7, 1, 255);
        let child = deep.derive_child(0).unwrap();
        assert_eq!(child.depth(), 0);
        assert_eq!(child.child_num(), 0);
    }

    #[test]
    fn master_generation_matches_the_vector() {
        let seed = hex_bytes(BIP32_VECTORS[0].seed);
        let master = ExtendedPrivateKey::generate_master(&seed).unwrap();
        assert_eq!(master.to_base58(), BIP32_VECTORS[0].xprv[0]);
        assert_eq!(
            master.get_extended_public_key().to_base58(),
            BIP32_VECTORS[0].xpub[0]
        );

        // Long seeds are allowed: vector 2's seed is 64 bytes.
        let seed = hex_bytes(BIP32_VECTORS[1].seed);
        assert_eq!(seed.len(), 64);
        let master = ExtendedPrivateKey::generate_master(&seed).unwrap();
        assert_eq!(master.to_base58(), BIP32_VECTORS[1].xprv[0]);
    }

    #[test]
    fn payload_layout_is_78_bytes() {
        let master = ExtendedPrivateKey::from_base58(BIP32_VECTORS[0].xprv[0]).unwrap();
        let data = master.serialize_extended();
        assert_eq!(data.len(), EXTENDED_KEY_DATA_SIZE);
        assert_eq!(&data[..4], &BTC_EXT_PRIV_MAGIC.to_be_bytes());
        assert_eq!(data[4], 0);
        assert_eq!(&data[5..9], &[0u8; 4]);
        assert_eq!(&data[9..13], &[0u8; 4]);
        assert_eq!(&data[13..45], &master.chain_code());
        assert_eq!(data[45], 0);
        assert_eq!(&data[46..], &master.key().get_secret());

        let public = master.get_extended_public_key();
        let data = public.serialize_extended();
        assert_eq!(&data[..4], &BTC_EXT_PUB_MAGIC.to_be_bytes());
        assert_eq!(&data[45..], &public.key().serialize());
    }
}
