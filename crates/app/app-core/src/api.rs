//! Port of `libraries/app/api.cpp` and
//! `libraries/app/include/graphene/app/api.hpp`.
//!
//! The API classes the application exposes:
//!
//! | C++ | Here |
//! |---|---|
//! | `login_api` | [`LoginApi`] |
//! | `block_api` | [`BlockApi`] |
//! | `network_broadcast_api` | [`NetworkBroadcastApi`] |
//! | `network_node_api` | [`NetworkNodeApi`] |
//! | `history_api` | [`HistoryApi`] |
//! | `crypto_api` | [`CryptoApi`] |
//! | `asset_api` | [`AssetApi`] |
//! | `orders_api` | [`OrdersApi`] |
//! | `custom_operations_api` | [`CustomOperationsApi`] |
//! | `dummy_api` | [`DummyApi`] |
//!
//! ## Access control
//!
//! [`LoginApi`] is the C++ `login_api`: every API-set accessor first checks
//! that the logged-in user's `allowed_apis` contains the set's name, and fails
//! with "Access denied" otherwise. The unrestricted default policy that
//! `application_impl::load_api_access` installs when there is no
//! `api-access` file allows `database_api`, `network_broadcast_api`,
//! `history_api`, `orders_api` and `custom_operations_api`.
//!
//! [`register_api_sets`] mirrors `application_impl::new_connection`: API set
//! ID 0 is `database_api` when it is allowed and `dummy_api` otherwise, and
//! API set ID 1 is `login_api`.
//!
//! ## Deliberate differences
//!
//! - The C++ `fc::api<T>` wrapper is just the object: a Rust API set is the
//!   `Rc` of the class, and `node-witness` dispatches JSON-RPC through explicit
//!   method tables (`DatabaseApi::call_method`, `HistoryApi::call_method`, and
//!   the API classes' `call_method`). Every result type implements `ToVariant`.
//! - The API objects hold the [`Application`] and look the database up per
//!   call, instead of keeping `database&` (see [`crate::database_api`]).
//! - `network_broadcast_api` keeps the C++ callback bookkeeping and
//!   `on_applied_block`; [`NetworkBroadcastApi::broadcast_transaction_synchronous`]
//!   drives `Application::drive_one_step` until confirmation or expiry, and
//!   the async form awaits the same callback for embedders with their own
//!   loop. `fc::async` delivery is otherwise synchronous.
//! - `CryptoApi` uses the native `platform-crypto` Pedersen commitment and
//!   range-proof implementations (blind, verify-sum, range sign/verify/info/
//!   rewind).
//! - `debug_api`, grouped-orders and custom-operations plugin methods are
//!   defined in their plugin crates. The direct `OrdersApi`,
//!   `CustomOperationsApi` and `LoginApi::debug` keep the C++ plugin checks
//!   while their plugin crates register providers on the application, so
//!   direct callers and `node-witness` RPC clients use the same
//!   implementations.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use chain_core::database::Database;
use chain_core::helpers::TimePointSec;
use chain_core::history::OperationHistoryIndex;
use chain_core::prelude::{AbstractObject, Object};
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::VariantObject;
use net_node::node::Node;
use platform_net::ip::Endpoint;

use protocol::asset::asset::Price;
use protocol::auth::compat::{FlatSet, PublicKey};
use protocol::auth::confidential::Commitment;
use protocol::auth::vote::VoteIdType;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::core::transaction::{PrecomputableTransaction, SignedTransaction, Transaction};
use protocol::types::address::Address;
use protocol::types::hash_types::TransactionIdType;
use protocol::types::ids::{
    AccountId, AssetId, HtlcId, LimitOrderId, OperationHistoryId,
};
use protocol::types::object_id::ObjectIdType;
use protocol::types::object_id::TypedObjectId;

use crate::api_objects::{
    ExtendedAssetObject, MarketTrade, MarketTicker, MarketVolume, Order, OrderBook,
};
use crate::application::{Application, ApplicationOptions};
use crate::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use crate::database_api::{max_object_id, ApiError, Callback, DatabaseApi, DatabaseApiHelper};

////////////////////////////////////////////////
// Login
////////////////////////////////////////////////

/// The C++ `login_api`: the bottom layer of the RPC API.
///
/// All other API sets are requested from it.
pub struct LoginApi {
    app: Application,
    /// `_allowed_apis`, set by [`LoginApi::login`].
    allowed_apis: RefCell<BTreeSet<String>>,
    block_api: RefCell<Option<Rc<BlockApi>>>,
    database_api: RefCell<Option<Rc<DatabaseApi>>>,
    network_broadcast_api: RefCell<Option<Rc<NetworkBroadcastApi>>>,
    network_node_api: RefCell<Option<Rc<NetworkNodeApi>>>,
    history_api: RefCell<Option<Rc<HistoryApi>>>,
    crypto_api: RefCell<Option<Rc<CryptoApi>>>,
    asset_api: RefCell<Option<Rc<AssetApi>>>,
    orders_api: RefCell<Option<Rc<OrdersApi>>>,
    custom_operations_api: RefCell<Option<Rc<CustomOperationsApi>>>,
    dummy_api: RefCell<Option<Rc<DummyApi>>>,
}

impl LoginApi {
    /// `login_api(application& a)`.
    pub fn new(app: &Application) -> Self {
        LoginApi {
            app: app.clone(),
            allowed_apis: RefCell::new(BTreeSet::new()),
            block_api: RefCell::new(None),
            database_api: RefCell::new(None),
            network_broadcast_api: RefCell::new(None),
            network_node_api: RefCell::new(None),
            history_api: RefCell::new(None),
            crypto_api: RefCell::new(None),
            asset_api: RefCell::new(None),
            orders_api: RefCell::new(None),
            custom_operations_api: RefCell::new(None),
            dummy_api: RefCell::new(None),
        }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// The APIs the current user may call.
    pub fn allowed_apis(&self) -> BTreeSet<String> {
        self.allowed_apis.borrow().clone()
    }

    /// `login(user, password)`.
    ///
    /// With neither argument it returns API set ID `1` (hardcoded for
    /// backward compatibility). With both it checks the credentials and
    /// returns `true` on success or `false` on failure; with only one it
    /// asserts.
    pub fn login(
        &self,
        user: Option<&str>,
        password: Option<&str>,
    ) -> Result<Variant, ApiError> {
        if user.is_none() && password.is_none() {
            // Note: hardcoded for backward compatibility.
            return Ok(Variant::Uint64(1));
        }
        let (Some(user), Some(password)) = (user, password) else {
            return Err(ApiError::assert("Must provide both user and password"));
        };

        let Some(access) = self.app.get_api_access_info(user) else {
            return Ok(Variant::Bool(self.logout()));
        };
        if access.password_hash_b64 != "*" {
            let account_password_hash = fc_crypto::base64::decode(&access.password_hash_b64);
            if account_password_hash.len() != 32 {
                return Ok(Variant::Bool(self.logout()));
            }
            let password_salt = fc_crypto::base64::decode(&access.password_salt_b64);
            // `*o_password + password_salt`: byte concatenation.
            let mut input = password.as_bytes().to_vec();
            input.extend_from_slice(&password_salt);
            let hash = platform_crypto::sha256::Sha256::digest(&input);
            if hash.as_slice() != account_password_hash.as_slice() {
                return Ok(Variant::Bool(self.logout()));
            }
        }

        // The C++ keeps the previously allocated API sets: their shared
        // pointers are already saved elsewhere, so they are not reset here.
        *self.allowed_apis.borrow_mut() = access.allowed_apis.clone();
        Ok(Variant::Bool(true))
    }

    /// `login` from an HTTP `Authorization` header, as `new_connection` does:
    /// `Basic base64(user:password)` logs in, anything else logs in as empty
    /// user and password.
    pub fn login_from_authorization_header(&self, auth: &str) -> Result<Variant, ApiError> {
        if let Some(encoded) = auth.strip_prefix("Basic ") {
            if encoded.is_empty() {
                return Err(ApiError::assert("empty basic authorization header"));
            }
            let user_pass = fc_crypto::base64::decode(encoded);
            let text = String::from_utf8_lossy(&user_pass).to_string();
            let parts: Vec<&str> = text.split(':').collect();
            if parts.len() != 2 {
                return Err(ApiError::assert("malformed basic authorization header"));
            }
            self.login(Some(parts[0]), Some(parts[1]))
        } else {
            self.login(Some(""), Some(""))
        }
    }

    /// `logout()`: drop the allowed APIs; returns `false`.
    pub fn logout(&self) -> bool {
        // The C++ deliberately does not reset the allocated API sets.
        self.allowed_apis.borrow_mut().clear();
        false
    }

    /// `get_info()`.
    pub fn get_info(&self) -> String {
        self.app.get_node_info()
    }

    /// `get_config()`: the application options, for a logged-in user.
    pub fn get_config(&self) -> Result<ApplicationOptions, ApiError> {
        if self.allowed_apis.borrow().is_empty() {
            return Err(ApiError::assert("Access denied, please login"));
        }
        Ok(self.app.get_options())
    }

    /// `get_available_api_sets()`.
    pub fn get_available_api_sets(&self) -> FlatSet<String> {
        self.allowed_apis.borrow().iter().cloned().collect()
    }

    /// `is_database_api_allowed()`.
    pub fn is_database_api_allowed(&self) -> bool {
        self.allowed_apis.borrow().contains("database_api")
    }

    /// Whether the logged-in user may use `name`.
    fn require(&self, name: &str) -> Result<(), ApiError> {
        if !self.allowed_apis.borrow().contains(name) {
            return Err(ApiError::assert("Access denied"));
        }
        Ok(())
    }

    /// `block()`.
    pub fn block(&self) -> Result<Rc<BlockApi>, ApiError> {
        self.require("block_api")?;
        let mut slot = self.block_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(BlockApi::new(&self.app)))
            .clone())
    }

    /// `network_broadcast()`.
    pub fn network_broadcast(&self) -> Result<Rc<NetworkBroadcastApi>, ApiError> {
        self.require("network_broadcast_api")?;
        let mut slot = self.network_broadcast_api.borrow_mut();
        let api = slot
            .get_or_insert_with(|| Rc::new(NetworkBroadcastApi::new(&self.app)))
            .clone();
        self.app.register_network_broadcast_api(&api);
        Ok(api)
    }

    /// `database()`.
    pub fn database(&self) -> Result<Rc<DatabaseApi>, ApiError> {
        self.require("database_api")?;
        let mut slot = self.database_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(DatabaseApi::new(&self.app)))
            .clone())
    }

    /// `history()`.
    pub fn history(&self) -> Result<Rc<HistoryApi>, ApiError> {
        self.require("history_api")?;
        let mut slot = self.history_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(HistoryApi::new(&self.app)))
            .clone())
    }

    /// `network_node()`.
    pub fn network_node(&self) -> Result<Rc<NetworkNodeApi>, ApiError> {
        self.require("network_node_api")?;
        let mut slot = self.network_node_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(NetworkNodeApi::new(&self.app)))
            .clone())
    }

    /// `crypto()`.
    pub fn crypto(&self) -> Result<Rc<CryptoApi>, ApiError> {
        self.require("crypto_api")?;
        let mut slot = self.crypto_api.borrow_mut();
        Ok(slot.get_or_insert_with(|| Rc::new(CryptoApi)).clone())
    }

    /// `asset()`.
    pub fn asset(&self) -> Result<Rc<AssetApi>, ApiError> {
        self.require("asset_api")?;
        let mut slot = self.asset_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(AssetApi::new(&self.app)))
            .clone())
    }

    /// `orders()`.
    pub fn orders(&self) -> Result<Rc<OrdersApi>, ApiError> {
        self.require("orders_api")?;
        let mut slot = self.orders_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(OrdersApi::new(&self.app)))
            .clone())
    }

    /// `debug()`.
    ///
    /// The access check and the plugin check are the C++ ones. The API object
    /// itself is `graphene::debug_witness::debug_api`, which belongs to the
    /// debug-witness plugin crate; it is not part of this crate.
    pub fn debug(&self) -> Result<Rc<dyn DebugApiSource>, ApiError> {
        self.require("debug_api")?;
        if self.app.get_plugin("debug_witness").is_none() {
            return Err(ApiError::assert("The debug_witness plugin is not enabled"));
        }
        self.app
            .debug_api_source()
            .ok_or_else(|| ApiError::assert("The debug_witness plugin is not started"))
    }

    /// `custom_operations()`.
    pub fn custom_operations(&self) -> Result<Rc<CustomOperationsApi>, ApiError> {
        self.require("custom_operations_api")?;
        if self.app.get_plugin("custom_operations").is_none() {
            return Err(ApiError::assert(
                "The custom_operations plugin is not enabled",
            ));
        }
        let mut slot = self.custom_operations_api.borrow_mut();
        Ok(slot
            .get_or_insert_with(|| Rc::new(CustomOperationsApi::new(&self.app)))
            .clone())
    }

    /// `dummy()`.
    pub fn dummy(&self) -> Rc<DummyApi> {
        let mut slot = self.dummy_api.borrow_mut();
        slot.get_or_insert_with(|| Rc::new(DummyApi)).clone()
    }
}

/// The `network_broadcast_exception` code (3110000).
pub const NETWORK_BROADCAST_EXCEPTION_CODE: i64 = 3_110_000;
/// The `tx_expired` code (3110001).
pub const TX_EXPIRED_CODE: i64 = 3_110_001;

/// `new_connection`: the API sets a new RPC connection exposes.
///
/// The C++ also builds the websocket connection and registers the sets on it;
/// the sets are returned here so the (later) RPC layer can register them in
/// order. `authorization` is the HTTP `Authorization` header, if present.
pub fn new_connection(
    app: &Application,
    authorization: Option<&str>,
) -> Result<Vec<(u32, ApiSet)>, ApiError> {
    let login = Rc::new(LoginApi::new(app));
    match authorization {
        Some(auth) => {
            login.login_from_authorization_header(auth)?;
        }
        None => {
            login.login(Some(""), Some(""))?;
        }
    }
    register_api_sets(&login)
}

/// One registered API set, the C++ `fc::api<T>` stored by the websocket
/// connection.
#[derive(Clone)]
pub enum ApiSet {
    /// API set 0 when `database_api` is allowed.
    Database(Rc<DatabaseApi>),
    /// API set 0 when it is not.
    Dummy(Rc<DummyApi>),
    /// API set 1.
    Login(Rc<LoginApi>),
    /// The `block_api`, registered after login returns it.
    Block(Rc<BlockApi>),
    /// The `history_api`.
    History(Rc<HistoryApi>),
    /// The `asset_api`.
    Asset(Rc<AssetApi>),
    /// The `crypto_api`.
    Crypto(Rc<CryptoApi>),
    /// The `orders_api`.
    Orders(Rc<OrdersApi>),
    /// The `network_broadcast_api`.
    NetworkBroadcast(Rc<NetworkBroadcastApi>),
    /// The `network_node_api`.
    NetworkNode(Rc<NetworkNodeApi>),
}

/// `register_api_sets(login)`: the API sets that C++ `new_connection`
/// registers eagerly, in order.
///
/// The C++ `application_impl::new_connection` registers exactly two sets:
/// `database_api` (or `dummy_api`) as ID 0 and `login_api` as ID 1. Every
/// other API set is registered lazily when the client calls the matching
/// `login_api` method (e.g. `login.block()`), which assigns the next free ID
/// at that moment. The RPC dispatcher performs that lazy registration; this
/// function returns the initial two sets. The IDs 0 and 1 are part of the RPC
/// protocol; the C++ comments warn that changing them breaks clients.
pub fn register_api_sets(login: &Rc<LoginApi>) -> Result<Vec<(u32, ApiSet)>, ApiError> {
    let mut sets = Vec::new();
    // API set ID 0.
    if login.is_database_api_allowed() {
        sets.push((0, ApiSet::Database(login.database()?)));
    } else {
        sets.push((0, ApiSet::Dummy(login.dummy())));
    }
    // API set ID 1.
    sets.push((1, ApiSet::Login(login.clone())));
    Ok(sets)
}

////////////////////////////////////////////////
// Block
////////////////////////////////////////////////

/// The C++ `block_api`.
pub struct BlockApi {
    app: Application,
}

impl BlockApi {
    /// `block_api(const database& db)` through the application.
    pub fn new(app: &Application) -> Self {
        BlockApi { app: app.clone() }
    }

    /// `get_blocks(block_num_from, block_num_to)`.
    pub fn get_blocks(
        &self,
        block_num_from: u32,
        block_num_to: u32,
    ) -> Result<Vec<Option<SignedBlock>>, ApiError> {
        if block_num_to < block_num_from {
            return Err(ApiError::assert("block_num_to must not be less than block_num_from"));
        }
        self.app
            .with_chain_database(|db| {
                let mut result = Vec::new();
                let mut block_num = block_num_from;
                while block_num <= block_num_to {
                    result.push(db.fetch_block_by_number(block_num));
                    if block_num == u32::MAX {
                        break;
                    }
                    block_num += 1;
                }
                result
            })
            .ok_or_else(|| ApiError::assert("chain database is not operational"))
    }

    /// `fc::api<block_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "get_blocks" => {
                let from: u32 = FromVariant::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let to: u32 = FromVariant::from_variant(
                    args.get(1).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.get_blocks(from, to)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }
}

////////////////////////////////////////////////
// History
////////////////////////////////////////////////

/// The C++ `history_api`.
pub struct HistoryApi {
    app: Application,
}

/// The C++ `history_api::history_operation_detail`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryOperationDetail {
    pub total_count: u32,
    pub operation_history_objs: Vec<chain_core::history::OperationHistoryObject>,
}

impl ToVariant for HistoryOperationDetail {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("total_count", self.total_count.to_variant(depth)?)
            .set(
                "operation_history_objs",
                self.operation_history_objs.to_variant(depth)?,
            );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for HistoryOperationDetail {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(HistoryOperationDetail {
            total_count: match object.get("total_count") {
                Some(item) => u32::from_variant(item, depth)?,
                None => 0,
            },
            operation_history_objs: match object.get("operation_history_objs") {
                Some(item) => Vec::from_variant(item, depth)?,
                None => Vec::new(),
            },
        })
    }
}

/// Serialize an API result to its JSON form.
fn history_result<T: ToVariant>(value: T) -> Result<Variant, ApiError> {
    value
        .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
        .map_err(ApiError::Variant)
}

impl HistoryApi {
    /// `fc::api<history_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        let arg = |index: usize, args: &[Variant]| -> Variant {
            args.get(index).cloned().unwrap_or(Variant::Null)
        };
        match method {
            "get_account_history" => {
                let account: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let stop: OperationHistoryId = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: OperationHistoryId = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_account_history(&account, stop, limit, start)?)
            }
            "get_account_history_by_time" => {
                let account: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: Option<u32> = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: Option<TimePointSec> = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_account_history_by_time(&account, limit, start)?)
            }
            "get_account_history_operations" => {
                let account: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let operation_type: i64 = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: OperationHistoryId = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let stop: OperationHistoryId = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(&arg(4, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_account_history_operations(&account, operation_type, start, stop, limit)?)
            }
            "get_relative_account_history" => {
                let account: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let stop: u64 = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: u64 = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_relative_account_history(&account, stop, limit, start)?)
            }
            "get_block_operation_history" => {
                let block_num: u32 = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let trx_in_block: Option<u16> = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_block_operation_history(block_num, trx_in_block)?)
            }
            "get_block_operations_by_time" => {
                let start: Option<TimePointSec> = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_block_operations_by_time(start)?)
            }
            "get_account_history_by_operations" => {
                let account: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let types: FlatSet<u16> = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: u32 = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_account_history_by_operations(&account, &types, start, limit)?)
            }
            "get_fill_order_history" => {
                let a: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let b: String = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_fill_order_history(&a, &b, limit)?)
            }
            "get_market_history" => {
                let a: String = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let b: String = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let bucket_seconds: u32 = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: TimePointSec = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let end: TimePointSec = FromVariant::from_variant(&arg(4, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_market_history(&a, &b, bucket_seconds, start, end)?)
            }
            "get_market_history_buckets" => history_result(self.get_market_history_buckets()?),
            "get_liquidity_pool_history" => {
                let pool_id: protocol::types::ids::LiquidityPoolId = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: Option<TimePointSec> = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let stop: Option<TimePointSec> = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: Option<u32> = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let op_type: Option<i64> = FromVariant::from_variant(&arg(4, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_liquidity_pool_history(pool_id, start, stop, limit, op_type)?)
            }
            "get_liquidity_pool_history_by_sequence" => {
                let pool_id: protocol::types::ids::LiquidityPoolId = FromVariant::from_variant(&arg(0, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let start: Option<u64> = FromVariant::from_variant(&arg(1, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let stop: Option<TimePointSec> = FromVariant::from_variant(&arg(2, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let limit: Option<u32> = FromVariant::from_variant(&arg(3, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                let op_type: Option<i64> = FromVariant::from_variant(&arg(4, args), GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)?;
                history_result(self.get_liquidity_pool_history_by_sequence(pool_id, start, stop, limit, op_type)?)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }

    /// `history_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        HistoryApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    fn with_database<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        self.app
            .with_chain_database(f)
            .unwrap_or_else(|| Err(ApiError::assert("database unavailable")))
    }

    fn options(&self) -> ApplicationOptions {
        self.app.get_options()
    }

    /// The market-history plugin source, or the C++ "plugin is not enabled"
    /// assertion.
    fn market_history_source(
        &self,
    ) -> Result<Rc<dyn crate::database_api::MarketHistorySource>, ApiError> {
        if !self.options().has_market_history_plugin {
            return Err(ApiError::assert("Market history plugin is not enabled"));
        }
        self.app
            .market_history_source()
            .ok_or_else(|| ApiError::assert("Market history plugin is not started"))
    }

    /// `get_fill_order_history(a, b, limit)`.
    pub fn get_fill_order_history(
        &self,
        a: &str,
        b: &str,
        limit: u32,
    ) -> Result<Vec<Variant>, ApiError> {
        let source = self.market_history_source()?;
        let value = source.get_fill_order_history(a, b, limit)?;
        Ok(value.get_array().map_err(ApiError::Variant)?.to_vec())
    }

    /// `get_account_history(account_name_or_id, stop, limit, start)`.
    pub fn get_account_history(
        &self,
        account_name_or_id: &str,
        stop: OperationHistoryId,
        limit: u32,
        start: OperationHistoryId,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_account_history;
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        self.with_database(|db| {
            let mut result = Vec::new();
            let mut start = start;
            if start == OperationHistoryId::default() {
                // Note: ID 0 can hardly be used as start to query exactly
                // object 0.
                start = max_operation_history_id();
            }
            if start < stop {
                return Ok(result);
            }

            let helper = DatabaseApiHelper::new(db, Some(&options));
            let Some(account) = helper.get_account_from_string(account_name_or_id, false)? else {
                return Ok(result);
            };
            let account = account.get_id();

            if self.app.is_plugin_enabled("elasticsearch") {
                if let Some(source) = self.app.account_history_source() {
                    return source.get_account_history(account, stop, u64::from(limit), start);
                }
                return Err(ApiError::NotImplemented(
                    "elasticsearch plugin get_account_history",
                ));
            }

            let index = db.get_index_type::<chain_core::history::AccountHistoryIndex>()?;
            let by_op = &index.indices().by_op;
            let start_key = (account, std::cmp::Reverse(start));
            let end_key = (account, std::cmp::Reverse(stop));
            let mut iter = by_op.range(start_key..).peekable();
            while let Some((key, _)) = iter.peek() {
                if **key >= end_key || result.len() >= limit as usize {
                    break;
                }
                let (_, id) = iter.next().expect("peeked");
                result.push(operation_id_of(db, *id)?);
            }
            // The special case: include the object with ID 0 when it fits.
            if stop.instance == 0 && result.len() < limit as usize {
                if let Some((_, id)) = iter.peek() {
                    let obj = index.indices().get(**id).expect("indexed account history");
                    if obj.account == account {
                        result.push(operation_id_of(db, obj.get_id().to_object_id())?);
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_account_history_by_time(account_name_or_id, limit, start)`.
    pub fn get_account_history_by_time(
        &self,
        account_name_or_id: &str,
        olimit: Option<u32>,
        ostart: Option<TimePointSec>,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_account_history;
        let limit = olimit.unwrap_or(configured_limit);
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        self.with_database(|db| {
            let mut result = Vec::new();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let Some(account) = helper.get_account_from_string(account_name_or_id, false)? else {
                return Ok(result);
            };
            let account = account.get_id();

            let start = ostart.unwrap_or_else(|| TimePointSec::new(u32::MAX));
            let op_index = db.get_index_type::<OperationHistoryIndex>()?;
            let first = op_index
                .indices()
                .by_time
                .range((std::cmp::Reverse(start), std::cmp::Reverse(max_object_id()))..)
                .next();
            let Some((_, op_id)) = first else {
                return Ok(result);
            };
            let op_id = OperationHistoryId::from_object_id(*op_id)?;

            let acc_index = db.get_index_type::<chain_core::history::AccountHistoryIndex>()?;
            let by_op = &acc_index.indices().by_op;
            for (_, id) in by_op.range((account, std::cmp::Reverse(op_id))..) {
                let entry = acc_index.indices().get(*id).expect("indexed account history");
                if entry.account != account || result.len() >= limit as usize {
                    break;
                }
                result.push(operation_id_of(db, *id)?);
            }
            Ok(result)
        })
    }

    /// `get_account_history_operations(account_name_or_id, operation_type,
    /// start, stop, limit)`.
    pub fn get_account_history_operations(
        &self,
        account_name_or_id: &str,
        operation_type: i64,
        start: OperationHistoryId,
        stop: OperationHistoryId,
        limit: u32,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_account_history_operations;
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        self.with_database(|db| {
            let mut result = Vec::new();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let Some(account) = helper.get_account_from_string(account_name_or_id, false)? else {
                return Ok(result);
            };
            let account_id = account.get_id();
            let stats = db.get_account_stats_by_owner(account_id);
            if stats.most_recent_op == chain_types::impl_ids::AccountHistoryId::default() {
                return Ok(result);
            }

            let index = db.get_index_type::<chain_core::history::AccountHistoryIndex>()?;
            let mut node_id = Some(stats.most_recent_op);
            let mut start = start;
            let first = index.indices().get(stats.most_recent_op.to_object_id()).expect("recent op exists");
            if start == OperationHistoryId::default() {
                start = first.operation_id;
            }

            while let Some(current_id) = node_id {
                let node = index.indices().get(current_id.to_object_id()).expect("indexed account history");
                if node.operation_id.instance <= stop.instance || result.len() >= limit as usize {
                    break;
                }
                if node.operation_id.instance <= start.instance {
                    let op = operation_id_of(db, current_id.to_object_id())?;
                    if op.op.which() as i64 == operation_type {
                        result.push(op);
                    }
                }
                if node.next == chain_types::impl_ids::AccountHistoryId::default() {
                    node_id = None;
                } else {
                    node_id = Some(node.next);
                }
            }
            if stop.instance == 0 && result.len() < limit as usize {
                let head = db.find_object(
                    chain_types::impl_ids::AccountHistoryId::default().to_object_id(),
                );
                if let Some(head) = head {
                    let head = head
                        .as_any()
                        .downcast_ref::<chain_core::history::AccountHistoryObject>()
                        .expect("a 2.9.0 id points at an account history object");
                    if head.account == account_id {
                        let op = operation_id_of(db, head.get_id().to_object_id())?;
                        if op.op.which() as i64 == operation_type {
                            result.push(op);
                        }
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_relative_account_history(account_name_or_id, stop, limit, start)`.
    pub fn get_relative_account_history(
        &self,
        account_name_or_id: &str,
        stop: u64,
        limit: u32,
        start: u64,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_relative_account_history;
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        self.with_database(|db| {
            let mut result = Vec::new();
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let Some(account) = helper.get_account_from_string(account_name_or_id, false)? else {
                return Ok(result);
            };
            let account = account.get_id();
            let stats = db.get_account_stats_by_owner(account);
            let start = if start == 0 {
                stats.total_ops
            } else {
                stats.total_ops.min(start)
            };

            if start >= stop && start > stats.removed_ops && limit > 0 {
                let index = db.get_index_type::<chain_core::history::AccountHistoryIndex>()?;
                let by_seq = &index.indices().by_seq;
                let stop_key = (account, stop);
                // The C++ walks `--itr` from `upper_bound(start)` while
                // `itr != lower_bound(stop)`: it includes every key from
                // `start` itself (when present) down to the smallest key
                // >= stop, bounded by `limit`. The wrapper's range iterator is
                // not double-ended, so the descending walk collects first.
                let entries: Vec<_> = by_seq
                    .range(..=(account, start))
                    .map(|(key, id)| (*key, *id))
                    .collect();
                for (key, id) in entries.into_iter().rev() {
                    if key < stop_key {
                        break;
                    }
                    result.push(operation_id_of(db, id)?);
                    if key == stop_key || result.len() >= limit as usize {
                        break;
                    }
                }
            }
            Ok(result)
        })
    }

    /// `get_block_operation_history(block_num, trx_in_block)`.
    pub fn get_block_operation_history(
        &self,
        block_num: u32,
        trx_in_block: Option<u16>,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<OperationHistoryIndex>()?;
            let by_block = &index.indices().by_block;
            let mut result = Vec::new();
            let range_start = (block_num, trx_in_block.unwrap_or(0), 0, 0);
            for (key, id) in by_block.range(range_start..) {
                if key.0 != block_num {
                    break;
                }
                if let Some(trx) = trx_in_block {
                    if key.1 != trx {
                        break;
                    }
                }
                if let Some(entry) = index.indices().get(*id) {
                    result.push(entry.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_block_operations_by_time(start)`.
    pub fn get_block_operations_by_time(
        &self,
        start: Option<TimePointSec>,
    ) -> Result<Vec<chain_core::history::OperationHistoryObject>, ApiError> {
        self.with_database(|db| {
            let index = db.get_index_type::<OperationHistoryIndex>()?;
            let by_time = &index.indices().by_time;
            let mut result = Vec::new();
            let start_key = match start {
                Some(start) => (std::cmp::Reverse(start), std::cmp::Reverse(max_object_id())),
                None => {
                    // begin(): the newest entry.
                    let Some((_, id)) = by_time.iter().next() else {
                        return Ok(result);
                    };
                    let entry = index.indices().get(*id).expect("indexed operation history");
                    (
                        std::cmp::Reverse(entry.block_time),
                        std::cmp::Reverse(entry.base.id),
                    )
                }
            };
            let mut first_time = None;
            for (key, id) in by_time.range(start_key..) {
                let time = key.0 .0;
                if let Some(expected) = first_time {
                    if time != expected {
                        break;
                    }
                } else {
                    first_time = Some(time);
                }
                if let Some(entry) = index.indices().get(*id) {
                    result.push(entry.clone());
                }
            }
            Ok(result)
        })
    }

    /// `get_market_history_buckets()`.
    pub fn get_market_history_buckets(&self) -> Result<FlatSet<u32>, ApiError> {
        let source = self.market_history_source()?;
        let value = source.get_market_history_buckets()?;
        let buckets: Vec<u32> =
            FromVariant::from_variant(&value, GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant)?;
        let mut result = FlatSet::new();
        for bucket in buckets {
            result.insert(bucket);
        }
        Ok(result)
    }

    /// `get_account_history_by_operations(account_name_or_id, operation_types,
    /// start, limit)`.
    pub fn get_account_history_by_operations(
        &self,
        account_name_or_id: &str,
        operation_types: &FlatSet<u16>,
        start: u32,
        limit: u32,
    ) -> Result<HistoryOperationDetail, ApiError> {
        let options = self.options();
        let configured_limit = options.api_limit_get_account_history_by_operations;
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        let objs = self.get_relative_account_history(
            account_name_or_id,
            u64::from(start),
            limit,
            u64::from(limit.wrapping_add(start).wrapping_sub(1)),
        )?;
        let mut result = HistoryOperationDetail {
            total_count: objs.len() as u32,
            operation_history_objs: Vec::new(),
        };
        if operation_types.is_empty() {
            result.operation_history_objs = objs;
        } else {
            for o in objs {
                if operation_types.contains(&(o.op.which() as u16)) {
                    result.operation_history_objs.push(o);
                }
            }
        }
        Ok(result)
    }

    /// `get_market_history(a, b, bucket_seconds, start, end)`.
    pub fn get_market_history(
        &self,
        a: &str,
        b: &str,
        bucket_seconds: u32,
        start: TimePointSec,
        end: TimePointSec,
    ) -> Result<Vec<Variant>, ApiError> {
        let source = self.market_history_source()?;
        let value = source.get_market_history(a, b, bucket_seconds, start, end)?;
        Ok(value.get_array().map_err(ApiError::Variant)?.to_vec())
    }

    /// `get_liquidity_pool_history(pool_id, start, stop, limit,
    /// operation_type)`.
    pub fn get_liquidity_pool_history(
        &self,
        pool_id: protocol::types::ids::LiquidityPoolId,
        start: Option<TimePointSec>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Vec<Variant>, ApiError> {
        self.validate_get_lp_history_params(olimit)?;
        let source = self.market_history_source()?;
        let value = source.get_liquidity_pool_history(
            pool_id,
            start,
            stop,
            olimit,
            operation_type,
        )?;
        Ok(value.get_array().map_err(ApiError::Variant)?.to_vec())
    }

    /// `get_liquidity_pool_history_by_sequence(pool_id, start, stop, limit,
    /// operation_type)`.
    pub fn get_liquidity_pool_history_by_sequence(
        &self,
        pool_id: protocol::types::ids::LiquidityPoolId,
        start: Option<u64>,
        stop: Option<TimePointSec>,
        olimit: Option<u32>,
        operation_type: Option<i64>,
    ) -> Result<Vec<Variant>, ApiError> {
        self.validate_get_lp_history_params(olimit)?;
        let source = self.market_history_source()?;
        let value = source.get_liquidity_pool_history_by_sequence(
            pool_id,
            start,
            stop,
            olimit,
            operation_type,
        )?;
        Ok(value.get_array().map_err(ApiError::Variant)?.to_vec())
    }

    /// `validate_get_lp_history_params(app, limit)`.
    fn validate_get_lp_history_params(&self, olimit: Option<u32>) -> Result<u32, ApiError> {
        let options = self.options();
        if !options.has_market_history_plugin {
            return Err(ApiError::assert("Market history plugin is not enabled."));
        }
        let configured_limit = options.api_limit_get_liquidity_pool_history;
        let limit = olimit.unwrap_or(configured_limit);
        if limit > configured_limit {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {configured_limit}"
            )));
        }
        if !self.app.has_chain_database() {
            return Err(ApiError::assert(
                "Internal error: the chain database is not availalbe",
            ));
        }
        Ok(limit)
    }
}

/// `operation_history_id_type::max()`.
pub fn max_operation_history_id() -> OperationHistoryId {
    OperationHistoryId::new((1u64 << ObjectIdType::INSTANCE_BITS) - 1)
        .expect("the maximum instance fits")
}

/// `operation_id(db)` of an account-history entry: the referenced operation
/// history object.
fn operation_id_of(
    db: &Database,
    id: ObjectIdType,
) -> Result<chain_core::history::OperationHistoryObject, ApiError> {
    let entry = db.get::<chain_core::history::AccountHistoryObject>(id)?;
    Ok(db
        .get::<chain_core::history::OperationHistoryObject>(entry.operation_id.to_object_id())?
        .clone())
}

////////////////////////////////////////////////
// Asset
////////////////////////////////////////////////

/// The C++ `asset_api`.
pub struct AssetApi {
    app: Application,
}

/// The C++ `asset_api::account_asset_balance`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountAssetBalance {
    pub name: String,
    pub account_id: AccountId,
    pub amount: chain_core::helpers::ShareType,
}

impl ToVariant for AccountAssetBalance {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("name", self.name.to_variant(depth)?)
            .set("account_id", self.account_id.to_variant(depth)?)
            .set("amount", self.amount.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for AccountAssetBalance {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(AccountAssetBalance {
            name: match object.get("name") {
                Some(item) => String::from_variant(item, depth)?,
                None => String::new(),
            },
            account_id: match object.get("account_id") {
                Some(item) => AccountId::from_variant(item, depth)?,
                None => AccountId::default(),
            },
            amount: match object.get("amount") {
                Some(item) => chain_core::helpers::ShareType::from_variant(item, depth)?,
                None => 0,
            },
        })
    }
}

/// The C++ `asset_api::asset_holders`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetHolders {
    pub asset_id: AssetId,
    pub count: i64,
}

impl ToVariant for AssetHolders {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("asset_id", self.asset_id.to_variant(depth)?)
            .set("count", self.count.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for AssetHolders {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(AssetHolders {
            asset_id: match object.get("asset_id") {
                Some(item) => AssetId::from_variant(item, depth)?,
                None => AssetId::default(),
            },
            count: match object.get("count") {
                Some(item) => i64::from_variant(item, depth)?,
                None => 0,
            },
        })
    }
}

impl AssetApi {
    /// `fc::api<asset_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        let text = |index: usize| -> Result<String, ApiError> {
            FromVariant::from_variant(
                args.get(index).unwrap_or(&Variant::Null),
                GRAPHENE_MAX_NESTED_OBJECTS,
            )
            .map_err(ApiError::Variant)
        };
        let number = |index: usize| -> Result<u32, ApiError> {
            FromVariant::from_variant(
                args.get(index).unwrap_or(&Variant::Null),
                GRAPHENE_MAX_NESTED_OBJECTS,
            )
            .map_err(ApiError::Variant)
        };
        let result = match method {
            "get_asset_holders" => {
                self.get_asset_holders(&text(0)?, number(1)?, number(2)?)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)?
            }
            "get_asset_holders_count" => self
                .get_asset_holders_count(&text(0)?)?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant)?,
            "get_all_asset_holders" => self
                .get_all_asset_holders()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant)?,
            other => return Err(ApiError::assert(format!("unknown method {other}"))),
        };
        Ok(result)
    }

    /// `asset_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        AssetApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    fn with_database<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        self.app
            .with_chain_database(f)
            .unwrap_or_else(|| Err(ApiError::assert("chain database is not operational")))
    }

    /// `get_asset_holders(asset_symbol_or_id, start, limit)`.
    pub fn get_asset_holders(
        &self,
        asset_symbol_or_id: &str,
        start: u32,
        limit: u32,
    ) -> Result<Vec<AccountAssetBalance>, ApiError> {
        let options = self.app.get_options();
        if limit > options.api_limit_get_asset_holders {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {}",
                options.api_limit_get_asset_holders
            )));
        }
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let asset_id = helper.get_asset_id_from_string(asset_symbol_or_id)?;
            let index = db.get_index_type::<chain_core::account::AccountBalanceIndex>()?;
            let by_asset_balance = &index.indices().by_asset_balance;
            let mut result = Vec::new();
            let mut position: u32 = 0;
            for (_, id) in by_asset_balance.range(
                (asset_id, std::cmp::Reverse(i64::MAX), AccountId::default())..,
            ) {
                if result.len() >= limit as usize {
                    break;
                }
                let balance = index.indices().get(*id).expect("indexed balance");
                if balance.asset_type != asset_id {
                    break;
                }
                if balance.balance == 0 {
                    continue;
                }
                let skipped = position < start;
                position = position.wrapping_add(1);
                if skipped {
                    continue;
                }
                let account =
                    db.get::<chain_core::account::AccountObject>(balance.owner.to_object_id())?;
                result.push(AccountAssetBalance {
                    name: account.name.clone(),
                    account_id: account.get_id(),
                    amount: balance.balance,
                });
            }
            Ok(result)
        })
    }

    /// `get_asset_holders_count(asset_symbol_or_id)`.
    pub fn get_asset_holders_count(&self, asset_symbol_or_id: &str) -> Result<i64, ApiError> {
        let options = self.app.get_options();
        self.with_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let asset_id = helper.get_asset_id_from_string(asset_symbol_or_id)?;
            let index = db.get_index_type::<chain_core::account::AccountBalanceIndex>()?;
            let count = index
                .indices()
                .by_asset_balance
                .range((asset_id, std::cmp::Reverse(i64::MAX), AccountId::default())..)
                .take_while(|(key, _)| key.0 == asset_id)
                .count();
            Ok(count as i64 - 1)
        })
    }

    /// `get_all_asset_holders()`.
    pub fn get_all_asset_holders(&self) -> Result<Vec<AssetHolders>, ApiError> {
        let options = self.app.get_options();
        self.with_database(|db| {
            let asset_index = db.get_index_type::<chain_core::asset::AssetIndex>()?;
            let balance_index =
                db.get_index_type::<chain_core::account::AccountBalanceIndex>()?;
            let mut result = Vec::new();
            for (_, asset_object_id) in asset_index.indices().by_id.iter() {
                let asset_obj = asset_index
                    .indices()
                    .get(*asset_object_id)
                    .expect("indexed asset");
                let dynamic = asset_obj
                    .dynamic_data(db)
                    .ok_or_else(|| ApiError::assert("missing dynamic asset data"))?;
                // The C++ assigns the dynamic-data id to an asset id, which
                // copies the instance number.
                let Ok(asset_id) = AssetId::new(dynamic.base.id.instance()) else {
                    continue;
                };
                let count = balance_index
                    .indices()
                    .by_asset_balance
                    .range((asset_id, std::cmp::Reverse(i64::MAX), AccountId::default())..)
                    .take_while(|(key, _)| key.0 == asset_id)
                    .count();
                result.push(AssetHolders {
                    asset_id,
                    count: count as i64 - 1,
                });
            }
            Ok(result)
        })
    }
}

////////////////////////////////////////////////
// Orders
////////////////////////////////////////////////

/// The grouped-orders queries a plugin installs on the application. This
/// breaks the crate dependency cycle while giving direct `OrdersApi` callers
/// the same implementation as the node RPC layer.
pub trait OrdersApiSource {
    /// `get_tracked_groups`.
    fn get_tracked_groups(&self) -> Result<FlatSet<u16>, ApiError>;
    /// `get_grouped_limit_orders`.
    fn get_grouped_limit_orders(
        &self,
        base_asset: &str,
        quote_asset: &str,
        group: u16,
        start: Option<Price>,
        limit: u32,
    ) -> Result<Vec<LimitOrderGroup>, ApiError>;
}

/// The custom-operations storage query installed by the plugin.
pub trait CustomOperationsApiSource {
    /// `get_storage_info`.
    fn get_storage_info(
        &self,
        account_name_or_id: Option<&str>,
        catalog: Option<&str>,
        key: Option<&str>,
        limit: Option<u32>,
        start_id: Option<ObjectIdType>,
    ) -> Result<Vec<Variant>, ApiError>;
}

/// The debug API method dispatcher installed by the debug-witness plugin.
pub trait DebugApiSource {
    /// Call one `debug_api` method by its JSON-RPC name.
    fn call(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError>;
}

/// The C++ `orders_api`.
pub struct OrdersApi {
    app: Application,
}

/// The C++ `orders_api::limit_order_group`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LimitOrderGroup {
    pub min_price: Price,
    pub max_price: Price,
    pub total_for_sale: chain_core::helpers::ShareType,
}

impl ToVariant for LimitOrderGroup {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("min_price", self.min_price.to_variant(depth)?)
            .set("max_price", self.max_price.to_variant(depth)?)
            .set("total_for_sale", self.total_for_sale.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for LimitOrderGroup {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(LimitOrderGroup {
            min_price: match object.get("min_price") {
                Some(item) => Price::from_variant(item, depth)?,
                None => Price::default(),
            },
            max_price: match object.get("max_price") {
                Some(item) => Price::from_variant(item, depth)?,
                None => Price::default(),
            },
            total_for_sale: match object.get("total_for_sale") {
                Some(item) => chain_core::helpers::ShareType::from_variant(item, depth)?,
                None => 0,
            },
        })
    }
}

impl OrdersApi {
    /// `fc::api<orders_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "get_tracked_groups" => self
                .get_tracked_groups()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant),
            "get_grouped_limit_orders" => {
                let base: String = FromVariant::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let quote: String = FromVariant::from_variant(
                    args.get(1).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let group: u16 = FromVariant::from_variant(
                    args.get(2).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let start: Option<Price> = FromVariant::from_variant(
                    args.get(3).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let limit: u32 = FromVariant::from_variant(
                    args.get(4).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.get_grouped_limit_orders(&base, &quote, group, start, limit)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }

    /// `orders_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        OrdersApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// `get_tracked_groups()`.
    pub fn get_tracked_groups(&self) -> Result<FlatSet<u16>, ApiError> {
        if self.app.get_plugin("grouped_orders").is_none() {
            return Err(ApiError::assert(""));
        }
        self.app
            .orders_api_source()
            .ok_or_else(|| ApiError::assert("grouped_orders plugin is not started"))?
            .get_tracked_groups()
    }

    /// `get_grouped_limit_orders(base_asset, quote_asset, group, start, limit)`.
    pub fn get_grouped_limit_orders(
        &self,
        base_asset: &str,
        quote_asset: &str,
        group: u16,
        start: Option<Price>,
        limit: u32,
    ) -> Result<Vec<LimitOrderGroup>, ApiError> {
        let options = self.app.get_options();
        if limit > options.api_limit_get_grouped_limit_orders {
            return Err(ApiError::assert(format!(
                "limit can not be greater than {}",
                options.api_limit_get_grouped_limit_orders
            )));
        }
        if self.app.get_plugin("grouped_orders").is_none() {
            return Err(ApiError::assert(""));
        }
        self.app
            .orders_api_source()
            .ok_or_else(|| ApiError::assert("grouped_orders plugin is not started"))?
            .get_grouped_limit_orders(base_asset, quote_asset, group, start, limit)
    }
}

////////////////////////////////////////////////
// Custom operations
////////////////////////////////////////////////

/// The C++ `custom_operations_api`.
pub struct CustomOperationsApi {
    app: Application,
}

impl CustomOperationsApi {
    /// `custom_operations_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        CustomOperationsApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// `get_storage_info(account_name_or_id, catalog, key, limit, start_id)`.
    pub fn get_storage_info(
        &self,
        account_name_or_id: Option<&str>,
        catalog: Option<&str>,
        key: Option<&str>,
        limit: Option<u32>,
        start_id: Option<ObjectIdType>,
    ) -> Result<Vec<Variant>, ApiError> {
        if self.app.get_plugin("custom_operations").is_none() {
            return Err(ApiError::assert(
                "The custom_operations plugin is not enabled",
            ));
        }
        self.app
            .custom_operations_api_source()
            .ok_or_else(|| ApiError::assert("custom_operations plugin is not started"))?
            .get_storage_info(account_name_or_id, catalog, key, limit, start_id)
    }

    /// `fc::api<custom_operations_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "get_storage_info" => {
                let arg = |index: usize| args.get(index).cloned().unwrap_or(Variant::Null);
                let account: Option<String> =
                    FromVariant::from_variant(&arg(0), GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?;
                let catalog: Option<String> =
                    FromVariant::from_variant(&arg(1), GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?;
                let key: Option<String> =
                    FromVariant::from_variant(&arg(2), GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?;
                let limit: Option<u32> =
                    FromVariant::from_variant(&arg(3), GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?;
                let start_id: Option<ObjectIdType> =
                    FromVariant::from_variant(&arg(4), GRAPHENE_MAX_NESTED_OBJECTS)
                        .map_err(ApiError::Variant)?;
                self.get_storage_info(
                    account.as_deref(),
                    catalog.as_deref(),
                    key.as_deref(),
                    limit,
                    start_id,
                )?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }
}

////////////////////////////////////////////////
// Dummy
////////////////////////////////////////////////

/// The C++ `dummy_api`: what API set 0 is when `database_api` is denied.
#[derive(Default)]
pub struct DummyApi;

impl DummyApi {
    /// `dummy()`.
    pub fn dummy(&self) -> bool {
        false
    }

    /// `fc::api<dummy_api>`: the one dummy method.
    pub fn call_method(&self, method: &str, _args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "dummy" => Ok(Variant::Bool(self.dummy())),
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }
}

////////////////////////////////////////////////
// Crypto
////////////////////////////////////////////////

/// `fc::ecc::blind_factor_type`.
pub type BlindFactor = [u8; 32];

/// A blind factor as a variant: fc reflects `std::array<unsigned char, 32>` as
/// an array of numbers.
pub fn blind_factor_to_variant(
    blind: &BlindFactor,
    depth: u32,
) -> Result<Variant, VariantError> {
    let mut values = Vec::with_capacity(blind.len());
    for byte in blind {
        values.push(Variant::Uint64(u64::from(*byte)));
    }
    let _ = depth;
    Ok(Variant::Array(values))
}

/// A blind factor from its variant form: an array of 32 numbers.
fn blind_from_variant(value: &Variant) -> Result<BlindFactor, ApiError> {
    let array = value.get_array().map_err(ApiError::Variant)?;
    if array.len() != 32 {
        return Err(ApiError::assert("a blind factor is 32 bytes"));
    }
    let mut blind = [0u8; 32];
    for (slot, item) in blind.iter_mut().zip(array) {
        *slot = item
            .as_uint64()
            .map_err(|_| ApiError::assert("a blind factor byte is a number"))?
            as u8;
    }
    Ok(blind)
}

/// A proof from its variant form: an array of byte numbers.
fn proof_from_variant(value: Option<&Variant>) -> Result<Vec<char>, ApiError> {
    let array = value
        .unwrap_or(&Variant::Null)
        .get_array()
        .map_err(ApiError::Variant)?;
    let mut proof = Vec::with_capacity(array.len());
    for item in array {
        proof.push(
            item.as_uint64()
                .map_err(|_| ApiError::assert("a proof byte is a number"))? as u8 as char,
        );
    }
    Ok(proof)
}

/// One commitment from its variant form.
fn commitment(value: Option<&Variant>) -> Result<Commitment, ApiError> {
    Commitment::from_variant(
        value.unwrap_or(&Variant::Null),
        GRAPHENE_MAX_NESTED_OBJECTS,
    )
    .map_err(ApiError::Variant)
}

/// A list of commitments from its variant form.
fn commitment_list(value: Option<&Variant>) -> Result<Vec<Commitment>, ApiError> {
    let array = value
        .unwrap_or(&Variant::Null)
        .get_array()
        .map_err(ApiError::Variant)?;
    array
        .iter()
        .map(|item| {
            Commitment::from_variant(item, GRAPHENE_MAX_NESTED_OBJECTS).map_err(ApiError::Variant)
        })
        .collect()
}

/// `fc::ecc::range_proof_info`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RangeProofInfo {
    pub exp: i32,
    pub mantissa: u64,
    pub min_value: u64,
    pub max_value: u64,
}

impl ToVariant for RangeProofInfo {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("exp", self.exp.to_variant(depth)?)
            .set("mantissa", self.mantissa.to_variant(depth)?)
            .set("min_value", self.min_value.to_variant(depth)?)
            .set("max_value", self.max_value.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// The C++ `crypto_api`.
pub struct CryptoApi;

/// The C++ `crypto_api::verify_range_result`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifyRangeResult {
    pub success: bool,
    pub min_val: u64,
    pub max_val: u64,
}

impl ToVariant for VerifyRangeResult {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("success", self.success.to_variant(depth)?)
            .set("min_val", self.min_val.to_variant(depth)?)
            .set("max_val", self.max_val.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// The C++ `crypto_api::verify_range_proof_rewind_result`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyRangeProofRewindResult {
    pub success: bool,
    pub min_val: u64,
    pub max_val: u64,
    pub value_out: u64,
    pub blind_out: BlindFactor,
    pub message_out: String,
}

impl ToVariant for VerifyRangeProofRewindResult {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("success", self.success.to_variant(depth)?)
            .set("min_val", self.min_val.to_variant(depth)?)
            .set("max_val", self.max_val.to_variant(depth)?)
            .set("value_out", self.value_out.to_variant(depth)?)
            .set("blind_out", blind_factor_to_variant(&self.blind_out, depth)?)
            .set("message_out", self.message_out.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl CryptoApi {
    /// `fc::api<crypto_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        let to_variant = |value: &dyn Fn() -> Result<Variant, VariantError>| -> Result<Variant, ApiError> {
            value().map_err(ApiError::Variant)
        };
        match method {
            "blind" => {
                let blind = blind_from_variant(args.first().unwrap_or(&Variant::Null))?;
                let value: u64 = FromVariant::from_variant(
                    args.get(1).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.blind(&blind, value)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            "blind_sum" => {
                let array = args
                    .first()
                    .unwrap_or(&Variant::Null)
                    .get_array()
                    .map_err(ApiError::Variant)?;
                let mut blinds = Vec::with_capacity(array.len());
                for item in array {
                    blinds.push(blind_from_variant(item)?);
                }
                let non_neg: u32 = FromVariant::from_variant(
                    args.get(1).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let sum = self.blind_sum(&blinds, non_neg)?;
                to_variant(&|| blind_factor_to_variant(&sum, GRAPHENE_MAX_NESTED_OBJECTS))
            }
            "verify_sum" => {
                let commits = commitment_list(args.first())?;
                let neg_commits = commitment_list(args.get(1))?;
                let excess: i64 = FromVariant::from_variant(
                    args.get(2).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.verify_sum(&commits, &neg_commits, excess)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            "verify_range" => {
                let commit = commitment(args.first())?;
                let proof = proof_from_variant(args.get(1))?;
                self.verify_range(&commit, &proof)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            "range_proof_sign" => {
                let number = |index: usize| -> Result<u64, ApiError> {
                    FromVariant::from_variant(
                        args.get(index).unwrap_or(&Variant::Null),
                        GRAPHENE_MAX_NESTED_OBJECTS,
                    )
                    .map_err(ApiError::Variant)
                };
                let commit = commitment(args.get(1))?;
                let commit_blind = blind_from_variant(args.get(2).unwrap_or(&Variant::Null))?;
                let nonce = blind_from_variant(args.get(3).unwrap_or(&Variant::Null))?;
                let exp: i64 = FromVariant::from_variant(
                    args.get(4).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let proof = self.range_proof_sign(
                    number(0)?,
                    &commit,
                    &commit_blind,
                    &nonce,
                    exp as i8,
                    number(5)? as u8,
                    number(6)?,
                )?;
                Ok(Variant::Array(
                    proof.iter().map(|item| Variant::Uint64(*item as u64)).collect(),
                ))
            }
            "verify_range_proof_rewind" => {
                let nonce = blind_from_variant(args.first().unwrap_or(&Variant::Null))?;
                let commit = commitment(args.get(1))?;
                let proof = proof_from_variant(args.get(2))?;
                self.verify_range_proof_rewind(&nonce, &commit, &proof)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            "range_get_info" => {
                let proof = proof_from_variant(args.first())?;
                self.range_get_info(&proof)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(ApiError::Variant)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }

    /// `blind(blind, value)`: pedersen commitment.
    pub fn blind(&self, blind: &BlindFactor, value: u64) -> Result<Commitment, ApiError> {
        platform_crypto::pedersen::commit(blind, value)
            .map(Commitment)
            .ok_or_else(|| ApiError::assert("unable to blind"))
    }

    /// `blind_sum(blinds_in, non_neg)`.
    pub fn blind_sum(
        &self,
        blinds_in: &[BlindFactor],
        non_neg: u32,
    ) -> Result<BlindFactor, ApiError> {
        platform_crypto::pedersen::blind_sum(blinds_in, non_neg)
            .ok_or_else(|| ApiError::assert("unable to sum blinds"))
    }

    /// `verify_sum(commits_in, neg_commits_in, excess)`.
    pub fn verify_sum(
        &self,
        commits_in: &[Commitment],
        neg_commits_in: &[Commitment],
        excess: i64,
    ) -> Result<bool, ApiError> {
        let commits: Vec<[u8; 33]> = commits_in.iter().map(|commit| commit.0).collect();
        let neg_commits: Vec<[u8; 33]> = neg_commits_in.iter().map(|commit| commit.0).collect();
        Ok(platform_crypto::pedersen::verify_sum(
            &commits,
            &neg_commits,
            excess,
        ))
    }

    /// `verify_range(commit, proof)`.
    pub fn verify_range(
        &self,
        commit: &Commitment,
        proof: &[char],
    ) -> Result<VerifyRangeResult, ApiError> {
        let proof: Vec<u8> = proof.iter().map(|item| *item as u8).collect();
        match platform_crypto::rangeproof::verify(&commit.0, &proof) {
            Some((min_value, max_value)) => Ok(VerifyRangeResult {
                success: true,
                min_val: min_value,
                max_val: max_value,
            }),
            None => Ok(VerifyRangeResult {
                success: false,
                min_val: 0,
                max_val: 0,
            }),
        }
    }

    /// `range_proof_sign(...)`.
    #[allow(clippy::too_many_arguments)]
    pub fn range_proof_sign(
        &self,
        min_value: u64,
        commit: &Commitment,
        commit_blind: &BlindFactor,
        nonce: &BlindFactor,
        base10_exp: i8,
        min_bits: u8,
        actual_value: u64,
    ) -> Result<Vec<char>, ApiError> {
        let proof = platform_crypto::rangeproof::sign(
            min_value,
            &commit.0,
            commit_blind,
            nonce,
            base10_exp,
            min_bits,
            actual_value,
        )
        .ok_or_else(|| ApiError::assert("unable to create a range proof"))?;
        Ok(proof.into_iter().map(|byte| byte as char).collect())
    }

    /// `verify_range_proof_rewind(nonce, commit, proof)`.
    pub fn verify_range_proof_rewind(
        &self,
        nonce: &BlindFactor,
        commit: &Commitment,
        proof: &[char],
    ) -> Result<VerifyRangeProofRewindResult, ApiError> {
        let proof: Vec<u8> = proof.iter().map(|item| *item as u8).collect();
        match platform_crypto::rangeproof::rewind(nonce, &commit.0, &proof) {
            Some(rewind) => Ok(VerifyRangeProofRewindResult {
                success: true,
                min_val: rewind.min_value,
                max_val: rewind.max_value,
                value_out: rewind.value,
                blind_out: rewind.blind,
                message_out: String::from_utf8_lossy(&rewind.message).into_owned(),
            }),
            None => Ok(VerifyRangeProofRewindResult::default()),
        }
    }

    /// `range_get_info(proof)`.
    pub fn range_get_info(&self, proof: &[char]) -> Result<RangeProofInfo, ApiError> {
        let proof: Vec<u8> = proof.iter().map(|item| *item as u8).collect();
        let info = platform_crypto::rangeproof::get_info(&proof)
            .ok_or_else(|| ApiError::assert("unable to parse the range proof"))?;
        Ok(RangeProofInfo {
            exp: info.exp as i32,
            mantissa: info.mantissa as u64,
            min_value: info.min_value as u64,
            max_value: info.max_value as u64,
        })
    }
}

////////////////////////////////////////////////
// Network broadcast
////////////////////////////////////////////////

/// One waiter for a broadcast transaction, the C++ `callback_entry`.
pub struct CallbackEntry {
    /// The registration ticket, from `_next_callback_ticket`.
    pub ticket: u64,
    /// `on_confirm`, if the caller asked for a callback.
    pub on_confirm: Option<Callback>,
    /// `result`: the C++ `fc::promise<variant>::ptr`. The value is set by
    /// [`NetworkBroadcastApi::on_applied_block`] or an expiry error.
    pub result: Option<Rc<RefCell<Option<Result<Variant, String>>>>>,
}

/// Every registration for one transaction id, the C++
/// `callback_subscription`.
pub struct CallbackSubscription {
    /// The transaction expiration.
    pub expiration: TimePointSec,
    /// The waiters.
    pub entries: Vec<CallbackEntry>,
}

/// The C++ `network_broadcast_api::transaction_confirmation`.
#[derive(Clone, Debug, PartialEq)]
pub struct TransactionConfirmation {
    pub id: TransactionIdType,
    pub block_num: u32,
    pub trx_num: u32,
    pub trx: protocol::core::transaction::ProcessedTransaction,
}

impl ToVariant for TransactionConfirmation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("id", self.id.to_variant(depth)?)
            .set("block_num", self.block_num.to_variant(depth)?)
            .set("trx_num", self.trx_num.to_variant(depth)?)
            .set("trx", self.trx.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// One resolved registration, delivered after the map entry is erased.
struct ConfirmationDelivery {
    on_confirm: Option<Callback>,
    result: Option<Rc<RefCell<Option<Result<Variant, String>>>>>,
    confirmation: Variant,
    error: Option<String>,
}

/// The C++ `network_broadcast_api`.
pub struct NetworkBroadcastApi {
    app: Application,
    callbacks: RefCell<BTreeMap<TransactionIdType, CallbackSubscription>>,
    next_callback_ticket: std::cell::Cell<u64>,
}

impl NetworkBroadcastApi {
    /// `network_broadcast_api(application& a)`.
    ///
    /// The C++ connects to `applied_block` here. `chain-core` has no signals
    /// yet, so the embedder calls [`Self::on_applied_block`] instead.
    pub fn new(app: &Application) -> Self {
        NetworkBroadcastApi {
            app: app.clone(),
            callbacks: RefCell::new(BTreeMap::new()),
            next_callback_ticket: std::cell::Cell::new(1),
        }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// `remove_callback_locked(id, ticket)`.
    fn remove_callback_locked(
        callbacks: &mut BTreeMap<TransactionIdType, CallbackSubscription>,
        id: &TransactionIdType,
        ticket: u64,
    ) {
        if let Some(subscription) = callbacks.get_mut(id) {
            subscription.entries.retain(|entry| entry.ticket != ticket);
            if subscription.entries.is_empty() {
                callbacks.remove(id);
            }
        }
    }

    /// `pending_callback_count()`.
    pub fn pending_callback_count(&self) -> usize {
        self.callbacks
            .borrow()
            .values()
            .map(|subscription| subscription.entries.len())
            .sum()
    }

    /// `on_applied_block(b)`: dispatch confirmations for the transactions in
    /// the block and expire the ones past their expiration.
    pub fn on_applied_block(&self, b: &SignedBlock) -> Result<(), ApiError> {
        let mut deliveries: Vec<ConfirmationDelivery> = Vec::new();
        {
            let mut callbacks = self.callbacks.borrow_mut();
            if callbacks.is_empty() {
                return Ok(());
            }

            for trx_num in 0..b.transactions.len() {
                let trx = &b.transactions[trx_num];
                let id = trx.precomputable.id()?;
                let Some(subscription) = callbacks.remove(&id) else {
                    continue;
                };
                let confirmation = TransactionConfirmation {
                    id,
                    block_num: b.header.header.block_num(),
                    trx_num: trx_num as u32,
                    trx: trx.clone(),
                }
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?;
                for entry in subscription.entries {
                    deliveries.push(ConfirmationDelivery {
                        on_confirm: entry.on_confirm,
                        result: entry.result,
                        confirmation: confirmation.clone(),
                        error: None,
                    });
                }
            }

            // A transaction may still be included in a later block while
            // head time <= expiration. Inclusions above win over expiration
            // when both match.
            let expired: Vec<TransactionIdType> = callbacks
                .iter()
                .filter(|(_, subscription)| b.header.header.timestamp > subscription.expiration)
                .map(|(id, _)| *id)
                .collect();
            for id in expired {
                let subscription = callbacks.remove(&id).expect("collected above");
                let error =
                    format!("Transaction {id} expired and was not included in a block");
                for entry in subscription.entries {
                    deliveries.push(ConfirmationDelivery {
                        on_confirm: None,
                        result: entry.result,
                        confirmation: Variant::Null,
                        error: Some(error.clone()),
                    });
                }
            }
        }

        for delivery in deliveries {
            if let Some(error) = delivery.error {
                if let Some(result) = delivery.result {
                    if result.borrow().is_none() {
                        *result.borrow_mut() = Some(Err(error));
                    }
                }
                continue;
            }
            if let Some(on_confirm) = delivery.on_confirm {
                on_confirm(&delivery.confirmation);
            }
        }
        Ok(())
    }

    /// `broadcast_transaction(trx)`.
    pub fn broadcast_transaction(&self, trx: &PrecomputableTransaction) -> Result<(), ApiError> {
        let node = self
            .app
            .p2p_node()
            .ok_or_else(|| ApiError::assert("Not connected to P2P network, can't broadcast!"))?;
        self.app
            .with_chain_database(|db| db.precompute_parallel_transaction(trx))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))??;
        self.app
            .with_chain_database_mut(|db| db.push_transaction(trx, 0))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))??;
        self.app.dispatch_notifications();
        node.broadcast_transaction(trx.signed.clone());
        Ok(())
    }

    /// `broadcast_transaction_synchronous(trx)`.
    ///
    /// In the C++ this waits for the transaction's inclusion in a block. That
    /// needs the asynchronous `applied_block` signal, which this crate does
    /// not deliver: the registration is made exactly like the C++ one, and
    /// when the confirmation has not arrived the call reports the deferral.
    pub fn broadcast_transaction_synchronous(
        &self,
        trx: &PrecomputableTransaction,
    ) -> Result<Variant, ApiError> {
        let promise: Rc<RefCell<Option<Result<Variant, String>>>> = Rc::new(RefCell::new(None));
        let callback_promise = promise.clone();
        let callback: Callback = Rc::new(move |value: &Variant| {
            *callback_promise.borrow_mut() = Some(Ok(value.clone()));
        });
        self.broadcast_transaction_with_callback_impl(Some(callback), trx, Some(promise.clone()))?;

        // The C++ waits on a promise resolved by the applied_block signal
        // from another fiber. This port has a single-threaded driver, so wait
        // by driving the application's loop (P2P step, witness production and
        // notification delivery) until the transaction is included or the
        // chain passes its expiration time.
        let expiration = trx.signed.transaction.expiration.sec_since_epoch();
        loop {
            if let Some(result) = promise.borrow().clone() {
                return result.map_err(ApiError::assert);
            }
            let head_time = self
                .app
                .with_chain_database(|db| {
                    db.find_object(
                        chain_types::impl_ids::DynamicGlobalPropertyId::default()
                            .to_object_id(),
                    )
                    .and_then(|object| {
                        object
                            .as_any()
                            .downcast_ref::<chain_core::global::DynamicGlobalPropertyObject>()
                    })
                    .map(|dynamic| dynamic.time.sec_since_epoch())
                })
                .flatten();
            if let Some(head_time) = head_time {
                if head_time > expiration {
                    let id = trx.id()?;
                    return Err(ApiError::assert(format!(
                        "Transaction {id} expired and was not included in a block"
                    )));
                }
            }
            self.app.drive_one_step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// `broadcast_transaction_synchronous(trx)`, as an async task.
    ///
    /// The C++ blocks the calling fiber until the transaction is included in
    /// a block. Here the confirmation callback delivers the variant through a
    /// one-shot channel and the task awaits it, so a driver can produce the
    /// block between two polls (see the test in chain-tests).
    pub async fn broadcast_transaction_synchronous_async(
        &self,
        trx: &PrecomputableTransaction,
    ) -> Result<Variant, ApiError> {
        let (sender, receiver) = platform_thread::coop::oneshot::<Variant>();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let callback: Callback = Rc::new(move |value: &Variant| {
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(value.clone());
            }
        });
        // The result slot also receives expiration errors, which have no
        // confirmation callback; without it the dropped callback would look
        // like a generic cancellation instead of `tx_expired`.
        let result: Rc<RefCell<Option<Result<Variant, String>>>> =
            Rc::new(RefCell::new(None));
        self.broadcast_transaction_with_callback_impl(
            Some(callback),
            trx,
            Some(result.clone()),
        )?;
        match receiver.await {
            Ok(value) => Ok(value),
            Err(canceled) => match result.borrow().clone() {
                Some(Err(message)) => Err(ApiError::assert(message)),
                _ => Err(ApiError::assert(canceled.what())),
            },
        }
    }

    /// `broadcast_block(b)`.
    pub fn broadcast_block(&self, b: &SignedBlock) -> Result<(), ApiError> {
        let node = self
            .app
            .p2p_node()
            .ok_or_else(|| ApiError::assert("Not connected to P2P network, can't broadcast!"))?;
        self.app
            .with_chain_database(|db| db.precompute_parallel_block(b, Database::SKIP_NOTHING))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))??;
        self.app
            .with_chain_database_mut(|db| db.push_block(b, 0))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))??;
        self.app.dispatch_notifications();
        let message = net_core::core_messages::BlockMessage::new(b.clone())
            .map_err(|error| ApiError::assert(error.to_string()))?;
        let message = net_core::message::Message::from_payload(&message)
            .map_err(|error| ApiError::assert(error.to_string()))?;
        node.broadcast(&message);
        Ok(())
    }

    /// `broadcast_transaction_with_callback(cb, trx)`.
    pub fn broadcast_transaction_with_callback(
        &self,
        cb: Option<Callback>,
        trx: &PrecomputableTransaction,
    ) -> Result<(), ApiError> {
        self.broadcast_transaction_with_callback_impl(cb, trx, None)
    }

    /// `broadcast_transaction_with_callback_impl(cb, trx, result)`.
    fn broadcast_transaction_with_callback_impl(
        &self,
        cb: Option<Callback>,
        trx: &PrecomputableTransaction,
        result: Option<Rc<RefCell<Option<Result<Variant, String>>>>>,
    ) -> Result<(), ApiError> {
        let node = self
            .app
            .p2p_node()
            .ok_or_else(|| ApiError::assert("Not connected to P2P network, can't broadcast!"))?;
        // precompute_parallel() waits, so register the callback only after it
        // returns.
        self.app
            .with_chain_database(|db| db.precompute_parallel_transaction(trx))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))??;

        let id = trx.id()?;
        let ticket;
        {
            let mut callbacks = self.callbacks.borrow_mut();
            ticket = self.next_callback_ticket.get();
            self.next_callback_ticket.set(ticket + 1);
            let subscription = callbacks
                .entry(id)
                .or_insert_with(|| CallbackSubscription {
                    expiration: TimePointSec::default(),
                    entries: Vec::new(),
                });
            subscription.expiration = trx.signed.transaction.expiration;
            subscription.entries.push(CallbackEntry {
                ticket,
                on_confirm: cb,
                result,
            });
        }

        let pushed = self
            .app
            .with_chain_database_mut(|db| db.push_transaction(trx, 0))
            .ok_or_else(|| ApiError::assert("chain database is not operational"))?;
        match pushed {
            Ok(_) => {
                // Deliver `PendingTransaction` notifications (the pending
                // transaction callback) before broadcasting.
                self.app.dispatch_notifications();
            }
            // The transaction is already known, so it may still be included:
            // keep every waiter, including the one just added.
            Err(error)
                if matches!(
                    error,
                    chain_core::database::ChainError::DuplicateTransaction(_)
                ) =>
            {
                return Err(error.into());
            }
            Err(error) => {
                Self::remove_callback_locked(&mut self.callbacks.borrow_mut(), &id, ticket);
                return Err(error.into());
            }
        }
        node.broadcast_transaction(trx.signed.clone());
        Ok(())
    }

    /// `fc::api<network_broadcast_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "broadcast_transaction" => {
                let signed = SignedTransaction::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.broadcast_transaction(&PrecomputableTransaction::new(signed))?;
                Ok(Variant::Null)
            }
            "broadcast_transaction_synchronous" => {
                let signed = SignedTransaction::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.broadcast_transaction_synchronous(&PrecomputableTransaction::new(signed))
            }
            "broadcast_block" => {
                let block = SignedBlock::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.broadcast_block(&block)?;
                Ok(Variant::Null)
            }
            "broadcast_transaction_with_callback" => {
                if args.len() < 2 {
                    return Err(ApiError::assert(
                        "broadcast_transaction_with_callback expects a callback id and a transaction",
                    ));
                }
                // The callback id is meaningful only to a connection that
                // dispatches notices. Direct calls still validate and register
                // the transaction, with a no-op callback for the confirmation.
                args[0]
                    .as_uint64()
                    .map_err(|_| ApiError::assert("expected a callback id"))?;
                let signed = SignedTransaction::from_variant(
                    &args[1],
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let callback: Callback = Rc::new(|_value: &Variant| {});
                self.broadcast_transaction_with_callback(
                    Some(callback),
                    &PrecomputableTransaction::new(signed),
                )?;
                Ok(Variant::Null)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }
}

////////////////////////////////////////////////
// Network node
////////////////////////////////////////////////

/// The C++ `network_node_api`.
pub struct NetworkNodeApi {
    app: Application,
}

impl NetworkNodeApi {
    /// `network_node_api(application& a)`.
    pub fn new(app: &Application) -> Self {
        NetworkNodeApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    fn node(&self) -> Result<Node, ApiError> {
        self.app
            .p2p_node()
            .ok_or_else(|| ApiError::assert("No P2P network!"))
    }

    /// `get_info()`.
    pub fn get_info(&self) -> Result<VariantObject, ApiError> {
        let node = self.node()?;
        let info = node.network_get_info();
        let mut result = fc_base::variant_object::MutableVariantObject::new();
        for entry in info.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.set(
            "connection_count",
            node.get_connection_count().to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
        );
        Ok(result.into_object())
    }

    /// `add_node(ep)`.
    pub fn add_node(&self, ep: Endpoint) -> Result<(), ApiError> {
        if let Some(node) = self.app.p2p_node() {
            node.add_node(ep);
        }
        Ok(())
    }

    /// `get_connected_peers()`.
    pub fn get_connected_peers(&self) -> Vec<net_node::node::PeerStatus> {
        match self.app.p2p_node() {
            Some(node) => node.get_connected_peers(),
            None => Vec::new(),
        }
    }

    /// `get_potential_peers()`: the records in their JSON form, since
    /// `potential_peer_record` belongs to `net-peer`.
    pub fn get_potential_peers(&self) -> Result<Vec<Variant>, ApiError> {
        match self.app.p2p_node() {
            Some(node) => {
                let mut result = Vec::new();
                for record in node.get_potential_peers() {
                    result.push(record.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?);
                }
                Ok(result)
            }
            None => Ok(Vec::new()),
        }
    }

    /// `get_advanced_node_parameters()`.
    pub fn get_advanced_node_parameters(&self) -> Result<VariantObject, ApiError> {
        Ok(self.node()?.get_advanced_node_parameters())
    }

    /// `set_advanced_node_parameters(params)`.
    pub fn set_advanced_node_parameters(&self, params: &VariantObject) -> Result<(), ApiError> {
        self.node()?
            .set_advanced_node_parameters(params)
            .map_err(|error| ApiError::assert(error.to_string()))
    }

    /// `fc::api<network_node_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        match method {
            "get_info" => self
                .get_info()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant),
            "add_node" => {
                // fc converts the endpoint from its "ip:port" string form.
                let text: String = FromVariant::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                let endpoint = Endpoint::from_string(&text)
                    .map_err(|error| ApiError::assert(error.to_string()))?;
                self.add_node(endpoint)?;
                Ok(Variant::Null)
            }
            "get_connected_peers" => self
                .get_connected_peers()
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant),
            "get_potential_peers" => self
                .get_potential_peers()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant),
            "get_advanced_node_parameters" => self
                .get_advanced_node_parameters()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(ApiError::Variant),
            "set_advanced_node_parameters" => {
                let params = VariantObject::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(ApiError::Variant)?;
                self.set_advanced_node_parameters(&params)?;
                Ok(Variant::Null)
            }
            other => Err(ApiError::assert(format!("unknown method {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::{ApiAccessInfo, Application};
    use chain_core::account::{AccountBalanceObject, AccountObject};
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use protocol::core::base::{Extensions, SignatureType};
    use protocol::core::block::BlockHeader;
    use protocol::core::transaction::ProcessedTransaction;
    use protocol::ops::transfer::TransferOperation;

    fn app() -> Application {
        let app = Application::new();
        app.with_chain_database_mut(|db| {
            db.create::<AccountObject, _>(|a| a.name = "alice".to_string())
                .unwrap();
            db.create::<AccountObject, _>(|a| a.name = "bob".to_string())
                .unwrap();
            db.create::<AssetObject, _>(|a| a.symbol = "BTS".to_string())
                .unwrap();
            db.create::<AssetObject, _>(|a| a.symbol = "USD".to_string())
                .unwrap();
        })
        .unwrap();
        app
    }

    fn permission(apis: &[&str]) -> ApiAccessInfo {
        let mut info = ApiAccessInfo::with_credentials("*", "*");
        for api in apis {
            info.allowed_apis.insert(api.to_string());
        }
        info
    }

    #[test]
    fn login_without_credentials_returns_the_api_set_id() {
        let app = Application::new();
        let login = LoginApi::new(&app);
        assert_eq!(login.login(None, None).unwrap(), Variant::Uint64(1));
        // Only one of the two is an assert.
        assert!(matches!(
            login.login(Some("user"), None),
            Err(ApiError::Assert(message)) if message == "Must provide both user and password"
        ));
    }

    #[test]
    fn login_checks_the_access_policy() {
        let app = Application::new();
        let login = LoginApi::new(&app);
        // No entry for the user: logout returns false.
        assert!(matches!(login.login(Some("user"), Some("pw")).unwrap(), Variant::Bool(false)));
        assert!(login.allowed_apis().is_empty());

        app.set_api_access_info("user", permission(&["database_api", "history_api"]));
        assert!(matches!(
            login.login(Some("user"), Some("anything")).unwrap(),
            Variant::Bool(true)
        ));
        assert_eq!(
            login.get_available_api_sets().iter().cloned().collect::<Vec<_>>(),
            vec!["database_api".to_string(), "history_api".to_string()]
        );
        assert!(login.is_database_api_allowed());
        // The wildcard entry applies to any user.
        app.set_api_access_info("*", permission(&["asset_api"]));
        app.set_api_access_info("other", permission(&["block_api"]));
        assert!(matches!(
            login.login(Some("other"), Some("pw")).unwrap(),
            Variant::Bool(true)
        ));
        assert!(!login.is_database_api_allowed());
        assert_eq!(login.logout(), false);
        assert!(login.allowed_apis().is_empty());
    }

    #[test]
    fn login_verifies_the_password_hash() {
        let app = Application::new();
        let salt = b"pepper";
        let mut salted = b"secret".to_vec();
        salted.extend_from_slice(salt);
        let hash = platform_crypto::sha256::Sha256::digest(&salted);
        let info = ApiAccessInfo::with_credentials(
            &fc_crypto::base64::encode(&hash),
            &fc_crypto::base64::encode(salt),
        );
        app.set_api_access_info("user", info);
        let login = LoginApi::new(&app);
        assert!(matches!(
            login.login(Some("user"), Some("secret")).unwrap(),
            Variant::Bool(true)
        ));
        assert!(matches!(
            login.login(Some("user"), Some("wrong")).unwrap(),
            Variant::Bool(false)
        ));
        // A hash that is not 32 bytes is a logout, not an error.
        app.set_api_access_info("user", ApiAccessInfo::with_credentials("AAAA", "AAAA"));
        assert!(matches!(
            login.login(Some("user"), Some("secret")).unwrap(),
            Variant::Bool(false)
        ));
    }

    #[test]
    fn accessors_enforce_the_allowed_apis() {
        let app = app();
        let login = LoginApi::new(&app);
        app.set_api_access_info("user", permission(&["database_api"]));
        login.login(Some("user"), Some("pw")).unwrap();

        assert!(login.database().is_ok());
        assert!(matches!(
            login.history(),
            Err(ApiError::Assert(message)) if message == "Access denied"
        ));
        assert!(matches!(login.block(), Err(ApiError::Assert(_))));

        // get_config needs at least one allowed API.
        assert!(login.get_config().is_ok());
        login.logout();
        assert!(matches!(login.get_config(), Err(ApiError::Assert(_))));

        // The dummy API is always available.
        assert!(!login.dummy().dummy());
    }

    #[test]
    fn register_api_sets_keeps_the_cpp_ids() {
        let app = app();
        let login = Rc::new(LoginApi::new(&app));
        app.set_api_access_info("user", permission(&["database_api"]));
        login.login(Some("user"), Some("pw")).unwrap();
        let sets = register_api_sets(&login).unwrap();
        // `new_connection` registers exactly database (or dummy) and login;
        // every other set is allocated lazily by the RPC dispatcher.
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].0, 0);
        assert!(matches!(sets[0].1, ApiSet::Database(_)));
        assert_eq!(sets[1].0, 1);
        assert!(matches!(sets[1].1, ApiSet::Login(_)));

        // Without database_api access, set 0 is the dummy API.
        login.logout();
        app.set_api_access_info("user", permission(&["history_api"]));
        login.login(Some("user"), Some("pw")).unwrap();
        let sets = register_api_sets(&login).unwrap();
        assert!(matches!(sets[0].1, ApiSet::Dummy(_)));
    }

    #[test]
    fn new_connection_logs_in_and_registers_the_sets() {
        let app = app();
        app.set_api_access_info("user", permission(&["database_api"]));
        let sets = new_connection(&app, Some("Basic dXNlcjpwdw==")).unwrap(); // user:pw
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].0, 0);
        assert!(matches!(sets[0].1, ApiSet::Database(_)));
        assert_eq!(sets[1].0, 1);

        // No header logs in as the empty user; without an access entry the
        // database API is denied and set 0 is the dummy API.
        let sets = new_connection(&app, None).unwrap();
        assert!(matches!(sets[0].1, ApiSet::Dummy(_)));

        // A malformed header is an error.
        assert!(matches!(
            new_connection(&app, Some("Basic dXNlcg==")), // "user", no colon
            Err(ApiError::Assert(_))
        ));
    }

    #[test]
    fn block_api_rejects_an_inverted_range() {
        let app = app();
        let block = BlockApi::new(&app);
        assert!(matches!(block.get_blocks(5, 4), Err(ApiError::Assert(_))));
        assert!(block.get_blocks(1, 2).unwrap().iter().all(|b| b.is_none()));
    }

    #[test]
    fn asset_api_counts_holders_with_the_cpp_quirk() {
        let app = app();
        app.with_chain_database_mut(|db| {
            let d0 = db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
            let d1 = db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
            for (asset, dynamic) in [(0u64, d0), (1, d1)] {
                db.modify::<AssetObject, _>(AssetId::new(asset).unwrap().to_object_id(), |a| {
                    a.dynamic_asset_data_id =
                        chain_types::impl_ids::AssetDynamicDataId::from_object_id(dynamic).unwrap();
                })
                .unwrap();
            }
            for (owner, balance) in [(0u64, 10i64), (1, 30)] {
                db.create::<AccountBalanceObject, _>(|b| {
                    b.owner = AccountId::new(owner).unwrap();
                    b.asset_type = AssetId::new(0).unwrap();
                    b.balance = balance;
                })
                .unwrap();
            }
        })
        .unwrap();
        let asset_api = AssetApi::new(&app);

        // by_asset_balance is descending by balance: 30 then 10.
        let holders = asset_api.get_asset_holders("BTS", 0, 10).unwrap();
        assert_eq!(holders.len(), 2);
        assert_eq!(holders[0].name, "bob");
        assert_eq!(holders[0].amount, 30);
        assert_eq!(holders[1].name, "alice");
        // The start index skips one holder.
        let skipped = asset_api.get_asset_holders("BTS", 1, 10).unwrap();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].name, "alice");
        // The holder count is the C++ `distance - 1`.
        assert_eq!(asset_api.get_asset_holders_count("BTS").unwrap(), 1);
        // The api limit is 100.
        assert!(matches!(
            asset_api.get_asset_holders("BTS", 0, 101),
            Err(ApiError::Assert(_))
        ));

        // get_all_asset_holders: the dynamic data id's instance is used as the
        // asset id, and an asset with no holders counts as -1.
        let all = asset_api.get_all_asset_holders().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].asset_id, AssetId::new(0).unwrap());
        assert_eq!(all[0].count, 1);
        assert_eq!(all[1].asset_id, AssetId::new(1).unwrap());
        assert_eq!(all[1].count, -1);
    }

    #[test]
    fn network_node_needs_a_p2p_node() {
        let app = Application::new();
        let node_api = NetworkNodeApi::new(&app);
        assert!(matches!(
            node_api.get_info(),
            Err(ApiError::Assert(message)) if message == "No P2P network!"
        ));
        // The non-throwing methods are no-ops without a node.
        node_api
            .add_node(Endpoint::from_string("127.0.0.1:1776").unwrap())
            .unwrap();
        assert!(node_api.get_connected_peers().is_empty());
        assert!(node_api.get_potential_peers().unwrap().is_empty());
        assert!(matches!(
            node_api.get_advanced_node_parameters(),
            Err(ApiError::Assert(_))
        ));
        assert!(matches!(
            node_api.set_advanced_node_parameters(&VariantObject::new()),
            Err(ApiError::Assert(_))
        ));

        // With a node installed the info includes the connection count.
        let _node = app.reset_p2p_node("test");
        let info = node_api.get_info().unwrap();
        assert!(info.get("connection_count").is_some());
    }

    #[test]
    fn network_broadcast_needs_a_p2p_node() {
        let app = app();
        let broadcast = NetworkBroadcastApi::new(&app);
        let trx = PrecomputableTransaction::new(SignedTransaction::new(
            Transaction {
                operations: vec![Operation::Transfer(TransferOperation::default())],
                ..Transaction::default()
            },
            Vec::new(),
        ));
        assert!(matches!(
            broadcast.broadcast_transaction(&trx),
            Err(ApiError::Assert(message)) if message == "Not connected to P2P network, can't broadcast!"
        ));
        assert_eq!(broadcast.pending_callback_count(), 0);
    }

    #[test]
    fn applied_block_dispatches_and_expires_callbacks() {
        let app = Application::new();
        let broadcast = NetworkBroadcastApi::new(&app);
        let trx = PrecomputableTransaction::new(SignedTransaction::new(
            Transaction {
                operations: vec![Operation::Transfer(TransferOperation::default())],
                ..Transaction::default()
            },
            Vec::new(),
        ));
        let id = trx.id().unwrap();

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = seen.clone();
        let result = Rc::new(RefCell::new(None));
        broadcast.callbacks.borrow_mut().insert(
            id,
            CallbackSubscription {
                expiration: TimePointSec::new(1000),
                entries: vec![CallbackEntry {
                    ticket: 1,
                    on_confirm: Some(Rc::new(move |v: &Variant| {
                        seen_cb.borrow_mut().push(v.clone());
                    })),
                    result: Some(result.clone()),
                }],
            },
        );
        assert_eq!(broadcast.pending_callback_count(), 1);

        let block = SignedBlock {
            header: protocol::core::block::SignedBlockHeader {
                header: BlockHeader {
                    timestamp: TimePointSec::new(10),
                    extensions: Extensions::new(),
                    ..BlockHeader::default()
                },
                witness_signature: SignatureType::default(),
            },
            transactions: vec![ProcessedTransaction::new(SignedTransaction::new(
                Transaction {
                    operations: vec![Operation::Transfer(TransferOperation::default())],
                    ..Transaction::default()
                },
                Vec::new(),
            ))],
        };
        broadcast.on_applied_block(&block).unwrap();
        assert_eq!(broadcast.pending_callback_count(), 0);
        assert_eq!(seen.borrow().len(), 1);
        assert!(seen.borrow()[0].get_object().unwrap().get("trx_num").is_some());
        assert!(result.borrow().is_none());

        // An expired registration is released with an error, without a
        // callback. (A fresh id, since the one above was just resolved.)
        let other = PrecomputableTransaction::new(SignedTransaction::new(
            Transaction {
                operations: vec![Operation::LimitOrderCreate(Default::default())],
                ..Transaction::default()
            },
            Vec::new(),
        ));
        let other_id = other.id().unwrap();
        let result = Rc::new(RefCell::new(None));
        broadcast.callbacks.borrow_mut().insert(
            other_id,
            CallbackSubscription {
                expiration: TimePointSec::new(5),
                entries: vec![CallbackEntry {
                    ticket: 2,
                    on_confirm: None,
                    result: Some(result.clone()),
                }],
            },
        );
        broadcast.on_applied_block(&block).unwrap();
        assert!(result.borrow().as_ref().unwrap().is_err());
        assert_eq!(broadcast.pending_callback_count(), 0);
    }
    #[test]
    fn crypto_api_blinds_signs_and_verifies() {
        let api = CryptoApi;
        let blind = [1u8; 32];
        let commit = api.blind(&blind, 100).unwrap();
        assert!(api.verify_sum(&[commit], &[commit], 0).unwrap());
        let nonce = [2u8; 32];
        let proof = api
            .range_proof_sign(0, &commit, &blind, &nonce, 0, 32, 100)
            .unwrap();
        let verified = api.verify_range(&commit, &proof).unwrap();
        assert!(verified.success);
        let info = api.range_get_info(&proof).unwrap();
        assert!(info.max_value >= 100);
        let rewind = api
            .verify_range_proof_rewind(&nonce, &commit, &proof)
            .unwrap();
        assert!(rewind.success);
        assert_eq!(rewind.value_out, 100);
        assert_eq!(rewind.blind_out, blind);
    }

    #[test]
    fn network_node_call_method_reaches_the_api() {
        let app = app();
        let api = NetworkNodeApi::new(&app);
        // Without a P2P node get_info asserts, while the potential peers are
        // an empty list.
        assert!(matches!(api.call_method("get_info", &[]), Err(ApiError::Assert(_))));
        assert!(matches!(
            api.call_method("get_potential_peers", &[]).unwrap(),
            Variant::Array(items) if items.is_empty()
        ));
        assert!(matches!(api.call_method("no_such_method", &[]), Err(ApiError::Assert(_))));
    }

    #[test]
    fn network_broadcast_call_method_reaches_the_api() {
        let app = app();
        let api = NetworkBroadcastApi::new(&app);
        let trx = PrecomputableTransaction::new(SignedTransaction::default());
        let encoded = trx.signed.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).unwrap();
        // No P2P node: broadcasting asserts.
        assert!(matches!(
            api.call_method("broadcast_transaction", &[encoded.clone()]),
            Err(ApiError::Assert(_))
        ));
        assert!(matches!(
            api.call_method(
                "broadcast_transaction_with_callback",
                &[Variant::Uint64(7), encoded],
            ),
            Err(ApiError::Assert(_))
        ));
        assert!(matches!(api.call_method("no_such_method", &[]), Err(ApiError::Assert(_))));
    }

}
