//! The `grouped_orders` plugin.
//!
//! Port of `grouped_orders_plugin` and
//! `detail::grouped_orders_plugin_impl` from
//! `libraries/plugins/grouped_orders`.
//!
//! `plugin_initialize` reads the `tracked-groups` option (a JSON array of
//! percentages, `[10,100]` by default, with 0 removed). `plugin_startup`
//! attaches [`LimitOrderGroupIndex`] to the limit-order index and fills it
//! from the orders already in the database.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::database::Database;
use chain_core::market::LimitOrderIndex;
use db_core::index::{IndexError, SecondaryIndex};
use fc_base::variant::FromVariant;
use protocol::asset::asset::Price;
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::error::GroupedOrdersError;
use crate::group::{LimitOrderGroupData, LimitOrderGroupIndex, LimitOrderGroupKey};

/// The default value of `tracked-groups`, the C++ `default_value("[10,100]")`.
pub const DEFAULT_TRACKED_GROUPS: &str = "[10,100]";

/// The plugin's state, the C++ `detail::grouped_orders_plugin_impl`.
pub struct GroupedOrdersPlugin {
    base: Plugin,
    /// `flat_set<uint16_t> _tracked_groups`.
    tracked_groups: BTreeSet<u16>,
}

impl GroupedOrdersPlugin {
    /// `grouped_orders_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        GroupedOrdersPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            tracked_groups: BTreeSet::new(),
        }
    }

    /// The wrapped `graphene::app::plugin` base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// `tracked_groups()`.
    pub fn tracked_groups(&self) -> &BTreeSet<u16> {
        &self.tracked_groups
    }

    /// `limit_order_groups()`: the grouped order book of the secondary index.
    ///
    /// The C++ returns a reference into the index; a value borrowed through
    /// the database's `RefCell` cannot escape, so the map is cloned.
    pub fn limit_order_groups(
        &self,
    ) -> Result<BTreeMap<LimitOrderGroupKey, LimitOrderGroupData>, GroupedOrdersError> {
        let app = self.base.app();
        let result = app.with_chain_database(|db| {
            let index = db.get_secondary_index::<LimitOrderGroupIndex>()?;
            Ok::<BTreeMap<LimitOrderGroupKey, LimitOrderGroupData>, IndexError>(
                index.get_order_groups().clone(),
            )
        });
        match result {
            Some(Ok(value)) => Ok(value),
            // No registered secondary index means the plugin did not start.
            Some(Err(IndexError::InvalidIndexType)) | None => {
                Err(GroupedOrdersError::PluginNotStarted)
            }
            Some(Err(error)) => Err(GroupedOrdersError::Index(error)),
        }
    }

    /// `fc::json::from_string(groups).as<flat_set<uint16_t>>(2)` followed by
    /// `erase(0)`.
    pub fn parse_tracked_groups(text: &str) -> Result<BTreeSet<u16>, GroupedOrdersError> {
        let variant = fc_io::json::from_string(text)?;
        let values = Vec::<u16>::from_variant(&variant, 2)?;
        Ok(values.into_iter().filter(|group| *group != 0).collect())
    }

    /// The `plugin_initialize` option handling.
    fn init_program_options(&mut self, options: &OptionsMap) -> Result<(), GroupedOrdersError> {
        if options.count("tracked-groups") > 0 {
            let groups = options.value("tracked-groups").unwrap_or(DEFAULT_TRACKED_GROUPS);
            self.tracked_groups = Self::parse_tracked_groups(groups)?;
        } else {
            self.tracked_groups = Self::parse_tracked_groups(DEFAULT_TRACKED_GROUPS)?;
        }
        Ok(())
    }

    /// The body of `plugin_startup`.
    fn start_index(&mut self, db: &mut Database) -> Result<(), PluginError> {
        let orders = {
            let index = db
                .get_index_type::<LimitOrderIndex>()
                .map_err(|error| PluginError::assert(error.to_string()))?;
            index
                .indices()
                .primary_ids_in_order()
                .into_iter()
                .filter_map(|id| index.indices().get(id).cloned())
                .collect::<Vec<_>>()
        };
        let groups = self.tracked_groups.clone();
        let index = db
            .add_secondary_index::<LimitOrderIndex, LimitOrderGroupIndex>()
            .map_err(|error| PluginError::assert(error.to_string()))?;
        index.set_tracked_groups(groups);
        for order in &orders {
            index
                .object_inserted(order)
                .map_err(|error| PluginError::assert(error.to_string()))?;
        }
        Ok(())
    }
}

impl AbstractPlugin for GroupedOrdersPlugin {
    fn plugin_name(&self) -> String {
        "grouped_orders".to_string()
    }

    /// The C++ does not override `plugin_description`; the base returns "".
    fn plugin_description(&self) -> String {
        String::new()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.init_program_options(options)
            .map_err(|error| PluginError::assert(error.to_string()))?;
        let app = self.base.app();
        app.set_orders_api_source(Rc::new(crate::api::OrdersApi::new(&app)));
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| self.start_index(db))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))?
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let option = OptionSpec::value("tracked-groups")
            .default_value(DEFAULT_TRACKED_GROUPS)
            .describe(
                "Group orders by percentage increase on price. Specify a JSON array of numbers \
                 here, each number is a group, number 1 means 0.01%. ",
            );
        add_option(command_line_options, option.clone());
        add_option(config_file_options, option);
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
    use chain_core::market::LimitOrderObject;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;
    use util_misc::program_options::parse_command_line;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn price(base: i64, quote: i64) -> Price {
        Price::new(Asset::new(base, asset(1)), Asset::new(quote, asset(2)))
    }

    fn options_with(args: &[&str]) -> OptionsMap {
        let app = Application::new();
        let plugin = GroupedOrdersPlugin::new(&app);
        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        OptionsMap::with_command_line(parse_command_line(&argv, &cli).unwrap())
    }

    fn started(app: &Application) -> GroupedOrdersPlugin {
        let mut plugin = GroupedOrdersPlugin::new(app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
        plugin
    }

    #[test]
    fn metadata_and_options() {
        let app = Application::new();
        let plugin = GroupedOrdersPlugin::new(&app);
        assert_eq!(plugin.plugin_name(), "grouped_orders");
        assert_eq!(plugin.plugin_description(), "");
        assert!(plugin.plugin_dependencies().is_empty());

        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let names: Vec<_> = cli.options().iter().map(|o| o.name()).collect();
        assert_eq!(names, vec!["tracked-groups"]);
        let names: Vec<_> = cfg.options().iter().map(|o| o.name()).collect();
        assert_eq!(names, vec!["tracked-groups"]);
    }

    #[test]
    fn tracked_groups_default_and_override() {
        let app = Application::new();

        let mut plugin = GroupedOrdersPlugin::new(&app);
        plugin.plugin_initialize(&options_with(&["prog"])).unwrap();
        assert_eq!(*plugin.tracked_groups(), BTreeSet::from([10, 100]));

        let mut plugin = GroupedOrdersPlugin::new(&app);
        plugin
            .plugin_initialize(&options_with(&["prog", "--tracked-groups", "[5,0,10,5]"]))
            .unwrap();
        // Sorted, deduplicated, and 0 removed.
        assert_eq!(*plugin.tracked_groups(), BTreeSet::from([5, 10]));
    }

    #[test]
    fn invalid_tracked_groups_is_an_error() {
        let app = Application::new();
        let mut plugin = GroupedOrdersPlugin::new(&app);
        assert!(
            plugin
                .plugin_initialize(&options_with(&["prog", "--tracked-groups", "not json"]))
                .is_err()
        );
        assert!(
            plugin
                .plugin_initialize(&options_with(&["prog", "--tracked-groups", "[\"x\"]"]))
                .is_err()
        );
    }

    #[test]
    fn startup_registers_the_secondary_index() {
        let app = Application::new();
        let plugin = started(&app);
        assert_eq!(*plugin.tracked_groups(), BTreeSet::from([10, 100]));
        app.with_chain_database(|db| {
            let index = db.get_secondary_index::<LimitOrderGroupIndex>().unwrap();
            assert_eq!(*index.get_tracked_groups(), BTreeSet::from([10, 100]));
        })
        .unwrap();
    }

    #[test]
    fn startup_populates_existing_orders() {
        let app = Application::new();
        app.with_chain_database_mut(|db| {
            db.create::<LimitOrderObject, _>(|order: &mut LimitOrderObject| {
                order.for_sale = 77;
                order.sell_price = price(3, 1);
            })
            .unwrap();
        })
        .unwrap();
        let plugin = started(&app);
        let groups = plugin.limit_order_groups().unwrap();
        assert_eq!(groups.len(), 2, "one range per tracked group");
        assert_eq!(
            groups.values().map(|data| data.total_for_sale).sum::<i64>(),
            154
        );
    }

    #[test]
    fn limit_order_groups_requires_a_started_plugin() {
        let app = Application::new();
        let plugin = GroupedOrdersPlugin::new(&app);
        assert!(matches!(
            plugin.limit_order_groups(),
            Err(GroupedOrdersError::PluginNotStarted)
        ));
    }
}
