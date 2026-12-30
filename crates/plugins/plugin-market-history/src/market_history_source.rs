//! The `database_api` market-history queries, over this plugin's indices.
//!
//! `MarketHistorySource` is app-core's hook: the C++ `database_api` includes
//! this plugin's header and reads its indices directly, but the plugin is a
//! higher crate here, so it implements the trait and registers it on the
//! application during `plugin_initialize`.
//!
//! The conversions follow `database_api_impl::get_trade_history`,
//! `get_trade_history_by_sequence`, `get_top_markets` and `get_ticker` in
//! `libraries/app/database_api.cpp`.

use app_core::api_objects::{MarketTicker, MarketTrade, MarketVolume};
use app_core::application::Application;
use app_core::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use app_core::database_api::{ApiError, MarketHistorySource};
use app_core::util::price_to_string_with_assets;
use chain_core::asset::{AssetIndex, AssetObject};
use chain_core::database::Database;
use chain_core::prelude::ObjectIdType;
use chain_core::helpers::{TimePointSec, Uint128};
use fc_base::variant::{ToVariant, Variant};
use protocol::asset::asset::{Asset, Price};
use protocol::types::ids::{AssetId, LiquidityPoolId};

use crate::api::MarketHistoryApi;

use crate::market_objects::{
    HistoryIndex, HistoryKey, MarketTickerIndex, OrderHistoryObject,
};

/// The registered source: the plugin's view of the chain database.
pub struct MarketHistorySourceImpl {
    app: Application,
}

impl MarketHistorySourceImpl {
    /// A source over `app`'s database.
    pub fn new(app: Application) -> Self {
        MarketHistorySourceImpl { app }
    }

    fn with_database<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        self.app
            .with_chain_database(f)
            .unwrap_or_else(|| Err(ApiError::assert("chain database is not operational")))
    }

    /// An asset by symbol or id string, as `database_api_helper` does.
    fn asset_id(db: &Database, symbol_or_id: &str) -> Result<AssetId, ApiError> {
        if symbol_or_id.starts_with(|c: char| c.is_ascii_digit()) {
            let object_id = ObjectIdType::parse(symbol_or_id)
                .map_err(|_| ApiError::assert(format!("invalid asset id {symbol_or_id}")))?;
            return AssetId::from_object_id(object_id)
                .map_err(|_| ApiError::assert(format!("{symbol_or_id} is not an asset id")));
        }
        let index = db.get_index_type::<AssetIndex>()?;
        index
            .indices()
            .by_symbol
            .find(&symbol_or_id.to_string())
            .map(|id| AssetId::from_object_id(*id).expect("a 1.3 id"))
            .ok_or_else(|| ApiError::assert(format!("no such asset {symbol_or_id}")))
    }

    /// The assets of a market, in the caller's order, with the sorted market
    /// key the indices use.
    fn market(
        db: &Database,
        base: &str,
        quote: &str,
    ) -> Result<(AssetObject, AssetObject, (AssetId, AssetId)), ApiError> {
        let base_id = Self::asset_id(db, base)?;
        let quote_id = Self::asset_id(db, quote)?;
        let base_asset = db.get::<AssetObject>(base_id.to_object_id())?.clone();
        let quote_asset = db.get::<AssetObject>(quote_id.to_object_id())?.clone();
        let mut key = (base_id, quote_id);
        if key.0 > key.1 {
            key = (key.1, key.0);
        }
        Ok((base_asset, quote_asset, key))
    }

    /// One trade from an order-history record and its assets.
    fn trade(
        record: &OrderHistoryObject,
        base_asset: &AssetObject,
        quote_asset: &AssetObject,
    ) -> MarketTrade {
        let op = &record.op;
        let mut trade = MarketTrade::default();
        if op.receives.asset_id.to_object_id() == base_asset.base.id {
            trade.amount = quote_asset.amount_to_string(op.pays.amount.get());
            trade.value = base_asset.amount_to_string(op.receives.amount.get());
        } else {
            trade.amount = quote_asset.amount_to_string(op.receives.amount.get());
            trade.value = base_asset.amount_to_string(op.pays.amount.get());
        }
        trade.date = record.time;
        trade.price = price_to_string_with_assets(&op.fill_price, base_asset, quote_asset)
            .unwrap_or_default();
        if op.is_maker {
            trade.sequence = -record.key.sequence;
            trade.side1_account_id = op.account_id;
            trade.type_ = if op.receives.asset_id.to_object_id() == base_asset.base.id {
                "sell".to_string()
            } else {
                "buy".to_string()
            };
        } else {
            trade.side2_account_id = op.account_id;
        }
        trade
    }

    /// The other direction of a trade: fill the missing side of `trade` from
    /// `next`, which is the same trade seen from the other order.
    fn merge_other_direction(
        trade: &mut MarketTrade,
        next: &OrderHistoryObject,
        base_asset: &AssetObject,
    ) {
        if next.op.is_maker {
            trade.sequence = -next.key.sequence;
            trade.side1_account_id = next.op.account_id;
            trade.type_ = if next.op.receives.asset_id.to_object_id() == base_asset.base.id {
                "sell".to_string()
            } else {
                "buy".to_string()
            };
        } else {
            trade.side2_account_id = next.op.account_id;
        }
    }
}

impl MarketHistorySource for MarketHistorySourceImpl {
    fn get_ticker(&self, base: &str, quote: &str) -> Result<MarketTicker, ApiError> {
        self.with_database(|db| {
            let (base_asset, quote_asset, key) = Self::market(db, base, quote)?;
            let now = db.head_block_time();
            let mut ticker = MarketTicker::new(now, &base_asset, &quote_asset);
            let index = db.get_index_type::<MarketTickerIndex>()?;
            if let Some(id) = index.indices().by_market.find(&key) {
                let object = db.get::<crate::market_objects::MarketTickerObject>(*id)?;
                let price = Price::new(
                    Asset::new(object.latest_base, object.base_asset),
                    Asset::new(object.latest_quote, object.quote_asset),
                );
                ticker.latest =
                    price_to_string_with_assets(&price, &base_asset, &quote_asset)?;
                ticker.base_volume = object.base_volume.value().to_string();
                ticker.quote_volume = object.quote_volume.value().to_string();
            }
            Ok(ticker)
        })
    }

    fn get_24_volume(&self, base: &str, quote: &str) -> Result<MarketVolume, ApiError> {
        self.with_database(|db| {
            let (base_asset, quote_asset, key) = Self::market(db, base, quote)?;
            let now = db.head_block_time();
            let mut volume = MarketVolume {
                time: now,
                base: base_asset.symbol.clone(),
                quote: quote_asset.symbol.clone(),
                base_volume: "0".to_string(),
                quote_volume: "0".to_string(),
            };
            let index = db.get_index_type::<MarketTickerIndex>()?;
            if let Some(id) = index.indices().by_market.find(&key) {
                let object = db.get::<crate::market_objects::MarketTickerObject>(*id)?;
                volume.base_volume = base_asset.amount_to_string(object.last_day_base);
                volume.quote_volume = quote_asset.amount_to_string(object.last_day_quote);
            }
            Ok(volume)
        })
    }

    fn get_top_markets(&self, limit: u32) -> Vec<MarketTicker> {
        let Some(Ok(result)) = self.app.with_chain_database(|db| {
            let now = db.head_block_time();
            let index = db.get_index_type::<MarketTickerIndex>()?;
            // by_volume is ascending and its iterator is not double-ended, so
            // collect and reverse it.
            let groups: Vec<(Uint128, Vec<ObjectIdType>)> = index
                .indices()
                .by_volume
                .iter()
                .map(|(volume, ids)| (*volume, ids.to_vec()))
                .collect();
            let mut result = Vec::new();
            for (_, ids) in groups.into_iter().rev() {
                for id in ids {
                    if result.len() >= limit as usize {
                        break;
                    }
                    let object = db.get::<crate::market_objects::MarketTickerObject>(id)?;
                    let base = db.get::<AssetObject>(object.base_asset.to_object_id())?;
                    let quote = db.get::<AssetObject>(object.quote_asset.to_object_id())?;
                    result.push(MarketTicker::new(now, &base, &quote));
                }
            }
            Ok::<_, ApiError>(result)
        }) else {
            return Vec::new();
        };
        result
    }

    fn get_trade_history(
        &self,
        base: &str,
        quote: &str,
        start: TimePointSec,
        stop: TimePointSec,
        limit: u32,
    ) -> Vec<MarketTrade> {
        let Some(Ok(result)) = self.app.with_chain_database(|db| {
            let (base_asset, quote_asset, (base_id, quote_id)) =
                Self::market(db, base, quote)?;
            let index = db.get_index_type::<HistoryIndex>()?;
            let mut result = Vec::new();
            let mut count = 0u32;
            let lower = (base_id, quote_id, std::cmp::Reverse(start), i64::MIN);
            let ids: Vec<ObjectIdType> = index
                .indices()
                .by_market_time
                .range(lower..)
                .take_while(|(key, _)| key.0 == base_id && key.1 == quote_id)
                .map(|(_, id)| *id)
                .collect();
            let mut position = 0;
            while position < ids.len() && count < limit {
                let record = db.get::<OrderHistoryObject>(ids[position])?;
                if record.time < stop {
                    break;
                }
                let mut trade = Self::trade(&record, &base_asset, &quote_asset);
                // Trades are usually tracked in each direction: merge the
                // other direction of the same trade, if it is next.
                if let Some(next_id) = ids.get(position + 1) {
                    let next = db.get::<OrderHistoryObject>(*next_id)?;
                    if next.time == record.time && next.op.is_maker != record.op.is_maker {
                        Self::merge_other_direction(&mut trade, &next, &base_asset);
                        position += 1;
                    }
                }
                result.push(trade);
                count += 1;
                position += 1;
            }
            Ok::<_, ApiError>(result)
        }) else {
            return Vec::new();
        };
        result
    }

    fn get_trade_history_by_sequence(
        &self,
        base: &str,
        quote: &str,
        start: i64,
        stop: TimePointSec,
        limit: u32,
    ) -> Vec<MarketTrade> {
        if start < 0 {
            return Vec::new();
        }
        let start_sequence = -start;
        let Some(Ok(result)) = self.app.with_chain_database(|db| {
            let (base_asset, quote_asset, (base_id, quote_id)) =
                Self::market(db, base, quote)?;
            let index = db.get_index_type::<HistoryIndex>()?;
            let mut result = Vec::new();
            let mut count = 0u32;
            let lower = HistoryKey {
                base: base_id,
                quote: quote_id,
                sequence: start_sequence,
            };
            let ids: Vec<(i64, ObjectIdType)> = index
                .indices()
                .by_key
                .range(lower..)
                .take_while(|(key, _)| key.base == base_id && key.quote == quote_id)
                .map(|(key, id)| (key.sequence, *id))
                .collect();
            let mut position = 0;
            while position < ids.len() && count < limit {
                let (sequence, id) = ids[position];
                let record = db.get::<OrderHistoryObject>(id)?;
                if record.time < stop {
                    break;
                }
                if sequence == start_sequence {
                    // Skip this and the other direction, if found.
                    if let Some((_, next_id)) = ids.get(position + 1) {
                        let next = db.get::<OrderHistoryObject>(*next_id)?;
                        if next.time == record.time && next.op.is_maker != record.op.is_maker {
                            position += 1;
                        }
                    }
                } else {
                    let mut trade = Self::trade(&record, &base_asset, &quote_asset);
                    if let Some((_, next_id)) = ids.get(position + 1) {
                        let next = db.get::<OrderHistoryObject>(*next_id)?;
                        if next.time == record.time && next.op.is_maker != record.op.is_maker {
                            Self::merge_other_direction(&mut trade, &next, &base_asset);
                            position += 1;
                        }
                    }
                    result.push(trade);
                    count += 1;
                }
                position += 1;
            }
            Ok::<_, ApiError>(result)
        }) else {
            return Vec::new();
        };
        result
    }

    fn get_market_history_buckets(&self) -> Result<Variant, ApiError> {
        let api = MarketHistoryApi::new(&self.app);
        let buckets = api
            .get_market_history_buckets()
            .map_err(|error| ApiError::assert(error.to_string()))?;
        buckets
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
    }

    fn get_fill_order_history(&self, a: &str, b: &str, limit: u32) -> Result<Variant, ApiError> {
        let api = MarketHistoryApi::new(&self.app);
        let history = api
            .get_fill_order_history(a, b, limit)
            .map_err(|error| ApiError::assert(error.to_string()))?;
        history
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
    }

    fn get_market_history(
        &self,
        a: &str,
        b: &str,
        bucket_seconds: u32,
        start: TimePointSec,
        end: TimePointSec,
    ) -> Result<Variant, ApiError> {
        let api = MarketHistoryApi::new(&self.app);
        let buckets = api
            .get_market_history(a, b, bucket_seconds, start, end)
            .map_err(|error| ApiError::assert(error.to_string()))?;
        buckets
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
    }

    fn get_liquidity_pool_history(
        &self,
        pool_id: LiquidityPoolId,
        start: Option<TimePointSec>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Variant, ApiError> {
        let api = MarketHistoryApi::new(&self.app);
        let history = api
            .get_liquidity_pool_history(pool_id, start, stop, olimit, operation_type)
            .map_err(|error| ApiError::assert(error.to_string()))?;
        history
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
    }

    fn get_liquidity_pool_history_by_sequence(
        &self,
        pool_id: LiquidityPoolId,
        start: Option<u64>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Variant, ApiError> {
        let api = MarketHistoryApi::new(&self.app);
        let history = api
            .get_liquidity_pool_history_by_sequence(pool_id, start, stop, olimit, operation_type)
            .map_err(|error| ApiError::assert(error.to_string()))?;
        history
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
    }

    fn get_liquidity_pool_ticker(
        &self,
        pool_id: LiquidityPoolId,
    ) -> Result<Option<Variant>, ApiError> {
        self.with_database(|db| {
            use crate::lp_objects::{LiquidityPoolTickerId, LiquidityPoolTickerObject};
            let ticker_id = LiquidityPoolTickerId::new(pool_id.instance)
                .map_err(|error| ApiError::assert(error.to_string()))?;
            match db.find::<LiquidityPoolTickerObject>(ticker_id.to_object_id())? {
                Some(ticker) => Ok(Some(
                    ticker
                        .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?,
                )),
                None => Ok(None),
            }
        })
    }
}
