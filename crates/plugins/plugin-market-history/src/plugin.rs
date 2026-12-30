//! The `market_history` plugin.
//!
//! Port of `market_history_plugin`, `detail::market_history_plugin_impl`,
//! `operation_process_fill_order` and `get_liquidity_pool_id_visitor` from
//! `libraries/plugins/market_history/market_history_plugin.cpp`.
//!
//! `plugin_initialize` registers the bucket, order-history, ticker, LP-history
//! and LP-ticker indices and reads the configuration. After every block,
//! `update_market_histories` scans the applied operations: each `fill_order`
//! adds an `order_history_object`, updates the market ticker and the time
//! buckets, and trims old data; liquidity-pool operations update the LP history
//! and LP ticker. Finally the 24h rolling ticker windows are rolled forward.
//!
//! # Configuration
//!
//! | Option | Default | Meaning |
//! |---|---|---|
//! | `bucket-size` | `[60,300,900,3600,14400,86400,604800]` | Bucket widths in seconds |
//! | `history-per-size` | 1500 | Buckets kept per width |
//! | `max-order-his-records-per-market` | 1000 | History records per market |
//! | `max-order-his-seconds-per-market` | 259200 | History age per market |
//!
//! # Deliberate differences
//!
//! - `applied_block` has no signal in `chain-core`, so the embedder calls
//!   [`MarketHistoryPlugin::on_applied_block`].
//! - `fc::uint128_t` is [`chain_core::helpers::Uint128`], and `share_type`
//!   fields are plain `i64` as in the other ported objects; the C++ overflow
//!   clamp is kept with checked arithmetic.
//! - `boost::multi_index` indices are `multi_index!` fields; `std::greater`
//!   components are `std::cmp::Reverse`.
//! - `FC_CAPTURE_AND_LOG` (log and continue) becomes ignoring the per-operation
//!   error in the block driver, with the lower-level functions still returning
//!   [`MarketHistoryError`].
//! - The C++ indexes result vectors without bounds checks (`front()`,
//!   `back()`, `at(1)`); the port reads them defensively as 0 when absent.

use std::collections::BTreeSet;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{
    get_program_option, AbstractPlugin, ApplicationHandle, Plugin, PluginError,
};
use chain_core::database::Database;
use chain_core::helpers::{ShareType, TimePointSec, Uint128};
use chain_core::history::OperationHistoryObject;
use fc_base::variant::FromVariant;
use protocol::asset::asset::{asset_div, Asset, Price};
use protocol::asset::market::FillOrderOperation;
use protocol::core::base::OperationResult;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::types::ids::LiquidityPoolId;
use protocol::types::object_id::ObjectIdType;
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::error::MarketHistoryError;
use crate::lp_objects::{
    LiquidityPoolHistoryIndex, LiquidityPoolHistoryObject, LiquidityPoolTickerId,
    LiquidityPoolTickerIndex, LiquidityPoolTickerObject, LpTickerMetaObject,
    LpTickerMetaSimpleIndex,
};
use crate::market_objects::{
    BucketIndex, BucketKey, BucketObject, HistoryIndex, HistoryKey, MarketTickerIndex,
    MarketTickerMetaObject, MarketTickerMetaSimpleIndex, MarketTickerObject, OrderHistoryObject,
};

/// The default `bucket-size`: 1m, 5m, 15m, 1h, 4h, 1d, 1w.
pub const DEFAULT_BUCKET_SIZE: &str = "[60,300,900,3600,14400,86400,604800]";

/// The plugin's state, the C++ `detail::market_history_plugin_impl`.
pub struct MarketHistoryPlugin {
    base: Plugin,
    /// `flat_set<uint32_t> _tracked_buckets`.
    tracked_buckets: BTreeSet<u32>,
    /// `uint32_t _maximum_history_per_bucket_size = 1000`.
    maximum_history_per_bucket_size: u32,
    /// `uint32_t _max_order_his_records_per_market = 1000`.
    max_order_his_records_per_market: u32,
    /// `uint32_t _max_order_his_seconds_per_market = 259200`.
    max_order_his_seconds_per_market: u32,
}

impl MarketHistoryPlugin {
    /// `market_history_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        MarketHistoryPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            tracked_buckets: BTreeSet::new(),
            maximum_history_per_bucket_size: 1000,
            max_order_his_records_per_market: 1000,
            max_order_his_seconds_per_market: 259_200,
        }
    }

    /// The wrapped `graphene::app::plugin` base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// `tracked_buckets()`.
    pub fn tracked_buckets(&self) -> &BTreeSet<u32> {
        &self.tracked_buckets
    }

    /// `max_history()`.
    pub fn max_history(&self) -> u32 {
        self.maximum_history_per_bucket_size
    }

    /// `max_order_his_records_per_market()`.
    pub fn max_order_his_records_per_market(&self) -> u32 {
        self.max_order_his_records_per_market
    }

    /// `max_order_his_seconds_per_market()`.
    pub fn max_order_his_seconds_per_market(&self) -> u32 {
        self.max_order_his_seconds_per_market
    }

    /// The `plugin_initialize` option handling.
    fn init_program_options(&mut self, options: &OptionsMap) -> Result<(), MarketHistoryError> {
        if options.count("bucket-size") > 0 {
            let text = options.value("bucket-size").unwrap_or(DEFAULT_BUCKET_SIZE);
            let variant = fc_io::json::from_string(text)?;
            let values = Vec::<u32>::from_variant(&variant, 2)?;
            self.tracked_buckets = values.into_iter().filter(|bucket| *bucket != 0).collect();
        }
        get_program_option(
            options,
            "history-per-size",
            &mut self.maximum_history_per_bucket_size,
        )?;
        get_program_option(
            options,
            "max-order-his-records-per-market",
            &mut self.max_order_his_records_per_market,
        )?;
        get_program_option(
            options,
            "max-order-his-seconds-per-market",
            &mut self.max_order_his_seconds_per_market,
        )?;
        Ok(())
    }
}

/// A protocol asset amount as the objects' plain share type.
fn amount_of(asset: &Asset) -> ShareType {
    asset.amount.get()
}

/// A signed share amount as a 128-bit volume: the C++ converts the signed
/// value to `fc::uint128_t`, which wraps for negatives.
fn volume_of(amount: ShareType) -> u128 {
    amount as u128
}

/// The amount at `index`, or 0: the C++ uses `front()`/`back()`/`at(1)`
/// without a check.
fn amount_at(assets: &[Asset], index: usize) -> ShareType {
    assets.get(index).map(amount_of).unwrap_or(0)
}

impl MarketHistoryPlugin {
    /// The C++ `operation_process_fill_order::operator()(T)`: do nothing for
    /// other operation types.
    pub(crate) fn process_operation(
        &mut self,
        db: &mut Database,
        now: TimePointSec,
        op: &OperationHistoryObject,
        meta: &mut Option<ObjectIdType>,
    ) -> Result<(), MarketHistoryError> {
        match &op.op {
            Operation::FillOrder(fill) => self.process_fill_order(db, now, fill, meta),
            _ => Ok(()),
        }
    }

    /// The market key, trade price and fill price of a fill, both prices
    /// oriented with the smaller asset id as base.
    fn market_prices(
        o: &FillOrderOperation,
    ) -> Result<(BucketKey, Price, Price), MarketHistoryError> {
        let mut key = BucketKey {
            base: o.pays.asset_id,
            quote: o.receives.asset_id,
            seconds: 0,
            open: TimePointSec::default(),
        };
        let mut trade_price = asset_div(&o.pays, &o.receives)?;

        if key.base > key.quote {
            std::mem::swap(&mut key.base, &mut key.quote);
            trade_price = trade_price.invert();
        }

        let mut fill_price = o.fill_price;
        if fill_price.base.asset_id > fill_price.quote.asset_id {
            fill_price = fill_price.invert();
        }
        Ok((key, trade_price, fill_price))
    }

    /// The ticker part of `operator()(const fill_order_operation&)`.
    fn update_ticker(
        db: &mut Database,
        key: &BucketKey,
        trade_price: &Price,
        fill_price: &Price,
    ) -> Result<(), MarketHistoryError> {
        let market = (key.base, key.quote);
        let found = {
            let index = db.get_index_type::<MarketTickerIndex>()?;
            index.indices().by_market.find(&market).copied()
        };
        let latest_base = amount_of(&fill_price.base);
        let latest_quote = amount_of(&fill_price.quote);
        let base_volume = volume_of(amount_of(&trade_price.base));
        let quote_volume = volume_of(amount_of(&trade_price.quote));
        match found {
            None => {
                db.create::<MarketTickerObject, _>(|mt| {
                    mt.base_asset = key.base;
                    mt.quote_asset = key.quote;
                    mt.last_day_base = 0;
                    mt.last_day_quote = 0;
                    mt.latest_base = latest_base;
                    mt.latest_quote = latest_quote;
                    mt.base_volume = Uint128::new(base_volume);
                    mt.quote_volume = Uint128::new(quote_volume);
                })?;
            }
            Some(id) => {
                db.modify::<MarketTickerObject, _>(id, |mt| {
                    mt.latest_base = latest_base;
                    mt.latest_quote = latest_quote;
                    // The C++ ignores overflow here.
                    mt.base_volume =
                        Uint128::new(mt.base_volume.value().wrapping_add(base_volume));
                    mt.quote_volume =
                        Uint128::new(mt.quote_volume.value().wrapping_add(quote_volume));
                })?;
            }
        }
        Ok(())
    }

    /// The bucket part of `operator()(const fill_order_operation&)`.
    fn update_buckets(
        &self,
        db: &mut Database,
        key: &BucketKey,
        trade_price: &Price,
        fill_price: &Price,
        now: TimePointSec,
    ) -> Result<(), MarketHistoryError> {
        let max_history = self.max_history();
        if max_history == 0 {
            return Ok(());
        }
        let buckets: Vec<u32> = self.tracked_buckets.iter().copied().collect();
        if buckets.is_empty() {
            return Ok(());
        }

        let base_volume = amount_of(&trade_price.base);
        let quote_volume = amount_of(&trade_price.quote);
        let open_base = amount_of(&fill_price.base);
        let open_quote = amount_of(&fill_price.quote);

        for bucket in buckets {
            if bucket == 0 {
                // The option parsing removes 0; the C++ would divide by zero.
                continue;
            }
            let bucket_num = now.sec_since_epoch() / bucket;
            let cutoff = if bucket_num > max_history {
                TimePointSec::new(bucket.wrapping_mul(bucket_num - max_history))
            } else {
                TimePointSec::default()
            };

            let mut key = *key;
            key.seconds = bucket;
            key.open = TimePointSec::new(bucket_num.wrapping_mul(bucket));

            let found = {
                let index = db.get_index_type::<BucketIndex>()?;
                index.indices().by_key.find(&key).copied()
            };
            match found {
                None => {
                    // Create a new bucket.
                    db.create::<BucketObject, _>(|b| {
                        b.key = key;
                        b.base_volume = base_volume;
                        b.quote_volume = quote_volume;
                        b.open_base = open_base;
                        b.open_quote = open_quote;
                        b.close_base = open_base;
                        b.close_quote = open_quote;
                        b.high_base = b.close_base;
                        b.high_quote = b.close_quote;
                        b.low_base = b.close_base;
                        b.low_quote = b.close_quote;
                    })?;
                }
                Some(id) => {
                    // Update the existing bucket.
                    db.modify::<BucketObject, _>(id, |b| {
                        // The C++ catches the overflow and saturates.
                        b.base_volume = b.base_volume.checked_add(base_volume).unwrap_or(i64::MAX);
                        b.quote_volume =
                            b.quote_volume.checked_add(quote_volume).unwrap_or(i64::MAX);
                        b.close_base = open_base;
                        b.close_quote = open_quote;
                        if b.high() < *fill_price {
                            b.high_base = b.close_base;
                            b.high_quote = b.close_quote;
                        }
                        if b.low() > *fill_price {
                            b.low_base = b.close_base;
                            b.low_quote = b.close_quote;
                        }
                    })?;
                }
            }

            // Remove old buckets.
            key.open = TimePointSec::default();
            let ids: Vec<ObjectIdType> = {
                let index = db.get_index_type::<BucketIndex>()?;
                index
                    .indices()
                    .by_key
                    .range(key..)
                    .take_while(|(found, _)| {
                        found.base == key.base
                            && found.quote == key.quote
                            && found.seconds == bucket
                            && found.open < cutoff
                    })
                    .map(|(_, id)| *id)
                    .collect()
            };
            for id in ids {
                db.remove(id)?;
            }
        }
        Ok(())
    }

    /// `operator()(const fill_order_operation&)`.
    fn process_fill_order(
        &mut self,
        db: &mut Database,
        now: TimePointSec,
        o: &FillOrderOperation,
        meta: &mut Option<ObjectIdType>,
    ) -> Result<(), MarketHistoryError> {
        // To save new filled order data.
        let mut hkey = HistoryKey {
            base: o.pays.asset_id,
            quote: o.receives.asset_id,
            sequence: i64::MIN,
        };
        if hkey.base > hkey.quote {
            std::mem::swap(&mut hkey.base, &mut hkey.quote);
        }

        let found = {
            let index = db.get_index_type::<HistoryIndex>()?;
            index
                .indices()
                .by_key
                .range(hkey.clone()..)
                .next()
                .map(|(key, id)| (*key, *id))
        };
        hkey.sequence = match found {
            Some((key, _)) if key.base == hkey.base && key.quote == hkey.quote => {
                key.sequence.wrapping_sub(1)
            }
            _ => 0,
        };

        let new_id = db.create::<OrderHistoryObject, _>(|ho| {
            ho.key = hkey.clone();
            ho.time = now;
            ho.op = o.clone();
        })?;

        // Save a reference to the market ticker meta object.
        if meta.is_none() {
            let existing = {
                let index = db.get_index_type::<MarketTickerMetaSimpleIndex>()?;
                index.iter().next().map(|object| object.base.id)
            };
            *meta = Some(match existing {
                Some(id) => id,
                None => db.create::<MarketTickerMetaObject, _>(|mtm| {
                    mtm.rolling_min_order_his_id = new_id;
                    mtm.skip_min_order_his_id = false;
                })?,
            });
        }

        // To remove old filled order data.
        hkey.sequence = hkey
            .sequence
            .wrapping_add(i64::from(self.max_order_his_records_per_market));
        let found = {
            let index = db.get_index_type::<HistoryIndex>()?;
            index
                .indices()
                .by_key
                .range(hkey.clone()..)
                .next()
                .map(|(key, id)| (*key, *id))
        };
        if let Some((key, _)) = found {
            if key.base == hkey.base && key.quote == hkey.quote {
                let max_seconds = self.max_order_his_seconds_per_market;
                let now_seconds = now.sec_since_epoch();
                let min_time = if now_seconds > max_seconds {
                    TimePointSec::new(now_seconds - max_seconds)
                } else {
                    TimePointSec::default()
                };
                let time_lower = (hkey.base, hkey.quote, std::cmp::Reverse(min_time), i64::MIN);
                let time_found = {
                    let index = db.get_index_type::<HistoryIndex>()?;
                    index
                        .indices()
                        .by_market_time
                        .range(time_lower..)
                        .next()
                        .map(|(key, id)| (*key, *id))
                };
                if let Some((time_key, _)) = time_found {
                    if time_key.0 == hkey.base && time_key.1 == hkey.quote {
                        if key.sequence >= time_key.3 {
                            let ids: Vec<ObjectIdType> = {
                                let index = db.get_index_type::<HistoryIndex>()?;
                                index
                                    .indices()
                                    .by_key
                                    .range(
                                        HistoryKey {
                                            base: hkey.base,
                                            quote: hkey.quote,
                                            sequence: key.sequence,
                                        }..,
                                    )
                                    .take_while(|(found, _)| {
                                        found.base == hkey.base && found.quote == hkey.quote
                                    })
                                    .map(|(_, id)| *id)
                                    .collect()
                            };
                            for id in ids {
                                db.remove(id)?;
                            }
                        } else {
                            let ids: Vec<ObjectIdType> = {
                                let index = db.get_index_type::<HistoryIndex>()?;
                                index
                                    .indices()
                                    .by_market_time
                                    .range((hkey.base, hkey.quote, time_key.2, time_key.3)..)
                                    .take_while(|(found, _)| {
                                        found.0 == hkey.base && found.1 == hkey.quote
                                    })
                                    .map(|(_, id)| *id)
                                    .collect()
                            };
                            for id in ids {
                                db.remove(id)?;
                            }
                        }
                    }
                }
            }
        }

        // To update ticker data and buckets data, only update for maker orders.
        if !o.is_maker {
            return Ok(());
        }

        let (key, trade_price, fill_price) = Self::market_prices(o)?;
        Self::update_ticker(db, &key, &trade_price, &fill_price)?;
        self.update_buckets(db, &key, &trade_price, &fill_price, now)
    }

    /// The C++ `get_liquidity_pool_id_visitor`: the pool of an operation, if
    /// it has one.
    fn liquidity_pool_id_of(op: &Operation) -> Option<LiquidityPoolId> {
        match op {
            Operation::LiquidityPoolDelete(o) => Some(o.pool),
            Operation::LiquidityPoolUpdate(o) => Some(o.pool),
            Operation::LiquidityPoolDeposit(o) => Some(o.pool),
            Operation::LiquidityPoolWithdraw(o) => Some(o.pool),
            Operation::LiquidityPoolExchange(o) => Some(o.pool),
            _ => None,
        }
    }

    /// `update_liquidity_pool_histories(time, oho, lp_meta)`.
    fn update_liquidity_pool_histories(
        &mut self,
        db: &mut Database,
        time: TimePointSec,
        oho: &OperationHistoryObject,
        lp_meta: &mut Option<ObjectIdType>,
    ) -> Result<(), MarketHistoryError> {
        let mut pool: Option<LiquidityPoolId> = None;
        let mut sequence: u64 = 0;
        if matches!(oho.op, Operation::LiquidityPoolCreate(_)) {
            if let OperationResult::Generic(result) = &oho.result {
                if let Some(id) = result.new_objects.iter().next() {
                    pool = Some(LiquidityPoolId::from_object_id(*id)?);
                }
            }
            sequence = 1;
        } else {
            pool = Self::liquidity_pool_id_of(&oho.op);
        }

        let Some(pool) = pool else { return Ok(()) };

        if sequence == 0 {
            let found = {
                let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
                index
                    .indices()
                    .by_pool_seq
                    .range((pool, std::cmp::Reverse(u64::MAX))..)
                    .next()
                    .map(|(key, _)| *key)
            };
            sequence = match found {
                Some(key) if key.0 == pool => key.1.0.wrapping_add(1),
                _ => 2,
            };
        }

        // To save new data.
        let new_id = db.create::<LiquidityPoolHistoryObject, _>(|ho| {
            ho.pool = pool;
            ho.sequence = sequence;
            ho.time = time;
            ho.op_type = oho.op.which() as i64;
            ho.op = oho.clone();
        })?;

        // Save a reference to the ticker meta object.
        if lp_meta.is_none() {
            let existing = {
                let index = db.get_index_type::<LpTickerMetaSimpleIndex>()?;
                index.iter().next().map(|object| object.base.id)
            };
            *lp_meta = Some(match existing {
                Some(id) => id,
                None => db.create::<LpTickerMetaObject, _>(|lptm| {
                    lptm.rolling_min_lp_his_id = new_id;
                    lptm.skip_min_lp_his_id = false;
                })?,
            });
        }

        // To remove old history data.
        if sequence > u64::from(self.max_order_his_records_per_market) {
            let min_seq = sequence - u64::from(self.max_order_his_records_per_market);
            let found = {
                let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
                index
                    .indices()
                    .by_pool_seq
                    .range((pool, std::cmp::Reverse(min_seq))..)
                    .next()
                    .map(|(key, _)| *key)
            };
            if let Some(key) = found {
                if key.0 == pool {
                    let max_seconds = self.max_order_his_seconds_per_market;
                    let time_seconds = time.sec_since_epoch();
                    let min_time = if time_seconds > max_seconds {
                        TimePointSec::new(time_seconds - max_seconds)
                    } else {
                        TimePointSec::default()
                    };
                    let time_found = {
                        let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
                        index
                            .indices()
                            .by_pool_time
                            .range((pool, std::cmp::Reverse(min_time), std::cmp::Reverse(u64::MAX))..)
                            .next()
                            .map(|(key, _)| *key)
                    };
                    if let Some(time_key) = time_found {
                        if time_key.0 == pool {
                            if key.1.0 <= time_key.2.0 {
                                let ids: Vec<ObjectIdType> = {
                                    let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
                                    index
                                        .indices()
                                        .by_pool_seq
                                        .range(key..)
                                        .take_while(|(found, _)| found.0 == pool)
                                        .map(|(_, id)| *id)
                                        .collect()
                                };
                                for id in ids {
                                    db.remove(id)?;
                                }
                            } else {
                                let ids: Vec<ObjectIdType> = {
                                    let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
                                    index
                                        .indices()
                                        .by_pool_time
                                        .range(time_key..)
                                        .take_while(|(found, _)| found.0 == pool)
                                        .map(|(_, id)| *id)
                                        .collect()
                                };
                                for id in ids {
                                    db.remove(id)?;
                                }
                            }
                        }
                    }
                }
            }
        }

        // To update ticker data.
        if sequence == 1 {
            // Create: keep creating until the ticker id reaches the pool id.
            loop {
                let created = db.create::<LiquidityPoolTickerObject, _>(|_| {})?;
                if created.instance() >= pool.instance {
                    break;
                }
            }
        } else {
            let ticker_id = LiquidityPoolTickerId::new(pool.instance)?.to_object_id();
            let ticker = db.find::<LiquidityPoolTickerObject>(ticker_id)?.cloned();
            if ticker.is_some() {
                match &oho.op {
                    Operation::LiquidityPoolDeposit(_) => {
                        if let OperationResult::GenericExchange(result) = &oho.result {
                            let paid_a = amount_at(&result.paid, 0);
                            let paid_b = amount_at(&result.paid, 1);
                            let share = amount_at(&result.received, 0);
                            db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                t._24h_deposit_count = t._24h_deposit_count.wrapping_add(1);
                                t._24h_deposit_amount_a = add128(t._24h_deposit_amount_a, paid_a);
                                t._24h_deposit_amount_b = add128(t._24h_deposit_amount_b, paid_b);
                                t._24h_deposit_share_amount =
                                    add128(t._24h_deposit_share_amount, share);
                                t._24h_balance_delta_a = t._24h_balance_delta_a.wrapping_add(paid_a);
                                t._24h_balance_delta_b = t._24h_balance_delta_b.wrapping_add(paid_b);
                                t.total_deposit_count = t.total_deposit_count.wrapping_add(1);
                                t.total_deposit_amount_a = add128(t.total_deposit_amount_a, paid_a);
                                t.total_deposit_amount_b = add128(t.total_deposit_amount_b, paid_b);
                                t.total_deposit_share_amount =
                                    add128(t.total_deposit_share_amount, share);
                            })?;
                        }
                    }
                    Operation::LiquidityPoolWithdraw(op) => {
                        if let OperationResult::GenericExchange(result) = &oho.result {
                            let received_a = amount_at(&result.received, 0);
                            let received_b = amount_at(&result.received, 1);
                            let share = amount_of(&op.share_amount);
                            let fee_a = amount_at(&result.fees, 0);
                            let fee_b = amount_at(&result.fees, 1);
                            db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                t._24h_withdrawal_count = t._24h_withdrawal_count.wrapping_add(1);
                                t._24h_withdrawal_amount_a =
                                    add128(t._24h_withdrawal_amount_a, received_a);
                                t._24h_withdrawal_amount_b =
                                    add128(t._24h_withdrawal_amount_b, received_b);
                                t._24h_withdrawal_share_amount =
                                    add128(t._24h_withdrawal_share_amount, share);
                                t._24h_withdrawal_fee_a = add128(t._24h_withdrawal_fee_a, fee_a);
                                t._24h_withdrawal_fee_b = add128(t._24h_withdrawal_fee_b, fee_b);
                                t._24h_balance_delta_a =
                                    t._24h_balance_delta_a.wrapping_sub(received_a);
                                t._24h_balance_delta_b =
                                    t._24h_balance_delta_b.wrapping_sub(received_b);
                                t.total_withdrawal_count =
                                    t.total_withdrawal_count.wrapping_add(1);
                                t.total_withdrawal_amount_a =
                                    add128(t.total_withdrawal_amount_a, received_a);
                                t.total_withdrawal_amount_b =
                                    add128(t.total_withdrawal_amount_b, received_b);
                                t.total_withdrawal_share_amount =
                                    add128(t.total_withdrawal_share_amount, share);
                                t.total_withdrawal_fee_a =
                                    add128(t.total_withdrawal_fee_a, fee_a);
                                t.total_withdrawal_fee_b =
                                    add128(t.total_withdrawal_fee_b, fee_b);
                            })?;
                        }
                    }
                    Operation::LiquidityPoolExchange(op) => {
                        if let OperationResult::GenericExchange(result) = &oho.result {
                            let amount_in = amount_of(&op.amount_to_sell)
                                .wrapping_sub(amount_at(&result.fees, 0));
                            let amount_out = amount_at(&result.received, 0)
                                .wrapping_add(amount_at(&result.fees, 1));
                            if op.amount_to_sell.asset_id < op.min_to_receive.asset_id {
                                // Pool got a, paid b.
                                db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                    t._24h_exchange_a2b_count =
                                        t._24h_exchange_a2b_count.wrapping_add(1);
                                    t._24h_exchange_a2b_amount_a =
                                        add128(t._24h_exchange_a2b_amount_a, amount_in);
                                    t._24h_exchange_a2b_amount_b =
                                        add128(t._24h_exchange_a2b_amount_b, amount_out);
                                    t._24h_exchange_fee_b =
                                        add128(t._24h_exchange_fee_b, amount_at(&result.fees, 1));
                                    t._24h_balance_delta_a =
                                        t._24h_balance_delta_a.wrapping_add(amount_in);
                                    t._24h_balance_delta_b =
                                        t._24h_balance_delta_b.wrapping_sub(amount_out);
                                    t.total_exchange_a2b_count =
                                        t.total_exchange_a2b_count.wrapping_add(1);
                                    t.total_exchange_a2b_amount_a =
                                        add128(t.total_exchange_a2b_amount_a, amount_in);
                                    t.total_exchange_a2b_amount_b =
                                        add128(t.total_exchange_a2b_amount_b, amount_out);
                                    t.total_exchange_fee_b =
                                        add128(t.total_exchange_fee_b, amount_at(&result.fees, 1));
                                })?;
                            } else {
                                // Pool got b, paid a.
                                db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                    t._24h_exchange_b2a_count =
                                        t._24h_exchange_b2a_count.wrapping_add(1);
                                    t._24h_exchange_b2a_amount_a =
                                        add128(t._24h_exchange_b2a_amount_a, amount_out);
                                    t._24h_exchange_b2a_amount_b =
                                        add128(t._24h_exchange_b2a_amount_b, amount_in);
                                    t._24h_exchange_fee_a =
                                        add128(t._24h_exchange_fee_a, amount_at(&result.fees, 1));
                                    t._24h_balance_delta_a =
                                        t._24h_balance_delta_a.wrapping_sub(amount_out);
                                    t._24h_balance_delta_b =
                                        t._24h_balance_delta_b.wrapping_add(amount_in);
                                    t.total_exchange_b2a_count =
                                        t.total_exchange_b2a_count.wrapping_add(1);
                                    t.total_exchange_b2a_amount_a =
                                        add128(t.total_exchange_b2a_amount_a, amount_out);
                                    t.total_exchange_b2a_amount_b =
                                        add128(t.total_exchange_b2a_amount_b, amount_in);
                                    t.total_exchange_fee_a =
                                        add128(t.total_exchange_fee_a, amount_at(&result.fees, 1));
                                })?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// `fc::uint128_t += int64_t`: the C++ unsigned type wraps.
fn add128(value: Uint128, amount: ShareType) -> Uint128 {
    Uint128::new(value.value().wrapping_add(volume_of(amount)))
}

/// `fc::time_point_sec(now) - seconds`: the C++ unsigned time wraps.
fn time_back(now: TimePointSec, seconds: u32) -> TimePointSec {
    TimePointSec::new(now.sec_since_epoch().wrapping_sub(seconds))
}

impl MarketHistoryPlugin {
    /// The market-ticker roll-out of `update_market_histories`.
    fn roll_out_market_ticker(
        &self,
        db: &mut Database,
        now: TimePointSec,
        meta_id: ObjectIdType,
    ) -> Result<(), MarketHistoryError> {
        let last_day = time_back(now, 86_400);
        let meta = db.get::<MarketTickerMetaObject>(meta_id)?.clone();
        let mut skip = meta.skip_min_order_his_id;
        let entries: Vec<OrderHistoryObject> = {
            let index = db.get_index_type::<HistoryIndex>()?;
            index
                .indices()
                .by_id
                .range(meta.rolling_min_order_his_id..)
                .filter_map(|(_, id)| index.indices().get(*id).cloned())
                .collect()
        };

        let mut last_min_his_id = meta.rolling_min_order_his_id;
        let mut position = 0;
        while let Some(entry) = entries.get(position) {
            if entry.time >= last_day {
                break;
            }
            let o = &entry.op;
            if skip && entry.base.id == meta.rolling_min_order_his_id {
                skip = false;
            } else if o.is_maker {
                let (key, trade_price, fill_price) = Self::market_prices(o)?;
                let market = (key.base, key.quote);
                let found = {
                    let index = db.get_index_type::<MarketTickerIndex>()?;
                    index.indices().by_market.find(&market).copied()
                };
                if let Some(id) = found {
                    // The C++ ignores underflow here.
                    db.modify::<MarketTickerObject, _>(id, |mt| {
                        mt.last_day_base = amount_of(&fill_price.base);
                        mt.last_day_quote = amount_of(&fill_price.quote);
                        mt.base_volume = Uint128::new(
                            mt.base_volume
                                .value()
                                .wrapping_sub(volume_of(amount_of(&trade_price.base))),
                        );
                        mt.quote_volume = Uint128::new(
                            mt.quote_volume
                                .value()
                                .wrapping_sub(volume_of(amount_of(&trade_price.quote))),
                        );
                    })?;
                }
            }
            last_min_his_id = entry.base.id;
            position += 1;
        }

        // Update the meta object.
        let next = entries.get(position).map(|entry| entry.base.id);
        if let Some(next) = next {
            // Still some data rolling.
            if next != meta.rolling_min_order_his_id {
                db.modify::<MarketTickerMetaObject, _>(meta_id, |mtm| {
                    mtm.rolling_min_order_his_id = next;
                    mtm.skip_min_order_his_id = false;
                })?;
            }
        } else if !meta.skip_min_order_his_id || last_min_his_id != meta.rolling_min_order_his_id {
            // All data are rolled out.
            db.modify::<MarketTickerMetaObject, _>(meta_id, |mtm| {
                mtm.rolling_min_order_his_id = last_min_his_id;
                mtm.skip_min_order_his_id = true;
            })?;
        }
        Ok(())
    }

    /// The LP-ticker roll-out of `update_market_histories`.
    fn roll_out_lp_ticker(
        &self,
        db: &mut Database,
        now: TimePointSec,
        meta_id: ObjectIdType,
    ) -> Result<(), MarketHistoryError> {
        let last_day = time_back(now, 86_400);
        let meta = db.get::<LpTickerMetaObject>(meta_id)?.clone();
        let mut skip = meta.skip_min_lp_his_id;
        let entries: Vec<LiquidityPoolHistoryObject> = {
            let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
            index
                .indices()
                .by_id
                .range(meta.rolling_min_lp_his_id..)
                .filter_map(|(_, id)| index.indices().get(*id).cloned())
                .collect()
        };

        let mut last_min_his_id = meta.rolling_min_lp_his_id;
        let mut position = 0;
        while let Some(entry) = entries.get(position) {
            if entry.time >= last_day {
                break;
            }
            if skip && entry.base.id == meta.rolling_min_lp_his_id {
                skip = false;
            } else {
                let ticker_id = LiquidityPoolTickerId::new(entry.pool.instance)?.to_object_id();
                let ticker = db.find::<LiquidityPoolTickerObject>(ticker_id)?.cloned();
                if ticker.is_some() {
                    let oho = &entry.op;
                    match &oho.op {
                        Operation::LiquidityPoolDeposit(_) => {
                            if let OperationResult::GenericExchange(result) = &oho.result {
                                let paid_a = amount_at(&result.paid, 0);
                                let paid_b = amount_at(&result.paid, 1);
                                let share = amount_at(&result.received, 0);
                                db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                    t._24h_deposit_count = t._24h_deposit_count.wrapping_sub(1);
                                    t._24h_deposit_amount_a =
                                        sub128(t._24h_deposit_amount_a, paid_a);
                                    t._24h_deposit_amount_b =
                                        sub128(t._24h_deposit_amount_b, paid_b);
                                    t._24h_deposit_share_amount =
                                        sub128(t._24h_deposit_share_amount, share);
                                    t._24h_balance_delta_a =
                                        t._24h_balance_delta_a.wrapping_sub(paid_a);
                                    t._24h_balance_delta_b =
                                        t._24h_balance_delta_b.wrapping_sub(paid_b);
                                })?;
                            }
                        }
                        Operation::LiquidityPoolWithdraw(op) => {
                            if let OperationResult::GenericExchange(result) = &oho.result {
                                let received_a = amount_at(&result.received, 0);
                                let received_b = amount_at(&result.received, 1);
                                let share = amount_of(&op.share_amount);
                                let fee_a = amount_at(&result.fees, 0);
                                let fee_b = amount_at(&result.fees, 1);
                                db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                    t._24h_withdrawal_count =
                                        t._24h_withdrawal_count.wrapping_sub(1);
                                    t._24h_withdrawal_amount_a =
                                        sub128(t._24h_withdrawal_amount_a, received_a);
                                    t._24h_withdrawal_amount_b =
                                        sub128(t._24h_withdrawal_amount_b, received_b);
                                    t._24h_withdrawal_share_amount =
                                        sub128(t._24h_withdrawal_share_amount, share);
                                    t._24h_withdrawal_fee_a =
                                        sub128(t._24h_withdrawal_fee_a, fee_a);
                                    t._24h_withdrawal_fee_b =
                                        sub128(t._24h_withdrawal_fee_b, fee_b);
                                    t._24h_balance_delta_a =
                                        t._24h_balance_delta_a.wrapping_add(received_a);
                                    t._24h_balance_delta_b =
                                        t._24h_balance_delta_b.wrapping_add(received_b);
                                })?;
                            }
                        }
                        Operation::LiquidityPoolExchange(op) => {
                            if let OperationResult::GenericExchange(result) = &oho.result {
                                let amount_in = amount_of(&op.amount_to_sell)
                                    .wrapping_sub(amount_at(&result.fees, 0));
                                let amount_out = amount_at(&result.received, 0)
                                    .wrapping_add(amount_at(&result.fees, 1));
                                if op.amount_to_sell.asset_id < op.min_to_receive.asset_id {
                                    db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                        t._24h_exchange_a2b_count =
                                            t._24h_exchange_a2b_count.wrapping_sub(1);
                                        t._24h_exchange_a2b_amount_a =
                                            sub128(t._24h_exchange_a2b_amount_a, amount_in);
                                        t._24h_exchange_a2b_amount_b =
                                            sub128(t._24h_exchange_a2b_amount_b, amount_out);
                                        t._24h_exchange_fee_b = sub128(
                                            t._24h_exchange_fee_b,
                                            amount_at(&result.fees, 1),
                                        );
                                        t._24h_balance_delta_a =
                                            t._24h_balance_delta_a.wrapping_sub(amount_in);
                                        t._24h_balance_delta_b =
                                            t._24h_balance_delta_b.wrapping_add(amount_out);
                                    })?;
                                } else {
                                    db.modify::<LiquidityPoolTickerObject, _>(ticker_id, |t| {
                                        t._24h_exchange_b2a_count =
                                            t._24h_exchange_b2a_count.wrapping_sub(1);
                                        t._24h_exchange_b2a_amount_a =
                                            sub128(t._24h_exchange_b2a_amount_a, amount_out);
                                        t._24h_exchange_b2a_amount_b =
                                            sub128(t._24h_exchange_b2a_amount_b, amount_in);
                                        t._24h_exchange_fee_a = sub128(
                                            t._24h_exchange_fee_a,
                                            amount_at(&result.fees, 1),
                                        );
                                        t._24h_balance_delta_a =
                                            t._24h_balance_delta_a.wrapping_add(amount_out);
                                        t._24h_balance_delta_b =
                                            t._24h_balance_delta_b.wrapping_sub(amount_in);
                                    })?;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            last_min_his_id = entry.base.id;
            position += 1;
        }

        // Update the meta object.
        let next = entries.get(position).map(|entry| entry.base.id);
        if let Some(next) = next {
            if next != meta.rolling_min_lp_his_id {
                db.modify::<LpTickerMetaObject, _>(meta_id, |mtm| {
                    mtm.rolling_min_lp_his_id = next;
                    mtm.skip_min_lp_his_id = false;
                })?;
            }
        } else if !meta.skip_min_lp_his_id || last_min_his_id != meta.rolling_min_lp_his_id {
            db.modify::<LpTickerMetaObject, _>(meta_id, |mtm| {
                mtm.rolling_min_lp_his_id = last_min_his_id;
                mtm.skip_min_lp_his_id = true;
            })?;
        }
        Ok(())
    }

    /// `update_market_histories(block)`.
    pub fn update_market_histories(
        &mut self,
        db: &mut Database,
        block: &SignedBlock,
    ) -> Result<(), MarketHistoryError> {
        let now = block.header.header.timestamp;
        let mut meta: Option<ObjectIdType> = {
            let index = db.get_index_type::<MarketTickerMetaSimpleIndex>()?;
            index.iter().next().map(|object| object.base.id)
        };
        let mut lp_meta: Option<ObjectIdType> = {
            let index = db.get_index_type::<LpTickerMetaSimpleIndex>()?;
            index.iter().next().map(|object| object.base.id)
        };

        let hist = db.get_applied_operations_for_signal().to_vec();
        for o_op in &hist {
            if let Some(op) = o_op {
                // The C++ wraps both calls in FC_CAPTURE_AND_LOG: an error is
                // logged and the next operation is processed.
                let _ = self.process_operation(db, now, op, &mut meta);
                let _ = self.update_liquidity_pool_histories(db, now, op, &mut lp_meta);
            }
        }

        // Roll out expired data from the tickers.
        if let Some(meta_id) = meta {
            self.roll_out_market_ticker(db, now, meta_id)?;
        }
        if let Some(lp_meta_id) = lp_meta {
            self.roll_out_lp_ticker(db, now, lp_meta_id)?;
        }
        Ok(())
    }

    /// The `applied_block` callback: process a block that the application has
    /// applied.
    pub fn on_applied_block(&mut self, block: &SignedBlock) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| self.update_market_histories(db, block))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))?
            .map_err(|error| PluginError::assert(error.to_string()))
    }
}

/// `fc::uint128_t -= int64_t`.
fn sub128(value: Uint128, amount: ShareType) -> Uint128 {
    Uint128::new(value.value().wrapping_sub(volume_of(amount)))
}

impl AbstractPlugin for MarketHistoryPlugin {
    fn plugin_name(&self) -> String {
        "market_history".to_string()
    }

    /// The C++ does not override `plugin_description`; the base returns "".
    fn plugin_description(&self) -> String {
        String::new()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| {
            db.add_index::<BucketIndex>()?;
            db.add_index::<HistoryIndex>()?;
            db.add_index_instance(MarketTickerIndex::with_direct(8)?)?; // 256 markets per chunk
            db.add_index::<MarketTickerMetaSimpleIndex>()?;

            db.add_index::<LiquidityPoolHistoryIndex>()?;
            db.add_index::<LpTickerMetaSimpleIndex>()?;
            db.add_index_instance(LiquidityPoolTickerIndex::with_direct(8)?)?; // 256 pools per chunk
            Ok::<(), db_core::index::IndexError>(())
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))?
        .map_err(|error| PluginError::assert(error.to_string()))?;

        // The database API queries this plugin's indices through the hook.
        app.set_market_history_source(std::rc::Rc::new(
            crate::market_history_source::MarketHistorySourceImpl::new(app.clone()),
        ));

        self.init_program_options(options)
            .map_err(|error| PluginError::assert(error.to_string()))
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_notifications(
        &mut self,
        notifications: &[chain_core::db_notify::Notification],
    ) -> Result<(), PluginError> {
        for notification in notifications {
            if let chain_core::db_notify::Notification::AppliedBlock(block) = notification {
                self.on_applied_block(block)?;
            }
        }
        Ok(())
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let options = [
            OptionSpec::value("bucket-size")
                .default_value(DEFAULT_BUCKET_SIZE)
                .describe(
                    "Track market history by grouping orders into buckets of equal size measured \
                     in seconds specified as a JSON array of numbers",
                ),
            OptionSpec::value("history-per-size")
                .default_value("1500")
                .describe(
                    "How far back in time to track history for each bucket size, measured in the \
                     number of buckets (default: 1500)",
                ),
            OptionSpec::value("max-order-his-records-per-market")
                .default_value("1000")
                .describe(
                    "Will only store this amount of matched orders for each market in order \
                     history for querying, or those meet the other option, which has more data \
                     (default: 1000). This parameter is reused for liquidity pools as maximum \
                     operations per pool in history.",
                ),
            OptionSpec::value("max-order-his-seconds-per-market")
                .default_value("259200")
                .describe(
                    "Will only store matched orders in last X seconds for each market in order \
                     history for querying, or those meet the other option, which has more data \
                     (default: 259200 (3 days)). This parameter is reused for liquidity pools as \
                     operations in last X seconds per pool in history. Note: this parameter need \
                     to be greater than 24 hours to be able to serve market ticker data correctly.",
                ),
        ];
        // The C++ adds the options to the command line and then `cfg.add(cli)`.
        for option in options {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::config_util::OptionsMap;
    use chain_core::history::OperationHistoryObject;
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::base::{GenericExchangeOperationResult, GenericOperationResult};
    use protocol::core::operations::Operation;
    use protocol::ops::liquidity_pool::{
        LiquidityPoolCreateOperation, LiquidityPoolDepositOperation,
    };
    use protocol::types::ids::AssetId;
    use util_misc::program_options::parse_command_line;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn options_only(args: &[&str]) -> OptionsMap {
        let app = Application::new();
        let plugin = MarketHistoryPlugin::new(&app);
        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        OptionsMap::with_command_line(parse_command_line(&argv, &cli).unwrap())
    }

    fn started(app: &Application, args: &[&str]) -> MarketHistoryPlugin {
        let mut plugin = MarketHistoryPlugin::new(app);
        plugin.plugin_initialize(&options_only(args)).unwrap();
        plugin.plugin_startup().unwrap();
        plugin
    }

    fn fill(
        instance: u64,
        pays: i64,
        receives: i64,
        is_maker: bool,
    ) -> OperationHistoryObject {
        let mut op = OperationHistoryObject::default();
        op.base.id = ObjectIdType::new(1, 11, instance).unwrap();
        op.op = Operation::FillOrder(FillOrderOperation {
            pays: Asset::new(pays, asset(1)),
            receives: Asset::new(receives, asset(2)),
            fill_price: Price::new(Asset::new(2, asset(1)), Asset::new(1, asset(2))),
            is_maker,
            ..FillOrderOperation::default()
        });
        op
    }

    #[test]
    fn metadata_and_options() {
        let app = Application::new();
        let plugin = MarketHistoryPlugin::new(&app);
        assert_eq!(plugin.plugin_name(), "market_history");
        assert_eq!(plugin.plugin_description(), "");
        assert!(plugin.plugin_dependencies().is_empty());

        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let names: Vec<_> = cli.options().iter().map(|option| option.name()).collect();
        assert_eq!(
            names,
            vec![
                "bucket-size",
                "history-per-size",
                "max-order-his-records-per-market",
                "max-order-his-seconds-per-market"
            ]
        );
        assert_eq!(cfg.options().len(), 4);
    }

    #[test]
    fn option_parsing() {
        let app = Application::new();
        let mut plugin = MarketHistoryPlugin::new(&app);
        plugin
            .plugin_initialize(&options_only(&["prog"]))
            .unwrap();
        assert_eq!(
            *plugin.tracked_buckets(),
            BTreeSet::from([60, 300, 900, 3600, 14_400, 86_400, 604_800])
        );
        assert_eq!(plugin.max_history(), 1500);
        assert_eq!(plugin.max_order_his_records_per_market(), 1000);
        assert_eq!(plugin.max_order_his_seconds_per_market(), 259_200);

        let app = Application::new();
        let mut plugin = MarketHistoryPlugin::new(&app);
        plugin
            .plugin_initialize(&options_only(&[
                "prog",
                "--bucket-size",
                "[60,0,120]",
                "--history-per-size",
                "7",
                "--max-order-his-records-per-market",
                "8",
                "--max-order-his-seconds-per-market",
                "9",
            ]))
            .unwrap();
        assert_eq!(*plugin.tracked_buckets(), BTreeSet::from([60, 120]));
        assert_eq!(plugin.max_history(), 7);
        assert_eq!(plugin.max_order_his_records_per_market(), 8);
        assert_eq!(plugin.max_order_his_seconds_per_market(), 9);
    }

    #[test]
    fn initialize_registers_every_index() {
        let app = Application::new();
        let mut plugin = MarketHistoryPlugin::new(&app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        app.with_chain_database(|db| {
            assert!(db.get_index_type::<BucketIndex>().is_ok());
            assert!(db.get_index_type::<HistoryIndex>().is_ok());
            assert!(db.get_index_type::<MarketTickerIndex>().is_ok());
            assert!(db.get_index_type::<MarketTickerMetaSimpleIndex>().is_ok());
            assert!(db.get_index_type::<LiquidityPoolHistoryIndex>().is_ok());
            assert!(db.get_index_type::<LpTickerMetaSimpleIndex>().is_ok());
            assert!(db.get_index_type::<LiquidityPoolTickerIndex>().is_ok());
        })
        .unwrap();
    }

    #[test]
    fn a_fill_order_updates_history_ticker_and_buckets() {
        let app = Application::new();
        let mut plugin = started(&app, &["prog", "--bucket-size", "[60]"]);
        let mut meta = None;
        let op = fill(0, 100, 50, true);
        app.with_chain_database_mut(|db| {
            plugin.process_operation(db, TimePointSec::new(60), &op, &mut meta)
        })
        .unwrap()
        .unwrap();
        assert!(meta.is_some());

        app.with_chain_database(|db| {
            let history = db.get_index_type::<HistoryIndex>().unwrap();
            assert_eq!(history.indices().len(), 1);
            let object = history
                .indices()
                .by_id
                .iter()
                .next()
                .map(|(_, id)| history.indices().get(*id).unwrap())
                .unwrap();
            assert_eq!(object.key.base, asset(1));
            assert_eq!(object.key.quote, asset(2));
            assert_eq!(object.key.sequence, 0);
            assert_eq!(object.time, TimePointSec::new(60));

            let ticker = db.get_index_type::<MarketTickerIndex>().unwrap();
            let id = ticker
                .indices()
                .by_market
                .find(&(asset(1), asset(2)))
                .unwrap();
            let ticker = ticker.indices().get(*id).unwrap();
            assert_eq!(ticker.latest_base, 2);
            assert_eq!(ticker.latest_quote, 1);
            assert_eq!(ticker.base_volume.value(), 100);
            assert_eq!(ticker.quote_volume.value(), 50);

            let buckets = db.get_index_type::<BucketIndex>().unwrap();
            assert_eq!(buckets.indices().len(), 1);
            let bucket = buckets
                .indices()
                .by_id
                .iter()
                .next()
                .map(|(_, id)| buckets.indices().get(*id).unwrap())
                .unwrap();
            assert_eq!(bucket.key.seconds, 60);
            assert_eq!(bucket.key.open, TimePointSec::new(60));
            assert_eq!(bucket.base_volume, 100);
            assert_eq!(bucket.quote_volume, 50);
            assert_eq!(bucket.open_base, 2);
            assert_eq!(bucket.close_quote, 1);
            assert_eq!(bucket.high(), bucket.low());
        })
        .unwrap();
    }

    #[test]
    fn a_second_fill_accumulates_and_decreases_the_sequence() {
        let app = Application::new();
        let mut plugin = started(&app, &["prog", "--bucket-size", "[60]"]);
        let mut meta = None;
        app.with_chain_database_mut(|db| {
            plugin.process_operation(db, TimePointSec::new(60), &fill(0, 100, 50, true), &mut meta)
        })
        .unwrap()
        .unwrap();
        app.with_chain_database_mut(|db| {
            plugin.process_operation(
                db,
                TimePointSec::new(120),
                &fill(1, 100, 50, true),
                &mut meta,
            )
        })
        .unwrap()
        .unwrap();

        app.with_chain_database(|db| {
            let history = db.get_index_type::<HistoryIndex>().unwrap();
            assert_eq!(history.indices().len(), 2);
            let sequences: Vec<_> = history
                .indices()
                .by_key
                .keys()
                .map(|key| key.sequence)
                .collect();
            assert_eq!(sequences, vec![-1, 0]);

            let ticker = db.get_index_type::<MarketTickerIndex>().unwrap();
            let id = ticker
                .indices()
                .by_market
                .find(&(asset(1), asset(2)))
                .unwrap();
            let ticker = ticker.indices().get(*id).unwrap();
            assert_eq!(ticker.base_volume.value(), 200);
            assert_eq!(ticker.quote_volume.value(), 100);

            let buckets = db.get_index_type::<BucketIndex>().unwrap();
            assert_eq!(buckets.indices().len(), 2, "one bucket per minute");
        })
        .unwrap();
    }

    #[test]
    fn a_taker_fill_only_writes_history() {
        let app = Application::new();
        let mut plugin = started(&app, &["prog", "--bucket-size", "[60]"]);
        let mut meta = None;
        app.with_chain_database_mut(|db| {
            plugin.process_operation(
                db,
                TimePointSec::new(60),
                &fill(0, 100, 50, false),
                &mut meta,
            )
        })
        .unwrap()
        .unwrap();
        app.with_chain_database(|db| {
            assert_eq!(db.get_index_type::<HistoryIndex>().unwrap().indices().len(), 1);
            assert_eq!(db.get_index_type::<MarketTickerIndex>().unwrap().indices().len(), 0);
            assert_eq!(db.get_index_type::<BucketIndex>().unwrap().indices().len(), 0);
        })
        .unwrap();
    }

    #[test]
    fn old_buckets_are_removed() {
        let app = Application::new();
        let mut plugin = started(
            &app,
            &["prog", "--bucket-size", "[60]", "--history-per-size", "1"],
        );
        let mut meta = None;
        app.with_chain_database_mut(|db| {
            plugin.process_operation(db, TimePointSec::new(60), &fill(0, 100, 50, true), &mut meta)
        })
        .unwrap()
        .unwrap();
        app.with_chain_database_mut(|db| {
            plugin.process_operation(db, TimePointSec::new(600), &fill(1, 100, 50, true), &mut meta)
        })
        .unwrap()
        .unwrap();
        app.with_chain_database(|db| {
            let buckets = db.get_index_type::<BucketIndex>().unwrap();
            assert_eq!(buckets.indices().len(), 1);
            let bucket = buckets
                .indices()
                .by_id
                .iter()
                .next()
                .map(|(_, id)| buckets.indices().get(*id).unwrap())
                .unwrap();
            assert_eq!(bucket.key.open, TimePointSec::new(600));
        })
        .unwrap();
    }

    #[test]
    fn old_order_history_is_trimmed() {
        let app = Application::new();
        let mut plugin = started(
            &app,
            &[
                "prog",
                "--bucket-size",
                "[]",
                "--max-order-his-records-per-market",
                "2",
                "--max-order-his-seconds-per-market",
                "500",
            ],
        );
        let mut meta = None;
        for (index, time) in [(0, 100), (1, 200), (2, 1000)] {
            app.with_chain_database_mut(|db| {
                plugin.process_operation(
                    db,
                    TimePointSec::new(time),
                    &fill(index, 100, 50, true),
                    &mut meta,
                )
            })
            .unwrap()
            .unwrap();
        }
        app.with_chain_database(|db| {
            let history = db.get_index_type::<HistoryIndex>().unwrap();
            assert_eq!(history.indices().len(), 2);
            let sequences: Vec<_> = history
                .indices()
                .by_key
                .keys()
                .map(|key| key.sequence)
                .collect();
            assert_eq!(sequences, vec![-2, -1], "the oldest entry is gone");
        })
        .unwrap();
    }

    #[test]
    fn ticker_roll_out_updates_last_day_and_meta() {
        let app = Application::new();
        let mut plugin = started(&app, &["prog", "--bucket-size", "[]"]);
        let mut meta = None;
        app.with_chain_database_mut(|db| {
            plugin.process_operation(db, TimePointSec::new(100), &fill(0, 100, 50, true), &mut meta)
        })
        .unwrap()
        .unwrap();

        let mut block = SignedBlock::default();
        block.header.header.timestamp = TimePointSec::new(86_501);
        app.with_chain_database_mut(|db| plugin.update_market_histories(db, &block))
            .unwrap()
            .unwrap();

        app.with_chain_database(|db| {
            let ticker = db.get_index_type::<MarketTickerIndex>().unwrap();
            let id = ticker
                .indices()
                .by_market
                .find(&(asset(1), asset(2)))
                .unwrap();
            let ticker = ticker.indices().get(*id).unwrap();
            assert_eq!(ticker.base_volume.value(), 0);
            assert_eq!(ticker.last_day_base, 2);
            assert_eq!(ticker.last_day_quote, 1);

            let meta_index = db
                .get_index_type::<MarketTickerMetaSimpleIndex>()
                .unwrap();
            let meta_object = meta_index.iter().next().unwrap();
            assert!(meta_object.skip_min_order_his_id);
        })
        .unwrap();

        // A second pass skips the already rolled entry.
        app.with_chain_database_mut(|db| plugin.update_market_histories(db, &block))
            .unwrap()
            .unwrap();
        app.with_chain_database(|db| {
            let ticker = db.get_index_type::<MarketTickerIndex>().unwrap();
            let id = ticker
                .indices()
                .by_market
                .find(&(asset(1), asset(2)))
                .unwrap();
            let ticker = ticker.indices().get(*id).unwrap();
            assert_eq!(ticker.base_volume.value(), 0, "no double subtraction");
        })
        .unwrap();
    }

    #[test]
    fn lp_history_is_written_updated_and_trimmed() {
        let app = Application::new();
        let mut plugin = started(
            &app,
            &[
                "prog",
                "--max-order-his-records-per-market",
                "2",
                "--max-order-his-seconds-per-market",
                "50",
            ],
        );
        let pool = LiquidityPoolId::new(5).unwrap();
        let pool_id = pool.to_object_id();
        let mut lp_meta = None;

        // Create: sequence 1 and a ticker for the pool's instance.
        let mut create = OperationHistoryObject::default();
        create.base.id = ObjectIdType::new(1, 11, 0).unwrap();
        create.op = Operation::LiquidityPoolCreate(LiquidityPoolCreateOperation::default());
        create.result = OperationResult::Generic(GenericOperationResult {
            new_objects: std::iter::once(pool_id).collect(),
            ..GenericOperationResult::default()
        });
        app.with_chain_database_mut(|db| {
            plugin.update_liquidity_pool_histories(
                db,
                TimePointSec::new(100),
                &create,
                &mut lp_meta,
            )
        })
        .unwrap()
        .unwrap();
        assert!(lp_meta.is_some());
        app.with_chain_database(|db| {
            let tickers = db.get_index_type::<LiquidityPoolTickerIndex>().unwrap();
            assert_eq!(tickers.indices().len(), 6, "ids 5.6.0 to 5.6.5");
            assert!(tickers
                .indices()
                .get(LiquidityPoolTickerId::new(5).unwrap().to_object_id())
                .is_some());
        })
        .unwrap();

        // Two deposits: sequences 2 and 3, ticker totals grow.
        for (index, time) in [(1, 200), (2, 300)] {
            let mut deposit = OperationHistoryObject::default();
            deposit.base.id = ObjectIdType::new(1, 11, index).unwrap();
            deposit.op = Operation::LiquidityPoolDeposit(LiquidityPoolDepositOperation {
                pool,
                ..LiquidityPoolDepositOperation::default()
            });
            deposit.result =
                OperationResult::GenericExchange(GenericExchangeOperationResult {
                    paid: vec![Asset::new(10, asset(1)), Asset::new(20, asset(2))],
                    received: vec![Asset::new(5, asset(3))],
                    fees: vec![Asset::new(1, asset(1)), Asset::new(2, asset(2))],
                });
            app.with_chain_database_mut(|db| {
                plugin.update_liquidity_pool_histories(
                    db,
                    TimePointSec::new(time),
                    &deposit,
                    &mut lp_meta,
                )
            })
            .unwrap()
            .unwrap();
        }

        app.with_chain_database(|db| {
            let history = db.get_index_type::<LiquidityPoolHistoryIndex>().unwrap();
            assert_eq!(history.indices().len(), 2, "trimmed to the record limit");
            let sequences: Vec<_> = history
                .indices()
                .by_pool_seq
                .keys()
                .map(|key| key.1.0)
                .collect();
            assert_eq!(sequences, vec![3, 2]);

            let tickers = db.get_index_type::<LiquidityPoolTickerIndex>().unwrap();
            let ticker = tickers
                .indices()
                .get(LiquidityPoolTickerId::new(5).unwrap().to_object_id())
                .unwrap();
            assert_eq!(ticker._24h_deposit_count, 2);
            assert_eq!(ticker._24h_deposit_amount_a.value(), 20);
            assert_eq!(ticker._24h_deposit_amount_b.value(), 40);
            assert_eq!(ticker.total_deposit_count, 2);
            assert_eq!(ticker._24h_balance_delta_a, 20);
        })
        .unwrap();
    }
}
