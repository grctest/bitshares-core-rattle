//! The market engine, port of `libraries/chain/db_market.cpp` and the
//! `call_order_object::get_max_debt_to_cover` of `market_object.cpp`.
//!
//! This module holds the matching engine: limit-order matching, margin calls,
//! black-swan handling and global settlement, force settlement, collateral
//! bids, and the market-fee routing that the fills perform. The stubs that
//! `db_update.rs` and `db_maint.rs` documented for this wave delegate here.
//!
//! Deliberate differences (same policy as the rest of the crate):
//!
//! - Exceptions become [`ChainError`] values. `fc::uint128_t` arithmetic is
//!   `u128`.
//! - The C++ keeps iterators into the multi-index containers across
//!   modifications. Here the loops keep object ids and re-query the index, in
//!   the same order the C++ iterators would visit.
//! - `boost::multiprecision::int256_t` in `get_max_debt_to_cover` is
//!   [`BigInt`] from `platform-crypto` (`fc::bigint`'s port).
//! - `optional<price>` is `Option<Price>`; `asset_id_type(*this)` is an
//!   explicit `get::<AssetObject>`.

use std::cmp::Ordering;

use platform_crypto::bigint::BigInt;
use protocol::asset::asset::{
    asset_div, mul_asset_price, mul_price_ratio, Asset, Price, Ratio,
};
use protocol::asset::asset_ops::BlackSwanResponseType;
use protocol::asset::market::{
    BidCollateralOperation, ExecuteBidOperation, FillOrderOperation, LimitOrderCancelOperation,
};
use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::types::config::{
    COLLATERAL_RATIO_DENOM, COMMITTEE_ACCOUNT, HUNDRED_PERCENT, NULL_ACCOUNT, TEMP_ACCOUNT,
};
use protocol::types::ids::{AccountId, AssetId, ForceSettlementId, LimitOrderId};
use protocol::types::object_id::ObjectIdType;

use crate::account::{AccountObject, AccountStatisticsObject};
use crate::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetObject, FeeBucket};
use crate::database::{ChainError, Database};
use crate::global::DynamicGlobalPropertyObject;
use crate::hardfork::{
    hardfork_436_time, hardfork_445_time, hardfork_453_time, hardfork_555_time,
    hardfork_core_453_time, hardfork_core_460_time, hardfork_core_606_time,
    hardfork_core_583_time, hardfork_615_time, hardfork_bsip_86_time, hardfork_core_1270_time,
    hardfork_core_1604_time, hardfork_core_1669_time, hardfork_core_1692_time,
    hardfork_core_1774_time, hardfork_core_1780_time, hardfork_core_1800_time,
    hardfork_core_184_time, hardfork_core_216_time, hardfork_core_2467_time,
    hardfork_core_2481_time, hardfork_core_2535_time, hardfork_core_2582_time,
    hardfork_core_2591_time, hardfork_core_338_time, hardfork_core_342_time,
    hardfork_core_343_time, hardfork_core_604_time,
    hardfork_core_625_time, hardfork_core_834_time, hardfork_core_973_time,
};
use crate::helpers::{ShareType, TimePointSec};
use crate::market::{
    CallOrderIndex, CallOrderObject, CollateralBidIndex, CollateralBidObject, ForceSettlementIndex,
    ForceSettlementObject, LimitOrderIndex, LimitOrderObject, PriceOrd,
};
use crate::prelude::*;
use crate::vesting::{time_max, add_seconds};

/// `database::match_result_type`: which of the two orders a match filled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchResultType {
    /// 0
    NoneFilled,
    /// 1
    OnlyMakerFilled,
    /// 2
    OnlyTakerFilled,
    /// 3
    BothFilled,
}

impl MatchResultType {
    fn code(self) -> i8 {
        match self {
            MatchResultType::NoneFilled => 0,
            MatchResultType::OnlyMakerFilled => 1,
            MatchResultType::OnlyTakerFilled => 2,
            MatchResultType::BothFilled => 3,
        }
    }
}

/// `get_match_result(taker_filled, maker_filled)`.
fn get_match_result(taker_filled: bool, maker_filled: bool) -> MatchResultType {
    let result = if maker_filled { 1 } else { 0 } + if taker_filled { 2 } else { 0 };
    match result {
        0 => MatchResultType::NoneFilled,
        1 => MatchResultType::OnlyMakerFilled,
        2 => MatchResultType::OnlyTakerFilled,
        _ => MatchResultType::BothFilled,
    }
}

/// `detail::calculate_percent(value, percent)`: `value * percent / 100%` in
/// 128-bit arithmetic, asserted to fit the maximum share supply.
pub fn calculate_percent(value: ShareType, percent: u16) -> Result<ShareType, ChainError> {
    let a = (value as u128)
        .wrapping_mul(percent as u128)
        / HUNDRED_PERCENT as u128;
    if a > protocol::types::config::MAX_SHARE_SUPPLY as u128 {
        return Err(ChainError::assert("overflow when calculating percent"));
    }
    Ok(a as i64)
}

/// The C++ `asset * price` (rounds down), as a chain error.
fn mul_down(a: &Asset, price: &Price) -> Result<Asset, ChainError> {
    mul_asset_price(a, price).map_err(ChainError::Exception)
}

/// The C++ `asset.multiply_and_round_up(price)`.
fn mul_up(a: &Asset, price: &Price) -> Result<Asset, ChainError> {
    a.multiply_and_round_up(price).map_err(ChainError::Exception)
}

/// The C++ `asset / asset`.
fn div_assets(base: &Asset, quote: &Asset) -> Result<Price, ChainError> {
    asset_div(base, quote).map_err(ChainError::Exception)
}

/// The C++ `price * ratio`.
fn price_times_ratio(price: &Price, ratio: &Ratio) -> Result<Price, ChainError> {
    mul_price_ratio(price, ratio).map_err(ChainError::Exception)
}

/// The C++ `price / ratio`.
fn price_div_ratio(price: &Price, ratio: &Ratio) -> Result<Price, ChainError> {
    protocol::asset::asset::div_price_ratio(price, ratio).map_err(ChainError::Exception)
}

/// `std::min(a, b)` on assets of one type.
fn asset_min(a: Asset, b: Asset) -> Result<Asset, ChainError> {
    if a.checked_lt(&b).map_err(ChainError::Exception)? {
        Ok(a)
    } else {
        Ok(b)
    }
}

/// `std::max(a, b)` on assets of one type.
fn asset_max(a: Asset, b: Asset) -> Result<Asset, ChainError> {
    if a.checked_gt(&b).map_err(ChainError::Exception)? {
        Ok(a)
    } else {
        Ok(b)
    }
}

/// `std::min` on prices (the C++ `price::operator<`).
fn price_min(a: Price, b: Price) -> Price {
    if a < b { a } else { b }
}

/// `std::max` on prices.
fn price_max(a: Price, b: Price) -> Price {
    if a > b { a } else { b }
}

/// `HARDFORK_CORE_2481_PASSED(next_maintenance_time)`.
fn hf_2481_passed(next_maintenance_time: TimePointSec) -> bool {
    next_maintenance_time > hardfork_core_2481_time()
}

/// `HARDFORK_CORE_2467_PASSED(next_maintenance_time)`.
fn hf_2467_passed(next_maintenance_time: TimePointSec) -> bool {
    next_maintenance_time > hardfork_core_2467_time()
}

/// `HARDFORK_CORE_2582_PASSED(head_block_time)`.
fn hf_2582_passed(head_time: TimePointSec) -> bool {
    head_time >= hardfork_core_2582_time()
}

/// `HARDFORK_CORE_2591_PASSED(head_block_time)`.
fn hf_2591_passed(head_time: TimePointSec) -> bool {
    head_time >= hardfork_core_2591_time()
}

/// `detail::_is_authorized_asset(d, acct, asset_obj)` from
/// `is_authorized_asset.cpp`.
///
/// It is local here until the evaluator wave gives it its own module. It is
/// `pub` because the C++ `is_authorized_asset` is a public inline function of
/// `graphene/chain/is_authorized_asset.hpp`, which the tests and other
/// libraries call.
pub fn is_authorized_asset(
    db: &Database,
    account: &AccountObject,
    asset: &AssetObject,
) -> bool {
    // committee-account is always allowed to transact after BSIP 86
    if db.head_block_time() >= hardfork_bsip_86_time()
        && account.get_id() == COMMITTEE_ACCOUNT
    {
        return true;
    }
    if let Some(allowed) = &account.allowed_assets {
        if !allowed.contains(&asset.get_id()) {
            return false;
        }
    }
    for id in account.blacklisting_accounts.iter() {
        if asset.options.blacklist_authorities.contains(id) {
            return false;
        }
    }
    if asset.options.whitelist_authorities.is_empty() {
        return true;
    }
    for id in account.whitelisting_accounts.iter() {
        if asset.options.whitelist_authorities.contains(id) {
            return true;
        }
    }
    false
}

impl CallOrderObject {
    /// `get_max_debt_to_cover(match_price, feed_price,
    /// maintenance_collateral_ratio, maintenance_collateralization)`.
    ///
    /// The C++ uses `boost::multiprecision::int256_t` for the exact rational
    /// bound; this port uses [`BigInt`] (the `fc::bigint` port), whose
    /// truncating division matches C++ integer division.
    pub fn get_max_debt_to_cover(
        &self,
        match_price: Price,
        feed_price: Price,
        maintenance_collateral_ratio: u16,
        maintenance_collateralization: Option<Price>,
    ) -> Result<ShareType, ChainError> {
        // be defensive here, make sure feed_price is in collateral / debt format
        let mut feed_price = feed_price;
        if feed_price.base.asset_id != self.call_price.base.asset_id {
            feed_price = feed_price.invert();
        }
        if feed_price.base.asset_id != self.call_price.base.asset_id
            || feed_price.quote.asset_id != self.call_price.quote.asset_id
        {
            return Err(ChainError::assert(
                "get_max_debt_to_cover: feed price asset type mismatch",
            ));
        }

        let after_core_hardfork_1270 = maintenance_collateralization.is_some();
        if let Some(mc) = &maintenance_collateralization {
            if mc.base.asset_id != self.call_price.base.asset_id
                || mc.quote.asset_id != self.call_price.quote.asset_id
            {
                return Err(ChainError::assert(
                    "get_max_debt_to_cover: maintenance collateralization asset type mismatch",
                ));
            }
        }

        // Feed protection: a call order is only called when its collateral
        // ratio is at most the maintenance collateral ratio.
        if (!after_core_hardfork_1270 && self.call_price > feed_price)
            || (after_core_hardfork_1270
                && self.collateralization() > maintenance_collateralization.unwrap())
        {
            return Ok(0);
        }

        let Some(target) = self.target_collateral_ratio else {
            // target cr is not set
            return Ok(self.debt);
        };

        // use mcr if target cr is too small
        let tcr = std::cmp::max(target, maintenance_collateral_ratio);

        let target_collateralization = if after_core_hardfork_1270 {
            price_times_ratio(
                &feed_price,
                &Ratio::new(tcr as i32, COLLATERAL_RATIO_DENOM as i32),
            )?
        } else {
            Price::default()
        };

        // be defensive here, make sure match_price is in collateral / debt format
        let mut match_price = match_price;
        if match_price.base.asset_id != self.call_price.base.asset_id {
            match_price = match_price.invert();
        }
        if match_price.base.asset_id != self.call_price.base.asset_id
            || match_price.quote.asset_id != self.call_price.quote.asset_id
        {
            return Err(ChainError::assert(
                "get_max_debt_to_cover: match price asset type mismatch",
            ));
        }

        let mp_debt_amt = BigInt::from_i64(match_price.quote.amount.get());
        let mp_coll_amt = BigInt::from_i64(match_price.base.amount.get());
        let fp_debt_amt = BigInt::from_i64(feed_price.quote.amount.get());
        let fp_coll_amt = BigInt::from_i64(feed_price.base.amount.get());
        let denom = BigInt::from_i64(COLLATERAL_RATIO_DENOM as i64);
        let tcr_big = BigInt::from_i64(tcr as i64);

        // firstly we calculate without the fraction (x), the result could be
        // a bit too small
        let mut numerator = &(&(&(&fp_coll_amt * &mp_debt_amt) * &BigInt::from_i64(self.debt))
            * &tcr_big)
            - &(&(&(&fp_debt_amt * &mp_debt_amt) * &BigInt::from_i64(self.collateral)) * &denom);
        if numerator < BigInt::zero() {
            // feed protected, actually should not be true here, just check
            return Ok(0);
        }

        let denominator = &(&(&fp_coll_amt * &mp_debt_amt) * &tcr_big)
            - &(&(&fp_debt_amt * &mp_coll_amt) * &denom);
        if denominator <= BigInt::zero() {
            // black swan
            return Ok(self.debt);
        }

        let debt_big = BigInt::from_i64(self.debt);
        let collateral_big = BigInt::from_i64(self.collateral);

        // note: if add 1 here, will result in 1.5x imperfection rate; however,
        // due to rounding, the result could still be a bit too big.
        let mut to_cover_i256 = numerator.div(&denominator);
        if to_cover_i256 >= debt_big {
            // avoid possible overflow
            return Ok(self.debt);
        }
        let to_cover_amt = to_cover_i256.to_i64();

        // stabilize
        let mut to_pay = mul_down(&Asset::new(to_cover_amt, self.debt_type()), &match_price)?;
        let mut to_cover = mul_down(&to_pay, &match_price)?;
        to_pay = mul_up(&to_cover, &match_price)?;

        if to_cover.amount.get() >= self.debt || to_pay.amount.get() >= self.collateral {
            // to be safe
            return Ok(self.debt);
        }
        if !(to_pay.amount.get() < self.collateral && to_cover.amount.get() < self.debt) {
            return Err(ChainError::assert("get_max_debt_to_cover: bad stabilization"));
        }

        // Check whether the collateral ratio after filled is high enough.
        let result_is_good = |to_cover: &Asset, to_pay: &Asset| -> Result<bool, ChainError> {
            if after_core_hardfork_1270 {
                let new_collateralization = div_assets(
                    &self.get_collateral().checked_sub(to_pay).map_err(ChainError::Exception)?,
                    &self.get_debt().checked_sub(to_cover).map_err(ChainError::Exception)?,
                )?;
                Ok(new_collateralization > target_collateralization)
            } else {
                let new_call_price = Price::call_price(
                    &self.get_debt().checked_sub(to_cover).map_err(ChainError::Exception)?,
                    &self.get_collateral().checked_sub(to_pay).map_err(ChainError::Exception)?,
                    tcr,
                );
                Ok(new_call_price > feed_price)
            }
        };

        // if the result is good, we return.
        if result_is_good(&to_cover, &to_pay)? {
            return Ok(to_cover.amount.get());
        }

        // be here, to_cover is too small due to rounding. deal with the fraction
        numerator = &numerator + &(&(&fp_coll_amt * &mp_debt_amt) * &tcr_big);
        to_cover_i256 = &numerator.div(&denominator) + &BigInt::from_i64(1);
        if to_cover_i256 >= debt_big {
            // avoid possible overflow
            to_cover_i256 = debt_big.clone();
        }
        let to_cover_amt = to_cover_i256.to_i64();

        let mut max_to_pay = if to_cover_amt == self.debt {
            self.get_collateral()
        } else {
            mul_up(&Asset::new(to_cover_amt, self.debt_type()), &match_price)?
        };
        if max_to_pay.amount.get() > self.collateral {
            max_to_pay.amount = fc_base::safe::Safe::new(self.collateral);
        }

        let mut max_to_cover = if max_to_pay.amount.get() == self.collateral {
            self.get_debt()
        } else {
            mul_down(&max_to_pay, &match_price)?
        };
        if max_to_cover.amount.get() >= self.debt {
            // to be safe
            max_to_pay.amount = fc_base::safe::Safe::new(self.collateral);
            max_to_cover.amount = fc_base::safe::Safe::new(self.debt);
        }

        if max_to_pay
            .checked_le(&to_pay)
            .map_err(ChainError::Exception)?
            || max_to_cover
                .checked_le(&to_cover)
                .map_err(ChainError::Exception)?
        {
            // strange data. should skip binary search and go on, but doesn't
            // help much
            return Ok(self.debt);
        }
        if !(max_to_pay.checked_gt(&to_pay).map_err(ChainError::Exception)?
            && max_to_cover
                .checked_gt(&to_cover)
                .map_err(ChainError::Exception)?)
        {
            return Err(ChainError::assert("get_max_debt_to_cover: bad maximums"));
        }

        let mut min_to_pay = to_pay;
        let mut min_to_cover = to_cover;

        // try with binary search to find a good value
        let mut max_is_ok = false;
        loop {
            // get the mean
            if match_price.base.amount < match_price.quote.amount {
                // step of collateral is smaller
                to_pay.amount = fc_base::safe::Safe::new(
                    (min_to_pay.amount.get() + max_to_pay.amount.get() + 1) / 2,
                );
                if to_pay.amount.get() == max_to_pay.amount.get() {
                    to_cover.amount = max_to_cover.amount;
                } else {
                    to_cover = mul_down(&to_pay, &match_price)?;
                    if to_cover.amount.get() >= max_to_cover.amount.get() {
                        // can be true when max_is_ok is false
                        to_pay.amount = max_to_pay.amount;
                        to_cover.amount = max_to_cover.amount;
                    } else {
                        // stabilization, no change or become smaller
                        to_pay = mul_up(&to_cover, &match_price)?;
                        if to_pay.amount.get() >= max_to_pay.amount.get() {
                            return Err(ChainError::assert(
                                "get_max_debt_to_cover: stabilization overflow",
                            ));
                        }
                    }
                }
            } else {
                // step of debt is smaller or equal
                to_cover.amount = fc_base::safe::Safe::new((min_to_cover.amount.get() + max_to_cover.amount.get()) / 2);
                if to_cover.amount.get() == max_to_cover.amount.get() {
                    to_pay.amount = max_to_pay.amount;
                } else {
                    to_pay = mul_up(&to_cover, &match_price)?;
                    if to_pay.amount.get() >= max_to_pay.amount.get() {
                        // can be true when max_is_ok is false
                        to_pay.amount = max_to_pay.amount;
                        to_cover.amount = max_to_cover.amount;
                    } else {
                        // stabilization, to_cover should have increased
                        to_cover = mul_down(&to_pay, &match_price)?;
                        if to_cover.amount.get() >= max_to_cover.amount.get() {
                            // to be safe
                            to_pay.amount = max_to_pay.amount;
                            to_cover.amount = max_to_cover.amount;
                        }
                    }
                }
            }

            // check again to see if we've moved away from the minimums, if
            // not, use the maximums directly
            if to_pay.amount.get() <= min_to_pay.amount.get()
                || to_cover.amount.get() <= min_to_cover.amount.get()
                || to_pay.amount.get() > max_to_pay.amount.get()
                || to_cover.amount.get() > max_to_cover.amount.get()
            {
                to_pay.amount = max_to_pay.amount;
                to_cover.amount = max_to_cover.amount;
            }

            // check the mean
            if to_pay.amount.get() == max_to_pay.amount.get()
                && (max_is_ok || to_pay.amount.get() == self.collateral)
            {
                return Ok(to_cover.amount.get());
            }
            if !(to_pay.amount.get() < self.collateral && to_cover.amount.get() < self.debt) {
                return Err(ChainError::assert("get_max_debt_to_cover: out of range"));
            }

            // Check whether the result is good
            if result_is_good(&to_cover, &to_pay)? {
                // good
                if to_pay.amount.get() == max_to_pay.amount.get() {
                    return Ok(to_cover.amount.get());
                }
                max_to_pay.amount = to_pay.amount;
                max_to_cover.amount = to_cover.amount;
                max_is_ok = true;
            } else {
                // not good
                if to_pay.amount.get() == max_to_pay.amount.get() {
                    break;
                }
                min_to_pay.amount = to_pay.amount;
                min_to_cover.amount = to_cover.amount;
            }
        }

        // be here, max_to_cover is too small due to rounding. search forward
        let mut d1 = 0i64;
        let mut d2 = 1i64;
        let mut d3 = 1i64;
        loop {
            if match_price.base.amount > match_price.quote.amount {
                // step of debt is smaller
                to_pay.amount = to_pay
                    .amount
                    .checked_add(fc_base::safe::Safe::new(d2))
                    .map_err(|error| ChainError::Exception(error.into()))?;
                if to_pay.amount.get() >= self.collateral {
                    return Ok(self.debt);
                }
                to_cover = mul_down(&to_pay, &match_price)?;
                if to_cover.amount.get() >= self.debt {
                    return Ok(self.debt);
                }
                to_pay = mul_up(&to_cover, &match_price)?;
                if to_pay.amount.get() >= self.collateral {
                    return Ok(self.debt);
                }
            } else {
                // step of collateral is smaller or equal
                to_cover.amount = to_cover
                    .amount
                    .checked_add(fc_base::safe::Safe::new(d2))
                    .map_err(|error| ChainError::Exception(error.into()))?;
                if to_cover.amount.get() >= self.debt {
                    return Ok(self.debt);
                }
                to_pay = mul_up(&to_cover, &match_price)?;
                if to_pay.amount.get() >= self.collateral {
                    return Ok(self.debt);
                }
                to_cover = mul_down(&to_pay, &match_price)?;
                if to_cover.amount.get() >= self.debt {
                    return Ok(self.debt);
                }
            }

            // defensive check
            if !(to_pay.amount.get() < self.collateral && to_cover.amount.get() < self.debt) {
                return Err(ChainError::assert("get_max_debt_to_cover: out of range"));
            }

            // Check whether the result is good
            if result_is_good(&to_cover, &to_pay)? {
                return Ok(to_cover.amount.get());
            }

            d1 = d2;
            d2 = d3;
            d3 = d1 + d2;
        }
    }
}

impl Database {
    /// Add a fee to the right counter of an asset's dynamic data.
    ///
    /// This is the database half of `asset_object::accumulate_fee`; the
    /// classification is [`AssetObject::fee_bucket`].
    pub fn accumulate_fee(&mut self, asset_id: AssetId, fee: &Asset) -> Result<(), ChainError> {
        if fee.amount.get() == 0 {
            return Ok(());
        }
        if fee.amount.get() < 0 {
            return Err(ChainError::assert("Fee amount must be non-negative."));
        }
        let asset = self.get::<AssetObject>(asset_id.to_object_id())?.clone();
        let bucket = asset.fee_bucket(self, fee).ok_or_else(|| {
            ChainError::Chain(format!(
                "Asset {} cannot accept fee of asset {}.",
                asset.get_id(),
                fee.asset_id
            ))
        })?;
        let dynamic_id = asset.dynamic_asset_data_id.to_object_id();
        self.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| match bucket {
            FeeBucket::AccumulatedFees => dynamic.accumulated_fees += fee.amount.get(),
            FeeBucket::AccumulatedCollateralFees => {
                dynamic.accumulated_collateral_fees += fee.amount.get()
            }
        })?;
        Ok(())
    }

    /// `database::calculate_market_fee(trade_asset, trade_amount, is_maker)`.
    pub fn calculate_market_fee(
        &self,
        trade_asset: &AssetObject,
        trade_amount: &Asset,
        is_maker: bool,
    ) -> Result<Asset, ChainError> {
        if trade_asset.get_id() != trade_amount.asset_id {
            return Err(ChainError::assert(
                "calculate_market_fee: asset ids do not match",
            ));
        }

        if !trade_asset.charges_market_fees() {
            return Ok(trade_asset.amount(0));
        }
        // Optimization: the fee is zero for a maker order at 0% maker fee.
        if is_maker && trade_asset.options.market_fee_percent == 0 {
            return Ok(trade_asset.amount(0));
        }

        // Optimization: the fee is zero for a taker order at 0% taker fee.
        let taker_fee_percent = trade_asset.options.extensions.value.taker_fee_percent;
        if !is_maker && taker_fee_percent == Some(0) {
            return Ok(trade_asset.amount(0));
        }

        let fee_percent = if is_maker {
            trade_asset.options.market_fee_percent
        } else {
            taker_fee_percent.unwrap_or(trade_asset.options.market_fee_percent)
        };

        let value = calculate_percent(trade_amount.amount.get(), fee_percent)?;
        let mut percent_fee = trade_asset.amount(value);

        if percent_fee.amount > trade_asset.options.max_market_fee {
            percent_fee.amount = trade_asset.options.max_market_fee;
        }

        Ok(percent_fee)
    }

    /// `database::pay_market_fees(seller, recv_asset, receives, is_maker,
    /// calculated_market_fees)`.
    pub fn pay_market_fees(
        &mut self,
        seller: Option<&AccountObject>,
        recv_asset: &AssetObject,
        receives: Asset,
        is_maker: bool,
        calculated_market_fees: Option<&Asset>,
    ) -> Result<Asset, ChainError> {
        let market_fees = match calculated_market_fees {
            Some(fees) => *fees,
            None => self.calculate_market_fee(recv_asset, &receives, is_maker)?,
        };
        let mut issuer_fees = market_fees;
        if !issuer_fees
            .checked_le(&receives)
            .map_err(ChainError::Exception)?
        {
            return Err(ChainError::assert(
                "Market fee shouldn't be greater than receives",
            ));
        }

        // Don't dirty undo state if not actually collecting any fees.
        if issuer_fees.amount.get() > 0 {
            // Share market fees to the network.
            let network_percent = self
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent();
            if network_percent > 0 {
                let network_fees_amt =
                    calculate_percent(issuer_fees.amount.get(), network_percent)?;
                if network_fees_amt > issuer_fees.amount.get() {
                    return Err(ChainError::assert(
                        "Fee shared to the network shouldn't be greater than total market fee",
                    ));
                }
                if network_fees_amt > 0 {
                    let network_fees = recv_asset.amount(network_fees_amt);
                    self.deposit_market_fee_vesting_balance(COMMITTEE_ACCOUNT, network_fees)?;
                    issuer_fees = issuer_fees
                        .checked_sub(&network_fees)
                        .map_err(ChainError::Exception)?;
                }
            }
        }

        // Process the remaining fees.
        if issuer_fees.amount.get() > 0 {
            // calculate and pay rewards
            let mut reward = recv_asset.amount(0);

            let is_rewards_allowed = match seller {
                None => false,
                Some(seller) => {
                    let white_list = &recv_asset
                        .options
                        .extensions
                        .value
                        .whitelist_market_fee_sharing;
                    match white_list {
                        None => true,
                        Some(list) => {
                            list.is_empty() || list.contains(&seller.registrar)
                        }
                    }
                }
            };

            if is_rewards_allowed {
                let reward_percent = recv_asset.options.extensions.value.reward_percent;
                if let Some(reward_percent) = reward_percent {
                    if reward_percent > 0 {
                        let reward_value =
                            calculate_percent(issuer_fees.amount.get(), reward_percent)?;
                        let seller = seller.expect("rewards are only allowed with a seller");
                        let registrar_account =
                            self.get::<AccountObject>(seller.registrar.to_object_id())?.clone();
                        if reward_value > 0
                            && is_authorized_asset(self, &registrar_account, recv_asset)
                        {
                            reward = recv_asset.amount(reward_value);
                            if self.head_block_time() < hardfork_core_1774_time() {
                                if !reward
                                    .checked_lt(&issuer_fees)
                                    .map_err(ChainError::Exception)?
                                {
                                    return Err(ChainError::assert(
                                        "Market reward should be less than issuer fees",
                                    ));
                                }
                            } else if !reward
                                .checked_le(&issuer_fees)
                                .map_err(ChainError::Exception)?
                            {
                                return Err(ChainError::assert(
                                    "Market reward should not be greater than issuer fees",
                                ));
                            }
                            // cut referrer percent from reward
                            let mut registrar_reward = reward;

                            let mut registrar = seller.registrar;
                            let mut referrer = seller.referrer;

                            // After HF core-1800, funds going to the
                            // temp-account are redirected to committee.
                            if self.head_block_time() >= hardfork_core_1800_time() {
                                if registrar == TEMP_ACCOUNT {
                                    registrar = COMMITTEE_ACCOUNT;
                                }
                                if referrer == TEMP_ACCOUNT {
                                    referrer = COMMITTEE_ACCOUNT;
                                }
                            }

                            if referrer != registrar {
                                let referrer_rewards_value = calculate_percent(
                                    reward.amount.get(),
                                    seller.referrer_rewards_percentage,
                                )?;
                                let referrer_account =
                                    self.get::<AccountObject>(referrer.to_object_id())?.clone();
                                if referrer_rewards_value > 0
                                    && is_authorized_asset(
                                        self,
                                        &referrer_account,
                                        recv_asset,
                                    )
                                {
                                    if referrer_rewards_value > reward.amount.get() {
                                        return Err(ChainError::assert(
                                            "Referrer reward shouldn't be greater than total reward",
                                        ));
                                    }
                                    let referrer_reward =
                                        recv_asset.amount(referrer_rewards_value);
                                    registrar_reward = registrar_reward
                                        .checked_sub(&referrer_reward)
                                        .map_err(ChainError::Exception)?;
                                    self.deposit_market_fee_vesting_balance(
                                        referrer,
                                        referrer_reward,
                                    )?;
                                }
                            }
                            if registrar_reward.amount.get() > 0 {
                                self.deposit_market_fee_vesting_balance(
                                    registrar,
                                    registrar_reward,
                                )?;
                            }
                        }
                    }
                }
            }

            if issuer_fees.amount.get() > reward.amount.get() {
                let dynamic_id = recv_asset.dynamic_asset_data_id.to_object_id();
                let remainder = issuer_fees.amount.get() - reward.amount.get();
                self.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
                    dynamic.accumulated_fees += remainder;
                })?;
            }
        }

        Ok(market_fees)
    }

    /// `database::pay_force_settle_fees(collecting_asset, collat_receives)`.
    pub fn pay_force_settle_fees(
        &mut self,
        collecting_asset: &AssetObject,
        collat_receives: &Asset,
    ) -> Result<Asset, ChainError> {
        if collecting_asset.get_id() == collat_receives.asset_id {
            return Err(ChainError::assert(
                "pay_force_settle_fees: asset ids must differ",
            ));
        }

        let collecting_asset_id = collecting_asset.get_id();
        let bitasset = collecting_asset
            .bitasset_data(self)
            .ok_or_else(|| {
                ChainError::Chain(format!(
                    "pay_force_settle_fees: {collecting_asset_id} is not market issued"
                ))
            })?
            .clone();

        let Some(percent) = bitasset.options.extensions.value.force_settle_fee_percent else {
            return Ok(Asset::new(0, collat_receives.asset_id));
        };
        if percent == 0 {
            return Ok(Asset::new(0, collat_receives.asset_id));
        }

        let value = calculate_percent(collat_receives.amount.get(), percent)?;
        let settle_fee = Asset::new(value, collat_receives.asset_id);

        if value > 0 {
            self.accumulate_fee(collecting_asset_id, &settle_fee)?;
        }
        Ok(settle_fee)
    }

    /// `database::pay_order(receiver, receives, pays)`.
    pub fn pay_order(
        &mut self,
        receiver: &AccountObject,
        receives: &Asset,
        pays: &Asset,
    ) -> Result<(), ChainError> {
        if pays.asset_id == AssetId::default() {
            let stats_id = self.get_account_stats_by_owner(receiver.get_id()).base.id;
            self.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.total_core_in_orders -= pays.amount.get();
            })?;
        }
        self.adjust_balance(receiver.get_id(), *receives)
    }

    /// `database::cleanup_and_remove_limit_order(order)`.
    pub fn cleanup_and_remove_limit_order(&mut self, order_id: ObjectIdType) -> Result<(), ChainError> {
        let order = self.get::<LimitOrderObject>(order_id)?.clone();
        if let Some(take_profit_id) = order.take_profit_order_id {
            self.modify::<LimitOrderObject, _>(take_profit_id.to_object_id(), |linked| {
                linked.take_profit_order_id = None;
            })?;
        }
        self.remove(order_id)?;
        Ok(())
    }
}

/// `maybe_cull_small_order(db, order)`: cancel an order whose sale would
/// receive nothing, returning whether it was culled.
pub fn maybe_cull_small_order(db: &mut Database, order_id: ObjectIdType) -> Result<bool, ChainError> {
    let order = db.get::<LimitOrderObject>(order_id)?.clone();
    if order.amount_to_receive().amount.get() == 0 {
        if order.deferred_fee > 0 && db.head_block_time() <= hardfork_core_604_time() {
            cancel_limit_order(db, order_id, true, true)?;
        } else {
            cancel_limit_order(db, order_id, true, false)?;
        }
        return Ok(true);
    }
    Ok(false)
}

/// `database::cancel_limit_order(order, create_virtual_op, skip_cancel_fee)`.
pub fn cancel_limit_order(
    db: &mut Database,
    order_id: ObjectIdType,
    create_virtual_op: bool,
    skip_cancel_fee: bool,
) ->Result<(), ChainError> {
    let order = db.get::<LimitOrderObject>(order_id)?.clone();

    // if need to create a virtual op, try to deduct a cancellation fee here.
    // There are two scenarios when an order is cancelled and a virtual op is
    // created:
    // 1. due to expiration: always deduct a fee if there is any fee deferred;
    // 2. due to cull_small: deduct a fee after hard fork 604, but not before
    //    (skip_cancel_fee is set).
    let mut seller_acc_stats_loaded = false;
    let mut deferred_fee_asset_dyn_data_loaded = false;
    let mut vop = LimitOrderCancelOperation::default();
    let mut deferred_fee = order.deferred_fee;
    let mut deferred_paid_fee = order.deferred_paid_fee;

    if create_virtual_op {
        vop.order = LimitOrderId::from_object_id(order_id)?;
        vop.fee_paying_account = order.seller;
        // only deduct fee if not skipping fee, and there is any fee deferred
        if !skip_cancel_fee && deferred_fee > 0 {
            let mut core_cancel_fee = db
                .current_fee_schedule()
                .calculate_fee(&vop)
                .map_err(ChainError::Exception)?;
            // cap the fee
            if core_cancel_fee.amount.get() > deferred_fee {
                core_cancel_fee.amount = fc_base::safe::Safe::new(deferred_fee);
            }
            // if there is any CORE fee to deduct, redirect it to the
            // referral program
            if core_cancel_fee.amount.get() > 0 {
                seller_acc_stats_loaded = true;
                let stats_id = db.get_account_stats_by_owner(order.seller).base.id;
                let cashback_threshold = db
                    .get_global_properties()
                    .parameters
                    .cashback_vesting_threshold;
                db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                    statistics.pay_fee(core_cancel_fee.amount.get(), cashback_threshold.get());
                })?;
                deferred_fee -= core_cancel_fee.amount.get();
                // handle originally paid fee if any:
                //   to_deduct = round_up(paid_fee * core_cancel_fee /
                //                         deferred_core_fee_before_deduct)
                if deferred_paid_fee.amount.get() == 0 {
                    vop.fee = core_cancel_fee;
                } else {
                    let fee128 = (deferred_paid_fee.amount.get() as u128)
                        .wrapping_mul(core_cancel_fee.amount.get() as u128);
                    // to round up
                    let fee128 = fee128
                        .wrapping_add(order.deferred_fee as u128)
                        .wrapping_sub(1)
                        / order.deferred_fee as u128;
                    let cancel_fee_amount = fee128 as i64;
                    // cancel_fee should be positive, pay it to the asset's
                    // accumulated_fees
                    deferred_fee_asset_dyn_data_loaded = true;
                    let fee_asset_dynamic_id = db
                        .get::<AssetObject>(deferred_paid_fee.asset_id.to_object_id())?
                        .dynamic_asset_data_id
                        .to_object_id();
                    db.modify::<AssetDynamicDataObject, _>(fee_asset_dynamic_id, |dynamic| {
                        dynamic.accumulated_fees += cancel_fee_amount;
                    })?;
                    // cancel_fee should be no more than deferred_paid_fee
                    deferred_paid_fee.amount = fc_base::safe::Safe::new(deferred_paid_fee.amount.get() - cancel_fee_amount);
                    vop.fee = Asset::new(cancel_fee_amount, deferred_paid_fee.asset_id);
                }
            }
        }
    }

    // refund funds in order
    let refunded = order.amount_for_sale();
    if refunded.asset_id == AssetId::default() {
        if !seller_acc_stats_loaded {
            seller_acc_stats_loaded = true;
        }
        let stats_id = db.get_account_stats_by_owner(order.seller).base.id;
        db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
            statistics.total_core_in_orders -= refunded.amount.get();
        })?;
    }
    db.adjust_balance(order.seller, refunded)?;
    let _ = seller_acc_stats_loaded;

    // refund fee
    // could be virtual op or real op here
    if order.deferred_paid_fee.amount.get() == 0 {
        // be here, order.create_time <= HARDFORK_CORE_604_TIME, or fee paid
        // in CORE, or no fee to refund.
        db.adjust_balance(order.seller, Asset::new(deferred_fee, AssetId::default()))?;
    } else {
        // need to refund fee in originally paid asset
        db.adjust_balance(order.seller, deferred_paid_fee)?;
        // be here, must have: fee_asset != CORE
        if !deferred_fee_asset_dyn_data_loaded {
            deferred_fee_asset_dyn_data_loaded = true;
        }
        let fee_asset_dynamic_id = db
            .get::<AssetObject>(deferred_paid_fee.asset_id.to_object_id())?
            .dynamic_asset_data_id
            .to_object_id();
        db.modify::<AssetDynamicDataObject, _>(fee_asset_dynamic_id, |dynamic| {
            dynamic.fee_pool += deferred_fee;
        })?;
    }
    let _ = deferred_fee_asset_dyn_data_loaded;

    if create_virtual_op {
        let op_id = db.push_applied_operation(&Operation::LimitOrderCancel(vop), true);
        db.set_applied_operation_result(op_id, &OperationResult::Asset(refunded));
    }

    db.cleanup_and_remove_limit_order(order_id)
}

impl Database {
    /// `database::cancel_settle_order(order)`.
    pub fn cancel_settle_order_object(&mut self, order_id: ObjectIdType) -> Result<(), ChainError> {
        let order = self.get::<ForceSettlementObject>(order_id)?.clone();
        self.adjust_balance(order.owner, order.balance)?;
        let op = protocol::asset::asset_ops::AssetSettleCancelOperation {
            settlement: ForceSettlementId::from_object_id(order_id)?,
            account: order.owner,
            amount: order.balance,
            ..Default::default()
        };
        self.push_applied_operation(&Operation::AssetSettleCancel(op), true);
        self.remove(order_id)?;
        Ok(())
    }

    /// `database::fill_call_order(order, pays, receives, fill_price,
    /// is_maker, margin_call_fee, reduce_current_supply)`.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_call_order(
        &mut self,
        order_id: ObjectIdType,
        pays: &Asset,
        receives: &Asset,
        fill_price: &Price,
        is_maker: bool,
        margin_call_fee: &Asset,
        reduce_current_supply: bool,
    ) -> Result<bool, ChainError> {
        let order = self.get::<CallOrderObject>(order_id)?.clone();
        if order.debt_type() != receives.asset_id {
            return Err(ChainError::assert("fill_call_order: debt asset mismatch"));
        }
        if order.collateral_type() != pays.asset_id {
            return Err(ChainError::assert(
                "fill_call_order: collateral asset mismatch",
            ));
        }
        if order.collateral < pays.amount.get() {
            return Err(ChainError::assert(
                "fill_call_order: not enough collateral",
            ));
        }

        let mia = self.get::<AssetObject>(receives.asset_id.to_object_id())?.clone();
        if !mia.is_market_issued() {
            return Err(ChainError::assert("fill_call_order: not market issued"));
        }
        let bitasset = mia
            .bitasset_data(self)
            .ok_or_else(|| ChainError::Chain("fill_call_order: no bitasset data".to_string()))?
            .clone();

        let mut collateral_freed: Option<Asset> = None;
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        self.modify::<CallOrderObject, _>(order_id, |o| {
            o.debt -= receives.amount.get();
            o.collateral -= pays.amount.get();
            if o.debt == 0 {
                // is the whole debt paid?
                collateral_freed = Some(o.get_collateral());
                o.collateral = 0;
            } else {
                // update call_price after core-343 hard fork, but don't
                // update call_price after core-1270 hard fork
                if maint_time <= hardfork_core_1270_time()
                    && maint_time > hardfork_core_343_time()
                {
                    o.call_price = Price::call_price(
                        &o.get_debt(),
                        &o.get_collateral(),
                        bitasset.current_feed.maintenance_collateral_ratio,
                    );
                }
            }
        })?;

        // update current supply
        if reduce_current_supply {
            let dynamic_id = mia.dynamic_asset_data_id.to_object_id();
            self.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
                dynamic.current_supply -= receives.amount.get();
            })?;
        }

        // If the whole debt is paid, adjust the borrower's collateral balance
        if let Some(freed) = collateral_freed {
            self.adjust_balance(order.borrower, freed)?;
        }

        // Update account statistics. order.collateral_type() == pays.asset_id
        if pays.asset_id == AssetId::default() {
            let stats_id = self.get_account_stats_by_owner(order.borrower).base.id;
            self.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.total_core_in_orders -= pays.amount.get();
                if let Some(freed) = collateral_freed {
                    statistics.total_core_in_orders -= freed.amount.get();
                }
            })?;
        }

        // BSIP74: Accumulate the collateral-denominated fee
        if margin_call_fee.amount.get() != 0 {
            self.accumulate_fee(mia.get_id(), margin_call_fee)?;
        }

        // virtual operation for account history
        let op = FillOrderOperation::new(
            order_id,
            order.borrower,
            *pays,
            *receives,
            *margin_call_fee,
            *fill_price,
            is_maker,
        );
        self.push_applied_operation(&Operation::FillOrder(op), true);

        let filled = collateral_freed.is_some();
        if filled {
            self.remove(order_id)?;
        }
        Ok(filled)
    }

    /// `database::fill_settle_order(settle, pays, receives, fill_price,
    /// is_maker, pay_force_settle_fee)`.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_settle_order(
        &mut self,
        settle_id: ObjectIdType,
        pays: &Asset,
        receives: &Asset,
        fill_price: &Price,
        is_maker: bool,
        pay_force_settle_fee: bool,
    ) -> Result<bool, ChainError> {
        let settle = self.get::<ForceSettlementObject>(settle_id)?.clone();
        let mut filled = false;

        let settle_owner = if self.head_block_time() >= hardfork_core_1780_time() {
            Some(self.get::<AccountObject>(settle.owner.to_object_id())?.clone())
        } else {
            None
        };
        let receives_asset = self.get::<AssetObject>(receives.asset_id.to_object_id())?.clone();
        let market_fees = self.pay_market_fees(
            settle_owner.as_ref(),
            &receives_asset,
            *receives,
            is_maker,
            None,
        )?;

        let market_fees_sub = receives
            .checked_sub(&market_fees)
            .map_err(ChainError::Exception)?;
        let force_settle_fees = if pay_force_settle_fee {
            let pays_asset = self.get::<AssetObject>(pays.asset_id.to_object_id())?.clone();
            self.pay_force_settle_fees(&pays_asset, &market_fees_sub)?
        } else {
            Asset::new(0, receives.asset_id)
        };

        let total_collateral_denominated_fees = market_fees
            .checked_add(&force_settle_fees)
            .map_err(ChainError::Exception)?;

        // If we don't consume the entire settle order:
        if pays
            .checked_lt(&settle.balance)
            .map_err(ChainError::Exception)?
        {
            self.modify::<ForceSettlementObject, _>(settle_id, |s| {
                s.balance = s
                    .balance
                    .checked_sub(pays)
                    .expect("the settle balance covers the fill");
            })?;
        } else {
            filled = true;
        }
        // Give released collateral not already taken as fees to the owner:
        let owner_receives = receives
            .checked_sub(&total_collateral_denominated_fees)
            .map_err(ChainError::Exception)?;
        self.adjust_balance(settle.owner, owner_receives)?;

        if pays.asset_id == receives.asset_id {
            return Err(ChainError::assert("fill_settle_order: asset ids match"));
        }
        let op = FillOrderOperation::new(
            settle_id,
            settle.owner,
            *pays,
            *receives,
            total_collateral_denominated_fees,
            *fill_price,
            is_maker,
        );
        self.push_applied_operation(&Operation::FillOrder(op), true);

        if filled {
            self.remove(settle_id)?;
        }
        Ok(filled)
    }
}

impl Database {
    /// `database::process_limit_order_on_fill(order, order_receives)`.
    ///
    /// Returns the id of a newly created take-profit order, if any. Failures
    /// of the automatic action are logged by the C++ and ignored.
    pub fn process_limit_order_on_fill(
        &mut self,
        order_id: ObjectIdType,
        order_receives: &Asset,
    ) -> Result<Option<LimitOrderId>, ChainError> {
        let order = self.get::<LimitOrderObject>(order_id)?.clone();
        if order.on_fill.is_empty() {
            return Ok(None);
        }
        let take_profit_action = order.get_take_profit_action().clone();

        let amount128 = (order_receives.amount.get() as u128)
            .wrapping_mul(take_profit_action.size_percent as u128)
            .wrapping_add((HUNDRED_PERCENT - 1) as u128)
            / HUNDRED_PERCENT as u128;
        // Defensive code, should not happen.
        if amount128 == 0 {
            return Ok(None);
        }
        let mut for_sale = Asset::new(amount128 as i64, order_receives.asset_id);

        let head_time = self.head_block_time();
        let expiration = if time_max().sec_since_epoch() - take_profit_action.expiration_seconds
            > head_time.sec_since_epoch()
        {
            add_seconds(head_time, take_profit_action.expiration_seconds)
        } else {
            time_max()
        };

        if let Some(take_profit_id) = order.take_profit_order_id {
            // Update existing take profit order
            let mut op = protocol::asset::market::LimitOrderUpdateOperation {
                seller: order.seller,
                order: take_profit_id,
                delta_amount_to_sell: Some(for_sale),
                new_expiration: Some(expiration.into()),
                ..Default::default()
            };

            // The C++ catches fc::exception here: the action can fail (for
            // example a blacklisted account or an insufficient fee balance).
            let attempt = (|| -> Result<(), ChainError> {
                op.fee = if take_profit_action.fee_asset_id == AssetId::default() {
                    self.current_fee_schedule()
                        .calculate_fee(&op)
                        .map_err(ChainError::Exception)?
                } else {
                    let fee_asset =
                        self.get::<AssetObject>(take_profit_action.fee_asset_id.to_object_id())?;
                    self.current_fee_schedule()
                        .calculate_fee_with_core_exchange_rate(
                            &op,
                            &fee_asset.options.core_exchange_rate,
                        )
                        .map_err(ChainError::Exception)?
                };

                if take_profit_id.to_object_id() > order_id {
                    // The linked take profit order was generated by this order
                    let take_profit_order =
                        self.get::<LimitOrderObject>(take_profit_id.to_object_id())?.clone();
                    for_sale.amount = for_sale
                        .amount
                        .checked_add(fc_base::safe::Safe::new(take_profit_order.for_sale))
                        .map_err(|error| ChainError::Exception(error.into()))?;
                    let sell_price = price_times_ratio(
                        &order.sell_price.invert(),
                        &Ratio::new(
                            HUNDRED_PERCENT as i32,
                            HUNDRED_PERCENT as i32 + take_profit_action.spread_percent as i32,
                        ),
                    )?;
                    let new_min_to_receive = mul_up(&for_sale, &sell_price)?;
                    op.new_price = Some(div_assets(&for_sale, &new_min_to_receive)?);
                }
                // else do not update order price

                if let Some(new_price) = &op.new_price {
                    if !(new_price.invert() > order.sell_price) {
                        return Err(ChainError::assert(
                            "Internal error: the take profit order should not match the current order",
                        ));
                    }
                }

                let mut eval_state = crate::db_init::TransactionEvaluationState::new();
                eval_state.skip_limit_order_price_check = true;
                self.try_push_virtual_operation(
                    &mut eval_state,
                    &Operation::LimitOrderUpdate(op),
                )?;
                Ok(())
            })();
            let _ = attempt;
            Ok(None)
        } else {
            // Create a new take profit order
            let mut op = protocol::asset::market::LimitOrderCreateOperation {
                seller: order.seller,
                amount_to_sell: for_sale,
                expiration: expiration.into(),
                ..Default::default()
            };
            if take_profit_action.repeat {
                op.extensions.value.on_fill = Some(order.on_fill.clone());
            }

            let attempt = (|| -> Result<LimitOrderId, ChainError> {
                op.fee = if take_profit_action.fee_asset_id == AssetId::default() {
                    self.current_fee_schedule()
                        .calculate_fee(&op)
                        .map_err(ChainError::Exception)?
                } else {
                    let fee_asset =
                        self.get::<AssetObject>(take_profit_action.fee_asset_id.to_object_id())?;
                    self.current_fee_schedule()
                        .calculate_fee_with_core_exchange_rate(
                            &op,
                            &fee_asset.options.core_exchange_rate,
                        )
                        .map_err(ChainError::Exception)?
                };

                let sell_price = price_times_ratio(
                    &order.sell_price.invert(),
                    &Ratio::new(
                        HUNDRED_PERCENT as i32,
                        HUNDRED_PERCENT as i32 + take_profit_action.spread_percent as i32,
                    ),
                )?;
                op.min_to_receive = mul_up(&for_sale, &sell_price)?;

                if !(op.get_price().map_err(ChainError::Exception)?.invert() > order.sell_price)
                {
                    return Err(ChainError::assert(
                        "Internal error: the take profit order should not match the current order",
                    ));
                }

                let mut eval_state = crate::db_init::TransactionEvaluationState::new();
                let op_result = self.try_push_virtual_operation(
                    &mut eval_state,
                    &Operation::LimitOrderCreate(op),
                )?;
                match op_result {
                    OperationResult::ObjectId(id) => LimitOrderId::from_object_id(id)
                        .map_err(|error| ChainError::Chain(error.to_string())),
                    other => Err(ChainError::Chain(format!(
                        "unexpected result of creating a take profit order: {other:?}"
                    ))),
                }
            })();
            match attempt {
                Ok(id) => Ok(Some(id)),
                Err(_) => Ok(None),
            }
        }
    }
}

impl Database {
    /// `database::match(taker, maker, match_price)` on two limit orders.
    pub fn match_limit_limit(
        &mut self,
        taker_id: ObjectIdType,
        maker_id: ObjectIdType,
        match_price: &Price,
    ) -> Result<MatchResultType, ChainError> {
        let taker = self.get::<LimitOrderObject>(taker_id)?.clone();
        let maker = self.get::<LimitOrderObject>(maker_id)?.clone();
        if taker.sell_price.quote.asset_id != maker.sell_price.base.asset_id
            || taker.sell_price.base.asset_id != maker.sell_price.quote.asset_id
        {
            return Err(ChainError::assert("match: orders are not opposite"));
        }
        if taker.for_sale <= 0 || maker.for_sale <= 0 {
            return Err(ChainError::assert("match: empty order"));
        }
        if maker.is_settled_debt {
            self.match_limit_settled_debt(taker_id, maker_id, match_price)
        } else {
            self.match_limit_normal_limit(taker_id, maker_id, match_price)
        }
    }

    /// `database::match_limit_normal_limit(taker, maker, match_price)`.
    fn match_limit_normal_limit(
        &mut self,
        taker_id: ObjectIdType,
        maker_id: ObjectIdType,
        match_price: &Price,
    ) -> Result<MatchResultType, ChainError> {
        let taker = self.get::<LimitOrderObject>(taker_id)?.clone();
        let maker = self.get::<LimitOrderObject>(maker_id)?.clone();
        if maker.is_settled_debt || taker.is_settled_debt {
            return Err(ChainError::assert(
                "Internal error: settled debt in normal limit match",
            ));
        }

        let taker_for_sale = taker.amount_for_sale();
        let maker_for_sale = maker.amount_for_sale();

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_342 = maint_time <= hardfork_core_342_time();

        let mut cull_taker = false;
        let taker_receives;
        let maker_receives;
        if taker_for_sale
            .checked_le(&mul_down(&maker_for_sale, match_price)?)
            .map_err(ChainError::Exception)?
        {
            // rounding down here should be fine
            taker_receives = mul_down(&taker_for_sale, match_price)?;
            // It is possible that the taker is paying something for nothing
            // due to a partially filled last loop; see it as filled.
            if taker_receives.amount.get() == 0 && maint_time > hardfork_core_184_time() {
                return Ok(MatchResultType::OnlyTakerFilled);
            }
            if before_core_hardfork_342 {
                maker_receives = taker_for_sale;
            } else {
                // The remaining amount in the taker would be too small, so
                // fill_limit_order() culls it.
                maker_receives = mul_up(&taker_receives, match_price)?;
                cull_taker = true;
            }
        } else {
            maker_receives = mul_down(&maker_for_sale, match_price)?;
            if before_core_hardfork_342 {
                taker_receives = maker_for_sale;
            } else {
                taker_receives = mul_up(&maker_receives, match_price)?;
            }
        }

        let maker_pays = taker_receives;
        let taker_pays = maker_receives;

        if before_core_hardfork_342
            && !(taker_pays == taker.amount_for_sale() || maker_pays == maker.amount_for_sale())
        {
            return Err(ChainError::assert("match: nothing was fully filled"));
        }

        // the first param of match() is taker
        let taker_filled = self.fill_limit_order(
            taker_id,
            &taker_pays,
            &taker_receives,
            cull_taker,
            match_price,
            false,
        )?;
        // the second param of match() is maker
        let maker_filled = self.fill_limit_order(
            maker_id,
            &maker_pays,
            &maker_receives,
            true,
            match_price,
            true,
        )?;

        let result = get_match_result(taker_filled, maker_filled);
        if result == MatchResultType::NoneFilled {
            return Err(ChainError::assert("match: no order was filled"));
        }
        Ok(result)
    }

    /// `database::match_limit_settled_debt(taker, maker, match_price)`:
    /// the maker behaves like a call order.
    fn match_limit_settled_debt(
        &mut self,
        taker_id: ObjectIdType,
        maker_id: ObjectIdType,
        match_price: &Price,
    ) -> Result<MatchResultType, ChainError> {
        let taker = self.get::<LimitOrderObject>(taker_id)?.clone();
        let maker = self.get::<LimitOrderObject>(maker_id)?.clone();
        if !maker.is_settled_debt || taker.is_settled_debt {
            return Err(ChainError::assert(
                "Internal error: settled debt maker expected",
            ));
        }

        let mut cull_taker = false;
        let mut maker_filled = false;

        let mia_id = maker.receive_asset_id();
        let mia = self.get::<AssetObject>(mia_id.to_object_id())?.clone();
        let bitasset = mia
            .bitasset_data(self)
            .ok_or_else(|| ChainError::Chain("match: no bitasset data".to_string()))?
            .clone();

        let usd_for_sale = taker.amount_for_sale();
        let usd_to_buy = Asset::new(bitasset.individual_settlement_debt, maker.receive_asset_id());

        let call_receives;
        let order_receives;
        if usd_to_buy
            .checked_gt(&usd_for_sale)
            .map_err(ChainError::Exception)?
        {
            // fill taker limit order
            order_receives = mul_down(&usd_for_sale, match_price)?;
            // It is possible that the taker is paying something for nothing
            // due to a partially filled last loop.
            if order_receives.amount.get() == 0 {
                return Ok(MatchResultType::OnlyTakerFilled);
            }
            call_receives = mul_up(&order_receives, match_price)?;
            cull_taker = true;
        } else {
            // fill maker "call order"
            call_receives = usd_to_buy;
            order_receives = maker.amount_for_sale();
            maker_filled = true;
        }

        let taker_filled = self.fill_limit_order(
            taker_id,
            &call_receives,
            &order_receives,
            cull_taker,
            match_price,
            false,
        )?;

        let head_time = self.head_block_time();
        let after_core_hardfork_2591 = hf_2591_passed(head_time);

        let mut call_pays = order_receives;
        if maker_filled {
            // Regardless of hf core-2591
            call_pays.amount = fc_base::safe::Safe::new(bitasset.individual_settlement_fund);
        } else if maker.for_sale != bitasset.individual_settlement_fund {
            // implies hf core-2591
            call_pays = mul_down(
                &call_receives,
                &bitasset
                    .get_individual_settlement_price()
                    .map_err(ChainError::Exception)?,
            )?;
        }
        if call_pays
            .checked_lt(&order_receives)
            .map_err(ChainError::Exception)?
        {
            // be defensive, maybe unnecessary
            call_pays = order_receives;
        }
        let collateral_fee = call_pays
            .checked_sub(&order_receives)
            .map_err(ChainError::Exception)?;

        // Reduce current supply, and accumulate collateral fees
        let mia_dynamic_id = mia.dynamic_asset_data_id.to_object_id();
        self.modify::<AssetDynamicDataObject, _>(mia_dynamic_id, |dynamic| {
            dynamic.current_supply -= call_receives.amount.get();
            dynamic.accumulated_collateral_fees += collateral_fee.amount.get();
        })?;

        // Push fill_order virtual operation
        let op = FillOrderOperation::new(
            maker_id,
            maker.seller,
            call_pays,
            call_receives,
            collateral_fee,
            *match_price,
            true,
        );
        self.push_applied_operation(&Operation::FillOrder(op), true);

        // Update bitasset data
        let bitasset_id = bitasset.base.id;
        self.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.individual_settlement_debt -= call_receives.amount.get();
            data.individual_settlement_fund -= call_pays.amount.get();
        })?;

        // Update the maker order
        if maker_filled {
            self.remove(maker_id)?;
        } else {
            let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            self.modify::<LimitOrderObject, _>(maker_id, |order| {
                if after_core_hardfork_2591 {
                    // Note: for simplicity, only update the price when needed
                    let settled_debt =
                        Asset::new(bitasset.individual_settlement_debt, order.receive_asset_id());
                    order.for_sale = settled_debt
                        .multiply_and_round_up(&order.sell_price)
                        .expect("the settled debt price is valid")
                        .amount
                        .get();
                    if order.for_sale > bitasset.individual_settlement_fund {
                        // be defensive, maybe unnecessary
                        order.for_sale = bitasset.individual_settlement_fund;
                        order.sell_price = bitasset
                            .get_individual_settlement_price()
                            .map(|price| price.invert())
                            .unwrap_or_default();
                    }
                } else {
                    order.for_sale = bitasset.individual_settlement_fund;
                    order.sell_price = bitasset
                        .get_individual_settlement_price()
                        .map(|price| price.invert())
                        .unwrap_or_default();
                }
                // Note: filled_amount is not updated, but that should be fine
            })?;
        }

        Ok(get_match_result(taker_filled, maker_filled))
    }

    /// `database::match_settled_debt_limit(taker, maker, match_price)`:
    /// the taker behaves like a call order.
    fn match_settled_debt_limit(
        &mut self,
        taker_id: ObjectIdType,
        maker_id: ObjectIdType,
        match_price: &Price,
    ) -> Result<MatchResultType, ChainError> {
        let taker = self.get::<LimitOrderObject>(taker_id)?.clone();
        let maker = self.get::<LimitOrderObject>(maker_id)?.clone();
        if maker.is_settled_debt || !taker.is_settled_debt {
            return Err(ChainError::assert(
                "Internal error: settled debt taker expected",
            ));
        }

        let mut taker_filled = false;

        let mia_id = taker.receive_asset_id();
        let mia = self.get::<AssetObject>(mia_id.to_object_id())?.clone();
        let bitasset = mia
            .bitasset_data(self)
            .ok_or_else(|| ChainError::Chain("match: no bitasset data".to_string()))?
            .clone();

        let usd_for_sale = maker.amount_for_sale();
        let usd_to_buy = Asset::new(bitasset.individual_settlement_debt, taker.receive_asset_id());

        let call_receives;
        let order_receives;
        if usd_to_buy
            .checked_gt(&usd_for_sale)
            .map_err(ChainError::Exception)?
        {
            // fill maker limit order
            order_receives = mul_down(&usd_for_sale, match_price)?;
            call_receives = mul_up(&order_receives, match_price)?;
        } else {
            // fill taker "call order"
            call_receives = usd_to_buy;
            order_receives = mul_up(&call_receives, match_price)?;
            taker_filled = true;
        }

        let mut call_pays = order_receives;
        if taker_filled {
            call_pays.amount = fc_base::safe::Safe::new(bitasset.individual_settlement_fund);
        } else if taker.for_sale != bitasset.individual_settlement_fund {
            call_pays = mul_down(
                &call_receives,
                &bitasset
                    .get_individual_settlement_price()
                    .map_err(ChainError::Exception)?,
            )?;
        }
        if call_pays
            .checked_lt(&order_receives)
            .map_err(ChainError::Exception)?
        {
            call_pays = order_receives;
        }
        let collateral_fee = call_pays
            .checked_sub(&order_receives)
            .map_err(ChainError::Exception)?;

        let mia_dynamic_id = mia.dynamic_asset_data_id.to_object_id();
        self.modify::<AssetDynamicDataObject, _>(mia_dynamic_id, |dynamic| {
            dynamic.current_supply -= call_receives.amount.get();
            dynamic.accumulated_collateral_fees += collateral_fee.amount.get();
        })?;

        let op = FillOrderOperation::new(
            taker_id,
            taker.seller,
            call_pays,
            call_receives,
            collateral_fee,
            *match_price,
            false,
        );
        self.push_applied_operation(&Operation::FillOrder(op), true);

        let bitasset_id = bitasset.base.id;
        self.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.individual_settlement_debt -= call_receives.amount.get();
            data.individual_settlement_fund -= call_pays.amount.get();
        })?;

        if taker_filled {
            self.remove(taker_id)?;
        } else {
            let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            self.modify::<LimitOrderObject, _>(taker_id, |order| {
                let settled_debt =
                    Asset::new(bitasset.individual_settlement_debt, order.receive_asset_id());
                order.for_sale = settled_debt
                    .multiply_and_round_up(&order.sell_price)
                    .expect("the settled debt price is valid")
                    .amount
                    .get();
                if order.for_sale > bitasset.individual_settlement_fund {
                    // be defensive, maybe unnecessary
                    order.for_sale = bitasset.individual_settlement_fund;
                    order.sell_price = bitasset
                        .get_individual_settlement_price()
                        .map(|price| price.invert())
                        .unwrap_or_default();
                }
                // Note: filled_amount is not updated, but that should be fine
            })?;
        }

        let maker_filled = self.fill_limit_order(
            maker_id,
            &call_receives,
            &order_receives,
            true,
            match_price,
            true,
        )?;

        Ok(get_match_result(taker_filled, maker_filled))
    }
}

impl Database {
    /// `database::match(bid, ask, match_price, bitasset, call_pays_price)`:
    /// match a limit order against a call order.
    pub fn match_limit_call(
        &mut self,
        bid_id: ObjectIdType,
        ask_id: ObjectIdType,
        match_price: &Price,
        bitasset_id: ObjectIdType,
        call_pays_price: &Price,
    ) -> Result<MatchResultType, ChainError> {
        let bid = self.get::<LimitOrderObject>(bid_id)?.clone();
        let ask = self.get::<CallOrderObject>(ask_id)?.clone();
        if bid.sell_asset_id() != ask.debt_type()
            || bid.receive_asset_id() != ask.collateral_type()
        {
            return Err(ChainError::assert("match: limit and call are not opposite"));
        }
        if bid.for_sale <= 0 || ask.debt <= 0 || ask.collateral <= 0 {
            return Err(ChainError::assert("match: empty order"));
        }

        let mut cull_taker = false;

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_1270 = maint_time <= hardfork_core_1270_time();
        let after_core_hardfork_2481 = hf_2481_passed(maint_time);

        let head_time = self.head_block_time();
        let after_core_hardfork_2582 = hf_2582_passed(head_time);

        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        let feed_price = if after_core_hardfork_2582 {
            bitasset.median_feed.settlement_price
        } else {
            bitasset.current_feed.settlement_price
        };
        let maintenance_collateral_ratio = bitasset.current_feed.maintenance_collateral_ratio;
        let maintenance_collateralization = if !before_core_hardfork_1270 {
            Some(bitasset.current_maintenance_collateralization)
        } else {
            None
        };

        let usd_for_sale = bid.amount_for_sale();
        let usd_to_buy = Asset::new(
            ask.get_max_debt_to_cover(
                *call_pays_price,
                feed_price,
                maintenance_collateral_ratio,
                maintenance_collateralization,
            )?,
            ask.debt_type(),
        );

        let call_pays;
        let call_receives;
        let order_receives;
        if usd_to_buy
            .checked_gt(&usd_for_sale)
            .map_err(ChainError::Exception)?
        {
            // fill limit order
            order_receives = mul_down(&usd_for_sale, match_price)?;
            // It is possible that the taker is paying something for nothing
            // due to a partially filled last loop.
            if order_receives.amount.get() == 0 {
                return Ok(MatchResultType::OnlyTakerFilled);
            }
            call_receives = mul_up(&order_receives, match_price)?;
            call_pays = if after_core_hardfork_2481 {
                // calculate with the updated call_receives
                mul_down(&call_receives, call_pays_price)?
            } else {
                // (same as match_price until BSIP-74)
                mul_down(&usd_for_sale, call_pays_price)?
            };
            cull_taker = true;
        } else {
            // fill call order
            call_receives = usd_to_buy;
            order_receives = mul_up(&usd_to_buy, match_price)?;
            call_pays = mul_up(&usd_to_buy, call_pays_price)?;
        }
        let order_pays = call_receives;

        // BSIP74: margin call fee, the difference between what the call order
        // pays and what the limit order receives.
        if !call_pays
            .checked_ge(&order_receives)
            .map_err(ChainError::Exception)?
        {
            return Err(ChainError::assert(
                "match: call pays less than order receives",
            ));
        }
        let margin_call_fee = call_pays
            .checked_sub(&order_receives)
            .map_err(ChainError::Exception)?;

        let taker_filled = self.fill_limit_order(
            bid_id,
            &order_pays,
            &order_receives,
            cull_taker,
            match_price,
            false,
        )?;
        let maker_filled = self.fill_call_order(
            ask_id,
            &call_pays,
            &call_receives,
            match_price,
            true,
            &margin_call_fee,
            true,
        )?;

        // Update current_feed after filling the call order if needed
        if bitasset.get_black_swan_response_method()
            == BlackSwanResponseType::NoSettlement.as_u8()
        {
            self.update_bitasset_current_feed_inner(bitasset_id, true)?;
        }

        // Note: the result can be none_filled when the call order has the
        // target collateral ratio option set.
        Ok(get_match_result(taker_filled, maker_filled))
    }

    /// `database::fill_limit_order(order, pays, receives, cull_if_small,
    /// fill_price, is_maker)`.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_limit_order(
        &mut self,
        order_id: ObjectIdType,
        pays: &Asset,
        receives: &Asset,
        mut cull_if_small: bool,
        fill_price: &Price,
        is_maker: bool,
    ) -> Result<bool, ChainError> {
        if self.head_block_time() < hardfork_555_time() {
            cull_if_small = true;
        }

        let order = self.get::<LimitOrderObject>(order_id)?.clone();
        if order.amount_for_sale().asset_id != pays.asset_id {
            return Err(ChainError::assert("fill_limit_order: pays asset mismatch"));
        }
        if pays.asset_id == receives.asset_id {
            return Err(ChainError::assert(
                "fill_limit_order: pays and receives match",
            ));
        }

        let seller = self.get::<AccountObject>(order.seller.to_object_id())?.clone();
        let receives_asset = self.get::<AssetObject>(receives.asset_id.to_object_id())?.clone();
        let issuer_fees =
            self.pay_market_fees(Some(&seller), &receives_asset, *receives, is_maker, None)?;

        let order_receives = receives
            .checked_sub(&issuer_fees)
            .map_err(ChainError::Exception)?;
        self.pay_order(&seller, &order_receives, pays)?;

        let op = FillOrderOperation::new(
            order_id,
            order.seller,
            *pays,
            *receives,
            issuer_fees,
            *fill_price,
            is_maker,
        );
        self.push_applied_operation(&Operation::FillOrder(op), true);

        // BSIP85: maker order creation fee discount.
        let maker_discount_percent = self
            .get_global_properties()
            .parameters
            .get_maker_fee_discount_percent();

        let mut deferred_fee = order.deferred_fee;
        let mut deferred_paid_fee = order.deferred_paid_fee;

        if deferred_paid_fee.amount.get() > 0 {
            // implies head_block_time() > HARDFORK_CORE_604_TIME
            let mut fee_pool_refund: ShareType = 0;
            if is_maker && maker_discount_percent > 0 {
                let refund =
                    calculate_percent(deferred_paid_fee.amount.get(), maker_discount_percent)?;
                if refund > 0 {
                    if refund > deferred_paid_fee.amount.get() {
                        return Err(ChainError::assert("Internal error"));
                    }
                    self.adjust_balance(
                        order.seller,
                        Asset::new(refund, deferred_paid_fee.asset_id),
                    )?;
                    deferred_paid_fee.amount =
                        fc_base::safe::Safe::new(deferred_paid_fee.amount.get() - refund);

                    // deferred_fee might be positive too
                    if deferred_fee <= 0 {
                        return Err(ChainError::assert("Internal error"));
                    }
                    fee_pool_refund = calculate_percent(deferred_fee, maker_discount_percent)?;
                    if fee_pool_refund > deferred_fee {
                        return Err(ChainError::assert("Internal error"));
                    }
                    deferred_fee -= fee_pool_refund;
                }
            }

            let fee_asset_dynamic_id = self
                .get::<AssetObject>(deferred_paid_fee.asset_id.to_object_id())?
                .dynamic_asset_data_id
                .to_object_id();
            self.modify::<AssetDynamicDataObject, _>(fee_asset_dynamic_id, |dynamic| {
                dynamic.accumulated_fees += deferred_paid_fee.amount.get();
                dynamic.fee_pool += fee_pool_refund;
            })?;
        }

        if order.deferred_fee > 0 {
            if order.deferred_paid_fee.amount.get() <= 0
                && is_maker
                && maker_discount_percent > 0
            {
                let refund = calculate_percent(deferred_fee, maker_discount_percent)?;
                if refund > 0 {
                    if refund > deferred_fee {
                        return Err(ChainError::assert("Internal error"));
                    }
                    self.adjust_balance(order.seller, Asset::new(refund, AssetId::default()))?;
                    deferred_fee -= refund;
                }
            }
            // else do nothing here: already processed above, or not needed
            if deferred_fee > 0 {
                let cashback_threshold = self
                    .get_global_properties()
                    .parameters
                    .cashback_vesting_threshold
                    .get();
                let stats_id = self.get_account_stats_by_owner(order.seller).base.id;
                self.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                    statistics.pay_fee(deferred_fee, cashback_threshold);
                })?;
            }
        }

        // Process on_fill for order_receives
        let new_take_profit_order_id =
            self.process_limit_order_on_fill(order_id, &order_receives)?;

        // If this order is fully filled
        if *pays == order.amount_for_sale() {
            self.cleanup_and_remove_limit_order(order_id)?;
            return Ok(true);
        }

        // This order is partially filled
        if let Some(new_take_profit_id) = new_take_profit_order_id {
            // A new take profit order is created, link this order to it
            self.modify::<LimitOrderObject, _>(new_take_profit_id.to_object_id(), |linked| {
                linked.take_profit_order_id = LimitOrderId::from_object_id(order_id).ok();
            })?;
        }
        self.modify::<LimitOrderObject, _>(order_id, |order| {
            order.for_sale -= pays.amount.get();
            order.filled_amount = crate::helpers::Uint128::new(
                order.filled_amount.value().wrapping_add(pays.amount.get() as u128),
            );
            order.deferred_fee = 0;
            order.deferred_paid_fee.amount = fc_base::safe::Safe::new(0);
            if let Some(new_take_profit_id) = new_take_profit_order_id {
                order.take_profit_order_id = Some(new_take_profit_id);
            }
        })?;
        if cull_if_small {
            return maybe_cull_small_order(self, order_id);
        }
        Ok(false)
    }
}

impl Database {
    /// `database::match(settle, call, match_price, bitasset, max_settlement,
    /// fill_price, is_margin_call = false)` with `settle_is_taker = true`.
    #[allow(clippy::too_many_arguments)]
    pub fn match_settle_call(
        &mut self,
        settle_id: ObjectIdType,
        call_id: ObjectIdType,
        match_price: &Price,
        bitasset_id: ObjectIdType,
        max_settlement: &Asset,
        fill_price: &Price,
        is_margin_call: bool,
    ) -> Result<Asset, ChainError> {
        self.match_impl(
            settle_id,
            call_id,
            match_price,
            bitasset_id,
            max_settlement,
            fill_price,
            is_margin_call,
            true,
        )
    }

    /// `database::match(call, settle, match_price, bitasset, max_settlement,
    /// fill_price)`: the call order is the taker side.
    #[allow(clippy::too_many_arguments)]
    pub fn match_call_settle(
        &mut self,
        call_id: ObjectIdType,
        settle_id: ObjectIdType,
        match_price: &Price,
        bitasset_id: ObjectIdType,
        max_settlement: &Asset,
        fill_price: &Price,
    ) -> Result<Asset, ChainError> {
        self.match_impl(
            settle_id,
            call_id,
            match_price,
            bitasset_id,
            max_settlement,
            fill_price,
            true,
            false,
        )
    }

    /// `database::match_impl(settle, call, match_price, bitasset,
    /// max_settlement, fill_price, is_margin_call, settle_is_taker)`.
    #[allow(clippy::too_many_arguments)]
    pub fn match_impl(
        &mut self,
        settle_id: ObjectIdType,
        call_id: ObjectIdType,
        p_match_price: &Price,
        bitasset_id: ObjectIdType,
        max_settlement: &Asset,
        p_fill_price: &Price,
        is_margin_call: bool,
        settle_is_taker: bool,
    ) -> Result<Asset, ChainError> {
        let settle = self.get::<ForceSettlementObject>(settle_id)?.clone();
        let call = self.get::<CallOrderObject>(call_id)?.clone();
        if call.get_debt().asset_id != settle.balance.asset_id {
            return Err(ChainError::assert("match: call and settle asset mismatch"));
        }
        if !(call.debt > 0 && call.collateral > 0 && settle.balance.amount.get() > 0) {
            return Err(ChainError::assert("match: empty order"));
        }

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_342 = maint_time <= hardfork_core_342_time();

        let settle_for_sale = asset_min(settle.balance, *max_settlement)?;
        let call_debt = call.get_debt();
        let call_collateral = call.get_collateral();

        let mut match_price = *p_match_price;
        let mut fill_price = *p_fill_price;

        let mut call_receives = asset_min(settle_for_sale, call_debt)?;
        let mut call_pays = mul_down(&call_receives, &match_price)?;

        // Note: when is_margin_call is true, match_price is the price the
        // call order pays, fill_price the price the settle order receives;
        // the difference is the margin-call fee.
        let mut settle_receives = call_pays;
        let mut settle_pays = call_receives;

        // whether the settle order is dust and needs to be canceled
        let mut cull_settle_order = false;
        if maint_time > hardfork_core_184_time() && call_pays.amount.get() == 0 {
            if call_receives == call_debt {
                // the call order is smaller than or equal to the settle order
                call_pays.amount = fc_base::safe::Safe::new(1);
                settle_receives.amount = fc_base::safe::Safe::new(1);
                // Note: no margin-call fee in this case even if is_margin_call
            } else if call_receives == settle.balance {
                // the settle order is smaller
                self.cancel_settle_order_object(settle_id)?;
                // nothing else can be done
                return Ok(Asset::new(0, call_debt.asset_id));
            } else if !is_margin_call {
                // neither order is completely filled, perhaps because
                // max_settlement is too small
                return Ok(Asset::new(0, call_debt.asset_id));
            } else {
                // The call order is being margin called, is not fully
                // covered due to TCR, and the settle order is big enough.
                call_pays.amount = fc_base::safe::Safe::new(1);
                settle_receives.amount = fc_base::safe::Safe::new(1);
            }
        } else if !before_core_hardfork_342 && call_pays.amount.get() != 0 {
            let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let margin_call_pays_ratio = bitasset.get_margin_call_pays_ratio();
            if call_receives == call_debt {
                // the call order is smaller than or equal to the settle order
                call_pays = mul_up(&call_receives, &match_price)?;
                if is_margin_call {
                    if call_pays.amount.get() > call.collateral {
                        // CR too low
                        call_pays.amount = fc_base::safe::Safe::new(call.collateral);
                        match_price = div_assets(&call_debt, &call_collateral)?;
                        fill_price = price_div_ratio(&match_price, &margin_call_pays_ratio)?;
                    }
                    settle_receives = mul_up(&call_receives, &fill_price)?;
                } else {
                    // here we should have call_pays <= call_collateral
                    settle_receives = call_pays;
                }
            } else {
                // the call order is not completely filled, due to
                // max_settlement too small or the settle order too small
                if !is_margin_call {
                    // It was correct to round down call_pays; round up here to
                    // mitigate rounding issues (hf core-342). The rounded-up
                    // call_receives is not greater than the old one, and this
                    // does not make the CR lower.
                    call_receives = mul_up(&call_pays, &match_price)?;
                } else if settle_pays == *max_settlement {
                    // the settle order is larger, but the call order has TCR
                    call_pays = mul_up(&call_receives, &match_price)?;
                    settle_receives = mul_up(&call_receives, &fill_price)?;
                    // Note: call_receives is not stabilized here; that was
                    // done in get_max_debt_to_cover(), and it is already the
                    // maximum value
                } else {
                    // the call order is a margin call, and the settle order
                    // is smaller. For margin calls, due to the margin call
                    // fee, it is fairer to calculate with fill_price first.
                    let mut compute = |settle_pays: &Asset,
                                       settle_receives: &mut Asset,
                                       call_receives: &mut Asset,
                                       call_pays: &mut Asset,
                                       fill_price: &Price,
                                       match_price: &Price|
                     -> Result<(), ChainError> {
                        *settle_receives = mul_down(settle_pays, fill_price)?;
                        if settle_receives.amount.get() != 0 {
                            // round up to mitigate rounding issues (hf core-342)
                            *call_receives = mul_up(settle_receives, fill_price)?;
                            // round down
                            *call_pays = mul_down(call_receives, match_price)?;
                        }
                        Ok(())
                    };

                    compute(
                        &settle_pays,
                        &mut settle_receives,
                        &mut call_receives,
                        &mut call_pays,
                        &fill_price,
                        &match_price,
                    )?;
                    if settle_receives.amount.get() == 0 {
                        self.cancel_settle_order_object(settle_id)?;
                        // nothing else can be done
                        return Ok(Asset::new(0, call_debt.asset_id));
                    }

                    // check whether the call order can be filled at match_price
                    let mut cap_price = false;
                    if call_pays.amount.get() >= call.collateral {
                        // CR too low, normally won't be true, just defensive
                        cap_price = true;
                    } else {
                        let new_collateral = call_collateral
                            .checked_sub(&call_pays)
                            .map_err(ChainError::Exception)?;
                        // the result is positive due to math
                        let new_debt = call_debt
                            .checked_sub(&call_receives)
                            .map_err(ChainError::Exception)?;
                        if div_assets(&new_collateral, &new_debt)? < call.collateralization() {
                            // if CR would decrease
                            cap_price = true;
                        }
                    }

                    if cap_price {
                        // match_price is not good: update it and fill_price,
                        // then calculate again
                        match_price = div_assets(&call_debt, &call_collateral)?;
                        fill_price = price_div_ratio(&match_price, &margin_call_pays_ratio)?;
                        compute(
                            &settle_pays,
                            &mut settle_receives,
                            &mut call_receives,
                            &mut call_pays,
                            &fill_price,
                            &match_price,
                        )?;
                        if settle_receives.amount.get() == 0 {
                            // Note: when it is a margin call, max_settlement is
                            // max_debt_to_cover. If the price needs to be
                            // capped here, max_debt_to_cover should equal
                            // call_debt. If the call pays 0, the settle order
                            // is really small.
                            self.cancel_settle_order_object(settle_id)?;
                            return Ok(Asset::new(0, call_debt.asset_id));
                        }
                    }
                }

                // here we should have call_pays <= call_collateral

                // if the settle order is too small, mark it to be culled
                if settle_pays == settle.balance && call_receives != settle.balance {
                    cull_settle_order = true;
                }
                // else do nothing: can't cull the settle order, or it is
                // already fully filled

                settle_pays = call_receives;
            }
        }
        // else: before the core-184 hf or the core-342 hf, do nothing

        // If the least collateralized call position lacks sufficient
        // collateral to cover at the match price, this indicates a black swan
        // event according to the price feed, but only the market can trigger
        // a black swan, so the forced settlement object is canceled.
        if before_core_hardfork_342 {
            if !call_pays
                .checked_lt(&call_collateral)
                .map_err(ChainError::Exception)?
            {
                // black_swan_exception
                return Err(ChainError::Chain("black swan".to_string()));
            }

            if !(settle_pays == settle_for_sale || call_receives == call.get_debt()) {
                // The C++ assert aborts; report it as a defensive error.
                return Err(ChainError::assert("match: bad rounding"));
            }
        }
        // else do nothing: a black swan event won't happen, and the
        // assertion is no longer true

        let margin_call_fee = call_pays
            .checked_sub(&settle_receives)
            .map_err(ChainError::Exception)?;

        self.fill_call_order(
            call_id,
            &call_pays,
            &call_receives,
            &fill_price,
            settle_is_taker,
            &margin_call_fee,
            true,
        )?;
        // do not pay the force-settlement fee if the call is margin called
        self.fill_settle_order(
            settle_id,
            &settle_pays,
            &settle_receives,
            &fill_price,
            !settle_is_taker,
            !is_margin_call,
        )?;

        // Update current_feed after filling the call order if needed
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.get_black_swan_response_method()
            == BlackSwanResponseType::NoSettlement.as_u8()
        {
            self.update_bitasset_current_feed_inner(bitasset_id, true)?;
        }

        // The C++ passes the settle object reference here even when
        // fill_settle_order already removed it (which can happen when the
        // recomputed call_receives exceeds the settle balance). Only cancel
        // the order while it still exists.
        if cull_settle_order && self.find_object(settle_id).is_some() {
            self.cancel_settle_order_object(settle_id)?;
        }

        Ok(call_receives)
    }
}

impl Database {
    /// `database::check_for_blackswan(mia, enable_black_swan, bitasset_ptr)`.
    ///
    /// Returns whether a black swan was triggered (or the asset was already
    /// globally settled, or an individual settlement happened).
    pub fn check_for_blackswan(
        &mut self,
        mia_id: AssetId,
        enable_black_swan: bool,
        bitasset_id: Option<ObjectIdType>,
    ) -> Result<bool, ChainError> {
        let mia = self.get::<AssetObject>(mia_id.to_object_id())?.clone();
        if !mia.is_market_issued() {
            return Ok(false);
        }

        let bitasset_id = match bitasset_id {
            Some(id) => id,
            None => mia
                .bitasset_data_id
                .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                .to_object_id(),
        };
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_globally_settled() {
            // already globally settled
            return Ok(true);
        }
        let mut settle_price = bitasset.current_feed.settlement_price;
        if settle_price.is_null() {
            // no feed
            return Ok(false);
        }

        let debt_asset_id = bitasset.asset_id;

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_1270 = maint_time <= hardfork_core_1270_time();
        let after_core_hardfork_2481 = hf_2481_passed(maint_time);

        // After core-2481, if there are force settlements, match call orders
        // with them first.
        if after_core_hardfork_2481 {
            let settlement = {
                let index = self.get_index_type::<ForceSettlementIndex>()?;
                index
                    .indices()
                    .by_expiration
                    .range(
                        (debt_asset_id, TimePointSec::default(), ObjectIdType::default())..,
                    )
                    .next()
                    .map(|((asset, _, _), id)| (*asset, *id))
            };
            if let Some((asset, id)) = settlement {
                let order_asset = self
                    .get::<ForceSettlementObject>(id)?
                    .balance
                    .asset_id;
                if asset == debt_asset_id && order_asset == debt_asset_id {
                    return Ok(false);
                }
            }
        }

        // Find the call order with the least collateral ratio.
        let Some(mut call_id) = self.find_least_collateralized_short(&bitasset, false)?.map(|o| o.base.id)
        else {
            // no call order
            return Ok(false);
        };

        // Looking for limit orders selling the most USD for the least CORE.
        let highest_possible_bid = Price::max(debt_asset_id, bitasset.options.short_backing_asset);
        // Stop when limit orders are selling too little USD for too much CORE.
        let lowest_possible_bid = Price::min(debt_asset_id, bitasset.options.short_backing_asset);

        if highest_possible_bid.base.asset_id != lowest_possible_bid.base.asset_id {
            return Err(ChainError::assert("check_for_blackswan: asset mismatch"));
        }
        // NOTE the limit price index is sorted from greatest to least.
        let limit_ids = self.limit_orders_in_price_range(lowest_possible_bid, highest_possible_bid)?;

        let mut call_pays_price = Price::default();
        if let Some(first_id) = limit_ids.first() {
            let first = self.get::<LimitOrderObject>(*first_id)?.clone();
            call_pays_price = first.sell_price;
            if after_core_hardfork_2481 {
                // due to the margin call fee, check with MCPP here
                call_pays_price = price_times_ratio(
                    &call_pays_price,
                    &bitasset.get_margin_call_pays_ratio(),
                )?;
            }
        }

        let bsrm = bitasset.get_black_swan_response_method();

        // when BSRM is individual settlement, loop multiple times
        let mut settled_some = false;
        loop {
            // The bitasset may have changed by an individual settlement.
            let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            settle_price = bitasset.current_feed.settlement_price;
            let mut highest = settle_price;
            // Due to #338, we won't check for a black swan on an incoming
            // limit order, so check with MSSP here.
            if bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8() {
                highest = bitasset
                    .median_feed
                    .as_price_feed()
                    .max_short_squeeze_price()
                    .map_err(ChainError::Exception)?;
            } else if !before_core_hardfork_1270 {
                highest = bitasset
                    .current_feed
                    .as_price_feed()
                    .max_short_squeeze_price()
                    .map_err(ChainError::Exception)?;
            } else if maint_time > hardfork_core_338_time() {
                highest = bitasset.current_feed.as_price_feed().max_short_squeeze_price_before_hf_1270();
            }
            // else do nothing

            if let Some(first_id) = limit_ids.first() {
                let first = self.get::<LimitOrderObject>(*first_id)?.clone();
                if highest.base.asset_id != first.sell_price.base.asset_id {
                    return Err(ChainError::assert("check_for_blackswan: asset mismatch"));
                }
                if bsrm != BlackSwanResponseType::IndividualSettlementToFund.as_u8() {
                    highest = price_max(call_pays_price, highest);
                } else if call_pays_price
                    >= bitasset
                        .current_feed
                        .as_price_feed()
                        .max_short_squeeze_price()
                        .map_err(ChainError::Exception)?
                {
                    // for individual_settlement_to_fund, if call_pays_price <
                    // current_feed.max_short_squeeze_price() we don't match
                    // the least collateralized short with the limit order,
                    // even if call_pays_price >= median_feed.MSSP
                    highest = call_pays_price;
                }
                // else highest is median_feed.max_short_squeeze_price()
            }

            let call = self.get::<CallOrderObject>(call_id)?.clone();
            let least_collateral = call.collateralization();
            // For simplicity, only compare the prices.
            let is_blackswan = if after_core_hardfork_2481 {
                least_collateral.invert() > highest
            } else {
                least_collateral.invert() >= highest
            };
            if !is_blackswan {
                return Ok(settled_some);
            }

            if !enable_black_swan {
                return Err(ChainError::assert(
                    "Black swan was detected during a margin update which is not allowed to trigger a blackswan",
                ));
            }

            if bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8()
                || bsrm == BlackSwanResponseType::IndividualSettlementToOrder.as_u8()
            {
                self.individually_settle(bitasset_id, call_id)?;
                match self.find_least_collateralized_short(&bitasset, true)? {
                    Some(order) => call_id = order.base.id,
                    None => return Ok(true),
                }
                settled_some = true;
                continue;
            } else if after_core_hardfork_2481 {
                self.globally_settle_asset(mia_id, least_collateral.invert(), true)?;
            } else if maint_time > hardfork_core_338_time()
                && least_collateral.invert() <= settle_price
            {
                // global settle at feed price if possible
                self.globally_settle_asset(mia_id, settle_price, false)?;
            } else {
                self.globally_settle_asset(mia_id, least_collateral.invert(), false)?;
            }
            return Ok(true);
        }
    }

    /// `database::globally_settle_asset(mia, settlement_price,
    /// check_margin_calls)`.
    pub fn globally_settle_asset(
        &mut self,
        mia_id: AssetId,
        settlement_price: Price,
        check_margin_calls: bool,
    ) -> Result<(), ChainError> {
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_1669 = maint_time <= hardfork_core_1669_time();

        let call_ids = if before_core_hardfork_1669 {
            // by_price, ascending by call price
            let bitasset = self.get::<AssetBitassetDataObject>(
                self.get::<AssetObject>(mia_id.to_object_id())?
                    .bitasset_data_id
                    .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                    .to_object_id(),
            )?.clone();
            let call_min = Price::min(bitasset.options.short_backing_asset, bitasset.asset_id);
            let call_max = Price::max(bitasset.options.short_backing_asset, bitasset.asset_id);
            self.call_orders_in_collateral_range_by_price(call_min, call_max)?
        } else {
            // by_collateral, ascending by collateralization
            let bitasset = self.get::<AssetBitassetDataObject>(
                self.get::<AssetObject>(mia_id.to_object_id())?
                    .bitasset_data_id
                    .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                    .to_object_id(),
            )?.clone();
            let call_min = Price::min(bitasset.options.short_backing_asset, bitasset.asset_id);
            let call_max = Price::max(bitasset.options.short_backing_asset, bitasset.asset_id);
            self.call_orders_in_collateral_range(call_min, call_max)?
        };
        self.globally_settle_asset_impl(mia_id, settlement_price, &call_ids, check_margin_calls)
    }

    /// `database::globally_settle_asset_impl` over an already-collected list
    /// of call order ids in index order.
    fn globally_settle_asset_impl(
        &mut self,
        mia_id: AssetId,
        settlement_price: Price,
        call_ids: &[ObjectIdType],
        check_margin_calls: bool,
    ) -> Result<(), ChainError> {
        let mia = self.get::<AssetObject>(mia_id.to_object_id())?.clone();
        let bitasset_id = mia
            .bitasset_data_id
            .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
            .to_object_id();
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_globally_settled() {
            return Err(ChainError::assert(
                "black swan already occurred, it should not happen again",
            ));
        }

        let mut collateral_gathered = Asset::new(0, bitasset.options.short_backing_asset);

        let mia_dynamic_id = mia.dynamic_asset_data_id.to_object_id();
        let original_mia_supply = self
            .get::<AssetDynamicDataObject>(mia_dynamic_id)?
            .current_supply;

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_342 = maint_time <= hardfork_core_342_time();

        let mut call_pays_price = settlement_price;
        let mut fund_receives_price = settlement_price;
        let mut margin_end = call_ids.len();
        let mut is_margin_call = false;
        if check_margin_calls {
            // The call ids are in by_collateral order here (the caller only
            // uses check_margin_calls after core-1669).
            let boundary = bitasset.current_maintenance_collateralization;
            margin_end = 0;
            while margin_end < call_ids.len() {
                let order = self.get::<CallOrderObject>(call_ids[margin_end])?.clone();
                if order.collateralization() > boundary {
                    break;
                }
                margin_end += 1;
            }
            // Note: settlement_price is in debt / collateral; the fund gets
            // less collateral.
            fund_receives_price = price_times_ratio(
                &settlement_price,
                &Ratio::new(
                    bitasset.current_feed.maximum_short_squeeze_ratio as i32,
                    COLLATERAL_RATIO_DENOM as i32,
                ),
            )?;
            is_margin_call = margin_end > 0;
        }
        let mut margin_call_fee = Asset::new(0, bitasset.options.short_backing_asset);

        for (position, call_id) in call_ids.iter().enumerate() {
            if is_margin_call && position == margin_end {
                is_margin_call = false;
                call_pays_price = fund_receives_price;
            }

            let order = self.get::<CallOrderObject>(*call_id)?.clone();
            let order_debt = order.get_debt();
            let mut pays = if before_core_hardfork_342 {
                // round down, in favor of the call order
                mul_down(&order_debt, &call_pays_price)?
            } else {
                // round up, in favor of the global-settle fund
                mul_up(&order_debt, &call_pays_price)?
            };

            let order_collateral = order.get_collateral();
            if pays
                .checked_gt(&order_collateral)
                .map_err(ChainError::Exception)?
            {
                pays = order_collateral;
            }

            if is_margin_call {
                let mut fund_receives = mul_up(&order_debt, &fund_receives_price)?;
                if fund_receives
                    .checked_gt(&pays)
                    .map_err(ChainError::Exception)?
                {
                    fund_receives = pays;
                }
                margin_call_fee = pays
                    .checked_sub(&fund_receives)
                    .map_err(ChainError::Exception)?;
                collateral_gathered = collateral_gathered
                    .checked_add(&fund_receives)
                    .map_err(ChainError::Exception)?;
            } else {
                margin_call_fee.amount = fc_base::safe::Safe::new(0);
                collateral_gathered = collateral_gathered
                    .checked_add(&pays)
                    .map_err(ChainError::Exception)?;
            }

            // call order is maker
            let closed = self.fill_call_order(
                *call_id,
                &pays,
                &order_debt,
                &fund_receives_price,
                true,
                &margin_call_fee,
                false,
            )?;
            if !closed {
                return Err(ChainError::assert(
                    "Internal error: unable to close a margin call",
                ));
            }
        }

        // Remove the individual settlement order
        if let Some(limit_id) = self
            .find_settled_debt_order(bitasset.asset_id)?
            .map(|order| order.base.id)
        {
            self.remove(limit_id)?;
        }

        // Move the individual settlement fund to the GS fund
        collateral_gathered.amount = collateral_gathered
            .amount
            .checked_add(fc_base::safe::Safe::new(bitasset.individual_settlement_fund))
            .map_err(|error| ChainError::Exception(error.into()))?;

        let settlement_price_new = div_assets(&mia.amount(original_mia_supply), &collateral_gathered)?;

        self.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            // Update BSRM to GS
            data.options.extensions.value.black_swan_response_method = None;
            // reset current feed price if it was capped
            data.current_feed = data.median_feed.clone();
            data.individual_settlement_debt = 0;
            data.individual_settlement_fund = 0;
            data.settlement_price = settlement_price_new;
            data.settlement_fund = collateral_gathered.amount.get();
        })?;
        Ok(())
    }
}

impl Database {
    /// Limit orders whose price is in `[min, max]`, in `by_price` order
    /// (descending price).
    fn limit_orders_in_price_range(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Vec<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<LimitOrderIndex>()?;
        Ok(index
            .indices()
            .by_price
            .iter()
            .filter(|((std::cmp::Reverse(PriceOrd(price)), _), _)| {
                *price >= min && *price <= max
            })
            .map(|(_, id)| *id)
            .collect())
    }

    /// Call orders whose collateralization is in `[min, max]`, in
    /// `by_collateral` order.
    fn call_orders_in_collateral_range(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Vec<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<CallOrderIndex>()?;
        Ok(index
            .indices()
            .by_collateral
            .iter()
            .filter(|((PriceOrd(price), _), _)| *price >= min && *price <= max)
            .map(|(_, id)| *id)
            .collect())
    }

    /// Call orders whose call price is in `[min, max]`, in `by_price` order.
    fn call_orders_in_collateral_range_by_price(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Vec<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<CallOrderIndex>()?;
        Ok(index
            .indices()
            .by_price
            .iter()
            .filter(|((PriceOrd(price), _), _)| *price >= min && *price <= max)
            .map(|(_, id)| *id)
            .collect())
    }

    /// `database::individually_settle(bitasset, call_order)`.
    pub fn individually_settle(
        &mut self,
        bitasset_id: ObjectIdType,
        call_id: ObjectIdType,
    ) -> Result<(), ChainError> {
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        let order = self.get::<CallOrderObject>(call_id)?.clone();
        if bitasset.asset_id != order.debt_type() {
            return Err(ChainError::assert(
                "Internal error: asset type mismatch",
            ));
        }

        let bsrm = bitasset.get_black_swan_response_method();
        if bsrm != BlackSwanResponseType::IndividualSettlementToFund.as_u8()
            && bsrm != BlackSwanResponseType::IndividualSettlementToOrder.as_u8()
        {
            return Err(ChainError::assert("Internal error: Invalid BSRM"));
        }

        let order_debt = order.get_debt();
        let order_collateral = order.get_collateral();
        let margin_call_pays_ratio = bitasset.get_margin_call_pays_ratio();
        let fund_receives_price = price_div_ratio(
            &order.collateralization().invert(),
            &margin_call_pays_ratio,
        )?;
        let mut fund_receives = mul_up(&order_debt, &fund_receives_price)?;
        if fund_receives.amount.get() > order.collateral {
            // should not happen, just be defensive
            fund_receives.amount = fc_base::safe::Safe::new(order.collateral);
        }

        let margin_call_fee = order_collateral
            .checked_sub(&fund_receives)
            .map_err(ChainError::Exception)?;

        self.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.individual_settlement_debt += order.debt;
            data.individual_settlement_fund += fund_receives.amount.get();
        })?;

        if bsrm == BlackSwanResponseType::IndividualSettlementToOrder.as_u8() {
            // settle to order
            let head_time = self.head_block_time();
            let after_core_hardfork_2591 = hf_2591_passed(head_time);

            let settled_id = self
                .find_settled_debt_order(bitasset.asset_id)?
                .map(|limit| limit.base.id);
            if let Some(limit_id) = settled_id {
                let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                let limit = self.get::<LimitOrderObject>(limit_id)?.clone();
                let mut sell_all = true;
                let mut for_sale: ShareType = 0;
                let mut sell_price = bitasset
                    .get_margin_call_order_price()
                    .map_err(ChainError::Exception)?
                    .invert();
                if after_core_hardfork_2591 {
                    let settled_debt =
                        Asset::new(bitasset.individual_settlement_debt, limit.receive_asset_id());
                    if let Ok(value) = settled_debt.multiply_and_round_up(&sell_price) {
                        for_sale = value.amount.get();
                        // Note: the "=" below is for the consistency of the
                        // order matching logic
                        if for_sale <= bitasset.individual_settlement_fund {
                            sell_all = false;
                        }
                    }
                    // else: overflow, do nothing (the C++ logs it)
                }
                self.modify::<LimitOrderObject, _>(limit_id, |order| {
                    if sell_all {
                        order.for_sale = bitasset.individual_settlement_fund;
                        order.sell_price = bitasset
                            .get_individual_settlement_price()
                            .map(|price| price.invert())
                            .unwrap_or_default();
                    } else {
                        order.for_sale = for_sale;
                        order.sell_price = sell_price;
                    }
                })?;
            } else {
                let price = div_assets(&fund_receives, &order_debt)?;
                self.create::<LimitOrderObject, _>(|limit| {
                    limit.expiration = time_max();
                    limit.seller = NULL_ACCOUNT;
                    limit.for_sale = fund_receives.amount.get();
                    limit.sell_price = price;
                    limit.is_settled_debt = true;
                })?;
            }
            // Note: CORE asset in settled debt is not counted in
            // account_stats.total_core_in_orders
        }

        // call order is maker
        let closed = self.fill_call_order(
            call_id,
            &order_collateral,
            &order_debt,
            &fund_receives_price,
            true,
            &margin_call_fee,
            false,
        )?;
        if !closed {
            return Err(ChainError::assert(
                "Internal error: unable to close a margin call",
            ));
        }

        // Update current feed if needed
        if bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8() {
            self.update_bitasset_current_feed_inner(bitasset_id, true)?;
        }
        Ok(())
    }

    /// `database::revive_bitasset(bitasset, bad)`.
    pub fn revive_bitasset(
        &mut self,
        bitasset_id: AssetId,
        bad_id: ObjectIdType,
    ) -> Result<(), ChainError> {
        let bitasset = self.get::<AssetObject>(bitasset_id.to_object_id())?.clone();
        let bad = self.get::<AssetBitassetDataObject>(bad_id)?.clone();
        if !bitasset.is_market_issued()
            || bitasset.get_id() != bad.asset_id
            || !bad.is_globally_settled()
            || bad.is_prediction_market
            || bad.current_feed.settlement_price.is_null()
        {
            return Err(ChainError::assert("revive_bitasset: bad state"));
        }

        let bdd = bitasset
            .dynamic_data(self)
            .ok_or_else(|| ChainError::Chain("revive_bitasset: no dynamic data".to_string()))?
            .clone();
        if bdd.current_supply > 0 {
            // Create + execute a "bid" with 0 additional collateral
            let inv_swan_price = div_assets(
                &Asset::new(0, bad.options.short_backing_asset),
                &Asset::new(bdd.current_supply, bad.asset_id),
            )?;
            let issuer = bitasset.issuer;
            let pseudo_bid_id = self.create::<CollateralBidObject, _>(|bid| {
                bid.bidder = issuer;
                bid.inv_swan_price = inv_swan_price;
            })?;
            self.execute_bid(
                pseudo_bid_id,
                bdd.current_supply,
                bad.settlement_fund,
                &bad.current_feed,
            )?;
        } else if bad.settlement_fund != 0 {
            return Err(ChainError::assert("revive_bitasset: settlement fund is not zero"));
        }

        self.cancel_bids_and_revive_mpa(bad_id)
    }

    /// `database::_cancel_bids_and_revive_mpa(bitasset, bad)`.
    pub fn cancel_bids_and_revive_mpa(&mut self, bad_id: ObjectIdType) -> Result<(), ChainError> {
        let bad = self.get::<AssetBitassetDataObject>(bad_id)?.clone();
        let bitasset = self.get::<AssetObject>(bad.asset_id.to_object_id())?.clone();
        if !bitasset.is_market_issued() || !bad.is_globally_settled() || bad.is_prediction_market {
            return Err(ChainError::assert("_cancel_bids_and_revive_mpa: bad state"));
        }

        // cancel remaining bids
        let bid_ids: Vec<ObjectIdType> = {
            let index = self.get_index_type::<CollateralBidIndex>()?;
            index
                .indices()
                .by_price
                .iter()
                .filter(|((asset, _), _)| *asset == bad.asset_id)
                .map(|(_, id)| *id)
                .collect()
        };
        for bid_id in bid_ids {
            self.cancel_bid(bid_id, true)?;
        }

        // revive
        self.modify::<AssetBitassetDataObject, _>(bad_id, |data| {
            data.settlement_price = Price::default();
            data.settlement_fund = 0;
        })?;
        Ok(())
    }

    /// `database::cancel_bid(bid, create_virtual_op)`.
    pub fn cancel_bid(
        &mut self,
        bid_id: ObjectIdType,
        create_virtual_op: bool,
    ) -> Result<(), ChainError> {
        let bid = self.get::<CollateralBidObject>(bid_id)?.clone();
        self.adjust_balance(bid.bidder, bid.inv_swan_price.base)?;

        if create_virtual_op {
            let vop = BidCollateralOperation {
                bidder: bid.bidder,
                additional_collateral: bid.inv_swan_price.base,
                debt_covered: Asset::new(0, bid.inv_swan_price.quote.asset_id),
                ..Default::default()
            };
            self.push_applied_operation(&Operation::BidCollateral(vop), true);
        }
        self.remove(bid_id)?;
        Ok(())
    }

    /// `database::execute_bid(bid, debt_covered, collateral_from_fund,
    /// current_feed)`.
    pub fn execute_bid(
        &mut self,
        bid_id: ObjectIdType,
        debt_covered: ShareType,
        collateral_from_fund: ShareType,
        current_feed: &crate::asset::PriceFeedWithIcr,
    ) -> Result<(), ChainError> {
        let bid = self.get::<CollateralBidObject>(bid_id)?.clone();
        let next_maintenance_time = self.get_dynamic_global_properties().next_maintenance_time;
        let collateral = bid
            .inv_swan_price
            .base
            .amount
            .checked_add(fc_base::safe::Safe::new(collateral_from_fund))
            .map_err(|error| ChainError::Exception(error.into()))?
            .get();
        let call_price = if next_maintenance_time > hardfork_core_1270_time() {
            // bid.inv_swan_price is in collateral / debt
            Price::new(
                Asset::new(1, bid.inv_swan_price.base.asset_id),
                Asset::new(1, bid.inv_swan_price.quote.asset_id),
            )
        } else {
            Price::call_price(
                &Asset::new(debt_covered, bid.inv_swan_price.quote.asset_id),
                &Asset::new(collateral, bid.inv_swan_price.base.asset_id),
                current_feed.maintenance_collateral_ratio,
            )
        };
        let borrower = bid.bidder;
        let call_id = self.create::<CallOrderObject, _>(|call| {
            call.borrower = borrower;
            call.collateral = collateral;
            call.debt = debt_covered;
            call.call_price = call_price;
        })?;

        // Note: CORE asset in collateral_bid_object is not counted in
        // account_stats.total_core_in_orders
        if bid.inv_swan_price.base.asset_id == AssetId::default() {
            let stats_id = self.get_account_stats_by_owner(bid.bidder).base.id;
            self.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.total_core_in_orders += collateral;
            })?;
        }

        let op = ExecuteBidOperation::new(
            bid.bidder,
            Asset::new(debt_covered, bid.inv_swan_price.quote.asset_id),
            Asset::new(collateral, bid.inv_swan_price.base.asset_id),
        );
        self.push_applied_operation(&Operation::ExecuteBid(op), true);

        let _ = call_id;
        self.remove(bid_id)?;
        Ok(())
    }
}

impl Database {
    /// First call order in `by_collateral` order whose collateralization is in
    /// `[min, max]`.
    fn first_call_in_collateral_range(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<CallOrderIndex>()?;
        Ok(index
            .indices()
            .by_collateral
            .iter()
            .find(|((PriceOrd(price), _), _)| *price >= min && *price <= max)
            .map(|(_, id)| *id))
    }

    /// First call order in `by_price` order whose call price is in
    /// `[min, max]`.
    fn first_call_in_price_range(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<CallOrderIndex>()?;
        Ok(index
            .indices()
            .by_price
            .iter()
            .find(|((PriceOrd(price), _), _)| *price >= min && *price <= max)
            .map(|(_, id)| *id))
    }

    /// The call order the engine looks at: the least collateralized (or the
    /// lowest call price before core-1270), skipping `skip` once in the
    /// pre-core-343 path where the C++ advances an iterator instead of
    /// re-lowering it.
    fn select_call_order(
        &self,
        before_core_hardfork_1270: bool,
        call_min: Price,
        call_max: Price,
        skip: Option<ObjectIdType>,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        if !before_core_hardfork_1270 {
            return self.first_call_in_collateral_range(call_min, call_max);
        }
        let first = self.first_call_in_price_range(call_min, call_max)?;
        if let Some(skip) = skip {
            if first == Some(skip) {
                return Ok(self
                    .call_orders_in_collateral_range_by_price(call_min, call_max)?
                    .into_iter()
                    .find(|id| *id != skip));
            }
        }
        Ok(first)
    }

    /// First limit order whose sell price is in `[min, max]`, in `by_price`
    /// order (descending price).
    fn first_limit_in_price_range(
        &self,
        min: Price,
        max: Price,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        Ok(self
            .limit_orders_in_price_range(min, max)?
            .first()
            .copied())
    }

    /// The next limit order after `id` in `by_price` order.
    fn next_limit_order(&self, id: ObjectIdType) -> Result<Option<ObjectIdType>, ChainError> {
        use std::ops::Bound::{Excluded, Unbounded};
        let index = self.get_index_type::<LimitOrderIndex>()?;
        let order = index
            .indices()
            .get(id)
            .ok_or_else(|| ChainError::Chain(format!("limit order {id} is indexed")))?;
        let key = (std::cmp::Reverse(PriceOrd(order.sell_price)), id);
        Ok(index
            .indices()
            .by_price
            .range((Excluded(key), Unbounded))
            .next()
            .map(|(_, next)| *next))
    }

    /// The first force settlement of an asset, `by_expiration.lower_bound`.
    fn first_settle_order_of_asset(
        &self,
        asset: AssetId,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        let index = self.get_index_type::<ForceSettlementIndex>()?;
        Ok(index
            .indices()
            .by_expiration
            .range((asset, TimePointSec::default(), ObjectIdType::default())..)
            .next()
            .map(|((settle_asset, _, _), id)| {
                if *settle_asset == asset {
                    Some(*id)
                } else {
                    None
                }
            })
            .flatten())
    }

    /// `database::check_call_orders(mia, enable_black_swan, for_new_limit_order,
    /// bitasset_ptr, mute_exceptions, skip_matching_settle_orders)`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_call_orders_full(
        &mut self,
        mia_id: AssetId,
        enable_black_swan: bool,
        for_new_limit_order: bool,
        bitasset_ptr: Option<ObjectIdType>,
        mute_exceptions: bool,
        skip_matching_settle_orders: bool,
    ) -> Result<bool, ChainError> {
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        if for_new_limit_order && maint_time > hardfork_core_625_time() {
            return Err(ChainError::assert(
                "for_new_limit_order is only true before HF 338 / 625",
            ));
        }

        let mia = self.get::<AssetObject>(mia_id.to_object_id())?.clone();
        if !mia.is_market_issued() {
            return Ok(false);
        }

        let bitasset_id = match bitasset_ptr {
            Some(id) => id,
            None => mia
                .bitasset_data_id
                .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                .to_object_id(),
        };

        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        // Price feeds can cause black swans in prediction markets.
        if maint_time >= hardfork_core_460_time() && bitasset.is_prediction_market {
            return Ok(false);
        }

        let bsrm = bitasset.get_black_swan_response_method();

        // Only check for a black swan here if BSRM is not individual settlement
        let is_individual = bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8()
            || bsrm == BlackSwanResponseType::IndividualSettlementToOrder.as_u8();
        if !is_individual
            && self.check_for_blackswan(mia_id, enable_black_swan, Some(bitasset_id))?
        {
            return Ok(false);
        }

        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_prediction_market {
            return Ok(false);
        }
        if bitasset.current_feed.settlement_price.is_null() {
            return Ok(false);
        }

        let before_core_hardfork_1270 = maint_time <= hardfork_core_1270_time();
        let after_core_hardfork_2481 = hf_2481_passed(maint_time);

        // Looking for limit orders selling the most USD for the least CORE.
        let max_price = Price::max(bitasset.asset_id, bitasset.options.short_backing_asset);
        // Stop when limit orders are selling too little USD for too much CORE.
        let min_price = if before_core_hardfork_1270 {
            bitasset.current_feed.as_price_feed().max_short_squeeze_price_before_hf_1270()
        } else {
            bitasset
                .get_margin_call_order_price()
                .map_err(ChainError::Exception)?
        };

        // NOTE the limit price index is sorted from greatest to least
        let limit_end_price = min_price;
        let mut limit_current = self.first_limit_in_price_range(limit_end_price, max_price)?;

        // Before the core-2481 hf, only check limit orders
        if !after_core_hardfork_2481 && limit_current.is_none() {
            return Ok(false);
        }

        let call_min = Price::min(bitasset.options.short_backing_asset, bitasset.asset_id);
        let call_max = Price::max(bitasset.options.short_backing_asset, bitasset.asset_id);

        let mut filled_limit = false;
        // toggles true once/if we actually execute a margin call
        let mut margin_called = false;

        let head_time = self.head_block_time();
        let before_hardfork_615 = head_time < hardfork_615_time();
        let after_hardfork_436 = head_time > hardfork_436_time();

        let before_core_hardfork_342 = maint_time <= hardfork_core_342_time();
        let before_core_hardfork_343 = maint_time <= hardfork_core_343_time();
        let before_core_hardfork_453 = maint_time <= hardfork_core_453_time();
        let before_core_hardfork_606 = maint_time <= hardfork_core_606_time();
        let before_core_hardfork_834 = maint_time <= hardfork_core_834_time();
        let after_core_hardfork_2582 = hf_2582_passed(head_time);

        let mut update_current_feed = bsrm == BlackSwanResponseType::NoSettlement.as_u8()
            && bitasset.is_current_feed_price_capped();
        let mut limit_end_price = limit_end_price;

        // Before core-343, filling a call order advanced the by-price
        // iterator instead of re-lowering it; skip that order once more.
        let mut call_price_skip: Option<ObjectIdType> = None;

        loop {
            // has_call_order(): a call order exists in the range
            let mut call_first = self.select_call_order(
                before_core_hardfork_1270,
                call_min,
                call_max,
                call_price_skip,
            )?;
            if call_first.is_none() {
                break;
            }

            // check for blackswan first
            let settled_some =
                self.check_for_blackswan(mia_id, enable_black_swan, Some(bitasset_id))?;
            let bitasset_now = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            if bitasset_now.is_globally_settled() {
                return Ok(margin_called);
            }

            if settled_some {
                // which implies that BSRM is individual settlement to fund or
                // to order
                call_price_skip = None;
                call_first = self.select_call_order(
                    before_core_hardfork_1270,
                    call_min,
                    call_max,
                    call_price_skip,
                )?;
                if call_first.is_none() {
                    // no call order left
                    self.check_settled_debt_order(bitasset_id)?;
                    return Ok(true);
                }
                margin_called = true;
                if bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8() {
                    limit_end_price = bitasset_now
                        .get_margin_call_order_price()
                        .map_err(ChainError::Exception)?;
                }
            }

            let call_id = match call_first {
                Some(id) => id,
                None => break,
            };
            let call = self.get::<CallOrderObject>(call_id)?.clone();

            // Feed protected (don't call if CR>MCR)
            let feed_protected = if before_core_hardfork_1270 {
                after_hardfork_436 && bitasset_now.current_feed.settlement_price > call.call_price.invert()
            } else {
                bitasset_now.current_maintenance_collateralization < call.collateralization()
            };
            if feed_protected {
                self.check_settled_debt_order(bitasset_id)?;
                return Ok(margin_called);
            }

            // match call orders with limit orders
            let mut matched = false;
            // `limit_itr != limit_end` in the C++: the iterator keeps its
            // position even while it is out of the (updated) range.
            let limit_in_range = match limit_current {
                Some(limit_id) => {
                    let limit = self.get::<LimitOrderObject>(limit_id)?.clone();
                    limit.sell_price >= limit_end_price && limit.sell_price <= max_price
                }
                None => false,
            };
            if let Some(limit_id) = limit_current.filter(|_| limit_in_range) {
                let limit = self.get::<LimitOrderObject>(limit_id)?.clone();
                let match_price = limit.sell_price;

                // Old rule: margin calls can only buy high
                if before_core_hardfork_606 && match_price > call.call_price.invert() {
                    return Ok(margin_called);
                }

                margin_called = true;

                let call_pays_price = price_times_ratio(
                    &match_price,
                    &bitasset_now.get_margin_call_pays_ratio(),
                )?;

                // Although a black swan was checked above, check again that
                // the call order can pay the collateral we intend to take
                // (including the margin call fee).
                let mut usd_to_buy = call.get_debt();
                if !after_core_hardfork_2481 {
                    let would_pay = mul_down(&usd_to_buy, &call_pays_price)?;
                    if would_pay
                        .checked_gt(&call.get_collateral())
                        .map_err(ChainError::Exception)?
                    {
                    // Trigger black swan
                    if !enable_black_swan {
                        return Err(ChainError::assert(
                            "Black swan was detected during a margin update which is not allowed to trigger a blackswan",
                        ));
                    }
                        self.globally_settle_asset(
                            mia_id,
                            bitasset_now.current_feed.settlement_price,
                            false,
                        )?;
                        return Ok(true);
                    }
                }

                if !before_core_hardfork_1270 {
                    let settle_price = if after_core_hardfork_2582 {
                        bitasset_now.median_feed.settlement_price
                    } else {
                        bitasset_now.current_feed.settlement_price
                    };
                    usd_to_buy.amount = fc_base::safe::Safe::new(call.get_max_debt_to_cover(
                        call_pays_price,
                        settle_price,
                        bitasset_now.current_feed.maintenance_collateral_ratio,
                        Some(bitasset_now.current_maintenance_collateralization),
                    )?);
                } else if !before_core_hardfork_834 {
                    usd_to_buy.amount = fc_base::safe::Safe::new(call.get_max_debt_to_cover(
                        call_pays_price,
                        bitasset_now.current_feed.settlement_price,
                        bitasset_now.current_feed.maintenance_collateral_ratio,
                        None,
                    )?);
                }

                let usd_for_sale = limit.amount_for_sale();
                let mut call_pays = Asset::default();
                let mut call_receives = Asset::default();
                let mut limit_receives = Asset::default();

                // throws UndercollateralizationException
                let mut undercollateralized = false;
                let mut filled_call = false;
                if usd_to_buy
                    .checked_gt(&usd_for_sale)
                    .map_err(ChainError::Exception)?
                {
                    // fill limit order
                    limit_receives = mul_down(&usd_for_sale, &match_price)?;
                    if !before_core_hardfork_342 {
                        call_receives = mul_up(&limit_receives, &match_price)?;
                    } else {
                        call_receives = usd_for_sale;
                    }

                    if !after_core_hardfork_2481 {
                        call_pays = mul_down(&usd_for_sale, &call_pays_price)?;
                    } else {
                        call_pays = mul_down(&call_receives, &call_pays_price)?;
                        if call_pays.amount.get() >= call.collateral {
                            undercollateralized = true;
                        } else if !undercollateralized {
                            let new_collateral = call
                                .get_collateral()
                                .checked_sub(&call_pays)
                                .map_err(ChainError::Exception)?;
                            let new_debt = call
                                .get_debt()
                                .checked_sub(&call_receives)
                                .map_err(ChainError::Exception)?;
                            if div_assets(&new_collateral, &new_debt)?
                                < call.collateralization()
                            {
                                undercollateralized = true;
                            }
                        }
                    }
                    if !undercollateralized {
                        filled_limit = true;
                    }
                } else {
                    // fill call, could be partial due to TCR
                    call_receives = usd_to_buy;

                    if before_core_hardfork_342 {
                        limit_receives = mul_down(&usd_to_buy, &match_price)?;
                        call_pays = limit_receives;
                    } else {
                        call_pays = mul_up(&usd_to_buy, &call_pays_price)?;
                        if call_pays.amount.get() > call.collateral {
                            if after_core_hardfork_2481 {
                                undercollateralized = true;
                            } else if mute_exceptions {
                                call_pays.amount = fc_base::safe::Safe::new(call.collateral);
                            }
                        }
                        if !undercollateralized {
                            limit_receives = mul_up(&usd_to_buy, &match_price)?;
                            if limit_receives.amount.get() > call.collateral {
                                limit_receives.amount = fc_base::safe::Safe::new(call.collateral);
                            }
                        }
                    }
                    if !undercollateralized {
                        filled_call = true;
                        if usd_to_buy == usd_for_sale {
                            filled_limit = true;
                        } else if filled_limit && before_hardfork_615 {
                            // Multiple limit match problem (issue 453)
                            self.issue_453_affected_assets.insert(bitasset_now.asset_id);
                        }
                    }
                }

                if undercollateralized {
                    // caught by the C++ UndercollateralizationException
                } else {
                    let limit_pays = call_receives;

                    // BSIP74: margin call fee
                    if !call_pays
                        .checked_ge(&limit_receives)
                        .map_err(ChainError::Exception)?
                    {
                        return Err(ChainError::assert("margin call fee is negative"));
                    }
                    let margin_call_fee = call_pays
                        .checked_sub(&limit_receives)
                        .map_err(ChainError::Exception)?;

                    if filled_call && before_core_hardfork_343 {
                        call_price_skip = Some(call_id);
                    }

                    // when for_new_limit_order is true, the call order is
                    // maker, otherwise it is taker
                    self.fill_call_order(
                        call_id,
                        &call_pays,
                        &call_receives,
                        &match_price,
                        for_new_limit_order,
                        &margin_call_fee,
                        true,
                    )?;

                    // Update current_feed after filling the call order if needed
                    if update_current_feed {
                        self.update_bitasset_current_feed_inner(bitasset_id, true)?;
                        let bitasset_now =
                            self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                        limit_end_price = bitasset_now
                            .get_margin_call_order_price()
                            .map_err(ChainError::Exception)?;
                        update_current_feed = bitasset_now.is_current_feed_price_capped();
                    }

                    let next_limit = self.next_limit_order(limit_id)?;
                    // when for_new_limit_order is true, the limit order is
                    // taker, otherwise maker
                    let really_filled = self.fill_limit_order(
                        limit_id,
                        &limit_pays,
                        &limit_receives,
                        true,
                        &match_price,
                        !for_new_limit_order,
                    )?;
                    if really_filled || (filled_limit && before_core_hardfork_453) {
                        limit_current = next_limit;
                    }
                    matched = true;
                }
            }

            if matched {
                // check for blackswan again
                continue;
            }

            // Unable to fill a limit order due to undercollateralization (and
            // there is a force settlement), or no matching limit order due to
            // MSSR, or no limit order at all.
            if skip_matching_settle_orders || !after_core_hardfork_2481 {
                return Ok(margin_called);
            }

            // If no force settlements, return: the settled debt order can't
            // be matched.
            if self.first_settle_order_of_asset(bitasset_now.asset_id)?.is_none() {
                return Ok(margin_called);
            }

            // Check margin calls against force settlements. Always recheck
            // limit orders after a call-settle match.
            if self.match_force_settlements(bitasset_id)? {
                margin_called = true;
                if update_current_feed {
                    let bitasset_now =
                        self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                    limit_end_price = bitasset_now
                        .get_margin_call_order_price()
                        .map_err(ChainError::Exception)?;
                    update_current_feed = bitasset_now.is_current_feed_price_capped();
                    // C++ keeps `limit_itr` positioned in the live index while
                    // `limit_end` widens; re-query the first order in range.
                    limit_current = self.first_limit_in_price_range(limit_end_price, max_price)?;
                }
            }
            // else: no more force settlements, or feed protected; both are
            // handled in the next loop
        }

        self.check_settled_debt_order(bitasset_id)?;
        Ok(margin_called)
    }
}

impl Database {
    /// `database::match_force_settlements(bitasset)`.
    pub fn match_force_settlements(&mut self, bitasset_id: ObjectIdType) -> Result<bool, ChainError> {
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        if !hf_2481_passed(maint_time) {
            return Err(ChainError::assert(
                "Internal error: hard fork core-2481 not passed",
            ));
        }
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_prediction_market
            || bitasset.is_globally_settled()
            || bitasset.current_feed.settlement_price.is_null()
        {
            return Err(ChainError::assert("Internal error: bad bitasset state"));
        }

        let head_time = self.head_block_time();
        let after_core_hardfork_2582 = hf_2582_passed(head_time);

        let call_min = Price::min(bitasset.options.short_backing_asset, bitasset.asset_id);
        let call_max = Price::max(bitasset.options.short_backing_asset, bitasset.asset_id);

        // Price at which margin calls sit on the books (MCOP), in
        // debt/collateral.
        let call_match_price = bitasset
            .get_margin_call_order_price()
            .map_err(ChainError::Exception)?;
        // Price the margin call actually relinquishes collateral at (MSSP).
        let call_pays_price = bitasset
            .current_feed
            .as_price_feed()
            .max_short_squeeze_price()
            .map_err(ChainError::Exception)?;

        loop {
            // The feed can change after filling a call order.
            let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let settle_first = self.first_settle_order_of_asset(bitasset.asset_id)?;
            let call_first = self.first_call_in_collateral_range(call_min, call_max)?;
            let (Some(settle_id), Some(call_id)) = (settle_first, call_first) else {
                break;
            };
            let call = self.get::<CallOrderObject>(call_id)?.clone();

            // Feed protected (don't call if CR>MCR)
            if bitasset.current_maintenance_collateralization < call.collateralization() {
                return Ok(false);
            }

            // TCR applies here
            let settle_price = if after_core_hardfork_2582 {
                bitasset.median_feed.settlement_price
            } else {
                bitasset.current_feed.settlement_price
            };
            let max_debt_to_cover = Asset::new(
                call.get_max_debt_to_cover(
                    call_pays_price,
                    settle_price,
                    bitasset.current_feed.maintenance_collateral_ratio,
                    Some(bitasset.current_maintenance_collateralization),
                )?,
                bitasset.asset_id,
            );

            let result = self.match_call_settle(
                call_id,
                settle_id,
                &call_pays_price,
                bitasset_id,
                &max_debt_to_cover,
                &call_match_price,
            )?;

            // if result.amount > 0, the call order got updated or removed:
            // check limit orders first.
            if result.amount.get() > 0 {
                return Ok(true);
            }
            // else: the settle order got canceled directly and the call order
            // did not change; loop.
        }
        Ok(false)
    }

    /// `database::check_settled_debt_order(bitasset)`.
    pub fn check_settled_debt_order(&mut self, bitasset_id: ObjectIdType) -> Result<(), ChainError> {
        let head_time = self.head_block_time();
        if !hf_2591_passed(head_time) {
            return Ok(());
        }
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.get_black_swan_response_method()
            != BlackSwanResponseType::IndividualSettlementToOrder.as_u8()
        {
            return Ok(());
        }
        let Some(settled_id) = self
            .find_settled_debt_order(bitasset.asset_id)?
            .map(|order| order.base.id)
        else {
            return Ok(());
        };

        let max_price = Price::max(bitasset.asset_id, bitasset.options.short_backing_asset);
        let mut limit_end_price = self.get::<LimitOrderObject>(settled_id)?.sell_price.invert();

        let mut finished = false;
        while !finished {
            let Some(settled) = self.find::<LimitOrderObject>(settled_id)?.cloned() else {
                break;
            };
            let old_price = settled.sell_price;

            // The next matching limit order, skipping the settled debt order
            // itself (the C++ range never reaches it because of its price).
            let matching_id = self
                .limit_orders_in_price_range(limit_end_price, max_price)?
                .into_iter()
                .find(|id| *id != settled_id);
            let Some(matching_id) = matching_id else {
                break;
            };
            let matching = self.get::<LimitOrderObject>(matching_id)?.clone();

            finished = self.match_settled_debt_limit(
                settled_id,
                matching_id,
                &matching.sell_price,
            )? != MatchResultType::OnlyMakerFilled;

            if !finished {
                let new_price = self.get::<LimitOrderObject>(settled_id)?.sell_price;
                if old_price != new_price {
                    limit_end_price = new_price.invert();
                }
            }
        }
        Ok(())
    }

    /// `database::apply_order_before_hardfork_625(new_order)`.
    pub fn apply_order_before_hardfork_625(
        &mut self,
        new_order_id: ObjectIdType,
    ) -> Result<bool, ChainError> {
        let new_order = self.get::<LimitOrderObject>(new_order_id)?.clone();
        let sell_asset = new_order.amount_for_sale().asset_id;
        let receive_asset = new_order.amount_to_receive().asset_id;

        let called_some = self.check_call_orders_full(sell_asset, true, true, None, false, false)?;
        let called_some_else =
            self.check_call_orders_full(receive_asset, true, true, None, false, false)?;
        if (called_some || called_some_else) && self.find_object(new_order_id).is_none() {
            // then we were filled by a call order
            return Ok(true);
        }

        let max_price = new_order.sell_price.invert();
        let min_price = max_price;
        let mut limit_current = self.first_limit_in_price_range(min_price, max_price.max_price())?;

        let mut finished = false;
        while !finished {
            let Some(limit_id) = limit_current else {
                break;
            };
            let matching = self.get::<LimitOrderObject>(limit_id)?.clone();
            if !(matching.sell_price >= min_price && matching.sell_price <= max_price.max_price()) {
                break;
            }
            limit_current = self.next_limit_order(limit_id)?;
            // match returns only_maker_filled when only the old order was
            // fully filled; in that case keep matching.
            finished = self.match_limit_limit(
                new_order_id,
                limit_id,
                &matching.sell_price,
            )? != MatchResultType::OnlyMakerFilled;
        }

        // after the new limit order filled some orders on the book, if a call
        // order matches another order, the call order is taker
        self.check_call_orders_full(sell_asset, true, false, None, false, false)?;
        self.check_call_orders_full(receive_asset, true, false, None, false, false)?;

        if self.find_object(new_order_id).is_none() {
            return Ok(true);
        }
        if self.head_block_time() <= hardfork_555_time() {
            return Ok(false);
        }
        // Before #555, maybe_cull_small_order() ran as a result of
        // fill_order() in match(); after #555 it is deferred to here.
        maybe_cull_small_order(self, new_order_id)
    }

    /// `database::apply_order(new_order)`.
    pub fn apply_order(&mut self, new_order_id: ObjectIdType) -> Result<bool, ChainError> {
        let new_order = self.get::<LimitOrderObject>(new_order_id)?.clone();
        let sell_asset_id = new_order.sell_asset_id();
        let recv_asset_id = new_order.receive_asset_id();

        // Only need to check if the new order will match if it is at the
        // front of the book.
        let key = (std::cmp::Reverse(PriceOrd(new_order.sell_price)), new_order_id);
        if let Some((_, prev_id)) = self
            .get_index_type::<LimitOrderIndex>()?
            .indices()
            .by_price
            .range(..key)
            .last()
        {
            let prev = self.get::<LimitOrderObject>(*prev_id)?.clone();
            if prev.sell_asset_id() == sell_asset_id && prev.receive_asset_id() == recv_asset_id {
                return Ok(false);
            }
        }

        // This is the opposite side (on the book).
        let max_price = new_order.sell_price.invert();
        let mut limit_current =
            self.first_limit_in_price_range(max_price, max_price.max_price())?;

        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_1270 = maint_time <= hardfork_core_1270_time();

        let mut to_check_call_orders = false;
        let sell_asset = self.get::<AssetObject>(sell_asset_id.to_object_id())?.clone();
        let sell_abd = if sell_asset.is_market_issued() {
            sell_asset.bitasset_data(self).cloned()
        } else {
            None
        };
        let mut call_match_price = Price::default();
        let mut call_pays_price = Price::default();
        if let Some(abd) = &sell_abd {
            if abd.options.short_backing_asset == recv_asset_id
                && !abd.is_prediction_market
                && !abd.is_globally_settled()
                && !abd.current_feed.settlement_price.is_null()
            {
                if before_core_hardfork_1270 {
                    call_match_price = abd
                        .current_feed
                        .as_price_feed()
                        .max_short_squeeze_price_before_hf_1270()
                        .invert();
                    call_pays_price = call_match_price;
                } else {
                    call_match_price = abd
                        .get_margin_call_order_price()
                        .map_err(ChainError::Exception)?
                        .invert();
                    call_pays_price = abd
                        .current_feed
                        .as_price_feed()
                        .max_short_squeeze_price()
                        .map_err(ChainError::Exception)?
                        .invert();
                }
                if new_order.sell_price.invert() <= call_match_price {
                    // the new limit order price is good enough to match a
                    // call: check if there are calls.
                    to_check_call_orders = true;
                }
            }
        }

        let mut finished = false; // whether the new order is gone
        let mut feed_price_updated = false; // whether current_feed changed

        if to_check_call_orders {
            let abd = sell_abd.clone().expect("checked above");
            let bitasset_id = abd.base.id;
            // Check limit orders first, matching the ones with a better price
            // than the call orders.
            loop {
                let Some(limit_id) = limit_current else {
                    break;
                };
                let matching = self.get::<LimitOrderObject>(limit_id)?.clone();
                if !(matching.sell_price > call_match_price) {
                    break;
                }
                limit_current = self.next_limit_order(limit_id)?;
                finished = self.match_limit_limit(
                    new_order_id,
                    limit_id,
                    &matching.sell_price,
                )? != MatchResultType::OnlyMakerFilled;
                if finished {
                    break;
                }
            }

            let call_min = Price::min(recv_asset_id, sell_asset_id);
            if !finished && !before_core_hardfork_1270 {
                // Note: when BSRM is no_settlement, current_feed can change
                // after a call order is filled, so it is recalculated.
                let bsrm = abd.get_black_swan_response_method();
                let mut update_call_price = bsrm == BlackSwanResponseType::NoSettlement.as_u8()
                    && abd.is_current_feed_price_capped();
                let old_current_feed_price = abd.current_feed.settlement_price;
                while !finished {
                    let Some(call_id) = self.first_call_in_collateral_range(
                        call_min,
                        Price::max(recv_asset_id, sell_asset_id),
                    )? else {
                        break;
                    };
                    let call = self.get::<CallOrderObject>(call_id)?.clone();
                    let bitasset_now = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                    if call.debt_type() != sell_asset_id
                        || call.collateralization()
                            > bitasset_now.current_maintenance_collateralization
                    {
                        break;
                    }
                    let match_result = self.match_limit_call(
                        new_order_id,
                        call_id,
                        &call_match_price,
                        bitasset_id,
                        &call_pays_price,
                    )?;
                    if match_result == MatchResultType::OnlyTakerFilled
                        || match_result == MatchResultType::BothFilled
                    {
                        finished = true;
                    } else if update_call_price {
                        let bitasset_now =
                            self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                        call_match_price = bitasset_now
                            .get_margin_call_order_price()
                            .map_err(ChainError::Exception)?
                            .invert();
                        call_pays_price = bitasset_now
                            .current_feed
                            .as_price_feed()
                            .max_short_squeeze_price()
                            .map_err(ChainError::Exception)?
                            .invert();
                        update_call_price = bitasset_now.is_current_feed_price_capped();
                    }
                }
                let bitasset_now = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                if bsrm == BlackSwanResponseType::NoSettlement.as_u8()
                    && bitasset_now.current_feed.settlement_price != old_current_feed_price
                {
                    feed_price_updated = true;
                }
            } else if !finished {
                // before the core-1270 hard fork
                while !finished {
                    let Some(call_id) = self.first_call_in_price_range(
                        call_min,
                        Price::max(recv_asset_id, sell_asset_id),
                    )? else {
                        break;
                    };
                    let call = self.get::<CallOrderObject>(call_id)?.clone();
                    let bitasset_now =
                        self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                    if call.debt_type() != sell_asset_id
                        || call.call_price > bitasset_now.current_feed.settlement_price.invert()
                    {
                        break;
                    }
                    let match_result = self.match_limit_call(
                        new_order_id,
                        call_id,
                        &call_match_price,
                        bitasset_id,
                        &call_match_price,
                    )?;
                    if match_result == MatchResultType::OnlyTakerFilled
                        || match_result == MatchResultType::BothFilled
                    {
                        finished = true;
                    }
                }
            }
        }

        // still need to check limit orders
        while !finished {
            let Some(limit_id) = limit_current else {
                break;
            };
            let matching = self.get::<LimitOrderObject>(limit_id)?.clone();
            if !(matching.sell_price >= max_price && matching.sell_price <= max_price.max_price()) {
                break;
            }
            limit_current = self.next_limit_order(limit_id)?;
            // match returns only_maker_filled when only the old order was
            // fully filled; in that case keep matching.
            finished = self.match_limit_limit(
                new_order_id,
                limit_id,
                &matching.sell_price,
            )? != MatchResultType::OnlyMakerFilled;
        }

        let mut limit_order_is_gone = true;
        if self.find_object(new_order_id).is_some() {
            // After #555, get rid of small orders here (deferred from match).
            limit_order_is_gone = maybe_cull_small_order(self, new_order_id)?;
        }

        if limit_order_is_gone && feed_price_updated {
            // If current_feed got updated and the new limit order is gone,
            // other limit orders may be able to get filled.
            let bitasset_id = sell_abd.expect("the feed was updated").base.id;
            self.check_call_orders_full(
                sell_asset_id,
                true,
                false,
                Some(bitasset_id),
                false,
                false,
            )?;
        }

        Ok(limit_order_is_gone)
    }

    /// `database::apply_force_settlement(new_settlement, bitasset,
    /// asset_obj)`.
    pub fn apply_force_settlement(
        &mut self,
        settlement_id: ObjectIdType,
        bitasset_id: ObjectIdType,
        asset_obj_id: ObjectIdType,
    ) -> Result<(), ChainError> {
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        if !hf_2481_passed(maint_time) {
            return Err(ChainError::assert(
                "Internal error: hard fork core-2481 not passed",
            ));
        }
        let settlement = self.get::<ForceSettlementObject>(settlement_id)?.clone();
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if settlement.balance.asset_id != bitasset.asset_id {
            return Err(ChainError::assert("Internal error: asset type mismatch"));
        }
        if bitasset.is_prediction_market {
            return Err(ChainError::assert("Internal error: asset is a prediction market"));
        }
        if bitasset.is_globally_settled() {
            return Err(ChainError::assert("Internal error: asset is globally settled already"));
        }
        if bitasset.current_feed.settlement_price.is_null() {
            return Err(ChainError::assert("Internal error: no sufficient price feeds"));
        }

        let head_time = self.head_block_time();
        let after_core_hardfork_2582 = hf_2582_passed(head_time);

        // Price at which margin calls sit on the books (MCOP).
        let mut call_match_price = bitasset
            .get_margin_call_order_price()
            .map_err(ChainError::Exception)?;
        // Price margin call actually relinquishes collateral at (MSSP).
        let mut call_pays_price = bitasset
            .current_feed
            .as_price_feed()
            .max_short_squeeze_price()
            .map_err(ChainError::Exception)?;

        let bsrm = bitasset.get_black_swan_response_method();
        let mut update_call_price = bsrm == BlackSwanResponseType::NoSettlement.as_u8()
            && bitasset.is_current_feed_price_capped();

        let mut finished = false;

        let call_min = Price::min(bitasset.options.short_backing_asset, settlement.balance.asset_id);
        while !finished {
            // always check the call order with the least collateral ratio
            let Some(call_id) = self.first_call_in_collateral_range(
                call_min,
                Price::max(bitasset.options.short_backing_asset, settlement.balance.asset_id),
            )? else {
                break;
            };
            let call = self.get::<CallOrderObject>(call_id)?.clone();
            let bitasset_now = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            if call.debt_type() != settlement.balance.asset_id
                || call.collateralization()
                    > bitasset_now.current_maintenance_collateralization
            {
                break;
            }

            // TCR applies here
            let settle_price = if after_core_hardfork_2582 {
                bitasset_now.median_feed.settlement_price
            } else {
                bitasset_now.current_feed.settlement_price
            };
            let max_debt_to_cover = Asset::new(
                call.get_max_debt_to_cover(
                    call_pays_price,
                    settle_price,
                    bitasset_now.current_feed.maintenance_collateral_ratio,
                    Some(bitasset_now.current_maintenance_collateralization),
                )?,
                settlement.balance.asset_id,
            );

            self.match_impl(
                settlement_id,
                call_id,
                &call_pays_price,
                bitasset_id,
                &max_debt_to_cover,
                &call_match_price,
                true,
                true,
            )?;

            // Check whether the new order is gone
            finished = self.find_object(settlement_id).is_none();

            if update_call_price {
                // when current_feed is updated, limit orders may become able
                // to be filled: check_call_orders, but skip matching call
                // orders with force settlements.
                self.check_call_orders_full(
                    AssetId::from_object_id(asset_obj_id)?,
                    true,
                    false,
                    Some(bitasset_id),
                    false,
                    true,
                )?;
                if !finished {
                    let bitasset_now =
                        self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                    call_match_price = bitasset_now
                        .get_margin_call_order_price()
                        .map_err(ChainError::Exception)?;
                    call_pays_price = bitasset_now
                        .current_feed
                        .as_price_feed()
                        .max_short_squeeze_price()
                        .map_err(ChainError::Exception)?;
                    update_call_price = bitasset_now.is_current_feed_price_capped();
                }
            }
        }
        Ok(())
    }
}

// MARKER-APPEND

/// `asset * price` for the evaluator modules (the C++ `operator*`).
pub(crate) fn multiply_assets(a: &Asset, price: &Price) -> Result<Asset, ChainError> {
    mul_down(a, price)
}

/// `asset / asset` for the evaluator modules (the C++ `operator/`).
pub(crate) fn divide_assets(base: &Asset, quote: &Asset) -> Result<Price, ChainError> {
    div_assets(base, quote)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_types::impl_ids::{AccountStatisticsId, AssetBitassetDataId, AssetDynamicDataId};
    use protocol::asset::asset_ops::BitassetOptions;
    use protocol::types::ids::AssetId;

    struct Fixture {
        db: Database,
        core: AssetId,
        test: AssetId,
        seller: AccountId,
        buyer: AccountId,
    }

    fn account(db: &mut Database, name: &str) -> AccountId {
        let id = db
            .create::<AccountObject, _>(|object| object.name = name.to_string())
            .unwrap();
        let account_id = AccountId::from_object_id(id).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
            statistics.name = name.to_string();
        })
        .unwrap();
        let statistics_id = AccountStatisticsId::new(account_id.instance).unwrap();
        db.modify::<AccountObject, _>(id, |object| {
            object.statistics = statistics_id;
        })
        .unwrap();
        account_id
    }

    fn fixture() -> Fixture {
        let mut db = Database::new();
        db.create::<crate::global::GlobalPropertyObject, _>(|_| {})
            .unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_641_909_730);
            dynamic.next_maintenance_time = TimePointSec::new(1_641_909_721);
        })
        .unwrap();

        // The core asset and its dynamic data, the fixed ids 1.3.0 / 2.3.0.
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = "CORE".to_string();
            asset.precision = 5;
        })
        .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();

        // A user-issued asset, 1.3.1 with dynamic data 2.3.1.
        let test_dynamic = db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let test = db
            .create::<AssetObject, _>(|asset| {
                asset.symbol = "TEST".to_string();
                asset.dynamic_asset_data_id =
                    AssetDynamicDataId::from_object_id(test_dynamic).unwrap();
            })
            .unwrap();

        let seller = account(&mut db, "seller");
        let buyer = account(&mut db, "buyer");

        Fixture {
            db,
            core: AssetId::default(),
            test: AssetId::from_object_id(test).unwrap(),
            seller,
            buyer,
        }
    }

    fn insert_limit(
        db: &mut Database,
        seller: AccountId,
        for_sale: i64,
        sell_price: Price,
    ) -> ObjectIdType {
        db.create::<LimitOrderObject, _>(|order| {
            order.seller = seller;
            order.for_sale = for_sale;
            order.sell_price = sell_price;
            order.expiration = TimePointSec::new(u32::MAX);
        })
        .unwrap()
    }

    fn insert_call(
        db: &mut Database,
        borrower: AccountId,
        collateral: i64,
        debt: i64,
        call_price: Price,
    ) -> ObjectIdType {
        db.create::<CallOrderObject, _>(|call| {
            call.borrower = borrower;
            call.collateral = collateral;
            call.debt = debt;
            call.call_price = call_price;
        })
        .unwrap()
    }

    #[test]
    fn calculate_percent_truncates_in_128_bits() {
        assert_eq!(calculate_percent(1000, 1000).unwrap(), 100);
        assert_eq!(calculate_percent(0, 10_000).unwrap(), 0);
        assert_eq!(calculate_percent(10, 3333).unwrap(), 3);
        assert_eq!(calculate_percent(999, 10_000).unwrap(), 999);
    }

    /// `market_rounding_tests.cpp: limit_limit_rounding_test1_after_hf_342`.
    #[test]
    fn limit_limit_rounding_after_hf_342() {
        let mut f = fixture();
        // The maker escrowed its sale already; the taker has exactly what it
        // will pay.
        f.db.adjust_balance(f.buyer, Asset::new(25, f.test)).unwrap();
        f.db.adjust_balance(f.seller, Asset::new(100, f.core)).unwrap();

        // seller sells 3 CORE for 31 TEST, price 10.33 TEST per CORE
        let maker = insert_limit(
            &mut f.db,
            f.seller,
            3,
            Price::new(Asset::new(3, f.core), Asset::new(31, f.test)),
        );
        let maker_price = Price::new(Asset::new(3, f.core), Asset::new(31, f.test));
        // buyer buys 2 CORE with 25 TEST, price 12.5 TEST per CORE
        let taker = insert_limit(
            &mut f.db,
            f.buyer,
            25,
            Price::new(Asset::new(25, f.test), Asset::new(2, f.core)),
        );

        let result = f
            .db
            .match_limit_limit(taker, maker, &maker_price)
            .unwrap();
        // The taker remainder is dust and is culled, so the taker counts as
        // filled.
        assert_eq!(result, MatchResultType::OnlyTakerFilled);
        // 2 CORE sold, 1 remaining.
        assert_eq!(f.db.get::<LimitOrderObject>(maker).unwrap().for_sale, 1);
        // The seller got 21 TEST (rounded up from 20.67).
        assert_eq!(f.db.get_balance(f.seller, f.test).unwrap(), Asset::new(21, f.test));
        // The buyer got 2 CORE and paid 21 TEST.
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(2, f.core));
        assert!(f.db.find_object(taker).is_none());

        // A second buy: 2 CORE with 25 TEST. The maker is fully filled.
        f.db.adjust_balance(f.buyer, Asset::new(10, f.test)).unwrap();
        let second = insert_limit(
            &mut f.db,
            f.buyer,
            25,
            Price::new(Asset::new(25, f.test), Asset::new(2, f.core)),
        );
        let result = f
            .db
            .match_limit_limit(second, maker, &maker_price)
            .unwrap();
        assert_eq!(result, MatchResultType::OnlyMakerFilled);
        assert!(f.db.find_object(maker).is_none());
        // 10 TEST sold for 1 CORE; 15 TEST remain for sale.
        assert_eq!(f.db.get::<LimitOrderObject>(second).unwrap().for_sale, 15);
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(3, f.core));
        assert_eq!(f.db.get_balance(f.seller, f.test).unwrap(), Asset::new(31, f.test));
    }

    #[test]
    fn cancel_limit_order_refunds_and_reports() {
        let mut f = fixture();
        let order = insert_limit(
            &mut f.db,
            f.seller,
            40,
            Price::new(Asset::new(40, f.core), Asset::new(10, f.test)),
        );
        let stats_id = f.db.get_account_stats_by_owner(f.seller).base.id;
        f.db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
            statistics.total_core_in_orders = 40;
        })
        .unwrap();

        cancel_limit_order(&mut f.db, order, true, false).unwrap();
        assert!(f.db.find_object(order).is_none());
        assert_eq!(f.db.get_balance(f.seller, f.core).unwrap(), Asset::new(40, f.core));
        assert_eq!(f.db.get_account_stats_by_owner(f.seller).total_core_in_orders, 0);
        let applied = f.db.get_applied_operations();
        assert_eq!(applied.len(), 1);
        let op = applied[0].as_ref().unwrap();
        assert!(matches!(op.op, Operation::LimitOrderCancel(_)));
        assert!(op.is_virtual);
        assert_eq!(op.result, OperationResult::Asset(Asset::new(40, f.core)));
    }

    /// A market-issued asset (1.3.1) with its bitasset data (2.4.0) and the
    /// core asset as backing.
    fn add_bitasset(f: &mut Fixture) -> (AssetId, ObjectIdType) {
        let dynamic = f
            .db
            .create::<AssetDynamicDataObject, _>(|_| {})
            .unwrap();
        let asset = f
            .db
            .create::<AssetObject, _>(|object| {
                object.symbol = "USD".to_string();
                object.dynamic_asset_data_id =
                    AssetDynamicDataId::from_object_id(dynamic).unwrap();
            })
            .unwrap();
        let bitasset = f
            .db
            .create::<AssetBitassetDataObject, _>(|data| {
                data.asset_id = AssetId::from_object_id(asset).unwrap();
                data.options = BitassetOptions {
                    short_backing_asset: AssetId::default(),
                    ..BitassetOptions::default()
                };
            })
            .unwrap();
        let bitasset_id = AssetBitassetDataId::from_object_id(bitasset).unwrap();
        f.db.modify::<AssetObject, _>(asset, |object| {
            object.bitasset_data_id = Some(bitasset_id);
        })
        .unwrap();
        (AssetId::from_object_id(asset).unwrap(), bitasset)
    }

    #[test]
    fn execute_and_cancel_collateral_bids() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        // Globally settled.
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(1, f.core));
            data.current_feed = crate::asset::PriceFeedWithIcr::default();
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
        })
        .unwrap();

        f.db.adjust_balance(f.buyer, Asset::new(1000, f.core)).unwrap();
        f.db.adjust_balance(f.seller, Asset::new(1000, f.core)).unwrap();

        let bid = f
            .db
            .create::<CollateralBidObject, _>(|bid| {
                bid.bidder = f.buyer;
                bid.inv_swan_price = Price::new(Asset::new(100, f.core), Asset::new(50, usd));
            })
            .unwrap();

        let feed = f.db.get::<AssetBitassetDataObject>(bitasset_id).unwrap().current_feed.clone();
        f.db.execute_bid(bid, 50, 20, &feed).unwrap();
        assert!(f.db.find_object(bid).is_none());
        let call = f
            .db
            .get_index_type::<CallOrderIndex>()
            .unwrap()
            .indices()
            .primary_ids_in_order();
        assert_eq!(call.len(), 1);
        let call = f.db.get::<CallOrderObject>(call[0]).unwrap();
        assert_eq!(call.collateral, 120);
        assert_eq!(call.debt, 50);
        assert_eq!(call.call_price, Price::new(Asset::new(1, f.core), Asset::new(1, usd)));
        // The virtual execute_bid operation is recorded.
        let applied = f.db.get_applied_operations();
        assert!(matches!(
            applied.last().unwrap().as_ref().unwrap().op,
            Operation::ExecuteBid(_)
        ));

        // Cancelling a bid returns its collateral.
        let bid = f
            .db
            .create::<CollateralBidObject, _>(|bid| {
                bid.bidder = f.seller;
                bid.inv_swan_price = Price::new(Asset::new(30, f.core), Asset::new(10, usd));
            })
            .unwrap();
        let before = f.db.get_balance(f.seller, f.core).unwrap();
        f.db.cancel_bid(bid, true).unwrap();
        assert!(f.db.find_object(bid).is_none());
        assert_eq!(
            f.db.get_balance(f.seller, f.core).unwrap(),
            before.checked_add(&Asset::new(30, f.core)).unwrap()
        );
    }

    #[test]
    fn global_settle_closes_calls_and_builds_the_fund() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        let usd_dynamic = f
            .db
            .get::<AssetObject>(usd.to_object_id())
            .unwrap()
            .dynamic_asset_data_id
            .to_object_id();
        f.db.modify::<AssetDynamicDataObject, _>(usd_dynamic, |dynamic| {
            dynamic.current_supply = 150;
        })
        .unwrap();
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
        })
        .unwrap();

        let one = insert_call(
            &mut f.db,
            f.buyer,
            100,
            50,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        let two = insert_call(
            &mut f.db,
            f.seller,
            200,
            100,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );

        f.db.globally_settle_asset(
            usd,
            Price::new(Asset::new(2, usd), Asset::new(1, f.core)),
            false,
        )
        .unwrap();

        assert!(f.db.find_object(one).is_none());
        assert!(f.db.find_object(two).is_none());
        let data = f.db.get::<AssetBitassetDataObject>(bitasset_id).unwrap();
        // 50 USD and 100 USD are closed at 1 USD = 0.5 CORE: 25 + 50 = 75 CORE
        // back the 150 USD supply.
        assert_eq!(data.settlement_fund, 75);
        assert_eq!(
            data.settlement_price,
            Price::new(Asset::new(150, usd), Asset::new(75, f.core))
        );
        // The remaining collateral went back to the borrowers.
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(75, f.core));
        assert_eq!(f.db.get_balance(f.seller, f.core).unwrap(), Asset::new(150, f.core));
    }

    #[test]
    fn match_limit_call_fills_the_limit_order() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
            data.current_maintenance_collateralization =
                Price::new(Asset::new(7, f.core), Asset::new(2, usd));
        })
        .unwrap();

        // A call with CR 3 (1500 CORE / 500 USD).
        let call = insert_call(
            &mut f.db,
            f.seller,
            1500,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        // A bid selling 100 USD at 3 CORE per USD.
        let bid = insert_limit(
            &mut f.db,
            f.buyer,
            100,
            Price::new(Asset::new(100, usd), Asset::new(300, f.core)),
        );
        f.db.adjust_balance(f.buyer, Asset::new(100, f.core)).unwrap();

        let result = f
            .db
            .match_limit_call(
                bid,
                call,
                &Price::new(Asset::new(100, usd), Asset::new(300, f.core)),
                bitasset_id,
                &Price::new(Asset::new(100, usd), Asset::new(300, f.core)),
            )
            .unwrap();
        assert_eq!(result, MatchResultType::OnlyTakerFilled);
        assert!(f.db.find_object(bid).is_none());
        let call = f.db.get::<CallOrderObject>(call).unwrap();
        assert_eq!(call.collateral, 1200);
        assert_eq!(call.debt, 400);
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(400, f.core));
    }

    /// The fixed cases of `call_order_tests.cpp: call_order_object_test`.
    #[test]
    fn get_max_debt_to_cover_matches_call_order_tests() {
        let debt_asset = AssetId::new(1).unwrap();
        let make = |c: i64, d: i64, mcr: u16, tcr: Option<u16>| {
            let mut order = CallOrderObject::default();
            order.collateral = c;
            order.debt = d;
            order.call_price = Price::call_price(
                &Asset::new(d, debt_asset),
                &Asset::new(c, AssetId::default()),
                mcr,
            );
            order.target_collateral_ratio = tcr;
            order
        };
        let mcr = 1750u16;
        let mp = Price::new(Asset::new(1100, AssetId::default()), Asset::new(1000, debt_asset));
        let fp = Price::new(Asset::new(1000, AssetId::default()), Asset::new(1000, debt_asset));

        // order is not in margin call territory
        assert_eq!(
            make(1751, 1000, mcr, None)
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            0
        );
        assert_eq!(
            make(1751, 1000, mcr, Some(10000))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            0
        );
        // target_cr is not set
        assert_eq!(
            make(160, 100, mcr, None)
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            100
        );
        // target_cr set, but order is in black swan territory
        assert_eq!(
            make(1009, 1000, mcr, Some(200))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            1000
        );
        // target_cr is 160%, less than 175%, so use 175%
        assert_eq!(
            make(1499, 999, mcr, Some(1600))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            385
        );
        // target_cr is 180%
        assert_eq!(
            make(1500, 1000, mcr, Some(1800))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            429
        );
        // target_cr is 200%
        assert_eq!(
            make(1501, 1001, mcr, Some(2000))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            558
        );
        // target_cr is 300%
        assert_eq!(
            make(1502, 1002, mcr, Some(3000))
                .get_max_debt_to_cover(mp, fp, mcr, None)
                .unwrap(),
            793
        );

        // More cases from the same test, checked against its invariants.
        let mp = Price::new(Asset::new(40009, AssetId::default()), Asset::new(79070, debt_asset));
        let fp = Price::new(Asset::new(40009, AssetId::default()), Asset::new(86977, debt_asset));
        let order = make(557197, 701502, mcr, Some(1700));
        let result = order.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
        assert!(result > 0 && result <= order.debt);
        if result < order.debt {
            let to_cover = Asset::new(result, debt_asset);
            let to_pay = to_cover.multiply_and_round_up(&mp).unwrap();
            assert!(to_pay.amount.get() < order.collateral);
            // Should not change after rounding down the debt to cover.
            assert_eq!(
                multiply_assets(&to_pay, &mp).unwrap().amount.get(),
                result
            );
            let tcr = order.target_collateral_ratio.unwrap().max(mcr);
            let new_tcr_call = Price::call_price(
                &order.get_debt().checked_sub(&to_cover).unwrap(),
                &order.get_collateral().checked_sub(&to_pay).unwrap(),
                tcr,
            );
            let new_mcr_call = Price::call_price(
                &order.get_debt().checked_sub(&to_cover).unwrap(),
                &order.get_collateral().checked_sub(&to_pay).unwrap(),
                mcr,
            );
            assert!(new_tcr_call > fp);
            assert!(new_mcr_call > fp);
        }

        let mcr = 1455u16;
        let mp = Price::new(Asset::new(1150171, AssetId::default()), Asset::new(985450, debt_asset));
        let fp = Price::new(Asset::new(418244, AssetId::default()), Asset::new(394180, debt_asset));
        let order = make(423536, 302688, mcr, Some(200));
        let result = order.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
        assert!(result > 0 && result <= order.debt);
    }

    /// `market_tests.cpp: issue_338_etc` exercises this path: an
    /// undercollateralized call triggers a global settlement.
    /// `bsrm_indvd_settlement_tests.cpp: individual_settlement_test`: with
    /// individual settlement to fund, the call's collateral goes to the fund.
    #[test]
    fn individual_settlement_to_fund() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.options.extensions.value.black_swan_response_method =
                Some(BlackSwanResponseType::IndividualSettlementToFund.as_u8());
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
        })
        .unwrap();

        let call = insert_call(
            &mut f.db,
            f.buyer,
            750,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );

        let called = f
            .db
            .check_call_orders_full(usd, true, false, None, false, false)
            .unwrap();
        assert!(called);
        assert!(f.db.find_object(call).is_none());
        let data = f.db.get::<AssetBitassetDataObject>(bitasset_id).unwrap();
        assert!(!data.is_globally_settled());
        assert_eq!(data.individual_settlement_debt, 500);
        assert_eq!(data.individual_settlement_fund, 750);
    }

    #[test]
    fn an_undercollateralized_call_triggers_global_settlement() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        let usd_dynamic = f
            .db
            .get::<AssetObject>(usd.to_object_id())
            .unwrap()
            .dynamic_asset_data_id
            .to_object_id();
        f.db.modify::<AssetDynamicDataObject, _>(usd_dynamic, |dynamic| {
            dynamic.current_supply = 500;
        })
        .unwrap();
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
        })
        .unwrap();

        // CR 1.5 is below the MSSP (2 / 1.5 = 1.333 CORE per USD).
        insert_call(
            &mut f.db,
            f.buyer,
            750,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );

        let called = f
            .db
            .check_call_orders_full(usd, true, false, None, false, false)
            .unwrap();
        assert!(!called);
        let data = f.db.get::<AssetBitassetDataObject>(bitasset_id).unwrap();
        assert!(data.is_globally_settled());
        // The whole collateral backs the supply.
        assert_eq!(data.settlement_fund, 750);
        assert_eq!(
            data.settlement_price,
            Price::new(Asset::new(500, usd), Asset::new(750, f.core))
        );
    }

    /// `margin_call_fee_tests.cpp`: the margin call fee (BSIP74) is the
    /// difference between what the call pays and what the limit receives,
    /// and it accumulates in the collateral-denominated fee counter.
    #[test]
    fn margin_call_fee_accumulates() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.options.extensions.value.margin_call_fee_ratio = Some(500);
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
            data.current_maintenance_collateralization =
                Price::new(Asset::new(7, f.core), Asset::new(2, usd));
        })
        .unwrap();

        let call = insert_call(
            &mut f.db,
            f.seller,
            1500,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        let limit = insert_limit(
            &mut f.db,
            f.buyer,
            100,
            Price::new(Asset::new(100, usd), Asset::new(200, f.core)),
        );
        let match_price = Price::new(Asset::new(100, usd), Asset::new(200, f.core));
        let bitasset = f.db.get::<AssetBitassetDataObject>(bitasset_id).unwrap().clone();
        let call_pays_price = price_times_ratio(&match_price, &bitasset.get_margin_call_pays_ratio()).unwrap();

        let result = f
            .db
            .match_limit_call(limit, call, &match_price, bitasset_id, &call_pays_price)
            .unwrap();
        assert_eq!(result, MatchResultType::OnlyTakerFilled);
        assert!(f.db.find_object(limit).is_none());
        let call = f.db.get::<CallOrderObject>(call).unwrap();
        // The call pays 300 CORE (100 USD at 3) and receives 100 USD.
        assert_eq!(call.collateral, 1200);
        assert_eq!(call.debt, 400);
        let usd_dynamic = f
            .db
            .get::<AssetObject>(usd.to_object_id())
            .unwrap()
            .dynamic_asset_data_id
            .to_object_id();
        assert_eq!(
            f.db.get::<AssetDynamicDataObject>(usd_dynamic)
                .unwrap()
                .accumulated_collateral_fees,
            100
        );
    }

    #[test]
    fn a_new_limit_order_matches_a_margin_call() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
            data.current_maintenance_collateralization =
                Price::new(Asset::new(7, f.core), Asset::new(2, usd));
        })
        .unwrap();

        // CR 2.6, above the MSSP but below the maintenance ratio.
        let call = insert_call(
            &mut f.db,
            f.seller,
            1300,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        // Sells 100 USD for 200 CORE (2 CORE per USD, at most the MCOP).
        let limit = insert_limit(
            &mut f.db,
            f.buyer,
            100,
            Price::new(Asset::new(100, usd), Asset::new(200, f.core)),
        );

        let filled = f.db.apply_order(limit).unwrap();
        assert!(filled);
        assert!(f.db.find_object(limit).is_none());
        // The call is the maker here, so the limit order is filled at the
        // margin call price (MSSP, 3 CORE per USD), better than its ask.
        let call = f.db.get::<CallOrderObject>(call).unwrap();
        assert_eq!(call.collateral, 1000);
        assert_eq!(call.debt, 400);
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(300, f.core));
    }

    #[test]
    fn a_limit_order_that_does_not_cross_leaves_the_call_alone() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
            data.current_maintenance_collateralization =
                Price::new(Asset::new(7, f.core), Asset::new(2, usd));
        })
        .unwrap();

        let call = insert_call(
            &mut f.db,
            f.seller,
            1300,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        // Asks 3.5 CORE per USD, above the MCOP (3.0 with the default MSSR).
        let limit = insert_limit(
            &mut f.db,
            f.buyer,
            100,
            Price::new(Asset::new(100, usd), Asset::new(350, f.core)),
        );

        let filled = f.db.apply_order(limit).unwrap();
        assert!(!filled);
        assert!(f.db.find_object(limit).is_some());
        let call = f.db.get::<CallOrderObject>(call).unwrap();
        assert_eq!(call.collateral, 1300);
        assert_eq!(call.debt, 500);
    }

    #[test]
    fn get_max_debt_to_cover_is_capped_by_target_cr() {
        let mut f = fixture();
        let (usd, _) = add_bitasset(&mut f);
        let mut call = CallOrderObject::default();
        call.collateral = 10_000;
        call.debt = 5_000;
        call.call_price = Price::new(Asset::new(10_000, f.core), Asset::new(5_000, usd));
        call.target_collateral_ratio = Some(2000);

        let match_price = Price::new(Asset::new(1000, f.core), Asset::new(1000, usd));
        let feed_price = Price::new(Asset::new(2, f.core), Asset::new(1, usd));
        let maintenance = Price::new(Asset::new(7, f.core), Asset::new(2, usd));

        let max_cover = call
            .get_max_debt_to_cover(match_price, feed_price, 1750, Some(maintenance))
            .unwrap();
        assert!(max_cover > 0 && max_cover <= call.debt);

        // Covering that much at the match price keeps the target ratio.
        let to_cover = Asset::new(max_cover, usd);
        let to_pay = to_cover
            .multiply_and_round_up(&match_price)
            .unwrap();
        if max_cover < call.debt {
            let new_collateral = call.get_collateral().checked_sub(&to_pay).unwrap();
            let new_debt = call.get_debt().checked_sub(&to_cover).unwrap();
            let new_cr = asset_div(&new_collateral, &new_debt).unwrap();
            let target = mul_price_ratio(
                &feed_price,
                &Ratio::new(2000, COLLATERAL_RATIO_DENOM as i32),
            )
            .unwrap();
            assert!(new_cr > target, "{new_cr} is not above {target}");
        }

        // Without a target ratio the whole debt is callable.
        call.target_collateral_ratio = None;
        assert_eq!(
            call.get_max_debt_to_cover(match_price, feed_price, 1750, Some(maintenance))
                .unwrap(),
            call.debt
        );

        // Feed protected: CR above the maintenance collateralization.
        let protected = Price::new(Asset::new(1, f.core), Asset::new(1, usd));
        assert_eq!(
            call.get_max_debt_to_cover(match_price, feed_price, 1750, Some(protected))
                .unwrap(),
            0
        );
    }

    #[test]
    fn force_settlement_matches_a_margin_call() {
        let mut f = fixture();
        let (usd, bitasset_id) = add_bitasset(&mut f);
        f.db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options.short_backing_asset = f.core;
            data.current_feed.settlement_price =
                Price::new(Asset::new(1, usd), Asset::new(2, f.core));
            data.median_feed = data.current_feed.clone();
            data.current_maintenance_collateralization =
                Price::new(Asset::new(7, f.core), Asset::new(2, usd));
        })
        .unwrap();

        let call = insert_call(
            &mut f.db,
            f.seller,
            2000,
            500,
            Price::new(Asset::new(1, f.core), Asset::new(1, usd)),
        );
        let settle = f
            .db
            .create::<ForceSettlementObject, _>(|order| {
                order.owner = f.buyer;
                order.balance = Asset::new(1000, usd);
                order.settlement_date = TimePointSec::new(0);
            })
            .unwrap();

        // 1 USD pays 2.2 CORE (MSSP with MSSR 1100).
        let call_pays_price = Price::new(Asset::new(11, f.core), Asset::new(5, usd));
        let max_settlement = Asset::new(1000, usd);
        let settled = f
            .db
            .match_settle_call(
                settle,
                call,
                &call_pays_price,
                bitasset_id,
                &max_settlement,
                &call_pays_price,
                true,
            )
            .unwrap();
        assert_eq!(settled, Asset::new(500, usd));
        // The call is fully closed: 500 USD * 2.2 = 1100 CORE paid.
        assert!(f.db.find_object(call).is_none());
        assert_eq!(f.db.get_balance(f.seller, f.core).unwrap(), Asset::new(900, f.core));
        // The settle order received 1100 CORE and has 500 USD left.
        assert_eq!(f.db.get_balance(f.buyer, f.core).unwrap(), Asset::new(1100, f.core));
        let settle = f.db.get::<ForceSettlementObject>(settle).unwrap();
        assert_eq!(settle.balance, Asset::new(500, usd));
    }
}
