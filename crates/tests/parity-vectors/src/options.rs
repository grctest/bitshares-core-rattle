//! Program options, port of `tests/common/program_options_util.hpp` and the
//! pure part of `database_fixture_base::init_options`.
//!
//! The C++ uses `boost::program_options::variables_map` and a helper that only
//! inserts a value when the option is not already set:
//!
//! ```cpp
//! template<typename T>
//! static void set_option( variables_map& options, const std::string& name, const T& value ) {
//!    options.emplace( name, boost::program_options::variable_value( value, false ) );
//! }
//! ```
//!
//! [`OptionsMap`] is that map without Boost: a name to [`OptionValue`] map
//! with the same insert-if-absent [`set_option`](OptionsMap::set_option).
//! [`fixture_options`] ports the option settings of `init_options` that do not
//! register a plugin, including every test-specific override and the
//! `seed-nodes` default. Options that exist only to configure a plugin
//! (elasticsearch, account history, api limits of plugin APIs) are documented
//! in that function and belong to the plugin startup that is deferred.

use std::collections::BTreeMap;

/// One option value, the port of `boost::any` in a `variables_map`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionValue {
    /// A flag.
    Bool(bool),
    /// A 32-bit integer.
    U32(u32),
    /// A 64-bit integer.
    U64(u64),
    /// A signed 64-bit integer.
    I64(i64),
    /// A string.
    String(String),
    /// A list of strings.
    Strings(Vec<String>),
    /// A file system path, kept as text.
    Path(String),
}

impl OptionValue {
    /// The value as a `bool`, if it is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            OptionValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The value as a `u32`, if it is one (a `u64` that fits counts).
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            OptionValue::U32(value) => Some(*value),
            OptionValue::U64(value) => u32::try_from(*value).ok(),
            _ => None,
        }
    }

    /// The value as a `u64`, if it is one (a `u32` widens).
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            OptionValue::U64(value) => Some(*value),
            OptionValue::U32(value) => Some(u64::from(*value)),
            _ => None,
        }
    }

    /// The value as text: a string or a path.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            OptionValue::String(value) | OptionValue::Path(value) => Some(value),
            _ => None,
        }
    }

    /// The value as a string list.
    pub fn as_strings(&self) -> Option<&[String]> {
        match self {
            OptionValue::Strings(values) => Some(values),
            _ => None,
        }
    }
}

impl From<bool> for OptionValue {
    fn from(value: bool) -> Self {
        OptionValue::Bool(value)
    }
}

impl From<u32> for OptionValue {
    fn from(value: u32) -> Self {
        OptionValue::U32(value)
    }
}

impl From<u64> for OptionValue {
    fn from(value: u64) -> Self {
        OptionValue::U64(value)
    }
}

impl From<i64> for OptionValue {
    fn from(value: i64) -> Self {
        OptionValue::I64(value)
    }
}

impl From<String> for OptionValue {
    fn from(value: String) -> Self {
        OptionValue::String(value)
    }
}

impl From<&str> for OptionValue {
    fn from(value: &str) -> Self {
        OptionValue::String(value.to_string())
    }
}

impl From<Vec<String>> for OptionValue {
    fn from(value: Vec<String>) -> Self {
        OptionValue::Strings(value)
    }
}

/// `boost::program_options::variables_map`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionsMap {
    values: BTreeMap<String, OptionValue>,
}

impl OptionsMap {
    /// An empty map.
    pub fn new() -> Self {
        OptionsMap::default()
    }

    /// `fc::set_option`: insert a value only when the name is not set yet.
    ///
    /// Returns whether the value was inserted.
    pub fn set_option(&mut self, name: &str, value: impl Into<OptionValue>) -> bool {
        if self.values.contains_key(name) {
            return false;
        }
        self.values.insert(name.to_string(), value.into());
        true
    }

    /// `options.count(name)`: whether the option is set.
    pub fn count(&self, name: &str) -> usize {
        usize::from(self.values.contains_key(name))
    }

    /// The raw value.
    pub fn get(&self, name: &str) -> Option<&OptionValue> {
        self.values.get(name)
    }

    /// The value as a `bool`.
    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.values.get(name).and_then(OptionValue::as_bool)
    }

    /// The value as a `u32`.
    pub fn get_u32(&self, name: &str) -> Option<u32> {
        self.values.get(name).and_then(OptionValue::as_u32)
    }

    /// The value as a `u64`.
    pub fn get_u64(&self, name: &str) -> Option<u64> {
        self.values.get(name).and_then(OptionValue::as_u64)
    }

    /// The value as text.
    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(OptionValue::as_str)
    }

    /// The value as a string list.
    pub fn get_strings(&self, name: &str) -> Option<&[String]> {
        self.values.get(name).and_then(OptionValue::as_strings)
    }

    /// The names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    /// The number of set options.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether no option is set.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// The test genesis timestamp of `init_unit_test_suite.hpp`, overridable with
/// the `GRAPHENE_TESTING_GENESIS_TIMESTAMP` environment variable.
pub const GRAPHENE_TESTING_GENESIS_TIMESTAMP: u32 = 1_431_700_000;

/// The elasticsearch URL of `init_unit_test_suite.hpp`, overridable with
/// `GRAPHENE_TESTING_ES_URL`.
pub const GRAPHENE_TESTING_ES_URL: &str = "http://127.0.0.1:9200/";

/// The genesis timestamp, from the environment when it is set.
pub fn testing_genesis_timestamp() -> u32 {
    match std::env::var("GRAPHENE_TESTING_GENESIS_TIMESTAMP") {
        Ok(text) => text
            .trim()
            .parse()
            .expect("GRAPHENE_TESTING_GENESIS_TIMESTAMP is a number"),
        Err(_) => GRAPHENE_TESTING_GENESIS_TIMESTAMP,
    }
}

/// The elasticsearch URL, from the environment when it is set.
pub fn testing_es_url() -> String {
    match std::env::var("GRAPHENE_TESTING_ES_URL") {
        Ok(text) => text,
        Err(_) => GRAPHENE_TESTING_ES_URL.to_string(),
    }
}

/// The options that `database_fixture_base::init_options` sets for a test.
///
/// `test_name` and `suite_name` are the Boost test case and suite names.
/// Plugin registration is not part of this function; the options below are
/// the ones that configure the chain itself or the test's data directory.
///
/// Ported: `seed-nodes`, `enable-p2p-network`, the `min_blocks_to_keep`
/// family, every `max-ops-per-account`/`min-blocks-to-keep` pair, the
/// `api-limit-*` settings, `partial-operations`, `track-account`,
/// `bucket-size`, `custom-operations-start-block` and `api-node-info`.
///
/// Deferred with the plugins: `elasticsearch-*`, `es-objects-*`,
/// `api-access` (written to the data directory by the login tests), and the
/// api-access file contents. See `lib.rt` for the list of deferred plugins.
pub fn fixture_options(test_name: &str, suite_name: &str) -> OptionsMap {
    let mut options = OptionsMap::new();
    options.set_option("seed-nodes", "[]"); // Do not connect to default seed nodes

    // The C++ disables P2P randomly for most tests; a Rust test has no
    // `rand()` state shared with it, so the default is off and only the
    // broadcast tests turn it on, as their C++ cases do.
    let p2p = matches!(
        test_name,
        "broadcast_transaction_with_callback_test"
            | "broadcast_transaction_synchronous_test"
            | "broadcast_transaction_duplicate_callback_test"
            | "broadcast_transaction_expired_callback_test"
    );
    options.set_option("enable-p2p-network", p2p);

    if test_name == "min_blocks_to_keep_test" {
        options.set_option("partial-operations", true);
        options.set_option("max-ops-per-account", 2u64);
        options.set_option("min-blocks-to-keep", 3u32);
        options.set_option("max-ops-per-acc-by-min-blocks", 5u64);
    }
    if test_name == "get_account_history_operations" {
        options.set_option("max-ops-per-account", 75u64);
        options.set_option("min-blocks-to-keep", 0u32);
    }
    if test_name == "api_limit_get_account_history_operations" {
        options.set_option("max-ops-per-account", 125u64);
        options.set_option("min-blocks-to-keep", 0u32);
        options.set_option("api-limit-get-account-history-operations", 300u32);
    }
    if test_name == "api_limit_get_account_history" {
        options.set_option("max-ops-per-account", 125u64);
        options.set_option("min-blocks-to-keep", 0u32);
        options.set_option("api-limit-get-account-history", 250u32);
    }
    if test_name == "api_limit_get_grouped_limit_orders" {
        options.set_option("api-limit-get-grouped-limit-orders", 250u32);
    }
    if test_name == "api_limit_get_relative_account_history" {
        options.set_option("max-ops-per-account", 125u64);
        options.set_option("min-blocks-to-keep", 0u32);
        options.set_option("api-limit-get-relative-account-history", 250u32);
    }
    if test_name == "api_limit_get_account_history_by_operations" {
        options.set_option("api-limit-get-account-history-by-operations", 250u32);
        options.set_option("api-limit-get-relative-account-history", 250u32);
    }
    if test_name == "api_limit_get_asset_holders" {
        options.set_option("api-limit-get-asset-holders", 250u32);
    }
    if test_name == "api_limit_get_key_references" {
        options.set_option("api-limit-get-key-references", 200u32);
    }
    if test_name == "api_limit_get_limit_orders" {
        options.set_option("api-limit-get-limit-orders", 350u32);
    }
    if test_name == "api_limit_get_limit_orders_by_account" {
        options.set_option("api-limit-get-limit-orders-by-account", 150u32);
    }
    if test_name == "api_limit_get_call_orders" {
        options.set_option("api-limit-get-call-orders", 350u32);
    }
    if test_name == "api_limit_get_settle_orders" {
        options.set_option("api-limit-get-settle-orders", 350u32);
    }
    if test_name == "api_limit_get_order_book" {
        options.set_option("api-limit-get-order-book", 80u32);
    }
    if test_name == "api_limit_lookup_accounts" {
        options.set_option("api-limit-lookup-accounts", 200u32);
    }
    if test_name == "api_limit_lookup_witness_accounts" {
        options.set_option("api-limit-lookup-witness-accounts", 200u32);
    }
    if test_name == "api_limit_lookup_committee_member_accounts" {
        options.set_option("api-limit-lookup-committee-member-accounts", 200u32);
    }
    if test_name == "api_limit_lookup_vote_ids" {
        options.set_option("api-limit-lookup-vote-ids", 2u32);
    }
    if test_name == "api_limit_get_account_limit_orders" {
        options.set_option("api-limit-get-account-limit-orders", 250u32);
    }
    if test_name == "api_limit_get_collateral_bids" {
        options.set_option("api-limit-get-collateral-bids", 250u32);
    }
    if test_name == "api_limit_get_top_markets" {
        options.set_option("api-limit-get-top-markets", 250u32);
    }
    if test_name == "api_limit_get_trade_history" {
        options.set_option("api-limit-get-trade-history", 250u32);
    }
    if test_name == "api_limit_get_trade_history_by_sequence" {
        options.set_option("api-limit-get-trade-history-by-sequence", 250u32);
    }
    if test_name == "api_limit_get_withdraw_permissions_by_giver" {
        options.set_option("api-limit-get-withdraw-permissions-by-giver", 250u32);
    }
    if test_name == "api_limit_get_withdraw_permissions_by_recipient" {
        options.set_option("api-limit-get-withdraw-permissions-by-recipient", 250u32);
    }
    if test_name == "api_limit_get_full_accounts2" {
        options.set_option("api-limit-get-full-accounts", 200u32);
        options.set_option("api-limit-get-full-accounts-lists", 120u32);
    }

    if suite_name == "login_api_tests" {
        if test_name == "get_config_test" {
            options.set_option("api-node-info", "Test API node");
            options.set_option("api-limit-get-full-accounts-subscribe", 120u32);
        }
        if test_name == "login_test" {
            // The C++ writes api-access.json here; the file contents belong to
            // the app API tests. The two plugins it registers are deferred.
            options.set_option("custom-operations-start-block", 1u32);
        }
    }

    if options.count("track-account") == 0 && test_name == "track_account" {
        options.set_option("track-account", vec!["\"1.2.17\"".to_string()]);
        options.set_option("partial-operations", true);
    }
    if options.count("track-account") == 0 && test_name == "track_account2" {
        options.set_option("track-account", vec!["\"1.2.0\"".to_string(), "\"1.2.16\"".to_string()]);
    }

    if matches!(
        test_name,
        "custom_operations_account_storage_map_test" | "custom_operations_account_storage_list_test"
    ) {
        options.set_option("custom-operations-start-block", 1u32);
        if test_name == "custom_operations_account_storage_map_test" {
            options.set_option("api-limit-get-storage-info", 6u32);
        }
    }

    options.set_option("bucket-size", "[15]");
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_option_does_not_overwrite() {
        let mut options = OptionsMap::new();
        assert!(options.set_option("a", 1u32));
        assert!(!options.set_option("a", 2u32));
        assert_eq!(options.get_u32("a"), Some(1));
        assert_eq!(options.count("a"), 1);
        assert_eq!(options.count("b"), 0);
        assert_eq!(options.len(), 1);
        assert!(!options.is_empty());
    }

    #[test]
    fn values_convert_to_their_types() {
        let mut options = OptionsMap::new();
        options.set_option("flag", true);
        options.set_option("small", 7u32);
        options.set_option("big", 9u64);
        options.set_option("text", "hello");
        options.set_option("list", vec!["a".to_string(), "b".to_string()]);
        options.set_option("path", OptionValue::Path("/tmp/x".to_string()));
        assert_eq!(options.get_bool("flag"), Some(true));
        assert_eq!(options.get_u32("small"), Some(7));
        assert_eq!(options.get_u32("big"), Some(9));
        assert_eq!(options.get_u64("big"), Some(9));
        assert_eq!(options.get_str("text"), Some("hello"));
        assert_eq!(options.get_str("path"), Some("/tmp/x"));
        assert_eq!(options.get_strings("list").unwrap().len(), 2);
        assert_eq!(options.get_bool("small"), None);
        let names: Vec<&str> = options.names().collect();
        assert_eq!(names, ["big", "flag", "list", "path", "small", "text"]);
    }

    #[test]
    fn fixture_options_port_the_test_overrides() {
        let options = fixture_options("api_limit_get_trade_history", "api_limit_tests");
        assert_eq!(options.get_str("seed-nodes"), Some("[]"));
        assert_eq!(options.get_bool("enable-p2p-network"), Some(false));
        assert_eq!(options.get_u32("api-limit-get-trade-history"), Some(250));
        assert_eq!(options.get_str("bucket-size"), Some("[15]"));

        let options = fixture_options("min_blocks_to_keep_test", "chain_tests");
        assert_eq!(options.get_bool("partial-operations"), Some(true));
        assert_eq!(options.get_u64("max-ops-per-account"), Some(2));
        assert_eq!(options.get_u32("min-blocks-to-keep"), Some(3));

        let options = fixture_options("broadcast_transaction_synchronous_test", "app_tests");
        assert_eq!(options.get_bool("enable-p2p-network"), Some(true));

        let options = fixture_options("track_account2", "chain_tests");
        assert_eq!(options.get_strings("track-account").unwrap().len(), 2);
    }

    #[test]
    fn genesis_defaults_match_the_cpp_header() {
        assert_eq!(GRAPHENE_TESTING_GENESIS_TIMESTAMP, 1_431_700_000);
        assert_eq!(GRAPHENE_TESTING_ES_URL, "http://127.0.0.1:9200/");
        // The timestamp is a multiple of the block interval (5 s).
        assert_eq!(GRAPHENE_TESTING_GENESIS_TIMESTAMP % 5, 0);
    }
}
