//! Custom authorities, ported from
//! `libraries/protocol/include/graphene/protocol/custom_authority.hpp` and
//! `libraries/protocol/custom_authority.cpp`, together with the `restriction`
//! type from `restriction.hpp`/`restriction.cpp` that they serialize.
//!
//! `restriction` and its predicate evaluator live in
//! [`crate::custom_auths`]; the create and update operations carry a
//! `vector<restriction>` whose encoding is part of their wire format.
//!
//! `custom_authority_create_operation::validate` does the structural checks
//! here; the `get_restriction_predicate` construction that needs the whole
//! operation union runs in `chain-core`'s `CustomAuthorityCreateEvaluator`,
//! where the C++ call sites are dispatched.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw::{pack_size, pack_static_variant, unpack_static_variant, StaticVariant};
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use fc_io::varint::UnsignedInt;
use crate::types::config::{
    BLOCKCHAIN_PRECISION, COMMITTEE_ACCOUNT, RELAXED_COMMITTEE_ACCOUNT, TEMP_ACCOUNT,
    WITNESS_ACCOUNT,
};
use crate::types::ids::{
    AccountId, AssetId, BalanceId, CallOrderId, CommitteeMemberId, CustomAuthorityId, CustomId,
    ForceSettlementId, LimitOrderId, ProposalId, VestingBalanceId, WitnessId, WithdrawPermissionId,
    WorkerId,
};

use crate::auth::authority::Authority;
use crate::auth::compat::{
    assert_with, Asset, Extensions, FlatSet, Hash256, PublicKey, ShareType, TimePointSec, VoidT,
};

/// A `static_variant` alternative of [`RestrictionArgument`], with the tag the
/// C++ type list gives it.
macro_rules! restriction_arguments {
    ($(($index:literal, $variant:ident, $ty:ty)),* $(,)?) => {
        /// `restriction::argument_type`: the discriminated union of values a
        /// restriction can compare against.
        #[derive(Clone, Debug, PartialEq)]
        pub enum RestrictionArgument {
            $($variant($ty)),*
        }

        impl Default for RestrictionArgument {
            fn default() -> Self {
                RestrictionArgument::Void(VoidT)
            }
        }

        impl StaticVariant for RestrictionArgument {
            fn which(&self) -> u64 {
                match self {
                    $(RestrictionArgument::$variant(_) => $index),*
                }
            }

            fn pack_body<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                match self {
                    $(RestrictionArgument::$variant(value) => value.pack(stream, depth)),*
                }
            }

            fn unpack_body<R: Read + ?Sized>(
                which: u64,
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
                match which {
                    $($index => Ok(RestrictionArgument::$variant(Unpack::unpack(stream, depth)?)),)*
                    other => Err(PackError::UnknownWhich(other)),
                }
            }
        }

        impl ToVariant for RestrictionArgument {
            fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                check_max_depth(max_depth)?;
                let (which, body) = match self {
                    $(
                        RestrictionArgument::$variant(value) =>
                            ($index as u64, value.to_variant(max_depth - 1)?),
                    )*
                };
                Ok(Variant::Array(vec![Variant::Uint64(which), body]))
            }
        }

        impl FromVariant for RestrictionArgument {
            fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
                check_max_depth(max_depth)?;
                let items = value.get_array()?;
                // fc's static_variant from_variant leaves the default value
                // when the array has fewer than two elements.
                if items.len() < 2 {
                    return Ok(RestrictionArgument::default());
                }
                let which = items[0].as_uint64()?;
                match which {
                    $(
                        $index => Ok(RestrictionArgument::$variant(
                            FromVariant::from_variant(&items[1], max_depth - 1)?,
                        )),
                    )*
                    _ => Err(VariantError::BadCast {
                        from: VariantType::Array,
                        to: "restriction::argument_type",
                    }),
                }
            }
        }
    };
}

// The alternatives, in the order of
// GRAPHENE_OP_RESTRICTION_ARGUMENTS_VARIADIC in `restriction.hpp`.
restriction_arguments! {
    (0, Void, VoidT),
    (1, Bool, bool),
    (2, Int64, i64),
    (3, String, String),
    (4, TimePointSec, TimePointSec),
    (5, PublicKey, PublicKey),
    (6, Sha256, Hash256),
    (7, Account, AccountId),
    (8, Asset, AssetId),
    (9, ForceSettlement, ForceSettlementId),
    (10, CommitteeMember, CommitteeMemberId),
    (11, Witness, WitnessId),
    (12, LimitOrder, LimitOrderId),
    (13, CallOrder, CallOrderId),
    (14, Custom, CustomId),
    (15, Proposal, ProposalId),
    (16, WithdrawPermission, WithdrawPermissionId),
    (17, VestingBalance, VestingBalanceId),
    (18, Worker, WorkerId),
    (19, Balance, BalanceId),
    (20, FlatSetBool, FlatSet<bool>),
    (21, FlatSetInt64, FlatSet<i64>),
    (22, FlatSetString, FlatSet<String>),
    (23, FlatSetTimePointSec, FlatSet<TimePointSec>),
    (24, FlatSetPublicKey, FlatSet<PublicKey>),
    (25, FlatSetSha256, FlatSet<Hash256>),
    (26, FlatSetAccount, FlatSet<AccountId>),
    (27, FlatSetAsset, FlatSet<AssetId>),
    (28, FlatSetForceSettlement, FlatSet<ForceSettlementId>),
    (29, FlatSetCommitteeMember, FlatSet<CommitteeMemberId>),
    (30, FlatSetWitness, FlatSet<WitnessId>),
    (31, FlatSetLimitOrder, FlatSet<LimitOrderId>),
    (32, FlatSetCallOrder, FlatSet<CallOrderId>),
    (33, FlatSetCustom, FlatSet<CustomId>),
    (34, FlatSetProposal, FlatSet<ProposalId>),
    (35, FlatSetWithdrawPermission, FlatSet<WithdrawPermissionId>),
    (36, FlatSetVestingBalance, FlatSet<VestingBalanceId>),
    (37, FlatSetWorker, FlatSet<WorkerId>),
    (38, FlatSetBalance, FlatSet<BalanceId>),
    (39, VectorRestriction, Vec<Restriction>),
    (40, VectorVectorRestriction, Vec<Vec<Restriction>>),
    (41, VariantAssertArgument, (i64, Vec<Restriction>)),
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

/// `graphene::protocol::restriction::function_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FunctionType {
    Eq = 0,
    Ne = 1,
    Lt = 2,
    Le = 3,
    Gt = 4,
    Ge = 5,
    In = 6,
    NotIn = 7,
    HasAll = 8,
    HasNone = 9,
    Attr = 10,
    LogicalOr = 11,
    VariantAssert = 12,
    /// The sentry value with the number of different types.
    Count = 13,
}

impl FunctionType {
    pub fn value(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            FunctionType::Eq => "func_eq",
            FunctionType::Ne => "func_ne",
            FunctionType::Lt => "func_lt",
            FunctionType::Le => "func_le",
            FunctionType::Gt => "func_gt",
            FunctionType::Ge => "func_ge",
            FunctionType::In => "func_in",
            FunctionType::NotIn => "func_not_in",
            FunctionType::HasAll => "func_has_all",
            FunctionType::HasNone => "func_has_none",
            FunctionType::Attr => "func_attr",
            FunctionType::LogicalOr => "func_logical_or",
            FunctionType::VariantAssert => "func_variant_assert",
            FunctionType::Count => "FUNCTION_TYPE_COUNT",
        }
    }
}

/// `graphene::protocol::restriction`.
#[derive(Clone, Debug, PartialEq)]
pub struct Restriction {
    pub member_index: UnsignedInt,
    pub restriction_type: UnsignedInt,
    pub argument: RestrictionArgument,
    pub extensions: Extensions,
}

impl Default for Restriction {
    fn default() -> Self {
        Restriction {
            member_index: UnsignedInt(0),
            restriction_type: UnsignedInt(0),
            argument: RestrictionArgument::default(),
            extensions: Extensions::new(),
        }
    }
}

impl Restriction {
    pub fn new(
        member_index: UnsignedInt,
        restriction_type: FunctionType,
        argument: RestrictionArgument,
    ) -> Self {
        Restriction {
            member_index,
            restriction_type: UnsignedInt(restriction_type.value() as u64),
            argument,
            extensions: Extensions::new(),
        }
    }

    /// `restriction::restriction_count(const vector<restriction>&)`.
    pub fn restriction_count_of(restrictions: &[Restriction]) -> usize {
        restrictions.iter().map(Restriction::restriction_count).sum()
    }

    /// `restriction_count()`: recursive restrictions count their children
    /// plus themselves.
    pub fn restriction_count(&self) -> usize {
        match &self.argument {
            RestrictionArgument::VectorRestriction(restrictions) => {
                1 + restrictions
                    .iter()
                    .map(Restriction::restriction_count)
                    .sum::<usize>()
            }
            RestrictionArgument::VectorVectorRestriction(restrictions) => {
                1 + restrictions
                    .iter()
                    .map(|inner| {
                        inner
                            .iter()
                            .map(Restriction::restriction_count)
                            .sum::<usize>()
                    })
                    .sum::<usize>()
            }
            RestrictionArgument::VariantAssertArgument((_, restrictions)) => {
                1 + restrictions
                    .iter()
                    .map(Restriction::restriction_count)
                    .sum::<usize>()
            }
            _ => 1,
        }
    }
}

impl Pack for Restriction {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.member_index.pack(stream, child)?;
        self.restriction_type.pack(stream, child)?;
        self.argument.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for Restriction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Restriction {
            member_index: Unpack::unpack(stream, child)?,
            restriction_type: Unpack::unpack(stream, child)?,
            argument: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Restriction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("member_index", self.member_index.0.to_variant(child)?)
            .set(
                "restriction_type",
                self.restriction_type.0.to_variant(child)?,
            )
            .set("argument", self.argument.to_variant(child)?)
            .set(
                "extensions",
                self.extensions.to_variant(child)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for Restriction {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut restriction = Restriction::default();
        if let Some(member_index) = object.get("member_index") {
            restriction.member_index = UnsignedInt(u64::from_variant(member_index, child)?);
        }
        if let Some(restriction_type) = object.get("restriction_type") {
            restriction.restriction_type =
                UnsignedInt(u64::from_variant(restriction_type, child)?);
        }
        if let Some(argument) = object.get("argument") {
            restriction.argument = RestrictionArgument::from_variant(argument, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            restriction.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(restriction)
    }
}

/// `custom_authority_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomAuthorityFeeParams {
    pub basic_fee: u64,
    pub price_per_byte: u32,
}

impl Default for CustomAuthorityFeeParams {
    fn default() -> Self {
        CustomAuthorityFeeParams {
            basic_fee: BLOCKCHAIN_PRECISION,
            price_per_byte: (BLOCKCHAIN_PRECISION / 10) as u32,
        }
    }
}

impl Pack for CustomAuthorityFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.basic_fee.pack(stream, child)?;
        self.price_per_byte.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityFeeParams {
            basic_fee: Unpack::unpack(stream, child)?,
            price_per_byte: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("basic_fee", self.basic_fee.to_variant(child)?)
            .set("price_per_byte", self.price_per_byte.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = CustomAuthorityFeeParams::default();
        if let Some(fee) = object.get("basic_fee") {
            params.basic_fee = u64::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_byte") {
            params.price_per_byte = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `custom_authority_update_operation::fee_params_t`.
///
/// The C++ update operation declares its own nested `fee_params_t`, separate
/// from the create one even though the members are identical; the
/// `fee_parameters` static variant holds both, so they stay distinct types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomAuthorityUpdateFeeParams {
    pub basic_fee: u64,
    pub price_per_byte: u32,
}

impl Default for CustomAuthorityUpdateFeeParams {
    fn default() -> Self {
        CustomAuthorityUpdateFeeParams {
            basic_fee: BLOCKCHAIN_PRECISION,
            price_per_byte: (BLOCKCHAIN_PRECISION / 10) as u32,
        }
    }
}

impl Pack for CustomAuthorityUpdateFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.basic_fee.pack(stream, child)?;
        self.price_per_byte.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityUpdateFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityUpdateFeeParams {
            basic_fee: Unpack::unpack(stream, child)?,
            price_per_byte: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityUpdateFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("basic_fee", self.basic_fee.to_variant(child)?)
            .set("price_per_byte", self.price_per_byte.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityUpdateFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = CustomAuthorityUpdateFeeParams::default();
        if let Some(fee) = object.get("basic_fee") {
            params.basic_fee = u64::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_byte") {
            params.price_per_byte = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `custom_authority_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomAuthorityDeleteFeeParams {
    pub fee: u64,
}

impl Default for CustomAuthorityDeleteFeeParams {
    fn default() -> Self {
        CustomAuthorityDeleteFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

impl Pack for CustomAuthorityDeleteFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.fee.pack(stream, depth)
    }
}

impl Unpack for CustomAuthorityDeleteFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(CustomAuthorityDeleteFeeParams {
            fee: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for CustomAuthorityDeleteFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object.set("fee", self.fee.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityDeleteFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut params = CustomAuthorityDeleteFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = u64::from_variant(fee, max_depth - 1)?;
        }
        Ok(params)
    }
}

fn is_special_account(account: AccountId) -> bool {
    account == TEMP_ACCOUNT
        || account == COMMITTEE_ACCOUNT
        || account == WITNESS_ACCOUNT
        || account == RELAXED_COMMITTEE_ACCOUNT
}

fn check_not_special_account(account: AccountId, message: &str) -> Result<(), Exception> {
    assert_with(!is_special_account(account), message)
}

/// `custom_authority_create_operation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomAuthorityCreateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub enabled: bool,
    pub valid_from: TimePointSec,
    pub valid_to: TimePointSec,
    pub operation_type: UnsignedInt,
    pub auth: Authority,
    pub restrictions: Vec<Restriction>,
    pub extensions: Extensions,
}

impl CustomAuthorityCreateOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    ///
    /// The C++ ends with `get_restriction_predicate(restrictions,
    /// operation_type)`, which constructs the predicate for the restrictions
    /// and throws when they are invalid. That needs the operation union and the
    /// predicate evaluator, which live in `chain-core`, so the check runs in
    /// `CustomAuthorityCreateEvaluator` there instead.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount can not be negative")?;
        check_not_special_account(
            self.account,
            "Can not create custom authority for special accounts",
        )?;
        assert_with(
            self.valid_from < self.valid_to,
            "valid_from must be earlier than valid_to",
        )?;
        // The authentication authority can be empty, but it can not be
        // impossible to satisfy.
        assert_with(
            self.auth.address_auths.is_empty(),
            "Address authorities are not supported",
        )?;
        assert_with(
            !self.auth.is_impossible(),
            "Cannot use an imposible authority threshold",
        )?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &CustomAuthorityFeeParams) -> Result<ShareType, Exception> {
        let restrictions_size = pack_size(&self.restrictions)
            .map_err(|_| Exception::from_kind(ExceptionKind::Assert))? as u128;
        let auth_size =
            pack_size(&self.auth).map_err(|_| Exception::from_kind(ExceptionKind::Assert))?
                as u128;
        let extra = params.price_per_byte as u128 * (restrictions_size + auth_size);
        let total = params.basic_fee as u128 + extra;
        if total > i64::MAX as u128 {
            return Err(Exception::from_kind(ExceptionKind::Overflow));
        }
        Ok(total as i64)
    }
}

impl Pack for CustomAuthorityCreateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account.pack(stream, child)?;
        self.enabled.pack(stream, child)?;
        self.valid_from.pack(stream, child)?;
        self.valid_to.pack(stream, child)?;
        self.operation_type.pack(stream, child)?;
        self.auth.pack(stream, child)?;
        self.restrictions.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityCreateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityCreateOperation {
            fee: Unpack::unpack(stream, child)?,
            account: Unpack::unpack(stream, child)?,
            enabled: Unpack::unpack(stream, child)?,
            valid_from: Unpack::unpack(stream, child)?,
            valid_to: Unpack::unpack(stream, child)?,
            operation_type: Unpack::unpack(stream, child)?,
            auth: Unpack::unpack(stream, child)?,
            restrictions: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityCreateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account", self.account.to_variant(child)?)
            .set("enabled", self.enabled.to_variant(child)?)
            .set("valid_from", self.valid_from.to_variant(child)?)
            .set("valid_to", self.valid_to.to_variant(child)?)
            .set("operation_type", self.operation_type.0.to_variant(child)?)
            .set("auth", self.auth.to_variant(child)?)
            .set(
                "restrictions",
                restrictions_to_variant(&self.restrictions, child)?,
            )
            .set(
                "extensions",
                self.extensions.to_variant(child)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityCreateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = CustomAuthorityCreateOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account") {
            operation.account = AccountId::from_variant(account, child)?;
        }
        if let Some(enabled) = object.get("enabled") {
            operation.enabled = bool::from_variant(enabled, child)?;
        }
        if let Some(valid_from) = object.get("valid_from") {
            operation.valid_from = TimePointSec::from_variant(valid_from, child)?;
        }
        if let Some(valid_to) = object.get("valid_to") {
            operation.valid_to = TimePointSec::from_variant(valid_to, child)?;
        }
        if let Some(operation_type) = object.get("operation_type") {
            operation.operation_type = UnsignedInt(u64::from_variant(operation_type, child)?);
        }
        if let Some(auth) = object.get("auth") {
            operation.auth = Authority::from_variant(auth, child)?;
        }
        if let Some(restrictions) = object.get("restrictions") {
            operation.restrictions = restrictions_from_variant(restrictions, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `custom_authority_update_operation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomAuthorityUpdateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub authority_to_update: CustomAuthorityId,
    pub new_enabled: Option<bool>,
    pub new_valid_from: Option<TimePointSec>,
    pub new_valid_to: Option<TimePointSec>,
    pub new_auth: Option<Authority>,
    pub restrictions_to_remove: FlatSet<u16>,
    pub restrictions_to_add: Vec<Restriction>,
    pub extensions: Extensions,
}

impl CustomAuthorityUpdateOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount can not be negative")?;
        check_not_special_account(
            self.account,
            "Can not create custom authority for special accounts",
        )?;
        if let (Some(from), Some(to)) = (self.new_valid_from, self.new_valid_to) {
            assert_with(from < to, "valid_from must be earlier than valid_to")?;
        }
        if let Some(auth) = &self.new_auth {
            assert_with(
                !auth.is_impossible(),
                "Cannot use an impossible authority threshold",
            )?;
            assert_with(
                auth.address_auths.is_empty(),
                "Address auth is not supported",
            )?;
        }
        assert_with(
            self.new_enabled.is_some()
                || self.new_valid_from.is_some()
                || self.new_valid_to.is_some()
                || self.new_auth.is_some()
                || !self.restrictions_to_remove.is_empty()
                || !self.restrictions_to_add.is_empty(),
            "Must update something",
        )
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &CustomAuthorityFeeParams) -> Result<ShareType, Exception> {
        let mut extra = pack_size(&self.restrictions_to_add)
            .map_err(|_| Exception::from_kind(ExceptionKind::Assert))?
            as u128;
        if let Some(auth) = &self.new_auth {
            extra += pack_size(auth)
                .map_err(|_| Exception::from_kind(ExceptionKind::Assert))?
                as u128;
        }
        let total = params.basic_fee as u128 + params.price_per_byte as u128 * extra;
        if total > i64::MAX as u128 {
            return Err(Exception::from_kind(ExceptionKind::Overflow));
        }
        Ok(total as i64)
    }
}

impl Pack for CustomAuthorityUpdateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account.pack(stream, child)?;
        self.authority_to_update.pack(stream, child)?;
        self.new_enabled.pack(stream, child)?;
        self.new_valid_from.pack(stream, child)?;
        self.new_valid_to.pack(stream, child)?;
        self.new_auth.pack(stream, child)?;
        self.restrictions_to_remove.pack(stream, child)?;
        self.restrictions_to_add.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityUpdateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityUpdateOperation {
            fee: Unpack::unpack(stream, child)?,
            account: Unpack::unpack(stream, child)?,
            authority_to_update: Unpack::unpack(stream, child)?,
            new_enabled: Unpack::unpack(stream, child)?,
            new_valid_from: Unpack::unpack(stream, child)?,
            new_valid_to: Unpack::unpack(stream, child)?,
            new_auth: Unpack::unpack(stream, child)?,
            restrictions_to_remove: Unpack::unpack(stream, child)?,
            restrictions_to_add: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityUpdateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account", self.account.to_variant(child)?)
            .set(
                "authority_to_update",
                self.authority_to_update.to_variant(child)?,
            );
        // fc's reflection visitor omits an invalid optional.
        if let Some(enabled) = self.new_enabled {
            object.set("new_enabled", enabled.to_variant(child)?);
        }
        if let Some(valid_from) = self.new_valid_from {
            object.set("new_valid_from", valid_from.to_variant(child)?);
        }
        if let Some(valid_to) = self.new_valid_to {
            object.set("new_valid_to", valid_to.to_variant(child)?);
        }
        if let Some(auth) = &self.new_auth {
            object.set("new_auth", auth.to_variant(child)?);
        }
        object
            .set(
                "restrictions_to_remove",
                self.restrictions_to_remove.to_variant(child)?,
            )
            .set(
                "restrictions_to_add",
                restrictions_to_variant(&self.restrictions_to_add, child)?,
            )
            .set(
                "extensions",
                self.extensions.to_variant(child)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityUpdateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = CustomAuthorityUpdateOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account") {
            operation.account = AccountId::from_variant(account, child)?;
        }
        if let Some(id) = object.get("authority_to_update") {
            operation.authority_to_update = CustomAuthorityId::from_variant(id, child)?;
        }
        if let Some(enabled) = object.get("new_enabled") {
            operation.new_enabled = Some(bool::from_variant(enabled, child)?);
        }
        if let Some(valid_from) = object.get("new_valid_from") {
            operation.new_valid_from = Some(TimePointSec::from_variant(valid_from, child)?);
        }
        if let Some(valid_to) = object.get("new_valid_to") {
            operation.new_valid_to = Some(TimePointSec::from_variant(valid_to, child)?);
        }
        if let Some(auth) = object.get("new_auth") {
            operation.new_auth = Some(Authority::from_variant(auth, child)?);
        }
        if let Some(remove) = object.get("restrictions_to_remove") {
            operation.restrictions_to_remove = FlatSet::from_variant(remove, child)?;
        }
        if let Some(add) = object.get("restrictions_to_add") {
            operation.restrictions_to_add = restrictions_from_variant(add, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `custom_authority_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomAuthorityDeleteOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub authority_to_delete: CustomAuthorityId,
    pub extensions: Extensions,
}

impl CustomAuthorityDeleteOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount can not be negative")?;
        check_not_special_account(
            self.account,
            "Can not delete custom authority for special accounts",
        )
    }

    /// `calculate_fee(fee_params_t)`: the flat delete fee.
    pub fn calculate_fee(&self, params: &CustomAuthorityDeleteFeeParams) -> ShareType {
        params.fee as ShareType
    }
}

impl Pack for CustomAuthorityDeleteOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account.pack(stream, child)?;
        self.authority_to_delete.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityDeleteOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityDeleteOperation {
            fee: Unpack::unpack(stream, child)?,
            account: Unpack::unpack(stream, child)?,
            authority_to_delete: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityDeleteOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account", self.account.to_variant(child)?)
            .set(
                "authority_to_delete",
                self.authority_to_delete.to_variant(child)?,
            )
            .set(
                "extensions",
                self.extensions.to_variant(child)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for CustomAuthorityDeleteOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = CustomAuthorityDeleteOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account") {
            operation.account = AccountId::from_variant(account, child)?;
        }
        if let Some(id) = object.get("authority_to_delete") {
            operation.authority_to_delete = CustomAuthorityId::from_variant(id, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

fn restrictions_to_variant(
    restrictions: &[Restriction],
    max_depth: u32,
) -> Result<Variant, VariantError> {
    check_max_depth(max_depth)?;
    let child = max_depth - 1;
    let mut items = Vec::with_capacity(restrictions.len());
    for restriction in restrictions {
        items.push(restriction.to_variant(child)?);
    }
    Ok(Variant::Array(items))
}

fn restrictions_from_variant(
    value: &Variant,
    max_depth: u32,
) -> Result<Vec<Restriction>, VariantError> {
    check_max_depth(max_depth)?;
    let child = max_depth - 1;
    let items = value.get_array()?;
    let mut restrictions = Vec::with_capacity(items.len());
    for item in items {
        restrictions.push(Restriction::from_variant(item, child)?);
    }
    Ok(restrictions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AccountId;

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

    #[test]
    fn restriction_default_is_void() {
        let restriction = Restriction::default();
        assert_eq!(restriction.member_index, UnsignedInt(0));
        assert_eq!(restriction.restriction_type, UnsignedInt(0));
        assert_eq!(restriction.argument, RestrictionArgument::Void(VoidT));
        assert_eq!(restriction.extensions.len(), 0);
    }

    #[test]
    fn restriction_wire_format() {
        let restriction = Restriction::new(
            UnsignedInt(3),
            FunctionType::Eq,
            RestrictionArgument::Int64(42),
        );
        let bytes = pack(&restriction).unwrap();
        let mut expected = vec![3, 0]; // member_index, restriction_type
        expected.extend_from_slice(&[2]); // argument tag: int64_t
        expected.extend_from_slice(&42i64.to_le_bytes());
        expected.push(0); // extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<Restriction>(&bytes).unwrap(), restriction);
    }

    #[test]
    fn recursive_restrictions_round_trip() {
        let inner = Restriction::new(
            UnsignedInt(0),
            FunctionType::HasAll,
            RestrictionArgument::FlatSetAccount(
                [account(1), account(2)].into_iter().collect(),
            ),
        );
        let outer = Restriction::new(
            UnsignedInt(1),
            FunctionType::LogicalOr,
            RestrictionArgument::VectorRestriction(vec![inner.clone(), inner.clone()]),
        );
        let bytes = pack(&outer).unwrap();
        assert_eq!(unpack::<Restriction>(&bytes).unwrap(), outer);
        let variant = outer.to_variant(6).unwrap();
        assert_eq!(Restriction::from_variant(&variant, 6).unwrap(), outer);
    }

    #[test]
    fn restriction_count_recurses() {
        let leaf = Restriction::default();
        assert_eq!(leaf.restriction_count(), 1);
        let inner = Restriction::new(
            UnsignedInt(0),
            FunctionType::Eq,
            RestrictionArgument::VectorRestriction(vec![leaf.clone(), leaf.clone()]),
        );
        assert_eq!(inner.restriction_count(), 3);
        let outer = Restriction::new(
            UnsignedInt(0),
            FunctionType::Eq,
            RestrictionArgument::VariantAssertArgument((1, vec![inner.clone(), leaf.clone()])),
        );
        assert_eq!(outer.restriction_count(), 1 + 3 + 1);
        assert_eq!(
            Restriction::restriction_count_of(&[outer, inner]),
            5 + 3
        );
    }

    #[test]
    fn every_argument_alternative_round_trips() {
        let arguments = vec![
            RestrictionArgument::Void(VoidT),
            RestrictionArgument::Bool(true),
            RestrictionArgument::Int64(-9),
            RestrictionArgument::String(String::from("x")),
            RestrictionArgument::TimePointSec(TimePointSec::new(5)),
            RestrictionArgument::PublicKey(PublicKey::default()),
            RestrictionArgument::Sha256(Hash256::default()),
            RestrictionArgument::Account(account(3)),
            RestrictionArgument::Asset(AssetId::default()),
            RestrictionArgument::ForceSettlement(ForceSettlementId::default()),
            RestrictionArgument::CommitteeMember(CommitteeMemberId::default()),
            RestrictionArgument::Witness(WitnessId::default()),
            RestrictionArgument::LimitOrder(LimitOrderId::default()),
            RestrictionArgument::CallOrder(CallOrderId::default()),
            RestrictionArgument::Custom(CustomId::default()),
            RestrictionArgument::Proposal(ProposalId::default()),
            RestrictionArgument::WithdrawPermission(WithdrawPermissionId::default()),
            RestrictionArgument::VestingBalance(VestingBalanceId::default()),
            RestrictionArgument::Worker(WorkerId::default()),
            RestrictionArgument::Balance(BalanceId::default()),
            RestrictionArgument::FlatSetBool([true, false].into_iter().collect()),
            RestrictionArgument::FlatSetInt64([3, 1].into_iter().collect()),
            RestrictionArgument::FlatSetString([String::from("b")].into_iter().collect()),
            RestrictionArgument::FlatSetTimePointSec(
                [TimePointSec::new(2)].into_iter().collect(),
            ),
            RestrictionArgument::FlatSetPublicKey(FlatSet::new()),
            RestrictionArgument::FlatSetSha256(FlatSet::new()),
            RestrictionArgument::FlatSetAccount(FlatSet::new()),
            RestrictionArgument::FlatSetAsset(FlatSet::new()),
            RestrictionArgument::FlatSetForceSettlement(FlatSet::new()),
            RestrictionArgument::FlatSetCommitteeMember(FlatSet::new()),
            RestrictionArgument::FlatSetWitness(FlatSet::new()),
            RestrictionArgument::FlatSetLimitOrder(FlatSet::new()),
            RestrictionArgument::FlatSetCallOrder(FlatSet::new()),
            RestrictionArgument::FlatSetCustom(FlatSet::new()),
            RestrictionArgument::FlatSetProposal(FlatSet::new()),
            RestrictionArgument::FlatSetWithdrawPermission(FlatSet::new()),
            RestrictionArgument::FlatSetVestingBalance(FlatSet::new()),
            RestrictionArgument::FlatSetWorker(FlatSet::new()),
            RestrictionArgument::FlatSetBalance(FlatSet::new()),
            RestrictionArgument::VectorRestriction(vec![Restriction::default()]),
            RestrictionArgument::VectorVectorRestriction(vec![vec![Restriction::default()]]),
            RestrictionArgument::VariantAssertArgument((7, vec![Restriction::default()])),
        ];
        assert_eq!(arguments.len(), 42);
        for (index, argument) in arguments.iter().enumerate() {
            assert_eq!(argument.which(), index as u64, "tag {index}");
            let bytes = pack(argument).unwrap();
            assert_eq!(
                unpack::<RestrictionArgument>(&bytes).unwrap(),
                argument.clone()
            );
            let variant = argument.to_variant(6).unwrap();
            assert_eq!(
                RestrictionArgument::from_variant(&variant, 6).unwrap(),
                argument.clone()
            );
        }
    }

    #[test]
    fn create_operation_validates_its_fields() {
        let mut operation = CustomAuthorityCreateOperation {
            account: account(6),
            valid_from: TimePointSec::new(1),
            valid_to: TimePointSec::new(2),
            auth: authority(),
            ..CustomAuthorityCreateOperation::default()
        };
        operation.validate().unwrap();

        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
        operation.fee.amount = 0;

        operation.valid_to = operation.valid_from;
        assert!(operation.validate().is_err());
        operation.valid_to = TimePointSec::new(2);

        operation.auth.address_auths.insert(
            crate::types::address::Address::default(),
            1,
        );
        assert!(operation.validate().is_err());
        operation.auth.address_auths.clear();

        operation.auth.weight_threshold = 5; // impossible
        assert!(operation.validate().is_err());
        operation.auth.weight_threshold = 1;

        operation.account = TEMP_ACCOUNT;
        assert!(operation.validate().is_err());
        operation.account = COMMITTEE_ACCOUNT;
        assert!(operation.validate().is_err());
        operation.account = WITNESS_ACCOUNT;
        assert!(operation.validate().is_err());
        operation.account = RELAXED_COMMITTEE_ACCOUNT;
        assert!(operation.validate().is_err());
        operation.account = account(6);
        operation.validate().unwrap();
    }

    #[test]
    fn create_operation_fee_charges_the_restriction_and_auth_size() {
        let params = CustomAuthorityFeeParams::default();
        let mut operation = CustomAuthorityCreateOperation {
            auth: authority(),
            ..CustomAuthorityCreateOperation::default()
        };
        let base = operation.calculate_fee(&params).unwrap();
        operation.restrictions.push(Restriction::new(
            UnsignedInt(0),
            FunctionType::Eq,
            RestrictionArgument::Bool(true),
        ));
        let with_restriction = operation.calculate_fee(&params).unwrap();
        assert!(with_restriction > base);
        let expected = params.basic_fee as i64
            + params.price_per_byte as i64
                * (pack_size(&operation.restrictions).unwrap() as i64
                    + pack_size(&operation.auth).unwrap() as i64);
        assert_eq!(with_restriction, expected);
    }

    #[test]
    fn update_operation_requires_a_change_and_checks_fields() {
        let mut operation = CustomAuthorityUpdateOperation {
            account: account(6),
            ..CustomAuthorityUpdateOperation::default()
        };
        assert!(operation.validate().is_err()); // nothing to update

        operation.new_enabled = Some(true);
        operation.validate().unwrap();

        operation.new_valid_from = Some(TimePointSec::new(5));
        operation.new_valid_to = Some(TimePointSec::new(5));
        assert!(operation.validate().is_err());
        operation.new_valid_to = Some(TimePointSec::new(6));
        operation.validate().unwrap();

        operation.new_auth = Some(Authority::with_threshold(1));
        assert!(operation.validate().is_err()); // impossible (no members)
        operation.new_auth = Some(authority());
        operation.validate().unwrap();

        operation.account = WITNESS_ACCOUNT;
        assert!(operation.validate().is_err());
    }

    #[test]
    fn update_operation_fee_charges_new_auth_and_restrictions() {
        let params = CustomAuthorityFeeParams::default();
        let operation = CustomAuthorityUpdateOperation {
            new_auth: Some(authority()),
            restrictions_to_add: vec![Restriction::default()],
            ..CustomAuthorityUpdateOperation::default()
        };
        let expected = params.basic_fee as i64
            + params.price_per_byte as i64
                * (pack_size(&operation.restrictions_to_add).unwrap() as i64
                    + pack_size(&operation.new_auth.clone().unwrap()).unwrap() as i64);
        assert_eq!(operation.calculate_fee(&params).unwrap(), expected);
    }

    #[test]
    fn delete_operation_checks_the_account_and_fee() {
        let params = CustomAuthorityDeleteFeeParams::default();
        let mut operation = CustomAuthorityDeleteOperation {
            account: account(6),
            ..CustomAuthorityDeleteOperation::default()
        };
        operation.validate().unwrap();
        assert_eq!(operation.calculate_fee(&params), params.fee as i64);
        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
        operation.fee.amount = 0;
        operation.account = COMMITTEE_ACCOUNT;
        assert!(operation.validate().is_err());
    }

    #[test]
    fn operations_round_trip_with_exact_bytes() {
        let operation = CustomAuthorityCreateOperation {
            fee: asset(100),
            account: account(6),
            enabled: true,
            valid_from: TimePointSec::new(1),
            valid_to: TimePointSec::new(2),
            operation_type: UnsignedInt(5),
            auth: authority(),
            restrictions: vec![Restriction::new(
                UnsignedInt(1),
                FunctionType::Lt,
                RestrictionArgument::Int64(9),
            )],
            extensions: Extensions::new(),
        };
        let bytes = pack(&operation).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&100i64.to_le_bytes());
        expected.push(0); // asset id
        expected.push(6); // account
        expected.push(1); // enabled
        expected.extend_from_slice(&1u32.to_le_bytes());
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.push(5); // operation_type
        // auth: threshold 1, one account (id 1, weight 1)
        expected.extend_from_slice(&1u32.to_le_bytes());
        expected.extend_from_slice(&[1, 1, 1, 0, 0, 0]);
        // restrictions: one, member 1, type lt (2), argument tag 2, i64 9
        expected.push(1);
        expected.extend_from_slice(&[1, 2, 2]);
        expected.extend_from_slice(&9i64.to_le_bytes());
        expected.push(0); // restriction extensions
        expected.push(0); // operation extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<CustomAuthorityCreateOperation>(&bytes).unwrap(), operation);

        let variant = operation.to_variant(6).unwrap();
        assert_eq!(
            CustomAuthorityCreateOperation::from_variant(&variant, 6).unwrap(),
            operation
        );
    }
}
