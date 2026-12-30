//! Confidential transfer payloads, ported from
//! `libraries/protocol/include/graphene/protocol/confidential.hpp` and
//! `libraries/protocol/confidential.cpp`.
//!
//! The payload types and their `validate()` methods are fully ported,
//! including the Pedersen commitment arithmetic (`fc::ecc::blind`,
//! `verify_sum`) and the range-proof bounds check (`range_get_info`) through
//! `platform-crypto`'s `pedersen` and `rangeproof` modules.
//!
//! `commitment_type` and `range_proof_type` are the secp256k1-zkp shapes from
//! `fc/crypto/elliptic.hpp`: a 33-byte array and a `vector<char>`.

use std::fmt;
use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::MutableVariantObject;
use fc_crypto::hex;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use platform_crypto::{pedersen, rangeproof};
use crate::types::config::{BLOCKCHAIN_PRECISION, MAX_SHARE_SUPPLY, TEMP_ACCOUNT};
use crate::types::ids::AccountId;

use crate::auth::authority::Authority;
use crate::auth::compat::{
    assert_with, pack_char_vector, unpack_char_vector, Asset, Hash256, PublicKey, ShareType,
};

/// The size of a Pedersen commitment: a compressed point.
pub const COMMITMENT_SIZE: usize = 33;

/// `fc::ecc::commitment_type`: a 33-byte commitment.
///
/// JSON shows it as hex, like `std::array<unsigned char, N>` in fc.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Commitment(pub [u8; COMMITMENT_SIZE]);

impl Default for Commitment {
    fn default() -> Self {
        Commitment([0; COMMITMENT_SIZE])
    }
}

impl Commitment {
    pub fn new(bytes: [u8; COMMITMENT_SIZE]) -> Self {
        Commitment(bytes)
    }

    pub fn data(&self) -> &[u8; COMMITMENT_SIZE] {
        &self.0
    }
}

impl fmt::Debug for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Commitment({})", hex::to_hex(&self.0))
    }
}

impl Pack for Commitment {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.0.pack(stream, depth)
    }
}

impl Unpack for Commitment {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(Commitment(<[u8; COMMITMENT_SIZE]>::unpack(stream, depth)?))
    }
}

impl ToVariant for Commitment {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(hex::to_hex(&self.0)))
    }
}

impl FromVariant for Commitment {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let mut bytes = [0u8; COMMITMENT_SIZE];
        let text = value.as_string()?;
        if !text.is_empty() {
            hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| VariantError::BadCast {
                from: VariantType::String,
                to: "commitment_type",
            })?;
        }
        Ok(Commitment(bytes))
    }
}

/// `graphene::protocol::blind_memo`: the encrypted contents of a blind output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlindMemo {
    pub from: AccountId,
    pub amount: ShareType,
    pub message: String,
    /// The first 4 bytes of the shared secret, to check decryption.
    pub check: u32,
}

impl Pack for BlindMemo {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.from.pack(stream, child)?;
        self.amount.pack(stream, child)?;
        self.message.pack(stream, child)?;
        self.check.pack(stream, child)
    }
}

impl Unpack for BlindMemo {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlindMemo {
            from: Unpack::unpack(stream, child)?,
            amount: Unpack::unpack(stream, child)?,
            message: Unpack::unpack(stream, child)?,
            check: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlindMemo {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("from", self.from.to_variant(child)?)
            .set("amount", self.amount.to_variant(child)?)
            .set("message", self.message.to_variant(child)?)
            .set("check", self.check.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for BlindMemo {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut memo = BlindMemo::default();
        if let Some(from) = object.get("from") {
            memo.from = AccountId::from_variant(from, child)?;
        }
        if let Some(amount) = object.get("amount") {
            memo.amount = ShareType::from_variant(amount, child)?;
        }
        if let Some(message) = object.get("message") {
            memo.message = String::from_variant(message, child)?;
        }
        if let Some(check) = object.get("check") {
            memo.check = u32::from_variant(check, child)?;
        }
        Ok(memo)
    }
}

/// `graphene::protocol::blind_input`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlindInput {
    pub commitment: Commitment,
    /// Must match the owner of the blinded balance.
    pub owner: Authority,
}

impl Pack for BlindInput {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.commitment.pack(stream, child)?;
        self.owner.pack(stream, child)
    }
}

impl Unpack for BlindInput {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlindInput {
            commitment: Unpack::unpack(stream, child)?,
            owner: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlindInput {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("commitment", self.commitment.to_variant(child)?)
            .set("owner", self.owner.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for BlindInput {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut input = BlindInput::default();
        if let Some(commitment) = object.get("commitment") {
            input.commitment = Commitment::from_variant(commitment, child)?;
        }
        if let Some(owner) = object.get("owner") {
            input.owner = Authority::from_variant(owner, child)?;
        }
        Ok(input)
    }
}

/// `stealth_confirmation::memo_data`: the encrypted payment details.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StealthConfirmationMemoData {
    pub from: Option<PublicKey>,
    pub amount: Asset,
    pub blinding_factor: Hash256,
    pub commitment: Commitment,
    pub check: u32,
}

impl Pack for StealthConfirmationMemoData {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.from.pack(stream, child)?;
        self.amount.pack(stream, child)?;
        self.blinding_factor.pack(stream, child)?;
        self.commitment.pack(stream, child)?;
        self.check.pack(stream, child)
    }
}

impl Unpack for StealthConfirmationMemoData {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(StealthConfirmationMemoData {
            from: Unpack::unpack(stream, child)?,
            amount: Unpack::unpack(stream, child)?,
            blinding_factor: Unpack::unpack(stream, child)?,
            commitment: Unpack::unpack(stream, child)?,
            check: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for StealthConfirmationMemoData {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        // fc omits an invalid optional.
        if let Some(from) = &self.from {
            object.set("from", from.to_variant(child)?);
        }
        object
            .set("amount", self.amount.to_variant(child)?)
            .set("blinding_factor", self.blinding_factor.to_variant(child)?)
            .set("commitment", self.commitment.to_variant(child)?)
            .set("check", self.check.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for StealthConfirmationMemoData {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut memo = StealthConfirmationMemoData::default();
        if let Some(from) = object.get("from") {
            memo.from = Some(PublicKey::from_variant(from, child)?);
        }
        if let Some(amount) = object.get("amount") {
            memo.amount = Asset::from_variant(amount, child)?;
        }
        if let Some(blinding_factor) = object.get("blinding_factor") {
            memo.blinding_factor = Hash256::from_variant(blinding_factor, child)?;
        }
        if let Some(commitment) = object.get("commitment") {
            memo.commitment = Commitment::from_variant(commitment, child)?;
        }
        if let Some(check) = object.get("check") {
            memo.check = u32::from_variant(check, child)?;
        }
        Ok(memo)
    }
}

/// `graphene::protocol::stealth_confirmation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StealthConfirmation {
    pub one_time_key: PublicKey,
    pub to: Option<PublicKey>,
    pub encrypted_memo: Vec<u8>,
}

impl StealthConfirmation {
    pub fn new() -> Self {
        StealthConfirmation::default()
    }

    /// `operator string() const`: pack and encode as base58.
    pub fn to_base58(&self) -> Result<String, PackError> {
        Ok(fc_crypto::base58::to_base58(&fc_io::raw::pack(self)?))
    }

    /// `stealth_confirmation(const std::string& base58)`.
    pub fn from_base58(text: &str) -> Result<Self, ConfidentialError> {
        let binary = fc_crypto::base58::from_base58(text)
            .map_err(|error| ConfidentialError::Base58(error.to_string()))?;
        fc_io::raw::unpack(&binary).map_err(ConfidentialError::Pack)
    }
}

impl fmt::Display for StealthConfirmation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.to_base58() {
            Ok(text) => f.write_str(&text),
            Err(_) => f.write_str("<unencodable stealth confirmation>"),
        }
    }
}

impl Pack for StealthConfirmation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.one_time_key.pack(stream, child)?;
        self.to.pack(stream, child)?;
        pack_char_vector(&self.encrypted_memo, stream, child)
    }
}

impl Unpack for StealthConfirmation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(StealthConfirmation {
            one_time_key: Unpack::unpack(stream, child)?,
            to: Unpack::unpack(stream, child)?,
            encrypted_memo: unpack_char_vector(stream, child)?,
        })
    }
}

impl ToVariant for StealthConfirmation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("one_time_key", self.one_time_key.to_variant(child)?);
        if let Some(to) = &self.to {
            object.set("to", to.to_variant(child)?);
        }
        object.set(
            "encrypted_memo",
            Variant::String(hex::to_hex(&self.encrypted_memo)),
        );
        Ok(object.as_variant())
    }
}

impl FromVariant for StealthConfirmation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut confirmation = StealthConfirmation::default();
        if let Some(one_time_key) = object.get("one_time_key") {
            confirmation.one_time_key = PublicKey::from_variant(one_time_key, child)?;
        }
        if let Some(to) = object.get("to") {
            confirmation.to = Some(PublicKey::from_variant(to, child)?);
        }
        if let Some(memo) = object.get("encrypted_memo") {
            let text = memo.as_string()?;
            let mut bytes = vec![0u8; text.len() / 2];
            if !bytes.is_empty() {
                hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| {
                    VariantError::BadCast {
                        from: VariantType::String,
                        to: "vector<char>",
                    }
                })?;
            }
            confirmation.encrypted_memo = bytes;
        }
        Ok(confirmation)
    }
}

/// `graphene::protocol::blind_output`: a new blind commitment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlindOutput {
    pub commitment: Commitment,
    /// Only required when there is more than one output.
    pub range_proof: Vec<u8>,
    pub owner: Authority,
    pub stealth_memo: Option<StealthConfirmation>,
}

impl Pack for BlindOutput {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.commitment.pack(stream, child)?;
        pack_char_vector(&self.range_proof, stream, child)?;
        self.owner.pack(stream, child)?;
        self.stealth_memo.pack(stream, child)
    }
}

impl Unpack for BlindOutput {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlindOutput {
            commitment: Unpack::unpack(stream, child)?,
            range_proof: unpack_char_vector(stream, child)?,
            owner: Unpack::unpack(stream, child)?,
            stealth_memo: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlindOutput {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("commitment", self.commitment.to_variant(child)?)
            .set(
                "range_proof",
                Variant::String(hex::to_hex(&self.range_proof)),
            )
            .set("owner", self.owner.to_variant(child)?);
        if let Some(memo) = &self.stealth_memo {
            object.set("stealth_memo", memo.to_variant(child)?);
        }
        Ok(object.as_variant())
    }
}

impl FromVariant for BlindOutput {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut output = BlindOutput::default();
        if let Some(commitment) = object.get("commitment") {
            output.commitment = Commitment::from_variant(commitment, child)?;
        }
        if let Some(proof) = object.get("range_proof") {
            let text = proof.as_string()?;
            let mut bytes = vec![0u8; text.len() / 2];
            if !bytes.is_empty() {
                hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| {
                    VariantError::BadCast {
                        from: VariantType::String,
                        to: "vector<char>",
                    }
                })?;
            }
            output.range_proof = bytes;
        }
        if let Some(owner) = object.get("owner") {
            output.owner = Authority::from_variant(owner, child)?;
        }
        if let Some(memo) = object.get("stealth_memo") {
            output.stealth_memo = Some(StealthConfirmation::from_variant(memo, child)?);
        }
        Ok(output)
    }
}

/// Why a confidential payload could not be built.
#[derive(Debug)]
pub enum ConfidentialError {
    Base58(String),
    Pack(PackError),
}

impl fmt::Display for ConfidentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfidentialError::Base58(message) => write!(f, "invalid base58: {message}"),
            ConfidentialError::Pack(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ConfidentialError {}

/// `transfer_to_blind_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferToBlindFeeParams {
    pub fee: u64,
    pub price_per_output: u32,
}

impl Default for TransferToBlindFeeParams {
    fn default() -> Self {
        TransferToBlindFeeParams {
            fee: 5 * BLOCKCHAIN_PRECISION,
            price_per_output: (5 * BLOCKCHAIN_PRECISION) as u32,
        }
    }
}

impl Pack for TransferToBlindFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.price_per_output.pack(stream, child)
    }
}

impl Unpack for TransferToBlindFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TransferToBlindFeeParams {
            fee: Unpack::unpack(stream, child)?,
            price_per_output: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for TransferToBlindFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("price_per_output", self.price_per_output.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for TransferToBlindFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = TransferToBlindFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = u64::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_output") {
            params.price_per_output = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `transfer_from_blind_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferFromBlindFeeParams {
    pub fee: u64,
}

impl Default for TransferFromBlindFeeParams {
    fn default() -> Self {
        TransferFromBlindFeeParams {
            fee: 5 * BLOCKCHAIN_PRECISION,
        }
    }
}

impl Pack for TransferFromBlindFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.fee.pack(stream, depth)
    }
}

impl Unpack for TransferFromBlindFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(TransferFromBlindFeeParams {
            fee: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for TransferFromBlindFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object.set("fee", self.fee.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for TransferFromBlindFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut params = TransferFromBlindFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = u64::from_variant(fee, max_depth - 1)?;
        }
        Ok(params)
    }
}

/// `blind_transfer_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlindTransferFeeParams {
    pub fee: u64,
    pub price_per_output: u32,
}

impl Default for BlindTransferFeeParams {
    fn default() -> Self {
        BlindTransferFeeParams {
            fee: 5 * BLOCKCHAIN_PRECISION,
            price_per_output: (5 * BLOCKCHAIN_PRECISION) as u32,
        }
    }
}

impl Pack for BlindTransferFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.price_per_output.pack(stream, child)
    }
}

impl Unpack for BlindTransferFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlindTransferFeeParams {
            fee: Unpack::unpack(stream, child)?,
            price_per_output: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlindTransferFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("price_per_output", self.price_per_output.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for BlindTransferFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = BlindTransferFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = u64::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_output") {
            params.price_per_output = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `fc::ecc::blind(blind, value)` as an `FC_ASSERT`ing helper.
fn blind_commitment(blind: &Hash256, value: ShareType) -> Result<[u8; COMMITMENT_SIZE], Exception> {
    assert_with(value >= 0, "commitment value can not be negative")?;
    pedersen::commit(blind.data(), value as u64).ok_or_else(|| {
        Exception::with_message(ExceptionKind::Assert, "unable to compute blind commitment")
    })
}

/// `FC_ASSERT( fc::ecc::verify_sum(...) )`.
fn verify_sum(
    commits: &[Commitment],
    neg_commits: &[Commitment],
    excess: i64,
) -> Result<(), Exception> {
    let commits: Vec<[u8; COMMITMENT_SIZE]> = commits.iter().map(|c| c.0).collect();
    let neg_commits: Vec<[u8; COMMITMENT_SIZE]> = neg_commits.iter().map(|c| c.0).collect();
    if !pedersen::verify_sum(&commits, &neg_commits, excess) {
        return Err(Exception::with_message(
            ExceptionKind::Assert,
            "commitment sum does not balance",
        ));
    }
    Ok(())
}

/// The range check that both blind-output operations do when there is more
/// than one output: every proof must describe a range no larger than the
/// maximum share supply.
fn check_output_range_proofs(outputs: &[BlindOutput]) -> Result<(), Exception> {
    if outputs.len() > 1 {
        for output in outputs {
            let info = rangeproof::get_info(&output.range_proof).ok_or_else(|| {
                Exception::with_message(ExceptionKind::Assert, "unable to parse range proof")
            })?;
            if info.max_value > MAX_SHARE_SUPPLY as u64 {
                return Err(Exception::with_message(
                    ExceptionKind::Assert,
                    "range proof max value exceeds maximum share supply",
                ));
            }
        }
    }
    Ok(())
}

/// The `fee + outputs * price_per_output` arithmetic shared by two operations.
fn output_fee(fee: u64, outputs: usize, price_per_output: u32) -> Result<ShareType, Exception> {
    let total = (outputs as u128)
        .checked_mul(price_per_output as u128)
        .and_then(|extra| extra.checked_add(fee as u128))
        .ok_or_else(|| Exception::from_kind(ExceptionKind::Overflow))?;
    if total > i64::MAX as u128 {
        return Err(Exception::from_kind(ExceptionKind::Overflow));
    }
    Ok(total as i64)
}

/// `transfer_to_blind_operation`: convert a public balance to blind outputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferToBlindOperation {
    pub fee: Asset,
    pub amount: Asset,
    pub from: AccountId,
    pub blinding_factor: Hash256,
    pub outputs: Vec<BlindOutput>,
}

impl TransferToBlindOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.from
    }

    /// `validate()`.
    ///
    /// Computes the public commitment `blind(blinding_factor, amount)`,
    /// verifies that it and the outputs sum to zero, then range-checks each
    /// output proof with the native `platform-crypto` implementations.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")?;
        assert_with(self.amount.amount > 0, "amount must be positive")?;

        let mut previous: Option<Commitment> = None;
        for output in &self.outputs {
            // Requiring sorted outputs prevents duplicates and stops an
            // implementation from leaking information through their order.
            if let Some(previous) = previous {
                assert_with(
                    previous < output.commitment,
                    "all outputs must be sorted by commitment id",
                )?;
            }
            previous = Some(output.commitment);
            assert_with(
                !output.owner.is_impossible(),
                "output owner authority is impossible",
            )?;
        }
        assert_with(!self.outputs.is_empty(), "there must be at least one output")?;

        // `public_c = fc::ecc::blind(blinding_factor, net_public)`, then
        // `verify_sum({public_c}, out, 0)`.
        let public_commitment = blind_commitment(&self.blinding_factor, self.amount.amount)?;
        let commits = [Commitment(public_commitment)];
        let neg_commits: Vec<Commitment> =
            self.outputs.iter().map(|output| output.commitment).collect();
        verify_sum(&commits, &neg_commits, 0)?;

        check_output_range_proofs(&self.outputs)?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &TransferToBlindFeeParams) -> Result<ShareType, Exception> {
        output_fee(params.fee, self.outputs.len(), params.price_per_output)
    }
}

impl Pack for TransferToBlindOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.amount.pack(stream, child)?;
        self.from.pack(stream, child)?;
        self.blinding_factor.pack(stream, child)?;
        self.outputs.pack(stream, child)
    }
}

impl Unpack for TransferToBlindOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TransferToBlindOperation {
            fee: Unpack::unpack(stream, child)?,
            amount: Unpack::unpack(stream, child)?,
            from: Unpack::unpack(stream, child)?,
            blinding_factor: Unpack::unpack(stream, child)?,
            outputs: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for TransferToBlindOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("amount", self.amount.to_variant(child)?)
            .set("from", self.from.to_variant(child)?)
            .set("blinding_factor", self.blinding_factor.to_variant(child)?)
            .set("outputs", self.outputs.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for TransferToBlindOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = TransferToBlindOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(amount) = object.get("amount") {
            operation.amount = Asset::from_variant(amount, child)?;
        }
        if let Some(from) = object.get("from") {
            operation.from = AccountId::from_variant(from, child)?;
        }
        if let Some(factor) = object.get("blinding_factor") {
            operation.blinding_factor = Hash256::from_variant(factor, child)?;
        }
        if let Some(outputs) = object.get("outputs") {
            operation.outputs = Vec::from_variant(outputs, child)?;
        }
        Ok(operation)
    }
}

/// `transfer_from_blind_operation`: convert blind inputs to a public balance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferFromBlindOperation {
    pub fee: Asset,
    pub amount: Asset,
    pub to: AccountId,
    pub blinding_factor: Hash256,
    pub inputs: Vec<BlindInput>,
}

impl TransferFromBlindOperation {
    pub fn fee_payer(&self) -> AccountId {
        TEMP_ACCOUNT
    }

    /// `validate()`.
    ///
    /// Verifies that the inputs and the blinded public amount sum to zero.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.amount.amount > 0, "amount must be positive")?;
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")?;
        assert_with(!self.inputs.is_empty(), "there must be at least one input")?;
        assert_with(
            self.amount.asset_id == self.fee.asset_id,
            "amount and fee asset ids differ",
        )?;

        let mut previous: Option<Commitment> = None;
        for input in &self.inputs {
            if let Some(previous) = previous {
                assert_with(
                    previous < input.commitment,
                    "all inputs must be sorted by commitment id",
                )?;
            }
            previous = Some(input.commitment);
        }
        // `out = { fc::ecc::blind(blinding_factor, fee.amount + amount.amount) }`
        // and `verify_sum(inputs, out, 0)`.
        let net_public = self.fee.amount.checked_add(self.amount.amount).ok_or_else(|| {
            Exception::from_kind(ExceptionKind::Overflow)
        })?;
        let public_commitment = blind_commitment(&self.blinding_factor, net_public)?;
        let commits: Vec<Commitment> =
            self.inputs.iter().map(|input| input.commitment).collect();
        verify_sum(&commits, &[Commitment(public_commitment)], 0)?;
        Ok(())
    }

    /// `get_required_authorities()`: one authority per input owner.
    pub fn get_required_authorities(&self, authorities: &mut Vec<Authority>) {
        for input in &self.inputs {
            authorities.push(input.owner.clone());
        }
    }
}

impl Pack for TransferFromBlindOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.amount.pack(stream, child)?;
        self.to.pack(stream, child)?;
        self.blinding_factor.pack(stream, child)?;
        self.inputs.pack(stream, child)
    }
}

impl Unpack for TransferFromBlindOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TransferFromBlindOperation {
            fee: Unpack::unpack(stream, child)?,
            amount: Unpack::unpack(stream, child)?,
            to: Unpack::unpack(stream, child)?,
            blinding_factor: Unpack::unpack(stream, child)?,
            inputs: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for TransferFromBlindOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("amount", self.amount.to_variant(child)?)
            .set("to", self.to.to_variant(child)?)
            .set("blinding_factor", self.blinding_factor.to_variant(child)?)
            .set("inputs", self.inputs.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for TransferFromBlindOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = TransferFromBlindOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(amount) = object.get("amount") {
            operation.amount = Asset::from_variant(amount, child)?;
        }
        if let Some(to) = object.get("to") {
            operation.to = AccountId::from_variant(to, child)?;
        }
        if let Some(factor) = object.get("blinding_factor") {
            operation.blinding_factor = Hash256::from_variant(factor, child)?;
        }
        if let Some(inputs) = object.get("inputs") {
            operation.inputs = Vec::from_variant(inputs, child)?;
        }
        Ok(operation)
    }
}

/// `blind_transfer_operation`: blind to blind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlindTransferOperation {
    pub fee: Asset,
    pub inputs: Vec<BlindInput>,
    pub outputs: Vec<BlindOutput>,
}

impl BlindTransferOperation {
    /// The fee is paid by the temp account, out of the surplus of the inputs.
    pub fn fee_payer(&self) -> AccountId {
        TEMP_ACCOUNT
    }

    /// `validate()`.
    ///
    /// Verifies the commitment sum against the fee and range-checks the
    /// outputs, matching the C++ call order.
    pub fn validate(&self) -> Result<(), Exception> {
        let mut previous: Option<Commitment> = None;
        for input in &self.inputs {
            if let Some(previous) = previous {
                assert_with(
                    previous < input.commitment,
                    "all inputs must be sorted by commitment id",
                )?;
            }
            previous = Some(input.commitment);
        }
        let mut previous: Option<Commitment> = None;
        for output in &self.outputs {
            if let Some(previous) = previous {
                assert_with(
                    previous < output.commitment,
                    "all outputs must be sorted by commitment id",
                )?;
            }
            previous = Some(output.commitment);
            assert_with(
                !output.owner.is_impossible(),
                "output owner authority is impossible",
            )?;
        }
        assert_with(!self.inputs.is_empty(), "there must be at least one input")?;
        // The C++ calls verify_sum twice, once before and once after the range
        // checks; keep both calls in the same order.
        let commits: Vec<Commitment> =
            self.inputs.iter().map(|input| input.commitment).collect();
        let neg_commits: Vec<Commitment> =
            self.outputs.iter().map(|output| output.commitment).collect();
        verify_sum(&commits, &neg_commits, self.fee.amount)?;
        check_output_range_proofs(&self.outputs)?;
        verify_sum(&commits, &neg_commits, self.fee.amount)?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &BlindTransferFeeParams) -> Result<ShareType, Exception> {
        output_fee(params.fee, self.outputs.len(), params.price_per_output)
    }

    /// `get_required_authorities()`: one authority per input owner.
    pub fn get_required_authorities(&self, authorities: &mut Vec<Authority>) {
        for input in &self.inputs {
            authorities.push(input.owner.clone());
        }
    }
}

impl Pack for BlindTransferOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.inputs.pack(stream, child)?;
        self.outputs.pack(stream, child)
    }
}

impl Unpack for BlindTransferOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlindTransferOperation {
            fee: Unpack::unpack(stream, child)?,
            inputs: Unpack::unpack(stream, child)?,
            outputs: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlindTransferOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("inputs", self.inputs.to_variant(child)?)
            .set("outputs", self.outputs.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for BlindTransferOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = BlindTransferOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(inputs) = object.get("inputs") {
            operation.inputs = Vec::from_variant(inputs, child)?;
        }
        if let Some(outputs) = object.get("outputs") {
            operation.outputs = Vec::from_variant(outputs, child)?;
        }
        Ok(operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AssetId;

    fn key(byte: u8) -> PublicKey {
        let mut data = [0u8; 33];
        data[0] = 0x02;
        data[32] = byte;
        PublicKey::new(data)
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn authority() -> Authority {
        let mut authority = Authority::with_threshold(1);
        authority.add_account_authority(account(1), 1);
        authority
    }

    fn commitment(byte: u8) -> Commitment {
        Commitment::new([byte; COMMITMENT_SIZE])
    }

    fn input(byte: u8) -> BlindInput {
        BlindInput {
            commitment: commitment(byte),
            owner: authority(),
        }
    }

    fn output(byte: u8) -> BlindOutput {
        BlindOutput {
            commitment: commitment(byte),
            range_proof: vec![1, 2, 3],
            owner: authority(),
            stealth_memo: Some(StealthConfirmation {
                one_time_key: key(1),
                to: Some(key(2)),
                encrypted_memo: vec![9, 8],
            }),
        }
    }

    /// A small valid scalar, `0x00..00<byte>`.
    fn blind_factor(byte: u8) -> Hash256 {
        let mut bytes = [0u8; 32];
        bytes[31] = byte;
        Hash256::new(bytes)
    }

    /// A commitment to `value` with `blind`.
    fn commit(blind: &Hash256, value: u64) -> [u8; COMMITMENT_SIZE] {
        pedersen::commit(blind.data(), value).expect("small blind factor and value commit")
    }

    /// A real range proof for a commitment.
    fn range_proof(commitment: &[u8; COMMITMENT_SIZE], blind: &Hash256, value: u64) -> Vec<u8> {
        let nonce = blind_factor(9);
        rangeproof::sign(0, commitment, blind.data(), nonce.data(), 0, 0, value)
            .expect("a range proof for a small value")
    }

    fn valid_input(blind: &Hash256, value: u64) -> BlindInput {
        BlindInput {
            commitment: Commitment(commit(blind, value)),
            owner: authority(),
        }
    }

    fn valid_output(blind: &Hash256, value: u64) -> BlindOutput {
        let commitment = commit(blind, value);
        BlindOutput {
            commitment: Commitment(commitment),
            range_proof: range_proof(&commitment, blind, value),
            owner: authority(),
            stealth_memo: None,
        }
    }

    #[test]
    fn commitment_wire_and_variant() {
        let value = commitment(0xab);
        assert_eq!(pack(&value).unwrap(), [0xab; 33].to_vec());
        assert_eq!(unpack::<Commitment>(&[0xab; 33]).unwrap(), value);
        let variant = value.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "ab".repeat(33));
        assert_eq!(Commitment::from_variant(&variant, 1).unwrap(), value);
    }

    #[test]
    fn stealth_confirmation_base58_round_trip() {
        let confirmation = StealthConfirmation {
            one_time_key: key(3),
            to: None,
            encrypted_memo: vec![0xde, 0xad],
        };
        let text = confirmation.to_base58().unwrap();
        assert_eq!(StealthConfirmation::from_base58(&text).unwrap(), confirmation);

        // Exact bytes: key, optional tag 0, char vector length and bytes.
        let bytes = pack(&confirmation).unwrap();
        assert_eq!(bytes.len(), 33 + 1 + 1 + 2);
        assert_eq!(&bytes[..33], &key(3).key_data);
        assert_eq!(bytes[33], 0);
        assert_eq!(&bytes[34..], &[2, 0xde, 0xad]);

        let variant = confirmation.to_variant(2).unwrap();
        assert_eq!(
            StealthConfirmation::from_variant(&variant, 2).unwrap(),
            confirmation
        );

        assert!(StealthConfirmation::from_base58("!!!").is_err());
    }

    #[test]
    fn blind_memo_round_trips() {
        let memo = BlindMemo {
            from: account(4),
            amount: 12345,
            message: String::from("hello"),
            check: 0x0102_0304,
        };
        let bytes = pack(&memo).unwrap();
        assert_eq!(unpack::<BlindMemo>(&bytes).unwrap(), memo);
        let variant = memo.to_variant(3).unwrap();
        assert_eq!(BlindMemo::from_variant(&variant, 3).unwrap(), memo);
    }

    #[test]
    fn blind_output_round_trips_with_and_without_memo() {
        let mut value = output(1);
        let bytes = pack(&value).unwrap();
        assert_eq!(unpack::<BlindOutput>(&bytes).unwrap(), value);
        let variant = value.to_variant(10).unwrap();
        assert_eq!(BlindOutput::from_variant(&variant, 10).unwrap(), value);

        value.stealth_memo = None;
        let bytes = pack(&value).unwrap();
        assert_eq!(unpack::<BlindOutput>(&bytes).unwrap(), value);
        // The optional memo is omitted from JSON when absent.
        let variant = value.to_variant(10).unwrap();
        assert!(variant.get_object().unwrap().get("stealth_memo").is_none());
        assert_eq!(BlindOutput::from_variant(&variant, 10).unwrap(), value);
    }

    #[test]
    fn transfer_to_blind_validation() {
        let b1 = blind_factor(1);
        let b2 = blind_factor(2);
        let mut outputs = vec![valid_output(&b1, 40), valid_output(&b2, 60)];
        outputs.sort_by(|a, b| a.commitment.cmp(&b.commitment));
        let sum = pedersen::blind_sum(&[*b1.data(), *b2.data()], 2).unwrap();
        let mut operation = TransferToBlindOperation {
            amount: asset(100),
            blinding_factor: Hash256::new(sum),
            outputs,
            ..TransferToBlindOperation::default()
        };
        operation.validate().unwrap();

        // A valid range proof is required once there is more than one output.
        let mut bad_proof = operation.clone();
        bad_proof.outputs[0].range_proof = vec![0, 1, 2];
        assert!(bad_proof.validate().is_err());
        // The outputs must add up to the public amount.
        let mut wrong_amount = operation.clone();
        wrong_amount.amount = asset(101);
        assert!(wrong_amount.validate().is_err());

        operation.outputs.clear();
        assert!(operation.validate().is_err()); // at least one output
        operation.outputs = vec![output(2), output(1)];
        assert!(operation.validate().is_err()); // unsorted
        operation.outputs = vec![output(1), output(1)];
        assert!(operation.validate().is_err()); // duplicate
        operation.outputs = vec![output(1)];
        operation.amount.amount = 0;
        assert!(operation.validate().is_err());
        operation.amount.amount = 1;
        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
        operation.fee.amount = 0;
        operation.outputs[0].owner.weight_threshold = 9; // impossible
        assert!(operation.validate().is_err());
    }

    #[test]
    fn transfer_from_blind_validation() {
        let b1 = blind_factor(1);
        let b2 = blind_factor(2);
        let mut inputs = vec![valid_input(&b1, 40), valid_input(&b2, 70)];
        inputs.sort_by(|a, b| a.commitment.cmp(&b.commitment));
        let sum = pedersen::blind_sum(&[*b1.data(), *b2.data()], 2).unwrap();
        let mut operation = TransferFromBlindOperation {
            fee: asset(10),
            amount: asset(100),
            blinding_factor: Hash256::new(sum),
            inputs,
            ..TransferFromBlindOperation::default()
        };
        operation.validate().unwrap();

        // The public commitment of fee + amount must match the inputs.
        let mut wrong_amount = operation.clone();
        wrong_amount.amount = asset(101);
        assert!(wrong_amount.validate().is_err());

        operation.inputs.clear();
        assert!(operation.validate().is_err());
        operation.inputs = vec![input(2), input(1)];
        assert!(operation.validate().is_err());
        operation.inputs = vec![input(1), input(1)];
        assert!(operation.validate().is_err());
        operation.inputs = vec![input(1)];
        operation.amount.asset_id = AssetId::new(2).unwrap();
        assert!(operation.validate().is_err());
        operation.amount.asset_id = AssetId::default();
        operation.amount.amount = 0;
        assert!(operation.validate().is_err());
        operation.amount.amount = 1;

        let mut authorities = Vec::new();
        operation.get_required_authorities(&mut authorities);
        assert_eq!(authorities, vec![authority()]);
        assert_eq!(operation.fee_payer(), TEMP_ACCOUNT);
    }

    #[test]
    fn blind_transfer_validation() {
        let b1 = blind_factor(1);
        let mut operation = BlindTransferOperation {
            inputs: vec![valid_input(&b1, 100)],
            outputs: vec![valid_output(&b1, 100)],
            ..BlindTransferOperation::default()
        };
        operation.validate().unwrap();
        assert_eq!(operation.fee_payer(), TEMP_ACCOUNT);

        // Inputs and outputs must balance (fee is 0 here).
        let mut unbalanced = operation.clone();
        unbalanced.outputs[0] = valid_output(&b1, 99);
        assert!(unbalanced.validate().is_err());
        // A malformed range proof is rejected when there is more than one output.
        let mut bad_proof = operation.clone();
        bad_proof.outputs.push(valid_output(&blind_factor(2), 0));
        bad_proof.outputs[0].range_proof = vec![0, 1, 2];
        assert!(bad_proof.validate().is_err());

        operation.inputs.clear();
        assert!(operation.validate().is_err());
        operation.inputs = vec![input(2), input(1)];
        assert!(operation.validate().is_err());
        operation.inputs = vec![input(1)];
        operation.outputs = vec![output(3), output(2)];
        assert!(operation.validate().is_err());
        operation.outputs = vec![output(2), output(2)];
        assert!(operation.validate().is_err());
        operation.outputs = vec![output(2)];
        operation.outputs[0].owner.weight_threshold = 9;
        assert!(operation.validate().is_err());

        let mut authorities = Vec::new();
        operation.get_required_authorities(&mut authorities);
        assert_eq!(authorities, vec![authority()]);
    }

    #[test]
    fn fees_are_per_output() {
        let params = TransferToBlindFeeParams::default();
        let empty = TransferToBlindOperation::default();
        assert_eq!(
            empty.calculate_fee(&params).unwrap(),
            params.fee as i64
        );
        let two = TransferToBlindOperation {
            outputs: vec![output(1), output(2)],
            ..TransferToBlindOperation::default()
        };
        assert_eq!(
            two.calculate_fee(&params).unwrap(),
            params.fee as i64 + 2 * params.price_per_output as i64
        );

        let params = BlindTransferFeeParams::default();
        let one = BlindTransferOperation {
            outputs: vec![output(1)],
            ..BlindTransferOperation::default()
        };
        assert_eq!(
            one.calculate_fee(&params).unwrap(),
            params.fee as i64 + params.price_per_output as i64
        );
    }

    #[test]
    fn operations_round_trip() {
        let to_blind = TransferToBlindOperation {
            fee: asset(5),
            amount: asset(100),
            from: account(3),
            blinding_factor: Hash256::new([7; 32]),
            outputs: vec![output(1)],
        };
        let bytes = pack(&to_blind).unwrap();
        assert_eq!(unpack::<TransferToBlindOperation>(&bytes).unwrap(), to_blind);
        let variant = to_blind.to_variant(10).unwrap();
        assert_eq!(
            TransferToBlindOperation::from_variant(&variant, 10).unwrap(),
            to_blind
        );

        let from_blind = TransferFromBlindOperation {
            fee: asset(5),
            amount: asset(100),
            to: account(4),
            blinding_factor: Hash256::new([8; 32]),
            inputs: vec![input(1)],
        };
        let bytes = pack(&from_blind).unwrap();
        assert_eq!(
            unpack::<TransferFromBlindOperation>(&bytes).unwrap(),
            from_blind
        );
        let variant = from_blind.to_variant(10).unwrap();
        assert_eq!(
            TransferFromBlindOperation::from_variant(&variant, 10).unwrap(),
            from_blind
        );

        let transfer = BlindTransferOperation {
            fee: asset(5),
            inputs: vec![input(1)],
            outputs: vec![output(2)],
        };
        let bytes = pack(&transfer).unwrap();
        assert_eq!(unpack::<BlindTransferOperation>(&bytes).unwrap(), transfer);
        let variant = transfer.to_variant(10).unwrap();
        assert_eq!(
            BlindTransferOperation::from_variant(&variant, 10).unwrap(),
            transfer
        );
    }
}
