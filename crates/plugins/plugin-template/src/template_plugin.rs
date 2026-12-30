//! Port of `libraries/plugins/template_plugin/include/graphene/template_plugin/template_plugin.hpp`
//! and `template_plugin.cpp`.
//!
//! The template is the smallest complete plugin. It:
//!
//! - registers one command-line and config-file option,
//!   `template_plugin_option`;
//! - connects to the applied-block signal at group 0, so it runs before the
//!   special steps (snapshot, next-object-id, ...) that use the default
//!   group;
//! - reads a *different* option name, `template_plugin`, into its impl state
//!   (the C++ template does this; the mismatch is kept so the template stays
//!   an exact example);
//! - logs the number of every applied block, and logs in startup/shutdown.
//!
//! ## Deliberate differences
//!
//! - `chain-core` records notifications instead of exposing `fc::signal`s, so
//!   the embedder calls [`TemplatePlugin::on_block`] (or
//!   [`TemplatePlugin::drain_notifications`]) instead of a Boost signal
//!   firing. Group ordering is the notification order, which `db_notify`
//!   preserves.
//! - `TemplatePluginImpl` does not keep the C++ back-reference to its
//!   plugin; a Rust struct cannot hold a reference to its owner. Its
//!   `database()` helper is therefore a method of the plugin.
//! - `on_block` returns the block number it logged (the C++ is `void`), so
//!   tests can observe the handler.

use std::any::Any;

use app_core::application::Application;
use app_core::config_util::{OptionsMap, add_option};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::database::Database;
use chain_core::db_notify::Notification;
use protocol::core::block::SignedBlock;
use util_misc::program_options::{OptionSpec, OptionsDescription};

/// `template_plugin_SPACE_ID`: the placeholder the C++ template fills with
/// `@SPACE_ID@` when a plugin is made from it. The template registers no
/// index, so nothing uses it.
pub const SPACE_ID: u32 = 0;

/// The C++ `template_plugin::detail::template_plugin_impl`.
///
/// It keeps the option value and the applied-block handler. The C++
/// `_self` reference is gone; see the module documentation.
pub struct TemplatePluginImpl {
    /// `_plugin_option`.
    plugin_option: String,
}

impl TemplatePluginImpl {
    /// `template_plugin_impl(template_plugin&)`.
    pub fn new() -> Self {
        TemplatePluginImpl {
            plugin_option: String::new(),
        }
    }

    /// `on_block(b)`: log the block number.
    ///
    /// Returns the number (the C++ is `void`).
    pub fn on_block(&self, b: &SignedBlock) -> u32 {
        let block_num = b.header.block_num();
        fc_base::fc_wlog!(
            fc_base::log::logger::Logger::get("default"),
            "applied block ${n}",
            ("n", block_num)
        );
        block_num
    }
}

impl Default for TemplatePluginImpl {
    fn default() -> Self {
        Self::new()
    }
}

/// `graphene::template_plugin::template_plugin`.
pub struct TemplatePlugin {
    base: Plugin,
    my: TemplatePluginImpl,
    /// Whether the applied-block connection is installed, the C++
    /// `applied_block.connect(0, ...)`.
    connected: bool,
}

impl TemplatePlugin {
    /// `template_plugin(application& app)`.
    pub fn new(app: ApplicationHandle) -> Self {
        TemplatePlugin {
            base: Plugin::new(app),
            my: TemplatePluginImpl::new(),
            connected: false,
        }
    }

    /// The inherited `plugin` base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// The impl state, as the C++ `my`.
    pub fn implementation(&self) -> &TemplatePluginImpl {
        &self.my
    }

    /// `_plugin_option`, read by tests and by the template's own code.
    pub fn plugin_option(&self) -> &str {
        &self.my.plugin_option
    }

    /// Whether the applied-block handler is connected.
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// `database()`: the chain database of the application.
    ///
    /// The C++ returns a reference; a Rust reference cannot outlive the
    /// temporary application handle, so this lends the database to `f`.
    pub fn with_database<R>(&self, f: impl FnOnce(&Database) -> R) -> Result<R, PluginError> {
        self.base.database(f)
    }

    /// `on_block(b)`: run the impl handler.
    pub fn on_block(&mut self, b: &SignedBlock) -> u32 {
        self.my.on_block(b)
    }

    /// Handle one recorded `chain-core` notification.
    ///
    /// Returns the logged block number for an applied block, `None` for the
    /// other notifications (which the C++ template does not subscribe to).
    pub fn handle_notification(&mut self, notification: &Notification) -> Option<u32> {
        match notification {
            Notification::AppliedBlock(block) => Some(self.on_block(block)),
            _ => None,
        }
    }

    /// Drain the database's recorded notifications through the handlers.
    ///
    /// This stands in for the Boost signal connections of `plugin_startup`'s
    /// dependencies; call it after a block is pushed.
    pub fn drain_notifications(&mut self, db: &mut Database) -> Vec<u32> {
        let notifications = db.take_notifications();
        notifications
            .iter()
            .filter_map(|notification| self.handle_notification(notification))
            .collect()
    }

    /// `cleanup()`: the template has nothing to clean up.
    fn cleanup(&mut self) {
        // The C++ comment: "Add cleanup code here".
        self.connected = false;
    }
}

impl Drop for TemplatePlugin {
    /// The C++ `~template_plugin() { cleanup(); }`.
    fn drop(&mut self) {
        self.cleanup();
    }
}

impl AbstractPlugin for TemplatePlugin {
    fn plugin_name(&self) -> String {
        "template_plugin".to_string()
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        for notification in notifications {
            let _ = self.handle_notification(notification);
        }
        Ok(())
    }

    fn plugin_description(&self) -> String {
        "template_plugin description".to_string()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        // cli.add_options()(...); cfg.add(cli);
        for option in
            [OptionSpec::value("template_plugin_option").describe("template_plugin option")]
        {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        // connect with group 0 by default to process before some special
        // steps (e.g. snapshot or next_object_id)
        self.connected = true;

        // The C++ template registers `template_plugin_option` but reads
        // `template_plugin`; keep that as it is.
        if options.count("template_plugin") > 0 {
            if let Some(value) = options.get::<String>("template_plugin")? {
                self.my.plugin_option = value;
            }
        }
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "template_plugin: plugin_startup() begin"
        );
        Ok(())
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "template_plugin: plugin_shutdown() begin"
        );
        self.cleanup();
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use app_core::plugin::PluginRegistry;
    use chain_core::governance::WitnessIndex;
    use fc_base::variant::Variant;
    use protocol::core::block::{BlockHeader, SignedBlock, SignedBlockHeader};
    use util_misc::program_options::{
        ParsedOption, ParsedOptions, VariablesMap, parse_command_line,
    };

    fn application() -> Application {
        Application::new()
    }

    fn plugin(app: &Application) -> TemplatePlugin {
        TemplatePlugin::new(ApplicationHandle::new(app))
    }

    fn description(plugin: &TemplatePlugin) -> (OptionsDescription, OptionsDescription) {
        let mut cli = OptionsDescription::new("template plugin");
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        (cli, cfg)
    }

    fn block(number: u32) -> SignedBlock {
        // block_num() is the previous id's number plus one.
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&(number - 1).to_be_bytes());
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous: protocol::types::hash_types::BlockIdType::from_bytes(previous),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    #[test]
    fn options_are_registered_on_both_descriptions() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, cfg) = description(&plugin);
        assert!(
            cli.options()
                .iter()
                .any(|o| o.name() == "template_plugin_option")
        );
        assert!(
            cfg.options()
                .iter()
                .any(|o| o.name() == "template_plugin_option")
        );
        assert_eq!(cli.options().len(), 1);
        assert_eq!(cfg.options().len(), 1);
    }

    #[test]
    fn option_parsing_reads_the_registered_name() {
        let app = application();
        let mut plugin = plugin(&app);
        let (cli, _) = description(&plugin);
        let map = parse_command_line(
            &[
                "prog".to_string(),
                "--template_plugin_option".to_string(),
                "hello".to_string(),
            ],
            &cli,
        )
        .unwrap();
        plugin
            .plugin_initialize(&OptionsMap::with_command_line(map))
            .unwrap();
        // The registered option is not the one the template reads.
        assert_eq!(plugin.plugin_option(), "");
        assert!(plugin.is_connected());
    }

    #[test]
    fn the_template_reads_an_unregistered_option() {
        let app = application();
        let mut plugin = plugin(&app);
        let mut parsed = ParsedOptions::default();
        parsed.options.push(ParsedOption {
            name: "template_plugin".to_string(),
            value: Some("configured".to_string()),
        });
        let map: VariablesMap = parsed.store(&OptionsDescription::default()).unwrap();
        plugin
            .plugin_initialize(&OptionsMap::with_command_line(map))
            .unwrap();
        assert_eq!(plugin.plugin_option(), "configured");
    }

    #[test]
    fn lifecycle_through_the_registry() {
        let app = application();
        let mut registry = PluginRegistry::new();
        registry.register(Box::new(plugin(&app)), false).unwrap();
        assert_eq!(
            registry.available_names(),
            vec!["template_plugin".to_string()]
        );
        registry.enable("template_plugin").unwrap();
        assert!(registry.is_enabled("template_plugin"));
        let plugin = registry.active("template_plugin").unwrap();
        plugin
            .borrow_mut()
            .plugin_initialize(&OptionsMap::new())
            .unwrap();
        plugin.borrow_mut().plugin_startup().unwrap();
        plugin.borrow_mut().plugin_shutdown().unwrap();
    }

    #[test]
    fn no_database_indices_are_registered_by_the_plugin() {
        // The template adds no index: the database's core indices are all
        // that exists, and the witness index is among them.
        let db = Database::new();
        assert!(db.get_index_type::<WitnessIndex>().is_ok());
        // 0.0 is the null index; nothing else in space 0 is registered.
        assert!(db.get_index(0, 1).is_err());
    }

    #[test]
    fn applied_block_notification_reaches_the_handler() {
        let app = application();
        let mut plugin = plugin(&app);
        let notification = Notification::AppliedBlock(block(3));
        assert_eq!(plugin.handle_notification(&notification), Some(3));

        // Other notifications are not subscribed to.
        let other = Notification::NewObjects(Vec::new(), protocol::auth::compat::FlatSet::new());
        assert_eq!(plugin.handle_notification(&other), None);

        let mut db = Database::new();
        db.notify_applied_block(&block(7));
        assert_eq!(plugin.drain_notifications(&mut db), vec![7]);
        assert!(db.notifications().is_empty());
    }

    #[test]
    fn option_values_stay_verbatim() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, _) = description(&plugin);
        let map = parse_command_line(
            &[
                "prog".to_string(),
                "--template_plugin_option".to_string(),
                "[1, 2, 3]".to_string(),
            ],
            &cli,
        )
        .unwrap();
        assert_eq!(map.value("template_plugin_option"), Some("[1, 2, 3]"));
        // The variant form of a string is the string itself.
        let variant = Variant::from("[1, 2, 3]");
        assert_eq!(variant.as_string().unwrap(), "[1, 2, 3]");
    }

    #[test]
    fn unused_space_id_is_zero() {
        assert_eq!(SPACE_ID, 0);
    }
}
