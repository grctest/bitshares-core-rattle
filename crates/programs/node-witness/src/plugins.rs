//! Plugin registration, the default plugin set and `main.cpp`'s two plugin
//! checks.
//!
//! The C++ registers eleven plugins in a fixed order before it re-reads the
//! program options, so the plugin option descriptions are part of
//! `app_options`/`cfg_options`. It then enables the plugins named by the
//! `plugins` option in `std::set` order (not registration order). This module
//! keeps both orders explicit.

use std::collections::BTreeSet;

use app_core::application::{Application, ApplicationError};
use app_core::config_util::OptionsMap;
use app_core::plugin::ApplicationHandle;

use plugin_account_history::plugin::AccountHistoryPlugin;
use plugin_api_helper_indexes::plugin::ApiHelperIndexesPlugin;
use plugin_custom_operations::custom_operations_plugin::CustomOperationsPlugin;
use plugin_debug_witness::debug_witness::DebugWitnessPlugin;
use plugin_delayed_node::delayed_node_plugin::DelayedNodePlugin;
use plugin_elasticsearch::elasticsearch_plugin::ElasticsearchPlugin;
use plugin_es_objects::es_objects_plugin::EsObjectsPlugin;
use plugin_grouped_orders::plugin::GroupedOrdersPlugin;
use plugin_market_history::plugin::MarketHistoryPlugin;
use plugin_snapshot::snapshot::SnapshotPlugin;
use plugin_witness::witness::WitnessPlugin;

use crate::options::{split_plugins, DEFAULT_PLUGINS};

/// The plugin names in `main.cpp`'s registration order.
pub const REGISTRATION_ORDER: [&str; 11] = [
    "witness",
    "debug_witness",
    "account_history",
    "elasticsearch",
    "market_history",
    "delayed_node",
    "snapshot",
    "es_objects",
    "grouped_orders",
    "api_helper_indexes",
    "custom_operations",
];

/// The message `main` prints when both history plugins are selected.
pub const PLUGIN_CONFLICT_MESSAGE: &str =
    "Plugin conflict: Cannot load both account_history plugin and elasticsearch plugin";

/// The message `main` prints for an API node without `api_helper_indexes`.
///
/// The C++ concatenates three literals and the trailing newline is part of the
/// last one; `my_log` adds another one.
pub const API_HELPER_INDEXES_MESSAGE: &str = "\nIf this is an API node, please enable api_helper_indexes plugin.\n\
If this is not an API node, please start with \"--ignore-api-helper-indexes-warning\" or enable it in config.ini file.\n";

/// The default plugin set, from [`DEFAULT_PLUGINS`].
pub fn default_plugins() -> BTreeSet<String> {
    split_plugins(DEFAULT_PLUGINS)
}

/// `node->register_plugin<PluginType>()` for the eleven plugins, in the C++
/// order.
///
/// `auto_load` is false: the C++ enables plugins from the `plugins` option
/// later, and the default `register_plugin<PluginType>()` argument is false.
pub fn register_plugins(app: &Application) -> Result<(), ApplicationError> {
    app.register_plugin(
        Box::new(WitnessPlugin::new(ApplicationHandle::new(app))),
        false,
    )?;
    app.register_plugin(
        Box::new(DebugWitnessPlugin::new(ApplicationHandle::new(app))),
        false,
    )?;
    app.register_plugin(Box::new(AccountHistoryPlugin::new(app)), false)?;
    app.register_plugin(Box::new(ElasticsearchPlugin::new(app)), false)?;
    app.register_plugin(Box::new(MarketHistoryPlugin::new(app)), false)?;
    app.register_plugin(
        Box::new(DelayedNodePlugin::new(ApplicationHandle::new(app))),
        false,
    )?;
    app.register_plugin(
        Box::new(SnapshotPlugin::new(ApplicationHandle::new(app))),
        false,
    )?;
    app.register_plugin(Box::new(EsObjectsPlugin::new(app)), false)?;
    app.register_plugin(Box::new(GroupedOrdersPlugin::new(app)), false)?;
    app.register_plugin(Box::new(ApiHelperIndexesPlugin::new(app)), false)?;
    app.register_plugin(Box::new(CustomOperationsPlugin::new(app)), false)?;
    Ok(())
}

/// `std::for_each(plugins.begin(), plugins.end(), ... node->enable_plugin)`,
/// skipping the empty strings that [`split_plugins`] keeps.
pub fn enable_plugins(
    app: &Application,
    plugins: &BTreeSet<String>,
) -> Result<(), ApplicationError> {
    for name in plugins {
        if !name.is_empty() {
            app.enable_plugin(name)?;
        }
    }
    Ok(())
}

/// The `account_history` + `elasticsearch` check of `main`.
pub fn plugin_conflict(plugins: &BTreeSet<String>) -> Option<&'static str> {
    if plugins.contains("account_history") && plugins.contains("elasticsearch") {
        Some(PLUGIN_CONFLICT_MESSAGE)
    } else {
        None
    }
}

/// The `api_helper_indexes` check of `main`: only an API node (one with
/// `rpc-endpoint` or `rpc-tls-endpoint`) without the plugin is an error.
pub fn api_helper_indexes_warning(
    plugins: &BTreeSet<String>,
    options: &OptionsMap,
) -> Option<&'static str> {
    if plugins.contains("api_helper_indexes")
        || options.count("ignore-api-helper-indexes-warning") > 0
        || (options.count("rpc-endpoint") == 0 && options.count("rpc-tls-endpoint") == 0)
    {
        return None;
    }
    Some(API_HELPER_INDEXES_MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    use util_misc::program_options::{parse_command_line, OptionsDescription};

    fn app() -> Application {
        Application::new()
    }

    #[test]
    fn the_default_set_is_the_cpp_string() {
        assert_eq!(
            default_plugins(),
            BTreeSet::from([
                "witness".to_string(),
                "account_history".to_string(),
                "market_history".to_string(),
                "grouped_orders".to_string(),
                "api_helper_indexes".to_string(),
                "custom_operations".to_string(),
            ])
        );
    }

    #[test]
    fn all_plugins_register_and_enable_in_name_order() {
        let app = app();
        register_plugins(&app).unwrap();
        let mut available = app.available_plugin_names();
        available.sort();
        let mut expected: Vec<String> = REGISTRATION_ORDER.iter().map(|n| n.to_string()).collect();
        expected.sort();
        assert_eq!(available, expected);

        let plugins = default_plugins();
        enable_plugins(&app, &plugins).unwrap();
        // std::map order, not the enable order.
        assert_eq!(
            app.active_plugin_names(),
            vec![
                "account_history".to_string(),
                "api_helper_indexes".to_string(),
                "custom_operations".to_string(),
                "grouped_orders".to_string(),
                "market_history".to_string(),
                "witness".to_string(),
            ]
        );
    }

    #[test]
    fn enabling_an_unregistered_plugin_fails() {
        let app = app();
        register_plugins(&app).unwrap();
        let error = enable_plugins(&app, &BTreeSet::from(["nope".to_string()])).unwrap_err();
        assert!(matches!(error, ApplicationError::UnknownPlugin(name) if name == "nope"));
    }

    #[test]
    fn enabling_before_a_dependency_fails() {
        use std::any::Any;

        use app_core::plugin::{AbstractPlugin, Plugin, PluginError};

        struct DependentPlugin {
            base: Plugin,
        }

        impl AbstractPlugin for DependentPlugin {
            fn plugin_name(&self) -> String {
                "dependent".to_string()
            }
            fn plugin_description(&self) -> String {
                String::new()
            }
            fn app(&self) -> Application {
                self.base.app()
            }
            fn plugin_initialize(
                &mut self,
                _options: &OptionsMap,
            ) -> Result<(), PluginError> {
                Ok(())
            }
            fn plugin_dependencies(&self) -> &'static [&'static str] {
                &["needed"]
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }

        let app = app();
        app.register_plugin(
            Box::new(DependentPlugin {
                base: Plugin::new(ApplicationHandle::new(&app)),
            }),
            false,
        )
        .unwrap();
        let error =
            enable_plugins(&app, &BTreeSet::from(["dependent".to_string()])).unwrap_err();
        assert!(matches!(
            error,
            ApplicationError::MissingPluginDependency { plugin, dependency }
                if plugin == "dependent" && dependency == "needed"
        ));
    }

    #[test]
    fn registration_order_is_the_cpp_order() {
        let app = app();
        register_plugins(&app).unwrap();
        // available_names is sorted, so compare the set and pin the constant.
        assert_eq!(REGISTRATION_ORDER[0], "witness");
        assert_eq!(REGISTRATION_ORDER[1], "debug_witness");
        assert_eq!(REGISTRATION_ORDER[10], "custom_operations");
        assert_eq!(app.available_plugin_names().len(), 11);
    }

    fn options_with(args: &[&str]) -> OptionsMap {
        let description = OptionsDescription::new("test")
            .add_option(
                util_misc::program_options::OptionSpec::value("rpc-endpoint")
                    .implicit_value("127.0.0.1:8090"),
            )
            .add_option(
                util_misc::program_options::OptionSpec::flag("ignore-api-helper-indexes-warning"),
            );
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let command_line = parse_command_line(&argv, &description).unwrap();
        OptionsMap::with_command_line(command_line)
    }

    #[test]
    fn the_account_history_conflict() {
        let mut plugins = default_plugins();
        assert_eq!(plugin_conflict(&plugins), None);
        plugins.insert("elasticsearch".to_string());
        assert_eq!(plugin_conflict(&plugins), Some(PLUGIN_CONFLICT_MESSAGE));
    }

    #[test]
    fn the_api_helper_indexes_warning() {
        let options = options_with(&["witness_node", "--rpc-endpoint"]);
        let plugins = BTreeSet::from(["account_history".to_string()]);
        assert_eq!(
            api_helper_indexes_warning(&plugins, &options),
            Some(API_HELPER_INDEXES_MESSAGE)
        );
        // The plugin, the flag or no RPC endpoint all silence it.
        let with_plugin = BTreeSet::from(["api_helper_indexes".to_string()]);
        assert_eq!(api_helper_indexes_warning(&with_plugin, &options), None);
        let ignored = options_with(&[
            "witness_node",
            "--rpc-endpoint",
            "--ignore-api-helper-indexes-warning",
        ]);
        assert_eq!(api_helper_indexes_warning(&plugins, &ignored), None);
        let no_rpc = options_with(&["witness_node"]);
        assert_eq!(api_helper_indexes_warning(&plugins, &no_rpc), None);
    }
}
