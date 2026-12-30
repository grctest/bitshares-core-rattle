//! Chain-wide consensus parameters, ported from
//! `libraries/protocol/include/graphene/protocol/chain_parameters.hpp` and
//! `libraries/protocol/chain_parameters.cpp`.
//!
//! [`ChainParameters`] is the protocol's `chain_parameters`: the fee schedule
//! plus the limits that witnesses and committee members vote on. The C++
//! keeps the schedule behind a `shared_ptr<const fee_schedule>` only to break
//! a cycle with the operations; nothing in this workspace forms that cycle,
//! so the port owns a plain [`FeeSchedule`].
//!
//! ## Serialization quirks
//!
//! `witness_pay_vesting_seconds` is a member of the C++ struct but is missing
//! from its `FC_REFLECT` list, so it is neither packed nor written to JSON.
//! A value that is unpacked therefore keeps the default from the member
//! initializer, `GRAPHENE_DEFAULT_WITNESS_PAY_VESTING_SECONDS`, whatever the
//! source value was. [`ChainParameters`]'s `Pack`, `Unpack`, `ToVariant` and
//! `FromVariant` keep that behavior on purpose.
//!
//! `chain_parameters::extensions` is an `extension<ext>`: only the optional
//! members that are set are written, each preceded by its field index (see
//! [`crate::asset::ext`]).
//!
//! ## Errors
//!
//! [`ChainParameters::validate`] is the C++ `validate()`, which throws
//! `fc::assert_exception`s; here it returns [`Exception`].

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;
use crate::asset::asset::ShareType;
use crate::asset::ext::{Extension, ExtensionValue};
use crate::asset::fee_schedule::FeeSchedule;
use crate::types::config::{
    DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS, DEFAULT_ACCOUNTS_PER_FEE_SCALE, DEFAULT_BLOCK_INTERVAL,
    DEFAULT_BURN_PERCENT_OF_FEE, DEFAULT_CASHBACK_VESTING_PERIOD_SEC,
    DEFAULT_CASHBACK_VESTING_THRESHOLD, DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC,
    DEFAULT_FEE_LIQUIDATION_THRESHOLD, DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE,
    DEFAULT_MAINTENANCE_INTERVAL, DEFAULT_MAINTENANCE_SKIP_SLOTS, DEFAULT_MAX_ASSERT_OPCODE,
    DEFAULT_MAX_ASSET_FEED_PUBLISHERS, DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES,
    DEFAULT_MAX_AUTHORITY_MEMBERSHIP, DEFAULT_MAX_BLOCK_SIZE, DEFAULT_MAX_COMMITTEE,
    DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT, DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT_OP,
    DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS, DEFAULT_MAX_CUSTOM_AUTHORITY_RESTRICTIONS,
    DEFAULT_MAX_PROPOSAL_LIFETIME_SEC, DEFAULT_MAX_TIME_UNTIL_EXPIRATION,
    DEFAULT_MAX_TRANSACTION_SIZE, DEFAULT_MAX_WITNESSES, DEFAULT_NETWORK_PERCENT_OF_FEE,
    DEFAULT_WITNESS_PAY_PER_BLOCK, DEFAULT_WITNESS_PAY_VESTING_SECONDS,
    DEFAULT_WORKER_BUDGET_PER_DAY, HUNDRED_PERCENT, MAX_BLOCK_INTERVAL, MAX_SIG_CHECK_DEPTH,
    MIN_BLOCK_INTERVAL, MIN_BLOCK_SIZE_LIMIT, MIN_TRANSACTION_SIZE_LIMIT,
};

/// The C++ `FC_ASSERT` failure: an `fc::assert_exception`.
fn assert_exception(message: impl Into<String>) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// `graphene::protocol::htlc_options`.
///
/// The C++ members have no initializers, so a default-constructed value is
/// uninitialized there; the port uses zero, which is also what the reflected
/// unpack assigns to fields missing from the input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtlcOptions {
    /// `max_timeout_secs`.
    pub max_timeout_secs: u32,
    /// `max_preimage_size`.
    pub max_preimage_size: u32,
}

impl Pack for HtlcOptions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.max_timeout_secs.pack(stream, child)?;
        self.max_preimage_size.pack(stream, child)
    }
}

impl Unpack for HtlcOptions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(HtlcOptions {
            max_timeout_secs: Unpack::unpack(stream, child)?,
            max_preimage_size: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for HtlcOptions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push(
            "max_timeout_secs",
            self.max_timeout_secs.to_variant(max_depth - 1)?,
        );
        object.push(
            "max_preimage_size",
            self.max_preimage_size.to_variant(max_depth - 1)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for HtlcOptions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = HtlcOptions::default();
        if let Some(item) = object.get("max_timeout_secs") {
            result.max_timeout_secs = u32::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("max_preimage_size") {
            result.max_preimage_size = u32::from_variant(item, max_depth - 1)?;
        }
        Ok(result)
    }
}

/// `graphene::protocol::custom_authority_options_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomAuthorityOptions {
    /// `max_custom_authority_lifetime_seconds`.
    pub max_custom_authority_lifetime_seconds: u32,
    /// `max_custom_authorities_per_account`.
    pub max_custom_authorities_per_account: u32,
    /// `max_custom_authorities_per_account_op`.
    pub max_custom_authorities_per_account_op: u32,
    /// `max_custom_authority_restrictions`.
    pub max_custom_authority_restrictions: u32,
}

impl Default for CustomAuthorityOptions {
    /// The C++ member initializers from `config.hpp`.
    fn default() -> Self {
        CustomAuthorityOptions {
            max_custom_authority_lifetime_seconds:
                DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS,
            max_custom_authorities_per_account: DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT,
            max_custom_authorities_per_account_op:
                DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT_OP,
            max_custom_authority_restrictions: DEFAULT_MAX_CUSTOM_AUTHORITY_RESTRICTIONS,
        }
    }
}

impl Pack for CustomAuthorityOptions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.max_custom_authority_lifetime_seconds.pack(stream, child)?;
        self.max_custom_authorities_per_account.pack(stream, child)?;
        self.max_custom_authorities_per_account_op.pack(stream, child)?;
        self.max_custom_authority_restrictions.pack(stream, child)
    }
}

impl Unpack for CustomAuthorityOptions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CustomAuthorityOptions {
            max_custom_authority_lifetime_seconds: Unpack::unpack(stream, child)?,
            max_custom_authorities_per_account: Unpack::unpack(stream, child)?,
            max_custom_authorities_per_account_op: Unpack::unpack(stream, child)?,
            max_custom_authority_restrictions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CustomAuthorityOptions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push(
            "max_custom_authority_lifetime_seconds",
            self.max_custom_authority_lifetime_seconds.to_variant(depth)?,
        );
        object.push(
            "max_custom_authorities_per_account",
            self.max_custom_authorities_per_account.to_variant(depth)?,
        );
        object.push(
            "max_custom_authorities_per_account_op",
            self.max_custom_authorities_per_account_op.to_variant(depth)?,
        );
        object.push(
            "max_custom_authority_restrictions",
            self.max_custom_authority_restrictions.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for CustomAuthorityOptions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = CustomAuthorityOptions::default();
        if let Some(item) = object.get("max_custom_authority_lifetime_seconds") {
            result.max_custom_authority_lifetime_seconds =
                u32::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("max_custom_authorities_per_account") {
            result.max_custom_authorities_per_account = u32::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("max_custom_authorities_per_account_op") {
            result.max_custom_authorities_per_account_op =
                u32::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("max_custom_authority_restrictions") {
            result.max_custom_authority_restrictions =
                u32::from_variant(item, max_depth - 1)?;
        }
        Ok(result)
    }
}

/// `chain_parameters::ext`: the optional extension members, in `FC_REFLECT`
/// order, which is also the field-index order of the [`Extension`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainParametersExt {
    /// `updatable_htlc_options`, field 0.
    pub updatable_htlc_options: Option<HtlcOptions>,
    /// `custom_authority_options`, field 1.
    pub custom_authority_options: Option<CustomAuthorityOptions>,
    /// `market_fee_network_percent`, field 2.
    pub market_fee_network_percent: Option<u16>,
    /// `maker_fee_discount_percent`, field 3.
    pub maker_fee_discount_percent: Option<u16>,
}

impl ExtensionValue for ChainParametersExt {
    const FIELD_NAMES: &'static [&'static str] = &[
        "updatable_htlc_options",
        "custom_authority_options",
        "market_fee_network_percent",
        "maker_fee_discount_percent",
    ];

    fn field_is_valid(&self, index: usize) -> bool {
        match index {
            0 => self.updatable_htlc_options.is_some(),
            1 => self.custom_authority_options.is_some(),
            2 => self.market_fee_network_percent.is_some(),
            3 => self.maker_fee_discount_percent.is_some(),
            _ => false,
        }
    }

    fn field_pack<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            0 => {
                if let Some(value) = &self.updatable_htlc_options {
                    UnsignedInt(0).pack(stream, depth)?;
                    value.pack(stream, depth)?;
                }
            }
            1 => {
                if let Some(value) = &self.custom_authority_options {
                    UnsignedInt(1).pack(stream, depth)?;
                    value.pack(stream, depth)?;
                }
            }
            2 => {
                if let Some(value) = self.market_fee_network_percent {
                    UnsignedInt(2).pack(stream, depth)?;
                    value.pack(stream, depth)?;
                }
            }
            3 => {
                if let Some(value) = self.maker_fee_discount_percent {
                    UnsignedInt(3).pack(stream, depth)?;
                    value.pack(stream, depth)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn field_unpack<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            0 => self.updatable_htlc_options = Some(Unpack::unpack(stream, depth)?),
            1 => self.custom_authority_options = Some(Unpack::unpack(stream, depth)?),
            2 => self.market_fee_network_percent = Some(Unpack::unpack(stream, depth)?),
            3 => self.maker_fee_discount_percent = Some(Unpack::unpack(stream, depth)?),
            _ => {}
        }
        Ok(())
    }

    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        match index {
            0 => self.updatable_htlc_options.to_variant(max_depth).map(Some),
            1 => self.custom_authority_options.to_variant(max_depth).map(Some),
            2 => self.market_fee_network_percent.to_variant(max_depth).map(Some),
            3 => self.maker_fee_discount_percent.to_variant(max_depth).map(Some),
            _ => Ok(None),
        }
    }

    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        match index {
            0 => self.updatable_htlc_options = Some(FromVariant::from_variant(value, max_depth)?),
            1 => self.custom_authority_options = Some(FromVariant::from_variant(value, max_depth)?),
            2 => self.market_fee_network_percent = Some(u16::from_variant(value, max_depth)?),
            3 => self.maker_fee_discount_percent = Some(u16::from_variant(value, max_depth)?),
            _ => {}
        }
        Ok(())
    }
}

impl Pack for ChainParametersExt {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.updatable_htlc_options.pack(stream, child)?;
        self.custom_authority_options.pack(stream, child)?;
        self.market_fee_network_percent.pack(stream, child)?;
        self.maker_fee_discount_percent.pack(stream, child)
    }
}

impl Unpack for ChainParametersExt {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ChainParametersExt {
            updatable_htlc_options: Unpack::unpack(stream, child)?,
            custom_authority_options: Unpack::unpack(stream, child)?,
            market_fee_network_percent: Unpack::unpack(stream, child)?,
            maker_fee_discount_percent: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for ChainParametersExt {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push(
            "updatable_htlc_options",
            self.updatable_htlc_options.to_variant(depth)?,
        );
        object.push(
            "custom_authority_options",
            self.custom_authority_options.to_variant(depth)?,
        );
        object.push(
            "market_fee_network_percent",
            self.market_fee_network_percent.to_variant(depth)?,
        );
        object.push(
            "maker_fee_discount_percent",
            self.maker_fee_discount_percent.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for ChainParametersExt {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = ChainParametersExt::default();
        if let Some(item) = object.get("updatable_htlc_options") {
            result.updatable_htlc_options = Some(HtlcOptions::from_variant(item, max_depth - 1)?);
        }
        if let Some(item) = object.get("custom_authority_options") {
            result.custom_authority_options =
                Some(CustomAuthorityOptions::from_variant(item, max_depth - 1)?);
        }
        if let Some(item) = object.get("market_fee_network_percent") {
            result.market_fee_network_percent = Some(u16::from_variant(item, max_depth - 1)?);
        }
        if let Some(item) = object.get("maker_fee_discount_percent") {
            result.maker_fee_discount_percent = Some(u16::from_variant(item, max_depth - 1)?);
        }
        Ok(result)
    }
}

/// `graphene::protocol::chain_parameters`.
///
/// The C++ copy constructor and assignment deep-copy the fee schedule and then
/// copy every member; `Clone` is that copy. The move constructor and move
/// assignment only move the `shared_ptr`, which Rust ownership does implicitly,
/// so there is nothing separate to port for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainParameters {
    /// `current_fees`: the fee schedule. The C++ holds a
    /// `shared_ptr<const fee_schedule>`; this is the same schedule, owned.
    pub current_fees: FeeSchedule,
    /// `block_interval`: seconds between blocks.
    pub block_interval: u8,
    /// `maintenance_interval`: seconds between maintenance events.
    pub maintenance_interval: u32,
    /// `maintenance_skip_slots`: block intervals skipped at maintenance.
    pub maintenance_skip_slots: u8,
    /// `committee_proposal_review_period`: seconds a committee proposal must
    /// wait before it can be signed.
    pub committee_proposal_review_period: u32,
    /// `maximum_transaction_size`: bytes.
    pub maximum_transaction_size: u32,
    /// `maximum_block_size`: bytes.
    pub maximum_block_size: u32,
    /// `maximum_time_until_expiration`: seconds.
    pub maximum_time_until_expiration: u32,
    /// `maximum_proposal_lifetime`: seconds.
    pub maximum_proposal_lifetime: u32,
    /// `maximum_asset_whitelist_authorities`.
    pub maximum_asset_whitelist_authorities: u8,
    /// `maximum_asset_feed_publishers`.
    pub maximum_asset_feed_publishers: u8,
    /// `maximum_witness_count`.
    pub maximum_witness_count: u16,
    /// `maximum_committee_count`.
    pub maximum_committee_count: u16,
    /// `maximum_authority_membership`.
    pub maximum_authority_membership: u16,
    /// `reserve_percent_of_fee`.
    pub reserve_percent_of_fee: u16,
    /// `network_percent_of_fee`.
    pub network_percent_of_fee: u16,
    /// `lifetime_referrer_percent_of_fee`.
    pub lifetime_referrer_percent_of_fee: u16,
    /// `cashback_vesting_period_seconds`.
    pub cashback_vesting_period_seconds: u32,
    /// `cashback_vesting_threshold`.
    pub cashback_vesting_threshold: ShareType,
    /// `count_non_member_votes`.
    pub count_non_member_votes: bool,
    /// `allow_non_member_whitelists`.
    pub allow_non_member_whitelists: bool,
    /// `witness_pay_per_block`.
    pub witness_pay_per_block: ShareType,
    /// `witness_pay_vesting_seconds`.
    ///
    /// Not in the C++ `FC_REFLECT` list: it is neither packed nor written to
    /// JSON, and unpacking keeps the default. See the module docs.
    pub witness_pay_vesting_seconds: u32,
    /// `worker_budget_per_day`.
    pub worker_budget_per_day: ShareType,
    /// `max_predicate_opcode`.
    pub max_predicate_opcode: u16,
    /// `fee_liquidation_threshold`.
    pub fee_liquidation_threshold: ShareType,
    /// `accounts_per_fee_scale`.
    pub accounts_per_fee_scale: u16,
    /// `account_fee_scale_bitshifts`.
    pub account_fee_scale_bitshifts: u8,
    /// `max_authority_depth`.
    pub max_authority_depth: u8,
    /// `extensions`.
    pub extensions: Extension<ChainParametersExt>,
}

impl Default for ChainParameters {
    /// The C++ default constructor: it only creates `current_fees`; every
    /// other member takes its initializer, and `extensions` is empty.
    fn default() -> Self {
        ChainParameters {
            current_fees: FeeSchedule::default(),
            block_interval: DEFAULT_BLOCK_INTERVAL as u8,
            maintenance_interval: DEFAULT_MAINTENANCE_INTERVAL,
            maintenance_skip_slots: DEFAULT_MAINTENANCE_SKIP_SLOTS as u8,
            committee_proposal_review_period: DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC,
            maximum_transaction_size: DEFAULT_MAX_TRANSACTION_SIZE as u32,
            maximum_block_size: DEFAULT_MAX_BLOCK_SIZE as u32,
            maximum_time_until_expiration: DEFAULT_MAX_TIME_UNTIL_EXPIRATION,
            maximum_proposal_lifetime: DEFAULT_MAX_PROPOSAL_LIFETIME_SEC,
            maximum_asset_whitelist_authorities: DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES as u8,
            maximum_asset_feed_publishers: DEFAULT_MAX_ASSET_FEED_PUBLISHERS as u8,
            maximum_witness_count: DEFAULT_MAX_WITNESSES as u16,
            maximum_committee_count: DEFAULT_MAX_COMMITTEE as u16,
            maximum_authority_membership: DEFAULT_MAX_AUTHORITY_MEMBERSHIP as u16,
            reserve_percent_of_fee: DEFAULT_BURN_PERCENT_OF_FEE as u16,
            network_percent_of_fee: DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
            lifetime_referrer_percent_of_fee: DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE as u16,
            cashback_vesting_period_seconds: DEFAULT_CASHBACK_VESTING_PERIOD_SEC,
            cashback_vesting_threshold: Safe::new(DEFAULT_CASHBACK_VESTING_THRESHOLD),
            count_non_member_votes: true,
            allow_non_member_whitelists: false,
            witness_pay_per_block: Safe::new(DEFAULT_WITNESS_PAY_PER_BLOCK),
            witness_pay_vesting_seconds: DEFAULT_WITNESS_PAY_VESTING_SECONDS,
            worker_budget_per_day: Safe::new(DEFAULT_WORKER_BUDGET_PER_DAY),
            max_predicate_opcode: DEFAULT_MAX_ASSERT_OPCODE as u16,
            fee_liquidation_threshold: Safe::new(DEFAULT_FEE_LIQUIDATION_THRESHOLD),
            accounts_per_fee_scale: DEFAULT_ACCOUNTS_PER_FEE_SCALE as u16,
            account_fee_scale_bitshifts: DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS as u8,
            max_authority_depth: MAX_SIG_CHECK_DEPTH as u8,
            extensions: Extension::new(),
        }
    }
}

impl ChainParameters {
    /// A default value, like the C++ default constructor.
    pub fn new() -> Self {
        ChainParameters::default()
    }

    /// `get_current_fees()`. The C++ asserts the pointer is not null; an owned
    /// schedule is always valid, so there is nothing to check.
    pub fn get_current_fees(&self) -> &FeeSchedule {
        &self.current_fees
    }

    /// `get_mutable_fees()`. The C++ `const_cast`s the `shared_ptr<const T>`;
    /// here the borrow is checked.
    pub fn get_mutable_fees(&mut self) -> &mut FeeSchedule {
        &mut self.current_fees
    }

    /// `validate()`: the C++ assertions, in the same order.
    ///
    /// The last lifetime check subtracts two `uint32_t` in the C++, so a
    /// review period larger than the proposal lifetime wraps around and
    /// passes; the port keeps that behavior with `wrapping_sub`.
    pub fn validate(&self) -> Result<(), Exception> {
        self.current_fees.validate();

        if self.reserve_percent_of_fee > HUNDRED_PERCENT as u16 {
            return Err(assert_exception("reserve_percent_of_fee can not exceed 100%"));
        }
        if self.network_percent_of_fee > HUNDRED_PERCENT as u16 {
            return Err(assert_exception("network_percent_of_fee can not exceed 100%"));
        }
        if self.lifetime_referrer_percent_of_fee > HUNDRED_PERCENT as u16 {
            return Err(assert_exception(
                "lifetime_referrer_percent_of_fee can not exceed 100%",
            ));
        }
        if u32::from(self.network_percent_of_fee) + u32::from(self.lifetime_referrer_percent_of_fee)
            > HUNDRED_PERCENT as u32
        {
            return Err(assert_exception(
                "network_percent_of_fee plus lifetime_referrer_percent_of_fee can not exceed 100%",
            ));
        }

        if self.block_interval < MIN_BLOCK_INTERVAL as u8 {
            return Err(assert_exception("block_interval is below the minimum"));
        }
        if self.block_interval > MAX_BLOCK_INTERVAL as u8 {
            return Err(assert_exception("block_interval is above the maximum"));
        }
        // Kept from the C++, where it is already implied by the minimum.
        if self.block_interval == 0 {
            return Err(assert_exception("block_interval must be positive"));
        }
        if self.maintenance_interval <= u32::from(self.block_interval) {
            return Err(assert_exception(
                "Maintenance interval must be longer than block interval",
            ));
        }
        if self.maintenance_interval % u32::from(self.block_interval) != 0 {
            return Err(assert_exception(
                "Maintenance interval must be a multiple of block interval",
            ));
        }
        if (self.maximum_transaction_size as usize) < MIN_TRANSACTION_SIZE_LIMIT {
            return Err(assert_exception("Transaction size limit is too low"));
        }
        if (self.maximum_block_size as usize) < MIN_BLOCK_SIZE_LIMIT {
            return Err(assert_exception("Block size limit is too low"));
        }
        if self.maximum_time_until_expiration <= u32::from(self.block_interval) {
            return Err(assert_exception(
                "Maximum transaction expiration time must be greater than a block interval",
            ));
        }
        if self
            .maximum_proposal_lifetime
            .wrapping_sub(self.committee_proposal_review_period)
            <= u32::from(self.block_interval)
        {
            return Err(assert_exception(
                "Committee proposal review period must be less than the maximum proposal lifetime",
            ));
        }
        if let Some(market_fee_network_percent) = self.extensions.value.market_fee_network_percent {
            // GRAPHENE_100_PERCENT is 10000, so 3000 is 30%.
            if market_fee_network_percent > 3_000 {
                return Err(assert_exception(
                    "The market_fee_network_percent parameter can not exceed 30%",
                ));
            }
        }
        if let Some(maker_fee_discount_percent) = self.extensions.value.maker_fee_discount_percent {
            if maker_fee_discount_percent > HUNDRED_PERCENT as u16 {
                return Err(assert_exception(
                    "The maker_fee_discount_percent parameter can not exceed 100%",
                ));
            }
        }
        Ok(())
    }

    /// If `market_fee_network_percent` is set, its value, else 0.
    pub fn get_market_fee_network_percent(&self) -> u16 {
        self.extensions
            .value
            .market_fee_network_percent
            .unwrap_or(0)
    }

    /// If `maker_fee_discount_percent` is set, its value, else 0.
    pub fn get_maker_fee_discount_percent(&self) -> u16 {
        self.extensions
            .value
            .maker_fee_discount_percent
            .unwrap_or(0)
    }
}

impl Pack for ChainParameters {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.current_fees.pack(stream, child)?;
        self.block_interval.pack(stream, child)?;
        self.maintenance_interval.pack(stream, child)?;
        self.maintenance_skip_slots.pack(stream, child)?;
        self.committee_proposal_review_period.pack(stream, child)?;
        self.maximum_transaction_size.pack(stream, child)?;
        self.maximum_block_size.pack(stream, child)?;
        self.maximum_time_until_expiration.pack(stream, child)?;
        self.maximum_proposal_lifetime.pack(stream, child)?;
        self.maximum_asset_whitelist_authorities.pack(stream, child)?;
        self.maximum_asset_feed_publishers.pack(stream, child)?;
        self.maximum_witness_count.pack(stream, child)?;
        self.maximum_committee_count.pack(stream, child)?;
        self.maximum_authority_membership.pack(stream, child)?;
        self.reserve_percent_of_fee.pack(stream, child)?;
        self.network_percent_of_fee.pack(stream, child)?;
        self.lifetime_referrer_percent_of_fee.pack(stream, child)?;
        self.cashback_vesting_period_seconds.pack(stream, child)?;
        self.cashback_vesting_threshold.get().pack(stream, child)?;
        self.count_non_member_votes.pack(stream, child)?;
        self.allow_non_member_whitelists.pack(stream, child)?;
        self.witness_pay_per_block.get().pack(stream, child)?;
        // witness_pay_vesting_seconds is not reflected, so it is not packed.
        self.worker_budget_per_day.get().pack(stream, child)?;
        self.max_predicate_opcode.pack(stream, child)?;
        self.fee_liquidation_threshold.get().pack(stream, child)?;
        self.accounts_per_fee_scale.pack(stream, child)?;
        self.account_fee_scale_bitshifts.pack(stream, child)?;
        self.max_authority_depth.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for ChainParameters {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        // Start from the default so that witness_pay_vesting_seconds keeps its
        // member initializer, exactly like the C++ reflected unpack.
        let mut result = ChainParameters::default();
        result.current_fees = Unpack::unpack(stream, child)?;
        result.block_interval = Unpack::unpack(stream, child)?;
        result.maintenance_interval = Unpack::unpack(stream, child)?;
        result.maintenance_skip_slots = Unpack::unpack(stream, child)?;
        result.committee_proposal_review_period = Unpack::unpack(stream, child)?;
        result.maximum_transaction_size = Unpack::unpack(stream, child)?;
        result.maximum_block_size = Unpack::unpack(stream, child)?;
        result.maximum_time_until_expiration = Unpack::unpack(stream, child)?;
        result.maximum_proposal_lifetime = Unpack::unpack(stream, child)?;
        result.maximum_asset_whitelist_authorities = Unpack::unpack(stream, child)?;
        result.maximum_asset_feed_publishers = Unpack::unpack(stream, child)?;
        result.maximum_witness_count = Unpack::unpack(stream, child)?;
        result.maximum_committee_count = Unpack::unpack(stream, child)?;
        result.maximum_authority_membership = Unpack::unpack(stream, child)?;
        result.reserve_percent_of_fee = Unpack::unpack(stream, child)?;
        result.network_percent_of_fee = Unpack::unpack(stream, child)?;
        result.lifetime_referrer_percent_of_fee = Unpack::unpack(stream, child)?;
        result.cashback_vesting_period_seconds = Unpack::unpack(stream, child)?;
        result.cashback_vesting_threshold = Safe::new(Unpack::unpack(stream, child)?);
        result.count_non_member_votes = Unpack::unpack(stream, child)?;
        result.allow_non_member_whitelists = Unpack::unpack(stream, child)?;
        result.witness_pay_per_block = Safe::new(Unpack::unpack(stream, child)?);
        // witness_pay_vesting_seconds is not reflected: its default stays.
        result.worker_budget_per_day = Safe::new(Unpack::unpack(stream, child)?);
        result.max_predicate_opcode = Unpack::unpack(stream, child)?;
        result.fee_liquidation_threshold = Safe::new(Unpack::unpack(stream, child)?);
        result.accounts_per_fee_scale = Unpack::unpack(stream, child)?;
        result.account_fee_scale_bitshifts = Unpack::unpack(stream, child)?;
        result.max_authority_depth = Unpack::unpack(stream, child)?;
        result.extensions = Unpack::unpack(stream, child)?;
        Ok(result)
    }
}

impl ToVariant for ChainParameters {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("current_fees", self.current_fees.to_variant(depth)?);
        object.push("block_interval", self.block_interval.to_variant(depth)?);
        object.push("maintenance_interval", self.maintenance_interval.to_variant(depth)?);
        object.push("maintenance_skip_slots", self.maintenance_skip_slots.to_variant(depth)?);
        object.push(
            "committee_proposal_review_period",
            self.committee_proposal_review_period.to_variant(depth)?,
        );
        object.push(
            "maximum_transaction_size",
            self.maximum_transaction_size.to_variant(depth)?,
        );
        object.push("maximum_block_size", self.maximum_block_size.to_variant(depth)?);
        object.push(
            "maximum_time_until_expiration",
            self.maximum_time_until_expiration.to_variant(depth)?,
        );
        object.push(
            "maximum_proposal_lifetime",
            self.maximum_proposal_lifetime.to_variant(depth)?,
        );
        object.push(
            "maximum_asset_whitelist_authorities",
            self.maximum_asset_whitelist_authorities.to_variant(depth)?,
        );
        object.push(
            "maximum_asset_feed_publishers",
            self.maximum_asset_feed_publishers.to_variant(depth)?,
        );
        object.push(
            "maximum_witness_count",
            self.maximum_witness_count.to_variant(depth)?,
        );
        object.push(
            "maximum_committee_count",
            self.maximum_committee_count.to_variant(depth)?,
        );
        object.push(
            "maximum_authority_membership",
            self.maximum_authority_membership.to_variant(depth)?,
        );
        object.push(
            "reserve_percent_of_fee",
            self.reserve_percent_of_fee.to_variant(depth)?,
        );
        object.push(
            "network_percent_of_fee",
            self.network_percent_of_fee.to_variant(depth)?,
        );
        object.push(
            "lifetime_referrer_percent_of_fee",
            self.lifetime_referrer_percent_of_fee.to_variant(depth)?,
        );
        object.push(
            "cashback_vesting_period_seconds",
            self.cashback_vesting_period_seconds.to_variant(depth)?,
        );
        object.push(
            "cashback_vesting_threshold",
            Variant::Int64(self.cashback_vesting_threshold.get()),
        );
        object.push(
            "count_non_member_votes",
            self.count_non_member_votes.to_variant(depth)?,
        );
        object.push(
            "allow_non_member_whitelists",
            self.allow_non_member_whitelists.to_variant(depth)?,
        );
        object.push(
            "witness_pay_per_block",
            Variant::Int64(self.witness_pay_per_block.get()),
        );
        // witness_pay_vesting_seconds is not reflected, so it is not written.
        object.push(
            "worker_budget_per_day",
            Variant::Int64(self.worker_budget_per_day.get()),
        );
        object.push("max_predicate_opcode", self.max_predicate_opcode.to_variant(depth)?);
        object.push(
            "fee_liquidation_threshold",
            Variant::Int64(self.fee_liquidation_threshold.get()),
        );
        object.push(
            "accounts_per_fee_scale",
            self.accounts_per_fee_scale.to_variant(depth)?,
        );
        object.push(
            "account_fee_scale_bitshifts",
            self.account_fee_scale_bitshifts.to_variant(depth)?,
        );
        object.push("max_authority_depth", self.max_authority_depth.to_variant(depth)?);
        object.push("extensions", self.extensions.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for ChainParameters {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        // Missing members keep the default, as in the C++ reflected
        // `from_variant`, and unknown members are ignored.
        let mut result = ChainParameters::default();
        if let Some(item) = object.get("current_fees") {
            result.current_fees = FeeSchedule::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("block_interval") {
            result.block_interval = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maintenance_interval") {
            result.maintenance_interval = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maintenance_skip_slots") {
            result.maintenance_skip_slots = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("committee_proposal_review_period") {
            result.committee_proposal_review_period = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_transaction_size") {
            result.maximum_transaction_size = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_block_size") {
            result.maximum_block_size = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_time_until_expiration") {
            result.maximum_time_until_expiration = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_proposal_lifetime") {
            result.maximum_proposal_lifetime = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_asset_whitelist_authorities") {
            result.maximum_asset_whitelist_authorities = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_asset_feed_publishers") {
            result.maximum_asset_feed_publishers = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_witness_count") {
            result.maximum_witness_count = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_committee_count") {
            result.maximum_committee_count = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("maximum_authority_membership") {
            result.maximum_authority_membership = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("reserve_percent_of_fee") {
            result.reserve_percent_of_fee = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("network_percent_of_fee") {
            result.network_percent_of_fee = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("lifetime_referrer_percent_of_fee") {
            result.lifetime_referrer_percent_of_fee = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("cashback_vesting_period_seconds") {
            result.cashback_vesting_period_seconds = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("cashback_vesting_threshold") {
            result.cashback_vesting_threshold = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("count_non_member_votes") {
            result.count_non_member_votes = bool::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("allow_non_member_whitelists") {
            result.allow_non_member_whitelists = bool::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("witness_pay_per_block") {
            result.witness_pay_per_block = Safe::new(i64::from_variant(item, depth)?);
        }
        // witness_pay_vesting_seconds is not reflected: it keeps the default.
        if let Some(item) = object.get("worker_budget_per_day") {
            result.worker_budget_per_day = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("max_predicate_opcode") {
            result.max_predicate_opcode = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("fee_liquidation_threshold") {
            result.fee_liquidation_threshold = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("accounts_per_fee_scale") {
            result.accounts_per_fee_scale = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("account_fee_scale_bitshifts") {
            result.account_fee_scale_bitshifts = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("max_authority_depth") {
            result.max_authority_depth = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("extensions") {
            result.extensions = Extension::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn share(value: i64) -> ShareType {
        Safe::new(value)
    }

    fn custom_authority_options() -> CustomAuthorityOptions {
        CustomAuthorityOptions {
            max_custom_authority_lifetime_seconds: 11,
            max_custom_authorities_per_account: 12,
            max_custom_authorities_per_account_op: 13,
            max_custom_authority_restrictions: 14,
        }
    }

    fn all_extensions() -> ChainParametersExt {
        ChainParametersExt {
            updatable_htlc_options: Some(HtlcOptions {
                max_timeout_secs: 0x0102_0304,
                max_preimage_size: 5,
            }),
            custom_authority_options: Some(custom_authority_options()),
            market_fee_network_percent: Some(0x1234),
            maker_fee_discount_percent: Some(7),
        }
    }

    #[test]
    fn defaults_match_the_cpp_member_initializers() {
        let params = ChainParameters::default();
        assert_eq!(params.current_fees, FeeSchedule::default());
        assert_eq!(params.block_interval, 5);
        assert_eq!(params.maintenance_interval, 86_400);
        assert_eq!(params.maintenance_skip_slots, 3);
        assert_eq!(params.committee_proposal_review_period, 1_209_600);
        assert_eq!(params.maximum_transaction_size, 2_048);
        assert_eq!(params.maximum_block_size, 2_000_000);
        assert_eq!(params.maximum_time_until_expiration, 86_400);
        assert_eq!(params.maximum_proposal_lifetime, 2_419_200);
        assert_eq!(params.maximum_asset_whitelist_authorities, 10);
        assert_eq!(params.maximum_asset_feed_publishers, 10);
        assert_eq!(params.maximum_witness_count, 1001);
        assert_eq!(params.maximum_committee_count, 1001);
        assert_eq!(params.maximum_authority_membership, 10);
        assert_eq!(params.reserve_percent_of_fee, 2_000);
        assert_eq!(params.network_percent_of_fee, 2_000);
        assert_eq!(params.lifetime_referrer_percent_of_fee, 3_000);
        assert_eq!(params.cashback_vesting_period_seconds, 31_536_000);
        assert_eq!(params.cashback_vesting_threshold, share(10_000_000));
        assert!(params.count_non_member_votes);
        assert!(!params.allow_non_member_whitelists);
        assert_eq!(params.witness_pay_per_block, share(1_000_000));
        assert_eq!(params.witness_pay_vesting_seconds, 86_400);
        assert_eq!(params.worker_budget_per_day, share(50_000_000_000));
        assert_eq!(params.max_predicate_opcode, 1);
        assert_eq!(params.fee_liquidation_threshold, share(10_000_000));
        assert_eq!(params.accounts_per_fee_scale, 1000);
        assert_eq!(params.account_fee_scale_bitshifts, 4);
        assert_eq!(params.max_authority_depth, 2);
        assert_eq!(params.extensions, Extension::new());
        assert_eq!(params, ChainParameters::new());

        assert_eq!(HtlcOptions::default(), HtlcOptions {
            max_timeout_secs: 0,
            max_preimage_size: 0,
        });
        assert_eq!(custom_authority_options_defaults(), CustomAuthorityOptions::default());
        assert_eq!(ChainParametersExt::default(), ChainParametersExt {
            updatable_htlc_options: None,
            custom_authority_options: None,
            market_fee_network_percent: None,
            maker_fee_discount_percent: None,
        });
    }

    fn custom_authority_options_defaults() -> CustomAuthorityOptions {
        CustomAuthorityOptions {
            max_custom_authority_lifetime_seconds: 2_592_000,
            max_custom_authorities_per_account: 10,
            max_custom_authorities_per_account_op: 3,
            max_custom_authority_restrictions: 10,
        }
    }

    #[test]
    fn clone_is_the_cpp_deep_copy() {
        let mut original = ChainParameters::default();
        original.extensions.value.market_fee_network_percent = Some(10);
        let mut copy = original.clone();
        // The C++ copy constructor makes a new fee_schedule, so the two
        // schedules are independent.
        copy.current_fees.scale = 1;
        copy.extensions.value.market_fee_network_percent = Some(20);
        assert_eq!(original.current_fees.scale, 10_000);
        assert_eq!(original.extensions.value.market_fee_network_percent, Some(10));
        assert_eq!(copy.current_fees.scale, 1);
        assert_eq!(copy.extensions.value.market_fee_network_percent, Some(20));
        assert_ne!(original, copy);
    }

    #[test]
    fn mutable_fees_borrow_the_schedule() {
        let mut params = ChainParameters::default();
        assert_eq!(params.get_current_fees().scale, 10_000);
        params.get_mutable_fees().scale = 5;
        assert_eq!(params.get_current_fees().scale, 5);
    }

    #[test]
    fn validate_accepts_the_defaults() {
        assert!(ChainParameters::default().validate().is_ok());
    }

    #[test]
    fn validate_rejects_each_percent_bound() {
        let mut params = ChainParameters::default();
        params.reserve_percent_of_fee = 10_001;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.network_percent_of_fee = 10_001;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.lifetime_referrer_percent_of_fee = 10_001;
        assert!(params.validate().is_err());

        // Each is at most 100%, but together they exceed it.
        let mut params = ChainParameters::default();
        params.network_percent_of_fee = 6_000;
        params.lifetime_referrer_percent_of_fee = 5_000;
        assert!(params.validate().is_err());

        // Exactly 100% each bound is fine.
        let mut params = ChainParameters::default();
        params.reserve_percent_of_fee = 10_000;
        params.network_percent_of_fee = 6_000;
        params.lifetime_referrer_percent_of_fee = 4_000;
        assert!(params.validate().is_ok());
    }

    #[test]
    fn validate_rejects_block_interval_bounds() {
        let mut params = ChainParameters::default();
        params.block_interval = 0;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.block_interval = 31;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.block_interval = 1;
        params.maintenance_interval = 86_400;
        assert!(params.validate().is_ok());
        params.block_interval = 30;
        assert!(params.validate().is_ok());
    }

    #[test]
    fn validate_rejects_maintenance_interval() {
        // Not longer than the block interval.
        let mut params = ChainParameters::default();
        params.maintenance_interval = 5;
        assert!(params.validate().is_err());

        // Longer, but not a multiple.
        let mut params = ChainParameters::default();
        params.maintenance_interval = 86_401;
        assert!(params.validate().is_err());
    }

    #[test]
    fn validate_rejects_size_limits() {
        let mut params = ChainParameters::default();
        params.maximum_transaction_size = 1_023;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.maximum_block_size = 5_119;
        assert!(params.validate().is_err());

        // The exact limits are accepted.
        let mut params = ChainParameters::default();
        params.maximum_transaction_size = 1_024;
        params.maximum_block_size = 5_120;
        assert!(params.validate().is_ok());
    }

    #[test]
    fn validate_rejects_expiration_and_lifetime() {
        let mut params = ChainParameters::default();
        params.maximum_time_until_expiration = 5;
        assert!(params.validate().is_err());

        // The difference must be strictly greater than one block interval.
        let mut params = ChainParameters::default();
        params.committee_proposal_review_period = 100;
        params.maximum_proposal_lifetime = 105;
        assert!(params.validate().is_err());
        params.maximum_proposal_lifetime = 106;
        assert!(params.validate().is_ok());

        // The C++ subtracts unsigned, so a review period longer than the
        // lifetime wraps around and passes. The port keeps the quirk.
        let mut params = ChainParameters::default();
        params.committee_proposal_review_period = 200;
        params.maximum_proposal_lifetime = 100;
        assert!(params.validate().is_ok());
    }

    #[test]
    fn validate_rejects_extension_percent_bounds() {
        let mut params = ChainParameters::default();
        params.extensions.value.market_fee_network_percent = Some(3_001);
        assert!(params.validate().is_err());
        params.extensions.value.market_fee_network_percent = Some(3_000);
        assert!(params.validate().is_ok());

        let mut params = ChainParameters::default();
        params.extensions.value.maker_fee_discount_percent = Some(10_001);
        assert!(params.validate().is_err());
        params.extensions.value.maker_fee_discount_percent = Some(10_000);
        assert!(params.validate().is_ok());
    }

    #[test]
    fn extension_accessors_default_to_zero() {
        let mut params = ChainParameters::default();
        assert_eq!(params.get_market_fee_network_percent(), 0);
        assert_eq!(params.get_maker_fee_discount_percent(), 0);
        params.extensions.value.market_fee_network_percent = Some(42);
        params.extensions.value.maker_fee_discount_percent = Some(43);
        assert_eq!(params.get_market_fee_network_percent(), 42);
        assert_eq!(params.get_maker_fee_discount_percent(), 43);
    }

    /// A value with every field distinct from its default, and an extension
    /// with one member set.
    fn sample() -> ChainParameters {
        ChainParameters {
            current_fees: FeeSchedule {
                parameters: std::collections::BTreeSet::new(),
                scale: 0,
            },
            block_interval: 3,
            maintenance_interval: 12,
            maintenance_skip_slots: 2,
            committee_proposal_review_period: 100,
            maximum_transaction_size: 2_048,
            maximum_block_size: 300_000,
            maximum_time_until_expiration: 86_400,
            maximum_proposal_lifetime: 200,
            maximum_asset_whitelist_authorities: 10,
            maximum_asset_feed_publishers: 11,
            maximum_witness_count: 21,
            maximum_committee_count: 22,
            maximum_authority_membership: 23,
            reserve_percent_of_fee: 2_000,
            network_percent_of_fee: 2_000,
            lifetime_referrer_percent_of_fee: 3_000,
            cashback_vesting_period_seconds: 1_000,
            cashback_vesting_threshold: share(123_456_789),
            count_non_member_votes: true,
            allow_non_member_whitelists: false,
            witness_pay_per_block: share(1_000),
            witness_pay_vesting_seconds: 777,
            worker_budget_per_day: share(2_000),
            max_predicate_opcode: 1,
            fee_liquidation_threshold: share(3_000),
            accounts_per_fee_scale: 1_000,
            account_fee_scale_bitshifts: 4,
            max_authority_depth: 2,
            extensions: Extension::with_value(ChainParametersExt {
                market_fee_network_percent: Some(500),
                ..ChainParametersExt::default()
            }),
        }
    }

    /// The bytes of [`sample`], written independently from the `FC_REFLECT`
    /// field list.
    fn sample_wire() -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0); // fee schedule: no parameters
        out.extend_from_slice(&0u32.to_le_bytes()); // fee schedule scale
        out.push(3); // block_interval
        out.extend_from_slice(&12u32.to_le_bytes()); // maintenance_interval
        out.push(2); // maintenance_skip_slots
        out.extend_from_slice(&100u32.to_le_bytes()); // committee_proposal_review_period
        out.extend_from_slice(&2_048u32.to_le_bytes()); // maximum_transaction_size
        out.extend_from_slice(&300_000u32.to_le_bytes()); // maximum_block_size
        out.extend_from_slice(&86_400u32.to_le_bytes()); // maximum_time_until_expiration
        out.extend_from_slice(&200u32.to_le_bytes()); // maximum_proposal_lifetime
        out.push(10); // maximum_asset_whitelist_authorities
        out.push(11); // maximum_asset_feed_publishers
        out.extend_from_slice(&21u16.to_le_bytes()); // maximum_witness_count
        out.extend_from_slice(&22u16.to_le_bytes()); // maximum_committee_count
        out.extend_from_slice(&23u16.to_le_bytes()); // maximum_authority_membership
        out.extend_from_slice(&2_000u16.to_le_bytes()); // reserve_percent_of_fee
        out.extend_from_slice(&2_000u16.to_le_bytes()); // network_percent_of_fee
        out.extend_from_slice(&3_000u16.to_le_bytes()); // lifetime_referrer_percent_of_fee
        out.extend_from_slice(&1_000u32.to_le_bytes()); // cashback_vesting_period_seconds
        out.extend_from_slice(&123_456_789i64.to_le_bytes()); // cashback_vesting_threshold
        out.push(1); // count_non_member_votes
        out.push(0); // allow_non_member_whitelists
        out.extend_from_slice(&1_000i64.to_le_bytes()); // witness_pay_per_block
        // witness_pay_vesting_seconds is not reflected.
        out.extend_from_slice(&2_000i64.to_le_bytes()); // worker_budget_per_day
        out.extend_from_slice(&1u16.to_le_bytes()); // max_predicate_opcode
        out.extend_from_slice(&3_000i64.to_le_bytes()); // fee_liquidation_threshold
        out.extend_from_slice(&1_000u16.to_le_bytes()); // accounts_per_fee_scale
        out.push(4); // account_fee_scale_bitshifts
        out.push(2); // max_authority_depth
        out.push(1); // extensions: one member
        out.push(2); // field index: market_fee_network_percent
        out.extend_from_slice(&500u16.to_le_bytes());
        out
    }

    #[test]
    fn wire_format_is_exact() {
        let params = sample();
        let bytes = pack(&params).unwrap();
        assert_eq!(bytes, sample_wire());
        assert_eq!(
            bytes.len(),
            5 + 1 + 4 + 1 + 4 + 4 + 4 + 4 + 4 + 1 + 1 + 2 + 2 + 2 + 2 + 2 + 2 + 4 + 8 + 1 + 1
                + 8
                + 8
                + 2
                + 8
                + 2
                + 1
                + 1
                + 4
        );
    }

    #[test]
    fn witness_pay_vesting_seconds_is_not_serialized() {
        let params = sample();
        assert_eq!(params.witness_pay_vesting_seconds, 777);
        let restored = unpack::<ChainParameters>(&sample_wire()).unwrap();
        // The reflected unpack never sees the field, so the member
        // initializer's default stays.
        assert_eq!(restored.witness_pay_vesting_seconds, 86_400);
        assert_ne!(restored.witness_pay_vesting_seconds, params.witness_pay_vesting_seconds);

        // Everything else round-trips, and repacking gives the same bytes.
        let mut expected = params.clone();
        expected.witness_pay_vesting_seconds = 86_400;
        assert_eq!(restored, expected);
        assert_eq!(pack(&restored).unwrap(), sample_wire());
    }

    #[test]
    fn default_wire_round_trip() {
        let params = ChainParameters::default();
        let bytes = pack(&params).unwrap();
        assert_eq!(unpack::<ChainParameters>(&bytes).unwrap(), params);
        // A truncated value is an error, not a panic.
        assert!(unpack::<ChainParameters>(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn extension_wire_format_is_exact() {
        let empty: Extension<ChainParametersExt> = Extension::new();
        assert_eq!(pack(&empty).unwrap(), vec![0]);
        assert_eq!(
            unpack::<Extension<ChainParametersExt>>(&[0]).unwrap(),
            empty
        );

        let value = Extension::with_value(all_extensions());
        let mut expected = vec![4u8];
        expected.push(0);
        expected.extend_from_slice(&0x0102_0304u32.to_le_bytes());
        expected.extend_from_slice(&5u32.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&11u32.to_le_bytes());
        expected.extend_from_slice(&12u32.to_le_bytes());
        expected.extend_from_slice(&13u32.to_le_bytes());
        expected.extend_from_slice(&14u32.to_le_bytes());
        expected.push(2);
        expected.extend_from_slice(&0x1234u16.to_le_bytes());
        expected.push(3);
        expected.extend_from_slice(&7u16.to_le_bytes());
        assert_eq!(pack(&value).unwrap(), expected);
        assert_eq!(
            unpack::<Extension<ChainParametersExt>>(&expected).unwrap(),
            value
        );

        // An unknown field index is rejected.
        assert!(matches!(
            unpack::<Extension<ChainParametersExt>>(&[1, 4]),
            Err(PackError::UnknownWhich(4))
        ));
    }

    #[test]
    fn chain_parameters_ext_reflected_form() {
        // FC_REFLECT of `ext`: each optional is a bool and then its value.
        let empty = ChainParametersExt::default();
        assert_eq!(pack(&empty).unwrap(), vec![0, 0, 0, 0]);
        assert_eq!(
            unpack::<ChainParametersExt>(&[0, 0, 0, 0]).unwrap(),
            empty
        );

        let value = all_extensions();
        let mut expected = vec![1u8];
        expected.extend_from_slice(&0x0102_0304u32.to_le_bytes());
        expected.extend_from_slice(&5u32.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&11u32.to_le_bytes());
        expected.extend_from_slice(&12u32.to_le_bytes());
        expected.extend_from_slice(&13u32.to_le_bytes());
        expected.extend_from_slice(&14u32.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&0x1234u16.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&7u16.to_le_bytes());
        assert_eq!(pack(&value).unwrap(), expected);
        assert_eq!(unpack::<ChainParametersExt>(&expected).unwrap(), value);
    }

    #[test]
    fn htlc_and_custom_authority_options_round_trip() {
        let htlc = HtlcOptions {
            max_timeout_secs: 86_400,
            max_preimage_size: 1_024,
        };
        let bytes = pack(&htlc).unwrap();
        assert_eq!(
            bytes,
            [86_400u32.to_le_bytes(), 1_024u32.to_le_bytes()].concat()
        );
        assert_eq!(unpack::<HtlcOptions>(&bytes).unwrap(), htlc);

        let options = custom_authority_options();
        let bytes = pack(&options).unwrap();
        assert_eq!(
            bytes,
            [
                11u32.to_le_bytes(),
                12u32.to_le_bytes(),
                13u32.to_le_bytes(),
                14u32.to_le_bytes(),
            ]
            .concat()
        );
        assert_eq!(unpack::<CustomAuthorityOptions>(&bytes).unwrap(), options);
    }

    #[test]
    fn variant_round_trip_with_extensions() {
        let params = ChainParameters::default();
        let variant = params.to_variant(200).unwrap();
        let object = variant.get_object().unwrap();
        // witness_pay_vesting_seconds is not reflected, so it is not in JSON.
        assert!(object.get("witness_pay_vesting_seconds").is_none());
        assert_eq!(object.size(), 29);
        assert_eq!(object.index("block_interval").unwrap().as_uint64().unwrap(), 5);
        assert_eq!(
            object
                .index("cashback_vesting_threshold")
                .unwrap()
                .as_int64()
                .unwrap(),
            10_000_000
        );
        assert!(object.index("count_non_member_votes").unwrap().as_bool().unwrap());
        assert_eq!(object.index("extensions").unwrap().get_object().unwrap().size(), 0);
        assert_eq!(ChainParameters::from_variant(&variant, 200).unwrap(), params);
    }

    #[test]
    fn variant_round_trip_with_all_extension_fields() {
        let mut params = ChainParameters::default();
        params.extensions = Extension::with_value(all_extensions());
        let variant = params.to_variant(200).unwrap();
        let object = variant.get_object().unwrap();
        let extensions = object.index("extensions").unwrap().get_object().unwrap();
        assert_eq!(extensions.size(), 4);
        assert_eq!(
            extensions
                .index("market_fee_network_percent")
                .unwrap()
                .as_uint64()
                .unwrap(),
            0x1234
        );
        assert_eq!(
            extensions
                .index("updatable_htlc_options")
                .unwrap()
                .get_object()
                .unwrap()
                .index("max_timeout_secs")
                .unwrap()
                .as_uint64()
                .unwrap(),
            0x0102_0304
        );
        assert_eq!(ChainParameters::from_variant(&variant, 200).unwrap(), params);
    }

    #[test]
    fn variant_uses_defaults_for_missing_members() {
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("block_interval", Variant::Uint64(7));
        object.push("unknown", Variant::Uint64(1));
        let variant = Variant::Object(object.into_object());
        let params = ChainParameters::from_variant(&variant, 200).unwrap();
        assert_eq!(params.block_interval, 7);
        assert_eq!(params.maintenance_interval, 86_400);
        assert_eq!(params.witness_pay_vesting_seconds, 86_400);
        assert_eq!(params.extensions, Extension::new());
    }

    #[test]
    fn extension_variant_accepts_null_empty_array_and_rejects_unknown() {
        use fc_base::variant::to_variant;
        let empty: Extension<ChainParametersExt> = Extension::new();
        assert!(empty
            .to_variant(200)
            .unwrap()
            .identical(&Variant::Object(
                fc_base::variant_object::VariantObject::new()
            )));
        assert_eq!(
            Extension::<ChainParametersExt>::from_variant(&Variant::Null, 200).unwrap(),
            empty
        );
        assert_eq!(
            Extension::<ChainParametersExt>::from_variant(&Variant::Array(Vec::new()), 200)
                .unwrap(),
            empty
        );

        let value = Extension::with_value(all_extensions());
        let variant = to_variant(&value, 200).unwrap();
        assert_eq!(
            Extension::<ChainParametersExt>::from_variant(&variant, 200).unwrap(),
            value
        );

        let unknown = Variant::Object(fc_base::variant_object::VariantObject::with(
            "zzz",
            Variant::Int64(1),
        ));
        assert!(Extension::<ChainParametersExt>::from_variant(&unknown, 200).is_err());
    }

    #[test]
    fn variant_depth_is_checked() {
        let params = ChainParameters::default();
        assert_eq!(
            params.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        assert_eq!(
            ChainParameters::from_variant(&Variant::Null, 0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        assert_eq!(
            HtlcOptions::default().to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        assert_eq!(
            CustomAuthorityOptions::default().to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        assert_eq!(
            ChainParametersExt::default().to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }
}
