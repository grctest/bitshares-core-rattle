//! Hash value types and the protocol's fundamental aliases, from
//! `libraries/fc/include/fc/crypto/{sha256,ripemd160}.hpp` and
//! `libraries/protocol/include/graphene/protocol/types.hpp`.
//!
//! `fc::sha256` and `fc::ripemd160` are 32- and 20-byte values. Their raw
//! form is the bytes; their variant form is a *blob* (the C++ converts
//! through `std::vector<char>`), whose JSON rendering is base64.

use std::fmt;
use std::io::{Read, Write};

use fc_base::safe::Safe;
use fc_base::variant::{Blob, FromVariant, ToVariant, Variant, VariantError};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};

/// The C++ `graphene::protocol::share_type`: `fc::safe<int64_t>`.
pub type ShareType = Safe<i64>;
/// The C++ `graphene::protocol::weight_type`.
pub type WeightType = u16;
/// `chain_id_type`.
pub type ChainIdType = Sha256;
/// `block_id_type`.
pub type BlockIdType = Ripemd160;
/// `transaction_id_type`.
pub type TransactionIdType = Ripemd160;
/// `checksum_type`.
pub type ChecksumType = Ripemd160;
/// `digest_type`.
pub type DigestType = Sha256;

macro_rules! hash_value {
    ($name:ident, $size:expr, $hasher:path, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub [u8; $size]);

        impl Default for $name {
            fn default() -> Self {
                Self([0u8; $size])
            }
        }

        impl $name {
            pub fn from_bytes(bytes: [u8; $size]) -> Self {
                Self(bytes)
            }

            pub fn as_bytes(&self) -> &[u8; $size] {
                &self.0
            }

            /// `fc::sha256::hash(data)` / `fc::ripemd160::hash(data)`.
            pub fn hash(data: &[u8]) -> Self {
                Self($hasher(data))
            }

            pub fn to_hex(&self) -> String {
                fc_crypto::hex::to_hex(&self.0)
            }

            pub fn from_hex(text: &str) -> Result<Self, fc_crypto::hex::HexError> {
                let mut out = [0u8; $size];
                fc_crypto::hex::from_hex(text.as_bytes(), &mut out)?;
                Ok(Self(out))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.to_hex())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.to_hex())
            }
        }

        impl Pack for $name {
            fn pack<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                _depth: u32,
            ) -> Result<(), PackError> {
                stream.write_all(&self.0).map_err(PackError::Io)
            }
        }

        impl Unpack for $name {
            fn unpack<R: Read + ?Sized>(
                stream: &mut R,
                _depth: u32,
            ) -> Result<Self, PackError> {
                let mut out = [0u8; $size];
                stream.read_exact(&mut out).map_err(PackError::Io)?;
                Ok(Self(out))
            }
        }

        impl ToVariant for $name {
            fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
                Ok(Variant::Blob(Blob::from_bytes(self.0.to_vec())))
            }
        }

        impl FromVariant for $name {
            fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
                let blob = value.as_blob()?;
                // The C++ zeroes the value and copies at most `size` bytes.
                let mut out = [0u8; $size];
                let take = core::cmp::min(blob.len(), $size);
                out[..take].copy_from_slice(&blob.as_slice()[..take]);
                Ok(Self(out))
            }
        }
    };
}

hash_value!(
    Sha256,
    32,
    platform_crypto::sha256::Sha256::digest,
    "`fc::sha256`: a 32-byte hash value."
);
hash_value!(
    Ripemd160,
    20,
    platform_crypto::ripemd160::Ripemd160::digest,
    "`fc::ripemd160`: a 20-byte hash value."
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn hashes_match_the_known_vectors() {
        assert_eq!(
            Sha256::hash(b"abc").to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            Ripemd160::hash(b"abc").to_hex(),
            "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"
        );
        assert_eq!(Sha256::default().to_hex(), "00".repeat(32));
    }

    #[test]
    fn hex_round_trips() {
        let hash = Sha256::hash(b"hello");
        assert_eq!(Sha256::from_hex(&hash.to_hex()), Ok(hash));
        assert!(Ripemd160::from_hex("zz").is_err());
    }

    #[test]
    fn raw_is_the_fixed_bytes() {
        let hash = Ripemd160::hash(b"abc");
        let bytes = pack(&hash).unwrap();
        assert_eq!(bytes, hash.0.to_vec());
        assert_eq!(unpack::<Ripemd160>(&bytes).unwrap(), hash);
        assert!(unpack::<Ripemd160>(&bytes[..19]).is_err());
    }

    #[test]
    fn variant_is_a_blob_and_short_blobs_zero_fill() {
        use fc_base::variant::to_variant;
        let hash = Sha256::hash(b"abc");
        let variant = to_variant(&hash, 1).unwrap();
        assert!(matches!(variant, Variant::Blob(_)));
        assert_eq!(Sha256::from_variant(&variant, 1).unwrap(), hash);

        let short = Variant::Blob(Blob::from_bytes(vec![1, 2, 3]));
        let restored = Sha256::from_variant(&short, 1).unwrap();
        assert_eq!(&restored.0[..3], &[1, 2, 3]);
        assert_eq!(&restored.0[3..], &[0u8; 29]);
    }

    #[test]
    fn aliases_are_the_same_types() {
        let chain: ChainIdType = Sha256::hash(b"chain");
        let digest: DigestType = chain;
        assert_eq!(digest, chain);
        let block: BlockIdType = Ripemd160::hash(b"block");
        let tx: TransactionIdType = block;
        assert_eq!(tx, block);
        let share: ShareType = Safe::new(5);
        assert_eq!(share.value(), 5);
    }
}
