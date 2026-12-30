//! The market-history API methods.
//!
//! Port of `history_api`'s market-history and liquidity-pool-history methods
//! from `libraries/app/api.cpp`:
//!
//! | C++ | Here |
//! |---|---|
//! | `get_market_history_buckets` | [`MarketHistoryApi::get_market_history_buckets`] |
//! | `get_fill_order_history` | [`MarketHistoryApi::get_fill_order_history`] |
//! | `get_market_history` | [`MarketHistoryApi::get_market_history`] |
//! | `get_liquidity_pool_history` | [`MarketHistoryApi::get_liquidity_pool_history`] |
//! | `get_liquidity_pool_history_by_sequence` | [`MarketHistoryApi::get_liquidity_pool_history_by_sequence`] |
//! | `validate_get_lp_history_params` | [`MarketHistoryApi::validate_get_lp_history_params`] |
//!
//! `app-core`'s `HistoryApi` declares the same method names but cannot reach
//! this plugin's indices; the bodies live here, next to the data, and
//! `HistoryApi` can delegate to [`MarketHistoryApi`] once the plugin is
//! registered.
//!
//! # Deliberate differences
//!
//! - `get_market_history` returns the objects themselves rather than their
//!   JSON form, which the eventual API layer renders with `to_variant`.
//! - `get_liquidity_pool_history_by_sequence` uses `boost::multi_index`'s
//!   `iterator_to` to turn a time-index iterator into a sequence-index one.
//!   The port instead remembers the stop object's id and stops when it is
//!   reached, which is the same position because both indices order the same
//!   objects.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use app_core::application::Application;
use app_core::database_api::DatabaseApiHelper;
use chain_core::database::Database;
use chain_core::helpers::TimePointSec;
use protocol::types::ids::{AssetId, LiquidityPoolId};

use crate::error::MarketHistoryError;
use crate::lp_objects::{
    LiquidityPoolHistoryIndex, LiquidityPoolHistoryObject, PoolOpTypeTimeKey, PoolTimeKey,
};
use crate::market_objects::{
    BucketIndex, BucketKey, BucketObject, HistoryIndex, HistoryKey, OrderHistoryObject,
};
use crate::plugin::MarketHistoryPlugin;

/// The C++ `history_api`, restricted to the market-history plugin's methods.
pub struct MarketHistoryApi {
    app: Application,
}

impl MarketHistoryApi {
    /// `history_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        MarketHistoryApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// Run `f` with the market-history plugin, as `get_plugin<..>(..)` does.
    fn with_plugin<R>(
        &self,
        f: impl FnOnce(&mut MarketHistoryPlugin) -> R,
    ) -> Result<R, MarketHistoryError> {
        self.app
            .with_plugin_as::<MarketHistoryPlugin, _>("market_history", f)
            .map_err(|_| MarketHistoryError::PluginNotEnabled)
    }

    /// Run `f` with the chain database.
    fn with_database<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, MarketHistoryError>,
    ) -> Result<R, MarketHistoryError> {
        self.app
            .with_chain_database(f)
            .unwrap_or(Err(MarketHistoryError::PluginNotStarted))
    }

    /// Resolve two asset names or ids, smaller id first.
    fn resolve_market(&self, asset_a: &str, asset_b: &str) -> Result<(AssetId, AssetId), MarketHistoryError> {
        let options = self.app.get_options();
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let mut a = helper.get_asset_id_from_string(asset_a)?;
            let mut b = helper.get_asset_id_from_string(asset_b)?;
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            Ok((a, b))
        })
    }

    /// `get_market_history_buckets()`: the bucket widths the plugin tracks.
    ///
    /// The C++ type is `flat_set<uint32_t>`; the workspace uses `BTreeSet`
    /// elsewhere for `flat_set`, and `FlatSet<u32>` has no `SortKey` impl.
    pub fn get_market_history_buckets(&self) -> Result<BTreeSet<u32>, MarketHistoryError> {
        self.with_plugin(|plugin| plugin.tracked_buckets().clone())
    }

    /// `get_fill_order_history(asset_a, asset_b, limit)`.
    pub fn get_fill_order_history(
        &self,
        asset_a: &str,
        asset_b: &str,
        limit: u32,
    ) -> Result<Vec<OrderHistoryObject>, MarketHistoryError> {
        // FC_ASSERT( market_hist_plugin, "Market history plugin is not enabled" ).
        self.with_plugin(|_| ())?;
        let (a, b) = self.resolve_market(asset_a, asset_b)?;
        self.with_database(|db| {
            let index = db.get_index_type::<HistoryIndex>()?;
            let hkey = HistoryKey {
                base: a,
                quote: b,
                sequence: i64::MIN,
            };
            let mut result = Vec::new();
            for (key, id) in index.indices().by_key.range(hkey..) {
                if key.base != a || key.quote != b || result.len() >= limit as usize {
                    break;
                }
                if let Some(object) = index.indices().get(*id) {
                    result.push(object.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_market_history(asset_a, asset_b, bucket_seconds, start, end)`.
    pub fn get_market_history(
        &self,
        asset_a: &str,
        asset_b: &str,
        bucket_seconds: u32,
        start: TimePointSec,
        end: TimePointSec,
    ) -> Result<Vec<BucketObject>, MarketHistoryError> {
        // FC_ASSERT( market_hist_plugin, "Market history plugin is not enabled" ).
        self.with_plugin(|_| ())?;
        let (a, b) = self.resolve_market(asset_a, asset_b)?;
        let configured_limit = self.app.get_options().api_limit_get_market_history;
        self.with_database(|db| {
            let index = db.get_index_type::<BucketIndex>()?;
            let start_key = BucketKey {
                base: a,
                quote: b,
                seconds: bucket_seconds,
                open: start,
            };
            let mut result = Vec::new();
            for (key, id) in index.indices().by_key.range(start_key..) {
                if key.open > end || result.len() >= configured_limit as usize {
                    break;
                }
                if !(key.base == a && key.quote == b && key.seconds == bucket_seconds) {
                    return Ok(result);
                }
                if let Some(object) = index.indices().get(*id) {
                    result.push(object.clone());
                }
            }
            Ok(result)
        })
    }

    /// `validate_get_lp_history_params(olimit)`.
    pub fn validate_get_lp_history_params(
        &self,
        olimit: Option<u32>,
    ) -> Result<u32, MarketHistoryError> {
        let options = self.app.get_options();
        if !options.has_market_history_plugin {
            return Err(MarketHistoryError::PluginNotEnabled);
        }
        let configured_limit = options.api_limit_get_liquidity_pool_history;
        let limit = olimit.unwrap_or(configured_limit);
        if limit > configured_limit {
            return Err(MarketHistoryError::ApiLimitExceeded { configured_limit });
        }
        if !self.app.has_chain_database() {
            return Err(MarketHistoryError::PluginNotStarted);
        }
        Ok(limit)
    }

    /// `get_liquidity_pool_history(pool_id, start, stop, olimit,
    /// operation_type)`.
    pub fn get_liquidity_pool_history(
        &self,
        pool_id: LiquidityPoolId,
        start: Option<TimePointSec>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Vec<LiquidityPoolHistoryObject>, MarketHistoryError> {
        let limit = self.validate_get_lp_history_params(olimit)?;
        let mut result = Vec::new();
        if limit == 0
            || (start.is_some() && stop.is_some() && start.unwrap() <= stop.unwrap())
        {
            return Ok(result);
        }
        self.with_database(|db| {
            let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
            if let Some(op_type) = operation_type {
                let max_time = Reverse(TimePointSec::new(u32::MAX));
                let start_bound: PoolOpTypeTimeKey = match start {
                    Some(s) => (pool_id, op_type, Reverse(s), Reverse(u64::MAX)),
                    None => (pool_id, op_type, max_time, Reverse(u64::MAX)),
                };
                let stop_bound: Option<PoolOpTypeTimeKey> = stop
                    .map(|s| (pool_id, op_type, Reverse(s), Reverse(u64::MAX)));
                for (key, id) in index.indices().by_pool_op_type_time.range(start_bound..) {
                    match &stop_bound {
                        Some(bound) => {
                            if *key >= *bound {
                                break;
                            }
                        }
                        None => {
                            if key.0 != pool_id || key.1 != op_type {
                                break;
                            }
                        }
                    }
                    if result.len() >= limit as usize {
                        break;
                    }
                    if let Some(object) = index.indices().get(*id) {
                        result.push(object.clone());
                    }
                }
            } else {
                let max_time = Reverse(TimePointSec::new(u32::MAX));
                let start_bound: PoolTimeKey = match start {
                    Some(s) => (pool_id, Reverse(s), Reverse(u64::MAX)),
                    None => (pool_id, max_time, Reverse(u64::MAX)),
                };
                let stop_bound: Option<PoolTimeKey> =
                    stop.map(|s| (pool_id, Reverse(s), Reverse(u64::MAX)));
                for (key, id) in index.indices().by_pool_time.range(start_bound..) {
                    match &stop_bound {
                        Some(bound) => {
                            if *key >= *bound {
                                break;
                            }
                        }
                        None => {
                            if key.0 != pool_id {
                                break;
                            }
                        }
                    }
                    if result.len() >= limit as usize {
                        break;
                    }
                    if let Some(object) = index.indices().get(*id) {
                        result.push(object.clone());
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_liquidity_pool_history_by_sequence(pool_id, start, stop, olimit,
    /// operation_type)`.
    pub fn get_liquidity_pool_history_by_sequence(
        &self,
        pool_id: LiquidityPoolId,
        start: Option<u64>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Vec<LiquidityPoolHistoryObject>, MarketHistoryError> {
        let limit = self.validate_get_lp_history_params(olimit)?;
        let mut result = Vec::new();
        if limit == 0 {
            return Ok(result);
        }
        self.with_database(|db| {
            let index = db.get_index_type::<LiquidityPoolHistoryIndex>()?;
            if let Some(op_type) = operation_type {
                // The sequence index, newest first.
                let max_seq = Reverse(u64::MAX);
                let start_bound = match start {
                    Some(s) => (pool_id, op_type, Reverse(s)),
                    None => (pool_id, op_type, max_seq),
                };
                let first = index
                    .indices()
                    .by_pool_op_type_seq
                    .range(start_bound..)
                    .next()
                    .map(|(key, id)| (*key, *id));
                let Some((first_key, first_id)) = first else {
                    return Ok(result);
                };
                if first_key.0 != pool_id || first_key.1 != op_type {
                    return Ok(result);
                }
                let first_object = index.indices().get(first_id).expect("indexed history");
                if let Some(stop) = stop {
                    if first_object.time <= stop {
                        return Ok(result);
                    }
                }
                // The C++ `iterator_to` position: the same object in the
                // time index.
                let stop_id = match stop {
                    Some(s) => index
                        .indices()
                        .by_pool_op_type_time
                        .range((pool_id, op_type, Reverse(s), Reverse(u64::MAX))..)
                        .next()
                        .map(|(_, id)| *id),
                    None => None,
                };
                for (key, id) in index.indices().by_pool_op_type_seq.range(start_bound..) {
                    if key.0 != pool_id || key.1 != op_type {
                        break;
                    }
                    if Some(*id) == stop_id {
                        break;
                    }
                    if result.len() >= limit as usize {
                        break;
                    }
                    if let Some(object) = index.indices().get(*id) {
                        result.push(object.clone());
                    }
                }
            } else {
                let max_seq = Reverse(u64::MAX);
                let start_bound = match start {
                    Some(s) => (pool_id, Reverse(s)),
                    None => (pool_id, max_seq),
                };
                let first = index
                    .indices()
                    .by_pool_seq
                    .range(start_bound..)
                    .next()
                    .map(|(key, id)| (*key, *id));
                let Some((first_key, first_id)) = first else {
                    return Ok(result);
                };
                if first_key.0 != pool_id {
                    return Ok(result);
                }
                let first_object = index.indices().get(first_id).expect("indexed history");
                if let Some(stop) = stop {
                    if first_object.time <= stop {
                        return Ok(result);
                    }
                }
                let stop_id = match stop {
                    Some(s) => index
                        .indices()
                        .by_pool_time
                        .range((pool_id, Reverse(s), Reverse(u64::MAX))..)
                        .next()
                        .map(|(_, id)| *id),
                    None => None,
                };
                for (key, id) in index.indices().by_pool_seq.range(start_bound..) {
                    if key.0 != pool_id {
                        break;
                    }
                    if Some(*id) == stop_id {
                        break;
                    }
                    if result.len() >= limit as usize {
                        break;
                    }
                    if let Some(object) = index.indices().get(*id) {
                        result.push(object.clone());
                    }
                }
            }
            Ok(result)
        })
    }

    /// The tracked bucket widths as a set.
    pub fn tracked_buckets(&self) -> Result<BTreeSet<u32>, MarketHistoryError> {
        self.with_plugin(|plugin| plugin.tracked_buckets().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::config_util::OptionsMap;
    use chain_core::history::OperationHistoryObject;
    use protocol::asset::asset::{Asset, Price};
    use protocol::asset::market::FillOrderOperation;
    use protocol::core::operations::Operation;
    use protocol::types::object_id::ObjectIdType;
    use util_misc::program_options::{parse_command_line, OptionsDescription};

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    /// An application with the plugin registered and initialized, as the
    /// node's startup does (without opening a database on disk).
    fn initialized_app(name: &str, args: &[&str]) -> Application {
        let dir = std::env::temp_dir().join(format!(
            "plugin-market-history-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app = Application::new();
        app.register_plugin(Box::new(MarketHistoryPlugin::new(&app)), true)
            .unwrap();
        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        app.set_program_options(&mut cli, &mut cfg);
        let argv: Vec<String> = std::iter::once("prog".to_string())
            .chain(args.iter().map(|arg| arg.to_string()))
            .collect();
        let options = OptionsMap::with_command_line(parse_command_line(&argv, &cli).unwrap());
        app.initialize(&dir, options).unwrap();
        app
    }

    fn create_assets(app: &Application) {
        app.with_chain_database_mut(|db| {
            for symbol in ["AAA", "BBB"] {
                db.create::<chain_core::asset::AssetObject, _>(
                    |asset_object: &mut chain_core::asset::AssetObject| {
                        asset_object.symbol = symbol.to_string();
                    },
                )
                .unwrap();
            }
        })
        .unwrap();
    }

    fn process_fill(app: &Application, time: u32, pays: i64) {
        let mut op = OperationHistoryObject::default();
        op.op = Operation::FillOrder(FillOrderOperation {
            pays: Asset::new(pays, asset(0)),
            receives: Asset::new(pays / 2, asset(1)),
            fill_price: Price::new(Asset::new(2, asset(0)), Asset::new(1, asset(1))),
            is_maker: true,
            ..FillOrderOperation::default()
        });
        app.with_plugin_as::<MarketHistoryPlugin, _>("market_history", |plugin| {
            let mut meta = None;
            app.with_chain_database_mut(|db| {
                plugin
                    .process_operation(db, TimePointSec::new(time), &op, &mut meta)
                    .unwrap();
            })
            .unwrap();
        })
        .unwrap();
    }

    fn make_lp_history(app: &Application, pool: LiquidityPoolId) {
        app.with_chain_database_mut(|db| {
            for index in 1..=5u64 {
                db.create::<LiquidityPoolHistoryObject, _>(
                    |history: &mut LiquidityPoolHistoryObject| {
                        history.pool = pool;
                        history.sequence = index;
                        history.time = TimePointSec::new(100 * index as u32);
                        history.op_type = index as i64 % 2;
                    },
                )
                .unwrap();
            }
        })
        .unwrap();
    }

    #[test]
    fn buckets_require_the_plugin() {
        let app = Application::new();
        let api = MarketHistoryApi::new(&app);
        assert!(matches!(
            api.get_market_history_buckets(),
            Err(MarketHistoryError::PluginNotEnabled)
        ));
        assert!(matches!(
            api.get_fill_order_history("AAA", "BBB", 10),
            Err(MarketHistoryError::PluginNotEnabled)
        ));
    }

    #[test]
    fn buckets_come_from_the_plugin() {
        let app = initialized_app("buckets", &["--bucket-size", "[60,120]"]);
        let api = MarketHistoryApi::new(&app);
        assert_eq!(
            api.get_market_history_buckets().unwrap(),
            BTreeSet::from([60, 120])
        );
        assert_eq!(api.tracked_buckets().unwrap(), BTreeSet::from([60, 120]));
    }

    #[test]
    fn fill_order_history_pages_by_market_and_limit() {
        let app = initialized_app("fill-history", &["--bucket-size", "[]"]);
        create_assets(&app);
        for time in [60, 120, 180, 240] {
            process_fill(&app, time, 100);
        }
        let api = MarketHistoryApi::new(&app);
        let all = api.get_fill_order_history("AAA", "BBB", 10).unwrap();
        assert_eq!(all.len(), 4);
        let sequences: Vec<_> = all.iter().map(|object| object.key.sequence).collect();
        assert_eq!(sequences, vec![-3, -2, -1, 0], "oldest first");
        // The market is normalized, so the reversed names give the same list.
        let reversed = api.get_fill_order_history("BBB", "AAA", 10).unwrap();
        assert_eq!(reversed.len(), 4);
        let limited = api.get_fill_order_history("AAA", "BBB", 2).unwrap();
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].key.sequence, -3);
    }

    #[test]
    fn market_history_range_selects_buckets() {
        let app = initialized_app("market-history", &["--bucket-size", "[60]"]);
        create_assets(&app);
        process_fill(&app, 60, 100);
        process_fill(&app, 120, 100);
        let api = MarketHistoryApi::new(&app);

        let all = api
            .get_market_history(
                "AAA",
                "BBB",
                60,
                TimePointSec::new(0),
                TimePointSec::new(1000),
            )
            .unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key.open, TimePointSec::new(60));
        assert_eq!(all[1].key.open, TimePointSec::new(120));
        assert_eq!(all[0].base_volume, 100);

        let early = api
            .get_market_history(
                "AAA",
                "BBB",
                60,
                TimePointSec::new(0),
                TimePointSec::new(100),
            )
            .unwrap();
        assert_eq!(early.len(), 1);

        let from_120 = api
            .get_market_history(
                "AAA",
                "BBB",
                60,
                TimePointSec::new(120),
                TimePointSec::new(1000),
            )
            .unwrap();
        assert_eq!(from_120.len(), 1);
        assert_eq!(from_120[0].key.open, TimePointSec::new(120));

        let wrong_bucket = api
            .get_market_history(
                "AAA",
                "BBB",
                120,
                TimePointSec::new(0),
                TimePointSec::new(1000),
            )
            .unwrap();
        assert!(wrong_bucket.is_empty());
    }

    #[test]
    fn lp_history_reads_by_time() {
        let app = initialized_app("lp-history", &[]);
        let pool = LiquidityPoolId::new(2).unwrap();
        make_lp_history(&app, pool);
        let api = MarketHistoryApi::new(&app);

        let all = api
            .get_liquidity_pool_history(pool, None, None, None, None)
            .unwrap();
        assert_eq!(all.len(), 5);
        let sequences: Vec<_> = all.iter().map(|object| object.sequence).collect();
        assert_eq!(sequences, vec![5, 4, 3, 2, 1], "newest first");

        let odd = api
            .get_liquidity_pool_history(pool, None, None, None, Some(1))
            .unwrap();
        // op_type is index % 2: sequences 1, 3 and 5 have type 1.
        assert_eq!(odd.len(), 3);
        assert!(odd.iter().all(|object| object.op_type == 1));

        // start is the newer bound and stop the older one: from time 450
        // down to (excluding) time 150, i.e. sequences 4, 3, 2.
        let window = api
            .get_liquidity_pool_history(
                pool,
                Some(TimePointSec::new(450)),
                Some(TimePointSec::new(150)),
                None,
                None,
            )
            .unwrap();
        assert_eq!(window.iter().map(|o| o.sequence).collect::<Vec<_>>(), vec![4, 3, 2]);

        let limit = api
            .get_liquidity_pool_history(pool, None, None, Some(2), None)
            .unwrap();
        assert_eq!(limit.len(), 2);

        let configured = app.get_options().api_limit_get_liquidity_pool_history;
        assert!(matches!(
            api.get_liquidity_pool_history(pool, None, None, Some(configured + 1), None),
            Err(MarketHistoryError::ApiLimitExceeded { .. })
        ));

        // start <= stop is rejected up front.
        let empty = api
            .get_liquidity_pool_history(
                pool,
                Some(TimePointSec::new(10)),
                Some(TimePointSec::new(20)),
                None,
                None,
            )
            .unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn lp_history_reads_by_sequence() {
        let app = initialized_app("lp-sequence", &[]);
        let pool = LiquidityPoolId::new(2).unwrap();
        make_lp_history(&app, pool);
        let api = MarketHistoryApi::new(&app);

        let all = api
            .get_liquidity_pool_history_by_sequence(pool, None, None, None, None)
            .unwrap();
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].sequence, 5);

        let from_4 = api
            .get_liquidity_pool_history_by_sequence(pool, Some(4), None, None, None)
            .unwrap();
        assert_eq!(from_4.iter().map(|o| o.sequence).collect::<Vec<_>>(), vec![4, 3, 2, 1]);

        let limited = api
            .get_liquidity_pool_history_by_sequence(pool, None, None, Some(2), None)
            .unwrap();
        assert_eq!(limited.iter().map(|o| o.sequence).collect::<Vec<_>>(), vec![5, 4]);

        let odd = api
            .get_liquidity_pool_history_by_sequence(pool, None, None, None, Some(1))
            .unwrap();
        assert_eq!(odd.iter().map(|o| o.sequence).collect::<Vec<_>>(), vec![5, 3, 1]);

        // stop at time 350: entries newer than it.
        let stopped = api
            .get_liquidity_pool_history_by_sequence(
                pool,
                None,
                Some(TimePointSec::new(350)),
                None,
                None,
            )
            .unwrap();
        assert_eq!(stopped.iter().map(|o| o.sequence).collect::<Vec<_>>(), vec![5, 4]);
    }

    #[test]
    fn unknown_assets_are_an_error() {
        let app = initialized_app("unknown-assets", &[]);
        let api = MarketHistoryApi::new(&app);
        assert!(api
            .get_market_history(
                "missing",
                "BBB",
                60,
                TimePointSec::new(0),
                TimePointSec::new(1000)
            )
            .is_err());
    }

    #[test]
    fn object_ids_keep_their_market_type() {
        let key = ObjectIdType::new(5, 0, 1).unwrap();
        assert_eq!(key.to_string(), "5.0.1");
        assert_eq!(asset(0).to_string(), "1.3.0");
    }
}
