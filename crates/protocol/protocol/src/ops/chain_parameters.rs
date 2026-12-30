//! Chain parameters, ported from
//! `libraries/protocol/include/graphene/protocol/chain_parameters.hpp` and
//! `libraries/protocol/chain_parameters.cpp`.
//!
//! `chain_parameters` holds the globally voted consensus settings, including
//! the current fee schedule. The C++ keeps the fee schedule behind a
//! `std::shared_ptr<const fee_schedule>`; here it is an `Option` that the
//! default constructor fills, so the wire and JSON forms keep the C++
//! "pointer is packed as its value / null is null" behaviour.
//!
//! One field is deliberately not reflected in the C++: `witness_pay_vesting_seconds`
//! is a member but is absent from `FC_REFLECT(chain_parameters, ...)`, so it is
//! not serialized. The port keeps the field and leaves it out of the codec.
//!
//! This module lives in the consolidated `protocol` crate, which owns all the
//! protocol headers including `chain_parameters.hpp`/`.cpp`.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::asset::fee_schedule::FeeSchedule;
use crate::types::config::{
    DEFAULT_ACCOUNTS_PER_FEE_SCALE, DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS,
    DEFAULT_BLOCK_INTERVAL, DEFAULT_BURN_PERCENT_OF_FEE, DEFAULT_CASHBACK_VESTING_PERIOD_SEC,
    DEFAULT_CASHBACK_VESTING_THRESHOLD, DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC,
    DEFAULT_FEE_LIQUIDATION_THRESHOLD, DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE,
    DEFAULT_MAINTENANCE_INTERVAL, DEFAULT_MAINTENANCE_SKIP_SLOTS,
    DEFAULT_MAX_ASSET_FEED_PUBLISHERS, DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES,
    DEFAULT_MAX_ASSERT_OPCODE, DEFAULT_MAX_AUTHORITY_MEMBERSHIP, DEFAULT_MAX_BLOCK_SIZE,
    DEFAULT_MAX_COMMITTEE, DEFAULT_MAX_PROPOSAL_LIFETIME_SEC,
    DEFAULT_MAX_TIME_UNTIL_EXPIRATION, DEFAULT_MAX_TRANSACTION_SIZE, DEFAULT_MAX_WITNESSES,
    DEFAULT_NETWORK_PERCENT_OF_FEE, DEFAULT_WITNESS_PAY_PER_BLOCK,
    DEFAULT_WITNESS_PAY_VESTING_SECONDS, DEFAULT_WORKER_BUDGET_PER_DAY, HUNDRED_PERCENT,
    MAX_SIG_CHECK_DEPTH, MIN_BLOCK_INTERVAL, MIN_BLOCK_SIZE_LIMIT, MIN_TRANSACTION_SIZE_LIMIT,
    MAX_BLOCK_INTERVAL,
};

use crate::ops::common::{Extension, ShareType, assert_with};

/// `htlc_options`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtlcOptions {
    pub max_timeout_secs: u32,
    pub max_preimage_size: u32,
}

crate::impl_op_codec!(HtlcOptions {
    max_timeout_secs,
    max_preimage_size,
});

/// `custom_authority_options_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomAuthorityOptionsType {
    pub max_custom_authority_lifetime_seconds: u32,
    pub max_custom_authorities_per_account: u32,
    pub max_custom_authorities_per_account_op: u32,
    pub max_custom_authority_restrictions: u32,
}

impl Default for CustomAuthorityOptionsType {
    fn default() -> Self {
        CustomAuthorityOptionsType {
            max_custom_authority_lifetime_seconds:
                crate::types::config::DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS,
            max_custom_authorities_per_account:
                crate::types::config::DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT,
            max_custom_authorities_per_account_op:
                crate::types::config::DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT_OP,
            max_custom_authority_restrictions:
                crate::types::config::DEFAULT_MAX_CUSTOM_AUTHORITY_RESTRICTIONS,
        }
    }
}

crate::impl_op_codec!(CustomAuthorityOptionsType {
    max_custom_authority_lifetime_seconds,
    max_custom_authorities_per_account,
    max_custom_authorities_per_account_op,
    max_custom_authority_restrictions,
});

/// `chain_parameters::ext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChainParametersExt {
    pub updatable_htlc_options: Option<HtlcOptions>,
    pub custom_authority_options: Option<CustomAuthorityOptionsType>,
    pub market_fee_network_percent: Option<u16>,
    pub maker_fee_discount_percent: Option<u16>,
}

crate::extension_value!(ChainParametersExt,
    0 => updatable_htlc_options,
    1 => custom_authority_options,
    2 => market_fee_network_percent,
    3 => maker_fee_discount_percent,
);

/// `graphene::protocol::chain_parameters`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainParameters {
    /// `current_fees`, a `shared_ptr<const fee_schedule>` in the C++.
    pub current_fees: Option<FeeSchedule>,
    pub block_interval: u8,
    pub maintenance_interval: u32,
    pub maintenance_skip_slots: u8,
    pub committee_proposal_review_period: u32,
    pub maximum_transaction_size: u32,
    pub maximum_block_size: u32,
    pub maximum_time_until_expiration: u32,
    pub maximum_proposal_lifetime: u32,
    pub maximum_asset_whitelist_authorities: u8,
    pub maximum_asset_feed_publishers: u8,
    pub maximum_witness_count: u16,
    pub maximum_committee_count: u16,
    pub maximum_authority_membership: u16,
    pub reserve_percent_of_fee: u16,
    pub network_percent_of_fee: u16,
    pub lifetime_referrer_percent_of_fee: u16,
    pub cashback_vesting_period_seconds: u32,
    pub cashback_vesting_threshold: ShareType,
    pub count_non_member_votes: bool,
    pub allow_non_member_whitelists: bool,
    pub witness_pay_per_block: ShareType,
    /// Not serialized: absent from the C++ `FC_REFLECT`.
    pub witness_pay_vesting_seconds: u32,
    pub worker_budget_per_day: ShareType,
    pub max_predicate_opcode: u16,
    pub fee_liquidation_threshold: ShareType,
    pub accounts_per_fee_scale: u16,
    pub account_fee_scale_bitshifts: u8,
    pub max_authority_depth: u8,
    pub extensions: Extension<ChainParametersExt>,
}

impl Default for ChainParameters {
    fn default() -> Self {
        ChainParameters {
            current_fees: Some(FeeSchedule::default()),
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

crate::impl_op_codec!(ChainParameters {
    current_fees: shared,
    block_interval,
    maintenance_interval,
    maintenance_skip_slots,
    committee_proposal_review_period,
    maximum_transaction_size,
    maximum_block_size,
    maximum_time_until_expiration,
    maximum_proposal_lifetime,
    maximum_asset_whitelist_authorities,
    maximum_asset_feed_publishers,
    maximum_witness_count,
    maximum_committee_count,
    maximum_authority_membership,
    reserve_percent_of_fee,
    network_percent_of_fee,
    lifetime_referrer_percent_of_fee,
    cashback_vesting_period_seconds,
    cashback_vesting_threshold: share,
    count_non_member_votes,
    allow_non_member_whitelists,
    witness_pay_per_block: share,
    worker_budget_per_day: share,
    max_predicate_opcode,
    fee_liquidation_threshold: share,
    accounts_per_fee_scale,
    account_fee_scale_bitshifts,
    max_authority_depth,
    extensions,
});

impl ChainParameters {
    /// `get_current_fees()`: the C++ asserts that the pointer is set.
    pub fn get_current_fees(&self) -> Result<&FeeSchedule, Exception> {
        match &self.current_fees {
            Some(fees) => Ok(fees),
            None => Err(crate::ops::common::assert_exception("current_fees is null")),
        }
    }

    /// `get_mutable_fees()`.
    pub fn get_mutable_fees(&mut self) -> Result<&mut FeeSchedule, Exception> {
        match &mut self.current_fees {
            Some(fees) => Ok(fees),
            None => Err(crate::ops::common::assert_exception("current_fees is null")),
        }
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        self.get_current_fees()?.validate();
        let hundred = HUNDRED_PERCENT as u16;
        assert_with(self.reserve_percent_of_fee <= hundred, "reserve percent too large")?;
        assert_with(self.network_percent_of_fee <= hundred, "network percent too large")?;
        assert_with(
            self.lifetime_referrer_percent_of_fee <= hundred,
            "lifetime referrer percent too large",
        )?;
        // The C++ adds two uint16_t, which promotes to int; mirror that.
        assert_with(
            self.network_percent_of_fee as u32 + self.lifetime_referrer_percent_of_fee as u32
                <= hundred as u32,
            "network and referrer percents sum to more than 100%",
        )?;

        assert_with(
            self.block_interval as u32 >= MIN_BLOCK_INTERVAL,
            "block interval is too small",
        )?;
        assert_with(
            self.block_interval as u32 <= MAX_BLOCK_INTERVAL,
            "block interval is too large",
        )?;
        assert_with(self.block_interval > 0, "block interval must be positive")?;
        assert_with(
            self.maintenance_interval > self.block_interval as u32,
            "Maintenance interval must be longer than block interval",
        )?;
        assert_with(
            self.maintenance_interval % self.block_interval as u32 == 0,
            "Maintenance interval must be a multiple of block interval",
        )?;
        assert_with(
            self.maximum_transaction_size as usize >= MIN_TRANSACTION_SIZE_LIMIT,
            "Transaction size limit is too low",
        )?;
        assert_with(
            self.maximum_block_size as usize >= MIN_BLOCK_SIZE_LIMIT,
            "Block size limit is too low",
        )?;
        assert_with(
            self.maximum_time_until_expiration > self.block_interval as u32,
            "Maximum transaction expiration time must be greater than a block interval",
        )?;
        // The C++ subtracts uint32_t values, which wraps; mirror that.
        assert_with(
            self.maximum_proposal_lifetime
                .wrapping_sub(self.committee_proposal_review_period)
                > self.block_interval as u32,
            "Committee proposal review period must be less than the maximum proposal lifetime",
        )?;

        if let Some(percent) = self.extensions.value.market_fee_network_percent {
            assert_with(
                percent <= 3000,
                "The market_fee_network_percent parameter can not exceed 30%",
            )?;
        }
        if let Some(percent) = self.extensions.value.maker_fee_discount_percent {
            assert_with(
                percent <= hundred,
                "The maker_fee_discount_percent parameter can not exceed 100%",
            )?;
        }
        Ok(())
    }

    /// `get_market_fee_network_percent()`.
    pub fn get_market_fee_network_percent(&self) -> u16 {
        self.extensions.value.market_fee_network_percent.unwrap_or(0)
    }

    /// `get_maker_fee_discount_percent()`.
    pub fn get_maker_fee_discount_percent(&self) -> u16 {
        self.extensions.value.maker_fee_discount_percent.unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::{FromVariant, ToVariant};
    use fc_io::raw::{pack, unpack};

    #[test]
    fn defaults_match_the_cpp_member_initializers() {
        let params = ChainParameters::default();
        assert_eq!(params.block_interval, 5);
        assert_eq!(params.maintenance_interval, 86_400);
        assert_eq!(params.maximum_witness_count, 1001);
        assert_eq!(params.maximum_committee_count, 1001);
        assert_eq!(params.reserve_percent_of_fee, 2000);
        assert_eq!(params.network_percent_of_fee, 2000);
        assert_eq!(params.lifetime_referrer_percent_of_fee, 3000);
        assert_eq!(params.max_authority_depth, 2);
        assert_eq!(params.get_market_fee_network_percent(), 0);
        assert_eq!(params.get_maker_fee_discount_percent(), 0);
        assert!(params.validate().is_ok());
    }

    #[test]
    fn validation_branches() {
        let mut params = ChainParameters::default();
        params.reserve_percent_of_fee = 10_001;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.network_percent_of_fee = 8000;
        params.lifetime_referrer_percent_of_fee = 3000;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.block_interval = 0;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.maintenance_interval = 7;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.maximum_transaction_size = 10;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.maximum_block_size = 10;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.maximum_time_until_expiration = 1;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        // The C++ subtraction wraps, so an underflow cannot fail the check;
        // a lifetime that is barely above the review period can.
        params.maximum_proposal_lifetime = 10;
        params.committee_proposal_review_period = 5;
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.extensions.value.market_fee_network_percent = Some(3001);
        assert!(params.validate().is_err());
        params.extensions.value.market_fee_network_percent = Some(3000);
        assert!(params.validate().is_ok());
        assert_eq!(params.get_market_fee_network_percent(), 3000);

        let mut params = ChainParameters::default();
        params.extensions.value.maker_fee_discount_percent = Some(10_001);
        assert!(params.validate().is_err());

        let mut params = ChainParameters::default();
        params.current_fees = None;
        assert!(params.validate().is_err());
    }

    #[test]
    fn wire_format_skips_witness_pay_vesting_seconds() {
        let params = ChainParameters::default();
        let base = pack(&params).unwrap();
        let mut changed = params.clone();
        changed.witness_pay_vesting_seconds = 123_456;
        assert_eq!(pack(&changed).unwrap(), base);

        // current_fees is packed as its value: the default schedule is an
        // empty parameter list followed by the scale (10000).
        assert_eq!(&base[..3], &[0, 0x10, 0x27]);
        assert_eq!(unpack::<ChainParameters>(&base).unwrap(), params);
    }

    #[test]
    fn variant_round_trip_and_null_fees() {
        let params = ChainParameters::default();
        let variant = params.to_variant(200).unwrap();
        assert_eq!(ChainParameters::from_variant(&variant, 200).unwrap(), params);

        let mut null_fees = params.clone();
        null_fees.current_fees = None;
        let variant = null_fees.to_variant(200).unwrap();
        assert!(variant.get_object().unwrap().get("current_fees").unwrap().is_null());
        assert_eq!(
            ChainParameters::from_variant(&variant, 200).unwrap(),
            null_fees
        );
    }
}
