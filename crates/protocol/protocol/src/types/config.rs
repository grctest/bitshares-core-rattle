//! Consensus configuration constants, from
//! `libraries/protocol/include/graphene/protocol/config.hpp`.
//!
//! These values are part of the consensus rules, so each one is written
//! exactly as in the C++ and spot-checked in the tests.

use std::marker::PhantomData;

use crate::types::ids::{AccountId, AssetId, WitnessId};

pub const SYMBOL: &str = "BTS";
pub const ADDRESS_PREFIX: &str = "BTS";

pub const BLOCKCHAIN_PRECISION: u64 = 100_000;
pub const BLOCKCHAIN_PRECISION_DIGITS: u8 = 5;

pub const MIN_ACCOUNT_NAME_LENGTH: usize = 1;
pub const MAX_ACCOUNT_NAME_LENGTH: usize = 63;
pub const MIN_ASSET_SYMBOL_LENGTH: usize = 3;
pub const MAX_ASSET_SYMBOL_LENGTH: usize = 16;

/// 10^15.
pub const MAX_SHARE_SUPPLY: i64 = 1_000_000_000_000_000;

pub const MAX_WORKER_NAME_LENGTH: usize = 63;
pub const MAX_URL_LENGTH: usize = 127;
pub const MAX_SIG_CHECK_DEPTH: u32 = 2;

/// Percent fields are fixed point with a denominator of 10,000.
pub const ONE_PERCENT: i64 = 100;
pub const HUNDRED_PERCENT: i64 = 10_000;

pub const IRREVERSIBLE_THRESHOLD: i64 = 70 * ONE_PERCENT;

pub const CORE_ASSET_CYCLE_RATE: u32 = 17;
pub const CORE_ASSET_CYCLE_RATE_BITS: u32 = 32;

pub const MIN_TRANSACTION_SIZE_LIMIT: usize = 1024;
pub const MIN_BLOCK_SIZE_LIMIT: usize = MIN_TRANSACTION_SIZE_LIMIT * 5;
pub const MIN_BLOCK_INTERVAL: u32 = 1;
pub const MAX_BLOCK_INTERVAL: u32 = 30;
pub const DEFAULT_BLOCK_INTERVAL: u32 = 5;
pub const DEFAULT_MAX_TRANSACTION_SIZE: usize = 2048;
pub const DEFAULT_MAX_BLOCK_SIZE: usize = 2 * 1000 * 1000;
pub const DEFAULT_MAX_TIME_UNTIL_EXPIRATION: u32 = 60 * 60 * 24;
pub const DEFAULT_MAINTENANCE_INTERVAL: u32 = 60 * 60 * 24;
pub const DEFAULT_MAINTENANCE_SKIP_SLOTS: u32 = 3;

pub const DEFAULT_FORCE_SETTLEMENT_DELAY: u32 = 60 * 60 * 24;
pub const DEFAULT_FORCE_SETTLEMENT_OFFSET: i32 = 0;
pub const DEFAULT_FORCE_SETTLEMENT_MAX_VOLUME: i16 = 20 * 100;
pub const DEFAULT_PRICE_FEED_LIFETIME: u32 = 60 * 60 * 24;
pub const DEFAULT_MAX_AUTHORITY_MEMBERSHIP: u32 = 10;
pub const DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES: u32 = 10;
pub const DEFAULT_MAX_ASSET_FEED_PUBLISHERS: u32 = 10;

pub const DEFAULT_MIN_WITNESS_COUNT: u32 = 11;
pub const DEFAULT_MIN_COMMITTEE_MEMBER_COUNT: u32 = 11;
pub const DEFAULT_MAX_WITNESSES: u32 = 1001;
pub const DEFAULT_MAX_COMMITTEE: u32 = 1001;
pub const DEFAULT_MAX_PROPOSAL_LIFETIME_SEC: u32 = 60 * 60 * 24 * 7 * 4;
pub const DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC: u32 = 60 * 60 * 24 * 7 * 2;
pub const DEFAULT_NETWORK_PERCENT_OF_FEE: i64 = 20 * ONE_PERCENT;
pub const DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE: i64 = 30 * ONE_PERCENT;
pub const DEFAULT_CASHBACK_VESTING_PERIOD_SEC: u32 = 60 * 60 * 24 * 365;
pub const DEFAULT_CASHBACK_VESTING_THRESHOLD: i64 = BLOCKCHAIN_PRECISION as i64 * 100;
pub const DEFAULT_BURN_PERCENT_OF_FEE: i64 = 20 * ONE_PERCENT;
pub const DEFAULT_MAX_ASSERT_OPCODE: u32 = 1;
pub const DEFAULT_FEE_LIQUIDATION_THRESHOLD: i64 = BLOCKCHAIN_PRECISION as i64 * 100;
pub const DEFAULT_ACCOUNTS_PER_FEE_SCALE: u32 = 1000;
pub const DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS: u32 = 4;
pub const DEFAULT_MAX_BUYBACK_MARKETS: u32 = 4;

pub const DEFAULT_WITNESS_PAY_PER_BLOCK: i64 = BLOCKCHAIN_PRECISION as i64 * 10;
pub const DEFAULT_WITNESS_PAY_VESTING_SECONDS: u32 = 60 * 60 * 24;
pub const DEFAULT_WORKER_BUDGET_PER_DAY: i64 = BLOCKCHAIN_PRECISION as i64 * 500 * 1000;
pub const DEFAULT_MINIMUM_FEEDS: u32 = 7;

pub const MAX_MARKET_FEE_PERCENT: i64 = HUNDRED_PERCENT;

pub const COLLATERAL_RATIO_DENOM: u32 = 1000;
pub const MIN_COLLATERAL_RATIO: u32 = 1001;
pub const MAX_COLLATERAL_RATIO: u32 = 32_000;
pub const DEFAULT_MAINTENANCE_COLLATERAL_RATIO: u32 = 1750;
pub const DEFAULT_MAX_SHORT_SQUEEZE_RATIO: u32 = 1500;

pub const FEE_RATE_DENOM: u32 = 1_000_000;
pub const MAX_CREDIT_OFFER_DAYS: i64 = 380;
pub const MAX_CREDIT_OFFER_SECS: i64 = MAX_CREDIT_OFFER_DAYS * 86_400;
pub const MAX_CREDIT_DEAL_DAYS: i64 = 380;
pub const MAX_CREDIT_DEAL_SECS: i64 = MAX_CREDIT_DEAL_DAYS * 86_400;
pub const MAX_FEE_STABILIZATION_ITERATION: usize = 4;

pub const DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS: u32 = 60 * 60 * 24 * 30;
pub const DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT: u32 = 10;
pub const DEFAULT_MAX_CUSTOM_AUTHORITIES_PER_ACCOUNT_OP: u32 = 3;
pub const DEFAULT_MAX_CUSTOM_AUTHORITY_RESTRICTIONS: u32 = 10;

// Reserved account ids with special meaning.
pub const COMMITTEE_ACCOUNT: AccountId = AccountId {
    instance: 0,
    kind: PhantomData,
};
pub const WITNESS_ACCOUNT: AccountId = AccountId {
    instance: 1,
    kind: PhantomData,
};
pub const RELAXED_COMMITTEE_ACCOUNT: AccountId = AccountId {
    instance: 2,
    kind: PhantomData,
};
pub const NULL_ACCOUNT: AccountId = AccountId {
    instance: 3,
    kind: PhantomData,
};
pub const TEMP_ACCOUNT: AccountId = AccountId {
    instance: 4,
    kind: PhantomData,
};
pub const PROXY_TO_SELF_ACCOUNT: AccountId = AccountId {
    instance: 5,
    kind: PhantomData,
};
pub const NULL_WITNESS: WitnessId = WitnessId {
    instance: 0,
    kind: PhantomData,
};

pub const FBA_STEALTH_DESIGNATED_ASSET: AssetId = AssetId {
    instance: 743,
    kind: PhantomData,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_values() {
        assert_eq!(MAX_SHARE_SUPPLY, 1_000_000_000_000_000);
        assert_eq!(IRREVERSIBLE_THRESHOLD, 7000);
        assert_eq!(DEFAULT_MAX_BLOCK_SIZE, 2_000_000);
        assert_eq!(MIN_BLOCK_SIZE_LIMIT, 5120);
        assert_eq!(DEFAULT_MAX_PROPOSAL_LIFETIME_SEC, 2_419_200);
        assert_eq!(DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC, 1_209_600);
        assert_eq!(DEFAULT_WITNESS_PAY_PER_BLOCK, 1_000_000);
        assert_eq!(DEFAULT_WORKER_BUDGET_PER_DAY, 50_000_000_000);
        assert_eq!(DEFAULT_CASHBACK_VESTING_THRESHOLD, 10_000_000);
        assert_eq!(MAX_CREDIT_OFFER_SECS, 32_832_000);
        assert_eq!(MAX_CREDIT_DEAL_SECS, 32_832_000);
        assert_eq!(DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS, 2_592_000);
    }

    #[test]
    fn reserved_ids() {
        assert_eq!(COMMITTEE_ACCOUNT.to_string(), "1.2.0");
        assert_eq!(WITNESS_ACCOUNT.to_string(), "1.2.1");
        assert_eq!(RELAXED_COMMITTEE_ACCOUNT.to_string(), "1.2.2");
        assert_eq!(NULL_ACCOUNT.to_string(), "1.2.3");
        assert_eq!(TEMP_ACCOUNT.to_string(), "1.2.4");
        assert_eq!(PROXY_TO_SELF_ACCOUNT.to_string(), "1.2.5");
        assert_eq!(NULL_WITNESS.to_string(), "1.6.0");
        assert_eq!(FBA_STEALTH_DESIGNATED_ASSET.to_string(), "1.3.743");
    }

    #[test]
    fn collateral_ratios_are_ordered() {
        assert!(MIN_COLLATERAL_RATIO > COLLATERAL_RATIO_DENOM);
        assert!(DEFAULT_MAINTENANCE_COLLATERAL_RATIO > MIN_COLLATERAL_RATIO);
        assert!(DEFAULT_MAX_SHORT_SQUEEZE_RATIO > MIN_COLLATERAL_RATIO);
        assert!(DEFAULT_MAX_SHORT_SQUEEZE_RATIO < DEFAULT_MAINTENANCE_COLLATERAL_RATIO);
        assert!(MAX_COLLATERAL_RATIO > DEFAULT_MAINTENANCE_COLLATERAL_RATIO);
    }
}
