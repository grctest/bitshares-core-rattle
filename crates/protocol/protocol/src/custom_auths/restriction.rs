//! The `restriction` data model, ported from
//! `libraries/protocol/include/graphene/protocol/restriction.hpp` and
//! `libraries/protocol/restriction.cpp`.
//!
//! A [`Restriction`] is one test applied to one member of an operation:
//! `member_index` names the reflected field, `restriction_type` names the test
//! (see [`RestrictionFunction`]), and `argument` supplies its operand. The
//! argument is a 42-way tagged union, exactly the C++ `fc::static_variant`
//! listed by `GRAPHENE_OP_RESTRICTION_ARGUMENTS_VARIADIC`; the tag is its
//! position in that list.
//!
//! The C++ gets `FC_REFLECT`, `fc::raw` pack/unpack and `fc::variant`
//! conversion from the reflection macros. Rattle has no procedural macros, so
//! [`Restriction`] and [`RestrictionArgument`] implement
//! [`Pack`]/[`Unpack`] and [`ToVariant`]/[`FromVariant`] by hand, in the order
//! the C++ reflection visits the fields.
//!
//! ## Types that other crates own
//!
//! [`PublicKey`] and [`Sha256`] are byte-level stand-ins for
//! `fc::ecc::public_key` and `fc::sha256`. The crypto crates in this workspace
//! have the hash functions but not those value types yet, and a restriction
//! only ever compares or serializes them. The wire format (33 and 32 raw
//! bytes) and the JSON forms (hex string and blob) match fc; no curve or hash
//! logic is copied here.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{Read, Write};

use fc_base::container::FlatSet;
use fc_base::time::TimePointSec;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::{Entry, VariantObject};
use fc_io::raw::{StaticVariant, pack_static_variant, unpack_static_variant};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;
use crate::types::ids::{
    AccountId, AssetId, BalanceId, CallOrderId, CommitteeMemberId, CustomId, ForceSettlementId,
    LimitOrderId, ProposalId, VestingBalanceId, WithdrawPermissionId, WitnessId, WorkerId,
};
use crate::types::object_id::{ObjectIdKind, TypedObjectId};

/// The size of an `fc::ecc::public_key_data`: a compressed secp256k1 point.
pub const PUBLIC_KEY_SIZE: usize = 33;
/// The size of an `fc::sha256`.
pub const SHA256_SIZE: usize = 32;
/// The number of alternatives in [`RestrictionArgument`].
pub const RESTRICTION_ARGUMENT_COUNT: u64 = 42;
/// `restriction::FUNCTION_TYPE_COUNT`: one past the last function.
pub const FUNCTION_TYPE_COUNT: u64 = 13;

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// `fc::from_hex`: fill `out`, stopping when either side runs out.
///
/// The C++ callers pass `text.size() / 2` as the output length, so a trailing
/// odd character is ignored, and an invalid character is an error.
fn from_hex_into(text: &str, out: &mut [u8]) -> Result<(), ()> {
    let mut chars = text.chars();
    let mut written = 0;
    while written < out.len() {
        let high = match chars.next() {
            Some(c) => c.to_digit(16).ok_or(())? as u8,
            None => break,
        };
        let low = match chars.next() {
            Some(c) => c.to_digit(16).ok_or(())? as u8,
            // A lone trailing character has no pair, so nothing is written.
            None => break,
        };
        out[written] = (high << 4) | low;
        written += 1;
    }
    Ok(())
}

fn normalize_ids<K: ObjectIdKind>(mut values: Vec<TypedObjectId<K>>) -> Vec<TypedObjectId<K>> {
    // A `flat_set<object_id>` orders by instance and rejects duplicates; the
    // workspace's `TypedObjectId` cannot be a `BTreeSet` element because its
    // derived `Ord` requires the marker type to be `Ord`, which it is not.
    values.sort_by_key(|id| id.instance);
    values.dedup_by_key(|id| id.instance);
    values
}

/// `fc::ecc::public_key`, reduced to the serialized key.
///
/// Real public keys validate that the bytes are a point on the curve; that
/// belongs to the crypto crate. Restrictions only compare and serialize keys,
/// so the 33-byte form is enough here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKey {
    data: [u8; PUBLIC_KEY_SIZE],
}

impl Default for PublicKey {
    fn default() -> Self {
        PublicKey {
            data: [0u8; PUBLIC_KEY_SIZE],
        }
    }
}

impl PublicKey {
    pub fn new(data: [u8; PUBLIC_KEY_SIZE]) -> Self {
        PublicKey { data }
    }

    /// `from_variant(public_key_data)`: copy what is there, zero-fill the rest.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut data = [0u8; PUBLIC_KEY_SIZE];
        let len = bytes.len().min(PUBLIC_KEY_SIZE);
        data[..len].copy_from_slice(&bytes[..len]);
        PublicKey { data }
    }

    pub fn as_bytes(&self) -> &[u8; PUBLIC_KEY_SIZE] {
        &self.data
    }
}

impl Pack for PublicKey {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), PackError> {
        stream.write_all(&self.data)?;
        Ok(())
    }
}

impl Unpack for PublicKey {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, PackError> {
        let mut data = [0u8; PUBLIC_KEY_SIZE];
        stream.read_exact(&mut data)?;
        Ok(PublicKey { data })
    }
}

impl ToVariant for PublicKey {
    /// `to_variant(public_key_data)`: a hex string.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(to_hex(&self.data)))
    }
}

impl FromVariant for PublicKey {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        let mut data = [0u8; PUBLIC_KEY_SIZE];
        from_hex_into(&text, &mut data).map_err(|_| VariantError::BadCast {
            from: value.get_type(),
            to: "public_key_type",
        })?;
        Ok(PublicKey { data })
    }
}

/// `fc::sha256`, reduced to the 32 hash bytes.
///
/// Hashing itself lives in `platform-crypto`; a restriction only carries,
/// compares and serializes an already-computed digest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256 {
    data: [u8; SHA256_SIZE],
}

impl Sha256 {
    pub fn new(data: [u8; SHA256_SIZE]) -> Self {
        Sha256 { data }
    }

    /// Copy what is there, zero-fill the rest, like `fc::sha256`'s
    /// `from_variant` after `memset`.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut data = [0u8; SHA256_SIZE];
        let len = bytes.len().min(SHA256_SIZE);
        data[..len].copy_from_slice(&bytes[..len]);
        Sha256 { data }
    }

    pub fn as_bytes(&self) -> &[u8; SHA256_SIZE] {
        &self.data
    }
}

impl Pack for Sha256 {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), PackError> {
        stream.write_all(&self.data)?;
        Ok(())
    }
}

impl Unpack for Sha256 {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, PackError> {
        let mut data = [0u8; SHA256_SIZE];
        stream.read_exact(&mut data)?;
        Ok(Sha256 { data })
    }
}

impl ToVariant for Sha256 {
    /// `to_variant(sha256)`: the C++ converts to `std::vector<char>`, whose
    /// variant form is a hex string.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(to_hex(&self.data)))
    }
}

impl FromVariant for Sha256 {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        let mut data = [0u8; SHA256_SIZE];
        from_hex_into(&text, &mut data).map_err(|_| VariantError::BadCast {
            from: value.get_type(),
            to: "fc::sha256",
        })?;
        Ok(Sha256 { data })
    }
}

/// One alternative of `graphene::protocol::future_extensions`, which today
/// has only `void_t`. Its tag is always zero and its payload is empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FutureExtension {
    #[default]
    Void,
}

impl StaticVariant for FutureExtension {
    fn which(&self) -> u64 {
        0
    }

    fn pack_body<W: Write + ?Sized>(&self, _stream: &mut W, _depth: u32) -> Result<(), PackError> {
        Ok(())
    }

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        _stream: &mut R,
        _depth: u32,
    ) -> Result<Self, PackError> {
        match which {
            0 => Ok(FutureExtension::Void),
            other => Err(PackError::UnknownWhich(other)),
        }
    }
}

impl Pack for FutureExtension {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        pack_static_variant(stream, self, depth)
    }
}

impl Unpack for FutureExtension {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        unpack_static_variant(stream, depth)
    }
}

impl ToVariant for FutureExtension {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        Ok(Variant::Array(vec![
            Variant::Int64(self.which() as i64),
            Variant::Object(VariantObject::new()),
        ]))
    }
}

impl FromVariant for FutureExtension {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let array = value.get_array()?;
        if array.len() < 2 {
            return Ok(FutureExtension::Void);
        }
        let which = array[0].as_uint64()?;
        if which != 0 {
            return Err(VariantError::IndexOutOfBounds {
                index: which as usize,
                len: 1,
            });
        }
        // void_t is a reflected empty struct: from_variant still requires an
        // object.
        array[1].get_object()?;
        Ok(FutureExtension::Void)
    }
}

/// `graphene::protocol::extensions_type`:
/// `flat_set<static_variant<void_t>>`.
pub type Extensions = FlatSet<FutureExtension>;

/// `restriction::function_type`, the test a restriction applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RestrictionFunction {
    /// `func_eq`
    Eq,
    /// `func_ne`
    Ne,
    /// `func_lt`
    Lt,
    /// `func_le`
    Le,
    /// `func_gt`
    Gt,
    /// `func_ge`
    Ge,
    /// `func_in`
    In,
    /// `func_not_in`
    NotIn,
    /// `func_has_all`
    HasAll,
    /// `func_has_none`
    HasNone,
    /// `func_attr`
    Attr,
    /// `func_logical_or`
    LogicalOr,
    /// `func_variant_assert`
    VariantAssert,
}

impl RestrictionFunction {
    /// The tag written on the wire.
    pub fn as_u64(self) -> u64 {
        match self {
            RestrictionFunction::Eq => 0,
            RestrictionFunction::Ne => 1,
            RestrictionFunction::Lt => 2,
            RestrictionFunction::Le => 3,
            RestrictionFunction::Gt => 4,
            RestrictionFunction::Ge => 5,
            RestrictionFunction::In => 6,
            RestrictionFunction::NotIn => 7,
            RestrictionFunction::HasAll => 8,
            RestrictionFunction::HasNone => 9,
            RestrictionFunction::Attr => 10,
            RestrictionFunction::LogicalOr => 11,
            RestrictionFunction::VariantAssert => 12,
        }
    }

    /// The enum value for a tag, or `None` past `FUNCTION_TYPE_COUNT`.
    pub fn from_u64(value: u64) -> Option<Self> {
        Some(match value {
            0 => RestrictionFunction::Eq,
            1 => RestrictionFunction::Ne,
            2 => RestrictionFunction::Lt,
            3 => RestrictionFunction::Le,
            4 => RestrictionFunction::Gt,
            5 => RestrictionFunction::Ge,
            6 => RestrictionFunction::In,
            7 => RestrictionFunction::NotIn,
            8 => RestrictionFunction::HasAll,
            9 => RestrictionFunction::HasNone,
            10 => RestrictionFunction::Attr,
            11 => RestrictionFunction::LogicalOr,
            12 => RestrictionFunction::VariantAssert,
            _ => return None,
        })
    }

    /// The C++ enumerator name, for error messages.
    pub fn name(self) -> &'static str {
        match self {
            RestrictionFunction::Eq => "func_eq",
            RestrictionFunction::Ne => "func_ne",
            RestrictionFunction::Lt => "func_lt",
            RestrictionFunction::Le => "func_le",
            RestrictionFunction::Gt => "func_gt",
            RestrictionFunction::Ge => "func_ge",
            RestrictionFunction::In => "func_in",
            RestrictionFunction::NotIn => "func_not_in",
            RestrictionFunction::HasAll => "func_has_all",
            RestrictionFunction::HasNone => "func_has_none",
            RestrictionFunction::Attr => "func_attr",
            RestrictionFunction::LogicalOr => "func_logical_or",
            RestrictionFunction::VariantAssert => "func_variant_assert",
        }
    }
}

/// `restriction::variant_assert_argument_type`:
/// `pair<int64_t, vector<restriction>>`.
pub type VariantAssertArgument = (i64, Vec<Restriction>);

/// `restriction::argument_type`, the 42-way operand union.
///
/// The C++ order is the order of `GRAPHENE_OP_RESTRICTION_ARGUMENTS_VARIADIC`;
/// it is the wire tag, so do not reorder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RestrictionArgument {
    /// 0: `void_t`
    Void,
    /// 1: `bool`
    Bool(bool),
    /// 2: `int64_t`
    Int64(i64),
    /// 3: `string`
    String(String),
    /// 4: `time_point_sec`
    TimePointSec(TimePointSec),
    /// 5: `public_key_type`
    PublicKey(PublicKey),
    /// 6: `fc::sha256`
    Sha256(Sha256),
    /// 7: `account_id_type`
    AccountId(AccountId),
    /// 8: `asset_id_type`
    AssetId(AssetId),
    /// 9: `force_settlement_id_type`
    ForceSettlementId(ForceSettlementId),
    /// 10: `committee_member_id_type`
    CommitteeMemberId(CommitteeMemberId),
    /// 11: `witness_id_type`
    WitnessId(WitnessId),
    /// 12: `limit_order_id_type`
    LimitOrderId(LimitOrderId),
    /// 13: `call_order_id_type`
    CallOrderId(CallOrderId),
    /// 14: `custom_id_type`
    CustomId(CustomId),
    /// 15: `proposal_id_type`
    ProposalId(ProposalId),
    /// 16: `withdraw_permission_id_type`
    WithdrawPermissionId(WithdrawPermissionId),
    /// 17: `vesting_balance_id_type`
    VestingBalanceId(VestingBalanceId),
    /// 18: `worker_id_type`
    WorkerId(WorkerId),
    /// 19: `balance_id_type`
    BalanceId(BalanceId),
    /// 20: `flat_set<bool>`
    FlatSetBool(FlatSet<bool>),
    /// 21: `flat_set<int64_t>`
    FlatSetInt64(FlatSet<i64>),
    /// 22: `flat_set<string>`
    FlatSetString(FlatSet<String>),
    /// 23: `flat_set<time_point_sec>`
    FlatSetTimePointSec(FlatSet<TimePointSec>),
    /// 24: `flat_set<public_key_type>`
    FlatSetPublicKey(FlatSet<PublicKey>),
    /// 25: `flat_set<fc::sha256>`
    FlatSetSha256(FlatSet<Sha256>),
    /// 26: `flat_set<account_id_type>`
    FlatSetAccountId(Vec<AccountId>),
    /// 27: `flat_set<asset_id_type>`
    FlatSetAssetId(Vec<AssetId>),
    /// 28: `flat_set<force_settlement_id_type>`
    FlatSetForceSettlementId(Vec<ForceSettlementId>),
    /// 29: `flat_set<committee_member_id_type>`
    FlatSetCommitteeMemberId(Vec<CommitteeMemberId>),
    /// 30: `flat_set<witness_id_type>`
    FlatSetWitnessId(Vec<WitnessId>),
    /// 31: `flat_set<limit_order_id_type>`
    FlatSetLimitOrderId(Vec<LimitOrderId>),
    /// 32: `flat_set<call_order_id_type>`
    FlatSetCallOrderId(Vec<CallOrderId>),
    /// 33: `flat_set<custom_id_type>`
    FlatSetCustomId(Vec<CustomId>),
    /// 34: `flat_set<proposal_id_type>`
    FlatSetProposalId(Vec<ProposalId>),
    /// 35: `flat_set<withdraw_permission_id_type>`
    FlatSetWithdrawPermissionId(Vec<WithdrawPermissionId>),
    /// 36: `flat_set<vesting_balance_id_type>`
    FlatSetVestingBalanceId(Vec<VestingBalanceId>),
    /// 37: `flat_set<worker_id_type>`
    FlatSetWorkerId(Vec<WorkerId>),
    /// 38: `flat_set<balance_id_type>`
    FlatSetBalanceId(Vec<BalanceId>),
    /// 39: `vector<restriction>`
    VectorRestriction(Vec<Restriction>),
    /// 40: `vector<vector<restriction>>`
    VectorVectorRestriction(Vec<Vec<Restriction>>),
    /// 41: `variant_assert_argument_type`
    VariantAssert(VariantAssertArgument),
}

impl Default for RestrictionArgument {
    fn default() -> Self {
        RestrictionArgument::Void
    }
}

macro_rules! restriction_argument_which {
    ($($variant:ident => $index:expr),* $(,)?) => {
        impl RestrictionArgument {
            /// The static-variant tag, i.e. the C++ typelist index.
            pub fn which(&self) -> u64 {
                match self {
                    RestrictionArgument::Void => 0,
                    $(RestrictionArgument::$variant(_) => $index,)*
                }
            }
        }
    };
}

restriction_argument_which! {
    Bool => 1, Int64 => 2, String => 3, TimePointSec => 4,
    PublicKey => 5, Sha256 => 6,
    AccountId => 7, AssetId => 8, ForceSettlementId => 9, CommitteeMemberId => 10,
    WitnessId => 11, LimitOrderId => 12, CallOrderId => 13, CustomId => 14,
    ProposalId => 15, WithdrawPermissionId => 16, VestingBalanceId => 17,
    WorkerId => 18, BalanceId => 19,
    FlatSetBool => 20, FlatSetInt64 => 21, FlatSetString => 22,
    FlatSetTimePointSec => 23, FlatSetPublicKey => 24, FlatSetSha256 => 25,
    FlatSetAccountId => 26, FlatSetAssetId => 27, FlatSetForceSettlementId => 28,
    FlatSetCommitteeMemberId => 29, FlatSetWitnessId => 30,
    FlatSetLimitOrderId => 31, FlatSetCallOrderId => 32, FlatSetCustomId => 33,
    FlatSetProposalId => 34, FlatSetWithdrawPermissionId => 35,
    FlatSetVestingBalanceId => 36, FlatSetWorkerId => 37, FlatSetBalanceId => 38,
    VectorRestriction => 39, VectorVectorRestriction => 40, VariantAssert => 41,
}

impl RestrictionArgument {
    /// The C++ type name, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            RestrictionArgument::Void => "void_t",
            RestrictionArgument::Bool(_) => "bool",
            RestrictionArgument::Int64(_) => "int64_t",
            RestrictionArgument::String(_) => "string",
            RestrictionArgument::TimePointSec(_) => "time_point_sec",
            RestrictionArgument::PublicKey(_) => "public_key_type",
            RestrictionArgument::Sha256(_) => "sha256",
            RestrictionArgument::AccountId(_) => "account_id_type",
            RestrictionArgument::AssetId(_) => "asset_id_type",
            RestrictionArgument::ForceSettlementId(_) => "force_settlement_id_type",
            RestrictionArgument::CommitteeMemberId(_) => "committee_member_id_type",
            RestrictionArgument::WitnessId(_) => "witness_id_type",
            RestrictionArgument::LimitOrderId(_) => "limit_order_id_type",
            RestrictionArgument::CallOrderId(_) => "call_order_id_type",
            RestrictionArgument::CustomId(_) => "custom_id_type",
            RestrictionArgument::ProposalId(_) => "proposal_id_type",
            RestrictionArgument::WithdrawPermissionId(_) => "withdraw_permission_id_type",
            RestrictionArgument::VestingBalanceId(_) => "vesting_balance_id_type",
            RestrictionArgument::WorkerId(_) => "worker_id_type",
            RestrictionArgument::BalanceId(_) => "balance_id_type",
            RestrictionArgument::FlatSetBool(_) => "flat_set<bool>",
            RestrictionArgument::FlatSetInt64(_) => "flat_set<int64_t>",
            RestrictionArgument::FlatSetString(_) => "flat_set<string>",
            RestrictionArgument::FlatSetTimePointSec(_) => "flat_set<time_point_sec>",
            RestrictionArgument::FlatSetPublicKey(_) => "flat_set<public_key_type>",
            RestrictionArgument::FlatSetSha256(_) => "flat_set<fc::sha256>",
            RestrictionArgument::FlatSetAccountId(_) => "flat_set<account_id_type>",
            RestrictionArgument::FlatSetAssetId(_) => "flat_set<asset_id_type>",
            RestrictionArgument::FlatSetForceSettlementId(_) => {
                "flat_set<force_settlement_id_type>"
            }
            RestrictionArgument::FlatSetCommitteeMemberId(_) => {
                "flat_set<committee_member_id_type>"
            }
            RestrictionArgument::FlatSetWitnessId(_) => "flat_set<witness_id_type>",
            RestrictionArgument::FlatSetLimitOrderId(_) => "flat_set<limit_order_id_type>",
            RestrictionArgument::FlatSetCallOrderId(_) => "flat_set<call_order_id_type>",
            RestrictionArgument::FlatSetCustomId(_) => "flat_set<custom_id_type>",
            RestrictionArgument::FlatSetProposalId(_) => "flat_set<proposal_id_type>",
            RestrictionArgument::FlatSetWithdrawPermissionId(_) => {
                "flat_set<withdraw_permission_id_type>"
            }
            RestrictionArgument::FlatSetVestingBalanceId(_) => "flat_set<vesting_balance_id_type>",
            RestrictionArgument::FlatSetWorkerId(_) => "flat_set<worker_id_type>",
            RestrictionArgument::FlatSetBalanceId(_) => "flat_set<balance_id_type>",
            RestrictionArgument::VectorRestriction(_) => "vector<restriction>",
            RestrictionArgument::VectorVectorRestriction(_) => "vector<vector<restriction>>",
            RestrictionArgument::VariantAssert(_) => "pair<int64_t, vector<restriction>>",
        }
    }
}

impl StaticVariant for RestrictionArgument {
    fn which(&self) -> u64 {
        RestrictionArgument::which(self)
    }

    fn pack_body<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        match self {
            RestrictionArgument::Void => Ok(()),
            RestrictionArgument::Bool(value) => value.pack(stream, depth),
            RestrictionArgument::Int64(value) => value.pack(stream, depth),
            RestrictionArgument::String(value) => value.pack(stream, depth),
            RestrictionArgument::TimePointSec(value) => value.sec_since_epoch().pack(stream, depth),
            RestrictionArgument::PublicKey(value) => value.pack(stream, depth),
            RestrictionArgument::Sha256(value) => value.pack(stream, depth),
            RestrictionArgument::AccountId(value) => value.pack(stream, depth),
            RestrictionArgument::AssetId(value) => value.pack(stream, depth),
            RestrictionArgument::ForceSettlementId(value) => value.pack(stream, depth),
            RestrictionArgument::CommitteeMemberId(value) => value.pack(stream, depth),
            RestrictionArgument::WitnessId(value) => value.pack(stream, depth),
            RestrictionArgument::LimitOrderId(value) => value.pack(stream, depth),
            RestrictionArgument::CallOrderId(value) => value.pack(stream, depth),
            RestrictionArgument::CustomId(value) => value.pack(stream, depth),
            RestrictionArgument::ProposalId(value) => value.pack(stream, depth),
            RestrictionArgument::WithdrawPermissionId(value) => value.pack(stream, depth),
            RestrictionArgument::VestingBalanceId(value) => value.pack(stream, depth),
            RestrictionArgument::WorkerId(value) => value.pack(stream, depth),
            RestrictionArgument::BalanceId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetBool(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetInt64(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetString(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetTimePointSec(value) => {
                let child = check_depth(depth)?;
                UnsignedInt(value.len() as u64).pack(stream, child)?;
                for item in value {
                    item.sec_since_epoch().pack(stream, child)?;
                }
                Ok(())
            }
            RestrictionArgument::FlatSetPublicKey(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetSha256(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetAccountId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetAssetId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetForceSettlementId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetCommitteeMemberId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetWitnessId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetLimitOrderId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetCallOrderId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetCustomId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetProposalId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetWithdrawPermissionId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetVestingBalanceId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetWorkerId(value) => value.pack(stream, depth),
            RestrictionArgument::FlatSetBalanceId(value) => value.pack(stream, depth),
            RestrictionArgument::VectorRestriction(value) => value.pack(stream, depth),
            RestrictionArgument::VectorVectorRestriction(value) => value.pack(stream, depth),
            RestrictionArgument::VariantAssert(value) => value.pack(stream, depth),
        }
    }

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, PackError> {
        Ok(match which {
            0 => RestrictionArgument::Void,
            1 => RestrictionArgument::Bool(bool::unpack(stream, depth)?),
            2 => RestrictionArgument::Int64(i64::unpack(stream, depth)?),
            3 => RestrictionArgument::String(String::unpack(stream, depth)?),
            4 => RestrictionArgument::TimePointSec(TimePointSec::new(u32::unpack(stream, depth)?)),
            5 => RestrictionArgument::PublicKey(PublicKey::unpack(stream, depth)?),
            6 => RestrictionArgument::Sha256(Sha256::unpack(stream, depth)?),
            7 => RestrictionArgument::AccountId(AccountId::unpack(stream, depth)?),
            8 => RestrictionArgument::AssetId(AssetId::unpack(stream, depth)?),
            9 => RestrictionArgument::ForceSettlementId(ForceSettlementId::unpack(stream, depth)?),
            10 => RestrictionArgument::CommitteeMemberId(CommitteeMemberId::unpack(stream, depth)?),
            11 => RestrictionArgument::WitnessId(WitnessId::unpack(stream, depth)?),
            12 => RestrictionArgument::LimitOrderId(LimitOrderId::unpack(stream, depth)?),
            13 => RestrictionArgument::CallOrderId(CallOrderId::unpack(stream, depth)?),
            14 => RestrictionArgument::CustomId(CustomId::unpack(stream, depth)?),
            15 => RestrictionArgument::ProposalId(ProposalId::unpack(stream, depth)?),
            16 => RestrictionArgument::WithdrawPermissionId(WithdrawPermissionId::unpack(
                stream, depth,
            )?),
            17 => RestrictionArgument::VestingBalanceId(VestingBalanceId::unpack(stream, depth)?),
            18 => RestrictionArgument::WorkerId(WorkerId::unpack(stream, depth)?),
            19 => RestrictionArgument::BalanceId(BalanceId::unpack(stream, depth)?),
            20 => RestrictionArgument::FlatSetBool(BTreeSet::<bool>::unpack(stream, depth)?),
            21 => RestrictionArgument::FlatSetInt64(BTreeSet::<i64>::unpack(stream, depth)?),
            22 => RestrictionArgument::FlatSetString(BTreeSet::<String>::unpack(stream, depth)?),
            23 => {
                let child = check_depth(depth)?;
                let size = UnsignedInt::unpack(stream, child)?.0;
                let mut values = BTreeSet::new();
                for _ in 0..size {
                    values.insert(TimePointSec::new(u32::unpack(stream, child)?));
                }
                RestrictionArgument::FlatSetTimePointSec(values)
            }
            24 => {
                RestrictionArgument::FlatSetPublicKey(BTreeSet::<PublicKey>::unpack(stream, depth)?)
            }
            25 => RestrictionArgument::FlatSetSha256(BTreeSet::<Sha256>::unpack(stream, depth)?),
            26 => RestrictionArgument::FlatSetAccountId(normalize_ids(Vec::<AccountId>::unpack(
                stream, depth,
            )?)),
            27 => RestrictionArgument::FlatSetAssetId(normalize_ids(Vec::<AssetId>::unpack(
                stream, depth,
            )?)),
            28 => RestrictionArgument::FlatSetForceSettlementId(normalize_ids(Vec::<
                ForceSettlementId,
            >::unpack(
                stream, depth
            )?)),
            29 => RestrictionArgument::FlatSetCommitteeMemberId(normalize_ids(Vec::<
                CommitteeMemberId,
            >::unpack(
                stream, depth
            )?)),
            30 => RestrictionArgument::FlatSetWitnessId(normalize_ids(Vec::<WitnessId>::unpack(
                stream, depth,
            )?)),
            31 => RestrictionArgument::FlatSetLimitOrderId(normalize_ids(
                Vec::<LimitOrderId>::unpack(stream, depth)?,
            )),
            32 => RestrictionArgument::FlatSetCallOrderId(normalize_ids(
                Vec::<CallOrderId>::unpack(stream, depth)?,
            )),
            33 => RestrictionArgument::FlatSetCustomId(normalize_ids(Vec::<CustomId>::unpack(
                stream, depth,
            )?)),
            34 => RestrictionArgument::FlatSetProposalId(normalize_ids(Vec::<ProposalId>::unpack(
                stream, depth,
            )?)),
            35 => RestrictionArgument::FlatSetWithdrawPermissionId(normalize_ids(Vec::<
                WithdrawPermissionId,
            >::unpack(
                stream, depth
            )?)),
            36 => {
                RestrictionArgument::FlatSetVestingBalanceId(normalize_ids(
                    Vec::<VestingBalanceId>::unpack(stream, depth)?,
                ))
            }
            37 => RestrictionArgument::FlatSetWorkerId(normalize_ids(Vec::<WorkerId>::unpack(
                stream, depth,
            )?)),
            38 => RestrictionArgument::FlatSetBalanceId(normalize_ids(Vec::<BalanceId>::unpack(
                stream, depth,
            )?)),
            39 => {
                RestrictionArgument::VectorRestriction(Vec::<Restriction>::unpack(stream, depth)?)
            }
            40 => RestrictionArgument::VectorVectorRestriction(Vec::<Vec<Restriction>>::unpack(
                stream, depth,
            )?),
            41 => {
                RestrictionArgument::VariantAssert(<VariantAssertArgument>::unpack(stream, depth)?)
            }
            other => return Err(PackError::UnknownWhich(other)),
        })
    }
}

impl Pack for RestrictionArgument {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        pack_static_variant(stream, self, depth)
    }
}

impl Unpack for RestrictionArgument {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        unpack_static_variant(stream, depth)
    }
}

impl ToVariant for RestrictionArgument {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let value = match self {
            RestrictionArgument::Void => Variant::Object(VariantObject::new()),
            RestrictionArgument::Bool(value) => value.to_variant(depth)?,
            RestrictionArgument::Int64(value) => value.to_variant(depth)?,
            RestrictionArgument::String(value) => value.to_variant(depth)?,
            RestrictionArgument::TimePointSec(value) => value.to_variant(depth)?,
            RestrictionArgument::PublicKey(value) => value.to_variant(depth)?,
            RestrictionArgument::Sha256(value) => value.to_variant(depth)?,
            RestrictionArgument::AccountId(value) => value.to_variant(depth)?,
            RestrictionArgument::AssetId(value) => value.to_variant(depth)?,
            RestrictionArgument::ForceSettlementId(value) => value.to_variant(depth)?,
            RestrictionArgument::CommitteeMemberId(value) => value.to_variant(depth)?,
            RestrictionArgument::WitnessId(value) => value.to_variant(depth)?,
            RestrictionArgument::LimitOrderId(value) => value.to_variant(depth)?,
            RestrictionArgument::CallOrderId(value) => value.to_variant(depth)?,
            RestrictionArgument::CustomId(value) => value.to_variant(depth)?,
            RestrictionArgument::ProposalId(value) => value.to_variant(depth)?,
            RestrictionArgument::WithdrawPermissionId(value) => value.to_variant(depth)?,
            RestrictionArgument::VestingBalanceId(value) => value.to_variant(depth)?,
            RestrictionArgument::WorkerId(value) => value.to_variant(depth)?,
            RestrictionArgument::BalanceId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetBool(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetInt64(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetString(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetTimePointSec(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetPublicKey(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetSha256(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetAccountId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetAssetId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetForceSettlementId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetCommitteeMemberId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetWitnessId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetLimitOrderId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetCallOrderId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetCustomId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetProposalId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetWithdrawPermissionId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetVestingBalanceId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetWorkerId(value) => value.to_variant(depth)?,
            RestrictionArgument::FlatSetBalanceId(value) => value.to_variant(depth)?,
            RestrictionArgument::VectorRestriction(value) => value.to_variant(depth)?,
            RestrictionArgument::VectorVectorRestriction(value) => value.to_variant(depth)?,
            RestrictionArgument::VariantAssert(value) => value.to_variant(depth)?,
        };
        Ok(Variant::Array(vec![
            Variant::Int64(self.which() as i64),
            value,
        ]))
    }
}

impl FromVariant for RestrictionArgument {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let array = value.get_array()?;
        if array.len() < 2 {
            return Ok(RestrictionArgument::default());
        }
        let which = array[0].as_uint64()?;
        let body = &array[1];
        Ok(match which {
            0 => {
                body.get_object()?;
                RestrictionArgument::Void
            }
            1 => RestrictionArgument::Bool(bool::from_variant(body, depth)?),
            2 => RestrictionArgument::Int64(i64::from_variant(body, depth)?),
            3 => RestrictionArgument::String(String::from_variant(body, depth)?),
            4 => RestrictionArgument::TimePointSec(TimePointSec::from_variant(body).map_err(
                |_| VariantError::BadCast {
                    from: body.get_type(),
                    to: "time_point_sec",
                },
            )?),
            5 => RestrictionArgument::PublicKey(PublicKey::from_variant(body, depth)?),
            6 => RestrictionArgument::Sha256(Sha256::from_variant(body, depth)?),
            7 => RestrictionArgument::AccountId(AccountId::from_variant(body, depth)?),
            8 => RestrictionArgument::AssetId(AssetId::from_variant(body, depth)?),
            9 => RestrictionArgument::ForceSettlementId(ForceSettlementId::from_variant(
                body, depth,
            )?),
            10 => RestrictionArgument::CommitteeMemberId(CommitteeMemberId::from_variant(
                body, depth,
            )?),
            11 => RestrictionArgument::WitnessId(WitnessId::from_variant(body, depth)?),
            12 => RestrictionArgument::LimitOrderId(LimitOrderId::from_variant(body, depth)?),
            13 => RestrictionArgument::CallOrderId(CallOrderId::from_variant(body, depth)?),
            14 => RestrictionArgument::CustomId(CustomId::from_variant(body, depth)?),
            15 => RestrictionArgument::ProposalId(ProposalId::from_variant(body, depth)?),
            16 => RestrictionArgument::WithdrawPermissionId(WithdrawPermissionId::from_variant(
                body, depth,
            )?),
            17 => {
                RestrictionArgument::VestingBalanceId(VestingBalanceId::from_variant(body, depth)?)
            }
            18 => RestrictionArgument::WorkerId(WorkerId::from_variant(body, depth)?),
            19 => RestrictionArgument::BalanceId(BalanceId::from_variant(body, depth)?),
            20 => RestrictionArgument::FlatSetBool(BTreeSet::<bool>::from_variant(body, depth)?),
            21 => RestrictionArgument::FlatSetInt64(BTreeSet::<i64>::from_variant(body, depth)?),
            22 => {
                RestrictionArgument::FlatSetString(BTreeSet::<String>::from_variant(body, depth)?)
            }
            23 => {
                if depth == 0 {
                    return Err(VariantError::RecursionDepthExceeded);
                }
                let array = body.get_array()?;
                let mut values = BTreeSet::new();
                for item in array {
                    values.insert(TimePointSec::from_variant(item).map_err(|_| {
                        VariantError::BadCast {
                            from: item.get_type(),
                            to: "time_point_sec",
                        }
                    })?);
                }
                RestrictionArgument::FlatSetTimePointSec(values)
            }
            24 => RestrictionArgument::FlatSetPublicKey(BTreeSet::<PublicKey>::from_variant(
                body, depth,
            )?),
            25 => {
                RestrictionArgument::FlatSetSha256(BTreeSet::<Sha256>::from_variant(body, depth)?)
            }
            26 => RestrictionArgument::FlatSetAccountId(normalize_ids(
                Vec::<AccountId>::from_variant(body, depth)?,
            )),
            27 => RestrictionArgument::FlatSetAssetId(normalize_ids(Vec::<AssetId>::from_variant(
                body, depth,
            )?)),
            28 => RestrictionArgument::FlatSetForceSettlementId(normalize_ids(Vec::<
                ForceSettlementId,
            >::from_variant(
                body, depth
            )?)),
            29 => RestrictionArgument::FlatSetCommitteeMemberId(normalize_ids(Vec::<
                CommitteeMemberId,
            >::from_variant(
                body, depth
            )?)),
            30 => RestrictionArgument::FlatSetWitnessId(normalize_ids(
                Vec::<WitnessId>::from_variant(body, depth)?,
            )),
            31 => RestrictionArgument::FlatSetLimitOrderId(normalize_ids(
                Vec::<LimitOrderId>::from_variant(body, depth)?,
            )),
            32 => RestrictionArgument::FlatSetCallOrderId(normalize_ids(
                Vec::<CallOrderId>::from_variant(body, depth)?,
            )),
            33 => RestrictionArgument::FlatSetCustomId(normalize_ids(
                Vec::<CustomId>::from_variant(body, depth)?,
            )),
            34 => RestrictionArgument::FlatSetProposalId(normalize_ids(
                Vec::<ProposalId>::from_variant(body, depth)?,
            )),
            35 => RestrictionArgument::FlatSetWithdrawPermissionId(normalize_ids(Vec::<
                WithdrawPermissionId,
            >::from_variant(
                body, depth
            )?)),
            36 => {
                RestrictionArgument::FlatSetVestingBalanceId(normalize_ids(
                    Vec::<VestingBalanceId>::from_variant(body, depth)?,
                ))
            }
            37 => RestrictionArgument::FlatSetWorkerId(normalize_ids(
                Vec::<WorkerId>::from_variant(body, depth)?,
            )),
            38 => RestrictionArgument::FlatSetBalanceId(normalize_ids(
                Vec::<BalanceId>::from_variant(body, depth)?,
            )),
            39 => RestrictionArgument::VectorRestriction(Vec::<Restriction>::from_variant(
                body, depth,
            )?),
            40 => RestrictionArgument::VectorVectorRestriction(
                Vec::<Vec<Restriction>>::from_variant(body, depth)?,
            ),
            41 => RestrictionArgument::VariantAssert(<VariantAssertArgument>::from_variant(
                body, depth,
            )?),
            other => {
                return Err(VariantError::IndexOutOfBounds {
                    index: other as usize,
                    len: RESTRICTION_ARGUMENT_COUNT as usize,
                });
            }
        })
    }
}

/// One test on one member of an operation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Restriction {
    /// The reflected member to test, `restriction::member_index`.
    pub member_index: UnsignedInt,
    /// The function tag, `restriction::restriction_type`; see
    /// [`RestrictionFunction::from_u64`].
    pub restriction_type: UnsignedInt,
    /// The operand.
    pub argument: RestrictionArgument,
    /// Future extensions, normally empty.
    pub extensions: Extensions,
}

impl Default for Restriction {
    /// The C++ default constructor: member 0, function 0, `void_t` argument,
    /// no extensions.
    fn default() -> Self {
        Restriction {
            member_index: UnsignedInt(0),
            restriction_type: UnsignedInt(0),
            argument: RestrictionArgument::Void,
            extensions: Extensions::new(),
        }
    }
}

impl Restriction {
    /// `restriction(member_index, type, argument)`.
    pub fn new(
        member_index: UnsignedInt,
        function: RestrictionFunction,
        argument: RestrictionArgument,
    ) -> Self {
        Restriction {
            member_index,
            restriction_type: UnsignedInt(function.as_u64()),
            argument,
            extensions: Extensions::new(),
        }
    }

    /// The function tag as an enum, if it is in range.
    pub fn function(&self) -> Option<RestrictionFunction> {
        RestrictionFunction::from_u64(self.restriction_type.0)
    }

    /// `restriction::restriction_count(vector<restriction>)`.
    ///
    /// Counts this restriction and every restriction nested under a
    /// `vector<restriction>`, `vector<vector<restriction>>` or
    /// `variant_assert_argument_type` argument. The C++ accumulates in a
    /// `size_t`, so the additions wrap on overflow; so do these.
    pub fn restriction_count(restrictions: &[Restriction]) -> usize {
        restrictions
            .iter()
            .fold(0usize, |sum, r| sum.wrapping_add(r.count()))
    }

    /// `restriction::restriction_count() const`.
    pub fn count(&self) -> usize {
        match &self.argument {
            RestrictionArgument::VectorRestriction(rs) => {
                1usize.wrapping_add(Restriction::restriction_count(rs))
            }
            RestrictionArgument::VectorVectorRestriction(rrs) => {
                let nested = rrs.iter().fold(0usize, |sum, rs| {
                    sum.wrapping_add(Restriction::restriction_count(rs))
                });
                1usize.wrapping_add(nested)
            }
            RestrictionArgument::VariantAssert((_, rs)) => {
                1usize.wrapping_add(Restriction::restriction_count(rs))
            }
            _ => 1,
        }
    }
}

impl Pack for Restriction {
    /// `FC_REFLECT(restriction, (member_index)(restriction_type)(argument)(extensions))`.
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.member_index.pack(stream, child)?;
        self.restriction_type.pack(stream, child)?;
        pack_static_variant(stream, &self.argument, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for Restriction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Restriction {
            member_index: UnsignedInt::unpack(stream, child)?,
            restriction_type: UnsignedInt::unpack(stream, child)?,
            argument: RestrictionArgument::unpack(stream, child)?,
            extensions: Extensions::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Restriction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let object = VariantObject::from_entries(vec![
            Entry::new("member_index", Variant::Uint64(self.member_index.0)),
            Entry::new("restriction_type", Variant::Uint64(self.restriction_type.0)),
            Entry::new("argument", self.argument.to_variant(depth)?),
            Entry::new("extensions", self.extensions.to_variant(depth)?),
        ]);
        Ok(Variant::Object(object))
    }
}

impl FromVariant for Restriction {
    /// The reflected from_variant only reads the fields that are present and
    /// leaves the others at their default, so a short object is accepted.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut restriction = Restriction::default();
        if let Some(field) = object.get("member_index") {
            restriction.member_index = UnsignedInt(field.as_uint64()?);
        }
        if let Some(field) = object.get("restriction_type") {
            restriction.restriction_type = UnsignedInt(field.as_uint64()?);
        }
        if let Some(field) = object.get("argument") {
            restriction.argument = RestrictionArgument::from_variant(field, depth)?;
        }
        if let Some(field) = object.get("extensions") {
            restriction.extensions = Extensions::from_variant(field, depth)?;
        }
        Ok(restriction)
    }
}

impl fmt::Display for Restriction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "restriction(member_index={}, restriction_type={}, argument={})",
            self.member_index.0,
            self.restriction_type.0,
            self.argument.type_name()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::*;

    fn id<K: ObjectIdKind>(instance: u64) -> TypedObjectId<K> {
        TypedObjectId::new(instance).unwrap()
    }

    fn time_set(values: &[u32]) -> FlatSet<TimePointSec> {
        values.iter().map(|&v| TimePointSec::new(v)).collect()
    }

    fn key_set(values: &[[u8; PUBLIC_KEY_SIZE]]) -> FlatSet<PublicKey> {
        values.iter().map(|&v| PublicKey::new(v)).collect()
    }

    fn sha_set(values: &[[u8; SHA256_SIZE]]) -> FlatSet<Sha256> {
        values.iter().map(|&v| Sha256::new(v)).collect()
    }

    /// One value of every argument alternative, in tag order.
    fn argument_samples() -> Vec<RestrictionArgument> {
        let nested = || {
            vec![Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(3),
            )]
        };
        vec![
            RestrictionArgument::Void,
            RestrictionArgument::Bool(true),
            RestrictionArgument::Int64(-5),
            RestrictionArgument::String("hello".to_string()),
            RestrictionArgument::TimePointSec(TimePointSec::new(42)),
            RestrictionArgument::PublicKey(PublicKey::new([7; PUBLIC_KEY_SIZE])),
            RestrictionArgument::Sha256(Sha256::new([9; SHA256_SIZE])),
            RestrictionArgument::AccountId(id::<AccountKind>(3)),
            RestrictionArgument::AssetId(id::<AssetKind>(4)),
            RestrictionArgument::ForceSettlementId(id::<ForceSettlementKind>(5)),
            RestrictionArgument::CommitteeMemberId(id::<CommitteeMemberKind>(6)),
            RestrictionArgument::WitnessId(id::<WitnessKind>(7)),
            RestrictionArgument::LimitOrderId(id::<LimitOrderKind>(8)),
            RestrictionArgument::CallOrderId(id::<CallOrderKind>(9)),
            RestrictionArgument::CustomId(id::<CustomKind>(10)),
            RestrictionArgument::ProposalId(id::<ProposalKind>(11)),
            RestrictionArgument::WithdrawPermissionId(id::<WithdrawPermissionKind>(12)),
            RestrictionArgument::VestingBalanceId(id::<VestingBalanceKind>(13)),
            RestrictionArgument::WorkerId(id::<WorkerKind>(14)),
            RestrictionArgument::BalanceId(id::<BalanceKind>(15)),
            RestrictionArgument::FlatSetBool([false, true].into_iter().collect()),
            RestrictionArgument::FlatSetInt64([-1i64, 2].into_iter().collect()),
            RestrictionArgument::FlatSetString(["a".to_string()].into_iter().collect()),
            RestrictionArgument::FlatSetTimePointSec(time_set(&[1, 2])),
            RestrictionArgument::FlatSetPublicKey(key_set(&[[1; PUBLIC_KEY_SIZE]])),
            RestrictionArgument::FlatSetSha256(sha_set(&[[2; SHA256_SIZE]])),
            RestrictionArgument::FlatSetAccountId(vec![id::<AccountKind>(1), id::<AccountKind>(4)]),
            RestrictionArgument::FlatSetAssetId(vec![id::<AssetKind>(2)]),
            RestrictionArgument::FlatSetForceSettlementId(vec![id::<ForceSettlementKind>(3)]),
            RestrictionArgument::FlatSetCommitteeMemberId(vec![id::<CommitteeMemberKind>(4)]),
            RestrictionArgument::FlatSetWitnessId(vec![id::<WitnessKind>(5)]),
            RestrictionArgument::FlatSetLimitOrderId(vec![id::<LimitOrderKind>(6)]),
            RestrictionArgument::FlatSetCallOrderId(vec![id::<CallOrderKind>(7)]),
            RestrictionArgument::FlatSetCustomId(vec![id::<CustomKind>(8)]),
            RestrictionArgument::FlatSetProposalId(vec![id::<ProposalKind>(9)]),
            RestrictionArgument::FlatSetWithdrawPermissionId(vec![id::<WithdrawPermissionKind>(
                10,
            )]),
            RestrictionArgument::FlatSetVestingBalanceId(vec![id::<VestingBalanceKind>(11)]),
            RestrictionArgument::FlatSetWorkerId(vec![id::<WorkerKind>(12)]),
            RestrictionArgument::FlatSetBalanceId(vec![id::<BalanceKind>(13)]),
            RestrictionArgument::VectorRestriction(nested()),
            RestrictionArgument::VectorVectorRestriction(vec![nested(), Vec::new()]),
            RestrictionArgument::VariantAssert((1, nested())),
        ]
    }

    fn round_trip_pack<T: Pack + Unpack + PartialEq + fmt::Debug>(value: T) {
        let bytes = pack(&value).unwrap();
        let back: T = unpack(&bytes).unwrap();
        assert_eq!(back, value);
    }

    fn round_trip_variant<T: ToVariant + FromVariant + PartialEq + fmt::Debug>(value: T) {
        let variant = value.to_variant(16).unwrap();
        let back = T::from_variant(&variant, 16).unwrap();
        assert_eq!(back, value);
    }

    #[test]
    fn function_tags_are_the_cpp_enum() {
        for (tag, function) in [
            (0, RestrictionFunction::Eq),
            (1, RestrictionFunction::Ne),
            (2, RestrictionFunction::Lt),
            (3, RestrictionFunction::Le),
            (4, RestrictionFunction::Gt),
            (5, RestrictionFunction::Ge),
            (6, RestrictionFunction::In),
            (7, RestrictionFunction::NotIn),
            (8, RestrictionFunction::HasAll),
            (9, RestrictionFunction::HasNone),
            (10, RestrictionFunction::Attr),
            (11, RestrictionFunction::LogicalOr),
            (12, RestrictionFunction::VariantAssert),
        ] {
            assert_eq!(function.as_u64(), tag);
            assert_eq!(RestrictionFunction::from_u64(tag), Some(function));
        }
        assert_eq!(FUNCTION_TYPE_COUNT, 13);
        assert_eq!(RestrictionFunction::from_u64(13), None);
        assert_eq!(RestrictionFunction::from_u64(100), None);
    }

    #[test]
    fn every_argument_variant_keeps_its_tag() {
        let samples = argument_samples();
        assert_eq!(samples.len() as u64, RESTRICTION_ARGUMENT_COUNT);
        for (index, argument) in samples.iter().enumerate() {
            assert_eq!(argument.which(), index as u64, "{argument:?}");
        }
    }

    #[test]
    fn every_argument_variant_round_trips_on_the_wire() {
        for argument in argument_samples() {
            round_trip_pack(argument);
        }
    }

    #[test]
    fn every_argument_variant_round_trips_through_variant() {
        for argument in argument_samples() {
            round_trip_variant(argument);
        }
    }

    #[test]
    fn restriction_round_trips_on_the_wire_and_through_variant() {
        let mut extensions = Extensions::new();
        extensions.insert(FutureExtension::Void);
        let restriction = Restriction {
            member_index: UnsignedInt(2),
            restriction_type: UnsignedInt(RestrictionFunction::LogicalOr.as_u64()),
            argument: RestrictionArgument::VectorVectorRestriction(vec![
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(-1),
                )],
                Vec::new(),
            ]),
            extensions,
        };
        round_trip_pack(restriction.clone());
        round_trip_variant(restriction);
    }

    #[test]
    fn restriction_default_matches_the_cpp_default_constructor() {
        let restriction = Restriction::default();
        assert_eq!(restriction.member_index, UnsignedInt(0));
        assert_eq!(restriction.restriction_type, UnsignedInt(0));
        assert_eq!(restriction.argument, RestrictionArgument::Void);
        assert!(restriction.extensions.is_empty());
        assert_eq!(restriction.function(), Some(RestrictionFunction::Eq));
        assert_eq!(pack(&restriction).unwrap(), vec![0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn malformed_argument_inputs_are_rejected() {
        // Unknown static-variant tag.
        let mut input: &[u8] = &[42];
        assert!(matches!(
            RestrictionArgument::unpack(&mut input, 16),
            Err(PackError::UnknownWhich(42))
        ));
        // Truncated int64 payload.
        let mut input: &[u8] = &[2, 1, 2, 3];
        assert!(matches!(
            RestrictionArgument::unpack(&mut input, 16),
            Err(PackError::Io(_))
        ));
        // bool only accepts 0 and 1.
        let mut input: &[u8] = &[1, 2];
        assert!(matches!(
            RestrictionArgument::unpack(&mut input, 16),
            Err(PackError::InvalidBool(2))
        ));
        // A string must be UTF-8.
        let mut input: &[u8] = &[3, 1, 0xff];
        assert!(matches!(
            RestrictionArgument::unpack(&mut input, 16),
            Err(PackError::InvalidUtf8)
        ));
        // Truncated restriction.
        let mut input: &[u8] = &[0];
        assert!(matches!(
            Restriction::unpack(&mut input, 16),
            Err(PackError::Io(_))
        ));
        // unsigned_int overflow: ten continuation bytes.
        let mut input: &[u8] = &[0xff; 10];
        assert!(matches!(
            Restriction::unpack(&mut input, 16),
            Err(PackError::Overflow)
        ));
        // A string longer than MAX_ARRAY_ALLOC_SIZE is refused before the
        // allocation.
        let mut bytes = vec![3u8];
        UnsignedInt(fc_io::raw_fwd::MAX_ARRAY_ALLOC_SIZE + 1)
            .pack(&mut bytes, 16)
            .unwrap();
        let mut input: &[u8] = &bytes;
        assert!(matches!(
            RestrictionArgument::unpack(&mut input, 16),
            Err(PackError::ArrayTooLarge { .. })
        ));
    }

    #[test]
    fn malformed_variant_inputs_are_rejected() {
        let unknown = Variant::Array(vec![Variant::Int64(42), Variant::Null]);
        assert!(matches!(
            RestrictionArgument::from_variant(&unknown, 16),
            Err(VariantError::IndexOutOfBounds { index: 42, .. })
        ));
        // A short array leaves the C++ static_variant at its default.
        let short = Variant::Array(vec![Variant::Int64(5)]);
        assert_eq!(
            RestrictionArgument::from_variant(&short, 16).unwrap(),
            RestrictionArgument::Void
        );
        // void_t is a reflected empty struct, so it must be an object.
        let wrong_body = Variant::Array(vec![Variant::Int64(0), Variant::Int64(1)]);
        assert!(RestrictionArgument::from_variant(&wrong_body, 16).is_err());
        // Zero depth is rejected before anything is read.
        assert_eq!(
            RestrictionArgument::from_variant(&unknown, 0),
            Err(VariantError::RecursionDepthExceeded)
        );
    }

    #[test]
    fn restriction_from_variant_defaults_missing_fields() {
        let empty = Variant::Object(VariantObject::new());
        let restriction = Restriction::from_variant(&empty, 16).unwrap();
        assert_eq!(restriction, Restriction::default());
    }

    #[test]
    fn restriction_count_recurses_like_the_adder() {
        let leaf = |n| {
            Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(n),
            )
        };
        assert_eq!(leaf(1).count(), 1);
        assert_eq!(Restriction::restriction_count(&[]), 0);
        assert_eq!(Restriction::restriction_count(&[leaf(1), leaf(2)]), 2);

        // vector<restriction> with two elements: 1 + 2 = 3.
        let one_level = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::Attr,
            RestrictionArgument::VectorRestriction(vec![leaf(1), leaf(2)]),
        );
        assert_eq!(one_level.count(), 3);

        // vector<vector<restriction>>: each inner vector contributes its
        // elements, and the outer restriction itself counts once: 1 + (2 + 1).
        let two_level = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::LogicalOr,
            RestrictionArgument::VectorVectorRestriction(vec![
                vec![leaf(1), leaf(2)],
                vec![leaf(3)],
            ]),
        );
        assert_eq!(two_level.count(), 4);

        // variant_assert_argument_type: 1 + the restrictions in the pair.
        let variant = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((0, vec![leaf(1), one_level.clone()])),
        );
        assert_eq!(variant.count(), 1 + 1 + 3);

        // The sum over a list counts each nested restriction once.
        assert_eq!(Restriction::restriction_count(&[two_level, variant]), 4 + 5);
    }

    #[test]
    fn public_key_wire_and_json_forms() {
        let key = PublicKey::new([0xab; PUBLIC_KEY_SIZE]);
        assert_eq!(pack(&key).unwrap(), vec![0xab; PUBLIC_KEY_SIZE]);
        round_trip_pack(key);
        let variant = key.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "ab".repeat(PUBLIC_KEY_SIZE));
        assert_eq!(PublicKey::from_variant(&variant, 1).unwrap(), key);
        // Short hex zero-fills, odd hex uses a zero low nibble.
        let short = Variant::String("0102".to_string());
        assert_eq!(
            PublicKey::from_variant(&short, 1).unwrap().as_bytes()[..4],
            [1, 2, 0, 0]
        );
        let odd = Variant::String("abc".to_string());
        // Only complete pairs are read, like from_hex(len / 2).
        assert_eq!(
            PublicKey::from_variant(&odd, 1).unwrap().as_bytes()[..3],
            [0xab, 0, 0]
        );
        let bad = Variant::String("zz".to_string());
        assert!(PublicKey::from_variant(&bad, 1).is_err());
    }

    #[test]
    fn sha256_wire_and_json_forms() {
        let hash = Sha256::new([0x5a; SHA256_SIZE]);
        assert_eq!(pack(&hash).unwrap(), vec![0x5a; SHA256_SIZE]);
        round_trip_pack(hash);
        let variant = hash.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "5a".repeat(SHA256_SIZE));
        assert_eq!(Sha256::from_variant(&variant, 1).unwrap(), hash);
        // Short hex is zero-filled, like the C++ memset+memcpy.
        let short = Variant::String("010203".to_string());
        assert_eq!(
            Sha256::from_variant(&short, 1).unwrap().as_bytes()[..4],
            [1, 2, 3, 0]
        );
    }

    #[test]
    fn future_extension_is_a_one_alternative_static_variant() {
        let extension = FutureExtension::Void;
        assert_eq!(pack(&extension).unwrap(), vec![0x00]);
        round_trip_pack(extension);
        let variant = extension.to_variant(2).unwrap();
        let array = variant.get_array().unwrap();
        assert_eq!(array[0].as_int64().unwrap(), 0);
        assert!(array[1].get_object().unwrap().is_empty());
        assert_eq!(
            FutureExtension::from_variant(&variant, 2).unwrap(),
            extension
        );
        let unknown = Variant::Array(vec![Variant::Int64(1), Variant::Null]);
        assert!(FutureExtension::from_variant(&unknown, 2).is_err());
        let valid = Variant::Array(vec![
            Variant::Int64(0),
            Variant::Object(VariantObject::new()),
        ]);
        assert_eq!(
            FutureExtension::from_variant(&valid, 0),
            Err(VariantError::RecursionDepthExceeded)
        );
        let mut extensions = Extensions::new();
        extensions.insert(extension);
        assert_eq!(pack(&extensions).unwrap(), vec![0x01, 0x00]);
        round_trip_pack(extensions.clone());
        round_trip_variant(extensions);
    }
}
