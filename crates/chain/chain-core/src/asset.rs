//! Asset objects: the asset, its dynamic data, the bitasset data and the
//! price feed with an initial collateral ratio.
//!
//! Ported from `asset_object.hpp` and `asset_object.cpp`.

use std::cmp::Ordering;

use chain_types::impl_ids::{
    AssetBitassetDataId, AssetBitassetDataKind, AssetDynamicDataId, AssetDynamicDataKind,
};
use fc_base::exception::Exception;
use protocol::asset::asset::{
    asset_div, mul_price_ratio, Asset, Price, PriceFeed,
};
use protocol::asset::asset_ops::{BitassetOptions, AssetOptions};
use protocol::types::config::{
    DEFAULT_MAINTENANCE_COLLATERAL_RATIO, DEFAULT_MAX_SHORT_SQUEEZE_RATIO, HUNDRED_PERCENT,
    MAX_SHARE_SUPPLY,
};
use protocol::types::ids::{
    AccountId, AssetId, AssetKind, LiquidityPoolId,
};
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::IssuerPermissions;

use crate::database::DatabaseView;
use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;

crate::chain_struct! {
    /// `price_feed_with_icr`: a [`PriceFeed`] plus the initial collateral
    /// ratio.
    ///
    /// The C++ inherits from `price_feed`; the fields are flattened here in
    /// the reflection order (the base fields first, then the ICR).
    pub struct PriceFeedWithIcr {
        settlement_price: Price,
        core_exchange_rate: Price,
        maintenance_collateral_ratio: u16 = DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16,
        maximum_short_squeeze_ratio: u16 = DEFAULT_MAX_SHORT_SQUEEZE_RATIO as u16,
        initial_collateral_ratio: u16 = DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16,
    }
}

impl PriceFeedWithIcr {
    /// `price_feed_with_icr()`: the base default, with ICR = MCR.
    pub fn new() -> Self {
        Self::default()
    }

    /// `price_feed_with_icr(pf, icr)`: copy the feed, ICR from `icr` or the
    /// feed's MCR.
    pub fn from_price_feed(feed: &PriceFeed, icr: Option<u16>) -> Self {
        PriceFeedWithIcr {
            settlement_price: feed.settlement_price,
            core_exchange_rate: feed.core_exchange_rate,
            maintenance_collateral_ratio: feed.maintenance_collateral_ratio,
            maximum_short_squeeze_ratio: feed.maximum_short_squeeze_ratio,
            initial_collateral_ratio: icr.unwrap_or(feed.maintenance_collateral_ratio),
        }
    }

    /// The `price_feed` part, as a value.
    pub fn as_price_feed(&self) -> PriceFeed {
        PriceFeed {
            settlement_price: self.settlement_price,
            core_exchange_rate: self.core_exchange_rate,
            maintenance_collateral_ratio: self.maintenance_collateral_ratio,
            maximum_short_squeeze_ratio: self.maximum_short_squeeze_ratio,
        }
    }

    /// `get_initial_collateralization()`:
    /// `~settlement_price * ICR / GRAPHENE_COLLATERAL_RATIO_DENOM`.
    pub fn get_initial_collateralization(&self) -> Result<Price, Exception> {
        if self.settlement_price.is_null() {
            return Ok(Price::default());
        }
        mul_price_ratio(
            &self.settlement_price.invert(),
            &protocol::asset::asset::Ratio::new(
                self.initial_collateral_ratio as i32,
                protocol::types::config::COLLATERAL_RATIO_DENOM as i32,
            ),
        )
    }

    /// `maintenance_collateralization()`, from the base feed.
    pub fn maintenance_collateralization(&self) -> Result<Price, Exception> {
        self.as_price_feed().maintenance_collateralization()
    }

    /// `margin_call_order_price(mcfr)`.
    pub fn margin_call_order_price(
        &self,
        margin_call_fee_ratio: Option<u16>,
    ) -> Result<Price, Exception> {
        self.as_price_feed()
            .margin_call_order_price(margin_call_fee_ratio)
    }

    /// `margin_call_order_ratio(mcfr)`.
    pub fn margin_call_order_ratio(
        &self,
        margin_call_fee_ratio: Option<u16>,
    ) -> protocol::asset::asset::Ratio {
        self.as_price_feed()
            .margin_call_order_ratio(margin_call_fee_ratio)
    }

    /// `margin_call_pays_ratio(mcfr)`.
    pub fn margin_call_pays_ratio(
        &self,
        margin_call_fee_ratio: Option<u16>,
    ) -> protocol::asset::asset::Ratio {
        self.as_price_feed()
            .margin_call_pays_ratio(margin_call_fee_ratio)
    }
}

crate::chain_object! {
    /// `asset_dynamic_data_object`: supply and fees that change often.
    pub struct AssetDynamicDataObject: AssetDynamicDataKind {
        current_supply: ShareType,
        confidential_supply: ShareType,
        accumulated_fees: ShareType,
        accumulated_collateral_fees: ShareType,
        fee_pool: ShareType,
    }
}

crate::chain_object! {
    /// `asset_object`: the parameters of an asset.
    pub struct AssetObject: AssetKind {
        symbol: String,
        precision: u8 = 0,
        issuer: AccountId,
        options: AssetOptions,
        dynamic_asset_data_id: AssetDynamicDataId,
        bitasset_data_id: Option<AssetBitassetDataId>,
        buyback_account: Option<AccountId>,
        for_liquidity_pool: Option<LiquidityPoolId>,
        creation_block_num: u32 = 0,
        creation_time: TimePointSec,
    }
}

impl AssetObject {
    /// `is_valid_symbol(symbol)`: the static check, from the protocol crate.
    pub fn is_valid_symbol(symbol: &str) -> bool {
        protocol::asset::asset_ops::is_valid_symbol(symbol)
    }

    /// `is_market_issued()`.
    pub fn is_market_issued(&self) -> bool {
        self.bitasset_data_id.is_some()
    }

    /// `is_liquidity_pool_share_asset()`.
    pub fn is_liquidity_pool_share_asset(&self) -> bool {
        self.for_liquidity_pool.is_some()
    }

    /// `can_force_settle()`.
    pub fn can_force_settle(&self) -> bool {
        self.options.flags & IssuerPermissions::DISABLE_FORCE_SETTLE == 0
    }

    /// `can_global_settle()`.
    pub fn can_global_settle(&self) -> bool {
        self.options.issuer_permissions & IssuerPermissions::GLOBAL_SETTLE != 0
    }

    /// `charges_market_fees()`.
    pub fn charges_market_fees(&self) -> bool {
        self.options.flags & IssuerPermissions::CHARGE_MARKET_FEE != 0
    }

    /// `is_transfer_restricted()`.
    pub fn is_transfer_restricted(&self) -> bool {
        self.options.flags & IssuerPermissions::TRANSFER_RESTRICTED != 0
    }

    /// `can_override()`.
    pub fn can_override(&self) -> bool {
        self.options.flags & IssuerPermissions::OVERRIDE_AUTHORITY != 0
    }

    /// `allow_confidential()`.
    pub fn allow_confidential(&self) -> bool {
        self.options.flags & IssuerPermissions::DISABLE_CONFIDENTIAL == 0
    }

    /// `can_update_max_supply()`.
    pub fn can_update_max_supply(&self) -> bool {
        self.options.flags & IssuerPermissions::LOCK_MAX_SUPPLY == 0
    }

    /// `can_create_new_supply()`.
    pub fn can_create_new_supply(&self) -> bool {
        self.options.flags & IssuerPermissions::DISABLE_NEW_SUPPLY == 0
    }

    /// `can_owner_update_mcr()`.
    pub fn can_owner_update_mcr(&self) -> bool {
        self.options.issuer_permissions & IssuerPermissions::DISABLE_MCR_UPDATE == 0
    }

    /// `can_owner_update_icr()`.
    pub fn can_owner_update_icr(&self) -> bool {
        self.options.issuer_permissions & IssuerPermissions::DISABLE_ICR_UPDATE == 0
    }

    /// `can_owner_update_mssr()`.
    pub fn can_owner_update_mssr(&self) -> bool {
        self.options.issuer_permissions & IssuerPermissions::DISABLE_MSSR_UPDATE == 0
    }

    /// `can_owner_update_bsrm()`.
    pub fn can_owner_update_bsrm(&self) -> bool {
        self.options.issuer_permissions & IssuerPermissions::DISABLE_BSRM_UPDATE == 0
    }

    /// `can_bid_collateral()`.
    pub fn can_bid_collateral(&self) -> bool {
        self.options.flags & IssuerPermissions::DISABLE_COLLATERAL_BIDDING == 0
    }

    /// `amount(a)`: an asset of this type.
    pub fn amount(&self, a: ShareType) -> Asset {
        Asset::new(a, self.get_id())
    }

    /// `amount_from_string(s)`: parse `"123.45"` with this asset's precision.
    ///
    /// Returns the C++ exception message (the offending string) on a bad
    /// input, an overflow, or a value above the maximum share supply.
    pub fn amount_from_string(&self, amount_string: &str) -> Result<Asset, String> {
        let mut negative_found = false;
        let mut decimal_found = false;
        for c in amount_string.chars() {
            if c.is_ascii_digit() {
                continue;
            }
            if c == '-' && !negative_found {
                negative_found = true;
                continue;
            }
            if c == '.' && !decimal_found {
                decimal_found = true;
                continue;
            }
            return Err(amount_string.to_string());
        }

        let scaled_precision = Asset::scaled_precision(self.precision)
            .map_err(|_| amount_string.to_string())?
            .get();

        let decimal_pos = amount_string
            .find('.')
            .unwrap_or(amount_string.len());
        let start = usize::from(negative_found);
        // C++ `substr(start, decimal_pos)`: a count, not an end index.
        let count = decimal_pos.min(amount_string.len().saturating_sub(start));
        let lhs = &amount_string[start..start + count];

        let mut satoshis: i64 = 0;
        if !lhs.is_empty() {
            let parsed = stoll_prefix(lhs).ok_or_else(|| amount_string.to_string())?;
            satoshis = parsed
                .checked_mul(scaled_precision)
                .ok_or_else(|| amount_string.to_string())?;
        }

        if decimal_found {
            let max_rhs_size = scaled_precision.to_string()[1..].len();
            let mut rhs = amount_string[decimal_pos + 1..].to_string();
            if rhs.len() > max_rhs_size {
                return Err(amount_string.to_string());
            }
            while rhs.len() < max_rhs_size {
                rhs.push('0');
            }
            if !rhs.is_empty() {
                let parsed = stoll_prefix(&rhs).ok_or_else(|| amount_string.to_string())?;
                satoshis = satoshis
                    .checked_add(parsed)
                    .ok_or_else(|| amount_string.to_string())?;
            }
        }

        if satoshis > MAX_SHARE_SUPPLY {
            return Err(amount_string.to_string());
        }
        if negative_found {
            satoshis = satoshis
                .checked_neg()
                .ok_or_else(|| amount_string.to_string())?;
        }
        Ok(self.amount(satoshis))
    }

    /// `amount_to_string(amount)`.
    pub fn amount_to_string(&self, amount: ShareType) -> String {
        let scaled_precision = Asset::scaled_precision(self.precision)
            .expect("a reflected asset precision is below 19")
            .get();
        let mut result = (amount / scaled_precision).to_string();
        let decimals = (amount % scaled_precision).abs();
        if decimals != 0 {
            if amount < 0 && result == "0" {
                result = "-0".to_string();
            }
            let text = (scaled_precision + decimals).to_string();
            result.push('.');
            result.push_str(&text[1..]);
        }
        result
    }

    /// `amount_to_string(asset)`: asserts the asset id.
    pub fn amount_to_string_of(&self, amount: &Asset) -> Result<String, String> {
        if amount.asset_id != self.get_id() {
            return Err("asset ids do not match".to_string());
        }
        Ok(self.amount_to_string(amount.amount.get()))
    }

    /// `amount_to_pretty_string(amount)`.
    pub fn amount_to_pretty_string(&self, amount: ShareType) -> String {
        format!("{} {}", self.amount_to_string(amount), self.symbol)
    }

    /// `amount_to_pretty_string(asset)`.
    pub fn amount_to_pretty_string_of(&self, amount: &Asset) -> Result<String, String> {
        if amount.asset_id != self.get_id() {
            return Err("asset ids do not match".to_string());
        }
        Ok(self.amount_to_pretty_string(amount.amount.get()))
    }

    /// `validate()`: a user-issued asset has no force-settlement or global
    /// settlement bits.
    pub fn validate(&self) -> Result<(), String> {
        if !self.is_market_issued() {
            let flags = self.options.flags;
            let permissions = self.options.issuer_permissions;
            let forbidden = IssuerPermissions::DISABLE_FORCE_SETTLE
                | IssuerPermissions::GLOBAL_SETTLE;
            if flags & forbidden != 0 {
                return Err("a user-issued asset can not have force-settle or global-settle flags".to_string());
            }
            if permissions & forbidden != 0 {
                return Err("a user-issued asset can not have force-settle or global-settle permissions".to_string());
            }
        }
        Ok(())
    }

    /// `bitasset_data(db)`.
    pub fn bitasset_data<'a, D: DatabaseView>(
        &self,
        db: &'a D,
    ) -> Option<&'a AssetBitassetDataObject> {
        let id = self.bitasset_data_id?;
        db.find_object(id.to_object_id())?
            .as_any()
            .downcast_ref::<AssetBitassetDataObject>()
    }

    /// `dynamic_data(db)`.
    pub fn dynamic_data<'a, D: DatabaseView>(
        &self,
        db: &'a D,
    ) -> Option<&'a AssetDynamicDataObject> {
        db.find_object(self.dynamic_asset_data_id.to_object_id())?
            .as_any()
            .downcast_ref::<AssetDynamicDataObject>()
    }

    /// `reserved(db)`: max supply minus current supply.
    pub fn reserved<D: DatabaseView>(&self, db: &D) -> Option<ShareType> {
        self.dynamic_data(db)
            .map(|dynamic| self.options.max_supply.get() - dynamic.current_supply)
    }

    /// `can_accumulate_fee(db, fee)`.
    pub fn can_accumulate_fee<D: DatabaseView>(&self, db: &D, fee: &Asset) -> bool {
        fee.asset_id == self.get_id()
            || (self.is_market_issued()
                && self
                    .bitasset_data(db)
                    .map(|data| fee.asset_id == data.options.short_backing_asset)
                    .unwrap_or(false))
    }

    /// `accumulate_fee(db, fee)`: the database half is deferred; this returns
    /// which dynamic-data field the fee belongs in.
    pub fn fee_bucket<D: DatabaseView>(&self, db: &D, fee: &Asset) -> Option<FeeBucket> {
        if fee.amount.get() == 0 {
            return None;
        }
        if fee.asset_id == self.get_id() {
            return Some(FeeBucket::AccumulatedFees);
        }
        if self.is_market_issued()
            && self
                .bitasset_data(db)
                .map(|data| fee.asset_id == data.options.short_backing_asset)
                .unwrap_or(false)
        {
            return Some(FeeBucket::AccumulatedCollateralFees);
        }
        None
    }
}

/// Which `asset_dynamic_data_object` counter a fee goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeBucket {
    /// Fees in the asset itself.
    AccumulatedFees,
    /// Collateral-denominated fees of a bitasset.
    AccumulatedCollateralFees,
}

/// `std::stoll`: an optional sign and a decimal prefix, `None` on overflow or
/// when no digit follows.
fn stoll_prefix(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let start = i;
    let mut value: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let digit = (bytes[i] - b'0') as i64;
        value = value.checked_mul(10)?;
        value = if negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
        i += 1;
    }
    if i == start {
        return None;
    }
    Some(value)
}

crate::chain_object! {
    /// `asset_bitasset_data_object`: the market-issued asset state.
    pub struct AssetBitassetDataObject: AssetBitassetDataKind {
        asset_id: AssetId,
        feeds: FlatMap<AccountId, (TimePointSec, PriceFeedWithIcr)>,
        median_feed: PriceFeedWithIcr,
        current_feed: PriceFeedWithIcr,
        current_feed_publication_time: TimePointSec,
        current_maintenance_collateralization: Price,
        current_initial_collateralization: Price,
        options: BitassetOptions,
        force_settled_volume: ShareType,
        is_prediction_market: bool = false,
        settlement_price: Price,
        settlement_fund: ShareType,
        individual_settlement_debt: ShareType,
        individual_settlement_fund: ShareType,
        asset_cer_updated: bool = false,
        feed_cer_updated: bool = false,
    }
}

impl AssetBitassetDataObject {
    /// `is_current_feed_price_capped()`.
    pub fn is_current_feed_price_capped(&self) -> bool {
        self.median_feed.settlement_price != self.current_feed.settlement_price
    }

    /// `max_force_settlement_volume(current_supply)`.
    pub fn max_force_settlement_volume(&self, current_supply: ShareType) -> ShareType {
        if self.options.maximum_force_settlement_volume == 0 {
            return 0;
        }
        if u32::from(self.options.maximum_force_settlement_volume) == HUNDRED_PERCENT as u32 {
            return current_supply + self.force_settled_volume;
        }
        let mut volume = current_supply as u128;
        volume = volume.wrapping_add(self.force_settled_volume as u128);
        volume = volume.wrapping_mul(self.options.maximum_force_settlement_volume as u128);
        volume /= HUNDRED_PERCENT as u128;
        volume as i64
    }

    /// `is_globally_settled()`.
    pub fn is_globally_settled(&self) -> bool {
        !self.settlement_price.is_null()
    }

    /// `is_individually_settled_to_fund()`.
    pub fn is_individually_settled_to_fund(&self) -> bool {
        self.individual_settlement_debt != 0
            && protocol::asset::asset_ops::BlackSwanResponseType::IndividualSettlementToFund.as_u8()
                == self.get_black_swan_response_method()
    }

    /// `get_individual_settlement_price()`.
    pub fn get_individual_settlement_price(&self) -> Result<Price, Exception> {
        asset_div(
            &Asset::new(self.individual_settlement_debt, self.asset_id),
            &Asset::new(
                self.individual_settlement_fund,
                self.options.short_backing_asset,
            ),
        )
    }

    /// `get_black_swan_response_method()`.
    pub fn get_black_swan_response_method(&self) -> u8 {
        self.options.get_black_swan_response_method()
    }

    /// `get_margin_call_order_price()`.
    pub fn get_margin_call_order_price(&self) -> Result<Price, Exception> {
        self.current_feed
            .margin_call_order_price(self.options.extensions.value.margin_call_fee_ratio)
    }

    /// `get_margin_call_order_ratio()`.
    pub fn get_margin_call_order_ratio(&self) -> protocol::asset::asset::Ratio {
        self.current_feed
            .margin_call_order_ratio(self.options.extensions.value.margin_call_fee_ratio)
    }

    /// `get_margin_call_pays_ratio()`.
    pub fn get_margin_call_pays_ratio(&self) -> protocol::asset::asset::Ratio {
        self.current_feed
            .margin_call_pays_ratio(self.options.extensions.value.margin_call_fee_ratio)
    }

    /// `need_to_update_cer()`.
    pub fn need_to_update_cer(&self) -> bool {
        (self.feed_cer_updated || self.asset_cer_updated)
            && !self.current_feed.core_exchange_rate.is_null()
    }

    /// `feed_expiration_time()`.
    pub fn feed_expiration_time(&self) -> TimePointSec {
        let current_feed_seconds = self.current_feed_publication_time.sec_since_epoch();
        if u32::MAX - current_feed_seconds <= self.options.feed_lifetime_sec {
            crate::vesting::time_max()
        } else {
            crate::vesting::add_seconds(
                self.current_feed_publication_time,
                self.options.feed_lifetime_sec,
            )
        }
    }

    /// The old, buggy expiry check before the No. 615 hard fork.
    pub fn feed_is_expired_before_hf_615(&self, current_time: TimePointSec) -> bool {
        self.feed_expiration_time() >= current_time
    }

    /// `feed_is_expired(current_time)`.
    pub fn feed_is_expired(&self, current_time: TimePointSec) -> bool {
        self.feed_expiration_time() <= current_time
    }

    /// `update_median_feeds(current_time, next_maintenance_time)`.
    ///
    /// The C++ decides whether the core-1270 hard fork is active from
    /// `next_maintenance_time`; the database wave knows the hardfork time, so
    /// it passes the decision in.
    pub fn update_median_feeds(
        &mut self,
        current_time: TimePointSec,
        after_core_hardfork_1270: bool,
    ) -> Result<(), Exception> {
        self.current_feed_publication_time = current_time;
        let mut effective_feeds: Vec<PriceFeedWithIcr> = Vec::new();
        let mut oldest = current_time;
        for (_account, (time, feed)) in self.feeds.iter() {
            if crate::vesting::seconds_between(current_time, *time)
                < self.options.feed_lifetime_sec as i64
                && *time != TimePointSec::default()
            {
                effective_feeds.push(feed.clone());
                if *time < oldest {
                    oldest = *time;
                }
            }
        }
        self.current_feed_publication_time = oldest;

        if effective_feeds.len() < self.options.minimum_feeds as usize {
            self.feed_cer_updated = false;
            self.current_feed_publication_time = current_time;
            self.median_feed = PriceFeedWithIcr::default();
            if after_core_hardfork_1270 {
                self.refresh_cache()?;
            }
            return Ok(());
        }

        if effective_feeds.len() == 1 {
            if self.median_feed.core_exchange_rate
                != effective_feeds[0].core_exchange_rate
            {
                self.feed_cer_updated = true;
            }
            self.median_feed = effective_feeds[0].clone();
            if after_core_hardfork_1270 {
                let extensions = self.options.extensions.value.clone();
                if let Some(value) = extensions.maintenance_collateral_ratio {
                    self.median_feed.maintenance_collateral_ratio = value;
                }
                if let Some(value) = extensions.maximum_short_squeeze_ratio {
                    self.median_feed.maximum_short_squeeze_ratio = value;
                }
                if let Some(value) = extensions.initial_collateral_ratio {
                    self.median_feed.initial_collateral_ratio = value;
                }
                self.refresh_cache()?;
            }
            return Ok(());
        }

        let mut tmp_median_feed = PriceFeedWithIcr::default();
        tmp_median_feed.settlement_price =
            median_of(&effective_feeds, |feed| feed.settlement_price);
        tmp_median_feed.core_exchange_rate =
            median_of(&effective_feeds, |feed| feed.core_exchange_rate);
        let extensions = self.options.extensions.value.clone();
        tmp_median_feed.maintenance_collateral_ratio =
            match extensions.maintenance_collateral_ratio {
                Some(value) => value,
                None => median_of(&effective_feeds, |feed| feed.maintenance_collateral_ratio),
            };
        tmp_median_feed.maximum_short_squeeze_ratio =
            match extensions.maximum_short_squeeze_ratio {
                Some(value) => value,
                None => median_of(&effective_feeds, |feed| feed.maximum_short_squeeze_ratio),
            };
        tmp_median_feed.initial_collateral_ratio =
            match extensions.initial_collateral_ratio {
                Some(value) => value,
                None => median_of(&effective_feeds, |feed| feed.initial_collateral_ratio),
            };

        if self.median_feed.core_exchange_rate != tmp_median_feed.core_exchange_rate {
            self.feed_cer_updated = true;
        }
        self.median_feed = tmp_median_feed;
        if after_core_hardfork_1270 {
            self.refresh_cache()?;
        }
        Ok(())
    }

    /// `refresh_cache()`: derive the collateralization prices from the median
    /// feed.
    fn refresh_cache(&mut self) -> Result<(), Exception> {
        self.current_maintenance_collateralization =
            self.median_feed.maintenance_collateralization()?;
        if self.median_feed.initial_collateral_ratio
            > self.median_feed.maintenance_collateral_ratio
        {
            self.current_initial_collateralization =
                self.median_feed.get_initial_collateralization()?;
        } else {
            self.current_initial_collateralization =
                self.current_maintenance_collateralization;
        }
        Ok(())
    }
}

/// The median of one field, like `std::nth_element(begin, begin + n/2, end)`
/// followed by reading that element.
fn median_of<T, F>(feeds: &[PriceFeedWithIcr], field: F) -> T
where
    T: Clone + PartialOrd,
    F: Fn(&PriceFeedWithIcr) -> T,
{
    let mut values: Vec<T> = feeds.iter().map(&field).collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    values[values.len() / 2].clone()
}

/// `bitasset_backing_asst_extractor`.
pub struct BitassetBackingAssetExtractor;

impl BitassetBackingAssetExtractor {
    pub fn extract(object: &AssetBitassetDataObject) -> AssetId {
        object.options.short_backing_asset
    }
}

crate::index_spec!(ByAssetSymbol for AssetObject: String, OrderedUnique, "by_symbol", |o| o.symbol.clone());
crate::index_spec!(ByAssetType for AssetObject: (bool, ObjectIdType), OrderedUnique, "by_type", |o| (o.is_market_issued(), o.base.id));
crate::index_spec!(ByAssetIssuer for AssetObject: (AccountId, ObjectIdType), OrderedUnique, "by_issuer", |o| (o.issuer, o.base.id));

crate::prelude::multi_index! {
    /// `asset_object_multi_index_type`.
    pub struct AssetIndices for AssetObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_symbol: ordered_unique<String> = ByAssetSymbol,
        by_type: ordered_unique<(bool, ObjectIdType)> = ByAssetType,
        by_issuer: ordered_unique<(AccountId, ObjectIdType)> = ByAssetIssuer,
    }
}

/// `asset_index`.
db_core::concrete_generic_index!(AssetIndex, AssetObject, AssetIndices);

crate::index_spec!(ByShortBackingAsset for AssetBitassetDataObject: AssetId, OrderedNonUnique, "by_short_backing_asset", |o| o.options.short_backing_asset);
crate::index_spec!(ByFeedExpiration for AssetBitassetDataObject: (TimePointSec, AssetId), OrderedUnique, "by_feed_expiration", |o| (o.feed_expiration_time(), o.asset_id));
crate::index_spec!(ByCerUpdate for AssetBitassetDataObject: bool, OrderedNonUnique, "by_cer_update", |o| o.need_to_update_cer());

crate::prelude::multi_index! {
    /// `bitasset_data_multi_index_type`.
    pub struct AssetBitassetDataIndices for AssetBitassetDataObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_short_backing_asset: ordered_non_unique<AssetId> = ByShortBackingAsset,
        by_feed_expiration: ordered_unique<(TimePointSec, AssetId)> = ByFeedExpiration,
        by_cer_update: ordered_non_unique<bool> = ByCerUpdate,
    }
}

/// `asset_bitasset_data_index`.
db_core::concrete_generic_index!(AssetBitassetDataIndex, AssetBitassetDataObject, AssetBitassetDataIndices);

crate::prelude::multi_index! {
    /// The `by_id` index of dynamic asset data.
    pub struct AssetDynamicDataIndices for AssetDynamicDataObject {
        by_id: ordered_unique<ObjectIdType> = ById,
    }
}

/// The dynamic-asset-data index.
db_core::concrete_generic_index!(AssetDynamicDataIndex, AssetDynamicDataObject, AssetDynamicDataIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn asset_defaults() {
        let asset = AssetObject::default();
        assert_eq!(asset.base.id.to_string(), "1.3.0");
        assert_eq!(asset.precision, 0);
        assert!(!asset.is_market_issued());
        assert!(!asset.is_liquidity_pool_share_asset());
        assert_eq!(
            AssetDynamicDataObject::default().base.id.to_string(),
            "2.3.0"
        );
        assert_eq!(
            AssetBitassetDataObject::default().base.id.to_string(),
            "2.4.0"
        );
    }

    #[test]
    fn asset_string_amounts() {
        let mut asset = AssetObject::default();
        asset.precision = 2;
        assert_eq!(asset.amount_to_string(12345), "123.45");
        assert_eq!(asset.amount_to_string(-12345), "-123.45");
        assert_eq!(asset.amount_to_string(12_000), "120");
        assert_eq!(asset.amount_to_string(-5), "-0.05");

        let parsed = asset.amount_from_string("123.45").unwrap();
        assert_eq!(parsed.amount.get(), 12345);
        assert_eq!(parsed.asset_id, asset.get_id());
        assert_eq!(asset.amount_from_string("-123.45").unwrap().amount.get(), -12345);
        assert_eq!(asset.amount_from_string("123").unwrap().amount.get(), 12300);
        assert_eq!(asset.amount_from_string("123.").unwrap().amount.get(), 12300);
        assert!(asset.amount_from_string("1.2.3").is_err());
        assert!(asset.amount_from_string("abc").is_err());
        assert!(asset.amount_from_string("1.234").is_err(), "too many decimals");
    }

    #[test]
    fn asset_indices() {
        let mut indices = AssetIndices::new();
        let mut asset = AssetObject::default();
        asset.symbol = "USD".to_string();
        asset.issuer = AccountId::new(1).unwrap();
        let id = indices.insert_object(asset.clone()).unwrap();
        assert_eq!(indices.by_symbol.find(&"USD".to_string()), Some(&id));
        assert_eq!(
            indices.by_type.find(&(false, id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_issuer.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );

        assert!(matches!(
            indices.insert_object(asset),
            Err(IndexError::DuplicateObject(_))
        ));
    }

    #[test]
    fn bitasset_indices() {
        let mut indices = AssetBitassetDataIndices::new();
        let mut data = AssetBitassetDataObject::default();
        data.asset_id = AssetId::new(2).unwrap();
        data.options.short_backing_asset = AssetId::new(1).unwrap();
        data.options.feed_lifetime_sec = 100;
        data.current_feed_publication_time = TimePointSec::new(10);
        let id = indices.insert_object(data.clone()).unwrap();
        assert_eq!(
            indices.by_short_backing_asset.find(&AssetId::new(1).unwrap()).map(|ids| ids[0]),
            Some(id)
        );
        assert_eq!(
            indices
                .by_feed_expiration
                .find(&(TimePointSec::new(110), AssetId::new(2).unwrap()))
                .copied(),
            Some(id)
        );

        // by_cer_update is non-unique: both objects have a false key.
        assert_eq!(indices.by_cer_update.find(&false).unwrap().len(), 1);
        let mut other = data.clone();
        other.base.id = ObjectIdType::new(2, 4, 2).unwrap();
        other.asset_id = AssetId::new(3).unwrap();
        other.current_feed_publication_time = TimePointSec::new(11);
        indices.insert_object(other).unwrap();
        assert_eq!(indices.by_cer_update.find(&false).unwrap().len(), 2);

        let mut duplicate = data;
        duplicate.base.id = ObjectIdType::new(2, 4, 1).unwrap();
        assert!(indices.insert_object(duplicate).is_err());
    }

    #[test]
    fn bitasset_round_trips() {
        let mut data = AssetBitassetDataObject::default();
        data.base.id = ObjectIdType::new(2, 4, 3).unwrap();
        data.asset_id = AssetId::new(2).unwrap();
        data.feeds.insert(
            AccountId::new(1).unwrap(),
            (TimePointSec::new(5), PriceFeedWithIcr::default()),
        );
        data.settlement_price = Price::new(Asset::new(2, AssetId::new(2).unwrap()), Asset::new(1, AssetId::new(1).unwrap()));
        let bytes = pack(&data).unwrap();
        assert_eq!(unpack::<AssetBitassetDataObject>(&bytes).unwrap(), data);
        let variant = data.to_variant(30).unwrap();
        assert_eq!(
            <AssetBitassetDataObject as FromVariant>::from_variant(&variant, 30).unwrap(),
            data
        );
    }

    #[test]
    fn price_feed_with_icr_defaults_and_median() {
        let feed = PriceFeedWithIcr::default();
        assert_eq!(feed.initial_collateral_ratio, feed.maintenance_collateral_ratio);
        assert_eq!(feed.initial_collateral_ratio, 1750);

        let base = PriceFeed {
            maintenance_collateral_ratio: 2000,
            ..PriceFeed::default()
        };
        let with_icr = PriceFeedWithIcr::from_price_feed(&base, Some(3000));
        assert_eq!(with_icr.initial_collateral_ratio, 3000);
        assert_eq!(with_icr.maintenance_collateral_ratio, 2000);
        let with_default = PriceFeedWithIcr::from_price_feed(&base, None);
        assert_eq!(with_default.initial_collateral_ratio, 2000);

        let bytes = pack(&with_icr).unwrap();
        assert_eq!(unpack::<PriceFeedWithIcr>(&bytes).unwrap(), with_icr);
    }

    #[test]
    fn update_median_feeds_takes_the_median_per_field() {
        let mut data = AssetBitassetDataObject::default();
        data.options.minimum_feeds = 1;
        data.options.feed_lifetime_sec = 1000;
        let now = TimePointSec::new(100);
        for (account, mcr) in [(1u64, 1000u16), (2, 2000), (3, 3000)] {
            let feed = PriceFeedWithIcr {
                maintenance_collateral_ratio: mcr,
                ..PriceFeedWithIcr::default()
            };
            data.feeds
                .insert(AccountId::new(account).unwrap(), (now, feed));
        }
        data.update_median_feeds(now, false).unwrap();
        assert_eq!(data.median_feed.maintenance_collateral_ratio, 2000);
        assert_eq!(
            data.current_feed_publication_time,
            TimePointSec::new(100)
        );

        // With fewer than minimum_feeds the median is null.
        data.options.minimum_feeds = 4;
        data.update_median_feeds(now, false).unwrap();
        assert_eq!(data.median_feed, PriceFeedWithIcr::default());
    }

    #[test]
    fn max_force_settlement_volume_uses_the_percentage() {
        let mut data = AssetBitassetDataObject::default();
        // The default maximum is 20%.
        assert_eq!(data.options.maximum_force_settlement_volume, 2000);
        assert_eq!(data.max_force_settlement_volume(100), 20);
        data.options.maximum_force_settlement_volume = 2000; // 20%
        data.force_settled_volume = 100;
        assert_eq!(data.max_force_settlement_volume(1_000), 220);
        data.options.maximum_force_settlement_volume = 10_000;
        assert_eq!(data.max_force_settlement_volume(1_000), 1_100);
    }
    #[test]
    fn a_feed_icr_refreshes_the_initial_collateralization() {
        let mut data = AssetBitassetDataObject::default();
        data.options.minimum_feeds = 1;
        data.options.feed_lifetime_sec = 3600;
        let mut feed = PriceFeedWithIcr::default();
        feed.settlement_price = Price::new(
            Asset::new(1, protocol::types::ids::AssetId::new(1).unwrap()),
            Asset::new(1, protocol::types::ids::AssetId::default()),
        );
        feed.maintenance_collateral_ratio = 1750;
        feed.initial_collateral_ratio = 1850;
        data.feeds.set(
            protocol::types::ids::AccountId::default(),
            (crate::helpers::TimePointSec::new(100), feed),
        );
        data.update_median_feeds(crate::helpers::TimePointSec::new(100), true)
            .unwrap();
        assert_eq!(data.median_feed.initial_collateral_ratio, 1850);
        assert_eq!(
            data.current_initial_collateralization,
            data.median_feed.get_initial_collateralization().unwrap()
        );
        assert!(
            data.current_initial_collateralization
                > data.current_maintenance_collateralization
        );
    }

    #[test]
    fn the_icr_boundary_prices() {
        // The position of the _when_icr_is_fed case after the 67,000 cover.
        let collateral = Asset::new(333001, protocol::types::ids::AssetId::default());
        let debt = Asset::new(100000, protocol::types::ids::AssetId::new(1).unwrap());
        let call = asset_div(&collateral, &debt).unwrap();
        let mut feed = PriceFeedWithIcr::default();
        feed.settlement_price = Price::new(
            Asset::new(1, protocol::types::ids::AssetId::new(1).unwrap()),
            Asset::new(1, protocol::types::ids::AssetId::default()),
        );
        feed.initial_collateral_ratio = 1850;
        let icr = feed.get_initial_collateralization().unwrap();
        // Print both values; the assertion records which side they are on.
        assert!(
            call > icr,
            "call {call:?} should be above icr {icr:?} for 3.33001 vs 1.85"
        );
    }

}

db_core::concrete_simple_index!(AssetDynamicDataSimpleIndex, AssetDynamicDataObject);
