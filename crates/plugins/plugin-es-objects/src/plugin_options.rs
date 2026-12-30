//! Port of the `plugin_options` and `plugin_options::object_options` structs
//! of `libraries/plugins/es_objects/es_objects.cpp`.
//!
//! Every value keeps the C++ member initializer. [`PluginOptions::init`]
//! reads the options from the command line/config map, when present, exactly
//! like `utilities::get_program_option`.

use app_core::config_util::OptionsMap;
use app_core::plugin::PluginError;

/// `plugin_options::object_options`: per-object-type indexing switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectOptions {
    /// Index this object type at all.
    pub enabled: bool,
    /// Keep every version instead of overwriting the document.
    pub store_updates: bool,
    /// Keep documents after the object is removed from chain state.
    pub no_delete: bool,
    /// The index suffix, as in `objects-<index_name>`.
    pub index_name: String,
}

impl ObjectOptions {
    /// `object_options(enabled, store_updates, no_delete, index_name)`.
    pub fn new(enabled: bool, store_updates: bool, no_delete: bool, index_name: &str) -> Self {
        ObjectOptions {
            enabled,
            store_updates,
            no_delete,
            index_name: index_name.to_string(),
        }
    }
}

/// `plugin_options`: the Elasticsearch connection and indexing options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginOptions {
    /// `elasticsearch_url`.
    pub elasticsearch_url: String,
    /// `auth`.
    pub auth: String,
    /// `bulk_replay`.
    pub bulk_replay: u32,
    /// `bulk_sync`.
    pub bulk_sync: u32,

    /// `proposals`.
    pub proposals: ObjectOptions,
    /// `accounts`.
    pub accounts: ObjectOptions,
    /// `assets`.
    pub assets: ObjectOptions,
    /// `balances`.
    pub balances: ObjectOptions,
    /// `limit_orders`.
    pub limit_orders: ObjectOptions,
    /// `asset_bitasset`.
    pub asset_bitasset: ObjectOptions,
    /// `budget`.
    pub budget: ObjectOptions,

    /// `index_prefix`.
    pub index_prefix: String,
    /// `max_mapping_depth`.
    pub max_mapping_depth: u16,

    /// `start_es_after_block`.
    pub start_es_after_block: u32,
    /// `sync_db_on_startup`.
    pub sync_db_on_startup: bool,
}

impl Default for PluginOptions {
    fn default() -> Self {
        PluginOptions {
            elasticsearch_url: "http://localhost:9200/".to_string(),
            auth: String::new(),
            bulk_replay: 10_000,
            bulk_sync: 100,
            proposals: ObjectOptions::new(true, false, true, "proposal"),
            accounts: ObjectOptions::new(true, false, true, "account"),
            assets: ObjectOptions::new(true, false, true, "asset"),
            balances: ObjectOptions::new(true, false, true, "balance"),
            limit_orders: ObjectOptions::new(true, false, false, "limitorder"),
            asset_bitasset: ObjectOptions::new(true, false, true, "bitasset"),
            budget: ObjectOptions::new(true, false, true, "budget"),
            index_prefix: "objects-".to_string(),
            max_mapping_depth: 10,
            start_es_after_block: 0,
            sync_db_on_startup: false,
        }
    }
}

impl PluginOptions {
    /// `init(options)`: read every option that is present.
    ///
    /// `es-objects-keep-only-current` is declared for compatibility but not
    /// read, as in the C++ ("Deprecated").
    pub fn init(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        if let Some(value) = options.get::<String>("es-objects-elasticsearch-url")? {
            self.elasticsearch_url = value;
        }
        if let Some(value) = options.get::<String>("es-objects-auth")? {
            self.auth = value;
        }
        if let Some(value) = options.get::<u32>("es-objects-bulk-replay")? {
            self.bulk_replay = value;
        }
        if let Some(value) = options.get::<u32>("es-objects-bulk-sync")? {
            self.bulk_sync = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-proposals")? {
            self.proposals.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-proposals-store-updates")? {
            self.proposals.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-proposals-no-delete")? {
            self.proposals.no_delete = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-accounts")? {
            self.accounts.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-accounts-store-updates")? {
            self.accounts.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-assets")? {
            self.assets.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-assets-store-updates")? {
            self.assets.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-balances")? {
            self.balances.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-balances-store-updates")? {
            self.balances.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-limit-orders")? {
            self.limit_orders.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-limit-orders-store-updates")? {
            self.limit_orders.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-limit-orders-no-delete")? {
            self.limit_orders.no_delete = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-asset-bitasset")? {
            self.asset_bitasset.enabled = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-asset-bitasset-store-updates")? {
            self.asset_bitasset.store_updates = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-budget-records")? {
            self.budget.enabled = value;
        }
        if let Some(value) = options.get::<String>("es-objects-index-prefix")? {
            self.index_prefix = value;
        }
        if let Some(value) = options.get::<u32>("es-objects-max-mapping-depth")? {
            self.max_mapping_depth = u16::try_from(value).map_err(|_| {
                PluginError::assert(format!(
                    "es-objects-max-mapping-depth {value} does not fit a uint16_t"
                ))
            })?;
        }
        if let Some(value) = options.get::<u32>("es-objects-start-es-after-block")? {
            self.start_es_after_block = value;
        }
        if let Some(value) = options.get::<bool>("es-objects-sync-db-on-startup")? {
            self.sync_db_on_startup = value;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use util_misc::program_options::{parse_command_line, OptionsDescription};

    fn options(arguments: &[&str]) -> OptionsMap {
        let description = OptionsDescription::default()
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-elasticsearch-url",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-auth",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-bulk-replay",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-bulk-sync",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-assets",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-assets-store-updates",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-limit-orders-no-delete",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-index-prefix",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-max-mapping-depth",
            ))
            .add_option(util_misc::program_options::OptionSpec::value(
                "es-objects-sync-db-on-startup",
            ));
        let args: Vec<String> = arguments.iter().map(|argument| argument.to_string()).collect();
        let parsed = parse_command_line(&args, &description).unwrap();
        OptionsMap::with_command_line(parsed)
    }

    #[test]
    fn defaults_match_the_cpp() {
        let options = PluginOptions::default();
        assert_eq!(options.elasticsearch_url, "http://localhost:9200/");
        assert_eq!(options.auth, "");
        assert_eq!(options.bulk_replay, 10000);
        assert_eq!(options.bulk_sync, 100);
        assert_eq!(options.index_prefix, "objects-");
        assert_eq!(options.max_mapping_depth, 10);
        assert_eq!(options.start_es_after_block, 0);
        assert!(!options.sync_db_on_startup);

        assert!(options.proposals.enabled);
        assert_eq!(options.proposals.index_name, "proposal");
        assert!(options.proposals.no_delete);
        assert_eq!(options.accounts.index_name, "account");
        assert_eq!(options.assets.index_name, "asset");
        assert_eq!(options.balances.index_name, "balance");
        assert!(!options.limit_orders.no_delete);
        assert_eq!(options.limit_orders.index_name, "limitorder");
        assert_eq!(options.asset_bitasset.index_name, "bitasset");
        assert_eq!(options.budget.index_name, "budget");
        // Every object type starts enabled, without update history.
        for object in [
            &options.proposals,
            &options.accounts,
            &options.assets,
            &options.balances,
            &options.limit_orders,
            &options.asset_bitasset,
            &options.budget,
        ] {
            assert!(object.enabled);
            assert!(!object.store_updates);
        }
    }

    #[test]
    fn init_reads_every_present_option() {
        let options = options(&[
            "witness_node",
            "--es-objects-elasticsearch-url",
            "http://es:9200/",
            "--es-objects-auth",
            "user:pass",
            "--es-objects-bulk-replay",
            "7",
            "--es-objects-bulk-sync",
            "3",
            "--es-objects-assets",
            "false",
            "--es-objects-assets-store-updates",
            "true",
            "--es-objects-limit-orders-no-delete",
            "true",
            "--es-objects-index-prefix",
            "custom-",
            "--es-objects-max-mapping-depth",
            "5",
            "--es-objects-sync-db-on-startup",
            "true",
        ]);
        let mut parsed = PluginOptions::default();
        parsed.init(&options).unwrap();
        assert_eq!(parsed.elasticsearch_url, "http://es:9200/");
        assert_eq!(parsed.auth, "user:pass");
        assert_eq!(parsed.bulk_replay, 7);
        assert_eq!(parsed.bulk_sync, 3);
        assert!(!parsed.assets.enabled);
        assert!(parsed.assets.store_updates);
        assert!(parsed.limit_orders.no_delete);
        assert_eq!(parsed.index_prefix, "custom-");
        assert_eq!(parsed.max_mapping_depth, 5);
        assert!(parsed.sync_db_on_startup);
        // Untouched options keep their defaults.
        assert!(parsed.accounts.enabled);
        assert_eq!(parsed.accounts.index_name, "account");
    }

    #[test]
    fn init_without_options_changes_nothing() {
        let mut parsed = PluginOptions::default();
        parsed.init(&OptionsMap::new()).unwrap();
        assert_eq!(parsed, PluginOptions::default());
    }
}
