//! Port of `libraries/app/include/graphene/app/database_api.hpp`,
//! `libraries/app/database_api.cpp`, `database_api_helper.hxx`,
//! `database_api_impl.hxx` and `get_config.cpp`.
//!
//! [`DatabaseApi`] is the C++ `database_api`: the read-only RPC surface over
//! the chain database. [`DatabaseApiHelper`] is `database_api_helper`, the
//! name/ID lookup shared by the API classes (and the `history_api`,
//! `asset_api`, `orders_api` and `custom_operations_api` in [`crate::api`]).
//!
//! The C++ splits the class into `database_api` (the reflected shell) and
//! `database_api_impl` (`std::shared_ptr`); here both are one type, because
//! Rust needs no pimpl.
//!
//! ## Deliberate differences
//!
//! - Exceptions become [`ApiError`] values: `FC_ASSERT` failures are
//!   [`ApiError::Assert`] and the chain exceptions keep their
//!   [`ChainError`] variants.
//! - The C++ holds `database&` and `const application_options*`. Rust cannot
//!   keep a reference into the `RefCell` that owns the database, so
//!   [`DatabaseApi`] holds the [`Application`] and looks the database up on
//!   each call. A missing database is an assert, as dereferencing the C++
//!   pointer would be.
//! - The subscription callbacks are `Rc<dyn Fn(&Variant)>` instead of
//!   `std::function`. `Application::dispatch_notifications` drains
//!   `chain-core`'s recorded object/block notifications and delivers them to
//!   every live `DatabaseApi`, playing the role of C++'s `signals2`
//!   connections (`handle_object_changed` is public for direct delivery).
//! - `get_objects` and friends subscribe through the same filter state and
//!   receive notifications once `dispatch_notifications` runs.
//! - `_app_options` is read from the application at construction time; the
//!   C++ keeps a pointer that sees later changes. [`DatabaseApi::set_options`]
//!   copies a new snapshot in when a test or program changes them.
//! - The index-backed plugin features (market history, api-helper-indexes,
//!   grouped orders, custom operations, elasticsearch) live in the plugin
//!   crates. They register source traits on the application
//!   ([`MarketHistorySource`], `AccountHistorySource`,
//!   `ApiHelperIndexesSource`) or are dispatched by `node-witness`'s plugin
//!   API sets; direct calls with only the plugin flag set fall back to the
//!   C++ "plugin is not enabled" assert or a traceable
//!   [`ApiError::NotImplemented`].
//! - `boost::signals2` and `fc::async` delivery are not ported: callbacks are
//!   invoked synchronously by [`crate::application::Application::dispatch_notifications`]
//!   on the calling thread; the module documents where the C++ posts a task.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// A simple block-header cache keyed by block number.
/// Block headers are immutable once written, so caching them is safe.
/// The cache is bounded to avoid unbounded memory growth.
const BLOCK_HEADER_CACHE_CAPACITY: usize = 1024;

use chain_core::account::{
    AccountBalanceIndex, AccountIndex, AccountMemberIndex, AccountStatisticsIndex,
    AccountStatisticsObject, AccountObject, BalancesByAccountIndex,
};
use chain_core::asset::{AssetIndex, AssetObject};
use chain_core::balance::BalanceIndex;
use chain_core::database::{ChainError, Database};
use chain_core::db_getter::RejectedPredicateMap;
use chain_core::hardfork::{hardfork_core_584_time, must_ignore_custom_op_reqd_auths};
use chain_core::defi::{CreditDealIndex, CreditOfferIndex, SametFundIndex};
use chain_core::governance::{CommitteeMemberIndex, WorkerIndex, WitnessIndex};
use chain_core::helpers::{ShareType, TimePointSec};
use chain_core::history::{AccountHistoryIndex, OperationHistoryIndex};
use chain_core::htlc::{HtlcIndex, HtlcObject};
use chain_core::market::{
    CallOrderIndex, CollateralBidIndex, ForceSettlementIndex, LimitOrderIndex, PriceOrd,
};
use chain_core::misc::BlindedBalanceIndex;
use chain_core::prelude::{
    AbstractObject, GenericIndex, IndexError, MultiIndex, Object, SecondaryIndex,
};
use chain_core::proposal::ProposalIndex;
use chain_core::ticket::TicketIndex;
use chain_core::vesting::{VestingBalanceIndex, VestingBalanceObject};
use chain_core::withdraw_permission::WithdrawPermissionIndex;

use fc_base::bloom_filter::{BloomFilter, BloomParameters};
use fc_base::exception::Exception;
use fc_base::variant::{check_max_depth, FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use fc_io::raw;

use protocol::asset::asset::{Asset, Price};
use protocol::auth::authority::Authority;
use protocol::auth::compat::{FlatSet, PublicKey};
use protocol::types::address::Address;
use protocol::types::pts_address::PtsAddress;
use protocol::auth::vote::{VoteIdType, VoteType};
use protocol::core::block::{SignedBlock, SignedBlockHeader};
use protocol::core::operations::Operation;
use protocol::core::transaction::{ProcessedTransaction, SignedTransaction, Transaction};
use protocol::types::hash_types::{ChainIdType, TransactionIdType};
use protocol::types::ids::{
    AccountId, AssetId, BalanceId, CallOrderId, CommitteeMemberId, CreditDealId, OperationHistoryId,
    CreditOfferId, ForceSettlementId, HtlcId, LimitOrderId, ProposalId, SametFundId,
    TicketId, VestingBalanceId, WitnessId, WithdrawPermissionId, WorkerId,
    LiquidityPoolId,
};
use protocol::types::object_id::{ObjectIdKind, ObjectIdType};

use crate::api_objects::{
    ExtendedAssetObject, ExtendedLiquidityPoolObject, FullAccount, MarketTrade, MarketTicker,
    MarketVolume, MaybeSignedBlockHeader, Order, OrderBook,
};
use crate::application::Application;
use crate::config_util::GRAPHENE_MAX_NESTED_OBJECTS;

/// A failure of an API method.
#[derive(Debug)]
pub enum ApiError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// A chain exception.
    Chain(ChainError),
    /// An object database index error.
    Index(IndexError),
    /// A variant conversion error.
    Variant(VariantError),
    /// An `fc::exception` from the protocol library.
    Exception(Exception),
    /// An object id could not be parsed.
    ObjectId(protocol::types::object_id::ObjectIdError),
    /// A feature that a plugin (or a later wave) provides.
    NotImplemented(&'static str),
}

impl ApiError {
    /// An assert failure with a message.
    pub fn assert(message: impl Into<String>) -> Self {
        ApiError::Assert(message.into())
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Assert(message) => write!(f, "assert_exception: {message}"),
            ApiError::Chain(error) => write!(f, "{error}"),
            ApiError::Index(error) => write!(f, "index error: {error}"),
            ApiError::Variant(error) => write!(f, "variant error: {error:?}"),
            ApiError::Exception(error) => write!(f, "{error}"),
            ApiError::ObjectId(error) => write!(f, "object id error: {error}"),
            ApiError::NotImplemented(what) => write!(f, "not implemented: {what}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<ChainError> for ApiError {
    fn from(error: ChainError) -> Self {
        ApiError::Chain(error)
    }
}

impl From<IndexError> for ApiError {
    fn from(error: IndexError) -> Self {
        ApiError::Index(error)
    }
}

impl From<VariantError> for ApiError {
    fn from(error: VariantError) -> Self {
        ApiError::Variant(error)
    }
}

impl From<Exception> for ApiError {
    fn from(error: Exception) -> Self {
        ApiError::Exception(error)
    }
}

impl From<fc_io::raw_fwd::Error> for ApiError {
    fn from(error: fc_io::raw_fwd::Error) -> Self {
        ApiError::Chain(ChainError::Pack(error))
    }
}

impl From<protocol::types::object_id::ObjectIdError> for ApiError {
    fn from(error: protocol::types::object_id::ObjectIdError) -> Self {
        ApiError::ObjectId(error)
    }
}

/// The C++ `database_api_helper`: name/ID lookup on the database.
///
/// The C++ makes the API classes derive from it. Rust has no inheritance, so
/// it is a value carrying a database reference and the API options; the API
/// types build one per call.
#[derive(Clone, Copy)]
pub struct DatabaseApiHelper<'a> {
    /// `_db`.
    pub db: &'a Database,
    /// `_app_options`.
    pub app_options: Option<&'a ApplicationOptions>,
}

impl<'a> DatabaseApiHelper<'a> {
    /// `database_api_helper(db, app_options)`.
    pub fn new(db: &'a Database, app_options: Option<&'a ApplicationOptions>) -> Self {
        DatabaseApiHelper { db, app_options }
    }

    /// `get_account_from_string(name_or_id, throw_if_not_found)`.
    pub fn get_account_from_string(
        &self,
        name_or_id: &str,
        throw_if_not_found: bool,
    ) -> Result<Option<AccountObject>, ApiError> {
        if name_or_id.is_empty() {
            if throw_if_not_found {
                return Err(ApiError::assert("no such account"));
            }
            return Ok(None);
        }
        let account = if name_or_id.as_bytes()[0].is_ascii_digit() {
            let id = AccountId::parse(name_or_id)?;
            self.db.find::<AccountObject>(id.to_object_id())?.cloned()
        } else {
            let index = self.db.get_index_type::<AccountIndex>()?;
            index
                .indices()
                .by_name
                .find(&name_or_id.to_string())
                .and_then(|id| index.indices().get(*id))
                .cloned()
        };
        if throw_if_not_found && account.is_none() {
            return Err(ApiError::assert("no such account"));
        }
        Ok(account)
    }

    /// `get_account_from_string(name_or_id)` that only needs the id.
    pub fn get_account_id_from_string(&self, name_or_id: &str) -> Result<AccountId, ApiError> {
        Ok(self
            .get_account_from_string(name_or_id, true)?
            .expect("a throwing lookup returns an account")
            .get_id())
    }

    /// `get_asset_from_string(symbol_or_id, throw_if_not_found)`.
    pub fn get_asset_from_string(
        &self,
        symbol_or_id: &str,
        throw_if_not_found: bool,
    ) -> Result<Option<AssetObject>, ApiError> {
        if symbol_or_id.is_empty() {
            if throw_if_not_found {
                return Err(ApiError::assert("no such asset"));
            }
            return Ok(None);
        }
        let asset = if symbol_or_id.as_bytes()[0].is_ascii_digit() {
            let id = AssetId::parse(symbol_or_id)?;
            self.db.find::<AssetObject>(id.to_object_id())?.cloned()
        } else {
            let index = self.db.get_index_type::<AssetIndex>()?;
            index
                .indices()
                .by_symbol
                .find(&symbol_or_id.to_string())
                .and_then(|id| index.indices().get(*id))
                .cloned()
        };
        if throw_if_not_found && asset.is_none() {
            return Err(ApiError::assert("no such asset"));
        }
        Ok(asset)
    }

    /// `get_asset_from_string(symbol_or_id)` that only needs the id.
    pub fn get_asset_id_from_string(&self, symbol_or_id: &str) -> Result<AssetId, ApiError> {
        Ok(self
            .get_asset_from_string(symbol_or_id, true)?
            .expect("a throwing lookup returns an asset")
            .get_id())
    }

    /// `get_objects_by_x`: a prefix range of an ordered index, from
    /// `start_id` (or the first id), capped by the API limit.
    ///
    /// `store` selects the index, `lower` builds the range's start key from
    /// the requested start id, and `belongs` says whether a key is still in
    /// the prefix (the C++ `upper_itr` bound). The C++ template is
    /// `get_objects_by_x<OBJ_TYPE, OBJ_ID_TYPE, INDEX_TYPE, T, X...>`; the
    /// closures carry the `X...` prefix.
    pub fn get_objects_by_x<T, ID, K, I>(
        &self,
        app_opt_member: fn(&ApplicationOptions) -> u32,
        index: &GenericIndex<T, I>,
        olimit: Option<u32>,
        ostart_id: Option<ID>,
        store: impl for<'x> Fn(&'x I) -> &'x chain_core::prelude::OrderedUnique<K, ObjectIdType>,
        lower: impl Fn(ID) -> K,
        belongs: impl Fn(&K) -> bool,
    ) -> Result<Vec<T>, ApiError>
    where
        T: chain_core::prelude::Object + chain_core::prelude::ObjectType + Clone,
        ID: Copy + Default,
        K: Ord,
        I: MultiIndex<T> + Default + ::std::any::Any,
    {
        let Some(app_options) = self.app_options else {
            return Err(ApiError::assert("Internal error"));
        };
        let configured_limit = app_opt_member(app_options);
        let limit = olimit.unwrap_or(configured_limit);
        if u64::from(limit) > u64::from(configured_limit) {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }

        let start_obj_id = ostart_id.unwrap_or_default();
        let mut results = Vec::new();
        results.reserve(limit as usize);
        for (key, id) in store(index.indices()).range(lower(start_obj_id)..) {
            if !belongs(key) || results.len() >= limit as usize {
                break;
            }
            if let Some(obj) = index.indices().get(*id) {
                results.push((*obj).clone());
            }
        }
        Ok(results)
    }
}

/// `application_options`, from [`crate::application`].
pub use crate::application::ApplicationOptions;

/// The C++ `database_api`.
pub struct DatabaseApi {
    /// `_app`, the source of the database and the options.
    app: Application,
    /// `_app_options`, as of construction (see the module note).
    app_options: RefCell<ApplicationOptions>,
    /// The subscription state of `database_api_impl`.
    subscriptions: Rc<RefCell<Subscriptions>>,
    /// Cached block headers, keyed by block number.
    /// Entries are valid for the lifetime of the `DatabaseApi`; block headers
    /// are immutable once written. The cache is bounded.
    /// We store the raw `SignedBlock` and rebuild the `MaybeSignedBlockHeader`
    /// wrapper on retrieval, so the signature preference is always respected.
    block_header_cache: Rc<RefCell<BTreeMap<u32, protocol::core::block::SignedBlock>>>,
}

/// The subscription members of `database_api_impl`.
pub struct Subscriptions {
    /// `_notify_remove_create`.
    pub notify_remove_create: bool,
    /// `_enabled_auto_subscription`.
    pub enabled_auto_subscription: bool,
    /// `_subscribe_filter`.
    pub subscribe_filter: BloomFilter,
    /// `_subscribed_accounts`.
    pub subscribed_accounts: BTreeSet<AccountId>,
    /// `_subscribe_callback`.
    pub subscribe_callback: Option<Rc<dyn Fn(&Variant)>>,
    /// `_pending_trx_callback`.
    pub pending_trx_callback: Option<Rc<dyn Fn(&Variant)>>,
    /// `_block_applied_callback`.
    pub block_applied_callback: Option<Rc<dyn Fn(&Variant)>>,
    /// `_market_subscriptions`.
    pub market_subscriptions: BTreeMap<(AssetId, AssetId), Rc<dyn Fn(&Variant)>>,
}

impl Default for Subscriptions {
    fn default() -> Self {
        Subscriptions {
            notify_remove_create: false,
            enabled_auto_subscription: true,
            subscribe_filter: new_subscribe_filter(),
            subscribed_accounts: BTreeSet::new(),
            subscribe_callback: None,
            pending_trx_callback: None,
            block_applied_callback: None,
            market_subscriptions: BTreeMap::new(),
        }
    }
}

/// `static fc::bloom_parameters param(10000, 1.0/100, 1024*8*8*2)`.
fn new_subscribe_filter() -> BloomFilter {
    let parameters = BloomParameters::new(10000, 1.0 / 100.0, 1024 * 8 * 8 * 2);
    BloomFilter::from_parameters(&parameters)
}

/// The helper-index query that `database_api::get_next_object_id` uses when
/// `api_helper_indexes` is enabled.
pub trait ApiHelperIndexesSource {
    fn get_next_object_id(&self, space_id: u8, type_id: u8) -> Result<ObjectIdType, ApiError>;
}

/// The account-history query that `history_api` needs when the
/// `elasticsearch` plugin replaces the in-memory history index.
pub trait AccountHistorySource {
    /// `history_api::get_account_history` over the plugin's documents.
    fn get_account_history(
        &self,
        account: AccountId,
        stop: OperationHistoryId,
        limit: u64,
        start: OperationHistoryId,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError>;
}

/// The market-history queries that `database_api` needs from the
/// `market_history` plugin.
///
/// The C++ `database_api` reads the plugin's indices directly (it includes the
/// plugin header). In the port the plugin is a higher crate, so it implements
/// this trait and registers it on the application; `database_api` stays below
/// it. The plugin owns the index objects and the symbol lookup.
pub trait MarketHistorySource {
    /// `get_ticker(base, quote)`.
    fn get_ticker(&self, base: &str, quote: &str) -> Result<MarketTicker, ApiError>;
    /// `get_24_volume(base, quote)`.
    fn get_24_volume(&self, base: &str, quote: &str) -> Result<MarketVolume, ApiError>;
    /// `get_top_markets(limit)`: the limit is already checked.
    fn get_top_markets(&self, limit: u32) -> Vec<MarketTicker>;
    /// `get_trade_history(base, quote, start, stop, limit)`.
    fn get_trade_history(
        &self,
        base: &str,
        quote: &str,
        start: TimePointSec,
        stop: TimePointSec,
        limit: u32,
    ) -> Vec<MarketTrade>;
    /// `get_trade_history_by_sequence(base, quote, start, stop, limit)`.
    fn get_trade_history_by_sequence(
        &self,
        base: &str,
        quote: &str,
        start: i64,
        stop: TimePointSec,
        limit: u32,
    ) -> Vec<MarketTrade>;

    /// `history_api::get_market_history_buckets()`.
    fn get_market_history_buckets(&self) -> Result<Variant, ApiError> {
        Err(ApiError::NotImplemented("get_market_history_buckets"))
    }
    /// `history_api::get_fill_order_history(a, b, limit)`.
    fn get_fill_order_history(&self, _a: &str, _b: &str, _limit: u32) -> Result<Variant, ApiError> {
        Err(ApiError::NotImplemented("get_fill_order_history"))
    }
    /// `history_api::get_market_history(a, b, bucket_seconds, start, end)`.
    fn get_market_history(
        &self,
        _a: &str,
        _b: &str,
        _bucket_seconds: u32,
        _start: TimePointSec,
        _end: TimePointSec,
    ) -> Result<Variant, ApiError> {
        Err(ApiError::NotImplemented("get_market_history"))
    }
    /// `history_api::get_liquidity_pool_history(pool_id, start, stop, limit, operation_type)`.
    fn get_liquidity_pool_history(
        &self,
        _pool_id: LiquidityPoolId,
        _start: Option<TimePointSec>,
        _stop: Option<TimePointSec>,
        _olimit: Option<u32>,
        _operation_type: Option<i64>,
    ) -> Result<Variant, ApiError> {
        Err(ApiError::NotImplemented("get_liquidity_pool_history"))
    }
    /// `history_api::get_liquidity_pool_history_by_sequence(pool_id, start, stop, limit, operation_type)`.
    fn get_liquidity_pool_history_by_sequence(
        &self,
        _pool_id: LiquidityPoolId,
        _start: Option<u64>,
        _stop: Option<TimePointSec>,
        _olimit: Option<u32>,
        _operation_type: Option<i64>,
    ) -> Result<Variant, ApiError> {
        Err(ApiError::NotImplemented("get_liquidity_pool_history_by_sequence"))
    }

    /// The `liquidity_pool_ticker_object` of a pool, for
    /// `database_api::extend_liquidity_pool`.
    fn get_liquidity_pool_ticker(
        &self,
        _pool_id: LiquidityPoolId,
    ) -> Result<Option<Variant>, ApiError> {
        Ok(None)
    }
}

impl DatabaseApi {
    /// `database_api(db, app_options)` through an application.
    pub fn new(app: &Application) -> Self {
        let app_options = app.get_options();
        Self::with_subscriptions(app, Rc::new(RefCell::new(Subscriptions::default())))
    }

    /// Wrap an already-created subscription state without registering it
    /// again (used by [`dispatch_notifications`]).
    fn with_subscriptions(app: &Application, subscriptions: Rc<RefCell<Subscriptions>>) -> Self {
        let api = DatabaseApi {
            app: app.clone(),
            app_options: RefCell::new(app.get_options()),
            subscriptions,
            block_header_cache: Rc::new(RefCell::new(BTreeMap::new())),
        };
        app.register_subscriptions(&api.subscriptions);
        api
    }

    /// Deliver the database's recorded notifications to all registered
    /// subscription states, once per block, as C++'s signals do.
    pub fn dispatch_notifications(app: &Application) {
        let Some(notifications) =
            app.with_chain_database_mut(|db| db.take_notifications())
        else {
            return;
        };
        Self::dispatch_notification_slice(app, &notifications);
    }

    /// Deliver an already-drained notification slice to every registered
    /// `database_api` subscription state.
    pub fn dispatch_notification_slice(
        app: &Application,
        notifications: &[chain_core::db_notify::Notification],
    ) {
        let sinks = app.subscription_sinks();
        for notification in notifications {
            for subs in &sinks {
                let api = DatabaseApi {
                    app: app.clone(),
                    app_options: RefCell::new(app.get_options()),
                    subscriptions: Rc::clone(subs),
                };
                let _ = match notification {
                    chain_core::db_notify::Notification::NewObjects(ids, accounts) => {
                        api.on_objects_new(ids, accounts)
                    }
                    chain_core::db_notify::Notification::ChangedObjects(ids, accounts) => {
                        api.on_objects_changed(ids, accounts)
                    }
                    chain_core::db_notify::Notification::RemovedObjects(ids, accounts) => {
                        let objs: Vec<Option<&dyn Object>> = vec![None; ids.len()];
                        api.on_objects_removed(ids, &objs, accounts)
                    }
                    chain_core::db_notify::Notification::AppliedBlock(_) => {
                        api.on_applied_block()
                    }
                    chain_core::db_notify::Notification::PendingTransaction(trx) => {
                        if let Some(callback) =
                            subs.borrow().pending_trx_callback.clone()
                        {
                            match trx.to_variant(GRAPHENE_MAX_NESTED_OBJECTS) {
                                Ok(value) => callback(&value),
                                Err(_) => {}
                            }
                        }
                        Ok(())
                    }
                };
            }
        }
    }

    /// The C++ `database_api(db, app_options)` with explicit options, for a
    /// caller that has a database outside an application.
    pub fn with_options(app: &Application, app_options: ApplicationOptions) -> Self {
        let subscriptions = Rc::new(RefCell::new(Subscriptions::default()));
        let api = DatabaseApi {
            app: app.clone(),
            app_options: RefCell::new(app_options),
            subscriptions,
            block_header_cache: Rc::new(RefCell::new(BTreeMap::new())),
        };
        app.register_subscriptions(&api.subscriptions);
        api
    }

    /// Replace the options snapshot (`_app_options` points at new options).
    pub fn set_options(&self, options: ApplicationOptions) {
        *self.app_options.borrow_mut() = options;
    }

    /// The current options snapshot.
    pub fn options(&self) -> ApplicationOptions {
        *self.app_options.borrow()
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// Run `f` with the chain database.
    pub fn with_database<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        self.app
            .with_chain_database(f)
            .unwrap_or_else(|| Err(ApiError::assert("chain database is not operational")))
    }

    /// Run `f` with the chain database mutably.
    pub fn with_database_mut<R>(
        &self,
        f: impl FnOnce(&mut Database) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        self.app
            .with_chain_database_mut(f)
            .unwrap_or_else(|| Err(ApiError::assert("chain database is not operational")))
    }

    ////////////////////////////////////////////////
    // Subscription state
    ////////////////////////////////////////////////

    /// `get_whether_to_subscribe(subscribe)`.
    pub fn get_whether_to_subscribe(&self, subscribe: Option<bool>) -> bool {
        let subscriptions = self.subscriptions.borrow();
        if subscriptions.subscribe_callback.is_none() {
            return false;
        }
        match subscribe {
            Some(value) => value,
            None => subscriptions.enabled_auto_subscription,
        }
    }

    /// `get_subscription_key(item)`: `fc::raw::pack(object_id_type)`.
    pub fn get_subscription_key(item: ObjectIdType) -> Vec<u8> {
        raw::pack(&item).expect("an object id packs")
    }

    /// `subscribe_to_item(item)`.
    pub fn subscribe_to_item(&self, item: ObjectIdType) {
        let mut subscriptions = self.subscriptions.borrow_mut();
        if subscriptions.subscribe_callback.is_none() {
            return;
        }
        let key = Self::get_subscription_key(item);
        if !subscriptions.subscribe_filter.contains_bytes(&key) {
            subscriptions.subscribe_filter.insert_bytes(&key);
        }
    }

    /// `is_subscribed_to_item(item)`.
    pub fn is_subscribed_to_item(&self, item: ObjectIdType) -> bool {
        let subscriptions = self.subscriptions.borrow();
        if subscriptions.subscribe_callback.is_none() {
            return false;
        }
        let key = Self::get_subscription_key(item);
        subscriptions.subscribe_filter.contains_bytes(&key)
    }

    /// `is_impacted_account(accounts)`.
    pub fn is_impacted_account(&self, accounts: &FlatSet<AccountId>) -> bool {
        let subscriptions = self.subscriptions.borrow();
        if subscriptions.subscribed_accounts.is_empty() || accounts.is_empty() {
            return false;
        }
        accounts
            .iter()
            .any(|account| subscriptions.subscribed_accounts.contains(account))
    }

    /// `broadcast_updates(updates)`.
    pub fn broadcast_updates(&self, updates: &[Variant]) {
        if updates.is_empty() {
            return;
        }
        let callback = self.subscriptions.borrow().subscribe_callback.clone();
        if let Some(callback) = callback {
            callback(&Variant::Array(updates.to_vec()));
        }
    }

    /// `broadcast_market_updates(queue)`.
    pub fn broadcast_market_updates(&self, queue: &MarketQueue) {
        let subscriptions = self.subscriptions.borrow();
        for (market, updates) in queue {
            if let Some(callback) = subscriptions.market_subscriptions.get(market) {
                callback(&Variant::Array(updates.clone()));
            }
        }
    }

    /// `handle_object_changed(force_notify, full_object, ids, impacted, find)`.
    ///
    /// `find_object` is the database lookup the C++ binds (`find_object` for
    /// new/changed objects, the removed-object list for removals).
    pub fn handle_object_changed<'db>(
        &self,
        force_notify: bool,
        full_object: bool,
        ids: &[ObjectIdType],
        impacted_accounts: &FlatSet<AccountId>,
        find_object: impl Fn(ObjectIdType) -> Option<&'db dyn Object>,
    ) -> Result<(), ApiError> {
        if self.subscriptions.borrow().subscribe_callback.is_some() {
            let mut updates = Vec::new();
            for id in ids {
                if force_notify
                    || self.is_subscribed_to_item(*id)
                    || self.is_impacted_account(impacted_accounts)
                {
                    if full_object {
                        if let Some(obj) = find_object(*id) {
                            updates.push(obj.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?);
                        }
                    } else {
                        updates.push(Variant::String(id.to_string()));
                    }
                }
            }
            if !updates.is_empty() {
                self.broadcast_updates(&updates);
            }
        }

        if !self.subscriptions.borrow().market_subscriptions.is_empty() {
            let mut queue = MarketQueue::new();
            for id in ids {
                let relevant = id_is::<protocol::types::ids::CallOrderKind>(*id)
                    || id_is::<protocol::types::ids::LimitOrderKind>(*id)
                    || id_is::<protocol::types::ids::ForceSettlementKind>(*id);
                if !relevant {
                    continue;
                }
                let obj = find_object(*id)
                    .ok_or_else(|| ApiError::assert("order is null"))?;
                let market = market_of_object(obj, &find_object)
                    .ok_or_else(|| ApiError::assert("unknown market"))?;
                self.enqueue_variant(obj, &mut queue, market, full_object)?;
            }
            if !queue.is_empty() {
                self.broadcast_market_updates(&queue);
            }
        }
        Ok(())
    }

    /// `enqueue_if_subscribed_to_market`: queue a full object or just its id
    /// when the market is subscribed.
    fn enqueue_variant(
        &self,
        obj: &dyn Object,
        queue: &mut MarketQueue,
        market: (AssetId, AssetId),
        full_object: bool,
    ) -> Result<(), ApiError> {
        let subscriptions = self.subscriptions.borrow();
        if subscriptions.market_subscriptions.contains_key(&market) {
            let entry = if full_object {
                obj.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?
            } else {
                Variant::String(obj.id().to_string())
            };
            queue.entry(market).or_default().push(entry);
        }
        Ok(())
    }

    /// `on_objects_removed(ids, objs, impacted_accounts)`.
    pub fn on_objects_removed(
        &self,
        ids: &[ObjectIdType],
        objs: &[Option<&dyn Object>],
        impacted_accounts: &FlatSet<AccountId>,
    ) -> Result<(), ApiError> {
        let notify = self.subscriptions.borrow().notify_remove_create;
        self.with_database(|db| {
            self.handle_object_changed(notify, false, ids, impacted_accounts, |id| {
                objs.iter()
                    .flatten()
                    .find(|obj| obj.id() == id)
                    .copied()
                    // `get_order_market` reads other objects from the database
                    // even for a removed order.
                    .or_else(|| db.find_object(id))
            })
        })
    }

    /// `on_objects_new(ids, impacted_accounts)`.
    pub fn on_objects_new(
        &self,
        ids: &[ObjectIdType],
        impacted_accounts: &FlatSet<AccountId>,
    ) -> Result<(), ApiError> {
        let notify = self.subscriptions.borrow().notify_remove_create;
        self.with_database(|db| {
            self.handle_object_changed(notify, true, ids, impacted_accounts, |id| {
                db.find_object(id)
            })
        })
    }

    /// `on_objects_changed(ids, impacted_accounts)`.
    pub fn on_objects_changed(
        &self,
        ids: &[ObjectIdType],
        impacted_accounts: &FlatSet<AccountId>,
    ) -> Result<(), ApiError> {
        self.with_database(|db| {
            self.handle_object_changed(false, true, ids, impacted_accounts, |id| {
                db.find_object(id)
            })
        })
    }

    /// `on_applied_block()`: dispatch the block-applied callback and the
    /// market subscriptions for the applied operations.
    pub fn on_applied_block(&self) -> Result<(), ApiError> {
        let block_callback = self.subscriptions.borrow().block_applied_callback.clone();
        if let Some(callback) = block_callback {
            let block_id = self.with_database(|db| Ok(db.head_block_id()))?;
            callback(&block_id.to_variant(1)?);
        }

        if self.subscriptions.borrow().market_subscriptions.is_empty() {
            return Ok(());
        }

        let mut subscribed_markets_ops: BTreeMap<
            (AssetId, AssetId),
            Vec<(Operation, protocol::core::base::OperationResult)>,
        > = BTreeMap::new();
        self.with_database(|db| {
            for entry in db.get_applied_operations_for_signal() {
                let Some(op) = entry else { continue };
                // Only fill_order_operation has a market in the C++ switch.
                if let Operation::FillOrder(fill) = &op.op {
                    let market = fill.get_market();
                    if self
                        .subscriptions
                        .borrow()
                        .market_subscriptions
                        .contains_key(&market)
                    {
                        subscribed_markets_ops
                            .entry(market)
                            .or_default()
                            .push((op.op.clone(), op.result.clone()));
                    }
                }
            }
            Ok(())
        })?;

        let subscriptions = self.subscriptions.borrow();
        for (market, ops) in subscribed_markets_ops {
            if let Some(callback) = subscriptions.market_subscriptions.get(&market) {
                let mut values = Vec::new();
                for (op, result) in ops {
                    values.push(Variant::Array(vec![
                        op.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
                        result.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
                    ]));
                }
                callback(&Variant::Array(values));
            }
        }
        Ok(())
    }
}

/// `market_queue_type`: market to queued variants.
pub type MarketQueue = BTreeMap<(AssetId, AssetId), Vec<Variant>>;

/// The market an order object belongs to, as `get_order_market` computes it.
///
/// For a force settlement the C++ reads the backing asset of the settled
/// asset's bitasset data through the database; `find` is that lookup.
fn market_of_object<'db>(
    obj: &dyn Object,
    find: &impl Fn(ObjectIdType) -> Option<&'db dyn Object>,
) -> Option<(AssetId, AssetId)> {
    if let Some(order) = obj.as_any().downcast_ref::<chain_core::market::CallOrderObject>() {
        return Some(order.get_market());
    }
    if let Some(order) = obj.as_any().downcast_ref::<chain_core::market::LimitOrderObject>() {
        return Some(order.get_market());
    }
    if let Some(order) = obj
        .as_any()
        .downcast_ref::<chain_core::market::ForceSettlementObject>()
    {
        // asset_id -> asset_object -> bitasset_data_id -> bitasset data ->
        // short backing asset.
        let asset = find(order.balance.asset_id.to_object_id())?;
        let asset = asset.as_any().downcast_ref::<AssetObject>()?;
        let bitasset = find(asset.bitasset_data_id?.to_object_id())?;
        let bitasset = bitasset
            .as_any()
            .downcast_ref::<chain_core::asset::AssetBitassetDataObject>()?;
        let mut pair = (order.balance.asset_id, bitasset.options.short_backing_asset);
        if pair.0 > pair.1 {
            std::mem::swap(&mut pair.0, &mut pair.1);
        }
        return Some(pair);
    }
    None
}

/// The `vote_id_type::VOTE_TYPE_COUNT` case of `lookup_vote_ids`.
fn vote_type_of(id: &VoteIdType) -> Option<VoteType> {
    id.vote_type()
}

/// `object_id_type::is<T>()`: whether the id's space/type match a kind.
pub fn id_is<K: ObjectIdKind>(id: ObjectIdType) -> bool {
    id.space_type() == K::space_type()
}

/// Read a variant object field as a `T`.
pub fn variant_field<T: FromVariant>(
    object: &VariantObject,
    name: &str,
    depth: u32,
) -> Result<Option<T>, VariantError> {
    match object.get(name) {
        Some(value) => Ok(Some(T::from_variant(value, depth)?)),
        None => Ok(None),
    }
}

/// Build a variant object from `(name, value)` pairs.
pub fn variant_object_of(fields: Vec<(&str, Variant)>) -> VariantObject {
    let mut object = MutableVariantObject::new();
    for (name, value) in fields {
        object.push(name, value);
    }
    object.into_object()
}

/// Check a `limit` against an API-limit option, with the C++ message.
pub fn check_api_limit(limit: u64, configured_limit: u32) -> Result<(), ApiError> {
    if limit > u64::from(configured_limit) {
        return Err(ApiError::assert(format!(
            "limit can not be greater than {configured_limit}"
        )));
    }
    Ok(())
}

/// The `asset_in_liquidity_pools_index` the api-helper-indexes plugin
/// registers, rebuilt from the liquidity pool index: asset to the pools that
/// hold it as `asset_a` or `asset_b`.
pub fn build_asset_in_liquidity_pools_index(
    db: &Database,
) -> Result<BTreeMap<AssetId, BTreeSet<LiquidityPoolId>>, ApiError> {
    let index = db.get_index_type::<chain_core::defi::LiquidityPoolIndex>()?;
    let mut map: BTreeMap<AssetId, BTreeSet<LiquidityPoolId>> = BTreeMap::new();
    for (_, id) in index.indices().by_id.iter() {
        if let Some(pool) = index.indices().get(*id) {
            let pool_id = pool.get_id();
            map.entry(pool.asset_a).or_default().insert(pool_id);
            map.entry(pool.asset_b).or_default().insert(pool_id);
        }
    }
    Ok(map)
}

/// The totals of the api-helper-indexes plugin's `amount_in_collateral_index`,
/// rebuilt from the call orders: (collateral per collateral asset, collateral
/// per debt asset).
pub fn amount_in_collateral_totals(
    db: &Database,
) -> Result<(BTreeMap<AssetId, ShareType>, BTreeMap<AssetId, ShareType>), ApiError> {
    let index = db.get_index_type::<CallOrderIndex>()?;
    let mut in_collateral: BTreeMap<AssetId, ShareType> = BTreeMap::new();
    let mut backing_collateral: BTreeMap<AssetId, ShareType> = BTreeMap::new();
    for (_, id) in index.indices().by_id.iter() {
        if let Some(order) = index.indices().get(*id) {
            *in_collateral.entry(order.collateral_type()).or_default() += order.collateral;
            *backing_collateral.entry(order.debt_type()).or_default() += order.collateral;
        }
    }
    Ok((in_collateral, backing_collateral))
}

/// The `required_approval_index` the api-helper-indexes plugin registers,
/// rebuilt from the proposal index (see [`build_account_member_index`]).
pub fn build_required_approval_index(
    db: &Database,
) -> Result<chain_core::proposal::RequiredApprovalIndex, ApiError> {
    let mut index = chain_core::proposal::RequiredApprovalIndex::new();
    let proposals = db.get_index_type::<ProposalIndex>()?;
    for (_, id) in proposals.indices().by_id.iter() {
        if let Some(proposal) = proposals.indices().get(*id) {
            index.object_inserted(proposal)?;
        }
    }
    Ok(index)
}

/// `lookup_vote_ids(votes)` against a database: the voted-for objects as
/// variants, null where a vote id matches nothing.
pub fn lookup_vote_ids_in(db: &Database, votes: &[VoteIdType]) -> Result<Vec<Variant>, ApiError> {
    let witness_idx = db.get_index_type::<WitnessIndex>()?;
    let committee_idx = db.get_index_type::<CommitteeMemberIndex>()?;
    let for_worker_idx = db.get_index_type::<WorkerIndex>()?;
    let against_worker_idx = db.get_index_type::<WorkerIndex>()?;

    let mut result = Vec::with_capacity(votes.len());
    for id in votes {
        match vote_type_of(id) {
            Some(VoteType::Committee) => {
                // Depth of committee_member_object is 1; 2 is safe.
                result.push(match committee_idx.indices().by_vote_id.find(id) {
                    Some(object_id) => match committee_idx.indices().get(*object_id) {
                        Some(object) => object.to_variant(2)?,
                        None => Variant::Null,
                    },
                    None => Variant::Null,
                });
            }
            Some(VoteType::Witness) => {
                result.push(match witness_idx.indices().by_vote_id.find(id) {
                    Some(object_id) => match witness_idx.indices().get(*object_id) {
                        Some(object) => object.to_variant(2)?,
                        None => Variant::Null,
                    },
                    None => Variant::Null,
                });
            }
            Some(VoteType::Worker) => {
                // Depth of worker_object is 3; 4 is safe.
                let found = for_worker_idx
                    .indices()
                    .by_vote_for
                    .find(id)
                    .or_else(|| against_worker_idx.indices().by_vote_against.find(id));
                result.push(match found {
                    Some(object_id) => match for_worker_idx.indices().get(*object_id) {
                        Some(object) => object.to_variant(4)?,
                        None => Variant::Null,
                    },
                    None => Variant::Null,
                });
            }
            None => {
                return Err(ApiError::Exception(Exception::with_message(
                    fc_base::exception::ExceptionKind::OutOfRange,
                    format!("unknown vote type in vote id {id:?}"),
                )));
            }
        }
    }
    Ok(result)
}

/// The `account_member_index` the api-helper-indexes plugin registers,
/// rebuilt from the account index.///
/// The C++ reads the secondary index that the plugin adds. `chain-core`
/// declares [`AccountMemberIndex`] but does not register it on the account
/// index, so the same reverse maps are computed here by feeding every account
/// through the index's own `object_inserted`. When the plugin is enabled this
/// gives identical answers.
pub fn build_account_member_index(db: &Database) -> Result<AccountMemberIndex, ApiError> {
    let mut index = AccountMemberIndex::new();
    let accounts = db.get_index_type::<AccountIndex>()?;
    for (_, id) in accounts.indices().by_id.iter() {
        if let Some(account) = accounts.indices().get(*id) {
            index.object_inserted(account)?;
        }
    }
    Ok(index)
}

/// The address forms of a key that do not need curve decompression: the
/// plain address and the two compressed PTS addresses.
///
/// The uncompressed PTS forms need the 65-byte point, which secp256k1 would
/// have to decompress; see `protocol::core::transaction::SignState`.
fn key_addresses(key: &PublicKey) -> Vec<Address> {
    use platform_crypto::ripemd160::Ripemd160;
    use platform_crypto::sha256::Sha256;
    use platform_crypto::sha512::Sha512;

    let mut result = Vec::with_capacity(3);
    // address(public_key_type): ripemd160(sha512(key_data)).
    result.push(Address::from_hash(Ripemd160::digest(&Sha512::digest(
        &key.key_data,
    ))));
    // address(pts_address(key, compressed, version)): the pts address is
    // ripemd160(sha256(key_data)) with a version and checksum, and the
    // address hashes all 25 bytes.
    let hash = Ripemd160::digest(&Sha256::digest(&key.key_data));
    for version in [56u8, 0u8] {
        let pts = PtsAddress::from_hash(version, &hash);
        result.push(Address::from_hash(Ripemd160::digest(&pts.addr)));
    }
    result
}

/// `account.active` of an account id, or `None` when the account is missing.
fn account_active(db: &Database, id: AccountId) -> Option<Authority> {
    db.find::<AccountObject>(id.to_object_id())
        .ok()
        .flatten()
        .map(|account| account.active.clone())
}

/// `account.owner` of an account id, or `None` when the account is missing.
fn account_owner(db: &Database, id: AccountId) -> Option<Authority> {
    db.find::<AccountObject>(id.to_object_id())
        .ok()
        .flatten()
        .map(|account| account.owner.clone())
}

/// `object_id_type` with every bit set: greater than every real id, for the
/// open end of a descending index range.
pub fn max_object_id() -> ObjectIdType {
    ObjectIdType::new(255, 255, (1u64 << ObjectIdType::INSTANCE_BITS) - 1)
        .expect("the maximum instance fits")
}

/// The greatest value a [`Price`] can hold: `i64::MAX / 1`.
///
/// `price::max()` in the C++ returns a static maximum; here the ratio has to be
/// built from the share-type maximum and one.
/// A price that is at least as large as any collateral-bid price for
/// `debt_asset`, used as the lower bound of the `by_price` range.
///
/// The C++ uses `lower_bound(debt_type)` on a composite key. In the Rust
/// tuple the price component is descending, so the range starts at the
/// *largest* price: `Price::max` with the core asset as base (the smallest
/// possible base id) and the debt asset as quote (which every bid has).
pub fn max_price_value(debt_asset: AssetId) -> Price {
    Price::max(AssetId::default(), debt_asset)
}

/// `graph_util::get_config()`: the compile-time constants, from
/// `libraries/chain/get_config.cpp`.
///
/// Cached: the result is computed once and reused. The values are compile-time
/// constants that never change.
pub fn get_config() -> VariantObject {
    use protocol::types::config as c;

    // Static cache: computed once on first call.
    use std::sync::OnceLock;
    static CACHED_CONFIG: OnceLock<VariantObject> = OnceLock::new();
    if let Some(cached) = CACHED_CONFIG.get() {
        return cached.clone();
    }

    let mut result = MutableVariantObject::new();
    macro_rules! set {
        ($name:literal, $value:expr) => {
            result.set($name, $value);
        };
    }
    set!("GRAPHENE_SYMBOL", Variant::String(c::SYMBOL.to_string()));
    set!("GRAPHENE_ADDRESS_PREFIX", Variant::String(c::ADDRESS_PREFIX.to_string()));
    set!("GRAPHENE_MIN_ACCOUNT_NAME_LENGTH", Variant::Uint64(c::MIN_ACCOUNT_NAME_LENGTH as u64));
    set!("GRAPHENE_MAX_ACCOUNT_NAME_LENGTH", Variant::Uint64(c::MAX_ACCOUNT_NAME_LENGTH as u64));
    set!("GRAPHENE_MIN_ASSET_SYMBOL_LENGTH", Variant::Uint64(c::MIN_ASSET_SYMBOL_LENGTH as u64));
    set!("GRAPHENE_MAX_ASSET_SYMBOL_LENGTH", Variant::Uint64(c::MAX_ASSET_SYMBOL_LENGTH as u64));
    set!("GRAPHENE_MAX_SHARE_SUPPLY", Variant::Int64(c::MAX_SHARE_SUPPLY));
    set!("GRAPHENE_MAX_SIG_CHECK_DEPTH", Variant::Uint64(c::MAX_SIG_CHECK_DEPTH as u64));
    set!("GRAPHENE_MIN_TRANSACTION_SIZE_LIMIT", Variant::Uint64(c::MIN_TRANSACTION_SIZE_LIMIT as u64));
    set!("GRAPHENE_MIN_BLOCK_INTERVAL", Variant::Uint64(c::MIN_BLOCK_INTERVAL as u64));
    set!("GRAPHENE_MAX_BLOCK_INTERVAL", Variant::Uint64(c::MAX_BLOCK_INTERVAL as u64));
    set!("GRAPHENE_DEFAULT_BLOCK_INTERVAL", Variant::Uint64(c::DEFAULT_BLOCK_INTERVAL as u64));
    set!("GRAPHENE_DEFAULT_MAX_TRANSACTION_SIZE", Variant::Uint64(c::DEFAULT_MAX_TRANSACTION_SIZE as u64));
    set!("GRAPHENE_DEFAULT_MAX_BLOCK_SIZE", Variant::Uint64(c::DEFAULT_MAX_BLOCK_SIZE as u64));
    set!("GRAPHENE_DEFAULT_MAX_TIME_UNTIL_EXPIRATION", Variant::Uint64(c::DEFAULT_MAX_TIME_UNTIL_EXPIRATION as u64));
    set!("GRAPHENE_DEFAULT_MAINTENANCE_INTERVAL", Variant::Uint64(c::DEFAULT_MAINTENANCE_INTERVAL as u64));
    set!("GRAPHENE_DEFAULT_MAINTENANCE_SKIP_SLOTS", Variant::Uint64(c::DEFAULT_MAINTENANCE_SKIP_SLOTS as u64));
    set!("GRAPHENE_MIN_UNDO_HISTORY", Variant::Uint64(chain_types::config::MIN_UNDO_HISTORY as u64));
    set!("GRAPHENE_MAX_UNDO_HISTORY", Variant::Uint64(chain_types::config::MAX_UNDO_HISTORY as u64));
    set!("GRAPHENE_MIN_BLOCK_SIZE_LIMIT", Variant::Uint64(c::MIN_BLOCK_SIZE_LIMIT as u64));
    set!("GRAPHENE_BLOCKCHAIN_PRECISION", Variant::Uint64(c::BLOCKCHAIN_PRECISION));
    set!("GRAPHENE_BLOCKCHAIN_PRECISION_DIGITS", Variant::Uint64(c::BLOCKCHAIN_PRECISION_DIGITS as u64));
    set!("GRAPHENE_100_PERCENT", Variant::Int64(c::HUNDRED_PERCENT));
    set!("GRAPHENE_1_PERCENT", Variant::Int64(c::ONE_PERCENT));
    set!("GRAPHENE_MAX_MARKET_FEE_PERCENT", Variant::Int64(c::MAX_MARKET_FEE_PERCENT));
    set!("GRAPHENE_DEFAULT_FORCE_SETTLEMENT_DELAY", Variant::Uint64(c::DEFAULT_FORCE_SETTLEMENT_DELAY as u64));
    set!("GRAPHENE_DEFAULT_FORCE_SETTLEMENT_OFFSET", Variant::Int64(c::DEFAULT_FORCE_SETTLEMENT_OFFSET as i64));
    set!("GRAPHENE_DEFAULT_FORCE_SETTLEMENT_MAX_VOLUME", Variant::Int64(c::DEFAULT_FORCE_SETTLEMENT_MAX_VOLUME as i64));
    set!("GRAPHENE_DEFAULT_PRICE_FEED_LIFETIME", Variant::Uint64(c::DEFAULT_PRICE_FEED_LIFETIME as u64));
    set!("GRAPHENE_DEFAULT_MAX_AUTHORITY_MEMBERSHIP", Variant::Uint64(c::DEFAULT_MAX_AUTHORITY_MEMBERSHIP as u64));
    set!("GRAPHENE_DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES", Variant::Uint64(c::DEFAULT_MAX_ASSET_WHITELIST_AUTHORITIES as u64));
    set!("GRAPHENE_DEFAULT_MAX_ASSET_FEED_PUBLISHERS", Variant::Uint64(c::DEFAULT_MAX_ASSET_FEED_PUBLISHERS as u64));
    set!("GRAPHENE_COLLATERAL_RATIO_DENOM", Variant::Uint64(c::COLLATERAL_RATIO_DENOM as u64));
    set!("GRAPHENE_MIN_COLLATERAL_RATIO", Variant::Uint64(c::MIN_COLLATERAL_RATIO as u64));
    set!("GRAPHENE_MAX_COLLATERAL_RATIO", Variant::Uint64(c::MAX_COLLATERAL_RATIO as u64));
    set!("GRAPHENE_DEFAULT_MAINTENANCE_COLLATERAL_RATIO", Variant::Uint64(c::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u64));
    set!("GRAPHENE_DEFAULT_MAX_SHORT_SQUEEZE_RATIO", Variant::Uint64(c::DEFAULT_MAX_SHORT_SQUEEZE_RATIO as u64));
    set!("GRAPHENE_DEFAULT_MAX_WITNESSES", Variant::Uint64(c::DEFAULT_MAX_WITNESSES as u64));
    set!("GRAPHENE_DEFAULT_MAX_COMMITTEE", Variant::Uint64(c::DEFAULT_MAX_COMMITTEE as u64));
    set!("GRAPHENE_DEFAULT_MAX_PROPOSAL_LIFETIME_SEC", Variant::Uint64(c::DEFAULT_MAX_PROPOSAL_LIFETIME_SEC as u64));
    set!("GRAPHENE_DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC", Variant::Uint64(c::DEFAULT_COMMITTEE_PROPOSAL_REVIEW_PERIOD_SEC as u64));
    set!("GRAPHENE_DEFAULT_NETWORK_PERCENT_OF_FEE", Variant::Int64(c::DEFAULT_NETWORK_PERCENT_OF_FEE));
    set!("GRAPHENE_DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE", Variant::Int64(c::DEFAULT_LIFETIME_REFERRER_PERCENT_OF_FEE));
    set!("GRAPHENE_DEFAULT_CASHBACK_VESTING_PERIOD_SEC", Variant::Uint64(c::DEFAULT_CASHBACK_VESTING_PERIOD_SEC as u64));
    set!("GRAPHENE_DEFAULT_CASHBACK_VESTING_THRESHOLD", Variant::Int64(c::DEFAULT_CASHBACK_VESTING_THRESHOLD));
    set!("GRAPHENE_DEFAULT_BURN_PERCENT_OF_FEE", Variant::Int64(c::DEFAULT_BURN_PERCENT_OF_FEE));
    set!("GRAPHENE_DEFAULT_MAX_ASSERT_OPCODE", Variant::Uint64(c::DEFAULT_MAX_ASSERT_OPCODE as u64));
    set!("GRAPHENE_DEFAULT_FEE_LIQUIDATION_THRESHOLD", Variant::Int64(c::DEFAULT_FEE_LIQUIDATION_THRESHOLD));
    set!("GRAPHENE_DEFAULT_ACCOUNTS_PER_FEE_SCALE", Variant::Uint64(c::DEFAULT_ACCOUNTS_PER_FEE_SCALE as u64));
    set!("GRAPHENE_DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS", Variant::Uint64(c::DEFAULT_ACCOUNT_FEE_SCALE_BITSHIFTS as u64));
    set!("GRAPHENE_MAX_WORKER_NAME_LENGTH", Variant::Uint64(c::MAX_WORKER_NAME_LENGTH as u64));
    set!("GRAPHENE_MAX_URL_LENGTH", Variant::Uint64(c::MAX_URL_LENGTH as u64));
    set!("GRAPHENE_CORE_ASSET_CYCLE_RATE", Variant::Uint64(c::CORE_ASSET_CYCLE_RATE as u64));
    set!("GRAPHENE_CORE_ASSET_CYCLE_RATE_BITS", Variant::Uint64(c::CORE_ASSET_CYCLE_RATE_BITS as u64));
    set!("GRAPHENE_DEFAULT_WITNESS_PAY_PER_BLOCK", Variant::Int64(c::DEFAULT_WITNESS_PAY_PER_BLOCK));
    set!("GRAPHENE_DEFAULT_WITNESS_PAY_VESTING_SECONDS", Variant::Uint64(c::DEFAULT_WITNESS_PAY_VESTING_SECONDS as u64));
    set!("GRAPHENE_DEFAULT_WORKER_BUDGET_PER_DAY", Variant::Int64(c::DEFAULT_WORKER_BUDGET_PER_DAY));
    set!("GRAPHENE_COMMITTEE_ACCOUNT", c::COMMITTEE_ACCOUNT.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).expect("an account id converts"));
    set!("GRAPHENE_WITNESS_ACCOUNT", c::WITNESS_ACCOUNT.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).expect("a witness id converts"));
    set!("GRAPHENE_RELAXED_COMMITTEE_ACCOUNT", c::RELAXED_COMMITTEE_ACCOUNT.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).expect("an account id converts"));
    set!("GRAPHENE_NULL_ACCOUNT", c::NULL_ACCOUNT.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).expect("an account id converts"));
    set!("GRAPHENE_TEMP_ACCOUNT", c::TEMP_ACCOUNT.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).expect("an account id converts"));
    let config = result.into_object();
    // Store in the static cache for subsequent calls.
    let _ = CACHED_CONFIG.set(config.clone());
    config
}

/// A subscription callback, the C++ `std::function<void(const variant&)>`.
pub type Callback = Rc<dyn Fn(&Variant)>;

impl DatabaseApi {
    ////////////////////////////////////////////////
    // Objects
    ////////////////////////////////////////////////

    /// `get_objects(ids, subscribe)`: the objects in id order, with a null
    /// variant for a missing id.
    pub fn get_objects(
        &self,
        ids: &[ObjectIdType],
        subscribe: Option<bool>,
    ) -> Result<Vec<Variant>, ApiError> {
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(ids.len());
        self.with_database(|db| {
            for id in ids {
                match db.find_object(*id) {
                    Some(obj) => {
                        if to_subscribe
                            && !id_is::<protocol::types::ids::OperationHistoryKind>(*id)
                            && !id_is::<chain_types::impl_ids::AccountHistoryKind>(*id)
                        {
                            self.subscribe_to_item(*id);
                        }
                        result.push(obj.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?);
                    }
                    None => result.push(Variant::Null),
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    ////////////////////////////////////////////////
    // Subscriptions
    ////////////////////////////////////////////////

    /// `set_subscribe_callback(cb, notify_remove_create)`.
    pub fn set_subscribe_callback(
        &self,
        cb: Option<Callback>,
        notify_remove_create: bool,
    ) -> Result<(), ApiError> {
        if notify_remove_create && !self.options().enable_subscribe_to_all {
            return Err(ApiError::assert(
                "Subscribing to universal object creation and removal is disallowed in this server.",
            ));
        }
        self.cancel_all_subscriptions_impl(false, false);
        let mut subscriptions = self.subscriptions.borrow_mut();
        subscriptions.subscribe_callback = cb;
        subscriptions.notify_remove_create = notify_remove_create;
        Ok(())
    }

    /// `set_auto_subscription(enable)`.
    pub fn set_auto_subscription(&self, enable: bool) {
        self.subscriptions.borrow_mut().enabled_auto_subscription = enable;
    }

    /// `set_pending_transaction_callback(cb)`.
    pub fn set_pending_transaction_callback(&self, cb: Option<Callback>) {
        self.subscriptions.borrow_mut().pending_trx_callback = cb;
    }

    /// `set_block_applied_callback(cb)`.
    pub fn set_block_applied_callback(&self, cb: Option<Callback>) {
        self.subscriptions.borrow_mut().block_applied_callback = cb;
    }

    /// `cancel_all_subscriptions()`.
    pub fn cancel_all_subscriptions(&self) {
        self.cancel_all_subscriptions_impl(true, true);
    }

    /// `cancel_all_subscriptions(reset_callback, reset_market_subscriptions)`.
    pub fn cancel_all_subscriptions_impl(
        &self,
        reset_callback: bool,
        reset_market_subscriptions: bool,
    ) {
        let mut subscriptions = self.subscriptions.borrow_mut();
        if reset_callback {
            subscriptions.subscribe_callback = None;
        }
        if reset_market_subscriptions {
            subscriptions.market_subscriptions.clear();
        }
        subscriptions.notify_remove_create = false;
        subscriptions.subscribed_accounts.clear();
        subscriptions.subscribe_filter = new_subscribe_filter();
    }

    ////////////////////////////////////////////////
    // Blocks and transactions
    ////////////////////////////////////////////////

    /// `get_block_header(block_num, with_witness_signature)`.
    pub fn get_block_header(
        &self,
        block_num: u32,
        with_witness_signature: Option<bool>,
    ) -> Result<Option<MaybeSignedBlockHeader>, ApiError> {
        let with_signature = with_witness_signature.unwrap_or(false);
        self.get_block_header_impl(block_num, with_signature)
    }

    fn get_block_header_impl(
        &self,
        block_num: u32,
        with_witness_signature: bool,
    ) -> Result<Option<MaybeSignedBlockHeader>, ApiError> {
        // Try the cache first (block headers are immutable).
        {
            let cache = self.block_header_cache.borrow();
            if let Some(cached_block) = cache.get(&block_num) {
                return Ok(Some(MaybeSignedBlockHeader::new(
                    &cached_block.header,
                    with_witness_signature,
                )));
            }
        }

        let result = self.with_database(|db| {
            Ok(db
                .fetch_block_by_number(block_num)
                .map(|block| MaybeSignedBlockHeader::new(&block.header, with_witness_signature)))
        })?;

        // Store in cache if found.
        if let Some(header) = &result {
            let mut cache = self.block_header_cache.borrow_mut();
            // Evict oldest entries if at capacity.
            if cache.len() >= BLOCK_HEADER_CACHE_CAPACITY {
                let drop_count = cache.len() - BLOCK_HEADER_CACHE_CAPACITY + 1;
                for _ in 0..drop_count {
                    cache.pop_first();
                }
            }
            // Re-fetch the block to store in cache (the result only has the header).
            if let Ok(Some(block)) = self.with_database(|db| {
                Ok(db.fetch_block_by_number(block_num))
            }) {
                cache.insert(block_num, block);
            }
        }

        Ok(result)
    }

    /// `get_block_header_batch(block_nums, with_witness_signatures)`.
    pub fn get_block_header_batch(
        &self,
        block_nums: &[u32],
        with_witness_signatures: Option<bool>,
    ) -> Result<BTreeMap<u32, Option<MaybeSignedBlockHeader>>, ApiError> {
        let with_signatures = with_witness_signatures.unwrap_or(false);
        let mut results = BTreeMap::new();
        for block_num in block_nums {
            results.insert(*block_num, self.get_block_header_impl(*block_num, with_signatures)?);
        }
        Ok(results)
    }

    /// `get_block(block_num)`.
    pub fn get_block(&self, block_num: u32) -> Result<Option<SignedBlock>, ApiError> {
        self.with_database(|db| Ok(db.fetch_block_by_number(block_num)))
    }

    /// `get_transaction(block_num, trx_in_block)`.
    pub fn get_transaction(
        &self,
        block_num: u32,
        trx_in_block: u32,
    ) -> Result<ProcessedTransaction, ApiError> {
        self.with_database(|db| {
            let block = db
                .fetch_block_by_number(block_num)
                .ok_or_else(|| ApiError::assert("no such block"))?;
            if block.transactions.len() <= trx_in_block as usize {
                return Err(ApiError::assert("no such transaction"));
            }
            Ok(block.transactions[trx_in_block as usize].clone())
        })
    }

    /// `get_recent_transaction_by_id(txid)`.
    pub fn get_recent_transaction_by_id(
        &self,
        id: &TransactionIdType,
    ) -> Result<Option<SignedTransaction>, ApiError> {
        self.with_database(|db| match db.get_recent_transaction(id) {
            Ok(transaction) => Ok(Some(transaction.clone())),
            Err(_) => Ok(None),
        })
    }

    ////////////////////////////////////////////////
    // Globals
    ////////////////////////////////////////////////

    /// `get_chain_properties()`.
    pub fn get_chain_properties(&self) -> Result<chain_core::global::ChainPropertyObject, ApiError> {
        self.with_database(|db| Ok(db.get_chain_properties().clone()))
    }

    /// `get_global_properties()`.
    pub fn get_global_properties(&self) -> Result<chain_core::global::GlobalPropertyObject, ApiError> {
        self.with_database(|db| Ok(db.get_global_properties().clone()))
    }

    /// `get_config()`: the compile-time constants.
    pub fn get_config(&self) -> VariantObject {
        get_config()
    }

    /// `get_chain_id()`.
    pub fn get_chain_id(&self) -> Result<ChainIdType, ApiError> {
        self.with_database(|db| Ok(db.get_chain_id().clone()))
    }

    /// `get_dynamic_global_properties()`.
    pub fn get_dynamic_global_properties(
        &self,
    ) -> Result<chain_core::global::DynamicGlobalPropertyObject, ApiError> {
        self.with_database(|db| Ok(db.get_dynamic_global_properties().clone()))
    }

    /// `get_next_object_id(space_id, type_id, with_pending_transactions)`.
    pub fn get_next_object_id(
        &self,
        space_id: u8,
        type_id: u8,
        with_pending_transactions: bool,
    ) -> Result<ObjectIdType, ApiError> {
        self.with_database(|db| {
            if with_pending_transactions {
                return Ok(db.get_index(space_id, type_id)?.get_next_id());
            }
            if !self.options().has_api_helper_indexes_plugin {
                return Err(ApiError::assert(
                    "api_helper_indexes plugin is not enabled on this server.",
                ));
            }
            match self.app.api_helper_indexes_source() {
                Some(source) => source.get_next_object_id(space_id, type_id),
                None => Err(ApiError::NotImplemented("next_object_ids_index")),
            }
        })
    }

    ////////////////////////////////////////////////
    // Keys
    ////////////////////////////////////////////////

    /// `get_key_references(keys)`: the accounts that refer to each key.
    pub fn get_key_references(
        &self,
        keys: Vec<protocol::auth::compat::PublicKey>,
    ) -> Result<Vec<FlatSet<AccountId>>, ApiError> {
        let options = self.options();
        if !options.has_api_helper_indexes_plugin {
            return Err(ApiError::assert(
                "api_helper_indexes plugin is not enabled on this server.",
            ));
        }
        if u64::from(keys.len() as u32) > u64::from(options.api_limit_get_key_references) {
            return Err(ApiError::assert(format!(
                "Number of querying keys can not be greater than {}",
                options.api_limit_get_key_references
            )));
        }

        self.with_database(|db| {
            let refs = build_account_member_index(db)?;
            let mut final_result = Vec::with_capacity(keys.len());
            for key in &keys {
                let mut result = FlatSet::new();
                for address in key_addresses(key) {
                    if let Some(accounts) = refs.account_to_address_memberships.get(&address) {
                        for account in accounts {
                            result.insert(*account);
                        }
                    }
                }
                if let Some(accounts) = refs.account_to_key_memberships.get(key) {
                    for account in accounts {
                        result.insert(*account);
                    }
                }
                final_result.push(result);
            }
            Ok(final_result)
        })
    }

    /// `is_public_key_registered(public_key)`.
    pub fn is_public_key_registered(&self, public_key: &str) -> Result<bool, ApiError> {
        if public_key.is_empty() {
            return Ok(false);
        }
        let Ok(key) = protocol::auth::compat::PublicKey::from_base58(public_key) else {
            return Ok(false);
        };
        let options = self.options();
        if !options.has_api_helper_indexes_plugin {
            return Err(ApiError::assert(
                "api_helper_indexes plugin is not enabled on this server.",
            ));
        }
        self.with_database(|db| {
            let refs = build_account_member_index(db)?;
            Ok(refs.account_to_key_memberships.contains_key(&key))
        })
    }

    ////////////////////////////////////////////////
    // Accounts
    ////////////////////////////////////////////////

    /// `get_account_id_from_string(name_or_id)`.
    pub fn get_account_id_from_string(&self, name_or_id: &str) -> Result<AccountId, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            DatabaseApiHelper::new(db, Some(&options)).get_account_id_from_string(name_or_id)
        })
    }

    /// `get_accounts(account_names_or_ids, subscribe)`.
    pub fn get_accounts(
        &self,
        account_names_or_ids: &[String],
        subscribe: Option<bool>,
    ) -> Result<Vec<Option<AccountObject>>, ApiError> {
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(account_names_or_ids.len());
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            for id_or_name in account_names_or_ids {
                match helper.get_account_from_string(id_or_name, false)? {
                    Some(account) => {
                        if to_subscribe {
                            self.subscribe_to_item(account.get_id().to_object_id());
                        }
                        result.push(Some(account));
                    }
                    None => result.push(None),
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `get_full_accounts(names_or_ids, subscribe)`.
    ///
    /// The proposals list is filled from the `required_approval_index` of the
    /// api-helper-indexes plugin; when the plugin flag is on, this crate
    /// rebuilds that index from the proposal index (see
    /// [`build_required_approval_index`]).
    pub fn get_full_accounts(
        &self,
        names_or_ids: &[String],
        subscribe: Option<bool>,
    ) -> Result<BTreeMap<String, FullAccount>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_full_accounts;
        if names_or_ids.len() as u64 > u64::from(configured_limit) {
            return Err(ApiError::assert(format!(
                "Number of querying accounts can not be greater than {configured_limit}"
            )));
        }
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut results = BTreeMap::new();

        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            for account_name_or_id in names_or_ids {
                let Some(account) = helper.get_account_from_string(account_name_or_id, false)? else {
                    continue;
                };

                let may_subscribe = to_subscribe
                    && self.subscriptions.borrow().subscribed_accounts.len()
                        < options.api_limit_get_full_accounts_subscribe as usize;
                if may_subscribe {
                    self.subscriptions
                        .borrow_mut()
                        .subscribed_accounts
                        .insert(account.get_id());
                    self.subscribe_to_item(account.id());
                }

                let lists_limit = options.api_limit_get_full_accounts_lists as usize;
                let mut full = FullAccount::default();
                full.account = account.clone();
                full.statistics = db
                    .get::<AccountStatisticsObject>(account.statistics.to_object_id())?
                    .clone();
                full.registrar_name = db
                    .get::<AccountObject>(account.registrar.to_object_id())?
                    .name
                    .clone();
                full.referrer_name = db
                    .get::<AccountObject>(account.referrer.to_object_id())?
                    .name
                    .clone();
                full.lifetime_referrer_name = db
                    .get::<AccountObject>(account.lifetime_referrer.to_object_id())?
                    .name
                    .clone();
                full.votes = lookup_vote_ids_in(
                    db,
                    &account.options.votes.iter().copied().collect::<Vec<_>>(),
                )?;

                if account.cashback_vb.is_some() {
                    full.cashback_balance = account.cashback_balance(db).cloned();
                }

                // Add the account's proposals (if the data is available).
                if options.has_api_helper_indexes_plugin {
                    let approvals = build_required_approval_index(db)?;
                    if let Some(proposal_ids) =
                        approvals.account_to_proposals.get(&account.get_id())
                    {
                        for proposal_id in proposal_ids {
                            if full.proposals.len() >= lists_limit {
                                full.more_data_available.proposals = true;
                                break;
                            }
                            full.proposals.push(
                                db.get::<chain_core::proposal::ProposalObject>(
                                    proposal_id.to_object_id(),
                                )?
                                .clone(),
                            );
                        }
                    }
                }

                // Add the account's balances.
                let balances =
                    db.get_secondary_index::<BalancesByAccountIndex>()?;
                for balance_id in balances.get_account_balances(account.get_id()).values() {
                    if full.balances.len() >= lists_limit {
                        full.more_data_available.balances = true;
                        break;
                    }
                    full.balances
                        .push(db.get::<chain_core::account::AccountBalanceObject>(*balance_id)?.clone());
                }

                // Add the account's vesting balances.
                let vesting = db.get_index_type::<VestingBalanceIndex>()?;
                for (owner, ids) in vesting.indices().by_account.range(account.get_id()..) {
                    if *owner != account.get_id() {
                        break;
                    }
                    for id in ids {
                        let entry = vesting.indices().get(*id).expect("indexed vesting balance");
                        if full.vesting_balances.len() >= lists_limit {
                            full.more_data_available.vesting_balances = true;
                            break;
                        }
                        full.vesting_balances.push(entry.clone());
                    }
                }

                // Add the account's orders.
                let limit_orders = db.get_index_type::<LimitOrderIndex>()?;
                for (_, id) in limit_orders.indices().by_account.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = limit_orders.indices().get(*id).expect("indexed limit order");
                    if entry.seller != account.get_id() {
                        break;
                    }
                    if full.limit_orders.len() >= lists_limit {
                        full.more_data_available.limit_orders = true;
                        break;
                    }
                    full.limit_orders.push(entry.clone());
                }

                let call_orders = db.get_index_type::<CallOrderIndex>()?;
                for ((borrower, _), id) in call_orders.indices().by_account.range((account.get_id(), AssetId::default())..) {
                    let entry = call_orders.indices().get(*id).expect("indexed call order");
                    if *borrower != account.get_id() {
                        break;
                    }
                    if full.call_orders.len() >= lists_limit {
                        full.more_data_available.call_orders = true;
                        break;
                    }
                    full.call_orders.push(entry.clone());
                }

                let settle_orders = db.get_index_type::<ForceSettlementIndex>()?;
                for (_, id) in settle_orders.indices().by_account.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = settle_orders.indices().get(*id).expect("indexed settle order");
                    if entry.owner != account.get_id() {
                        break;
                    }
                    if full.settle_orders.len() >= lists_limit {
                        full.more_data_available.settle_orders = true;
                        break;
                    }
                    full.settle_orders.push(entry.clone());
                }

                // Get assets issued by the user.
                let assets = db.get_index_type::<AssetIndex>()?;
                for (_, id) in assets.indices().by_issuer.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = assets.indices().get(*id).expect("indexed asset");
                    if entry.issuer != account.get_id() {
                        break;
                    }
                    if full.assets.len() >= lists_limit {
                        full.more_data_available.assets = true;
                        break;
                    }
                    full.assets.push(entry.get_id());
                }

                // Get withdraw permissions.
                let withdraws = db.get_index_type::<WithdrawPermissionIndex>()?;
                for (_, id) in withdraws.indices().by_from.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = withdraws.indices().get(*id).expect("indexed withdraw permission");
                    if entry.withdraw_from_account != account.get_id() {
                        break;
                    }
                    if full.withdraws_from.len() >= lists_limit {
                        full.more_data_available.withdraws_from = true;
                        break;
                    }
                    full.withdraws_from.push(entry.clone());
                }
                for (_, id) in withdraws.indices().by_authorized.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = withdraws.indices().get(*id).expect("indexed withdraw permission");
                    if entry.authorized_account != account.get_id() {
                        break;
                    }
                    if full.withdraws_to.len() >= lists_limit {
                        full.more_data_available.withdraws_to = true;
                        break;
                    }
                    full.withdraws_to.push(entry.clone());
                }

                // Get htlcs.
                let htlcs = db.get_index_type::<HtlcIndex>()?;
                for (_, id) in htlcs.indices().by_from_id.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = htlcs.indices().get(*id).expect("indexed htlc");
                    if entry.transfer.from != account.get_id() {
                        break;
                    }
                    if full.htlcs_from.len() >= lists_limit {
                        full.more_data_available.htlcs_from = true;
                        break;
                    }
                    full.htlcs_from.push(entry.clone());
                }
                for (_, id) in htlcs.indices().by_to_id.range((account.get_id(), ObjectIdType::default())..) {
                    let entry = htlcs.indices().get(*id).expect("indexed htlc");
                    if entry.transfer.to != account.get_id() {
                        break;
                    }
                    if full.htlcs_to.len() >= lists_limit {
                        full.more_data_available.htlcs_to = true;
                        break;
                    }
                    full.htlcs_to.push(entry.clone());
                }

                results.insert(account_name_or_id.clone(), full);
            }
            Ok(())
        })?;
        Ok(results)
    }

    /// `get_top_voters(limit)`: the statistics of the highest-vp accounts.
    pub fn get_top_voters(&self, limit: u32) -> Result<Vec<AccountStatisticsObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_top_voters)?;
        self.with_database(|db| {
            let mut result = Vec::new();
            let last_vote_tally_time = db.get_dynamic_global_properties().last_vote_tally_time;
            let index = db.get_index_type::<AccountStatisticsIndex>()?;
            for ((time, _vp), ids) in index.indices().by_voting_power_active.iter() {
                if result.len() >= limit as usize || time.0 < last_vote_tally_time {
                    break;
                }
                for id in ids {
                    if result.len() >= limit as usize {
                        break;
                    }
                    if let Some(stats) = index.indices().get(*id) {
                        result.push(stats.clone());
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_account_by_name(name)`.
    pub fn get_account_by_name(&self, name: &str) -> Result<Option<AccountObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<AccountIndex>()?;
            Ok(index
                .indices()
                .by_name
                .find(&name.to_string())
                .and_then(|id| index.indices().get(*id))
                .cloned())
        })
    }

    /// `get_account_references(account_id_or_name)`.
    pub fn get_account_references(&self, account_id_or_name: &str) -> Result<Vec<AccountId>, ApiError> {
        let options = self.options();
        if !options.has_api_helper_indexes_plugin {
            return Err(ApiError::assert(
                "api_helper_indexes plugin is not enabled on this server.",
            ));
        }
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account_id = helper.get_account_id_from_string(account_id_or_name)?;
            let refs = build_account_member_index(db)?;
            Ok(refs
                .account_to_account_memberships
                .get(&account_id)
                .map(|set| set.iter().copied().collect())
                .unwrap_or_default())
        })
    }

    /// `lookup_account_names(account_names)`.
    pub fn lookup_account_names(
        &self,
        account_names: &[String],
    ) -> Result<Vec<Option<AccountObject>>, ApiError> {
        self.get_accounts(account_names, Some(false))
    }

    /// `lookup_accounts(lower_bound_name, limit, subscribe)`.
    pub fn lookup_accounts(
        &self,
        lower_bound_name: &str,
        limit: u32,
        subscribe: Option<bool>,
    ) -> Result<BTreeMap<String, AccountId>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_lookup_accounts)?;
        let mut result = BTreeMap::new();
        if limit == 0 {
            return Ok(result);
        }
        let to_subscribe = limit == 1 && self.get_whether_to_subscribe(subscribe);
        self.with_database(|db| {
            let index = db.get_index_type::<AccountIndex>()?;
            let mut remaining = limit;
            for (name, id) in index.indices().by_name.range(lower_bound_name.to_string()..) {
                if remaining == 0 {
                    break;
                }
                remaining -= 1;
                result.insert(name.clone(), AccountId::from_object_id(*id)?);
                if to_subscribe {
                    self.subscribe_to_item(*id);
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `get_account_count()`.
    pub fn get_account_count(&self) -> Result<u64, ApiError> {
        self.with_database(|db| Ok(db.get_index_type::<AccountIndex>()?.indices().by_id.len() as u64))
    }

    ////////////////////////////////////////////////
    // Balances
    ////////////////////////////////////////////////

    /// `get_account_balances(account_name_or_id, assets)`.
    pub fn get_account_balances(
        &self,
        account_name_or_id: &str,
        assets: &FlatSet<AssetId>,
    ) -> Result<Vec<Asset>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(account_name_or_id)?;
            let mut result = Vec::new();
            if assets.is_empty() {
                let balances = db.get_secondary_index::<BalancesByAccountIndex>()?;
                for balance_id in balances.get_account_balances(account).values() {
                    let balance = db.get::<chain_core::account::AccountBalanceObject>(*balance_id)?;
                    result.push(balance.get_balance());
                }
            } else {
                result.reserve(assets.len());
                for asset_id in assets.iter() {
                    result.push(db.get_balance(account, *asset_id)?);
                }
            }
            Ok(result)
        })
    }

    /// `get_named_account_balances(name, assets)`.
    pub fn get_named_account_balances(
        &self,
        name: &str,
        assets: &FlatSet<AssetId>,
    ) -> Result<Vec<Asset>, ApiError> {
        self.get_account_balances(name, assets)
    }

    /// `get_balance_objects(addrs)`.
    pub fn get_balance_objects(
        &self,
        addrs: &[Address],
    ) -> Result<Vec<chain_core::balance::BalanceObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<BalanceIndex>()?;
            let by_owner = &index.indices().by_owner;
            let mut result = Vec::new();
            for owner in addrs {
                for (key, ids) in by_owner.range((*owner, AssetId::default())..) {
                    if key.0 != *owner {
                        break;
                    }
                    for id in ids {
                        if let Some(balance) = index.indices().get(*id) {
                            result.push(balance.clone());
                        }
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_vested_balances(objs)`.
    pub fn get_vested_balances(&self, objs: &[BalanceId]) -> Result<Vec<Asset>, ApiError> {
        self.with_database(|db| {
            let now = db.head_block_time();
            let mut result = Vec::with_capacity(objs.len());
            for id in objs {
                result.push(db.get::<chain_core::balance::BalanceObject>(id.to_object_id())?.available(now));
            }
            Ok(result)
        })
    }

    /// `get_vesting_balances(account_id_or_name)`.
    pub fn get_vesting_balances(
        &self,
        account_id_or_name: &str,
    ) -> Result<Vec<VestingBalanceObject>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account_id = helper.get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<VestingBalanceIndex>()?;
            let mut result = Vec::new();
            for (owner, ids) in index.indices().by_account.range(account_id..) {
                if *owner != account_id {
                    break;
                }
                for id in ids {
                    if let Some(balance) = index.indices().get(*id) {
                        result.push(balance.clone());
                    }
                }
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // Assets
    ////////////////////////////////////////////////

    /// `get_asset_id_from_string(symbol_or_id)`.
    pub fn get_asset_id_from_string(&self, symbol_or_id: &str) -> Result<AssetId, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            DatabaseApiHelper::new(db, Some(&options)).get_asset_id_from_string(symbol_or_id)
        })
    }

    /// `get_assets(asset_symbols_or_ids, subscribe)`.
    pub fn get_assets(
        &self,
        asset_symbols_or_ids: &[String],
        subscribe: Option<bool>,
    ) -> Result<Vec<Option<ExtendedAssetObject>>, ApiError> {
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(asset_symbols_or_ids.len());
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            for id_or_name in asset_symbols_or_ids {
                match helper.get_asset_from_string(id_or_name, false)? {
                    Some(asset) => {
                        if to_subscribe {
                            self.subscribe_to_item(asset.get_id().to_object_id());
                        }
                        result.push(Some(self.extend_asset(db, asset)?));
                    }
                    None => result.push(None),
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `get_assets(asset_ids, subscribe)` (the private overload).
    pub fn get_assets_from_ids(
        &self,
        asset_ids: &[AssetId],
        subscribe: Option<bool>,
    ) -> Result<Vec<Option<ExtendedAssetObject>>, ApiError> {
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(asset_ids.len());
        self.with_database(|db| {
            for id in asset_ids {
                match db.find::<AssetObject>(id.to_object_id())? {
                    Some(asset) => {
                        if to_subscribe {
                            self.subscribe_to_item(id.to_object_id());
                        }
                        result.push(Some(self.extend_asset(db, asset.clone())?));
                    }
                    None => result.push(None),
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `extend_asset(a)`: the asset plus the collateral totals from the
    /// api-helper-indexes plugin's `amount_in_collateral_index`.
    ///
    /// The C++ only fills the fields when the index exists, i.e. when the
    /// plugin is enabled. `chain-core` does not register the index, so the
    /// totals are summed over the call orders when the plugin flag is set,
    /// which is what the index maintains incrementally.
    pub fn extend_asset(
        &self,
        db: &Database,
        asset: AssetObject,
    ) -> Result<ExtendedAssetObject, ApiError> {
        let id = asset.get_id();
        let mut result = ExtendedAssetObject::new(asset);
        if self.options().has_api_helper_indexes_plugin {
            let (in_collateral, backing) = amount_in_collateral_totals(db)?;
            result.total_in_collateral = Some(in_collateral.get(&id).copied().unwrap_or(0));
            if result.asset.bitasset_data_id.is_some() {
                result.total_backing_collateral = Some(backing.get(&id).copied().unwrap_or(0));
            }
        }
        Ok(result)
    }

    /// `list_assets(lower_bound_symbol, limit)`.
    pub fn list_assets(
        &self,
        lower_bound_symbol: &str,
        limit: u32,
    ) -> Result<Vec<ExtendedAssetObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_assets)?;
        self.with_database(|db| {
            let index = db.get_index_type::<AssetIndex>()?;
            let mut result = Vec::with_capacity(limit as usize);
            let mut remaining = limit;
            for (_, id) in index.indices().by_symbol.range(lower_bound_symbol.to_string()..) {
                if remaining == 0 {
                    break;
                }
                remaining -= 1;
                if let Some(asset) = index.indices().get(*id) {
                    result.push(self.extend_asset(db, asset.clone())?);
                }
            }
            Ok(result)
        })
    }

    /// `get_asset_count()`.
    pub fn get_asset_count(&self) -> Result<u64, ApiError> {
        self.with_database(|db| Ok(db.get_index_type::<AssetIndex>()?.indices().by_id.len() as u64))
    }

    /// `get_assets_by_issuer(issuer_name_or_id, start, limit)`.
    pub fn get_assets_by_issuer(
        &self,
        issuer_name_or_id: &str,
        start: AssetId,
        limit: u32,
    ) -> Result<Vec<ExtendedAssetObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_assets)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(issuer_name_or_id)?;
            let index = db.get_index_type::<AssetIndex>()?;
            let mut result = Vec::new();
            for (key, id) in index.indices().by_issuer.range((account, start.to_object_id())..) {
                if key.0 != account || result.len() >= limit as usize {
                    break;
                }
                if let Some(asset) = index.indices().get(*id) {
                    result.push(self.extend_asset(db, asset.clone())?);
                }
            }
            Ok(result)
        })
    }

    /// `lookup_asset_symbols(symbols_or_ids)`.
    pub fn lookup_asset_symbols(
        &self,
        symbols_or_ids: &[String],
    ) -> Result<Vec<Option<ExtendedAssetObject>>, ApiError> {
        self.get_assets(symbols_or_ids, Some(false))
    }

    ////////////////////////////////////////////////
    // Markets / feeds
    ////////////////////////////////////////////////

    /// `get_limit_orders(a, b, limit)`.
    pub fn get_limit_orders(
        &self,
        a: &str,
        b: &str,
        limit: u32,
    ) -> Result<Vec<chain_core::market::LimitOrderObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_limit_orders)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let asset_a_id = helper.get_asset_id_from_string(a)?;
            let asset_b_id = helper.get_asset_id_from_string(b)?;
            self.get_limit_orders_by_assets(db, &options, asset_a_id, asset_b_id, limit)
        })
    }

    /// `get_limit_orders(a, b, limit)` (the private overload on ids).
    fn get_limit_orders_by_assets(
        &self,
        db: &Database,
        options: &ApplicationOptions,
        a: AssetId,
        b: AssetId,
        limit: u32,
    ) -> Result<Vec<chain_core::market::LimitOrderObject>, ApiError> {
        check_api_limit(u64::from(limit), options.api_limit_get_limit_orders)?;
        let index = db.get_index_type::<LimitOrderIndex>()?;
        let by_price = &index.indices().by_price;
        let mut result = Vec::with_capacity(limit as usize * 2);

        let mut count = 0;
        let start = (std::cmp::Reverse(PriceOrd(Price::max(a, b))), ObjectIdType::default());
        let end = (std::cmp::Reverse(PriceOrd(Price::min(a, b))), max_object_id());
        for (key, id) in by_price.range(start..=end) {
            if count >= limit {
                break;
            }
            let _ = key;
            if let Some(order) = index.indices().get(*id) {
                result.push(order.clone());
                count += 1;
            }
        }

        count = 0;
        let start = (std::cmp::Reverse(PriceOrd(Price::max(b, a))), ObjectIdType::default());
        let end = (std::cmp::Reverse(PriceOrd(Price::min(b, a))), max_object_id());
        for (key, id) in by_price.range(start..=end) {
            if count >= limit {
                break;
            }
            let _ = key;
            if let Some(order) = index.indices().get(*id) {
                result.push(order.clone());
                count += 1;
            }
        }
        Ok(result)
    }

    /// `get_limit_orders_by_account(account_name_or_id, limit, start_id)`.
    pub fn get_limit_orders_by_account(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<LimitOrderId>,
    ) -> Result<Vec<chain_core::market::LimitOrderObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_limit_orders_by_account;
        let limit = limit.unwrap_or(configured_limit);
        check_api_limit(u64::from(limit), configured_limit)?;

        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(account_name_or_id)?;
            let index = db.get_index_type::<LimitOrderIndex>()?;
            let mut results = Vec::with_capacity(limit as usize);
            let start_order_id = start_id.unwrap_or_default().to_object_id();
            for ((seller, _), id) in index
                .indices()
                .by_account
                .range((account, start_order_id)..)
            {
                if *seller != account || results.len() >= limit as usize {
                    break;
                }
                if let Some(order) = index.indices().get(*id) {
                    results.push(order.clone());
                }
            }
            Ok(results)
        })
    }

    /// `get_account_limit_orders(account_name_or_id, base, quote, limit,
    /// ostart_id, ostart_price)`.
    #[allow(clippy::too_many_arguments)]
    pub fn get_account_limit_orders(
        &self,
        account_name_or_id: &str,
        base: &str,
        quote: &str,
        limit: u32,
        ostart_id: Option<LimitOrderId>,
        ostart_price: Option<Price>,
    ) -> Result<Vec<chain_core::market::LimitOrderObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_account_limit_orders)?;

        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(account_name_or_id)?;

            let assets = self.get_assets(
                &[base.to_string(), quote.to_string()],
                Some(false),
            )?;
            let base_asset = assets[0]
                .as_ref()
                .ok_or_else(|| ApiError::assert(format!("Invalid base asset symbol: {base}")))?;
            let quote_asset = assets[1]
                .as_ref()
                .ok_or_else(|| ApiError::assert(format!("Invalid quote asset symbol: {quote}")))?;
            let base_id = base_asset.asset.get_id();
            let quote_id = quote_asset.asset.get_id();

            if let Some(start_price) = &ostart_price {
                if start_price.base.asset_id != base_id {
                    return Err(ApiError::assert("Base asset inconsistent with start price"));
                }
                if start_price.quote.asset_id != quote_id {
                    return Err(ApiError::assert("Quote asset inconsistent with start price"));
                }
            }

            let index = db.get_index_type::<LimitOrderIndex>()?;
            let by_account_price = &index.indices().by_account_price;
            let max_price = Price::max(base_id, quote_id);
            let min_price = Price::min(base_id, quote_id);

            let lower = if ostart_id.is_none() && ostart_price.is_none() {
                // Query the first page.
                (account, std::cmp::Reverse(PriceOrd(max_price)), ObjectIdType::default())
            } else if let Some(start_id) = ostart_id {
                let start_object_id = start_id.to_object_id();
                match db.find::<chain_core::market::LimitOrderObject>(start_object_id)? {
                    None => match ostart_price {
                        Some(start_price) => (
                            account,
                            std::cmp::Reverse(PriceOrd(start_price)),
                            start_object_id,
                        ),
                        None => {
                            return Err(ApiError::Exception(Exception::with_message(
                                fc_base::exception::ExceptionKind::Exception,
                                "Order id invalid (maybe just been canceled?), and start price not provided",
                            )));
                        }
                    },
                    Some(order) => {
                        if order.sell_price.base.asset_id != base_id {
                            return Err(ApiError::assert("Order base asset inconsistent"));
                        }
                        if order.sell_price.quote.asset_id != quote_id {
                            return Err(ApiError::assert(
                                "Order quote asset inconsistent with order",
                            ));
                        }
                        if order.seller != account {
                            return Err(ApiError::assert("Order not owned by specified account"));
                        }
                        (
                            account,
                            std::cmp::Reverse(PriceOrd(order.sell_price)),
                            start_object_id,
                        )
                    }
                }
            } else {
                // The start price is valid.
                (
                    account,
                    std::cmp::Reverse(PriceOrd(ostart_price.expect("checked above"))),
                    ObjectIdType::default(),
                )
            };

            let mut results = Vec::new();
            for ((seller, std::cmp::Reverse(PriceOrd(price)), _), id) in
                by_account_price.range(lower..)
            {
                if *seller != account || *price < min_price || results.len() >= limit as usize {
                    break;
                }
                if let Some(order) = index.indices().get(*id) {
                    results.push(order.clone());
                }
            }
            Ok(results)
        })
    }

    /// `get_call_orders(a, limit)`.
    pub fn get_call_orders(
        &self,
        a: &str,
        limit: u32,
    ) -> Result<Vec<chain_core::market::CallOrderObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_call_orders)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let mia = helper
                .get_asset_from_string(a, true)?
                .expect("a throwing lookup returns an asset");
            let call_index = db.get_index_type::<CallOrderIndex>()?;
            let index_price = Price::min(
                mia.bitasset_data(db)
                    .ok_or_else(|| ApiError::assert("asset is not a market-issued asset"))?
                    .options
                    .short_backing_asset,
                mia.get_id(),
            );
            let mut result = Vec::new();
            for (_, id) in call_index
                .indices()
                .by_collateral
                .range((PriceOrd(index_price), ObjectIdType::default())..=(PriceOrd(index_price.max_price()), max_object_id()))
            {
                if result.len() >= limit as usize {
                    break;
                }
                if let Some(order) = call_index.indices().get(*id) {
                    result.push(order.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_call_orders_by_account(account_name_or_id, start, limit)`.
    pub fn get_call_orders_by_account(
        &self,
        account_name_or_id: &str,
        start: AssetId,
        limit: u32,
    ) -> Result<Vec<chain_core::market::CallOrderObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_call_orders)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(account_name_or_id)?;
            let index = db.get_index_type::<CallOrderIndex>()?;
            let mut result = Vec::new();
            for ((borrower, _), id) in index.indices().by_account.range((account, start)..) {
                if *borrower != account || result.len() >= limit as usize {
                    break;
                }
                if let Some(order) = index.indices().get(*id) {
                    result.push(order.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_settle_orders(a, limit)`.
    pub fn get_settle_orders(
        &self,
        a: &str,
        limit: u32,
    ) -> Result<Vec<chain_core::market::ForceSettlementObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_settle_orders)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let asset_a_id = helper.get_asset_id_from_string(a)?;
            let index = db.get_index_type::<ForceSettlementIndex>()?;
            let mut result = Vec::new();
            for ((asset, _, _), id) in index
                .indices()
                .by_expiration
                .range((asset_a_id, TimePointSec::default(), ObjectIdType::default())..)
            {
                if *asset != asset_a_id || result.len() >= limit as usize {
                    break;
                }
                if let Some(order) = index.indices().get(*id) {
                    result.push(order.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_settle_orders_by_account(account_name_or_id, start, limit)`.
    pub fn get_settle_orders_by_account(
        &self,
        account_name_or_id: &str,
        start: ForceSettlementId,
        limit: u32,
    ) -> Result<Vec<chain_core::market::ForceSettlementObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_settle_orders)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let account = helper.get_account_id_from_string(account_name_or_id)?;
            let index = db.get_index_type::<ForceSettlementIndex>()?;
            let mut result = Vec::new();
            for ((owner, _), id) in index
                .indices()
                .by_account
                .range((account, start.to_object_id())..)
            {
                if *owner != account || result.len() >= limit as usize {
                    break;
                }
                if let Some(order) = index.indices().get(*id) {
                    result.push(order.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_margin_positions(account_name_or_id)`.
    pub fn get_margin_positions(
        &self,
        account_name_or_id: &str,
    ) -> Result<Vec<chain_core::market::CallOrderObject>, ApiError> {
        let options = self.options();
        self.get_call_orders_by_account(
            account_name_or_id,
            AssetId::default(),
            options.api_limit_get_call_orders,
        )
    }

    /// `get_collateral_bids(asset, limit, start)`.
    pub fn get_collateral_bids(
        &self,
        asset: &str,
        limit: u32,
        start: u32,
    ) -> Result<Vec<chain_core::market::CollateralBidObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_collateral_bids)?;
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let swan = helper
                .get_asset_from_string(asset, true)?
                .expect("a throwing lookup returns an asset");
            if !swan.is_market_issued() {
                return Err(ApiError::assert("Asset is not a MPA"));
            }
            let asset_id = swan.get_id();
            let index = db.get_index_type::<CollateralBidIndex>()?;
            let mut skip = start;
            let mut result = Vec::new();
            let start_key = (
                asset_id,
                (
                    std::cmp::Reverse(PriceOrd(max_price_value(asset_id))),
                    ObjectIdType::default(),
                ),
            );
            for (key, id) in index.indices().by_price.range(start_key..) {
                if key.0 != asset_id {
                    break;
                }
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                if result.len() >= limit as usize {
                    break;
                }
                if let Some(bid) = index.indices().get(*id) {
                    result.push(bid.clone());
                }
            }
            Ok(result)
        })
    }

    /// `subscribe_to_market(callback, a, b)`.
    pub fn subscribe_to_market(
        &self,
        callback: Callback,
        a: &str,
        b: &str,
    ) -> Result<(), ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let mut asset_a_id = helper.get_asset_id_from_string(a)?;
            let mut asset_b_id = helper.get_asset_id_from_string(b)?;
            if asset_a_id > asset_b_id {
                std::mem::swap(&mut asset_a_id, &mut asset_b_id);
            }
            if asset_a_id == asset_b_id {
                return Err(ApiError::assert(
                    "Can not subscribe to a market with the same asset",
                ));
            }
            self.subscriptions
                .borrow_mut()
                .market_subscriptions
                .insert((asset_a_id, asset_b_id), callback);
            Ok(())
        })
    }

    /// `unsubscribe_from_market(a, b)`.
    pub fn unsubscribe_from_market(&self, a: &str, b: &str) -> Result<(), ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let mut asset_a_id = helper.get_asset_id_from_string(a)?;
            let mut asset_b_id = helper.get_asset_id_from_string(b)?;
            // The C++ compares the *strings* here, then swaps the ids.
            if a > b {
                std::mem::swap(&mut asset_a_id, &mut asset_b_id);
            }
            if asset_a_id == asset_b_id {
                return Err(ApiError::assert(
                    "Can not unsubscribe from a market with the same asset",
                ));
            }
            self.subscriptions
                .borrow_mut()
                .market_subscriptions
                .remove(&(asset_a_id, asset_b_id));
            Ok(())
        })
    }

    /// `get_order_book(base, quote, limit)`.
    pub fn get_order_book(
        &self,
        base: &str,
        quote: &str,
        limit: u32,
    ) -> Result<OrderBook, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_order_book)?;
        let mut result = OrderBook::new(base, quote);

        self.with_database(|db| {
            let assets = self.get_assets(&[base.to_string(), quote.to_string()], Some(false))?;
            let base_asset = assets[0]
                .as_ref()
                .ok_or_else(|| ApiError::assert(format!("Invalid base asset symbol: {base}")))?;
            let quote_asset = assets[1]
                .as_ref()
                .ok_or_else(|| ApiError::assert(format!("Invalid quote asset symbol: {quote}")))?;
            let base_id = base_asset.asset.get_id();
            let quote_id = quote_asset.asset.get_id();
            let orders = self.get_limit_orders_by_assets(db, &options, base_id, quote_id, limit)?;

            for o in orders {
                let order_price = crate::util::price_to_string_with_assets(
                    &o.sell_price,
                    &base_asset.asset,
                    &quote_asset.asset,
                )?;
                let seller_name = db
                    .get::<AccountObject>(o.seller.to_object_id())?
                    .name
                    .clone();
                let for_sale = o.for_sale as u128;
                let price_base = o.sell_price.base.amount.value() as u128;
                let price_quote = o.sell_price.quote.amount.value() as u128;
                let converted = if price_base == 0 {
                    return Err(ApiError::assert("divide by zero in order price"));
                } else {
                    for_sale
                        .wrapping_mul(price_quote)
                        .wrapping_div(price_base)
                };
                if o.sell_price.base.asset_id == base_id {
                    let quote_amt = quote_asset
                        .asset
                        .amount_to_string(converted as ShareType);
                    let base_amt = base_asset.asset.amount_to_string(o.for_sale);
                    result.bids.push(Order::new(
                        &order_price,
                        &quote_amt,
                        &base_amt,
                        o.get_id(),
                        o.seller,
                        &seller_name,
                        o.expiration,
                    ));
                } else {
                    let quote_amt = quote_asset.asset.amount_to_string(o.for_sale);
                    let base_amt = base_asset
                        .asset
                        .amount_to_string(converted as ShareType);
                    result.asks.push(Order::new(
                        &order_price,
                        &quote_amt,
                        &base_amt,
                        o.get_id(),
                        o.seller,
                        &seller_name,
                        o.expiration,
                    ));
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// The market-history gate: the plugin must be enabled and registered a
    /// source (see [`MarketHistorySource`]).
    fn require_market_history(&self) -> Result<Rc<dyn MarketHistorySource>, ApiError> {
        if !self.options().has_market_history_plugin {
            return Err(ApiError::assert("Market history plugin is not enabled."));
        }
        self.app
            .market_history_source()
            .ok_or_else(|| ApiError::assert("Market history plugin has no registered source"))
    }

    /// `get_ticker(base, quote)`.
    pub fn get_ticker(&self, base: &str, quote: &str) -> Result<MarketTicker, ApiError> {
        let source = self.require_market_history()?;
        source.get_ticker(base, quote)
    }

    /// `get_24_volume(base, quote)`.
    pub fn get_24_volume(&self, base: &str, quote: &str) -> Result<MarketVolume, ApiError> {
        let source = self.require_market_history()?;
        source.get_24_volume(base, quote)
    }

    /// `get_top_markets(limit)`.
    pub fn get_top_markets(&self, limit: u32) -> Result<Vec<MarketTicker>, ApiError> {
        check_api_limit(u64::from(limit), self.options().api_limit_get_top_markets)?;
        let source = self.require_market_history()?;
        Ok(source.get_top_markets(limit))
    }

    /// `get_trade_history(base, quote, start, stop, limit)`.
    pub fn get_trade_history(
        &self,
        base: &str,
        quote: &str,
        start: TimePointSec,
        stop: TimePointSec,
        limit: u32,
    ) -> Result<Vec<MarketTrade>, ApiError> {
        check_api_limit(
            u64::from(limit),
            self.options().api_limit_get_trade_history,
        )?;
        let source = self.require_market_history()?;
        Ok(source.get_trade_history(base, quote, start, stop, limit))
    }

    /// `get_trade_history_by_sequence(base, quote, start, stop, limit)`.
    pub fn get_trade_history_by_sequence(
        &self,
        base: &str,
        quote: &str,
        start: i64,
        stop: TimePointSec,
        limit: u32,
    ) -> Result<Vec<MarketTrade>, ApiError> {
        check_api_limit(
            u64::from(limit),
            self.options().api_limit_get_trade_history_by_sequence,
        )?;
        let source = self.require_market_history()?;
        Ok(source.get_trade_history_by_sequence(base, quote, start, stop, limit))
    }

    ////////////////////////////////////////////////
    // Liquidity pools
    ////////////////////////////////////////////////

    /// `get_liquidity_pools_by_asset_x(limit, start_id, with_statistics, x...)`.
    fn get_liquidity_pools_by_asset_x<K>(
        &self,
        options: &ApplicationOptions,
        olimit: Option<u32>,
        ostart_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
        store: impl for<'x> Fn(
            &'x chain_core::defi::LiquidityPoolIndices,
        ) -> &'x chain_core::prelude::OrderedUnique<K, ObjectIdType>,
        lower: impl Fn(LiquidityPoolId) -> K,
        belongs: impl Fn(&K) -> bool,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError>
    where
        K: Ord,
    {
        let configured_limit = options.api_limit_get_liquidity_pools;
        let limit = olimit.unwrap_or(configured_limit);
        check_api_limit(u64::from(limit), configured_limit)?;
        let with_stats = with_statistics.unwrap_or(false);

        self.with_database(|db| {
            let index = db.get_index_type::<chain_core::defi::LiquidityPoolIndex>()?;
            let start_pool_id = ostart_id.unwrap_or_default();
            let mut results = Vec::with_capacity(limit as usize);
            for (key, id) in store(index.indices()).range(lower(start_pool_id)..) {
                if !belongs(key) || results.len() >= limit as usize {
                    break;
                }
                if let Some(pool) = index.indices().get(*id) {
                    results.push(self.extend_liquidity_pool(db, pool.clone(), with_stats)?);
                }
            }
            Ok(results)
        })
    }

    /// `extend_liquidity_pool(pool, with_stats)`.
    fn extend_liquidity_pool(
        &self,
        _db: &Database,
        pool: chain_core::defi::LiquidityPoolObject,
        with_stats: bool,
    ) -> Result<ExtendedLiquidityPoolObject, ApiError> {
        let pool_id = pool.get_id();
        let mut result = ExtendedLiquidityPoolObject::new(pool);
        result.statistics = if with_stats && self.options().has_market_history_plugin {
            match self.app.market_history_source() {
                Some(source) => source.get_liquidity_pool_ticker(pool_id)?,
                None => None,
            }
        } else {
            None
        };
        Ok(result)
    }

    /// `list_liquidity_pools(limit, start_id, with_statistics)`.
    pub fn list_liquidity_pools(
        &self,
        limit: Option<u32>,
        start_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        self.get_liquidity_pools_by_asset_x(
            &options,
            limit,
            start_id,
            with_statistics,
            |indices| &indices.by_id,
            |start| start.to_object_id(),
            |_| true,
        )
    }

    /// `get_liquidity_pools_by_asset_a(asset_symbol_or_id, limit, start_id,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_asset_a(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        let asset_id = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.get_liquidity_pools_by_asset_x(
            &options,
            limit,
            start_id,
            with_statistics,
            |indices| &indices.by_asset_a,
            |start| (asset_id, start.to_object_id()),
            |(a, _)| *a == asset_id,
        )
    }

    /// `get_liquidity_pools_by_asset_b(asset_symbol_or_id, limit, start_id,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_asset_b(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        let asset_id = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.get_liquidity_pools_by_asset_x(
            &options,
            limit,
            start_id,
            with_statistics,
            |indices| &indices.by_asset_b,
            |start| (asset_id, start.to_object_id()),
            |(b, _)| *b == asset_id,
        )
    }

    /// `get_liquidity_pools_by_one_asset(asset_symbol_or_id, limit, start_id,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_one_asset(
        &self,
        asset_symbol_or_id: &str,
        olimit: Option<u32>,
        ostart_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        if !options.has_api_helper_indexes_plugin {
            return Err(ApiError::assert(
                "api_helper_indexes plugin is not enabled on this server.",
            ));
        }
        let configured_limit = options.api_limit_get_liquidity_pools;
        let limit = olimit.unwrap_or(configured_limit);
        check_api_limit(u64::from(limit), configured_limit)?;
        let asset_id = self.get_asset_id_from_string(asset_symbol_or_id)?;
        let with_stats = with_statistics.unwrap_or(false);
        let start_id = ostart_id.unwrap_or_default();

        self.with_database(|db| {
            let pools = build_asset_in_liquidity_pools_index(db)?;
            let empty = BTreeSet::new();
            let pool_ids = pools.get(&asset_id).unwrap_or(&empty);
            let mut results = Vec::with_capacity(limit as usize);
            let index = db.get_index_type::<chain_core::defi::LiquidityPoolIndex>()?;
            for id in pool_ids.range(start_id..) {
                if results.len() >= limit as usize {
                    break;
                }
                if let Some(pool) = index.indices().get(id.to_object_id()) {
                    results.push(self.extend_liquidity_pool(db, pool.clone(), with_stats)?);
                }
            }
            Ok(results)
        })
    }

    /// `get_liquidity_pools_by_both_assets(a, b, limit, start_id,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_both_assets(
        &self,
        asset_symbol_or_id_a: &str,
        asset_symbol_or_id_b: &str,
        limit: Option<u32>,
        start_id: Option<LiquidityPoolId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        let mut asset_id_a = self.get_asset_id_from_string(asset_symbol_or_id_a)?;
        let mut asset_id_b = self.get_asset_id_from_string(asset_symbol_or_id_b)?;
        if asset_id_a > asset_id_b {
            std::mem::swap(&mut asset_id_a, &mut asset_id_b);
        }
        self.get_liquidity_pools_by_asset_x(
            &options,
            limit,
            start_id,
            with_statistics,
            |indices| &indices.by_asset_ab,
            |start| (asset_id_a, asset_id_b, start.to_object_id()),
            |(a, b, _)| *a == asset_id_a && *b == asset_id_b,
        )
    }

    /// `get_liquidity_pools(ids, subscribe, with_statistics)`.
    pub fn get_liquidity_pools(
        &self,
        ids: &[LiquidityPoolId],
        subscribe: Option<bool>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<Option<ExtendedLiquidityPoolObject>>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_liquidity_pools;
        if ids.len() as u64 > u64::from(configured_limit) {
            return Err(ApiError::assert(format!(
                "size of the querying list can not be greater than {configured_limit}"
            )));
        }
        let with_stats = with_statistics.unwrap_or(false);
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(ids.len());
        self.with_database(|db| {
            for id in ids {
                match db.find::<chain_core::defi::LiquidityPoolObject>(id.to_object_id())? {
                    Some(pool) => {
                        let extended =
                            self.extend_liquidity_pool(db, pool.clone(), with_stats)?;
                        if to_subscribe {
                            self.subscribe_to_item(id.to_object_id());
                            if let Some(statistics) = &extended.statistics {
                                let _ = statistics;
                                // The ticker's id would be subscribed here once
                                // the market-history plugin is ported.
                            }
                        }
                        result.push(Some(extended));
                    }
                    None => result.push(None),
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `get_liquidity_pools_by_share_asset(asset_symbols_or_ids, subscribe,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_share_asset(
        &self,
        asset_symbols_or_ids: &[String],
        subscribe: Option<bool>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<Option<ExtendedLiquidityPoolObject>>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_liquidity_pools;
        if asset_symbols_or_ids.len() as u64 > u64::from(configured_limit) {
            return Err(ApiError::assert(format!(
                "size of the querying list can not be greater than {configured_limit}"
            )));
        }
        let with_stats = with_statistics.unwrap_or(false);
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        let mut result = Vec::with_capacity(asset_symbols_or_ids.len());
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            for id_or_name in asset_symbols_or_ids {
                let Some(asset) = helper.get_asset_from_string(id_or_name, false)? else {
                    result.push(None);
                    continue;
                };
                if !asset.is_liquidity_pool_share_asset() {
                    result.push(None);
                    continue;
                }
                let pool_id = asset
                    .for_liquidity_pool
                    .ok_or_else(|| ApiError::assert("share asset without a pool"))?;
                let pool = db.get::<chain_core::defi::LiquidityPoolObject>(
                    pool_id.to_object_id(),
                )?;
                let extended = self.extend_liquidity_pool(db, pool.clone(), with_stats)?;
                if to_subscribe {
                    self.subscribe_to_item(pool_id.to_object_id());
                }
                result.push(Some(extended));
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// `get_liquidity_pools_by_owner(account_name_or_id, limit, start_id,
    /// with_statistics)`.
    pub fn get_liquidity_pools_by_owner(
        &self,
        account_name_or_id: &str,
        olimit: Option<u32>,
        ostart_id: Option<AssetId>,
        with_statistics: Option<bool>,
    ) -> Result<Vec<ExtendedLiquidityPoolObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_liquidity_pools;
        let limit = olimit.unwrap_or(configured_limit);
        check_api_limit(u64::from(limit), configured_limit)?;
        let with_stats = with_statistics.unwrap_or(false);

        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let owner = helper.get_account_id_from_string(account_name_or_id)?;
            let start_asset_id = ostart_id.unwrap_or_default();
            let assets = db.get_index_type::<AssetIndex>()?;
            let mut results = Vec::with_capacity(limit as usize);
            for ((issuer, _), id) in assets
                .indices()
                .by_issuer
                .range((owner, start_asset_id.to_object_id())..)
            {
                if *issuer != owner || results.len() >= limit as usize {
                    break;
                }
                let asset = assets.indices().get(*id).expect("indexed asset");
                if !asset.is_liquidity_pool_share_asset() {
                    continue;
                }
                let pool_id = asset
                    .for_liquidity_pool
                    .ok_or_else(|| ApiError::assert("share asset without a pool"))?;
                let pool =
                    db.get::<chain_core::defi::LiquidityPoolObject>(pool_id.to_object_id())?;
                results.push(self.extend_liquidity_pool(db, pool.clone(), with_stats)?);
            }
            Ok(results)
        })
    }

    ////////////////////////////////////////////////
    // SameT Funds
    ////////////////////////////////////////////////

    /// `list_samet_funds(limit, start_id)`.
    pub fn list_samet_funds(
        &self,
        limit: Option<u32>,
        start_id: Option<SametFundId>,
    ) -> Result<Vec<chain_core::defi::SametFundObject>, ApiError> {
        let options = self.options();
        self.with_database(|db| {
            let index = db.get_index_type::<SametFundIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_samet_funds,
                index,
                limit,
                start_id,
                |indices| &indices.by_id,
                |start| start.to_object_id(),
                |_| true,
            )
        })
    }

    /// `get_samet_funds_by_owner(account_name_or_id, limit, start_id)`.
    pub fn get_samet_funds_by_owner(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<SametFundId>,
    ) -> Result<Vec<chain_core::defi::SametFundObject>, ApiError> {
        let options = self.options();
        let owner = self.get_account_id_from_string(account_name_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<SametFundIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_samet_funds,
                index,
                limit,
                start_id,
                |indices| &indices.by_owner,
                |start| (owner, start.to_object_id()),
                |(fund_owner, _)| *fund_owner == owner,
            )
        })
    }

    /// `get_samet_funds_by_asset(asset_symbol_or_id, limit, start_id)`.
    pub fn get_samet_funds_by_asset(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<SametFundId>,
    ) -> Result<Vec<chain_core::defi::SametFundObject>, ApiError> {
        let options = self.options();
        let asset_type = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<SametFundIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_samet_funds,
                index,
                limit,
                start_id,
                |indices| &indices.by_asset_type,
                |start| (asset_type, start.to_object_id()),
                |(asset, _)| *asset == asset_type,
            )
        })
    }

    ////////////////////////////////////////////////
    // Credit offers and credit deals
    ////////////////////////////////////////////////

    /// `list_credit_offers(limit, start_id)`.
    pub fn list_credit_offers(
        &self,
        limit: Option<u32>,
        start_id: Option<CreditOfferId>,
    ) -> Result<Vec<chain_core::defi::CreditOfferObject>, ApiError> {
        let options = self.options();
        self.with_database(|db| {
            let index = db.get_index_type::<CreditOfferIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_id,
                |start| start.to_object_id(),
                |_| true,
            )
        })
    }

    /// `get_credit_offers_by_owner(account_name_or_id, limit, start_id)`.
    pub fn get_credit_offers_by_owner(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditOfferId>,
    ) -> Result<Vec<chain_core::defi::CreditOfferObject>, ApiError> {
        let options = self.options();
        let owner = self.get_account_id_from_string(account_name_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditOfferIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_owner,
                |start| (owner, start.to_object_id()),
                |(offer_owner, _)| *offer_owner == owner,
            )
        })
    }

    /// `get_credit_offers_by_asset(asset_symbol_or_id, limit, start_id)`.
    pub fn get_credit_offers_by_asset(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditOfferId>,
    ) -> Result<Vec<chain_core::defi::CreditOfferObject>, ApiError> {
        let options = self.options();
        let asset_type = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditOfferIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_asset_type,
                |start| (asset_type, start.to_object_id()),
                |(asset, _)| *asset == asset_type,
            )
        })
    }

    /// `list_credit_deals(limit, start_id)`.
    pub fn list_credit_deals(
        &self,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_id,
                |start| start.to_object_id(),
                |_| true,
            )
        })
    }

    /// `get_credit_deals_by_offer_id(offer_id, limit, start_id)`.
    pub fn get_credit_deals_by_offer_id(
        &self,
        offer_id: CreditOfferId,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_offer_id,
                |start| (offer_id, start.to_object_id()),
                |(offer, _)| *offer == offer_id,
            )
        })
    }

    /// `get_credit_deals_by_offer_owner(account_name_or_id, limit, start_id)`.
    pub fn get_credit_deals_by_offer_owner(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        let owner = self.get_account_id_from_string(account_name_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_offer_owner,
                |start| (owner, start.to_object_id()),
                |(deal_owner, _)| *deal_owner == owner,
            )
        })
    }

    /// `get_credit_deals_by_borrower(account_name_or_id, limit, start_id)`.
    pub fn get_credit_deals_by_borrower(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        let borrower = self.get_account_id_from_string(account_name_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_borrower,
                |start| (borrower, start.to_object_id()),
                |(deal_borrower, _)| *deal_borrower == borrower,
            )
        })
    }

    /// `get_credit_deals_by_debt_asset(asset_symbol_or_id, limit, start_id)`.
    pub fn get_credit_deals_by_debt_asset(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        let asset_type = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_debt_asset,
                |start| (asset_type, start.to_object_id()),
                |(asset, _)| *asset == asset_type,
            )
        })
    }

    /// `get_credit_deals_by_collateral_asset(asset_symbol_or_id, limit,
    /// start_id)`.
    pub fn get_credit_deals_by_collateral_asset(
        &self,
        asset_symbol_or_id: &str,
        limit: Option<u32>,
        start_id: Option<CreditDealId>,
    ) -> Result<Vec<chain_core::defi::CreditDealObject>, ApiError> {
        let options = self.options();
        let asset_type = self.get_asset_id_from_string(asset_symbol_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<CreditDealIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_credit_offers,
                index,
                limit,
                start_id,
                |indices| &indices.by_collateral_asset,
                |start| (asset_type, start.to_object_id()),
                |(asset, _)| *asset == asset_type,
            )
        })
    }

    ////////////////////////////////////////////////
    // Witnesses
    ////////////////////////////////////////////////

    /// `get_witnesses(witness_ids)`.
    pub fn get_witnesses(
        &self,
        witness_ids: &[WitnessId],
    ) -> Result<Vec<Option<chain_core::governance::WitnessObject>>, ApiError> {
        self.with_database(|db| {
            let mut result = Vec::with_capacity(witness_ids.len());
            for id in witness_ids {
                result.push(db.find::<chain_core::governance::WitnessObject>(id.to_object_id())?.cloned());
            }
            Ok(result)
        })
    }

    /// `get_witness_by_account(account_id_or_name)`.
    pub fn get_witness_by_account(
        &self,
        account_id_or_name: &str,
    ) -> Result<Option<chain_core::governance::WitnessObject>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<WitnessIndex>()?;
            Ok(index
                .indices()
                .by_account
                .find(&account)
                .and_then(|id| index.indices().get(*id))
                .cloned())
        })
    }

    /// `lookup_witness_accounts(lower_bound_name, limit)`.
    pub fn lookup_witness_accounts(
        &self,
        lower_bound_name: &str,
        limit: u32,
    ) -> Result<BTreeMap<String, WitnessId>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_lookup_witness_accounts)?;
        self.with_database(|db| {
            let witnesses = db.get_index_type::<WitnessIndex>()?;
            let mut by_name = BTreeMap::new();
            for (_, id) in witnesses.indices().by_id.iter() {
                let witness = witnesses.indices().get(*id).expect("indexed witness");
                if let Some(account) = db.find_object(witness.witness_account.to_object_id()) {
                    let account = account
                        .as_any()
                        .downcast_ref::<AccountObject>()
                        .expect("an account id points at an account");
                    if account.name >= lower_bound_name.to_string() {
                        by_name.insert(account.name.clone(), witness.get_id());
                    }
                }
            }
            let mut remaining = limit as usize;
            if by_name.len() > remaining {
                let keys: Vec<String> = by_name.keys().skip(remaining).cloned().collect();
                for key in keys {
                    by_name.remove(&key);
                }
            }
            remaining = 0;
            let _ = remaining;
            Ok(by_name)
        })
    }

    /// `get_witness_count()`.
    pub fn get_witness_count(&self) -> Result<u64, ApiError> {
        self.with_database(|db| Ok(db.get_index_type::<WitnessIndex>()?.indices().by_id.len() as u64))
    }

    ////////////////////////////////////////////////
    // Committee members
    ////////////////////////////////////////////////

    /// `get_committee_members(committee_member_ids)`.
    pub fn get_committee_members(
        &self,
        committee_member_ids: &[CommitteeMemberId],
    ) -> Result<Vec<Option<chain_core::governance::CommitteeMemberObject>>, ApiError> {
        self.with_database(|db| {
            let mut result = Vec::with_capacity(committee_member_ids.len());
            for id in committee_member_ids {
                result.push(
                    db.find::<chain_core::governance::CommitteeMemberObject>(id.to_object_id())?
                        .cloned(),
                );
            }
            Ok(result)
        })
    }

    /// `get_committee_member_by_account(account_id_or_name)`.
    pub fn get_committee_member_by_account(
        &self,
        account_id_or_name: &str,
    ) -> Result<Option<chain_core::governance::CommitteeMemberObject>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<CommitteeMemberIndex>()?;
            Ok(index
                .indices()
                .by_account
                .find(&account)
                .and_then(|id| index.indices().get(*id))
                .cloned())
        })
    }

    /// `lookup_committee_member_accounts(lower_bound_name, limit)`.
    pub fn lookup_committee_member_accounts(
        &self,
        lower_bound_name: &str,
        limit: u32,
    ) -> Result<BTreeMap<String, CommitteeMemberId>, ApiError> {
        let options = self.options();
        check_api_limit(
            u64::from(limit),
            options.api_limit_lookup_committee_member_accounts,
        )?;
        self.with_database(|db| {
            let members = db.get_index_type::<CommitteeMemberIndex>()?;
            let mut by_name = BTreeMap::new();
            for (_, id) in members.indices().by_id.iter() {
                let member = members.indices().get(*id).expect("indexed committee member");
                if let Some(account) = db.find_object(member.committee_member_account.to_object_id()) {
                    let account = account
                        .as_any()
                        .downcast_ref::<AccountObject>()
                        .expect("an account id points at an account");
                    if account.name >= lower_bound_name.to_string() {
                        by_name.insert(account.name.clone(), member.get_id());
                    }
                }
            }
            let extra: Vec<String> = by_name.keys().skip(limit as usize).cloned().collect();
            for key in extra {
                by_name.remove(&key);
            }
            Ok(by_name)
        })
    }

    /// `get_committee_count()`.
    pub fn get_committee_count(&self) -> Result<u64, ApiError> {
        self.with_database(|db| {
            Ok(db.get_index_type::<CommitteeMemberIndex>()?.indices().by_id.len() as u64)
        })
    }

    ////////////////////////////////////////////////
    // Workers
    ////////////////////////////////////////////////

    /// `get_all_workers(is_expired)`.
    pub fn get_all_workers(
        &self,
        is_expired: Option<bool>,
    ) -> Result<Vec<chain_core::governance::WorkerObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<WorkerIndex>()?;
            let mut result = Vec::new();
            match is_expired {
                None => {
                    for (_, id) in index.indices().by_id.iter() {
                        if let Some(worker) = index.indices().get(*id) {
                            result.push(worker.clone());
                        }
                    }
                }
                Some(expired) => {
                    let now = db.head_block_time();
                    // The C++ ranges overlap at exactly `now`: upper_bound for
                    // the expired query, lower_bound for the other.
                    let range: Box<dyn Iterator<Item = (&TimePointSec, &[ObjectIdType])>> =
                        if expired {
                            Box::new(index.indices().by_end_date.range(..=now))
                        } else {
                            Box::new(index.indices().by_end_date.range(now..))
                        };
                    for (_, ids) in range {
                        for id in ids {
                            if let Some(worker) = index.indices().get(*id) {
                                result.push(worker.clone());
                            }
                        }
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_workers_by_account(account_id_or_name)`.
    pub fn get_workers_by_account(
        &self,
        account_id_or_name: &str,
    ) -> Result<Vec<chain_core::governance::WorkerObject>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<WorkerIndex>()?;
            let mut result = Vec::new();
            for id in index.indices().by_account.find(&account).unwrap_or(&[]) {
                if let Some(worker) = index.indices().get(*id) {
                    result.push(worker.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_worker_count()`.
    pub fn get_worker_count(&self) -> Result<u64, ApiError> {
        self.with_database(|db| Ok(db.get_index_type::<WorkerIndex>()?.indices().by_id.len() as u64))
    }

    ////////////////////////////////////////////////
    // Votes
    ////////////////////////////////////////////////

    /// `lookup_vote_ids(votes)`.
    pub fn lookup_vote_ids(&self, votes: &[VoteIdType]) -> Result<Vec<Variant>, ApiError> {
        let options = self.options();
        if votes.len() as u64 > u64::from(options.api_limit_lookup_vote_ids) {
            return Err(ApiError::assert(format!(
                "Number of querying votes can not be greater than {}",
                options.api_limit_lookup_vote_ids
            )));
        }
        self.with_database(|db| lookup_vote_ids_in(db, votes))
    }

    ////////////////////////////////////////////////
    // Authority / validation
    ////////////////////////////////////////////////

    /// `get_transaction_hex(trx)`.
    pub fn get_transaction_hex(&self, trx: &SignedTransaction) -> Result<String, ApiError> {
        Ok(fc_crypto::hex::to_hex(&raw::pack(trx)?))
    }

    /// `get_transaction_hex_without_sig(trx)`.
    pub fn get_transaction_hex_without_sig(&self, trx: &Transaction) -> Result<String, ApiError> {
        Ok(fc_crypto::hex::to_hex(&raw::pack(trx)?))
    }

    /// `get_required_signatures(trx, available_keys)`.
    ///
    /// The signature keys are recovered from the signatures with the native
    /// secp256k1 implementation in `protocol::core::transaction`.
    pub fn get_required_signatures(
        &self,
        trx: &SignedTransaction,
        available_keys: &FlatSet<PublicKey>,
    ) -> Result<BTreeSet<PublicKey>, ApiError> {
        self.with_database(|db| {
            let chain_time = db.head_block_time();
            let allow_non_immediate_owner = chain_time >= hardfork_core_584_time();
            let ignore_custom_op_reqd_auths = must_ignore_custom_op_reqd_auths(chain_time);
            let max_depth = db.get_global_properties().parameters.max_authority_depth as u32;
            let get_active = |id: AccountId| account_active(db, id);
            let get_owner = |id: AccountId| account_owner(db, id);
            Ok(trx.get_required_signatures(
                db.get_chain_id(),
                available_keys,
                &get_active,
                &get_owner,
                allow_non_immediate_owner,
                ignore_custom_op_reqd_auths,
                max_depth,
            )?)
        })
    }

    /// `get_potential_signatures(trx)`: every key that could sign.
    pub fn get_potential_signatures(
        &self,
        trx: &SignedTransaction,
    ) -> Result<BTreeSet<PublicKey>, ApiError> {
        self.with_database(|db| {
            let chain_time = db.head_block_time();
            let allow_non_immediate_owner = chain_time >= hardfork_core_584_time();
            let ignore_custom_op_reqd_auths = must_ignore_custom_op_reqd_auths(chain_time);
            let max_depth = db.get_global_properties().parameters.max_authority_depth as u32;

            let result = RefCell::new(BTreeSet::new());
            let get_active = |id: AccountId| {
                let auth = account_active(db, id)?;
                for key in auth.get_keys() {
                    result.borrow_mut().insert(key);
                }
                Some(auth)
            };
            let get_owner = |id: AccountId| {
                let auth = account_owner(db, id)?;
                for key in auth.get_keys() {
                    result.borrow_mut().insert(key);
                }
                Some(auth)
            };

            trx.get_required_signatures(
                db.get_chain_id(),
                &FlatSet::new(),
                &get_active,
                &get_owner,
                allow_non_immediate_owner,
                ignore_custom_op_reqd_auths,
                max_depth,
            )?;

            // Insert keys in required "other" authorities.
            let mut required_active = FlatSet::new();
            let mut required_owner = FlatSet::new();
            let mut other = Vec::new();
            trx.as_transaction().get_required_authorities(
                &mut required_active,
                &mut required_owner,
                &mut other,
                ignore_custom_op_reqd_auths,
            );
            for auth in &other {
                for key in auth.get_keys() {
                    result.borrow_mut().insert(key);
                }
            }

            Ok(result.into_inner())
        })
    }

    /// `get_potential_address_signatures(trx)`: every address that could
    /// sign.
    pub fn get_potential_address_signatures(
        &self,
        trx: &SignedTransaction,
    ) -> Result<BTreeSet<Address>, ApiError> {
        self.with_database(|db| {
            let chain_time = db.head_block_time();
            let allow_non_immediate_owner = chain_time >= hardfork_core_584_time();
            let ignore_custom_op_reqd_auths = must_ignore_custom_op_reqd_auths(chain_time);
            let max_depth = db.get_global_properties().parameters.max_authority_depth as u32;

            let result = RefCell::new(BTreeSet::new());
            let get_active = |id: AccountId| {
                let auth = account_active(db, id)?;
                for address in auth.get_addresses() {
                    result.borrow_mut().insert(address);
                }
                Some(auth)
            };
            let get_owner = |id: AccountId| {
                let auth = account_owner(db, id)?;
                for address in auth.get_addresses() {
                    result.borrow_mut().insert(address);
                }
                Some(auth)
            };

            trx.get_required_signatures(
                db.get_chain_id(),
                &FlatSet::new(),
                &get_active,
                &get_owner,
                allow_non_immediate_owner,
                ignore_custom_op_reqd_auths,
                max_depth,
            )?;
            Ok(result.into_inner())
        })
    }

    /// `verify_authority(trx)`: `true` when the signatures authorize the
    /// transaction, otherwise the verification error.
    pub fn verify_authority(&self, trx: &SignedTransaction) -> Result<bool, ApiError> {
        self.with_database(|db| {
            let allow_non_immediate_owner = db.head_block_time() >= hardfork_core_584_time();
            let ignore_custom_op_reqd_auths =
                must_ignore_custom_op_reqd_auths(db.head_block_time());
            let max_depth = db.get_global_properties().parameters.max_authority_depth as u32;
            let get_active = |id: AccountId| account_active(db, id);
            let get_owner = |id: AccountId| account_owner(db, id);
            let get_custom = |id: AccountId, op: &Operation| {
                db.get_viable_custom_authorities(id, op, None)
                    .unwrap_or_default()
            };
            trx.verify_authority(
                db.get_chain_id(),
                &get_active,
                &get_owner,
                &get_custom,
                allow_non_immediate_owner,
                ignore_custom_op_reqd_auths,
                max_depth,
            )?;
            Ok(true)
        })
    }

    /// `verify_account_authority(account_name_or_id, signers)`.
    pub fn verify_account_authority(
        &self,
        account_name_or_id: &str,
        signers: &FlatSet<PublicKey>,
    ) -> Result<bool, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_name_or_id)?;
            // A dummy transfer.
            let op = Operation::Transfer(protocol::ops::transfer::TransferOperation {
                from: account,
                ..protocol::ops::transfer::TransferOperation::default()
            });
            let ops = vec![op];
            let get_active = |id: AccountId| account_active(db, id);
            let get_owner = |id: AccountId| account_owner(db, id);
            let get_custom = |_: AccountId, _: &Operation| Vec::new();
            let ignore = must_ignore_custom_op_reqd_auths(db.head_block_time());
            match protocol::core::transaction::verify_authority(
                &ops,
                signers,
                &get_active,
                &get_owner,
                &get_custom,
                true,
                ignore,
                protocol::types::config::MAX_SIG_CHECK_DEPTH,
                false,
                &FlatSet::new(),
                &FlatSet::new(),
            ) {
                Ok(()) => Ok(true),
                Err(_) => Ok(false),
            }
        })
    }

    /// `validate_transaction(trx)`: apply the transaction without keeping the
    /// state.
    pub fn validate_transaction(
        &self,
        trx: &SignedTransaction,
    ) -> Result<ProcessedTransaction, ApiError> {
        self.with_database_mut(|db| Ok(db.validate_transaction(trx)?))
    }

    /// `get_required_fees(ops, asset_id_or_symbol)`.
    pub fn get_required_fees(
        &self,
        ops: &[Operation],
        asset_id_or_symbol: &str,
    ) -> Result<Vec<Variant>, ApiError> {
        self.with_database(|db| {
            let options = self.options();
            let asset = DatabaseApiHelper::new(db, Some(&options))
                .get_asset_from_string(asset_id_or_symbol, true)?
                .expect("a throwing lookup returns an asset");
            // The C++ copies the ops because it mutates them to determine
            // their fees (issue #435).
            let mut ops = ops.to_vec();
            let mut helper = RequiredFeesHelper {
                current_fee_schedule: db.current_fee_schedule().clone(),
                core_exchange_rate: asset.options.core_exchange_rate,
                max_recursion: GET_REQUIRED_FEES_MAX_RECURSION,
                current_recursion: 0,
            };
            let mut result = Vec::with_capacity(ops.len());
            for op in ops.iter_mut() {
                result.push(helper.set_op_fees(op)?);
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // Proposed transactions
    ////////////////////////////////////////////////

    /// `get_proposed_transactions(account_id_or_name)`.
    pub fn get_proposed_transactions(
        &self,
        account_id_or_name: &str,
    ) -> Result<Vec<chain_core::proposal::ProposalObject>, ApiError> {
        let options = self.options();
        if !options.has_api_helper_indexes_plugin {
            return Err(ApiError::assert(
                "api_helper_indexes plugin is not enabled on this server.",
            ));
        }
        self.with_database(|db| {
            let id = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let approvals = build_required_approval_index(db)?;
            let mut result = Vec::new();
            if let Some(proposal_ids) = approvals.account_to_proposals.get(&id) {
                let index = db.get_index_type::<ProposalIndex>()?;
                for proposal_id in proposal_ids {
                    result.push(index.indices().get(proposal_id.to_object_id()).ok_or_else(|| {
                        ApiError::assert(format!("proposal {proposal_id} is indexed but missing"))
                    })?.clone());
                }
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // Blinded balances
    ////////////////////////////////////////////////

    /// `get_blinded_balances(commitments)`.
    ///
    /// The C++ takes a `flat_set<commitment_type>`. `Commitment` does not
    /// implement the protocol crate's `SortKey`, so the parameter is a
    /// `BTreeSet`, which has the same sorted-unique semantics.
    pub fn get_blinded_balances(
        &self,
        commitments: &BTreeSet<protocol::auth::confidential::Commitment>,
    ) -> Result<Vec<chain_core::misc::BlindedBalanceObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<BlindedBalanceIndex>()?;
            let mut result = Vec::with_capacity(commitments.len());
            for commitment in commitments.iter() {
                if let Some(id) = index.indices().by_commitment.find(commitment) {
                    if let Some(obj) = index.indices().get(*id) {
                        result.push(obj.clone());
                    }
                }
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // Withdrawals
    ////////////////////////////////////////////////

    /// `get_withdraw_permissions_by_giver(account_id_or_name, start, limit)`.
    pub fn get_withdraw_permissions_by_giver(
        &self,
        account_id_or_name: &str,
        start: WithdrawPermissionId,
        limit: u32,
    ) -> Result<Vec<chain_core::withdraw_permission::WithdrawPermissionObject>, ApiError> {
        let options = self.options();
        check_api_limit(
            u64::from(limit),
            options.api_limit_get_withdraw_permissions_by_giver,
        )?;
        self.with_database(|db| {
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<WithdrawPermissionIndex>()?;
            let mut result = Vec::new();
            for (_, id) in index
                .indices()
                .by_from
                .range((account, start.to_object_id())..)
            {
                let entry = index.indices().get(*id).expect("indexed withdraw permission");
                if entry.withdraw_from_account != account || result.len() >= limit as usize {
                    break;
                }
                result.push(entry.clone());
            }
            Ok(result)
        })
    }

    /// `get_withdraw_permissions_by_recipient(account_id_or_name, start,
    /// limit)`.
    pub fn get_withdraw_permissions_by_recipient(
        &self,
        account_id_or_name: &str,
        start: WithdrawPermissionId,
        limit: u32,
    ) -> Result<Vec<chain_core::withdraw_permission::WithdrawPermissionObject>, ApiError> {
        let options = self.options();
        check_api_limit(
            u64::from(limit),
            options.api_limit_get_withdraw_permissions_by_recipient,
        )?;
        self.with_database(|db| {
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<WithdrawPermissionIndex>()?;
            let mut result = Vec::new();
            for (_, id) in index
                .indices()
                .by_authorized
                .range((account, start.to_object_id())..)
            {
                let entry = index.indices().get(*id).expect("indexed withdraw permission");
                if entry.authorized_account != account || result.len() >= limit as usize {
                    break;
                }
                result.push(entry.clone());
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // HTLC
    ////////////////////////////////////////////////

    /// `get_htlc(id, subscribe)`.
    pub fn get_htlc(
        &self,
        id: HtlcId,
        subscribe: Option<bool>,
    ) -> Result<Option<HtlcObject>, ApiError> {
        let to_subscribe = self.get_whether_to_subscribe(subscribe);
        self.with_database(|db| {
            let index = db.get_index_type::<HtlcIndex>()?;
            let found = index.indices().get(id.to_object_id()).cloned();
            if found.is_some() && to_subscribe {
                self.subscribe_to_item(id.to_object_id());
            }
            Ok(found)
        })
    }

    /// `get_htlc_by_from(account_id_or_name, start, limit)`.
    pub fn get_htlc_by_from(
        &self,
        account_id_or_name: &str,
        start: HtlcId,
        limit: u32,
    ) -> Result<Vec<HtlcObject>, ApiError> {
        self.get_htlcs_by(true, account_id_or_name, start, limit)
    }

    /// `get_htlc_by_to(account_id_or_name, start, limit)`.
    pub fn get_htlc_by_to(
        &self,
        account_id_or_name: &str,
        start: HtlcId,
        limit: u32,
    ) -> Result<Vec<HtlcObject>, ApiError> {
        self.get_htlcs_by(false, account_id_or_name, start, limit)
    }

    fn get_htlcs_by(
        &self,
        from: bool,
        account_id_or_name: &str,
        start: HtlcId,
        limit: u32,
    ) -> Result<Vec<HtlcObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_get_htlc_by)?;
        self.with_database(|db| {
            let account = DatabaseApiHelper::new(db, Some(&options))
                .get_account_id_from_string(account_id_or_name)?;
            let index = db.get_index_type::<HtlcIndex>()?;
            let mut result = Vec::new();
            if from {
                for (_, id) in index
                    .indices()
                    .by_from_id
                    .range((account, start.to_object_id())..)
                {
                    let entry = index.indices().get(*id).expect("indexed htlc");
                    if entry.transfer.from != account || result.len() >= limit as usize {
                        break;
                    }
                    result.push(entry.clone());
                }
            } else {
                for (_, id) in index
                    .indices()
                    .by_to_id
                    .range((account, start.to_object_id())..)
                {
                    let entry = index.indices().get(*id).expect("indexed htlc");
                    if entry.transfer.to != account || result.len() >= limit as usize {
                        break;
                    }
                    result.push(entry.clone());
                }
            }
            Ok(result)
        })
    }

    /// `list_htlcs(start, limit)`.
    pub fn list_htlcs(&self, start: HtlcId, limit: u32) -> Result<Vec<HtlcObject>, ApiError> {
        let options = self.options();
        check_api_limit(u64::from(limit), options.api_limit_list_htlcs)?;
        self.with_database(|db| {
            let index = db.get_index_type::<HtlcIndex>()?;
            let mut result = Vec::new();
            for (_, id) in index.indices().by_id.range(start.to_object_id()..) {
                if result.len() >= limit as usize {
                    break;
                }
                if let Some(entry) = index.indices().get(*id) {
                    result.push(entry.clone());
                }
            }
            Ok(result)
        })
    }

    ////////////////////////////////////////////////
    // Tickets
    ////////////////////////////////////////////////

    /// `list_tickets(limit, start_id)`.
    pub fn list_tickets(
        &self,
        limit: Option<u32>,
        start_id: Option<TicketId>,
    ) -> Result<Vec<chain_core::ticket::TicketObject>, ApiError> {
        let options = self.options();
        self.with_database(|db| {
            let index = db.get_index_type::<TicketIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_tickets,
                index,
                limit,
                start_id,
                |indices| &indices.by_id,
                |start| start.to_object_id(),
                |_| true,
            )
        })
    }

    /// `get_tickets_by_account(account_name_or_id, limit, start_id)`.
    pub fn get_tickets_by_account(
        &self,
        account_name_or_id: &str,
        limit: Option<u32>,
        start_id: Option<TicketId>,
    ) -> Result<Vec<chain_core::ticket::TicketObject>, ApiError> {
        let options = self.options();
        let account = self.get_account_id_from_string(account_name_or_id)?;
        self.with_database(|db| {
            let index = db.get_index_type::<TicketIndex>()?;
            DatabaseApiHelper::new(db, Some(&options)).get_objects_by_x(
                |options| options.api_limit_get_tickets,
                index,
                limit,
                start_id,
                |indices| &indices.by_account,
                |start| (account, start.to_object_id()),
                |(owner, _)| *owner == account,
            )
        })
    }
}

/// `GET_REQUIRED_FEES_MAX_RECURSION`.
pub const GET_REQUIRED_FEES_MAX_RECURSION: u32 = 4;

/// The `get_required_fees_helper` of `database_api.cpp`.
struct RequiredFeesHelper {
    current_fee_schedule: protocol::asset::fee_schedule::FeeSchedule,
    core_exchange_rate: Price,
    max_recursion: u32,
    current_recursion: u32,
}

impl RequiredFeesHelper {
    /// `set_op_fees(op)`.
    fn set_op_fees(&mut self, op: &mut Operation) -> Result<Variant, ApiError> {
        if matches!(op, Operation::ProposalCreate(_)) {
            return self.set_proposal_create_op_fees(op);
        }
        let fee = self.set_fee_operation(op)?;
        Ok(fee.to_variant(GRAPHENE_NET_MAX_NESTED_OBJECTS)?)
    }

    /// One non-proposal operation: `current_fee_schedule.set_fee(op, cer)`.
    fn set_fee_operation(&mut self, op: &mut Operation) -> Result<Asset, ApiError> {
        let fee = match op {
            Operation::Transfer(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LimitOrderCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LimitOrderCancel(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CallOrderUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::FillOrder(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AccountCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AccountUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AccountWhitelist(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AccountUpgrade(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AccountTransfer(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetUpdateBitasset(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetUpdateFeedProducers(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetIssue(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetReserve(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetFundFeePool(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetSettle(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetGlobalSettle(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetPublishFeed(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WitnessCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WitnessUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::ProposalUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::ProposalDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WithdrawPermissionCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WithdrawPermissionUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WithdrawPermissionClaim(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WithdrawPermissionDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CommitteeMemberCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CommitteeMemberUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CommitteeMemberUpdateGlobalParameters(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::VestingBalanceCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::VestingBalanceWithdraw(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::WorkerCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::Custom(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::Assert(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::BalanceClaim(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::OverrideTransfer(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::TransferToBlind(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::BlindTransfer(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::TransferFromBlind(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetSettleCancel(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetClaimFees(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::FbaDistribute(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::BidCollateral(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::ExecuteBid(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetClaimPool(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::AssetUpdateIssuer(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::HtlcCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::HtlcRedeem(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::HtlcRedeemed(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::HtlcExtend(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::HtlcRefund(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CustomAuthorityCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CustomAuthorityUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CustomAuthorityDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::TicketCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::TicketUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolDeposit(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolWithdraw(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolExchange(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::SametFundCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::SametFundDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::SametFundUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::SametFundBorrow(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::SametFundRepay(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditOfferCreate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditOfferDelete(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditOfferUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditOfferAccept(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditDealRepay(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditDealExpired(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LiquidityPoolUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::CreditDealUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::LimitOrderUpdate(o) => self.current_fee_schedule.set_fee(o, &self.core_exchange_rate)?,
            Operation::ProposalCreate(_) => unreachable!("handled by the caller"),
        };
        Ok(fee)
    }

    /// `set_proposal_create_op_fees(op)`.
    fn set_proposal_create_op_fees(&mut self, op: &mut Operation) -> Result<Variant, ApiError> {
        let Operation::ProposalCreate(proposal_op) = op else {
            unreachable!("only called for proposal_create_operation");
        };
        let mut nested = Vec::new();
        for prop_op in proposal_op.proposed_ops.iter_mut() {
            if self.current_recursion >= self.max_recursion {
                return Err(ApiError::assert("max recursion depth reached"));
            }
            self.current_recursion += 1;
            nested.push(self.set_op_fees(&mut prop_op.op)?);
            self.current_recursion -= 1;
        }
        let fee = self
            .current_fee_schedule
            .set_fee(proposal_op, &self.core_exchange_rate)?;
        let mut result = Vec::with_capacity(2);
        result.push(fee.to_variant(GRAPHENE_NET_MAX_NESTED_OBJECTS)?);
        result.push(Variant::Array(nested));
        Ok(Variant::Array(result))
    }
}

/// `GRAPHENE_NET_MAX_NESTED_OBJECTS`, from `net-core`'s config: the depth limit
/// used when an API converts an object for the network layer.
pub const GRAPHENE_NET_MAX_NESTED_OBJECTS: u32 = 250;

// ---------------------------------------------------------------------------
// The JSON-RPC method table
// ---------------------------------------------------------------------------

/// One JSON-RPC argument. A missing trailing argument is `null`, so
/// `Option<T>` parameters may be omitted.
fn next_arg<T: FromVariant>(args: &[Variant], index: &mut usize) -> Result<T, ApiError> {
    let value = args.get(*index).cloned().unwrap_or(Variant::Null);
    *index += 1;
    T::from_variant(&value, GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)
}

/// Pass a bound argument to the API method: `ref` means the method takes a
/// reference (`&String` coerces to `&str`, `&Vec<T>` to `&[T]`).
macro_rules! call_arg {
    ($arg:ident value) => {
        $arg
    };
    ($arg:ident by_ref) => {
        &$arg
    };
}

/// The explicit replacement for `fc::api<database_api>`'s reflection: each
/// entry is the method name, the argument types, and the ported method.
///
/// The argument types are the owned forms: `Vec<String> ref` is a `&[String]`
/// parameter, `String ref` a `&str`.
macro_rules! dispatch_methods {
    ($self:ident, $method:ident, $args:ident, {
        $( $name:literal => $call:ident [ $( $arg:ident $mode:ident : $ty:ty ),* $(,)? ] ),* $(,)?
    }) => {
        match $method {
            $(
                $name => {
                    let mut index = 0usize;
                    $(
                        let $arg: $ty = next_arg($args, &mut index)?;
                    )*
                    let result = $self.$call($( call_arg!($arg $mode) ),*)?;
                    result.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)
                }
            )*
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    };
}

/// How a JSON-RPC callback id becomes the function the API stores: the
/// connection sends a notice with that id.
pub type CallbackFactory<'a> = dyn Fn(u64) -> Callback + 'a;

/// One callback argument: an id, or `null`/absent for none.
fn callback_arg(
    value: Option<&Variant>,
    callback: &CallbackFactory<'_>,
) -> Result<Option<Callback>, ApiError> {
    match value {
        None | Some(Variant::Null) => Ok(None),
        Some(value) => {
            let id = value.as_uint64().map_err(ApiError::Variant)?;
            Ok(Some(callback(id)))
        }
    }
}

/// One boolean argument: absent means `false`.
fn bool_arg(value: Option<&Variant>) -> Result<bool, ApiError> {
    match value {
        None | Some(Variant::Null) => Ok(false),
        Some(value) => value.as_bool().map_err(ApiError::Variant),
    }
}

impl DatabaseApi {
    /// `fc::api<database_api>`: call a method by its JSON-RPC name.
    ///
    /// This is the explicit method table that replaces the C++ reflection on
    /// the `fc::api<T>` template arguments. Callback arguments are accepted but
    /// do nothing; [`DatabaseApi::call_method_with`] is the form a connection
    /// uses.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        self.call_method_with(method, args, &|_| Rc::new(|_: &Variant| {}))
    }

    /// [`DatabaseApi::call_method`] with a callback registry: `callback(id)`
    /// is the function stored for a JSON-RPC callback id.
    pub fn call_method_with(
        &self,
        method: &str,
        args: &[Variant],
        callback: &CallbackFactory<'_>,
    ) -> Result<Variant, ApiError> {
        // The one method that cannot fail.
        if method == "get_config" {
            return self
                .get_config()
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant);
        }
        // The methods whose arguments are callbacks (or that return nothing).
        match method {
            "set_subscribe_callback" => {
                let cb = callback_arg(args.first(), callback)?;
                let notify = bool_arg(args.get(1))?;
                self.set_subscribe_callback(cb, notify)?;
                return Ok(Variant::Null);
            }
            "set_pending_transaction_callback" => {
                let cb = callback_arg(args.first(), callback)?;
                self.set_pending_transaction_callback(cb);
                return Ok(Variant::Null);
            }
            "set_block_applied_callback" => {
                let cb = callback_arg(args.first(), callback)?;
                self.set_block_applied_callback(cb);
                return Ok(Variant::Null);
            }
            "set_auto_subscription" => {
                self.set_auto_subscription(bool_arg(args.first())?);
                return Ok(Variant::Null);
            }
            "cancel_all_subscriptions" => {
                self.cancel_all_subscriptions();
                return Ok(Variant::Null);
            }
            "subscribe_to_market" => {
                let cb = callback_arg(args.first(), callback)?
                    .ok_or_else(|| ApiError::assert("a market subscription needs a callback"))?;
                let a = args
                    .get(1)
                    .and_then(|value| value.as_string().ok())
                    .ok_or_else(|| ApiError::assert("expected a base asset"))?;
                let b = args
                    .get(2)
                    .and_then(|value| value.as_string().ok())
                    .ok_or_else(|| ApiError::assert("expected a quote asset"))?;
                self.subscribe_to_market(cb, &a, &b)?;
                return Ok(Variant::Null);
            }
            "unsubscribe_from_market" => {
                let a = args
                    .get(0)
                    .and_then(|value| value.as_string().ok())
                    .ok_or_else(|| ApiError::assert("expected a base asset"))?;
                let b = args
                    .get(1)
                    .and_then(|value| value.as_string().ok())
                    .ok_or_else(|| ApiError::assert("expected a quote asset"))?;
                self.unsubscribe_from_market(&a, &b)?;
                return Ok(Variant::Null);
            }
            _ => {}
        }
        dispatch_methods!(self, method, args, {
            // Objects
            "get_objects" => get_objects[ids by_ref: Vec<ObjectIdType>, subscribe value: Option<bool>],
            // Blocks and transactions
            "get_block_header" => get_block_header[block_num value: u32, with_witness_signature value: Option<bool>],
            "get_block_header_batch" => get_block_header_batch[block_nums by_ref: Vec<u32>, with_witness_signatures value: Option<bool>],
            "get_block" => get_block[block_num value: u32],
            "get_transaction" => get_transaction[block_num value: u32, trx_in_block value: u32],
            "get_recent_transaction_by_id" => get_recent_transaction_by_id[id by_ref: TransactionIdType],
            // Globals
            "get_chain_properties" => get_chain_properties[],
            "get_global_properties" => get_global_properties[],
            "get_chain_id" => get_chain_id[],
            "get_dynamic_global_properties" => get_dynamic_global_properties[],
            "get_next_object_id" => get_next_object_id[space_id value: u8, type_id value: u8, with_pending_transactions value: bool],
            // Keys
            "get_key_references" => get_key_references[keys value: Vec<PublicKey>],
            "is_public_key_registered" => is_public_key_registered[public_key by_ref: String],
            // Accounts
            "get_account_id_from_string" => get_account_id_from_string[name_or_id by_ref: String],
            "get_accounts" => get_accounts[account_names_or_ids by_ref: Vec<String>, subscribe value: Option<bool>],
            "get_full_accounts" => get_full_accounts[names_or_ids by_ref: Vec<String>, subscribe value: Option<bool>],
            "get_top_voters" => get_top_voters[limit value: u32],
            "get_account_by_name" => get_account_by_name[name by_ref: String],
            "get_account_references" => get_account_references[account_id_or_name by_ref: String],
            "lookup_account_names" => lookup_account_names[account_names by_ref: Vec<String>],
            "lookup_accounts" => lookup_accounts[lower_bound_name by_ref: String, limit value: u32, subscribe value: Option<bool>],
            "get_account_count" => get_account_count[],
            // Balances
            "get_account_balances" => get_account_balances[account_name_or_id by_ref: String, assets by_ref: FlatSet<AssetId>],
            "get_named_account_balances" => get_named_account_balances[name by_ref: String, assets by_ref: FlatSet<AssetId>],
            "get_balance_objects" => get_balance_objects[addrs by_ref: Vec<Address>],
            "get_vested_balances" => get_vested_balances[objs by_ref: Vec<BalanceId>],
            "get_vesting_balances" => get_vesting_balances[account_id_or_name by_ref: String],
            // Assets
            "get_asset_id_from_string" => get_asset_id_from_string[symbol_or_id by_ref: String],
            "get_assets" => get_assets[asset_symbols_or_ids by_ref: Vec<String>, subscribe value: Option<bool>],
            "get_assets_from_ids" => get_assets_from_ids[asset_ids by_ref: Vec<AssetId>, subscribe value: Option<bool>],
            "list_assets" => list_assets[lower_bound_symbol by_ref: String, limit value: u32],
            "get_asset_count" => get_asset_count[],
            "get_assets_by_issuer" => get_assets_by_issuer[issuer_name_or_id by_ref: String, start value: AssetId, limit value: u32],
            "lookup_asset_symbols" => lookup_asset_symbols[symbols_or_ids by_ref: Vec<String>],
            // Markets
            "get_limit_orders" => get_limit_orders[a by_ref: String, b by_ref: String, limit value: u32],
            "get_call_orders" => get_call_orders[a by_ref: String, limit value: u32],
            "get_settle_orders" => get_settle_orders[a by_ref: String, limit value: u32],
            "get_margin_positions" => get_margin_positions[account_name_or_id by_ref: String],
            "get_order_book" => get_order_book[base by_ref: String, quote by_ref: String, limit value: u32],
            "get_ticker" => get_ticker[base by_ref: String, quote by_ref: String],
            "get_24_volume" => get_24_volume[base by_ref: String, quote by_ref: String],
            "get_top_markets" => get_top_markets[limit value: u32],
            "get_trade_history" => get_trade_history[base by_ref: String, quote by_ref: String, start value: TimePointSec, stop value: TimePointSec, limit value: u32],
            "get_trade_history_by_sequence" => get_trade_history_by_sequence[base by_ref: String, quote by_ref: String, start value: i64, stop value: TimePointSec, limit value: u32],
            // Liquidity pools
            "list_liquidity_pools" => list_liquidity_pools[limit value: Option<u32>, start_id value: Option<LiquidityPoolId>, with_statistics value: Option<bool>],
            "get_liquidity_pools" => get_liquidity_pools[ids by_ref: Vec<LiquidityPoolId>, subscribe value: Option<bool>, with_statistics value: Option<bool>],
            "get_liquidity_pools_by_share_asset" => get_liquidity_pools_by_share_asset[asset_symbols_or_ids by_ref: Vec<String>, subscribe value: Option<bool>, with_statistics value: Option<bool>],
            "get_liquidity_pools_by_owner" => get_liquidity_pools_by_owner[account_name_or_id by_ref: String, olimit value: Option<u32>, ostart_id value: Option<AssetId>, with_statistics value: Option<bool>],
            // Samet funds and credit
            "list_samet_funds" => list_samet_funds[limit value: Option<u32>, start_id value: Option<SametFundId>],
            "get_samet_funds_by_owner" => get_samet_funds_by_owner[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<SametFundId>],
            "get_samet_funds_by_asset" => get_samet_funds_by_asset[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<SametFundId>],
            "list_credit_offers" => list_credit_offers[limit value: Option<u32>, start_id value: Option<CreditOfferId>],
            "get_credit_offers_by_owner" => get_credit_offers_by_owner[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditOfferId>],
            "get_credit_offers_by_asset" => get_credit_offers_by_asset[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditOfferId>],
            "list_credit_deals" => list_credit_deals[limit value: Option<u32>, start_id value: Option<CreditDealId>],
            "get_credit_deals_by_offer_id" => get_credit_deals_by_offer_id[offer_id value: CreditOfferId, limit value: Option<u32>, start_id value: Option<CreditDealId>],
            "get_credit_deals_by_offer_owner" => get_credit_deals_by_offer_owner[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditDealId>],
            "get_credit_deals_by_borrower" => get_credit_deals_by_borrower[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditDealId>],
            "get_credit_deals_by_debt_asset" => get_credit_deals_by_debt_asset[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditDealId>],
            "get_credit_deals_by_collateral_asset" => get_credit_deals_by_collateral_asset[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<CreditDealId>],
            // Witnesses, committee, workers
            "get_witnesses" => get_witnesses[witness_ids by_ref: Vec<WitnessId>],
            "get_witness_by_account" => get_witness_by_account[account_id_or_name by_ref: String],
            "lookup_witness_accounts" => lookup_witness_accounts[lower_bound_name by_ref: String, limit value: u32],
            "get_witness_count" => get_witness_count[],
            "get_committee_members" => get_committee_members[committee_member_ids by_ref: Vec<CommitteeMemberId>],
            "get_committee_member_by_account" => get_committee_member_by_account[account_id_or_name by_ref: String],
            "lookup_committee_member_accounts" => lookup_committee_member_accounts[lower_bound_name by_ref: String, limit value: u32],
            "get_committee_count" => get_committee_count[],
            "get_all_workers" => get_all_workers[is_expired value: Option<bool>],
            "get_workers_by_account" => get_workers_by_account[account_id_or_name by_ref: String],
            "get_worker_count" => get_worker_count[],
            "lookup_vote_ids" => lookup_vote_ids[votes by_ref: Vec<VoteIdType>],
            // Transactions
            "get_transaction_hex" => get_transaction_hex[trx by_ref: SignedTransaction],
            "get_transaction_hex_without_sig" => get_transaction_hex_without_sig[trx by_ref: Transaction],
            "get_required_signatures" => get_required_signatures[trx by_ref: SignedTransaction, available_keys by_ref: FlatSet<PublicKey>],
            "get_potential_signatures" => get_potential_signatures[trx by_ref: SignedTransaction],
            "get_potential_address_signatures" => get_potential_address_signatures[trx by_ref: SignedTransaction],
            "verify_authority" => verify_authority[trx by_ref: SignedTransaction],
            "verify_account_authority" => verify_account_authority[account_name_or_id by_ref: String, signers by_ref: FlatSet<PublicKey>],
            "validate_transaction" => validate_transaction[trx by_ref: SignedTransaction],
            "get_required_fees" => get_required_fees[ops by_ref: Vec<Operation>, asset_id_or_symbol by_ref: String],
            "get_proposed_transactions" => get_proposed_transactions[account_id_or_name by_ref: String],
            "get_blinded_balances" => get_blinded_balances[commitments by_ref: BTreeSet<protocol::auth::confidential::Commitment>],
            "get_withdraw_permissions_by_giver" => get_withdraw_permissions_by_giver[account_id_or_name by_ref: String, start value: WithdrawPermissionId, limit value: u32],
            "get_withdraw_permissions_by_recipient" => get_withdraw_permissions_by_recipient[account_id_or_name by_ref: String, start value: WithdrawPermissionId, limit value: u32],
            // HTLCs
            "get_htlc" => get_htlc[id value: HtlcId, subscribe value: Option<bool>],
            "get_htlc_by_from" => get_htlc_by_from[account_id_or_name by_ref: String, start value: HtlcId, limit value: u32],
            "get_htlc_by_to" => get_htlc_by_to[account_id_or_name by_ref: String, start value: HtlcId, limit value: u32],
            "list_htlcs" => list_htlcs[start value: HtlcId, limit value: u32],
            // Tickets
            "list_tickets" => list_tickets[limit value: Option<u32>, start_id value: Option<TicketId>],
            "get_tickets_by_account" => get_tickets_by_account[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<TicketId>],
            // Account-scoped orders and collateral bids
            "get_limit_orders_by_account" => get_limit_orders_by_account[account_name_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<LimitOrderId>],
            "get_account_limit_orders" => get_account_limit_orders[account_name_or_id by_ref: String, base by_ref: String, quote by_ref: String, limit value: u32, ostart_id value: Option<LimitOrderId>, ostart_price value: Option<Price>],
            "get_call_orders_by_account" => get_call_orders_by_account[account_name_or_id by_ref: String, start value: AssetId, limit value: u32],
            "get_settle_orders_by_account" => get_settle_orders_by_account[account_name_or_id by_ref: String, start value: ForceSettlementId, limit value: u32],
            "get_collateral_bids" => get_collateral_bids[asset by_ref: String, limit value: u32, start value: u32],
            // Liquidity-pool queries by asset
            "get_liquidity_pools_by_asset_a" => get_liquidity_pools_by_asset_a[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<LiquidityPoolId>, with_statistics value: Option<bool>],
            "get_liquidity_pools_by_asset_b" => get_liquidity_pools_by_asset_b[asset_symbol_or_id by_ref: String, limit value: Option<u32>, start_id value: Option<LiquidityPoolId>, with_statistics value: Option<bool>],
            "get_liquidity_pools_by_one_asset" => get_liquidity_pools_by_one_asset[asset_symbol_or_id by_ref: String, olimit value: Option<u32>, ostart_id value: Option<LiquidityPoolId>, with_statistics value: Option<bool>],
            "get_liquidity_pools_by_both_assets" => get_liquidity_pools_by_both_assets[asset_symbol_or_id_a by_ref: String, asset_symbol_or_id_b by_ref: String, limit value: Option<u32>, start_id value: Option<LiquidityPoolId>, with_statistics value: Option<bool>],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Application;
    use chain_core::account::{
        AccountBalanceObject, AccountObject, AccountStatisticsObject,
    };
    use chain_core::asset::{AssetObject, AssetDynamicDataObject};
    use chain_core::balance::BalanceObject;
    use chain_core::defi::{CreditDealObject, CreditOfferObject, LiquidityPoolObject, SametFundObject};
    use chain_core::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use chain_core::governance::{CommitteeMemberObject, WitnessObject};
    use chain_core::history::{AccountHistoryObject, OperationHistoryObject};
    use chain_core::htlc::HtlcObject;
    use chain_core::market::{CallOrderObject, ForceSettlementObject, LimitOrderObject};
    use chain_core::proposal::ProposalObject;
    use chain_core::ticket::TicketObject;
    use chain_core::vesting::VestingBalanceObject;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use protocol::asset::fee_schedule::FeeSchedule;
    use protocol::auth::vote::VoteType;
    use protocol::core::base::{Asset, OperationResult};
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{
        LiquidityPoolId, OperationHistoryId, SametFundId, TicketId, WitnessId,
    };

    fn alice() -> AccountId {
        AccountId::new(1).unwrap()
    }

    fn bob() -> AccountId {
        AccountId::new(2).unwrap()
    }

    /// An in-memory application with two accounts, two assets and the
    /// singletons.
    fn app() -> Application {
        let app = Application::new();
        app.with_chain_database_mut(|db| {
            db.create::<AccountObject, _>(|a| a.name = "registrar".to_string())
                .unwrap();
            db.create::<AccountObject, _>(|a| a.name = "alice".to_string())
                .unwrap();
            db.create::<AccountObject, _>(|a| a.name = "bob".to_string())
                .unwrap();
            db.create::<AssetObject, _>(|a| {
                a.symbol = "BTS".to_string();
                a.options.core_exchange_rate =
                    Price::new(Asset::new(1, asset_id(0)), Asset::new(1, asset_id(0)));
            })
            .unwrap();
            db.create::<AssetObject, _>(|a| a.symbol = "USD".to_string())
                .unwrap();
            db.create::<GlobalPropertyObject, _>(|g| {
                g.parameters.current_fees = FeeSchedule::get_default();
            })
            .unwrap();
            db.create::<DynamicGlobalPropertyObject, _>(|d| {
                d.time = TimePointSec::new(100);
            })
            .unwrap();
            db.create::<chain_core::global::ChainPropertyObject, _>(|_| {})
                .unwrap();
        })
        .unwrap();
        app
    }

    fn api(app: &Application) -> DatabaseApi {
        DatabaseApi::new(app)
    }

    fn asset_id(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    #[test]
    fn get_objects_returns_variants_and_nulls() {
        let app = app();
        let api = api(&app);
        let ids = vec![
            AccountObject::default().id(),
            ObjectIdType::new(1, 2, 99).unwrap(),
        ];
        let result = api.get_objects(&ids, Some(false)).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(
            result[0].get_object().unwrap().get("name").unwrap(),
            &Variant::String("registrar".to_string())
        );
        assert!(matches!(result[1], Variant::Null));
    }

    /// A market-history source that records the calls.
    struct FakeMarketHistory;

    impl MarketHistorySource for FakeMarketHistory {
        fn get_ticker(&self, base: &str, quote: &str) -> Result<MarketTicker, ApiError> {
            Err(ApiError::assert(format!("ticker {base}/{quote}")))
        }
        fn get_24_volume(&self, base: &str, quote: &str) -> Result<MarketVolume, ApiError> {
            Err(ApiError::assert(format!("volume {base}/{quote}")))
        }
        fn get_top_markets(&self, _limit: u32) -> Vec<MarketTicker> {
            Vec::new()
        }
        fn get_trade_history(
            &self,
            _base: &str,
            _quote: &str,
            _start: TimePointSec,
            _stop: TimePointSec,
            _limit: u32,
        ) -> Vec<MarketTrade> {
            Vec::new()
        }
        fn get_trade_history_by_sequence(
            &self,
            _base: &str,
            _quote: &str,
            _start: i64,
            _stop: TimePointSec,
            _limit: u32,
        ) -> Vec<MarketTrade> {
            Vec::new()
        }
    }

    #[test]
    fn market_history_methods_check_limits_then_delegate() {
        let app = app();
        let api = api(&app);
        api.set_options(ApplicationOptions {
            has_market_history_plugin: true,
            api_limit_get_top_markets: 250,
            ..ApplicationOptions::default()
        });

        // Over the configured limit: rejected before the source is asked.
        assert!(matches!(api.get_top_markets(251), Err(ApiError::Assert(_))));
        // No registered source: a clear assert, not a panic.
        assert!(matches!(api.get_top_markets(250), Err(ApiError::Assert(_))));

        app.set_market_history_source(Rc::new(FakeMarketHistory));
        assert!(api.get_top_markets(250).unwrap().is_empty());
        assert!(matches!(
            api.get_ticker("BTS", "USD"),
            Err(ApiError::Assert(message)) if message.contains("BTS/USD")
        ));
    }

    #[test]
    fn call_method_dispatches_the_rpc_table() {
        let app = app();
        let api = api(&app);

        // No arguments.
        let count = api.call_method("get_account_count", &[]).unwrap();
        assert!(matches!(count, Variant::Uint64(_)));

        // A reference argument and an optional one.
        let accounts = api
            .call_method(
                "get_accounts",
                &[
                    Variant::Array(vec![Variant::String("alice".to_string())]),
                    Variant::Bool(false),
                ],
            )
            .unwrap();
        assert_eq!(accounts.get_array().unwrap().len(), 1);

        let by_name = api
            .call_method("get_account_by_name", &[Variant::String("alice".to_string())])
            .unwrap();
        assert!(matches!(by_name, Variant::Object(_)));

        // A missing argument is a conversion error, not a panic.
        assert!(matches!(
            api.call_method("get_accounts", &[]),
            Err(ApiError::Variant(_))
        ));
        // A method that is not in the table.
        assert!(matches!(
            api.call_method("no_such_method", &[]),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn accounts_by_name_and_id_and_malformed_params() {
        let app = app();
        let api = api(&app);
        let result = api
            .get_accounts(&["alice".to_string(), "1.2.2".to_string(), "nobody".to_string()], Some(false))
            .unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].as_ref().unwrap().get_id(), alice());
        assert_eq!(result[1].as_ref().unwrap().get_id(), bob());
        assert!(result[2].is_none());

        assert_eq!(api.get_account_id_from_string("alice").unwrap(), alice());
        // A string that starts with a digit is parsed as an id.
        assert!(matches!(
            api.get_account_id_from_string("1.2.x"),
            Err(ApiError::ObjectId(_))
        ));
        // An unknown account is an assert when throwing is requested.
        assert!(matches!(
            api.get_account_id_from_string("nobody"),
            Err(ApiError::Assert(message)) if message == "no such account"
        ));
        assert!(api.get_account_by_name("alice").unwrap().is_some());
        assert!(api.get_account_by_name("nobody").unwrap().is_none());
        assert_eq!(api.get_account_count().unwrap(), 3);
    }

    #[test]
    fn lookup_accounts_pages_and_checks_the_limit() {
        let app = app();
        let api = api(&app);
        let result = api.lookup_accounts("alice", 2, Some(false)).unwrap();
        assert_eq!(
            result.keys().cloned().collect::<Vec<_>>(),
            vec!["alice".to_string(), "bob".to_string()]
        );
        assert_eq!(result[&"bob".to_string()], bob());
        // A zero limit short-circuits.
        assert!(api.lookup_accounts("", 0, Some(false)).unwrap().is_empty());
        // The configured limit is 1000.
        assert!(matches!(
            api.lookup_accounts("", 1001, Some(false)),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn account_balances_use_the_balance_index() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<AccountBalanceObject, _>(|b| {
                b.owner = alice();
                b.asset_type = asset_id(0);
                b.balance = 150;
            })
            .unwrap();
            db.create::<AccountBalanceObject, _>(|b| {
                b.owner = alice();
                b.asset_type = asset_id(1);
                b.balance = 25;
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        let all = api.get_account_balances("alice", &FlatSet::new()).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.contains(&Asset::new(150, asset_id(0))));

        let mut only = FlatSet::new();
        only.insert(asset_id(1));
        only.insert(asset_id(2));
        let selected = api.get_account_balances("alice", &only).unwrap();
        assert_eq!(
            selected,
            vec![Asset::new(25, asset_id(1)), Asset::new(0, asset_id(2))]
        );

        // The named variant is the same call.
        assert_eq!(
            api.get_named_account_balances("1.2.1", &FlatSet::new()).unwrap(),
            all
        );
    }

    #[test]
    fn assets_list_sorted_and_limited() {
        let app = app();
        let api = api(&app);
        let assets = api.list_assets("", 2).unwrap();
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].asset.symbol, "BTS");
        assert_eq!(assets[1].asset.symbol, "USD");
        // The configured limit for assets is 101.
        assert!(matches!(
            api.list_assets("", 102),
            Err(ApiError::Assert(_))
        ));
        assert_eq!(api.get_asset_count().unwrap(), 2);
        assert_eq!(api.get_asset_id_from_string("USD").unwrap(), asset_id(1));
        assert!(matches!(
            api.get_asset_id_from_string("NOPE"),
            Err(ApiError::Assert(message)) if message == "no such asset"
        ));
        let looked = api
            .lookup_asset_symbols(&["BTS".to_string(), "NOPE".to_string()])
            .unwrap();
        assert!(looked[0].is_some());
        assert!(looked[1].is_none());
    }

    #[test]
    fn witnesses_committee_and_workers() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<WitnessObject, _>(|w| {
                w.witness_account = alice();
                w.vote_id = VoteIdType::with_type(VoteType::Witness, 1);
            })
            .unwrap();
            db.create::<CommitteeMemberObject, _>(|c| {
                c.committee_member_account = bob();
                c.vote_id = VoteIdType::with_type(VoteType::Committee, 2);
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        let witnesses = api.get_witnesses(&[WitnessId::new(0).unwrap()]).unwrap();
        assert_eq!(witnesses[0].as_ref().unwrap().witness_account, alice());
        assert!(api.get_witnesses(&[WitnessId::new(5).unwrap()]).unwrap()[0].is_none());
        assert_eq!(api.get_witness_by_account("alice").unwrap().unwrap().get_id().instance, 0);
        assert!(api.get_witness_by_account("bob").unwrap().is_none());
        assert_eq!(api.get_witness_count().unwrap(), 1);
        let by_name = api.lookup_witness_accounts("a", 10).unwrap();
        assert_eq!(by_name.len(), 1);
        assert!(by_name.contains_key("alice"));

        let committee = api
            .get_committee_members(&[CommitteeMemberId::new(0).unwrap()])
            .unwrap();
        assert_eq!(
            committee[0].as_ref().unwrap().committee_member_account,
            bob()
        );
        assert!(api
            .get_committee_member_by_account("bob")
            .unwrap()
            .is_some());
        assert_eq!(api.get_committee_count().unwrap(), 1);
        assert_eq!(api.lookup_committee_member_accounts("", 10).unwrap().len(), 1);

        assert_eq!(api.get_worker_count().unwrap(), 0);
        assert!(api.get_all_workers(None).unwrap().is_empty());
    }

    #[test]
    fn vote_ids_resolve_to_objects() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<WitnessObject, _>(|w| {
                w.vote_id = VoteIdType::with_type(VoteType::Witness, 3);
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);
        let witness_vote = VoteIdType::with_type(VoteType::Witness, 3);
        let missing_vote = VoteIdType::with_type(VoteType::Committee, 9);
        let result = api.lookup_vote_ids(&[witness_vote, missing_vote]).unwrap();
        assert!(result[0].get_object().is_ok());
        assert!(matches!(result[1], Variant::Null));
        // 1000 votes are allowed by default.
        let many = vec![witness_vote; 1001];
        assert!(matches!(api.lookup_vote_ids(&many), Err(ApiError::Assert(_))));
    }

    #[test]
    fn top_voters_respects_the_limit_and_tally_time() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<AccountStatisticsObject, _>(|s| {
                s.owner = alice();
                s.name = "alice".to_string();
                s.vote_tally_time = TimePointSec::new(50);
                s.vp_active = 10;
            })
            .unwrap();
            db.modify::<DynamicGlobalPropertyObject, _>(
                ObjectIdType::new(2, 1, 0).unwrap(),
                |d| d.last_vote_tally_time = TimePointSec::new(40),
            )
            .unwrap();
        })
        .unwrap();
        let api = api(&app);
        assert_eq!(api.get_top_voters(10).unwrap().len(), 1);
        // A newer tally time excludes the stats object.
        app.with_chain_database_mut(|db| {
            db.modify::<DynamicGlobalPropertyObject, _>(
                ObjectIdType::new(2, 1, 0).unwrap(),
                |d| d.last_vote_tally_time = TimePointSec::new(60),
            )
            .unwrap();
        })
        .unwrap();
        assert!(api.get_top_voters(10).unwrap().is_empty());
        // The configured limit is 200.
        assert!(matches!(api.get_top_voters(201), Err(ApiError::Assert(_))));
    }

    #[test]
    fn account_history_pagination() {
        let app = app();
        app.with_chain_database_mut(|db| {
            // The account_history plugin registers these indexes in the C++.
            db.add_index::<OperationHistoryIndex>().unwrap();
            db.add_index::<AccountHistoryIndex>().unwrap();
            for (block_num, block_time) in [(1u32, 10u32), (2, 20)] {
                db.create::<OperationHistoryObject, _>(|o| {
                    o.op = Operation::Transfer(TransferOperation::default());
                    o.block_num = block_num;
                    o.block_time = TimePointSec::new(block_time);
                })
                .unwrap();
            }
            for (sequence, op) in [(1u64, 0u64), (2, 1)] {
                db.create::<AccountHistoryObject, _>(|h| {
                    h.account = alice();
                    h.operation_id = OperationHistoryId::new(op).unwrap();
                    h.sequence = sequence;
                })
                .unwrap();
            }
        })
        .unwrap();
        let api = crate::api::HistoryApi::new(&app);

        // Most recent first, and the id-0 special case appends the oldest.
        let history = api
            .get_account_history("alice", OperationHistoryId::default(), 10, OperationHistoryId::default())
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].get_id().instance, 1);
        assert_eq!(history[1].get_id().instance, 0);

        // A limit stops earlier.
        let history = api
            .get_account_history("alice", OperationHistoryId::default(), 1, OperationHistoryId::default())
            .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].get_id().instance, 1);

        // An unknown account returns an empty list, not an error.
        assert!(api
            .get_account_history("nobody", OperationHistoryId::default(), 10, OperationHistoryId::default())
            .unwrap()
            .is_empty());
        // The limit is checked against api_limit_get_account_history (100).
        assert!(matches!(
            api.get_account_history("alice", OperationHistoryId::default(), 101, OperationHistoryId::default()),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn full_accounts_collect_the_lists() {
        let app = app();
        app.with_chain_database_mut(|db| {
            let registrar = AccountId::new(0).unwrap();
            db.modify::<AccountObject, _>(registrar.to_object_id(), |a| {
                a.registrar = registrar;
                a.referrer = registrar;
                a.lifetime_referrer = registrar;
            })
            .unwrap();
            db.modify::<AccountObject, _>(alice().to_object_id(), |a| {
                a.registrar = registrar;
                a.referrer = registrar;
                a.lifetime_referrer = registrar;
            })
            .unwrap();
            db.create::<AccountStatisticsObject, _>(|s| {
                s.owner = alice();
                s.name = "alice".to_string();
            })
            .unwrap();
            db.modify::<AccountObject, _>(alice().to_object_id(), |a| {
                a.statistics = chain_types::impl_ids::AccountStatisticsId::new(0).unwrap();
            })
            .unwrap();
            db.create::<AccountBalanceObject, _>(|b| {
                b.owner = alice();
                b.asset_type = asset_id(0);
                b.balance = 7;
            })
            .unwrap();
            db.create::<VestingBalanceObject, _>(|v| v.owner = alice())
                .unwrap();
            db.create::<LimitOrderObject, _>(|o| o.seller = alice()).unwrap();
            db.create::<CallOrderObject, _>(|o| {
                o.borrower = alice();
                o.call_price =
                    Price::new(Asset::new(100, asset_id(0)), Asset::new(50, asset_id(1)));
            })
            .unwrap();
            db.create::<ForceSettlementObject, _>(|o| o.owner = alice())
                .unwrap();
            db.create::<WithdrawPermissionObject, _>(|w| {
                w.withdraw_from_account = alice();
                w.authorized_account = bob();
            })
            .unwrap();
            db.create::<HtlcObject, _>(|h| {
                h.transfer.from = alice();
                h.transfer.to = bob();
            })
            .unwrap();
            db.create::<HtlcObject, _>(|h| {
                h.transfer.from = bob();
                h.transfer.to = alice();
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        let accounts = api.get_full_accounts(&["alice".to_string()], Some(false)).unwrap();
        let full = &accounts["alice"];
        assert_eq!(full.account.name, "alice");
        assert_eq!(full.statistics.owner, alice());
        assert_eq!(full.registrar_name, "registrar");
        assert_eq!(full.balances.len(), 1);
        assert_eq!(full.vesting_balances.len(), 1);
        assert_eq!(full.limit_orders.len(), 1);
        assert_eq!(full.call_orders.len(), 1);
        assert_eq!(full.settle_orders.len(), 1);
        assert_eq!(full.withdraws_from.len(), 1);
        assert_eq!(full.withdraws_to.len(), 0);
        assert_eq!(full.htlcs_from.len(), 1);
        assert_eq!(full.htlcs_to.len(), 1);
        assert!(!full.more_data_available.balances);

        // Unknown names are skipped.
        assert!(api
            .get_full_accounts(&["nobody".to_string()], Some(false))
            .unwrap()
            .is_empty());
        // The configured limit for accounts per call is 50.
        let many: Vec<String> = vec!["alice".to_string(); 51];
        assert!(matches!(
            api.get_full_accounts(&many, Some(false)),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn limit_order_index_queries() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<LimitOrderObject, _>(|o| {
                o.seller = alice();
                o.for_sale = 100;
                o.sell_price =
                    Price::new(Asset::new(10, asset_id(0)), Asset::new(5, asset_id(1)));
            })
            .unwrap();
            db.create::<LimitOrderObject, _>(|o| {
                o.seller = bob();
                o.for_sale = 50;
                o.sell_price =
                    Price::new(Asset::new(5, asset_id(0)), Asset::new(10, asset_id(1)));
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        let orders = api.get_limit_orders("BTS", "USD", 2).unwrap();
        assert!(!orders.is_empty());
        assert!(orders.iter().any(|o| o.seller == alice()));
        // 300 orders per call are allowed.
        assert!(matches!(
            api.get_limit_orders("BTS", "USD", 301),
            Err(ApiError::Assert(_))
        ));

        let by_account = api
            .get_limit_orders_by_account("alice", Some(10), None)
            .unwrap();
        assert_eq!(by_account.len(), 1);
        assert_eq!(by_account[0].seller, alice());

        // A start id past the account's first order skips it.
        let start = LimitOrderId::new(1).unwrap();
        assert!(api
            .get_limit_orders_by_account("alice", Some(10), Some(start))
            .unwrap()
            .is_empty());

        assert!(matches!(
            api.get_limit_orders_by_account("alice", Some(102), None),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn htlc_and_ticket_queries() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<HtlcObject, _>(|h| {
                h.transfer.from = alice();
                h.transfer.to = bob();
            })
            .unwrap();
            db.create::<HtlcObject, _>(|h| {
                h.transfer.from = alice();
                h.transfer.to = bob();
            })
            .unwrap();
            db.create::<TicketObject, _>(|t| {
                t.account = alice();
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        assert_eq!(api.list_htlcs(HtlcId::new(0).unwrap(), 10).unwrap().len(), 2);
        assert_eq!(api.list_htlcs(HtlcId::new(1).unwrap(), 10).unwrap().len(), 1);
        assert_eq!(
            api.get_htlc_by_from("alice", HtlcId::new(0).unwrap(), 10).unwrap().len(),
            2
        );
        assert!(api
            .get_htlc_by_to("alice", HtlcId::new(0).unwrap(), 10)
            .unwrap()
            .is_empty());
        assert!(api.get_htlc(HtlcId::new(0).unwrap(), Some(false)).unwrap().is_some());
        assert!(api.get_htlc(HtlcId::new(9).unwrap(), Some(false)).unwrap().is_none());
        // The configured limit for HTLC lists is 100.
        assert!(matches!(
            api.list_htlcs(HtlcId::new(0).unwrap(), 101),
            Err(ApiError::Assert(_))
        ));

        assert_eq!(api.list_tickets(None, None).unwrap().len(), 1);
        assert_eq!(
            api.get_tickets_by_account("alice", None, None).unwrap().len(),
            1
        );
        assert!(api
            .get_tickets_by_account("bob", None, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn samet_funds_liquidity_and_credit_pages() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<SametFundObject, _>(|f| {
                f.owner_account = alice();
                f.asset_type = asset_id(0);
            })
            .unwrap();
            db.create::<LiquidityPoolObject, _>(|pool| {
                pool.asset_a = asset_id(0);
                pool.asset_b = asset_id(1);
            })
            .unwrap();
            db.create::<CreditOfferObject, _>(|o| {
                o.owner_account = alice();
                o.asset_type = asset_id(0);
            })
            .unwrap();
            db.create::<CreditDealObject, _>(|d| {
                d.borrower = bob();
                d.offer_id = CreditOfferId::new(0).unwrap();
                d.debt_asset = asset_id(0);
                d.collateral_asset = asset_id(1);
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        assert_eq!(api.list_samet_funds(None, None).unwrap().len(), 1);
        assert_eq!(
            api.get_samet_funds_by_owner("alice", None, None).unwrap().len(),
            1
        );
        assert_eq!(
            api.get_samet_funds_by_asset("BTS", None, None).unwrap().len(),
            1
        );
        assert!(api
            .get_samet_funds_by_owner("bob", None, None)
            .unwrap()
            .is_empty());

        assert_eq!(api.list_liquidity_pools(None, None, None).unwrap().len(), 1);
        assert_eq!(
            api.get_liquidity_pools_by_asset_a("BTS", None, None, None).unwrap().len(),
            1
        );
        assert_eq!(
            api.get_liquidity_pools_by_asset_b("USD", None, None, None).unwrap().len(),
            1
        );
        assert_eq!(
            api.get_liquidity_pools_by_both_assets("USD", "BTS", None, None, None).unwrap().len(),
            1
        );
        let ids = vec![LiquidityPoolId::new(0).unwrap(), LiquidityPoolId::new(7).unwrap()];
        let pools = api.get_liquidity_pools(&ids, Some(false), Some(false)).unwrap();
        assert!(pools[0].is_some());
        assert!(pools[1].is_none());

        assert_eq!(api.list_credit_offers(None, None).unwrap().len(), 1);
        assert_eq!(
            api.get_credit_offers_by_owner("alice", None, None).unwrap().len(),
            1
        );
        assert_eq!(api.list_credit_deals(None, None).unwrap().len(), 1);
        assert_eq!(
            api.get_credit_deals_by_borrower("bob", None, None).unwrap().len(),
            1
        );
        assert_eq!(
            api.get_credit_deals_by_collateral_asset("USD", None, None).unwrap().len(),
            1
        );
    }

    #[test]
    fn order_book_splits_bids_and_asks() {
        let app = app();
        app.with_chain_database_mut(|db| {
            // Selling BTS for USD: a bid for the BTS/USD market.
            db.create::<LimitOrderObject, _>(|o| {
                o.seller = alice();
                o.for_sale = 100;
                o.sell_price =
                    Price::new(Asset::new(100, asset_id(0)), Asset::new(50, asset_id(1)));
            })
            .unwrap();
            // Selling USD for BTS: an ask.
            db.create::<LimitOrderObject, _>(|o| {
                o.seller = bob();
                o.for_sale = 50;
                o.sell_price =
                    Price::new(Asset::new(50, asset_id(1)), Asset::new(100, asset_id(0)));
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);
        let book = api.get_order_book("BTS", "USD", 10).unwrap();
        assert_eq!(book.base, "BTS");
        assert_eq!(book.quote, "USD");
        assert!(!book.bids.is_empty());
        assert!(!book.asks.is_empty());
        let bid = &book.bids[0];
        assert_eq!(bid.price, "2");
        assert_eq!(bid.base, "100");
        assert_eq!(bid.quote, "50");
        assert_eq!(bid.owner_name, "alice");
        // The order book limit is checked against api_limit_get_order_book (50).
        assert!(matches!(
            api.get_order_book("BTS", "USD", 51),
            Err(ApiError::Assert(_))
        ));
        // An unknown asset is an assert.
        assert!(matches!(
            api.get_order_book("NOPE", "USD", 1),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn call_and_settle_order_ranges() {
        let app = app();
        app.with_chain_database_mut(|db| {
            let mut bitasset = chain_core::asset::AssetBitassetDataObject::default();
            bitasset.asset_id = asset_id(1);
            bitasset.options.short_backing_asset = asset_id(0);
            db.insert(Box::new(bitasset)).unwrap();
            db.modify::<AssetObject, _>(asset_id(1).to_object_id(), |a| {
                a.bitasset_data_id = Some(chain_types::impl_ids::AssetBitassetDataId::new(0).unwrap());
            })
            .unwrap();
            db.create::<CallOrderObject, _>(|o| {
                o.borrower = alice();
                o.call_price =
                    Price::new(Asset::new(100, asset_id(0)), Asset::new(50, asset_id(1)));
            })
            .unwrap();
            db.create::<ForceSettlementObject, _>(|o| {
                o.owner = alice();
                o.balance = Asset::new(5, asset_id(1));
                o.settlement_date = TimePointSec::new(7);
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);

        let calls = api.get_call_orders("USD", 10).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].borrower, alice());
        assert!(matches!(
            api.get_call_orders("USD", 301),
            Err(ApiError::Assert(_))
        ));
        assert_eq!(
            api.get_margin_positions("alice").unwrap().len(),
            1
        );

        let settles = api.get_settle_orders("USD", 10).unwrap();
        assert_eq!(settles.len(), 1);
        assert_eq!(settles[0].settlement_date, TimePointSec::new(7));
        assert_eq!(
            api.get_settle_orders_by_account(
                "alice",
                ForceSettlementId::new(0).unwrap(),
                10
            )
            .unwrap()
            .len(),
            1
        );
        assert!(matches!(
            api.get_settle_orders("USD", 301),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn subscriptions_and_callbacks() {
        let app = app();
        let api = api(&app);

        // Without a callback nothing subscribes.
        assert!(!api.get_whether_to_subscribe(None));
        api.subscribe_to_item(alice().to_object_id());
        assert!(!api.is_subscribed_to_item(alice().to_object_id()));

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = seen.clone();
        api.set_subscribe_callback(
            Some(Rc::new(move |v: &Variant| {
                seen_cb.borrow_mut().push(v.clone());
            })),
            false,
        )
        .unwrap();
        assert!(api.get_whether_to_subscribe(None));
        // Auto-subscription can be turned off.
        api.set_auto_subscription(false);
        assert!(!api.get_whether_to_subscribe(None));
        assert!(api.get_whether_to_subscribe(Some(true)));
        api.set_auto_subscription(true);

        let _ = api
            .get_objects(&[alice().to_object_id()], None)
            .unwrap();
        assert!(api.is_subscribed_to_item(alice().to_object_id()));

        // Universal create/remove notifications are disallowed by default.
        assert!(matches!(
            api.set_subscribe_callback(None, true),
            Err(ApiError::Assert(_))
        ));

        // A cancelled callback stops subscriptions.
        api.cancel_all_subscriptions();
        assert!(!api.get_whether_to_subscribe(None));
        assert!(seen.borrow().is_empty());
    }

    #[test]
    fn object_changed_notifications_reach_the_callback() {
        let app = app();
        let api = api(&app);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = seen.clone();
        api.set_subscribe_callback(
            Some(Rc::new(move |v: &Variant| {
                seen_cb.borrow_mut().push(v.clone());
            })),
            false,
        )
        .unwrap();
        api.subscribe_to_item(alice().to_object_id());

        let ids = vec![alice().to_object_id()];
        app.with_chain_database(|db| {
            api.on_objects_changed(&ids, &FlatSet::new()).unwrap();
            assert!(db.find_object(ids[0]).is_some());
        })
        .unwrap();
        let updates = seen.borrow();
        assert_eq!(updates.len(), 1);
        let list = updates[0].get_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].get_object().unwrap().get("name").unwrap(),
            &Variant::String("alice".to_string())
        );
    }

    #[test]
    fn config_has_the_compile_time_constants() {
        let config = get_config();
        assert_eq!(
            config.get("GRAPHENE_SYMBOL").unwrap(),
            &Variant::String("BTS".to_string())
        );
        assert!(config.get("GRAPHENE_MAX_SHARE_SUPPLY").is_some());
        assert!(config.get("GRAPHENE_NULL_ACCOUNT").is_some());
    }

    #[test]
    fn required_fees_convert_operations() {
        let app = app();
        let api = api(&app);
        let op = Operation::Transfer(TransferOperation {
            from: alice(),
            to: bob(),
            amount: Asset::new(1, asset_id(0)),
            ..TransferOperation::default()
        });
        let fees = api.get_required_fees(&[op], "BTS").unwrap();
        assert_eq!(fees.len(), 1);
        // The fee is an asset object.
        assert!(fees[0].get_object().is_ok());
        // An unknown asset is an assert.
        assert!(matches!(
            api.get_required_fees(&[], "NOPE"),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn validate_transaction_uses_the_database() {
        let app = app();
        let api = api(&app);
        let trx = SignedTransaction::new(
            Transaction {
                operations: vec![Operation::Transfer(TransferOperation {
                    from: alice(),
                    to: bob(),
                    amount: Asset::new(1, asset_id(0)),
                    ..TransferOperation::default()
                })],
                ..Transaction::default()
            },
            Vec::new(),
        );
        // Without balances the transfer fails inside the database.
        assert!(api.validate_transaction(&trx).is_err());
    }

    #[test]
    fn transaction_hex_is_the_packed_hex() {
        let app = app();
        let api = api(&app);
        let trx = Transaction::default();
        let hex = api.get_transaction_hex_without_sig(&trx).unwrap();
        let expected = fc_crypto::hex::to_hex(&raw::pack(&trx).unwrap());
        assert_eq!(hex, expected);
    }

    #[test]
    fn blocked_balances_and_withdraw_permissions() {
        let app = app();
        app.with_chain_database_mut(|db| {
            db.create::<chain_core::misc::BlindedBalanceObject, _>(|_| {})
                .unwrap();
            db.create::<WithdrawPermissionObject, _>(|w| {
                w.withdraw_from_account = alice();
                w.authorized_account = bob();
            })
            .unwrap();
        })
        .unwrap();
        let api = api(&app);
        let mut commitments = BTreeSet::new();
        commitments.insert(protocol::auth::confidential::Commitment::default());
        assert_eq!(api.get_blinded_balances(&commitments).unwrap().len(), 1);

        assert_eq!(
            api.get_withdraw_permissions_by_giver(
                "alice",
                WithdrawPermissionId::new(0).unwrap(),
                10
            )
            .unwrap()
            .len(),
            1
        );
        assert_eq!(
            api.get_withdraw_permissions_by_recipient(
                "bob",
                WithdrawPermissionId::new(0).unwrap(),
                10
            )
            .unwrap()
            .len(),
            1
        );
        assert!(matches!(
            api.get_withdraw_permissions_by_giver(
                "alice",
                WithdrawPermissionId::new(0).unwrap(),
                102
            ),
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn proposal_queries_need_the_helper_plugin() {
        let app = app();
        let api = api(&app);
        assert!(matches!(
            api.get_proposed_transactions("alice"),
            Err(ApiError::Assert(message)) if message.contains("api_helper_indexes")
        ));
        // With the plugin flag on, the index is rebuilt from the proposal index.
        api.set_options(ApplicationOptions {
            has_api_helper_indexes_plugin: true,
            ..ApplicationOptions::default()
        });
        app.with_chain_database_mut(|db| {
            db.create::<ProposalObject, _>(|p| {
                let mut approvals = FlatSet::new();
                approvals.insert(alice());
                p.required_active_approvals = approvals;
            })
            .unwrap();
        })
        .unwrap();
        assert_eq!(api.get_proposed_transactions("alice").unwrap().len(), 1);
        assert!(api.get_proposed_transactions("bob").unwrap().is_empty());
    }

    #[test]
    fn deferred_plugin_apis_report_the_gate() {
        let app = app();
        let api = api(&app);
        assert!(matches!(
            api.get_ticker("BTS", "USD"),
            Err(ApiError::Assert(message)) if message.contains("Market history")
        ));
        assert!(matches!(api.get_top_markets(1), Err(ApiError::Assert(_))));
        assert!(matches!(
            api.get_key_references(Vec::new()),
            Err(ApiError::Assert(message)) if message.contains("api_helper_indexes")
        ));
        // With the plugin flag on, the methods report the missing index.
        api.set_options(ApplicationOptions {
            has_api_helper_indexes_plugin: true,
            has_market_history_plugin: true,
            ..ApplicationOptions::default()
        });
        assert!(matches!(
            api.get_ticker("BTS", "USD"),
            Err(ApiError::Assert(message)) if message.contains("no registered source")
        ));
        assert_eq!(
            api.get_key_references(vec![protocol::auth::compat::PublicKey::new([2; 33])])
                .unwrap(),
            vec![FlatSet::new()]
        );
    }
}
