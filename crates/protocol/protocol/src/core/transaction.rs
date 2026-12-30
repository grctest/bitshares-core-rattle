//! Transactions, ported from
//! `libraries/protocol/include/graphene/protocol/transaction.hpp` and
//! `libraries/protocol/transaction.cpp`.
//!
//! The digest and signing-digest computations, the authority tree walk, the
//! required-signature selection, compact signing and public-key recovery are
//! complete. Signing and recovery use the native secp256k1 implementation in
//! `platform-crypto`. [`verify_authority`] also accepts explicit signature
//! keys for callers that already recovered them.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use crate::auth::authority::Authority;
use crate::auth::compat::{FlatSet, PublicKey};
use crate::types::address::Address;
use crate::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
use crate::types::hash_types::{BlockIdType, ChainIdType, DigestType, Sha256, TransactionIdType};
use crate::types::ids::AccountId;
use crate::types::pts_address::PtsAddress;

use crate::core::base::{Extensions, OperationResult, SignatureType, TimePointSec};
use crate::core::operations::Operation;
use crate::core::operations::operation_get_required_authorities;
use crate::ops::exceptions::ProtocolExceptionKind;

/// `fc::ecc::private_key`: a 32-byte secret.
///
/// Signing and public-key derivation go through the native secp256k1 port in
/// `platform-crypto`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PrivateKey(pub [u8; 32]);

impl PrivateKey {
    /// `get_public_key()`, or `None` for a secret outside `[1, n)`.
    pub fn public_key(&self) -> Option<PublicKey> {
        let secret = platform_crypto::ecc::PrivateKey::from_bytes(&self.0)?;
        Some(PublicKey::new(secret.get_public_key().serialize()))
    }

    /// `sign_compact(digest)`: a canonical 65-byte signature.
    pub fn sign_compact(&self, digest: &[u8; 32]) -> Option<SignatureType> {
        let secret = platform_crypto::ecc::PrivateKey::from_bytes(&self.0)?;
        Some(SignatureType::new(secret.sign_compact(digest, true).to_bytes()))
    }
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print a secret.
        f.write_str("PrivateKey(<redacted>)")
    }
}

/// `graphene::protocol::transaction`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transaction {
    /// Least significant 16 bits of the reference block number.
    pub ref_block_num: u16,
    /// The second 32 bits of the reference block id.
    pub ref_block_prefix: u32,
    /// Absolute expiration time.
    pub expiration: TimePointSec,
    pub operations: Vec<Operation>,
    pub extensions: Extensions,
}

crate::core::base::impl_reflected!(Transaction {
    ref_block_num,
    ref_block_prefix,
    expiration,
    operations,
    extensions,
});

impl Transaction {
    /// `digest()`: the SHA-256 of the packed transaction.
    pub fn digest(&self) -> Result<DigestType, Exception> {
        let bytes = fc_io::raw::pack(self).map_err(|error| Exception::from_error(&error))?;
        Ok(Sha256::hash(&bytes))
    }

    /// The transaction id: the first 20 bytes of the digest, as a
    /// `transaction_id_type` (`fc::ripemd160`).
    pub fn id(&self) -> Result<TransactionIdType, Exception> {
        let digest = self.digest()?;
        let mut id = [0u8; 20];
        id.copy_from_slice(&digest.as_bytes()[..20]);
        Ok(TransactionIdType::from_bytes(id))
    }

    /// `sig_digest(chain_id)`: SHA-256 of the chain id followed by the packed
    /// transaction. Signatures are over this digest.
    pub fn sig_digest(&self, chain_id: &ChainIdType) -> Result<DigestType, Exception> {
        let mut encoder = Vec::new();
        fc_io::raw::pack_to(&mut encoder, chain_id)
            .map_err(|error| Exception::from_error(&error))?;
        fc_io::raw::pack_to(&mut encoder, self).map_err(|error| Exception::from_error(&error))?;
        Ok(Sha256::hash(&encoder))
    }

    /// `validate()`: at least one operation, and each of them valid.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.operations.is_empty() {
            return Err(Exception::with_message(
                ExceptionKind::Assert,
                "A transaction must have at least one operation",
            ));
        }
        for op in &self.operations {
            op.validate()?;
        }
        Ok(())
    }

    /// `get_packed_size()`.
    pub fn get_packed_size(&self) -> Result<u64, Exception> {
        fc_io::raw::pack_size(self)
            .map(|size| size as u64)
            .map_err(|error| Exception::from_error(&error))
    }

    /// `set_expiration(expiration_time)`.
    pub fn set_expiration(&mut self, expiration_time: TimePointSec) {
        self.expiration = expiration_time;
    }

    /// `set_reference_block(reference_block)`.
    ///
    /// `ref_block_num` truncates the byte-reversed first word to 16 bits, and
    /// `ref_block_prefix` is the second word as a little-endian `uint32_t`.
    pub fn set_reference_block(&mut self, reference_block: &BlockIdType) {
        let bytes = reference_block.as_bytes();
        let first = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        self.ref_block_num = first as u16;
        self.ref_block_prefix = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    }

    /// `get_required_authorities(...)`: every operation's authorities, with
    /// owner accounts removed from the active set.
    pub fn get_required_authorities(
        &self,
        active: &mut FlatSet<AccountId>,
        owner: &mut FlatSet<AccountId>,
        other: &mut Vec<Authority>,
        ignore_custom_operation_required_auths: bool,
    ) {
        for op in &self.operations {
            operation_get_required_authorities(
                op,
                active,
                owner,
                other,
                ignore_custom_operation_required_auths,
            );
        }
        for account in owner.iter() {
            active.remove(account);
        }
    }

    /// The `visit` template: apply `visitor` to every operation, in order.
    pub fn visit<T>(&self, mut visitor: impl FnMut(&Operation) -> T) -> Vec<T> {
        self.operations.iter().map(|op| visitor(op)).collect()
    }
}

/// `graphene::protocol::signed_transaction`.
#[derive(Clone, Debug, Default)]
pub struct SignedTransaction {
    pub transaction: Transaction,
    pub signatures: Vec<SignatureType>,
    /// `_signees`: the public keys recovered from the signatures. It is a
    /// cache, not part of the serialized form.
    signees: RefCell<FlatSet<PublicKey>>,
}

impl SignedTransaction {
    /// From a plain transaction and its signatures.
    pub fn new(transaction: Transaction, signatures: Vec<SignatureType>) -> Self {
        SignedTransaction {
            transaction,
            signatures,
            signees: RefCell::new(FlatSet::new()),
        }
    }

    /// The base transaction.
    pub fn as_transaction(&self) -> &Transaction {
        &self.transaction
    }

    /// `digest()` of the base transaction.
    pub fn digest(&self) -> Result<DigestType, Exception> {
        self.transaction.digest()
    }

    /// `id()` of the base transaction.
    pub fn id(&self) -> Result<TransactionIdType, Exception> {
        self.transaction.id()
    }

    /// `sig_digest(chain_id)`.
    pub fn sig_digest(&self, chain_id: &ChainIdType) -> Result<DigestType, Exception> {
        self.transaction.sig_digest(chain_id)
    }

    /// `validate()`: the base transaction's validation.
    pub fn validate(&self) -> Result<(), Exception> {
        self.transaction.validate()
    }

    /// `get_packed_size()`.
    pub fn get_packed_size(&self) -> Result<u64, Exception> {
        fc_io::raw::pack_size(self)
            .map(|size| size as u64)
            .map_err(|error| Exception::from_error(&error))
    }

    /// `sign(key, chain_id)`: append a compact signature.
    pub fn sign(
        &mut self,
        key: &PrivateKey,
        chain_id: &ChainIdType,
    ) -> Result<SignatureType, Exception> {
        let digest = self.sig_digest(chain_id)?;
        let signature = key.sign_compact(&digest.0).ok_or_else(|| {
            Exception::with_message(ExceptionKind::Assert, "invalid private key")
        })?;
        self.signatures.push(signature);
        self.signees.borrow_mut().clear();
        Ok(signature)
    }

    /// `get_signature_keys(chain_id)`: the public keys recovered from
    /// [`Self::signatures`], stored in `_signees`.
    ///
    /// The C++ `signed_transaction` recomputes on every call; only
    /// [`PrecomputableTransaction`] returns the cache early.
    pub fn get_signature_keys(
        &self,
        chain_id: &ChainIdType,
    ) -> Result<FlatSet<PublicKey>, Exception> {
        let digest = self.sig_digest(chain_id)?;
        let mut keys = FlatSet::new();
        for signature in &self.signatures {
            let compact = platform_crypto::secp256k1::CompactSignature::from_bytes(&signature.0)
                .ok_or_else(|| {
                    Exception::with_message(ExceptionKind::Assert, "invalid signature")
                })?;
            let public = platform_crypto::ecc::PublicKey::from_compact_signature(
                &compact, &digest.0, true,
            )
            .ok_or_else(|| {
                Exception::with_message(
                    ExceptionKind::Assert,
                    "unable to recover key from signature",
                )
            })?;
            let key = PublicKey::new(public.serialize());
            if keys.contains(&key) {
                // The C++ throws `tx_duplicate_sig` on a repeated signee.
                return Err(Exception::with_message(
                    ExceptionKind::Assert,
                    "tx_duplicate_sig",
                ));
            }
            keys.insert(key);
        }
        *self.signees.borrow_mut() = keys.clone();
        Ok(keys)
    }

    /// `get_required_signatures(...)`: the available keys that some authority
    /// still needs.
    pub fn get_required_signatures(
        &self,
        chain_id: &ChainIdType,
        available_keys: &FlatSet<PublicKey>,
        get_active: &dyn Fn(AccountId) -> Option<Authority>,
        get_owner: &dyn Fn(AccountId) -> Option<Authority>,
        allow_non_immediate_owner: bool,
        ignore_custom_operation_required_authorities: bool,
        max_recursion: u32,
    ) -> Result<std::collections::BTreeSet<PublicKey>, Exception> {
        let signature_keys = self.get_signature_keys(chain_id)?;
        Ok(get_required_signatures(
            &self.transaction.operations,
            available_keys,
            &signature_keys,
            get_active,
            get_owner,
            allow_non_immediate_owner,
            ignore_custom_operation_required_authorities,
            max_recursion,
        ))
    }

    /// `verify_authority(...)`: check that the signatures authorize every
    /// operation.
    pub fn verify_authority(
        &self,
        chain_id: &ChainIdType,
        get_active: &dyn Fn(AccountId) -> Option<Authority>,
        get_owner: &dyn Fn(AccountId) -> Option<Authority>,
        get_custom: &dyn Fn(AccountId, &Operation) -> Vec<Authority>,
        allow_non_immediate_owner: bool,
        ignore_custom_operation_required_auths: bool,
        max_recursion: u32,
    ) -> Result<(), Exception> {
        let signature_keys = self.get_signature_keys(chain_id)?;
        verify_authority(
            &self.transaction.operations,
            &signature_keys,
            get_active,
            get_owner,
            get_custom,
            allow_non_immediate_owner,
            ignore_custom_operation_required_auths,
            max_recursion,
            false,
            &FlatSet::new(),
            &FlatSet::new(),
        )
    }

    /// `clear()`: remove all operations and signatures.
    pub fn clear(&mut self) {
        self.transaction.operations.clear();
        self.signatures.clear();
    }

    /// `clear_signatures()`.
    pub fn clear_signatures(&mut self) {
        self.signatures.clear();
    }

    /// `minimize_required_signatures(...)`.
    pub fn minimize_required_signatures(
        &self,
        chain_id: &ChainIdType,
        available_keys: &FlatSet<PublicKey>,
        get_active: &dyn Fn(AccountId) -> Option<Authority>,
        get_owner: &dyn Fn(AccountId) -> Option<Authority>,
        get_custom: &dyn Fn(AccountId, &Operation) -> Vec<Authority>,
        allow_non_immediate_owner: bool,
        ignore_custom_operation_required_auths: bool,
        max_recursion: u32,
    ) -> Result<std::collections::BTreeSet<PublicKey>, Exception> {
        let signature_keys = self.get_signature_keys(chain_id)?;
        minimize_required_signatures(
            &self.transaction.operations,
            available_keys,
            &signature_keys,
            get_active,
            get_owner,
            get_custom,
            allow_non_immediate_owner,
            ignore_custom_operation_required_auths,
            max_recursion,
        )
    }
}

impl PartialEq for SignedTransaction {
    fn eq(&self, other: &Self) -> bool {
        self.transaction == other.transaction && self.signatures == other.signatures
    }
}

impl Pack for SignedTransaction {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.transaction.pack(stream, depth)?;
        self.signatures.pack(stream, depth)
    }
}

impl Unpack for SignedTransaction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(SignedTransaction {
            transaction: Unpack::unpack(stream, depth)?,
            signatures: Unpack::unpack(stream, depth)?,
            signees: RefCell::new(FlatSet::new()),
        })
    }
}

impl ToVariant for SignedTransaction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // FC_REFLECT_DERIVED flattens the base: its fields are converted at
        // the same depth as the derived ones, so ask the base for one more
        // level than its own object would use.
        let base = self.transaction.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push("signatures", self.signatures.to_variant(depth)?);
        Ok(result.as_variant())
    }
}

impl FromVariant for SignedTransaction {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // See to_variant: the base's fields are read at the derived depth.
        let transaction = Transaction::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        let signatures = match object.get("signatures") {
            Some(item) => Vec::from_variant(item, depth)?,
            None => Vec::new(),
        };
        Ok(SignedTransaction {
            transaction,
            signatures,
            signees: RefCell::new(FlatSet::new()),
        })
    }
}

/// `graphene::protocol::precomputable_transaction`: a signed transaction that
/// will not change, so results are cached.
#[derive(Clone, Debug, Default)]
pub struct PrecomputableTransaction {
    pub signed: SignedTransaction,
    tx_id: RefCell<Option<TransactionIdType>>,
    validated: Cell<bool>,
    packed_size: Cell<u64>,
}

impl PrecomputableTransaction {
    /// From a signed transaction.
    pub fn new(signed: SignedTransaction) -> Self {
        PrecomputableTransaction {
            signed,
            tx_id: RefCell::new(None),
            validated: Cell::new(false),
            packed_size: Cell::new(0),
        }
    }

    /// `id()`: computes once, then caches.
    pub fn id(&self) -> Result<TransactionIdType, Exception> {
        if let Some(id) = *self.tx_id.borrow() {
            return Ok(id);
        }
        let id = self.signed.transaction.id()?;
        *self.tx_id.borrow_mut() = Some(id);
        Ok(id)
    }

    /// `validate()`: computes once, then caches.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.validated.get() {
            return Ok(());
        }
        self.signed.transaction.validate()?;
        self.validated.set(true);
        Ok(())
    }

    /// `get_packed_size()`: computes once, then caches.
    pub fn get_packed_size(&self) -> Result<u64, Exception> {
        if self.packed_size.get() != 0 {
            return Ok(self.packed_size.get());
        }
        let size = self.signed.get_packed_size()?;
        self.packed_size.set(size);
        Ok(size)
    }

    /// `get_signature_keys(chain_id)`: the cached `_signees`, or the boundary.
    pub fn get_signature_keys(
        &self,
        chain_id: &ChainIdType,
    ) -> Result<FlatSet<PublicKey>, Exception> {
        if !self.signed.signees.borrow().is_empty() {
            return Ok(self.signed.signees.borrow().clone());
        }
        self.signed.get_signature_keys(chain_id)
    }
}

impl PartialEq for PrecomputableTransaction {
    fn eq(&self, other: &Self) -> bool {
        self.signed == other.signed
    }
}

impl Pack for PrecomputableTransaction {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.signed.pack(stream, depth)
    }
}

impl Unpack for PrecomputableTransaction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(PrecomputableTransaction::new(Unpack::unpack(
            stream, depth,
        )?))
    }
}

impl ToVariant for PrecomputableTransaction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        self.signed.to_variant(max_depth)
    }
}

impl FromVariant for PrecomputableTransaction {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        Ok(PrecomputableTransaction::new(
            SignedTransaction::from_variant(value, max_depth)?,
        ))
    }
}

/// `graphene::protocol::processed_transaction`: a precomputable transaction
/// plus the results of its operations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessedTransaction {
    pub precomputable: PrecomputableTransaction,
    pub operation_results: Vec<OperationResult>,
}

impl ProcessedTransaction {
    /// From a signed transaction.
    pub fn new(signed: SignedTransaction) -> Self {
        ProcessedTransaction {
            precomputable: PrecomputableTransaction::new(signed),
            operation_results: Vec::new(),
        }
    }

    /// `merkle_digest()`: the SHA-256 of the packed transaction, including
    /// the operation results.
    pub fn merkle_digest(&self) -> Result<DigestType, Exception> {
        let bytes = fc_io::raw::pack(self).map_err(|error| Exception::from_error(&error))?;
        Ok(Sha256::hash(&bytes))
    }
}

impl Pack for ProcessedTransaction {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.precomputable.pack(stream, depth)?;
        self.operation_results.pack(stream, depth)
    }
}

impl Unpack for ProcessedTransaction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(ProcessedTransaction {
            precomputable: Unpack::unpack(stream, depth)?,
            operation_results: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for ProcessedTransaction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // See SignedTransaction::to_variant: flatten the base at this depth.
        let base = self.precomputable.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push(
            "operation_results",
            self.operation_results.to_variant(depth)?,
        );
        Ok(result.as_variant())
    }
}

impl FromVariant for ProcessedTransaction {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // See to_variant: the base's fields are read at the derived depth.
        let precomputable = PrecomputableTransaction::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        let operation_results = match object.get("operation_results") {
            Some(item) => Vec::from_variant(item, depth)?,
            None => Vec::new(),
        };
        Ok(ProcessedTransaction {
            precomputable,
            operation_results,
        })
    }
}

/// The `sign_state` helper of `transaction.cpp`: tracks which keys have been
/// used and which accounts have approved.
struct SignState<'a> {
    get_active: &'a dyn Fn(AccountId) -> Option<Authority>,
    get_owner: &'a dyn Fn(AccountId) -> Option<Authority>,
    allow_non_immediate_owner: bool,
    max_recursion: u32,
    available_keys: &'a FlatSet<PublicKey>,
    provided_signatures: BTreeMap<PublicKey, bool>,
    approved_by: FlatSet<AccountId>,
    available_address_sigs: Option<BTreeMap<Address, PublicKey>>,
    provided_address_sigs: Option<BTreeMap<Address, PublicKey>>,
}

impl<'a> SignState<'a> {
    fn new(
        sigs: &FlatSet<PublicKey>,
        get_active: &'a dyn Fn(AccountId) -> Option<Authority>,
        get_owner: &'a dyn Fn(AccountId) -> Option<Authority>,
        allow_owner: bool,
        max_recursion_depth: u32,
        keys: &'a FlatSet<PublicKey>,
    ) -> Self {
        let mut provided_signatures = BTreeMap::new();
        for key in sigs.iter() {
            provided_signatures.insert(*key, false);
        }
        let mut approved_by = FlatSet::new();
        approved_by.insert(TEMP_ACCOUNT);
        SignState {
            get_active,
            get_owner,
            allow_non_immediate_owner: allow_owner,
            max_recursion: max_recursion_depth,
            available_keys: keys,
            provided_signatures,
            approved_by,
            available_address_sigs: None,
            provided_address_sigs: None,
        }
    }

    /// The address forms of a key that do not need curve decompression: the
    /// plain address and the two compressed PTS addresses.
    ///
    /// The uncompressed PTS forms need the 65-byte point, which secp256k1
    /// would have to decompress; see the module documentation.
    fn key_addresses(key: &PublicKey) -> Vec<Address> {
        use platform_crypto::ripemd160::Ripemd160;
        use platform_crypto::sha256::Sha256;
        use platform_crypto::sha512::Sha512;

        let mut result = Vec::with_capacity(3);
        // address(public_key_type): ripemd160(sha512(key_data)).
        result.push(Address::from_hash(Ripemd160::digest(&Sha512::digest(
            &key.key_data,
        ))));
        // address(pts_address(key, compressed, version)): the pts address is
        // ripemd160(sha256(key_data)) with a version and checksum, and the
        // address hashes all 25 bytes.
        let hash = Ripemd160::digest(&Sha256::digest(&key.key_data));
        for version in [56u8, 0u8] {
            let pts = PtsAddress::from_hash(version, &hash);
            result.push(Address::from_hash(Ripemd160::digest(&pts.addr)));
        }
        result
    }

    fn signed_by_key(&mut self, key: &PublicKey) -> bool {
        match self.provided_signatures.get_mut(key) {
            Some(flag) => {
                *flag = true;
                true
            }
            None => {
                if self.available_keys.contains(key) {
                    self.provided_signatures.insert(*key, true);
                    true
                } else {
                    false
                }
            }
        }
    }

    fn signed_by_address(&mut self, address: &Address) -> bool {
        if self.available_address_sigs.is_none() {
            let mut available = BTreeMap::new();
            let mut provided = BTreeMap::new();
            for item in self.available_keys.iter() {
                for addr in Self::key_addresses(item) {
                    available.insert(addr, *item);
                }
            }
            for (item, _) in self.provided_signatures.iter() {
                for addr in Self::key_addresses(item) {
                    provided.insert(addr, *item);
                }
            }
            self.available_address_sigs = Some(available);
            self.provided_address_sigs = Some(provided);
        }
        let Some(provided) = self.provided_address_sigs.as_ref() else {
            return false;
        };
        if let Some(key) = provided.get(address).copied() {
            self.provided_signatures.insert(key, true);
            return true;
        }
        let Some(available) = self.available_address_sigs.as_ref() else {
            return false;
        };
        if let Some(key) = available.get(address).copied() {
            if self.available_keys.contains(&key) {
                self.provided_signatures.insert(key, true);
                return true;
            }
        }
        // The C++ falls through to a dereference of the past-the-end iterator
        // here, which is undefined; report false instead.
        false
    }

    fn check_authority(&mut self, authority: Option<&Authority>, depth: u32) -> bool {
        let Some(auth) = authority else {
            return false;
        };
        let mut total_weight: u32 = 0;
        for (key, weight) in auth.key_auths.iter() {
            if self.signed_by_key(key) {
                total_weight = total_weight.wrapping_add(*weight as u32);
                if total_weight >= auth.weight_threshold {
                    return true;
                }
            }
        }
        for (address, weight) in auth.address_auths.iter() {
            if self.signed_by_address(address) {
                total_weight = total_weight.wrapping_add(*weight as u32);
                if total_weight >= auth.weight_threshold {
                    return true;
                }
            }
        }
        for (account, weight) in auth.account_auths.iter() {
            if !self.approved_by.contains(account) {
                if depth == self.max_recursion {
                    continue;
                }
                let active = (self.get_active)(*account);
                let active_ok = self.check_authority(active.as_ref(), depth + 1);
                let owner_ok = if !active_ok && self.allow_non_immediate_owner {
                    let owner = (self.get_owner)(*account);
                    self.check_authority(owner.as_ref(), depth + 1)
                } else {
                    false
                };
                if active_ok || owner_ok {
                    self.approved_by.insert(*account);
                    total_weight = total_weight.wrapping_add(*weight as u32);
                    if total_weight >= auth.weight_threshold {
                        return true;
                    }
                }
            } else {
                total_weight = total_weight.wrapping_add(*weight as u32);
                if total_weight >= auth.weight_threshold {
                    return true;
                }
            }
        }
        total_weight >= auth.weight_threshold
    }

    /// `check_authority(account_id)`: an approved account, or its active (or
    /// optionally owner) authority.
    fn check_authority_account(&mut self, id: AccountId) -> bool {
        if self.approved_by.contains(&id) {
            return true;
        }
        let active = (self.get_active)(id);
        if self.check_authority(active.as_ref(), 0) {
            return true;
        }
        if self.allow_non_immediate_owner {
            let owner = (self.get_owner)(id);
            return self.check_authority(owner.as_ref(), 0);
        }
        false
    }

    fn remove_unused_signatures(&mut self) -> bool {
        let remove: Vec<PublicKey> = self
            .provided_signatures
            .iter()
            .filter(|(_, used)| !**used)
            .map(|(key, _)| *key)
            .collect();
        let removed = !remove.is_empty();
        for key in remove {
            self.provided_signatures.remove(&key);
        }
        removed
    }
}

fn tx_exception(kind: ProtocolExceptionKind, message: impl Into<String>) -> Exception {
    kind.to_exception_with(message)
}

/// `verify_authority(ops, sigs, ...)`: check that the keys authorize every
/// operation.
///
/// `get_custom` returns the viable custom authorities of an account for an
/// operation; the C++ also fills a rejected-predicate map, which is only used
/// for error reporting and is not part of the decision.
#[allow(clippy::too_many_arguments)]
pub fn verify_authority(
    ops: &[Operation],
    sigs: &FlatSet<PublicKey>,
    get_active: &dyn Fn(AccountId) -> Option<Authority>,
    get_owner: &dyn Fn(AccountId) -> Option<Authority>,
    get_custom: &dyn Fn(AccountId, &Operation) -> Vec<Authority>,
    allow_non_immediate_owner: bool,
    ignore_custom_operation_required_auths: bool,
    max_recursion: u32,
    allow_committee: bool,
    active_approvals: &FlatSet<AccountId>,
    owner_approvals: &FlatSet<AccountId>,
) -> Result<(), Exception> {
    let mut required_active = FlatSet::new();
    let mut required_owner = FlatSet::new();
    let mut other = Vec::new();

    let empty_keys = FlatSet::new();
    let mut state = SignState::new(
        sigs,
        get_active,
        get_owner,
        allow_non_immediate_owner,
        max_recursion,
        &empty_keys,
    );
    for id in active_approvals.iter() {
        state.approved_by.insert(*id);
    }
    for id in owner_approvals.iter() {
        state.approved_by.insert(*id);
    }

    for op in ops {
        let mut operation_required_active = FlatSet::new();
        operation_get_required_authorities(
            op,
            &mut operation_required_active,
            &mut required_owner,
            &mut other,
            ignore_custom_operation_required_auths,
        );

        let mut kept = FlatSet::new();
        for account in operation_required_active.iter() {
            let mut approved = false;
            for auth in get_custom(*account, op) {
                if state.check_authority(Some(&auth), 0) {
                    approved = true;
                    break;
                }
            }
            if !approved {
                kept.insert(*account);
            }
        }
        for account in kept.iter() {
            required_active.insert(*account);
        }
    }

    if !allow_committee && required_active.contains(&COMMITTEE_ACCOUNT) {
        return Err(tx_exception(
            ProtocolExceptionKind::InvalidCommitteeApproval,
            "Committee account may only propose transactions",
        ));
    }

    for auth in &other {
        if !state.check_authority(Some(auth), 0) {
            return Err(tx_exception(
                ProtocolExceptionKind::TxMissingOtherAuth,
                "Missing Authority",
            ));
        }
    }

    for id in required_owner.iter() {
        if !owner_approvals.contains(id) {
            let owner = (get_owner)(*id);
            if !state.check_authority(owner.as_ref(), 0) {
                return Err(tx_exception(
                    ProtocolExceptionKind::TxMissingOwnerAuth,
                    format!("Missing Owner Authority {id}"),
                ));
            }
        }
    }

    for id in required_active.iter() {
        let active_ok = state.check_authority_account(*id);
        let owner_ok = if !active_ok {
            let owner = (get_owner)(*id);
            state.check_authority(owner.as_ref(), 0)
        } else {
            false
        };
        if !active_ok && !owner_ok {
            return Err(tx_exception(
                ProtocolExceptionKind::TxMissingActiveAuth,
                format!("Missing Active Authority {id}"),
            ));
        }
    }

    if state.remove_unused_signatures() {
        return Err(tx_exception(
            ProtocolExceptionKind::TxIrrelevantSig,
            "Unnecessary signature(s) detected",
        ));
    }
    Ok(())
}

/// `get_required_signatures(...)`: which available keys some authority still
/// needs, given the keys that already signed.
#[allow(clippy::too_many_arguments)]
pub fn get_required_signatures(
    ops: &[Operation],
    available_keys: &FlatSet<PublicKey>,
    signature_keys: &FlatSet<PublicKey>,
    get_active: &dyn Fn(AccountId) -> Option<Authority>,
    get_owner: &dyn Fn(AccountId) -> Option<Authority>,
    allow_non_immediate_owner: bool,
    ignore_custom_operation_required_authorities: bool,
    max_recursion: u32,
) -> std::collections::BTreeSet<PublicKey> {
    let mut required_active = FlatSet::new();
    let mut required_owner = FlatSet::new();
    let mut other = Vec::new();
    for op in ops {
        operation_get_required_authorities(
            op,
            &mut required_active,
            &mut required_owner,
            &mut other,
            ignore_custom_operation_required_authorities,
        );
    }
    for account in required_owner.iter() {
        required_active.remove(account);
    }

    let mut state = SignState::new(
        signature_keys,
        get_active,
        get_owner,
        allow_non_immediate_owner,
        max_recursion,
        available_keys,
    );
    for auth in &other {
        state.check_authority(Some(auth), 0);
    }
    for owner in required_owner.iter() {
        let authority = (get_owner)(*owner);
        state.check_authority(authority.as_ref(), 0);
    }
    for active in required_active.iter() {
        if !state.check_authority_account(*active) {
            let owner = (get_owner)(*active);
            state.check_authority(owner.as_ref(), 0);
        }
    }

    state.remove_unused_signatures();

    let mut result = std::collections::BTreeSet::new();
    for (key, _) in state.provided_signatures.iter() {
        if available_keys.contains(key) && !signature_keys.contains(key) {
            result.insert(*key);
        }
    }
    result
}

/// `minimize_required_signatures(...)`: drop keys from the required set while
/// the remaining ones still authorize the operations.
#[allow(clippy::too_many_arguments)]
pub fn minimize_required_signatures(
    ops: &[Operation],
    available_keys: &FlatSet<PublicKey>,
    signature_keys: &FlatSet<PublicKey>,
    get_active: &dyn Fn(AccountId) -> Option<Authority>,
    get_owner: &dyn Fn(AccountId) -> Option<Authority>,
    get_custom: &dyn Fn(AccountId, &Operation) -> Vec<Authority>,
    allow_non_immediate_owner: bool,
    ignore_custom_operation_required_auths: bool,
    max_recursion: u32,
) -> Result<std::collections::BTreeSet<PublicKey>, Exception> {
    let required = get_required_signatures(
        ops,
        available_keys,
        signature_keys,
        get_active,
        get_owner,
        allow_non_immediate_owner,
        ignore_custom_operation_required_auths,
        max_recursion,
    );
    let mut result: FlatSet<PublicKey> = required.iter().copied().collect();

    for key in required {
        result.remove(&key);
        let outcome = verify_authority(
            ops,
            &result,
            get_active,
            get_owner,
            get_custom,
            allow_non_immediate_owner,
            ignore_custom_operation_required_auths,
            max_recursion,
            false,
            &FlatSet::new(),
            &FlatSet::new(),
        );
        match outcome {
            Ok(()) => continue, // the key stays erased
            Err(error)
                if matches!(
                    ProtocolExceptionKind::from_code(error.code()),
                    Some(ProtocolExceptionKind::TxMissingOwnerAuth)
                        | Some(ProtocolExceptionKind::TxMissingActiveAuth)
                        | Some(ProtocolExceptionKind::TxMissingOtherAuth)
                ) =>
            {
                result.insert(key);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(result.iter().copied().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::base::Asset;
    use fc_io::raw::{pack, unpack};
    use crate::ops::transfer::TransferOperation;
    use crate::types::config::MAX_SIG_CHECK_DEPTH;

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn key(byte: u8) -> PublicKey {
        let mut data = [0u8; 33];
        data[0] = 0x02;
        data[32] = byte;
        PublicKey::new(data)
    }

    fn authority(keys: &[PublicKey], threshold: u32) -> Authority {
        let mut auth = Authority::with_threshold(threshold);
        for k in keys {
            auth.add_key_authority(*k, 1);
        }
        auth
    }

    fn transfer(from: AccountId) -> Operation {
        Operation::Transfer(TransferOperation {
            from,
            to: account(2),
            amount: Asset::new(1, crate::types::ids::AssetId::default()),
            ..TransferOperation::default()
        })
    }

    fn keyset(keys: &[PublicKey]) -> FlatSet<PublicKey> {
        keys.iter().copied().collect()
    }

    #[test]
    fn digest_and_sig_digest_are_sha256_of_the_packed_bytes() {
        let tx = Transaction {
            ref_block_num: 1,
            ref_block_prefix: 2,
            expiration: TimePointSec::new(3),
            operations: vec![transfer(account(1))],
            extensions: Extensions::new(),
        };
        let packed = pack(&tx).unwrap();
        assert_eq!(tx.digest().unwrap(), Sha256::hash(&packed));

        let chain = ChainIdType::hash(b"chain");
        let mut both = pack(&chain).unwrap();
        both.extend_from_slice(&packed);
        assert_eq!(tx.sig_digest(&chain).unwrap(), Sha256::hash(&both));

        // The id is the first 20 bytes of the digest.
        let digest = tx.digest().unwrap();
        assert_eq!(tx.id().unwrap().as_bytes()[..], digest.as_bytes()[..20]);
    }

    #[test]
    fn reference_block_words_match_the_cpp_endianness() {
        let mut bytes = [0u8; 20];
        bytes[0..4].copy_from_slice(&0x0001_0002u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 2, 3, 4]);
        let id = BlockIdType::from_bytes(bytes);
        let mut tx = Transaction::default();
        tx.set_reference_block(&id);
        // endian_reverse(word0) then truncate to uint16_t.
        assert_eq!(tx.ref_block_num, 0x0100);
        assert_eq!(tx.ref_block_prefix, 0x0403_0201);
        // num_from_id is the same byte-reversed word, untruncated.
        assert_eq!(block_num(&id), 0x0200_0100);
    }

    fn block_num(id: &BlockIdType) -> u32 {
        let bytes = id.as_bytes();
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    #[test]
    fn validate_checks_the_operations() {
        let mut tx = Transaction::default();
        assert!(tx.validate().is_err());
        tx.operations
            .push(Operation::Transfer(TransferOperation::default()));
        assert!(tx.validate().is_err()); // from == to
        tx.operations = vec![transfer(account(1))];
        assert!(tx.validate().is_ok());
    }

    #[test]
    fn required_authorities_remove_owner_from_active() {
        let mut tx = Transaction::default();
        tx.operations.push(Operation::AssetUpdateIssuer(
            crate::asset::asset_ops::AssetUpdateIssuerOperation {
                issuer: account(5),
                ..Default::default()
            },
        ));
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        tx.get_required_authorities(&mut active, &mut owner, &mut other, false);
        assert!(active.is_empty()); // 5 was inserted active, then erased
        assert_eq!(owner.as_slice(), &[account(5)]);
    }

    #[test]
    fn verify_authority_accepts_a_sufficient_key() {
        let sigs = keyset(&[key(1)]);
        let get_active = |id: AccountId| {
            if id == account(1) {
                Some(authority(&[key(1)], 1))
            } else {
                None
            }
        };
        let get_owner = |_: AccountId| None;
        let get_custom = |_: AccountId, _: &Operation| Vec::new();
        assert!(
            verify_authority(
                &[transfer(account(1))],
                &sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            )
            .is_ok()
        );
    }

    #[test]
    fn verify_authority_reports_missing_and_irrelevant_signatures() {
        let get_active = |id: AccountId| {
            if id == account(1) {
                Some(authority(&[key(1)], 1))
            } else {
                None
            }
        };
        let get_owner = |_: AccountId| None;
        let get_custom = |_: AccountId, _: &Operation| Vec::new();
        let check = |sigs: &FlatSet<PublicKey>| {
            verify_authority(
                &[transfer(account(1))],
                sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            )
        };
        let missing = check(&FlatSet::new()).unwrap_err();
        assert_eq!(
            missing.code(),
            ProtocolExceptionKind::TxMissingActiveAuth.code()
        );
        let irrelevant = check(&keyset(&[key(1), key(2)])).unwrap_err();
        assert_eq!(
            irrelevant.code(),
            ProtocolExceptionKind::TxIrrelevantSig.code()
        );
    }

    #[test]
    fn verify_authority_walks_account_authorities_and_approvals() {
        // account 1's active authority is account 2, whose active is key(3).
        let get_active = |id: AccountId| match id.instance {
            1 => Some(authority_account(account(2))),
            2 => Some(authority(&[key(3)], 1)),
            _ => None,
        };
        let get_owner = |_: AccountId| None;
        let get_custom = |_: AccountId, _: &Operation| Vec::new();
        let sigs = keyset(&[key(3)]);
        assert!(
            verify_authority(
                &[transfer(account(1))],
                &sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            )
            .is_ok()
        );

        // A key on account 2's owner authority is not accepted when
        // non-immediate owner authority is disallowed.
        let get_owner = |id: AccountId| {
            if id == account(2) {
                Some(authority(&[key(4)], 1))
            } else {
                None
            }
        };
        let sigs = keyset(&[key(4)]);
        assert!(
            verify_authority(
                &[transfer(account(1))],
                &sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            )
            .is_err()
        );

        // An active approval skips the authority check for that account.
        let mut approvals = FlatSet::new();
        approvals.insert(account(2));
        assert!(
            verify_authority(
                &[transfer(account(1))],
                &FlatSet::new(),
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &approvals,
                &FlatSet::new(),
            )
            .is_ok()
        );
    }

    fn authority_account(id: AccountId) -> Authority {
        let mut auth = Authority::with_threshold(1);
        auth.add_account_authority(id, 1);
        auth
    }

    #[test]
    fn verify_authority_uses_custom_authorities() {
        let get_active = |_: AccountId| None;
        let get_owner = |_: AccountId| None;
        let get_custom = |id: AccountId, _: &Operation| {
            if id == account(1) {
                vec![authority(&[key(9)], 1)]
            } else {
                Vec::new()
            }
        };
        let sigs = keyset(&[key(9)]);
        assert!(
            verify_authority(
                &[transfer(account(1))],
                &sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            )
            .is_ok()
        );
    }

    #[test]
    fn verify_authority_rejects_committee_approval() {
        let get_active = |_: AccountId| Some(authority(&[key(1)], 1));
        let get_owner = |_: AccountId| None;
        let get_custom = |_: AccountId, _: &Operation| Vec::new();
        let sigs = keyset(&[key(1)]);
        let err = verify_authority(
            &[transfer(COMMITTEE_ACCOUNT)],
            &sigs,
            &get_active,
            &get_owner,
            &get_custom,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
            false,
            &FlatSet::new(),
            &FlatSet::new(),
        )
        .unwrap_err();
        assert_eq!(
            err.code(),
            ProtocolExceptionKind::InvalidCommitteeApproval.code()
        );
        // With allow_committee the same authority is enough.
        assert!(
            verify_authority(
                &[transfer(COMMITTEE_ACCOUNT)],
                &sigs,
                &get_active,
                &get_owner,
                &get_custom,
                false,
                false,
                MAX_SIG_CHECK_DEPTH,
                true,
                &FlatSet::new(),
                &FlatSet::new(),
            )
            .is_ok()
        );
    }

    #[test]
    fn get_required_signatures_picks_available_keys() {
        let get_active = |id: AccountId| {
            if id == account(1) {
                Some(authority(&[key(1)], 1))
            } else {
                None
            }
        };
        let get_owner = |_: AccountId| None;
        let available = keyset(&[key(1), key(2)]);
        let none = FlatSet::new();
        let result = get_required_signatures(
            &[transfer(account(1))],
            &available,
            &none,
            &get_active,
            &get_owner,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
        );
        assert_eq!(result.len(), 1);
        assert!(result.contains(&key(1)));

        // A key that already signed is not requested again.
        let signed = keyset(&[key(1)]);
        let result = get_required_signatures(
            &[transfer(account(1))],
            &available,
            &signed,
            &get_active,
            &get_owner,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
        );
        assert!(result.is_empty());

        // Without the needed key in the available set nothing is requested.
        let result = get_required_signatures(
            &[transfer(account(1))],
            &keyset(&[key(2)]),
            &none,
            &get_active,
            &get_owner,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
        );
        assert!(result.is_empty());
    }

    #[test]
    fn minimize_required_signatures_keeps_a_sufficient_set() {
        let get_active = |id: AccountId| {
            if id == account(1) {
                Some(authority(&[key(1), key(2)], 2))
            } else {
                None
            }
        };
        let get_owner = |_: AccountId| None;
        let get_custom = |_: AccountId, _: &Operation| Vec::new();
        let available = keyset(&[key(1), key(2)]);
        let result = minimize_required_signatures(
            &[transfer(account(1))],
            &available,
            &FlatSet::new(),
            &get_active,
            &get_owner,
            &get_custom,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
        )
        .unwrap();
        // Both keys are needed for a threshold of two.
        assert_eq!(result.len(), 2);

        // A threshold of one keeps a single key.
        let get_active = |id: AccountId| {
            if id == account(1) {
                Some(authority(&[key(1), key(2)], 1))
            } else {
                None
            }
        };
        let result = minimize_required_signatures(
            &[transfer(account(1))],
            &available,
            &FlatSet::new(),
            &get_active,
            &get_owner,
            &get_custom,
            false,
            false,
            MAX_SIG_CHECK_DEPTH,
        )
        .unwrap();
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn signs_and_recovers_the_signer() {
        let key = PrivateKey([0x11; 32]);
        let chain_id = ChainIdType::default();
        let mut signed = SignedTransaction::new(Transaction::default(), Vec::new());
        let signature = signed.sign(&key, &chain_id).unwrap();
        assert_eq!(signed.signatures, vec![signature]);
        let keys = signed.get_signature_keys(&chain_id).unwrap();
        assert_eq!(keys.len(), 1);
        assert!(keys.contains(&key.public_key().unwrap()));
    }

    #[test]
    fn a_wrong_chain_id_does_not_recover_the_signer() {
        let key = PrivateKey([0x22; 32]);
        let mut signed = SignedTransaction::new(Transaction::default(), Vec::new());
        signed.sign(&key, &ChainIdType::default()).unwrap();
        let fresh = SignedTransaction::new(signed.transaction.clone(), signed.signatures.clone());
        let wrong_chain = ChainIdType::from_bytes([9u8; 32]);
        match fresh.get_signature_keys(&wrong_chain) {
            Ok(keys) => assert!(!keys.contains(&key.public_key().unwrap())),
            Err(_) => {}
        }
    }

    #[test]
    fn signature_keys_are_recomputed_after_new_signatures() {
        let chain = ChainIdType::default();
        let first = PrivateKey([0x44; 32]);
        let second = PrivateKey([0x55; 32]);
        let mut signed = SignedTransaction::new(Transaction::default(), Vec::new());
        signed.sign(&first, &chain).unwrap();
        assert_eq!(signed.get_signature_keys(&chain).unwrap().len(), 1);
        signed.sign(&second, &chain).unwrap();
        let keys = signed.get_signature_keys(&chain).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&first.public_key().unwrap()));
        assert!(keys.contains(&second.public_key().unwrap()));
    }

    #[test]
    fn duplicate_signatures_are_rejected() {
        let key = PrivateKey([0x33; 32]);
        let chain_id = ChainIdType::default();
        let mut signed = SignedTransaction::new(Transaction::default(), Vec::new());
        signed.sign(&key, &chain_id).unwrap();
        signed.sign(&key, &chain_id).unwrap();
        let error = signed.get_signature_keys(&chain_id).unwrap_err();
        assert!(error.to_string().contains("tx_duplicate_sig"));
    }

    #[test]
    fn an_invalid_secret_cannot_sign() {
        let key = PrivateKey([0u8; 32]);
        let mut signed = SignedTransaction::new(Transaction::default(), Vec::new());
        assert!(signed.sign(&key, &ChainIdType::default()).is_err());
        assert!(key.public_key().is_none());
    }

    #[test]
    fn signed_transaction_wire_and_variant() {
        let transaction = Transaction {
            ref_block_num: 7,
            ref_block_prefix: 9,
            expiration: TimePointSec::new(11),
            operations: vec![transfer(account(1))],
            extensions: Extensions::new(),
        };
        let mut signature_bytes = [0u8; 65];
        signature_bytes[0] = 0x1f;
        let signed = SignedTransaction::new(transaction, vec![SignatureType::new(signature_bytes)]);
        let bytes = pack(&signed).unwrap();
        assert_eq!(unpack::<SignedTransaction>(&bytes).unwrap(), signed);

        let variant = signed.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 6); // five transaction fields + signatures
        assert_eq!(
            SignedTransaction::from_variant(&variant, 20).unwrap(),
            signed
        );

        // Truncating the signatures fails.
        assert!(unpack::<SignedTransaction>(&bytes[..bytes.len() - 10]).is_err());
        // Signing is the secp256k1 boundary.
        let mut to_sign = signed.clone();
        assert!(
            to_sign
                .sign(&PrivateKey::default(), &ChainIdType::default())
                .is_err()
        );
        assert!(to_sign.get_signature_keys(&ChainIdType::default()).is_err());
    }

    #[test]
    fn processable_transaction_caches_and_merkle_digest() {
        let transaction = Transaction {
            operations: vec![transfer(account(1))],
            ..Transaction::default()
        };
        let signed = SignedTransaction::new(transaction, Vec::new());
        let processed = ProcessedTransaction::new(signed);
        assert_eq!(
            processed.precomputable.id().unwrap(),
            processed.precomputable.id().unwrap()
        );
        assert!(processed.precomputable.validate().is_ok());
        assert_eq!(
            processed.precomputable.get_packed_size().unwrap(),
            pack(&processed.precomputable).unwrap().len() as u64
        );

        let packed = pack(&processed).unwrap();
        assert_eq!(processed.merkle_digest().unwrap(), Sha256::hash(&packed));
        let variant = processed.to_variant(20).unwrap();
        assert_eq!(
            ProcessedTransaction::from_variant(&variant, 20).unwrap(),
            processed
        );
    }
}
