//! Blocks, ported from
//! `libraries/protocol/include/graphene/protocol/block.hpp` and
//! `libraries/protocol/block.cpp`.
//!
//! [`BlockHeader::digest`], [`SignedBlock::calculate_merkle_root`],
//! witness signing and [`SignedBlockHeader::signee`] (compact-signature
//! recovery) are complete and use `platform-crypto`'s native secp256k1.
//!
//! The C++ classes cache the block id, the signee and the merkle root in
//! `mutable` members. These methods recompute them instead; the results are
//! the same.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use platform_crypto::sha224::Sha224;
use crate::auth::compat::PublicKey;
use crate::types::config::DEFAULT_MAX_BLOCK_SIZE;
use crate::types::hash_types::{BlockIdType, ChecksumType, DigestType};
use crate::types::ids::WitnessId;

use crate::core::base::{Extensions, SignatureType, TimePointSec};
use crate::core::transaction::{PrivateKey, ProcessedTransaction};

/// `graphene::protocol::block_header`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockHeader {
    pub previous: BlockIdType,
    pub timestamp: TimePointSec,
    pub witness: WitnessId,
    pub transaction_merkle_root: ChecksumType,
    pub extensions: Extensions,
}

crate::core::base::impl_reflected!(BlockHeader {
    previous,
    timestamp,
    witness,
    transaction_merkle_root,
    extensions,
});

impl BlockHeader {
    /// `digest()`: the SHA-256 of the packed header.
    pub fn digest(&self) -> Result<DigestType, Exception> {
        let bytes = fc_io::raw::pack(self).map_err(|error| Exception::from_error(&error))?;
        Ok(DigestType::hash(&bytes))
    }

    /// `block_num()`: the reference block's number plus one.
    pub fn block_num(&self) -> u32 {
        num_from_id(&self.previous).wrapping_add(1)
    }

    /// `num_from_id(id)`: the byte-reversed first word of the id.
    pub fn num_from_id(id: &BlockIdType) -> u32 {
        num_from_id(id)
    }
}

/// `block_header::num_from_id`.
pub fn num_from_id(id: &BlockIdType) -> u32 {
    let bytes = id.as_bytes();
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// `graphene::protocol::signed_block_header`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignedBlockHeader {
    pub header: BlockHeader,
    pub witness_signature: SignatureType,
}

impl SignedBlockHeader {
    /// From a plain header.
    pub fn new(header: BlockHeader) -> Self {
        SignedBlockHeader {
            header,
            witness_signature: SignatureType::default(),
        }
    }

    /// `block_num()`.
    pub fn block_num(&self) -> u32 {
        self.header.block_num()
    }

    /// `digest()` of the header.
    pub fn digest(&self) -> Result<DigestType, Exception> {
        self.header.digest()
    }

    /// `id()`: the SHA-224 of the packed signed header, with the block number
    /// stored big-endian in its first word and truncated to the 160-bit block
    /// id.
    pub fn id(&self) -> Result<BlockIdType, Exception> {
        let bytes = fc_io::raw::pack(self).map_err(|error| Exception::from_error(&error))?;
        let tmp = Sha224::digest(&bytes);
        let mut id = [0u8; 20];
        id.copy_from_slice(&tmp[..20]);
        id[..4].copy_from_slice(&self.block_num().to_be_bytes());
        Ok(BlockIdType::from_bytes(id))
    }

    /// `signee()`: the public key that produced the witness signature.
    pub fn signee(&self) -> Result<PublicKey, Exception> {
        let digest = self.digest()?;
        let signature =
            platform_crypto::secp256k1::CompactSignature::from_bytes(self.witness_signature.as_bytes())
                .ok_or_else(|| {
                    Exception::with_message(ExceptionKind::Assert, "invalid block signature")
                })?;
        let public = platform_crypto::ecc::PublicKey::from_compact_signature(
            &signature,
            digest.as_bytes(),
            true, // the C++ signee() enforces a canonical signature
        )
        .ok_or_else(|| {
            Exception::with_message(
                ExceptionKind::Assert,
                "unable to recover key from block signature",
            )
        })?;
        Ok(PublicKey::new(public.serialize()))
    }

    /// `sign(signer)`.
    pub fn sign(&mut self, signer: &PrivateKey) -> Result<(), Exception> {
        let digest = self.digest()?;
        let signature = signer.sign_compact(digest.as_bytes()).ok_or_else(|| {
            Exception::with_message(ExceptionKind::Assert, "invalid private key")
        })?;
        self.witness_signature = signature;
        Ok(())
    }

    /// `validate_signee(expected_signee)`.
    pub fn validate_signee(&self, expected_signee: &PublicKey) -> Result<bool, Exception> {
        Ok(self.signee()? == *expected_signee)
    }
}

impl Pack for SignedBlockHeader {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.header.pack(stream, depth)?;
        self.witness_signature.pack(stream, depth)
    }
}

impl Unpack for SignedBlockHeader {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(SignedBlockHeader {
            header: Unpack::unpack(stream, depth)?,
            witness_signature: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for SignedBlockHeader {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // FC_REFLECT_DERIVED flattens the base: its fields are converted at
        // the same depth as the derived ones, so ask the base for one more
        // level than its own object would use.
        let base = self.header.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push(
            "witness_signature",
            self.witness_signature.to_variant(depth)?,
        );
        Ok(result.as_variant())
    }
}

impl FromVariant for SignedBlockHeader {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // See to_variant: the base's fields are read at the derived depth.
        let header = BlockHeader::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        let witness_signature = match object.get("witness_signature") {
            Some(item) => SignatureType::from_variant(item, depth)?,
            None => SignatureType::default(),
        };
        Ok(SignedBlockHeader {
            header,
            witness_signature,
        })
    }
}

/// `graphene::protocol::signed_block`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignedBlock {
    pub header: SignedBlockHeader,
    pub transactions: Vec<ProcessedTransaction>,
}

impl SignedBlock {
    /// `calculate_merkle_root()`: the merkle root of the transaction
    /// `merkle_digest`s, as a `checksum_type`.
    ///
    /// An empty block returns the zero checksum. Odd nodes are carried to the
    /// next level unchanged, and each pair is hashed as the packed pair.
    pub fn calculate_merkle_root(&self) -> Result<ChecksumType, Exception> {
        if self.transactions.is_empty() {
            return Ok(ChecksumType::default());
        }
        let mut ids = Vec::with_capacity(self.transactions.len());
        for transaction in &self.transactions {
            ids.push(transaction.merkle_digest()?);
        }
        let mut current = ids.len();
        while current > 1 {
            let even_max = current - (current & 1);
            let mut k = 0;
            let mut i = 0;
            while i < even_max {
                let mut pair = [0u8; 64];
                pair[..32].copy_from_slice(ids[i].as_bytes());
                pair[32..].copy_from_slice(ids[i + 1].as_bytes());
                ids[k] = DigestType::hash(&pair);
                k += 1;
                i += 2;
            }
            if current & 1 != 0 {
                ids[k] = ids[even_max];
                k += 1;
            }
            current = k;
        }
        Ok(ChecksumType::hash(ids[0].as_bytes()))
    }

    /// A sanity check on the packed size against the maximum block size, in
    /// the same spirit as the chain's block-size limit.
    pub fn is_within_size_limit(&self) -> Result<bool, Exception> {
        let size = fc_io::raw::pack_size(self).map_err(|error| Exception::from_error(&error))?;
        Ok(size <= DEFAULT_MAX_BLOCK_SIZE)
    }
}

impl Pack for SignedBlock {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.header.pack(stream, depth)?;
        self.transactions.pack(stream, depth)
    }
}

impl Unpack for SignedBlock {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(SignedBlock {
            header: Unpack::unpack(stream, depth)?,
            transactions: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for SignedBlock {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // FC_REFLECT_DERIVED flattens the base: its fields are converted at
        // the same depth as the derived ones, so ask the base for one more
        // level than its own object would use.
        let base = self.header.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push("transactions", self.transactions.to_variant(depth)?);
        Ok(result.as_variant())
    }
}

impl FromVariant for SignedBlock {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // See to_variant: the base's fields are read at the derived depth.
        let header = SignedBlockHeader::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        let transactions = match object.get("transactions") {
            Some(item) => Vec::from_variant(item, depth)?,
            None => Vec::new(),
        };
        Ok(SignedBlock {
            header,
            transactions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::ops::transfer::TransferOperation;
    use crate::types::ids::{AccountId, AssetId};

    use crate::core::base::Asset;
    use crate::core::operations::Operation;
    use crate::core::transaction::{SignedTransaction, Transaction};

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn processed(instance: u64) -> ProcessedTransaction {
        let tx = Transaction {
            expiration: TimePointSec::new(instance as u32),
            operations: vec![Operation::Transfer(TransferOperation {
                from: account(instance),
                to: account(instance + 1),
                amount: Asset::new(instance as i64, AssetId::default()),
                ..TransferOperation::default()
            })],
            extensions: Extensions::new(),
            ..Transaction::default()
        };
        ProcessedTransaction::new(SignedTransaction::new(tx, Vec::new()))
    }

    #[test]
    fn header_digest_and_block_number() {
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&7u32.to_le_bytes());
        let header = BlockHeader {
            previous: BlockIdType::from_bytes(previous),
            timestamp: TimePointSec::new(10),
            witness: WitnessId::new(2).unwrap(),
            transaction_merkle_root: ChecksumType::default(),
            extensions: Extensions::new(),
        };
        // num_from_id byte-reverses the word and block_num adds one.
        assert_eq!(num_from_id(&header.previous), 7u32.swap_bytes());
        assert_eq!(header.block_num(), 7u32.swap_bytes() + 1);

        let packed = pack(&header).unwrap();
        assert_eq!(header.digest().unwrap(), DigestType::hash(&packed));
        assert_eq!(
            BlockHeader::num_from_id(&header.previous),
            num_from_id(&header.previous)
        );
    }

    #[test]
    fn signed_header_id_embeds_the_block_number() {
        let header = BlockHeader {
            previous: BlockIdType::default(),
            timestamp: TimePointSec::new(3),
            witness: WitnessId::new(1).unwrap(),
            transaction_merkle_root: ChecksumType::default(),
            extensions: Extensions::new(),
        };
        let signed = SignedBlockHeader::new(header.clone());
        let id = signed.id().unwrap();

        let packed = pack(&signed).unwrap();
        let mut expected = Sha224::digest(&packed);
        expected[..4].copy_from_slice(&signed.block_num().to_be_bytes());
        assert_eq!(id.as_bytes()[..], expected[..20]);

        // A zero signature recovers no key.
        assert!(signed.signee().is_err());
        assert!(signed.validate_signee(&PublicKey::default()).is_err());

        // Signing works through platform-crypto and recovers the signer.
        let mut signer_bytes = [0u8; 32];
        signer_bytes[31] = 1;
        let private_key = PrivateKey(signer_bytes);
        let expected = private_key.public_key().unwrap();
        let mut signable = SignedBlockHeader::new(header.clone());
        signable.sign(&private_key).unwrap();
        assert_eq!(signable.signee().unwrap(), expected);
        assert!(signable.validate_signee(&expected).unwrap());
        assert!(!signable.validate_signee(&PublicKey::default()).unwrap());
    }

    #[test]
    fn merkle_root_of_empty_one_two_and_three_transactions() {
        let mut block = SignedBlock::default();
        assert_eq!(
            block.calculate_merkle_root().unwrap(),
            ChecksumType::default()
        );

        block.transactions.push(processed(1));
        let d1 = block.transactions[0].merkle_digest().unwrap();
        assert_eq!(
            block.calculate_merkle_root().unwrap(),
            ChecksumType::hash(d1.as_bytes())
        );

        block.transactions.push(processed(2));
        let d2 = block.transactions[1].merkle_digest().unwrap();
        let mut pair = [0u8; 64];
        pair[..32].copy_from_slice(d1.as_bytes());
        pair[32..].copy_from_slice(d2.as_bytes());
        let h12 = DigestType::hash(&pair);
        assert_eq!(
            block.calculate_merkle_root().unwrap(),
            ChecksumType::hash(h12.as_bytes())
        );

        // The third node is carried to the next level unchanged.
        block.transactions.push(processed(3));
        let d3 = block.transactions[2].merkle_digest().unwrap();
        let mut pair2 = [0u8; 64];
        pair2[..32].copy_from_slice(h12.as_bytes());
        pair2[32..].copy_from_slice(d3.as_bytes());
        let root = DigestType::hash(&pair2);
        assert_eq!(
            block.calculate_merkle_root().unwrap(),
            ChecksumType::hash(root.as_bytes())
        );
    }

    #[test]
    fn signed_block_wire_and_variant_round_trip() {
        let block = SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous: BlockIdType::from_bytes([9u8; 20]),
                timestamp: TimePointSec::new(4),
                witness: WitnessId::new(2).unwrap(),
                transaction_merkle_root: ChecksumType::from_bytes([3u8; 20]),
                extensions: Extensions::new(),
            }),
            transactions: vec![processed(1), processed(2)],
        };
        let bytes = pack(&block).unwrap();
        assert_eq!(unpack::<SignedBlock>(&bytes).unwrap(), block);

        let variant = block.to_variant(30).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 7); // five header fields, signature, transactions
        assert_eq!(SignedBlock::from_variant(&variant, 30).unwrap(), block);

        // A truncated block is malformed.
        assert!(unpack::<SignedBlock>(&bytes[..bytes.len() - 3]).is_err());
        assert!(block.is_within_size_limit().unwrap());
    }
}
