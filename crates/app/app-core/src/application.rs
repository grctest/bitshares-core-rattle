//! Port of `libraries/app/include/graphene/app/application.hpp`,
//! `libraries/app/application.cpp` and `libraries/app/application_impl.hxx`.
//!
//! [`Application`] is the C++ `application`: a handle to the shared
//! [`ApplicationImpl`] state, which the C++ keeps in a
//! `std::shared_ptr<detail::application_impl>`. The impl owns the data
//! directory, the parsed options, the API access policy, the chain database,
//! the IO worker pool, the plugin registry and the lifecycle state.
//!
//! ## Lifecycle
//!
//! The order is the C++ one:
//!
//! 1. `initialize`: read the options and the API access policy, then
//!    `plugin_initialize` on every active plugin (before the database opens).
//! 2. `startup`: open the chain database, then `plugin_startup` on every
//!    active plugin, then start the P2P node and the websocket servers.
//! 3. `shutdown`: stop the websocket servers, then `plugin_shutdown` on every
//!    plugin (they may still use the P2P node), then close the P2P node, then
//!    close the chain database.
//!
//! The C++ maps plugins by name, so every loop runs in name order, not in
//! registration or enable order; the port keeps that.
//!
//! ## Deliberate differences
//!
//! - `application_impl` owns the `chain::database` from construction in C++.
//!   Here it lives in an `Option` with the same lifetime: created with the
//!   application, opened by [`Application::startup`], and taken by shutdown.
//! - `open_chain_database` passes the program's `genesis_loader` callback to
//!   [`Database::open`]. The `chain-genesis` crate provides
//!   `init_genesis`; a program installs a loader with
//!   [`Application::set_genesis_loader`], and opening a *fresh* database
//!   without one fails with a clear error. Opening an existing database does
//!   not need the loader, exactly as in the C++.
//! - The `io-threads` option validates the size and creates a [`WorkerPool`]
//!   instead of `fc::asio::default_io_service_scope::set_num_threads` (0
//!   means [`std::thread::available_parallelism`]). The single-threaded
//!   application/RPC/P2P driver does not post work to that pool yet; see
//!   `docs/LIMITATIONS.md`.
//! - `variables_map` is [`OptionsMap`]: the command line and the config file
//!   stay two layers, with Boost's precedence (explicit command line, then
//!   config file, then a command-line default).
//! - `get_options()` returns the options by value: the C++ reference cannot
//!   escape a `RefCell`.
//! - `chain_database()` cannot return the C++ shared pointer; use
//!   [`Application::with_chain_database`]. `get_plugin(name)` returns `None`
//!   for an unknown name, where the C++ `operator[]` inserts a null entry.
//! - `create_example_genesis`, `reset_p2p_node`/`setup_p2p_node`,
//!   `new_connection`, and the `node_delegate` methods are implemented here.
//!   The websocket/TLS servers are started by the program (`node-witness`'s
//!   `Services`), keeping this crate independent of the RPC transport.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use chain_core::database::{ChainError, Database};
use chain_genesis::egenesis::{self, EgenesisKind};
use chain_genesis::genesis_state::{
    GenesisState, InitialAccount, InitialBalance, InitialCommitteeMember, InitialWitness,
};
use chain_types::config;
use fc_base::time::{TimePoint, TimePointSec};
use fc_base::variant::{check_max_depth, FromVariant, ToVariant, Variant, VariantError};
use fc_io::json;
use net_node::node::Node;
use std::sync::Arc;

use platform_thread::parallel::WorkerPool;
use protocol::types::hash_types::{BlockIdType, ChainIdType, Sha256, ShareType};
use protocol::types::public_key::PublicKeyType;
use protocol::asset::fee_schedule::FeeSchedule;
use util_misc::program_options::{
    FromOptionValue, OptionSpec, OptionsDescription, OptionsError, StoredValue,
};

use crate::config_util::{
    self, add_option, extend_options, ConfigError, OptionsMap,
};
use crate::plugin::{AbstractPlugin, PluginError, PluginPtr, PluginRegistry};

/// `ilog!` from `fc_base`, with the default logger looked up here: the
/// library's convenience macro names `fc_base::log::Logger`, which is not
/// re-exported.
macro_rules! ilog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_ilog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `wlog!` for the default logger.
macro_rules! wlog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_wlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `elog!` for the default logger.
macro_rules! elog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_elog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `GRAPHENE_CURRENT_DB_VERSION`, from `chain_types::config`.
pub const CURRENT_DB_VERSION: &str = config::CURRENT_DB_VERSION;

/// The user-agent string of `application_impl::reset_p2p_node`.
pub const P2P_USER_AGENT: &str = "BitShares Reference Implementation";

/// The sub-directory of the data directory that holds the P2P configuration
/// and peer database.
pub const P2P_DIRECTORY: &str = "p2p";

/// The embedded seed nodes of `libraries/egenesis/seed-nodes.txt`, which
/// `application.cpp` includes in `reset_p2p_node`.
pub const SEED_NODES: [&str; 7] = [
    "bts-seed1.abit-more.com:62015",
    "seed.roelandp.nl:1776",
    "seed1.xbts.io:1776",
    "seed2.xbts.io:1776",
    "seed4.xbts.io:1776",
    "seeds.btsnodes.com:1776",
    "207.148.107.98:1776",
];

/// A boolean option with Boost's implicit-value rule: absent is `default`,
/// present without a value is `true`, and a text value is parsed.
fn bool_option(
    options: &OptionsMap,
    name: &str,
    default: bool,
) -> Result<bool, ApplicationError> {
    match options.value(name) {
        Some(text) => match bool::from_option_value(text) {
            Some(value) => Ok(value),
            None => Err(ApplicationError::Options(OptionsError::Conversion {
                key: name.to_string(),
                value: text.to_string(),
                expected: <bool as FromOptionValue>::EXPECTED,
            })),
        },
        None => Ok(if options.count(name) > 0 { true } else { default }),
    }
}

/// One `composing()` string option: a plain string is one item and a JSON
/// array is several.
fn option_composing_strings(
    options: &OptionsMap,
    name: &str,
) -> Result<Vec<String>, ApplicationError> {
    match options.get_values(name)? {
        Some(StoredValue::Vector(values)) => {
            // For a composing option with multiple values, return them directly.
            Ok(values.clone())
        }
        Some(StoredValue::Value(text)) => {
            // Single value: parse as JSON or return as-is.
            match json::from_string(text) {
                Ok(Variant::Array(items)) => {
                    let mut result = Vec::with_capacity(items.len());
                    for item in &items {
                        result.push(item.as_string()?);
                    }
                    Ok(result)
                }
                Ok(Variant::String(item)) => Ok(vec![item]),
                _ => Ok(vec![text.to_string()]),
            }
        }
        Some(StoredValue::Flag) | None => Ok(Vec::new()),
    }
}

/// One endpoint-valued option.
fn endpoint_option(
    options: &OptionsMap,
    name: &str,
) -> Result<Option<platform_net::ip::Endpoint>, ApplicationError> {
    match options.value(name) {
        Some(text) => Ok(Some(
            platform_net::ip::Endpoint::from_string(text)
                .map_err(|error| ApplicationError::Assert(format!("{error}")))?,
        )),
        None => Ok(None),
    }
}

/// A failure of the application.
#[derive(Debug)]
pub enum ApplicationError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// The named plugin is not registered.
    UnknownPlugin(String),
    /// A plugin was enabled before one of its dependencies.
    MissingPluginDependency {
        /// The plugin being enabled.
        plugin: String,
        /// The plugin it needs.
        dependency: String,
    },
    /// A method ran in the wrong lifecycle state.
    InvalidState {
        /// What the method needs.
        expected: &'static str,
        /// The current state.
        actual: ApplicationState,
    },
    /// A plugin failed.
    Plugin(PluginError),
    /// An option could not be read.
    Options(OptionsError),
    /// A variant conversion failed.
    Variant(VariantError),
    /// A JSON text could not be parsed or written.
    Json(json::Error),
    /// A file operation failed.
    Io(std::io::Error),
    /// The configuration could not be loaded.
    Config(ConfigError),
    /// The chain database failed.
    Chain(ChainError),
    /// A feature that a later wave provides.
    NotImplemented(&'static str),
}

impl ApplicationError {
    /// An assert failure with a message.
    pub fn assert(message: impl Into<String>) -> Self {
        ApplicationError::Assert(message.into())
    }

    /// An error for a method called in the wrong state.
    pub fn invalid_state(expected: &'static str, actual: ApplicationState) -> Self {
        ApplicationError::InvalidState { expected, actual }
    }
}

impl std::fmt::Display for ApplicationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApplicationError::Assert(message) => {
                write!(f, "assert_exception: {message}")
            }
            ApplicationError::UnknownPlugin(name) => write!(f, "Unknown plugin '{name}'"),
            ApplicationError::MissingPluginDependency { plugin, dependency } => {
                write!(f, "Plugin '{plugin}' requires plugin '{dependency}'")
            }
            ApplicationError::InvalidState { expected, actual } => {
                write!(f, "invalid application state: expected {expected}, found {actual:?}")
            }
            ApplicationError::Plugin(error) => write!(f, "{error}"),
            ApplicationError::Options(error) => write!(f, "{error}"),
            ApplicationError::Variant(error) => write!(f, "{}", error.message()),
            ApplicationError::Json(error) => write!(f, "{error}"),
            ApplicationError::Io(error) => write!(f, "{error}"),
            ApplicationError::Config(error) => write!(f, "{error}"),
            ApplicationError::Chain(error) => write!(f, "{error}"),
            ApplicationError::NotImplemented(what) => {
                write!(f, "not implemented: {what}")
            }
        }
    }
}

impl std::error::Error for ApplicationError {}

impl From<PluginError> for ApplicationError {
    fn from(error: PluginError) -> Self {
        match error {
            PluginError::UnknownPlugin(name) => ApplicationError::UnknownPlugin(name),
            PluginError::MissingDependency { plugin, dependency } => {
                ApplicationError::MissingPluginDependency { plugin, dependency }
            }
            other => ApplicationError::Plugin(other),
        }
    }
}

impl From<OptionsError> for ApplicationError {
    fn from(error: OptionsError) -> Self {
        ApplicationError::Options(error)
    }
}

impl From<VariantError> for ApplicationError {
    fn from(error: VariantError) -> Self {
        ApplicationError::Variant(error)
    }
}

impl From<json::Error> for ApplicationError {
    fn from(error: json::Error) -> Self {
        ApplicationError::Json(error)
    }
}

impl From<std::io::Error> for ApplicationError {
    fn from(error: std::io::Error) -> Self {
        ApplicationError::Io(error)
    }
}

impl From<ConfigError> for ApplicationError {
    fn from(error: ConfigError) -> Self {
        ApplicationError::Config(error)
    }
}

impl From<ChainError> for ApplicationError {
    fn from(error: ChainError) -> Self {
        ApplicationError::Chain(error)
    }
}

/// The lifecycle state of the application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApplicationState {
    /// Constructed, `initialize` not called.
    #[default]
    Created,
    /// `initialize` ran: options are set and plugins are initialized.
    Initialized,
    /// `startup` ran: the database is open and plugins are started.
    Started,
    /// `shutdown` ran.
    ShutDown,
}

/// `application_options`: the API limits and feature flags.
macro_rules! define_application_options {
    ($(($field:ident, $ty:ty, $default:expr)),* $(,)?) => {
        /// The options collected from the command line and the config file.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct ApplicationOptions {
            $(
                /// See the C++ member of the same name.
                pub $field: $ty,
            )*
        }

        impl ApplicationOptions {
            /// `get_default()`: every member's C++ default.
            pub const fn get_default() -> Self {
                ApplicationOptions {
                    $($field: $default,)*
                }
            }
        }

        impl Default for ApplicationOptions {
            fn default() -> Self {
                ApplicationOptions::get_default()
            }
        }

        impl ToVariant for ApplicationOptions {
            fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                check_max_depth(max_depth)?;
                let depth = max_depth - 1;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                $(
                    object.set(stringify!($field), self.$field.to_variant(depth)?);
                )*
                Ok(Variant::Object(object.into_object()))
            }
        }

        impl FromVariant for ApplicationOptions {
            fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
                check_max_depth(max_depth)?;
                let depth = max_depth - 1;
                let object = value.get_object()?;
                let mut result = ApplicationOptions::default();
                $(
                    if let Some(item) = object.get(stringify!($field)) {
                        result.$field = <$ty>::from_variant(item, depth)?;
                    }
                )*
                Ok(result)
            }
        }
    };
}

define_application_options! {
    (enable_subscribe_to_all, bool, false),
    (has_api_helper_indexes_plugin, bool, false),
    (has_market_history_plugin, bool, false),
    (api_limit_get_account_history, u32, 100),
    (api_limit_get_account_history_operations, u32, 100),
    (api_limit_get_account_history_by_operations, u32, 100),
    (api_limit_get_relative_account_history, u32, 100),
    (api_limit_get_market_history, u32, 200),
    (api_limit_get_trade_history, u32, 100),
    (api_limit_get_trade_history_by_sequence, u32, 100),
    (api_limit_get_liquidity_pool_history, u32, 101),
    (api_limit_get_top_markets, u32, 100),
    (api_limit_get_assets, u32, 101),
    (api_limit_get_asset_holders, u32, 100),
    (api_limit_get_key_references, u32, 100),
    (api_limit_get_full_accounts, u32, 50),
    (api_limit_get_full_accounts_lists, u32, 500),
    (api_limit_get_full_accounts_subscribe, u32, 100),
    (api_limit_get_top_voters, u32, 200),
    (api_limit_get_limit_orders, u32, 300),
    (api_limit_get_limit_orders_by_account, u32, 101),
    (api_limit_get_account_limit_orders, u32, 101),
    (api_limit_get_grouped_limit_orders, u32, 101),
    (api_limit_get_order_book, u32, 50),
    (api_limit_get_call_orders, u32, 300),
    (api_limit_get_settle_orders, u32, 300),
    (api_limit_get_collateral_bids, u32, 100),
    (api_limit_lookup_accounts, u32, 1000),
    (api_limit_lookup_witness_accounts, u32, 1000),
    (api_limit_lookup_committee_member_accounts, u32, 1000),
    (api_limit_lookup_vote_ids, u32, 1000),
    (api_limit_list_htlcs, u32, 100),
    (api_limit_get_htlc_by, u32, 100),
    (api_limit_get_withdraw_permissions_by_giver, u32, 101),
    (api_limit_get_withdraw_permissions_by_recipient, u32, 101),
    (api_limit_get_tickets, u32, 101),
    (api_limit_get_liquidity_pools, u32, 101),
    (api_limit_get_samet_funds, u32, 101),
    (api_limit_get_credit_offers, u32, 101),
    (api_limit_get_storage_info, u32, 101),
}

/// One row of the API-limit table: the option suffix, the field and the help.
macro_rules! api_limit_table {
    ($(($name:literal, $field:ident, $description:literal)),* $(,)?) => {
        /// The API-limit options with their defaults.
        fn api_limit_option_specs(defaults: &ApplicationOptions) -> Vec<OptionSpec> {
            vec![
                $(OptionSpec::value(concat!("api-limit-", $name))
                    .default_value(&defaults.$field.to_string())
                    .describe($description)),*
            ]
        }

        /// `application_impl::set_api_limit`: copy each given option.
        fn apply_api_limits(
            options: &OptionsMap,
            target: &mut ApplicationOptions,
        ) -> Result<(), OptionsError> {
            $(
                if let Some(value) = options.get::<u32>(concat!("api-limit-", $name))? {
                    target.$field = value;
                }
            )*
            Ok(())
        }
    };
}

api_limit_table! {
    ("get-account-history-operations", api_limit_get_account_history_operations,
     "For history_api::get_account_history_operations to set max limit value"),
    ("get-account-history", api_limit_get_account_history,
     "For history_api::get_account_history to set max limit value"),
    ("get-grouped-limit-orders", api_limit_get_grouped_limit_orders,
     "For orders_api::get_grouped_limit_orders to set max limit value"),
    ("get-market-history", api_limit_get_market_history,
     "Maximum number of records to return for the history_api::get_market_history API"),
    ("get-relative-account-history", api_limit_get_relative_account_history,
     "For history_api::get_relative_account_history to set max limit value"),
    ("get-account-history-by-operations", api_limit_get_account_history_by_operations,
     "For history_api::get_account_history_by_operations to set max limit value"),
    ("get-asset-holders", api_limit_get_asset_holders,
     "For asset_api::get_asset_holders to set max limit value"),
    ("get-key-references", api_limit_get_key_references,
     "For database_api_impl::get_key_references to set max limit value"),
    ("get-htlc-by", api_limit_get_htlc_by,
     "For database_api_impl::get_htlc_by_from and get_htlc_by_to to set max limit value"),
    ("get-full-accounts", api_limit_get_full_accounts,
     "For database_api_impl::get_full_accounts to set max accounts to query at once"),
    ("get-full-accounts-lists", api_limit_get_full_accounts_lists,
     "For database_api_impl::get_full_accounts to set max items to return in the lists"),
    ("get-full-accounts-subscribe", api_limit_get_full_accounts_subscribe,
     "Maximum number of accounts allowed to subscribe per connection with the get_full_accounts API"),
    ("get-top-voters", api_limit_get_top_voters,
     "For database_api_impl::get_top_voters to set max limit value"),
    ("get-call-orders", api_limit_get_call_orders,
     "For database_api_impl::get_call_orders and get_call_orders_by_account to set max limit value"),
    ("get-settle-orders", api_limit_get_settle_orders,
     "For database_api_impl::get_settle_orders and get_settle_orders_by_account to set max limit value"),
    ("get-assets", api_limit_get_assets,
     "For database_api_impl::list_assets and get_assets_by_issuer to set max limit value"),
    ("get-limit-orders", api_limit_get_limit_orders,
     "For database_api_impl::get_limit_orders to set max limit value"),
    ("get-limit-orders-by-account", api_limit_get_limit_orders_by_account,
     "For database_api_impl::get_limit_orders_by_account to set max limit value"),
    ("get-order-book", api_limit_get_order_book,
     "For database_api_impl::get_order_book to set max limit value"),
    ("list-htlcs", api_limit_list_htlcs,
     "For database_api_impl::list_htlcs to set max limit value"),
    ("lookup-accounts", api_limit_lookup_accounts,
     "For database_api_impl::lookup_accounts to set max limit value"),
    ("lookup-witness-accounts", api_limit_lookup_witness_accounts,
     "For database_api_impl::lookup_witness_accounts to set max limit value"),
    ("lookup-committee-member-accounts", api_limit_lookup_committee_member_accounts,
     "For database_api_impl::lookup_committee_member_accounts to set max limit value"),
    ("lookup-vote-ids", api_limit_lookup_vote_ids,
     "For database_api_impl::lookup_vote_ids to set max limit value"),
    ("get-account-limit-orders", api_limit_get_account_limit_orders,
     "For database_api_impl::get_account_limit_orders to set max limit value"),
    ("get-collateral-bids", api_limit_get_collateral_bids,
     "For database_api_impl::get_collateral_bids to set max limit value"),
    ("get-top-markets", api_limit_get_top_markets,
     "For database_api_impl::get_top_markets to set max limit value"),
    ("get-trade-history", api_limit_get_trade_history,
     "For database_api_impl::get_trade_history to set max limit value"),
    ("get-trade-history-by-sequence", api_limit_get_trade_history_by_sequence,
     "For database_api_impl::get_trade_history_by_sequence to set max limit value"),
    ("get-withdraw-permissions-by-giver", api_limit_get_withdraw_permissions_by_giver,
     "For database_api_impl::get_withdraw_permissions_by_giver to set max limit value"),
    ("get-withdraw-permissions-by-recipient", api_limit_get_withdraw_permissions_by_recipient,
     "For database_api_impl::get_withdraw_permissions_by_recipient to set max limit value"),
    ("get-tickets", api_limit_get_tickets,
     "Set maximum limit value for database APIs which query for tickets"),
    ("get-liquidity-pools", api_limit_get_liquidity_pools,
     "Set maximum limit value for database APIs which query for liquidity pools"),
    ("get-liquidity-pool-history", api_limit_get_liquidity_pool_history,
     "Set maximum limit value for APIs which query for history of liquidity pools"),
    ("get-samet-funds", api_limit_get_samet_funds,
     "Set maximum limit value for database APIs which query for SameT Funds"),
    ("get-credit-offers", api_limit_get_credit_offers,
     "Set maximum limit value for database APIs which query for credit offers or credit deals"),
    ("get-storage-info", api_limit_get_storage_info,
     "Set maximum limit value for APIs which query for account storage info"),
}

/// `api_access_info`: one user's API permissions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiAccessInfo {
    /// Base64 password hash.
    pub password_hash_b64: String,
    /// Base64 password salt.
    pub password_salt_b64: String,
    /// The APIs this user may call.
    pub allowed_apis: BTreeSet<String>,
}

impl ApiAccessInfo {
    /// An empty permission entry.
    pub fn new() -> Self {
        ApiAccessInfo::default()
    }

    /// `api_access_info(hash, salt)`.
    pub fn with_credentials(hash: &str, salt: &str) -> Self {
        ApiAccessInfo {
            password_hash_b64: hash.to_string(),
            password_salt_b64: salt.to_string(),
            allowed_apis: BTreeSet::new(),
        }
    }
}

impl FromVariant for ApiAccessInfo {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ApiAccessInfo::new();
        if let Some(item) = object.get("password_hash_b64") {
            result.password_hash_b64 = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("password_salt_b64") {
            result.password_salt_b64 = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("allowed_apis") {
            result.allowed_apis = Vec::<String>::from_variant(item, depth)?
                .into_iter()
                .collect();
        }
        Ok(result)
    }
}

impl ToVariant for ApiAccessInfo {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object
            .set("password_hash_b64", self.password_hash_b64.to_variant(depth)?)
            .set("password_salt_b64", self.password_salt_b64.to_variant(depth)?)
            .set(
                "allowed_apis",
                self.allowed_apis.iter().cloned().collect::<Vec<_>>().to_variant(depth)?,
            );
        Ok(Variant::Object(object.into_object()))
    }
}

/// `api_access`: the permission map loaded from `api-access`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiAccess {
    /// Username (or `*`) to permissions.
    pub permission_map: BTreeMap<String, ApiAccessInfo>,
}

impl FromVariant for ApiAccess {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ApiAccess::default();
        if let Some(item) = object.get("permission_map") {
            match item {
                // The C++ std::map variant form: an array of [key, value].
                Variant::Array(entries) => {
                    for entry in entries {
                        let pair = entry.get_array()?;
                        if pair.len() != 2 {
                            return Err(VariantError::BadCast {
                                from: entry.get_type(),
                                to: "permission_map entry",
                            });
                        }
                        let name = pair[0].as_string()?;
                        result.permission_map.insert(
                            name,
                            ApiAccessInfo::from_variant(&pair[1], depth)?,
                        );
                    }
                }
                // The object form this port originally accepted.
                Variant::Object(_) => {
                    let permissions = item.get_object()?;
                    for entry in permissions.iter() {
                        result.permission_map.insert(
                            entry.key().to_string(),
                            ApiAccessInfo::from_variant(entry.value(), depth)?,
                        );
                    }
                }
                other => {
                    return Err(VariantError::BadCast {
                        from: other.get_type(),
                        to: "permission_map",
                    })
                }
            }
        }
        Ok(result)
    }
}

impl ToVariant for ApiAccess {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        // The C++ std::map variant form is an array of [key, value] pairs.
        let mut permissions = Vec::new();
        for (name, info) in &self.permission_map {
            permissions.push(Variant::Array(vec![
                Variant::from(name.as_str()),
                info.to_variant(depth)?,
            ]));
        }
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.set("permission_map", Variant::Array(permissions));
        Ok(Variant::Object(object.into_object()))
    }
}

/// The genesis loader that [`Database::open`] calls for a fresh database.
///
/// The C++ loader returns a `genesis_state_type` and the database applies it
/// with `init_genesis`. That function belongs to the chain-genesis wave, so
/// the port takes the whole "initialize the database" step as a callback, the
/// same seam that `chain_core::database::Database::open` documents.
pub type GenesisLoader = Box<dyn FnOnce(&mut Database) -> Result<(), ChainError>>;

/// The `node_delegate` surface of `detail::application_impl` (C++'s virtual
/// `has_item` override point). In Rust the override is a trait implementation
/// supplied to [`ApplicationImpl::set_node_delegate`].
pub trait NodeDelegate {
    fn has_item(&self, id: &net_core::core_messages::ItemId) -> bool;
}

/// The application's shared state, `detail::application_impl`.
pub struct ApplicationImpl {
    data_dir: PathBuf,
    options: OptionsMap,
    api_access: ApiAccess,
    chain_db: Option<Database>,
    io_service: Option<Arc<WorkerPool>>,
    /// Token of the global async-job dispatcher this application installed.
    job_dispatcher_id: Option<u64>,
    plugins: PluginRegistry,
    is_finished_syncing: bool,
    node_info: String,
    force_validate: bool,
    is_block_producer: bool,
    app_options: ApplicationOptions,
    state: ApplicationState,
    genesis_loader: Option<GenesisLoader>,
    egenesis_kind: EgenesisKind,
    p2p_node: Option<Node>,
    /// The market-history queries of the enabled plugin, if any.
    market_history_source: Option<Rc<dyn crate::database_api::MarketHistorySource>>,
    /// The account-history queries of the elasticsearch plugin, if enabled.
    account_history_source: Option<Rc<dyn crate::database_api::AccountHistorySource>>,
    /// The api_helper_indexes queries, if the plugin is enabled.
    api_helper_indexes_source: Option<Rc<dyn crate::database_api::ApiHelperIndexesSource>>,
    /// The grouped-orders queries installed by the grouped_orders plugin.
    orders_api_source: Option<Rc<dyn crate::api::OrdersApiSource>>,
    /// The custom_operations storage query installed by its plugin.
    custom_operations_api_source: Option<Rc<dyn crate::api::CustomOperationsApiSource>>,
    /// The debug API dispatcher installed by the debug_witness plugin.
    debug_api_source: Option<Rc<dyn crate::api::DebugApiSource>>,
    /// Live `database_api` subscription states to notify after a block, as in
    /// C++'s `boost::signals2` connections to `database`'s signals.
    subscription_sinks: Vec<std::rc::Weak<RefCell<crate::database_api::Subscriptions>>>,
    /// Live `network_broadcast_api` objects to notify after a block, as in
    /// C++'s `applied_block` connection in its constructor.
    network_broadcast_sinks: Vec<std::rc::Weak<crate::api::NetworkBroadcastApi>>,
    /// Pluggable block-production tick, installed by the witness plugin.
    block_production_tick: Option<Rc<dyn Fn(&Application)>>,
    /// Pluggable `node_delegate`, as C++ would supply by subclassing.
    node_delegate: Option<std::rc::Rc<dyn NodeDelegate>>,
}

impl ApplicationImpl {
    fn new() -> Self {
        ApplicationImpl {
            data_dir: PathBuf::new(),
            options: OptionsMap::new(),
            api_access: ApiAccess::default(),
            chain_db: Some(Database::new()),
            io_service: None,
            job_dispatcher_id: None,
            plugins: PluginRegistry::new(),
            is_finished_syncing: false,
            node_info: String::new(),
            force_validate: false,
            is_block_producer: false,
            app_options: ApplicationOptions::default(),
            state: ApplicationState::Created,
            genesis_loader: None,
            egenesis_kind: EgenesisKind::Full,
            p2p_node: None,
            market_history_source: None,
            account_history_source: None,
            api_helper_indexes_source: None,
            orders_api_source: None,
            custom_operations_api_source: None,
            debug_api_source: None,
            subscription_sinks: Vec::new(),
            network_broadcast_sinks: Vec::new(),
            block_production_tick: None,
            node_delegate: None,
        }
    }

    /// Install a `node_delegate` implementation (the Rust equivalent of
    /// subclassing `detail::application_impl` to override `has_item`).
    pub fn set_node_delegate(&mut self, delegate: std::rc::Rc<dyn NodeDelegate>) {
        self.node_delegate = Some(delegate);
    }

    /// `node_delegate::has_item`: whether the P2P node already has an item.
    pub fn has_item(&self, id: &net_core::core_messages::ItemId) -> bool {
        self.node_delegate
            .as_ref()
            .map(|delegate| delegate.has_item(id))
            .unwrap_or(false)
    }

    /// Mutable access to the chain database, used by the P2P delegate.
    pub(crate) fn chain_db_mut(&mut self) -> Option<&mut Database> {
        self.chain_db.as_mut()
    }

    /// Shared access to the chain database, used by the P2P delegate.
    pub(crate) fn chain_db_ref(&self) -> Option<&Database> {
        self.chain_db.as_ref()
    }

    fn is_plugin_enabled(&self, name: &str) -> bool {
        self.plugins.is_enabled(name)
    }

    /// `set_api_limit`.
    fn set_api_limit(&mut self) -> Result<(), ApplicationError> {
        apply_api_limits(&self.options, &mut self.app_options)?;
        Ok(())
    }

    /// The `io-threads` setup: a worker pool matching the C++ default io
    /// service. An absent option or `0` uses the C++ auto count
    /// (`max(hardware concurrency, 8)`); an explicit value must fit `u16`.
    fn setup_io_service(&mut self) -> Result<(), ApplicationError> {
        let requested = self.options.get::<u32>("io-threads")?.unwrap_or(0);
        if requested > u16::MAX as u32 {
            return Err(ApplicationError::assert(format!(
                "io-threads {requested} does not fit a uint16_t"
            )));
        }
        let threads = if requested == 0 {
            usize::from(platform_net::asio::default_num_threads())
        } else {
            requested as usize
        };
        let pool = Arc::new(WorkerPool::new(threads));
        let dispatch_pool = Arc::clone(&pool);
        self.job_dispatcher_id = Some(fc_base::async_job::set_job_dispatcher_with_id(
            move |job| {
                dispatch_pool.post(job);
            },
        ));
        self.io_service = Some(pool);
        Ok(())
    }

    /// The `api-access` part of `initialize`.
    fn load_api_access(&mut self) -> Result<(), ApplicationError> {
        if let Some(path) = self.options.get::<PathBuf>("api-access")? {
            if !path.exists() {
                return Err(ApplicationError::assert(format!(
                    "Failed to load file from {}",
                    path.display()
                )));
            }
            let variant = json::from_file(&path)?;
            self.api_access = ApiAccess::from_variant(&variant, 20)?;
            ilog!(
                "Using api access file from ${path}",
                ("path", path.display().to_string())
            );
        } else {
            // TODO: remove this generous default access policy when the UI
            // logs in properly.
            self.api_access = ApiAccess::default();
            let mut wild_access = ApiAccessInfo::with_credentials("*", "*");
            for api in [
                "database_api",
                "network_broadcast_api",
                "history_api",
                "orders_api",
                "custom_operations_api",
            ] {
                wild_access.allowed_apis.insert(api.to_string());
            }
            self.api_access
                .permission_map
                .insert("*".to_string(), wild_access);
        }
        Ok(())
    }

    /// `open_chain_database`.
    fn open_chain_database(&mut self) -> Result<(), ApplicationError> {
        let blockchain_dir = self.data_dir.join("blockchain");
        std::fs::create_dir_all(&blockchain_dir)?;

        let mut database = self.chain_db.take().unwrap_or_else(Database::new);
        let result = self.open_chain_database_inner(&mut database, &blockchain_dir);
        // Keep the handle even on failure, so `shutdown` can still close it.
        self.chain_db = Some(database);
        result
    }

    fn open_chain_database_inner(
        &mut self,
        database: &mut Database,
        blockchain_dir: &Path,
    ) -> Result<(), ApplicationError> {
        if self.options.count("resync-blockchain") > 0 {
            database.wipe(blockchain_dir, true)?;
        }

        let mut loaded_checkpoints: BTreeMap<u32, BlockIdType> = BTreeMap::new();
        // The checkpoint option is a composing option, so it can be specified
        // multiple times. Read all values and parse each as a JSON pair.
        if let Some(stored) = self.options.get_values("checkpoint")? {
            match stored {
                StoredValue::Vector(values) => {
                    for value in values {
                        let item = json::from_string(value)?;
                        let pair: (u32, BlockIdType) = FromVariant::from_variant(&item, 2)?;
                        loaded_checkpoints.insert(pair.0, pair.1);
                    }
                }
                StoredValue::Value(value) => {
                    // Single checkpoint value.
                    let item = json::from_string(value)?;
                    let pair: (u32, BlockIdType) = FromVariant::from_variant(&item, 2)?;
                    loaded_checkpoints.insert(pair.0, pair.1);
                }
                StoredValue::Flag => {}
            }
        }
        database.add_checkpoints(&loaded_checkpoints);

        if let Some(enable) = self.options.get::<bool>("enable-standby-votes-tracking")? {
            database.enable_standby_votes_tracking(enable);
        }

        if self.options.count("replay-blockchain") > 0
            || self.options.count("revalidate-blockchain") > 0
        {
            database.wipe(blockchain_dir, false)?;
        }

        // These flags are used in open() only, i.e. during replay.
        let skip = if self.options.count("revalidate-blockchain") > 0 {
            if !loaded_checkpoints.is_empty() {
                wlog!(
                    "Warning - revalidate will not validate before last checkpoint"
                );
            }
            if self.options.count("force-validate") > 0 {
                Database::SKIP_NOTHING
            } else {
                Database::SKIP_TRANSACTION_SIGNATURES
            }
        } else {
            Database::SKIP_WITNESS_SIGNATURE
                | Database::SKIP_BLOCK_SIZE_CHECK
                | Database::SKIP_MERKLE_CHECK
                | Database::SKIP_TRANSACTION_SIGNATURES
                | Database::SKIP_TRANSACTION_DUPE_CHECK
                | Database::SKIP_TAPOS_CHECK
                | Database::SKIP_WITNESS_SCHEDULE_CHECK
        };

        let genesis_loader = self.genesis_loader.take();
        let open_result = chain_core::db_with::with_skip_flags(database, skip, |database| {
            database.open(
                blockchain_dir,
                move |database| match genesis_loader {
                    Some(loader) => loader(database),
                    None => Err(ChainError::Chain(
                        "no genesis loader is installed: the chain-genesis wave provides \
                         init_genesis, or call Application::set_genesis_loader"
                            .to_string(),
                    )),
                },
                CURRENT_DB_VERSION,
            )
        });
        match open_result {
            Ok(()) => Ok(()),
            Err(error) => {
                elog!(
                    "Caught exception ${e} in open(), you might want to force a replay",
                    ("e", error.to_string())
                );
                Err(ApplicationError::Chain(error))
            }
        }
    }
}

/// The C++ `application`: a handle to the shared [`ApplicationImpl`].
#[derive(Clone)]
pub struct Application {
    my: Rc<RefCell<ApplicationImpl>>,
}

impl Default for Application {
    fn default() -> Self {
        Application::new()
    }
}

impl Application {
    /// `application()`: the plugins and the chain database state.
    ///
    /// The program registers its available plugins through
    /// [`Application::register_plugin`]; `node-witness` registers the concrete
    /// plugin crates in the C++ order and enables the configured set.
    pub fn new() -> Self {
        Application {
            my: Rc::new(RefCell::new(ApplicationImpl::new())),
        }
    }

    /// Build a handle from the shared state (used by [`crate::plugin`]).
    pub fn from_handle(my: Rc<RefCell<ApplicationImpl>>) -> Self {
        Application { my }
    }

    /// The shared state.
    pub fn handle(&self) -> &Rc<RefCell<ApplicationImpl>> {
        &self.my
    }

    /// The lifecycle state.
    pub fn state(&self) -> ApplicationState {
        self.my.borrow().state
    }

    /// Register the market-history queries of the `market_history` plugin.
    pub fn set_market_history_source(
        &self,
        source: Rc<dyn crate::database_api::MarketHistorySource>,
    ) {
        self.my.borrow_mut().market_history_source = Some(source);
    }

    /// Register a `database_api`'s subscription state for block notifications.
    pub(crate) fn register_subscriptions(
        &self,
        subs: &Rc<RefCell<crate::database_api::Subscriptions>>,
    ) {
        let mut my = self.my.borrow_mut();
        my.subscription_sinks.retain(|sink| sink.strong_count() > 0);
        my.subscription_sinks.push(Rc::downgrade(subs));
    }

    /// The live registered subscription states.
    pub(crate) fn subscription_sinks(
        &self,
    ) -> Vec<Rc<RefCell<crate::database_api::Subscriptions>>> {
        let mut my = self.my.borrow_mut();
        my.subscription_sinks.retain(|sink| sink.strong_count() > 0);
        my.subscription_sinks
            .iter()
            .filter_map(|sink| sink.upgrade())
            .collect()
    }

    /// Deliver the database's recorded notifications to every live
    /// `database_api` and `network_broadcast_api`, and to every active plugin.
    ///
    /// This is the single fan-out point that plays the role of the C++
    /// `database::{applied_block, new_objects, changed_objects,
    /// removed_objects, on_pending_transaction}` Boost signals. Consumers that
    /// need the applied operations read them through
    /// [`chain_core::database::Database::get_applied_operations_for_signal`],
    /// because `_apply_block` moves them to `last_applied_ops` before
    /// returning.
    pub fn dispatch_notifications(&self) {
        let Some(notifications) =
            self.with_chain_database_mut(|db| db.take_notifications())
        else {
            return;
        };
        if notifications.is_empty() {
            return;
        }

        // Plugins, in the C++ std::map order of their names.
        let plugins = self.my.borrow().plugins.active_plugins();
        for (name, plugin) in plugins {
            if let Err(error) = plugin.borrow_mut().on_notifications(&notifications) {
                elog!(
                    "Plugin ${name} failed handling a notification: ${e}",
                    ("name", name),
                    ("e", error.to_string())
                );
            }
        }

        // Live database_api subscription states.
        crate::database_api::DatabaseApi::dispatch_notification_slice(self, &notifications);

        // Live network_broadcast_api objects.
        let sinks = {
            let mut my = self.my.borrow_mut();
            my.network_broadcast_sinks.retain(|sink| sink.strong_count() > 0);
            my.network_broadcast_sinks
                .iter()
                .filter_map(std::rc::Weak::upgrade)
                .collect::<Vec<_>>()
        };
        for sink in sinks {
            for notification in &notifications {
                if let chain_core::db_notify::Notification::AppliedBlock(block) = notification {
                    if let Err(error) = sink.on_applied_block(block) {
                        elog!("network_broadcast_api failed handling a block: ${e}", ("e", error.to_string()));
                    }
                }
            }
        }
    }

    /// Register a `network_broadcast_api` for applied-block notifications.
    pub(crate) fn register_network_broadcast_api(
        &self,
        api: &Rc<crate::api::NetworkBroadcastApi>,
    ) {
        let mut my = self.my.borrow_mut();
        my.network_broadcast_sinks
            .retain(|sink| sink.strong_count() > 0);
        if my
            .network_broadcast_sinks
            .iter()
            .filter_map(std::rc::Weak::upgrade)
            .any(|existing| Rc::ptr_eq(&existing, api))
        {
            return;
        }
        my.network_broadcast_sinks.push(Rc::downgrade(api));
    }

    /// Install the witness plugin's block-production tick.
    pub fn set_block_production_tick(&self, tick: Rc<dyn Fn(&Application)>) {
        self.my.borrow_mut().block_production_tick = Some(tick);
    }

    /// Run one block-production iteration through the installed tick, if any.
    pub fn drive_block_production_once(&self) {
        let tick = self.my.borrow().block_production_tick.clone();
        if let Some(tick) = tick {
            tick(self);
        }
    }

    /// Drive one piece of the node's main loop: accept a connection, advance
    /// peer handshakes and I/O, run the production tick, and dispatch any
    /// notifications they recorded.
    ///
    /// Used by the `witness_node` driver and by `broadcast_transaction_synchronous`,
    /// which has to wait for a block without the main loop running.
    pub fn drive_one_step(&self) {
        let node = self.p2p_node();
        if let Some(node) = &node {
            let _ = node.accept_once();
            node.step();
        }
        self.drive_block_production_once();
        // Periodic plugin work (delayed_node's mainloop is the main user).
        let plugins = self.my.borrow().plugins.active_plugins();
        for (name, plugin) in plugins {
            if let Err(error) = plugin.borrow_mut().on_tick() {
                elog!(
                    "Plugin ${name} tick failed: ${e}",
                    ("name", name),
                    ("e", error.to_string())
                );
            }
        }
        self.dispatch_notifications();
    }

    /// The registered market-history queries, if the plugin registered them.
    pub fn market_history_source(
        &self,
    ) -> Option<Rc<dyn crate::database_api::MarketHistorySource>> {
        self.my.borrow().market_history_source.clone()
    }

    /// Register the elasticsearch plugin's account-history query.
    pub fn set_account_history_source(
        &self,
        source: Rc<dyn crate::database_api::AccountHistorySource>,
    ) {
        self.my.borrow_mut().account_history_source = Some(source);
    }

    /// The registered account-history source, if the plugin registered one.
    pub fn account_history_source(
        &self,
    ) -> Option<Rc<dyn crate::database_api::AccountHistorySource>> {
        self.my.borrow().account_history_source.clone()
    }

    /// Register the api_helper_indexes plugin's next-id queries.
    pub fn set_api_helper_indexes_source(
        &self,
        source: Rc<dyn crate::database_api::ApiHelperIndexesSource>,
    ) {
        self.my.borrow_mut().api_helper_indexes_source = Some(source);
    }

    /// The registered api_helper_indexes source, if any.
    pub fn api_helper_indexes_source(
        &self,
    ) -> Option<Rc<dyn crate::database_api::ApiHelperIndexesSource>> {
        self.my.borrow().api_helper_indexes_source.clone()
    }

    /// Register the grouped-orders plugin's API provider.
    pub fn set_orders_api_source(&self, source: Rc<dyn crate::api::OrdersApiSource>) {
        self.my.borrow_mut().orders_api_source = Some(source);
    }

    /// The registered grouped-orders provider, if any.
    pub fn orders_api_source(&self) -> Option<Rc<dyn crate::api::OrdersApiSource>> {
        self.my.borrow().orders_api_source.clone()
    }

    /// Register the custom-operations plugin's API provider.
    pub fn set_custom_operations_api_source(
        &self,
        source: Rc<dyn crate::api::CustomOperationsApiSource>,
    ) {
        self.my.borrow_mut().custom_operations_api_source = Some(source);
    }

    /// The registered custom-operations provider, if any.
    pub fn custom_operations_api_source(
        &self,
    ) -> Option<Rc<dyn crate::api::CustomOperationsApiSource>> {
        self.my.borrow().custom_operations_api_source.clone()
    }

    /// Register the debug-witness plugin's API provider.
    pub fn set_debug_api_source(&self, source: Rc<dyn crate::api::DebugApiSource>) {
        self.my.borrow_mut().debug_api_source = Some(source);
    }

    /// The registered debug API provider, if any.
    pub fn debug_api_source(&self) -> Option<Rc<dyn crate::api::DebugApiSource>> {
        self.my.borrow().debug_api_source.clone()
    }

    /// `set_program_options(command_line_options, configuration_file_options)`.
    pub fn set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        configuration_file_options: &mut OptionsDescription,
    ) {
        let default_opts = ApplicationOptions::get_default();
        let mut cfg = OptionsDescription::default();
        for option in application_config_options(&default_opts) {
            add_option(&mut cfg, option);
        }
        extend_options(configuration_file_options, &cfg);
        extend_options(command_line_options, configuration_file_options);

        for option in [
            OptionSpec::flag("replay-blockchain")
                .describe("Rebuild object graph by replaying all blocks without validation"),
            OptionSpec::flag("revalidate-blockchain")
                .describe("Rebuild object graph by replaying all blocks with full validation"),
            OptionSpec::flag("resync-blockchain")
                .describe("Delete all blocks and re-sync with network from scratch"),
            OptionSpec::flag("force-validate")
                .describe("Force validation of all transactions during normal operation"),
            OptionSpec::value("genesis-timestamp").describe(
                "Replace timestamp from genesis.json with current time plus this many seconds \
                 (experts only!)",
            ),
        ] {
            add_option(command_line_options, option);
        }

        let my = self.my.borrow();
        extend_options(command_line_options, my.plugins.command_line_options());
        extend_options(configuration_file_options, my.plugins.config_file_options());
    }

    /// `initialize(data_dir, options)`.
    pub fn initialize(
        &self,
        data_dir: &Path,
        options: OptionsMap,
    ) -> Result<(), ApplicationError> {
        ilog!("Initializing application");
        {
            let mut my = self.my.borrow_mut();
            if my.state != ApplicationState::Created {
                return Err(ApplicationError::invalid_state("created", my.state));
            }
            my.data_dir = data_dir.to_path_buf();
            my.options = options;
            my.setup_io_service()?;

            if my.options.count("force-validate") > 0 {
                ilog!("All transaction signatures will be validated");
                my.force_validate = true;
            }
            if let Some(enable) = my.options.get::<bool>("enable-subscribe-to-all")? {
                my.app_options.enable_subscribe_to_all = enable;
            }
            my.set_api_limit()?;

            if my.is_plugin_enabled("market_history") {
                my.app_options.has_market_history_plugin = true;
            } else {
                ilog!("Market history plugin is not enabled");
            }
            if my.is_plugin_enabled("api_helper_indexes") {
                my.app_options.has_api_helper_indexes_plugin = true;
            } else {
                ilog!("API helper indexes plugin is not enabled");
            }
            if let Some(info) = my.options.get::<String>("api-node-info")? {
                my.node_info = info;
            }
            my.load_api_access()?;
        }
        self.initialize_plugins()?;
        self.my.borrow_mut().state = ApplicationState::Initialized;
        ilog!("Done initializing application");
        Ok(())
    }

    /// `startup()`.
    ///
    /// Open the database, start the plugins, then the P2P node and the
    /// websocket servers (the last two are later waves).
    pub fn startup(&self) -> Result<(), ApplicationError> {
        {
            let mut my = self.my.borrow_mut();
            if my.state != ApplicationState::Initialized {
                return Err(ApplicationError::invalid_state("initialized", my.state));
            }
            ilog!("Starting up application");
            my.open_chain_database()?;
        }
        self.startup_plugins()?;
        // `application_impl::startup` calls `reset_p2p_node(_data_dir)` when
        // P2P is enabled and delayed_node is not active. The websocket servers
        // are started by the program's `Services` once the application is up.
        let options = self.my.borrow().options.clone();
        self.setup_p2p_node(&options)?;
        // The websocket/TLS servers are started by the host program's
        // `Services` (node-witness does this) so app-core stays transport
        // independent.
        self.my.borrow_mut().state = ApplicationState::Started;
        ilog!("Done starting up application");
        Ok(())
    }

    /// `application_impl::reset_p2p_node(data_dir)`: create the P2P node,
    /// load `data_dir/p2p`, install the application as its delegate, apply
    /// the seed/advertise/listen options, start it and sync from the head.
    ///
    /// Returns `None` when P2P is disabled (`enable-p2p-network = false` or
    /// the delayed_node plugin is enabled), as C++ `application_impl::startup`
    /// skips the call then.
    pub fn setup_p2p_node(
        &self,
        options: &OptionsMap,
    ) -> Result<Option<Node>, ApplicationError> {
        let enable_p2p_network = bool_option(options, "enable-p2p-network", true)?;
        if !enable_p2p_network || self.is_plugin_enabled("delayed_node") {
            self.set_p2p_node(None);
            return Ok(None);
        }

        let node = Node::new(P2P_USER_AGENT);
        node.set_io_pool(self.my.borrow().io_service.clone());
        node.load_configuration(&self.data_dir().join(P2P_DIRECTORY))
            .map_err(|error| ApplicationError::Assert(format!("load p2p node config: {error}")))?;
        node.set_node_delegate(Box::new(crate::p2p_delegate::AppNodeDelegate::new(
            self.handle(),
        )));

        let seeds = option_composing_strings(options, "seed-node")?;
        if !seeds.is_empty() {
            node.add_seed_nodes(&seeds);
        }

        if options.count("seed-nodes") > 0 {
            let seeds_text = options.value("seed-nodes").unwrap_or_default();
            let seeds_variant = json::from_string(seeds_text)?;
            let seeds: Vec<String> = fc_base::variant::FromVariant::from_variant(
                &seeds_variant,
                crate::config_util::GRAPHENE_MAX_NESTED_OBJECTS,
            )?;
            node.add_seed_nodes(&seeds);
        } else {
            let seeds: Vec<String> = SEED_NODES.iter().map(|seed| (*seed).to_string()).collect();
            node.add_seed_nodes(&seeds);
        }

        if options.count("p2p-advertise-peer-algorithm") > 0 {
            let algorithm = options
                .value("p2p-advertise-peer-algorithm")
                .ok_or_else(|| ApplicationError::Assert("missing advertise algorithm".to_string()))?
                .to_string();
            let list = if algorithm == "list" {
                option_composing_strings(options, "p2p-advertise-peer-endpoint")?
            } else if algorithm == "exclude_list" {
                option_composing_strings(options, "p2p-exclude-peer-endpoint")?
            } else {
                Vec::new()
            };
            node.set_advertise_algorithm(&algorithm, &list)
                .map_err(|error| ApplicationError::Assert(error.to_string()))?;
        }

        if let Some(endpoint) = endpoint_option(options, "p2p-endpoint")? {
            // The C++ passes wait_if_not_available = true.
            node.set_listen_endpoint(endpoint, true);
        }
        if let Some(endpoint) = endpoint_option(options, "p2p-inbound-endpoint")? {
            node.set_inbound_endpoint(endpoint);
        }
        if options.count("p2p-accept-incoming-connections") > 0 {
            let accept = bool_option(options, "p2p-accept-incoming-connections", true)?;
            node.set_accept_incoming_connections(accept);
        }
        if options.count("p2p-connect-to-new-peers") > 0 {
            let connect = bool_option(options, "p2p-connect-to-new-peers", true)?;
            node.set_connect_to_new_peers(connect);
        }

        node.listen_to_p2p_network()
            .map_err(|error| ApplicationError::Assert(error.to_string()))?;
        let listening_endpoint = node.get_actual_listening_endpoint();
        if listening_endpoint.port() != 0 {
            ilog!(
                "Configured p2p node to listen on ${ip}",
                ("ip", listening_endpoint.to_string())
            );
        } else {
            ilog!("Configured p2p node to not listen for incoming connections");
        }

        node.connect_to_p2p_network();

        // A test may start an application whose genesis created no objects at
        // all; in the real node the dynamic global property object exists.
        let head_block_id = self
            .with_chain_database(|db| {
                db.find_object(
                    chain_types::impl_ids::DynamicGlobalPropertyId::default().to_object_id(),
                )
                .and_then(|object| {
                    object
                        .as_any()
                        .downcast_ref::<chain_core::global::DynamicGlobalPropertyObject>()
                })
                .map(|dynamic| dynamic.head_block_id)
            })
            .flatten();
        if let Some(head_block_id) = head_block_id {
            node.sync_from(
                net_core::core_messages::ItemId::new(
                    net_core::core_messages::CoreMessageType::BlockMessage.value(),
                    head_block_id,
                ),
                &[],
            );
        }

        self.set_p2p_node(Some(node.clone()));
        Ok(Some(node))
    }

    /// `shutdown()`: stop everything in the reverse order of `startup`.
    ///
    /// Idempotent: a second call does nothing.
    pub fn shutdown(&self) -> Result<(), ApplicationError> {
        if self.my.borrow().state == ApplicationState::ShutDown {
            return Ok(());
        }
        ilog!("Shutting down application");
        // The websocket servers would be reset here.
        ilog!("Shutting down plugins");
        self.shutdown_plugins()?;
        if let Some(node) = self.my.borrow_mut().p2p_node.take() {
            node.close();
        }
        let mut my = self.my.borrow_mut();
        if let Some(mut database) = my.chain_db.take() {
            ilog!("Closing chain database");
            database.close(false)?;
        } else {
            ilog!("Chain database is not open");
        }
        my.io_service = None;
        if let Some(id) = my.job_dispatcher_id.take() {
            fc_base::async_job::clear_job_dispatcher_with_id(id);
        }
        my.state = ApplicationState::ShutDown;
        Ok(())
    }

    /// `set_api_limit()`: re-read the API limits from the options.
    pub fn set_api_limit(&self) -> Result<(), ApplicationError> {
        self.my.borrow_mut().set_api_limit()
    }

    /// `get_plugin(name)`.
    pub fn get_plugin(&self, name: &str) -> Option<PluginPtr> {
        self.my.borrow().plugins.active(name)
    }

    /// `get_plugin<PluginType>(name)`: run `f` with the typed plugin.
    ///
    /// The C++ returns a `shared_ptr` cast to the type; a Rust trait object
    /// cannot be cast to another `Rc`, so this lends the typed value instead.
    pub fn with_plugin_as<T: AbstractPlugin + 'static + ::std::any::Any, R>(
        &self,
        name: &str,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R, ApplicationError> {
        let plugin = self
            .get_plugin(name)
            .ok_or_else(|| ApplicationError::UnknownPlugin(name.to_string()))?;
        let mut borrowed = plugin.borrow_mut();
        let typed = borrowed
            .as_any_mut()
            .downcast_mut::<T>()
            .ok_or_else(|| ApplicationError::assert(format!("Unable to load plugin '{name}'")))?;
        Ok(f(typed))
    }

    /// `is_plugin_enabled(name)`.
    pub fn is_plugin_enabled(&self, name: &str) -> bool {
        self.my.borrow().plugins.is_enabled(name)
    }

    /// `enable_plugin(name)`.
    pub fn enable_plugin(&self, name: &str) -> Result<(), ApplicationError> {
        self.my.borrow_mut().plugins.enable(name)?;
        Ok(())
    }

    /// `register_plugin<PluginType>(auto_load)`: register a plugin instance.
    ///
    /// Collects the plugin's options and, with `auto_load`, enables it.
    pub fn register_plugin(
        &self,
        plugin: Box<dyn AbstractPlugin>,
        auto_load: bool,
    ) -> Result<PluginPtr, ApplicationError> {
        let pointer = self
            .my
            .borrow_mut()
            .plugins
            .register(plugin, auto_load)?;
        Ok(pointer)
    }

    /// `add_available_plugin(p)`: register without collecting options.
    pub fn add_available_plugin(&self, plugin: Box<dyn AbstractPlugin>) -> PluginPtr {
        self.my.borrow_mut().plugins.add_available(plugin)
    }

    /// `get_api_access_info(username)`.
    pub fn get_api_access_info(&self, username: &str) -> Option<ApiAccessInfo> {
        let my = self.my.borrow();
        my.api_access
            .permission_map
            .get(username)
            .or_else(|| my.api_access.permission_map.get("*"))
            .cloned()
    }

    /// `set_api_access_info(username, permissions)`.
    pub fn set_api_access_info(&self, username: &str, permissions: ApiAccessInfo) {
        self.my
            .borrow_mut()
            .api_access
            .permission_map
            .insert(username.to_string(), permissions);
    }

    /// `p2p_node()`: the P2P node, once a program set one.
    ///
    /// The C++ creates it in `reset_p2p_node` during startup; that wiring (and
    /// the node delegate) is a later wave, so a program installs the node.
    pub fn p2p_node(&self) -> Option<Node> {
        self.my.borrow().p2p_node.clone()
    }

    /// Install (or clear) the P2P node.
    pub fn set_p2p_node(&self, node: Option<Node>) {
        self.my.borrow_mut().p2p_node = node;
    }

    /// `reset_p2p_node`: create a node with this user agent and install it.
    ///
    /// The C++ also gives it the node delegate and the listen/connect
    /// configuration; both need the P2P wave.
    pub fn reset_p2p_node(&self, user_agent: &str) -> Node {
        let node = Node::new(user_agent);
        self.set_p2p_node(Some(node.clone()));
        node
    }

    /// `set_block_production(producing_blocks)`.
    pub fn set_block_production(&self, producing_blocks: bool) {
        self.my.borrow_mut().is_block_producer = producing_blocks;
    }

    /// Whether block production is enabled.
    pub fn is_block_production(&self) -> bool {
        self.my.borrow().is_block_producer
    }

    /// Whether `--force-validate` was given.
    pub fn is_force_validate(&self) -> bool {
        self.my.borrow().force_validate
    }

    /// `is_finished_syncing()`.
    pub fn is_finished_syncing(&self) -> bool {
        self.my.borrow().is_finished_syncing
    }

    /// Mark syncing finished, as `handle_block` does.
    pub fn set_finished_syncing(&self, finished: bool) {
        self.my.borrow_mut().is_finished_syncing = finished;
    }

    /// `get_options()`: the options collected so far.
    pub fn get_options(&self) -> ApplicationOptions {
        self.my.borrow().app_options
    }

    /// `get_node_info()`.
    pub fn get_node_info(&self) -> String {
        self.my.borrow().node_info.clone()
    }

    /// The data directory.
    pub fn data_dir(&self) -> PathBuf {
        self.my.borrow().data_dir.clone()
    }

    /// Run `f` with the chain database, if there is one.
    pub fn with_chain_database<R>(&self, f: impl FnOnce(&Database) -> R) -> Option<R> {
        let my = self.my.borrow();
        my.chain_db.as_ref().map(f)
    }

    /// Run `f` with the chain database mutably, if there is one.
    ///
    /// Used by the APIs that validate or push a transaction and by tests that
    /// set up state. `f` must not call back into the application: the
    /// application handle is borrowed mutably for the call.
    pub fn with_chain_database_mut<R>(&self, f: impl FnOnce(&mut Database) -> R) -> Option<R> {
        let mut my = self.my.borrow_mut();
        my.chain_db.as_mut().map(f)
    }

    /// Whether a chain database handle exists (it exists from construction
    /// until shutdown).
    pub fn has_chain_database(&self) -> bool {
        self.my.borrow().chain_db.is_some()
    }

    /// The IO worker pool size, once `initialize` set it up.
    pub fn io_threads(&self) -> Option<usize> {
        self.my.borrow().io_service.as_ref().map(|pool| pool.threads())
    }

    /// The shared `io-threads` worker pool, once `initialize` set it up.
    ///
    /// Plugins use this to post data-only blocking work (HTTP sends, snapshot
    /// file writes) and drain the completions from their `on_tick` handlers.
    pub fn io_pool(&self) -> Option<Arc<WorkerPool>> {
        self.my.borrow().io_service.clone()
    }

    /// Post an independent job to the `io-threads` worker pool. Returns
    /// `false` when no pool was configured (the work is not run).
    pub fn post_io_job<F>(&self, job: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        if let Some(pool) = self.my.borrow().io_service.as_ref() {
            pool.post(job);
            true
        } else {
            false
        }
    }

    /// Install the genesis loader that a fresh database needs.
    pub fn set_genesis_loader(&self, loader: GenesisLoader) {
        self.my.borrow_mut().genesis_loader = Some(loader);
    }

    /// Which embedded-genesis variant the loader uses (default: full).
    pub fn set_egenesis_kind(&self, kind: EgenesisKind) {
        self.my.borrow_mut().egenesis_kind = kind;
    }

    /// `initialize_genesis_state()`: the genesis from `genesis-json` or the
    /// embedded genesis, with the debug modifications applied.
    pub fn initialize_genesis_state(&self) -> Result<GenesisState, ApplicationError> {
        let my = self.my.borrow();
        ilog!("Initializing database...");
        if let Some(path) = my.options.get::<PathBuf>("genesis-json")? {
            let genesis_str = std::fs::read_to_string(&path)?;
            let variant = json::from_string(&genesis_str)?;
            let mut genesis = GenesisState::from_variant(&variant, 20)?;
            let mut modified_genesis = false;

            if let Some(offset) = my.options.get::<u32>("genesis-timestamp")? {
                let interval = u32::from(genesis.initial_parameters.block_interval);
                if interval == 0 {
                    return Err(ApplicationError::assert(
                        "genesis block interval is zero",
                    ));
                }
                let mut timestamp = TimePointSec::from(TimePoint::now()) + interval + offset;
                timestamp -= timestamp.sec_since_epoch() % interval;
                genesis.initial_timestamp = chain_core::helpers::TimePointSec(timestamp);
                modified_genesis = true;
                ilog!(
                    "Used genesis timestamp:  ${timestamp} (PLEASE RECORD THIS)",
                    ("timestamp", timestamp.to_iso_string())
                );
            }
            if let Some(init_key) = my.options.get::<String>("dbg-init-key")? {
                if (genesis.initial_witness_candidates.len() as u64)
                    < genesis.initial_active_witnesses
                {
                    return Err(ApplicationError::assert(
                        "initial_active_witnesses is larger than the number of candidates",
                    ));
                }
                genesis
                    .override_witness_signing_keys(&init_key)
                    .map_err(|error| ApplicationError::assert(error.to_string()))?;
                modified_genesis = true;
                ilog!(
                    "Set init witness key to ${init_key}",
                    ("init_key", init_key)
                );
            }
            let hash_text = if modified_genesis {
                wlog!(
                    "WARNING:  GENESIS WAS MODIFIED, YOUR CHAIN ID MAY BE DIFFERENT"
                );
                format!("{genesis_str}BOGUS")
            } else {
                genesis_str
            };
            genesis.initial_chain_id =
                ChainIdType::from_bytes(*Sha256::hash(hash_text.as_bytes()).as_bytes());
            Ok(genesis)
        } else {
            let egenesis_json = egenesis::compute_egenesis_json(my.egenesis_kind);
            if egenesis_json.is_empty() {
                return Err(ApplicationError::assert("egenesis_json is empty"));
            }
            if egenesis::get_egenesis_json_hash(my.egenesis_kind)
                != Sha256::hash(egenesis_json.as_bytes())
            {
                return Err(ApplicationError::assert(
                    "egenesis JSON hash does not match",
                ));
            }
            let variant = json::from_string(&egenesis_json)?;
            let mut genesis = GenesisState::from_variant(&variant, 20)?;
            genesis.initial_chain_id =
                ChainIdType::from_bytes(*Sha256::hash(egenesis_json.as_bytes()).as_bytes());
            Ok(genesis)
        }
    }

    /// The active plugin names, in lifecycle order.
    pub fn active_plugin_names(&self) -> Vec<String> {
        self.my.borrow().plugins.active_names()
    }

    /// The registered plugin names.
    pub fn available_plugin_names(&self) -> Vec<String> {
        self.my.borrow().plugins.available_names()
    }

    /// `initialize_plugins()`.
    fn initialize_plugins(&self) -> Result<(), ApplicationError> {
        let (plugins, options) = {
            let my = self.my.borrow();
            (my.plugins.active_plugins(), my.options.clone())
        };
        for (name, plugin) in plugins {
            ilog!("Initializing plugin ${name}", ("name", name.clone()));
            plugin
                .borrow_mut()
                .plugin_initialize(&options)
                .map_err(ApplicationError::Plugin)?;
            ilog!("Initialized plugin ${name}", ("name", name));
        }
        Ok(())
    }

    /// `startup_plugins()`.
    fn startup_plugins(&self) -> Result<(), ApplicationError> {
        let plugins = self.my.borrow().plugins.active_plugins();
        for (name, plugin) in plugins {
            ilog!("Starting plugin ${name}", ("name", name.clone()));
            plugin
                .borrow_mut()
                .plugin_startup()
                .map_err(ApplicationError::Plugin)?;
            ilog!("Started plugin ${name}", ("name", name));
        }
        Ok(())
    }

    /// `shutdown_plugins()`.
    fn shutdown_plugins(&self) -> Result<(), ApplicationError> {
        let plugins = self.my.borrow().plugins.active_plugins();
        for (name, plugin) in plugins {
            ilog!("Stopping plugin ${name}", ("name", name.clone()));
            plugin
                .borrow_mut()
                .plugin_shutdown()
                .map_err(ApplicationError::Plugin)?;
            ilog!("Stopped plugin ${name}", ("name", name));
        }
        Ok(())
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        // The C++ destructor calls shutdown(). Run it while the handle is
        // still strong, so plugins can still reach the application.
        if Rc::strong_count(&self.my) == 1 {
            if let Err(error) = self.shutdown() {
                elog!("Error shutting down application: ${e}", ("e", error.to_string()));
            }
        }
    }
}

/// The options that `application::set_program_options` puts in the config
/// file (and, copied, on the command line).
fn application_config_options(defaults: &ApplicationOptions) -> Vec<OptionSpec> {
    let mut options = vec![
        OptionSpec::value("enable-p2p-network")
            .implicit_value("true")
            .describe(
                "Whether to enable P2P network (default: true). Note: if delayed_node plugin is \
                 enabled, this option will be ignored and P2P network will always be disabled.",
            ),
        OptionSpec::value("p2p-accept-incoming-connections")
            .implicit_value("true")
            .describe("Whether to accept incoming P2P connections (default: true)"),
        OptionSpec::value("p2p-endpoint").describe(
            "The endpoint (local IP address:port) on which the node will listen for P2P \
             connections. Specify 0.0.0.0 as address to listen on all IP addresses",
        ),
        OptionSpec::value("p2p-inbound-endpoint").describe(
            "The endpoint (external IP address:port) that other P2P peers should connect to. \
             If the address is unknown or dynamic, specify 0.0.0.0",
        ),
        OptionSpec::value("p2p-connect-to-new-peers")
            .implicit_value("true")
            .describe(
                "Whether the node will connect to new P2P peers advertised by other peers \
                 (default: true)",
            ),
        OptionSpec::value("p2p-advertise-peer-algorithm")
            .implicit_value("all")
            .describe(
                "Determines which P2P peers are advertised in response to address requests from \
                 other peers. Algorithms: 'all', 'nothing', 'list', exclude_list'. (default: all)",
            ),
        OptionSpec::value("p2p-advertise-peer-endpoint").describe(
            "The endpoint (IP address:port) of the P2P peer to advertise, only takes effect when \
             algorithm is 'list' (may specify multiple times)",
        ),
        OptionSpec::value("p2p-exclude-peer-endpoint").describe(
            "The endpoint (IP address:port) of the P2P peer to not advertise, only takes effect \
             when algorithm is 'exclude_list' (may specify multiple times)",
        ),
        OptionSpec::value("seed-node")
            .short('s')
            .describe(
                "The endpoint (IP address:port) of the P2P peer to connect to on startup \
                 (may specify multiple times)",
            ),
        OptionSpec::value("seed-nodes")
            .describe("JSON array of P2P peers to connect to on startup"),
        OptionSpec::value("checkpoint")
            .short('c')
            .describe("Pairs of [BLOCK_NUM,BLOCK_ID] that should be enforced as checkpoints."),
        OptionSpec::value("rpc-endpoint")
            .implicit_value("127.0.0.1:8090")
            .describe("Endpoint for websocket RPC to listen on"),
        OptionSpec::value("rpc-tls-endpoint")
            .implicit_value("127.0.0.1:8089")
            .describe("Endpoint for TLS websocket RPC to listen on"),
        OptionSpec::value("server-pem")
            .short('p')
            .implicit_value("server.pem")
            .describe("The TLS certificate file for this server"),
        OptionSpec::value("server-pem-password")
            .short('P')
            .implicit_value("")
            .describe("Password for this certificate"),
        OptionSpec::value("proxy-forwarded-for-header")
            .implicit_value("X-Forwarded-For-Client")
            .describe(
                "A HTTP header similar to X-Forwarded-For (XFF), used by the RPC server to \
                 extract clients' address info, usually added by a trusted reverse proxy",
            ),
        OptionSpec::value("genesis-json").describe("File to read Genesis State from"),
        OptionSpec::value("dbg-init-key").describe(
            "Block signing key to use for init witnesses, overrides genesis file, for debug",
        ),
        OptionSpec::value("api-node-info").describe(
            "A string defined by the node operator, which can be retrieved via the \
             login_api::get_info API",
        ),
        OptionSpec::value("api-access").describe("JSON file specifying API permissions"),
        OptionSpec::value("io-threads")
            .implicit_value("0")
            .describe("Number of IO threads, default to 0 for auto-configuration"),
        OptionSpec::value("enable-subscribe-to-all")
            .implicit_value("true")
            .describe(
                "Whether allow API clients to subscribe to universal object creation and \
                 removal events",
            ),
        OptionSpec::value("enable-standby-votes-tracking")
            .implicit_value("true")
            .describe(
                "Whether to enable tracking of votes of standby witnesses and committee \
                 members. Set it to true to provide accurate data to API clients, set to false \
                 for slightly better performance.",
            ),
    ];
    options.extend(api_limit_option_specs(defaults));
    options
}

/// `detail::create_example_genesis()`: a genesis with `init0..initN` and
/// "nathan" holding all stake. The genesis tools use it when no genesis file
/// is supplied.
pub fn create_example_genesis() -> GenesisState {
    let secret = platform_crypto::sha256::Sha256::digest(b"nathan");
    let nathan_key = platform_crypto::ecc::PrivateKey::from_bytes(&secret)
        .expect("sha256(\"nathan\") is a valid secp256k1 secret");
    let nathan_public = PublicKeyType::new(fc_crypto::ecc::PublicKeyData::new(
        nathan_key.get_public_key().serialize(),
    ));
    // The C++ logs the WIF of this well-known key.
    let _wif = util_misc::key_conversion::key_to_wif(&secret);

    let mut initial_state = GenesisState::default();
    *initial_state.initial_parameters.get_mutable_fees() = FeeSchedule::get_default();
    initial_state.initial_active_witnesses =
        u64::from(protocol::types::config::DEFAULT_MIN_WITNESS_COUNT);
    let interval = u32::from(initial_state.initial_parameters.block_interval);
    let mut timestamp = TimePointSec::from(TimePoint::now());
    timestamp -= timestamp.sec_since_epoch() % interval;
    initial_state.initial_timestamp = chain_core::helpers::TimePointSec(timestamp);

    let mut i = 0u64;
    while i < initial_state.initial_active_witnesses {
        let name = format!("init{i}");
        initial_state.initial_accounts.push(InitialAccount::new(
            name.clone(),
            nathan_public,
            nathan_public,
            true,
        ));
        initial_state
            .initial_committee_candidates
            .push(InitialCommitteeMember {
                owner_name: name.clone(),
            });
        initial_state
            .initial_witness_candidates
            .push(InitialWitness {
                owner_name: name,
                block_signing_key: nathan_public,
            });
        i += 1;
    }

    initial_state.initial_accounts.push(InitialAccount::new(
        "nathan".to_string(),
        nathan_public,
        PublicKeyType::default(),
        false,
    ));
    initial_state.initial_balances.push(InitialBalance {
        owner: nathan_public.to_address(),
        asset_symbol: protocol::types::config::SYMBOL.to_string(),
        amount: ShareType::new(protocol::types::config::MAX_SHARE_SUPPLY),
    });
    initial_state.initial_chain_id = ChainIdType::hash(b"BOGUS");
    initial_state
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::any::Any;
    use std::cell::RefCell as StdRefCell;

    use crate::plugin::{AbstractPlugin, Plugin, ApplicationHandle};

    #[test]
    fn create_example_genesis_has_the_cpp_shape() {
        let genesis = create_example_genesis();
        assert_eq!(genesis.initial_active_witnesses, 11);
        assert_eq!(genesis.initial_accounts.len(), 12); // init0..init10 + nathan
        assert_eq!(genesis.initial_witness_candidates.len(), 11);
        assert_eq!(genesis.initial_committee_candidates.len(), 11);
        assert_eq!(genesis.initial_balances.len(), 1);
        let balance = &genesis.initial_balances[0];
        assert_eq!(balance.asset_symbol, "BTS");
        assert_eq!(
            balance.amount.get(),
            protocol::types::config::MAX_SHARE_SUPPLY
        );
        let interval = u64::from(genesis.initial_parameters.block_interval);
        assert_eq!(
            u64::from(genesis.initial_timestamp.sec_since_epoch()) % interval,
            0
        );
        assert_eq!(genesis.initial_chain_id, ChainIdType::hash(b"BOGUS"));
        assert!(genesis.initial_accounts.iter().any(|a| a.name == "nathan"));
        assert!(genesis.initial_accounts.iter().any(|a| a.name == "init0"));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "app-core-application-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An application with a genesis loader that opens an empty database.
    fn openable_application(name: &str) -> (Application, PathBuf) {
        let dir = temp_dir(name);
        let app = Application::new();
        app.set_genesis_loader(Box::new(|_database| Ok(())));
        (app, dir)
    }

    struct RecordingPlugin {
        base: Plugin,
        name: String,
        log: Rc<StdRefCell<Vec<String>>>,
    }

    impl RecordingPlugin {
        fn new(app: &Application, name: &str, log: Rc<StdRefCell<Vec<String>>>) -> Self {
            RecordingPlugin {
                base: Plugin::new(ApplicationHandle::new(app)),
                name: name.to_string(),
                log,
            }
        }
    }

    impl AbstractPlugin for RecordingPlugin {
        fn plugin_name(&self) -> String {
            self.name.clone()
        }
        fn plugin_description(&self) -> String {
            format!("the {} plugin", self.name)
        }
        fn app(&self) -> Application {
            self.base.app()
        }
        fn plugin_initialize(&mut self, _options: &OptionsMap) -> Result<(), PluginError> {
            self.log.borrow_mut().push(format!("{}:initialize", self.name));
            Ok(())
        }
        fn plugin_startup(&mut self) -> Result<(), PluginError> {
            self.log.borrow_mut().push(format!("{}:startup", self.name));
            Ok(())
        }
        fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
            self.log.borrow_mut().push(format!("{}:shutdown", self.name));
            Ok(())
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn option_defaults_match_the_cpp() {
        let options = ApplicationOptions::get_default();
        assert!(!options.enable_subscribe_to_all);
        assert_eq!(options.api_limit_get_account_history, 100);
        assert_eq!(options.api_limit_get_market_history, 200);
        assert_eq!(options.api_limit_get_full_accounts, 50);
        assert_eq!(options.api_limit_get_full_accounts_lists, 500);
        assert_eq!(options.api_limit_lookup_accounts, 1000);
        assert_eq!(options.api_limit_get_limit_orders, 300);
        assert_eq!(options.api_limit_get_order_book, 50);
        assert_eq!(options.api_limit_get_tickets, 101);
    }

    #[test]
    fn option_registration() {
        let app = Application::new();
        let mut cli = OptionsDescription::new("BitShares Witness Node");
        let mut cfg = OptionsDescription::new("BitShares Witness Node");
        app.set_program_options(&mut cli, &mut cfg);

        let cfg_names: Vec<&str> = cfg.options().iter().map(OptionSpec::name).collect();
        for expected in [
            "rpc-endpoint",
            "p2p-endpoint",
            "api-access",
            "io-threads",
            "enable-standby-votes-tracking",
            "api-limit-get-account-history",
            "api-limit-get-storage-info",
        ] {
            assert!(cfg_names.contains(&expected), "{expected} should be a config option");
        }
        // The API limits carry their C++ defaults.
        let account_history = cfg
            .options()
            .iter()
            .find(|option| option.name() == "api-limit-get-account-history")
            .unwrap();
        assert_eq!(account_history.default_value_text(), Some("100"));
        // rpc-endpoint has an implicit value, not a default.
        let rpc = cfg
            .options()
            .iter()
            .find(|option| option.name() == "rpc-endpoint")
            .unwrap();
        assert_eq!(rpc.implicit_value_text(), Some("127.0.0.1:8090"));
        assert_eq!(rpc.default_value_text(), None);
        // The short names survive.
        assert_eq!(
            cfg.options()
                .iter()
                .find(|option| option.name() == "seed-node")
                .unwrap()
                .short_name(),
            Some('s')
        );

        let cli_names: Vec<&str> = cli.options().iter().map(OptionSpec::name).collect();
        // Every config option is also on the command line...
        for name in &cfg_names {
            assert!(cli_names.contains(name), "{name} should be a CLI option");
        }
        // ...plus the CLI-only ones.
        for expected in [
            "replay-blockchain",
            "revalidate-blockchain",
            "resync-blockchain",
            "force-validate",
            "genesis-timestamp",
        ] {
            assert!(cli_names.contains(&expected), "{expected} should be a CLI option");
            assert!(!cfg_names.contains(&expected), "{expected} is CLI-only");
        }
    }

    #[test]
    fn plugin_option_registration() {
        let app = Application::new();
        struct OptionPlugin {
            base: Plugin,
        }
        impl AbstractPlugin for OptionPlugin {
            fn plugin_name(&self) -> String {
                "option_plugin".to_string()
            }
            fn plugin_description(&self) -> String {
                "declares options".to_string()
            }
            fn app(&self) -> Application {
                self.base.app()
            }
            fn plugin_set_program_options(
                &self,
                cli: &mut OptionsDescription,
                cfg: &mut OptionsDescription,
            ) {
                add_option(cli, OptionSpec::value("plugin-cli-option"));
                add_option(cfg, OptionSpec::value("plugin-cfg-option"));
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }
        app.register_plugin(
            Box::new(OptionPlugin {
                base: Plugin::new(ApplicationHandle::new(&app)),
            }),
            false,
        )
        .unwrap();

        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let cli_names: Vec<&str> = cli.options().iter().map(OptionSpec::name).collect();
        let cfg_names: Vec<&str> = cfg.options().iter().map(OptionSpec::name).collect();
        assert!(cli_names.contains(&"plugin-cli-option"));
        assert!(cfg_names.contains(&"plugin-cfg-option"));
        assert!(cfg_names.contains(&"plugin-cfg-header-option_plugin"));
        // The plugin's config options are not copied to the command line,
        // matching the C++ order of `add()` calls.
        assert!(!cli_names.contains(&"plugin-cfg-option"));
    }

    #[test]
    fn plugin_lifecycle_order() {
        let (app, dir) = openable_application("lifecycle");
        let log = Rc::new(StdRefCell::new(Vec::new()));
        for name in ["charlie", "alpha", "bravo"] {
            app.register_plugin(
                Box::new(RecordingPlugin::new(&app, name, log.clone())),
                false,
            )
            .unwrap();
        }
        for name in ["charlie", "alpha", "bravo"] {
            app.enable_plugin(name).unwrap();
        }

        app.initialize(&dir, OptionsMap::new()).unwrap();
        assert_eq!(
            *log.borrow(),
            vec![
                "alpha:initialize".to_string(),
                "bravo:initialize".to_string(),
                "charlie:initialize".to_string(),
            ]
        );
        app.startup().unwrap();
        assert_eq!(
            &log.borrow()[3..],
            &[
                "alpha:startup".to_string(),
                "bravo:startup".to_string(),
                "charlie:startup".to_string(),
            ]
        );
        app.shutdown().unwrap();
        assert_eq!(
            &log.borrow()[6..],
            &[
                "alpha:shutdown".to_string(),
                "bravo:shutdown".to_string(),
                "charlie:shutdown".to_string(),
            ]
        );
    }

    #[test]
    fn startup_and_shutdown_state_transitions() {
        let (app, dir) = openable_application("states");
        assert_eq!(app.state(), ApplicationState::Created);
        assert!(matches!(
            app.startup(),
            Err(ApplicationError::InvalidState {
                expected: "initialized",
                actual: ApplicationState::Created
            })
        ));

        app.initialize(&dir, OptionsMap::new()).unwrap();
        assert_eq!(app.state(), ApplicationState::Initialized);
        assert!(matches!(
            app.initialize(&dir, OptionsMap::new()),
            Err(ApplicationError::InvalidState {
                expected: "created",
                actual: ApplicationState::Initialized
            })
        ));
        assert!(app.has_chain_database());
        // Not opened yet.
        assert_eq!(
            app.with_chain_database(|database| database.is_opened()),
            Some(false)
        );

        app.startup().unwrap();
        assert_eq!(app.state(), ApplicationState::Started);
        assert!(matches!(
            app.startup(),
            Err(ApplicationError::InvalidState {
                expected: "initialized",
                actual: ApplicationState::Started
            })
        ));
        assert_eq!(
            app.with_chain_database(|database| database.is_opened()),
            Some(true)
        );

        app.shutdown().unwrap();
        assert_eq!(app.state(), ApplicationState::ShutDown);
        assert!(!app.has_chain_database());
        // Idempotent.
        app.shutdown().unwrap();
        assert_eq!(app.state(), ApplicationState::ShutDown);
    }

    #[test]
    fn startup_without_genesis_loader_fails_on_a_fresh_database() {
        let dir = temp_dir("no-loader");
        let app = Application::new();
        app.initialize(&dir, OptionsMap::new()).unwrap();
        let result = app.startup();
        assert!(matches!(result, Err(ApplicationError::Chain(_))));
        app.shutdown().unwrap();
    }

    #[test]
    fn access_control_defaults_and_overrides() {
        let (app, dir) = openable_application("access");
        // Before initialize there is no policy.
        assert!(app.get_api_access_info("alice").is_none());

        app.initialize(&dir, OptionsMap::new()).unwrap();
        let wildcard = app.get_api_access_info("alice").unwrap();
        assert_eq!(wildcard.password_hash_b64, "*");
        assert_eq!(wildcard.password_salt_b64, "*");
        assert!(wildcard.allowed_apis.contains("database_api"));
        assert!(wildcard.allowed_apis.contains("network_broadcast_api"));
        assert!(wildcard.allowed_apis.contains("history_api"));
        assert!(wildcard.allowed_apis.contains("orders_api"));
        assert!(wildcard.allowed_apis.contains("custom_operations_api"));
        // The C++ default does not grant block, asset, crypto, network_node
        // or debug APIs.
        assert!(!wildcard.allowed_apis.contains("block_api"));
        assert!(!wildcard.allowed_apis.contains("asset_api"));
        assert!(!wildcard.allowed_apis.contains("crypto_api"));
        assert!(!wildcard.allowed_apis.contains("network_node_api"));
        assert!(!wildcard.allowed_apis.contains("debug_api"));

        let mut alice = ApiAccessInfo::with_credentials("hash", "salt");
        alice.allowed_apis.insert("database_api".to_string());
        app.set_api_access_info("alice", alice.clone());
        assert_eq!(app.get_api_access_info("alice"), Some(alice));
        // Other users still get the wildcard entry.
        assert_eq!(app.get_api_access_info("bob"), Some(wildcard));
    }

    #[test]
    fn api_access_file_is_loaded() {
        let dir = temp_dir("api-access-file");
        let access_path = dir.join("api-access.json");
        std::fs::write(
            &access_path,
            "{\"permission_map\":{\"alice\":{\"password_hash_b64\":\"hash\",\
             \"password_salt_b64\":\"salt\",\"allowed_apis\":[\"database_api\",\"history_api\"]}}}",
        )
        .unwrap();
        std::fs::write(
            dir.join("config.ini"),
            format!("api-access = {}\n", access_path.display()),
        )
        .unwrap();

        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();

        let alice = app.get_api_access_info("alice").unwrap();
        assert_eq!(alice.password_hash_b64, "hash");
        assert_eq!(alice.password_salt_b64, "salt");
        assert_eq!(
            alice.allowed_apis,
            BTreeSet::from(["database_api".to_string(), "history_api".to_string()])
        );
        // No wildcard entry in the file.
        assert!(app.get_api_access_info("bob").is_none());
    }

    #[test]
    fn api_limits_are_read_from_options() {
        let dir = temp_dir("api-limits");
        std::fs::write(
            dir.join("config.ini"),
            "api-limit-get-account-history = 7\napi-limit-get-order-book = 9\n",
        )
        .unwrap();
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();
        let app_options = app.get_options();
        assert_eq!(app_options.api_limit_get_account_history, 7);
        assert_eq!(app_options.api_limit_get_order_book, 9);
        // Untouched limits keep their defaults.
        assert_eq!(app_options.api_limit_get_market_history, 200);
    }

    #[test]
    fn io_threads_defaults_to_the_cpp_auto_pool() {
        let dir = temp_dir("io-threads-default");
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();
        assert_eq!(
            app.io_threads(),
            Some(usize::from(platform_net::asio::default_num_threads()))
        );
    }

    #[test]
    fn io_threads_option_creates_a_pool() {
        let dir = temp_dir("io-threads");
        std::fs::write(dir.join("config.ini"), "io-threads = 2\n").unwrap();
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();
        assert_eq!(app.io_threads(), Some(2));
        let (sender, receiver) = std::sync::mpsc::channel();
        assert!(app.post_io_job(move || {
            sender.send(std::thread::current().name().map(str::to_string)).unwrap();
        }));
        let name = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("io worker ran the job");
        assert!(name.as_ref().is_some_and(|n| n.starts_with("fc-worker-")), "{name:?}");
    }

    #[test]
    fn genesis_state_from_json_and_its_chain_id() {
        let dir = temp_dir("genesis-json");
        let genesis_path = dir.join("genesis.json");
        let text = "{}";
        std::fs::write(&genesis_path, text).unwrap();
        std::fs::write(
            dir.join("config.ini"),
            format!("genesis-json = {}\n", genesis_path.display()),
        )
        .unwrap();

        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();

        let genesis = app.initialize_genesis_state().unwrap();
        assert_eq!(
            genesis.initial_chain_id,
            ChainIdType::from_bytes(*Sha256::hash(text.as_bytes()).as_bytes())
        );

        // A modified genesis hashes the text with the C++ "BOGUS" suffix.
        let modified_app = Application::new();
        std::fs::write(
            dir.join("config.ini"),
            format!(
                "genesis-json = {}\ngenesis-timestamp = 10\n",
                genesis_path.display()
            ),
        )
        .unwrap();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        modified_app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        config_util::load_configuration_options(&dir, &cfg, &mut options).unwrap();
        modified_app.initialize(&dir, options).unwrap();
        let modified = modified_app.initialize_genesis_state().unwrap();
        assert_ne!(
            modified.initial_chain_id,
            ChainIdType::from_bytes(*Sha256::hash(text.as_bytes()).as_bytes())
        );
        assert_eq!(
            modified.initial_chain_id,
            ChainIdType::from_bytes(
                *Sha256::hash(format!("{text}BOGUS").as_bytes()).as_bytes()
            )
        );
    }

    #[test]
    fn genesis_variant_conversions_round_trip() {
        let mut info = ApiAccessInfo::with_credentials("h", "s");
        info.allowed_apis.insert("database_api".to_string());
        let mut access = ApiAccess::default();
        access.permission_map.insert("alice".to_string(), info);
        let variant = access.to_variant(20).unwrap();
        assert_eq!(ApiAccess::from_variant(&variant, 20).unwrap(), access);
        let permissions = variant
            .get_object()
            .unwrap()
            .get("permission_map")
            .unwrap()
            .get_array()
            .unwrap();
        assert_eq!(permissions.len(), 1);
        let pair = permissions[0].get_array().unwrap();
        assert_eq!(pair[0].as_string().unwrap(), "alice");

        let options = ApplicationOptions::get_default();
        let variant = options.to_variant(3).unwrap();
        assert_eq!(ApplicationOptions::from_variant(&variant, 3).unwrap(), options);
    }
}
