//! Port of `libraries/app/include/graphene/app/plugin.hpp` and
//! `libraries/app/plugin.cpp`.
//!
//! [`AbstractPlugin`] is the C++ `abstract_plugin`: the lifecycle that the
//! application drives (`plugin_initialize` -> `plugin_startup` ->
//! `plugin_shutdown`), option registration, and access to the application.
//! [`PluginRegistry`] is the C++ pair of maps `_available_plugins` and
//! `_active_plugins` together with the plugin option descriptions, and
//! [`Plugin`] is the C++ `plugin` base class: it stores the application handle
//! and implements the default lifecycle (the `plugin.cpp` bodies, which do
//! nothing).
//!
//! ## Deliberate differences
//!
//! - `abstract_plugin` stores `application&`; a Rust plugin cannot hold a
//!   reference into the application that owns it, so [`Plugin`] holds an
//!   [`ApplicationHandle`], a `Weak` to the application, and [`Plugin::app`]
//!   upgrades it. The strong `Rc` would keep the application alive forever,
//!   a cycle the C++ does not have.
//! - The C++ lifecycle methods can throw any exception; here they return
//!   [`PluginError`].
//! - `register_plugin<PluginType>` is a template that constructs the plugin.
//!   [`PluginRegistry::register`] takes the constructed plugin instead, since
//!   Rust has no constructor template; [`Application::register_plugin`] is
//!   the same entry point.
//! - `plugin_dependencies` has no C++ counterpart: BitShares encodes plugin
//!   order in the witness-node registration list and the sorted plugin maps.
//!   Making it explicit lets [`PluginRegistry::enable`] reject a plugin whose
//!   prerequisites are not enabled (the assignment's "dependency checks").
//! - `LOAD_VALUE_SET` is a macro over a `std::set` and a multi-valued
//!   `variables_map`; [`load_value_set`] takes a `BTreeSet` and reads the
//!   single stored value, which may be a JSON array.
//! - `DEFAULT_VALUE_VECTOR` builds a Boost default-value semantic; here
//!   [`default_value_vector`] returns its textual form.

use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_io::json;
use util_misc::program_options::{
    OptionSpec, OptionsDescription, OptionsError, FromOptionValue,
};

use crate::application::{Application, ApplicationImpl};
use crate::config_util::{add_option, extend_options, OptionsMap, GRAPHENE_MAX_NESTED_OBJECTS};

/// A failure in a plugin.
#[derive(Debug)]
pub enum PluginError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// An option could not be read.
    Options(OptionsError),
    /// A JSON text could not be parsed or written.
    Json(json::Error),
    /// A variant conversion failed.
    Variant(fc_base::variant::VariantError),
    /// The named plugin was not registered.
    UnknownPlugin(String),
    /// A plugin was enabled before one of its dependencies.
    MissingDependency {
        /// The plugin being enabled.
        plugin: String,
        /// The plugin it needs.
        dependency: String,
    },
}

impl PluginError {
    /// `FC_ASSERT(false, message)`: an assert failure.
    pub fn assert(message: impl Into<String>) -> Self {
        PluginError::Assert(message.into())
    }
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PluginError::Assert(message) => write!(f, "assert_exception: {message}"),
            PluginError::Options(error) => write!(f, "{error}"),
            PluginError::Json(error) => write!(f, "{error}"),
            PluginError::Variant(error) => write!(f, "{}", error.message()),
            PluginError::UnknownPlugin(name) => write!(f, "Unknown plugin '{name}'"),
            PluginError::MissingDependency { plugin, dependency } => {
                write!(f, "Plugin '{plugin}' requires plugin '{dependency}'")
            }
        }
    }
}

impl std::error::Error for PluginError {}

impl From<OptionsError> for PluginError {
    fn from(error: OptionsError) -> Self {
        PluginError::Options(error)
    }
}

impl From<json::Error> for PluginError {
    fn from(error: json::Error) -> Self {
        PluginError::Json(error)
    }
}

impl From<fc_base::variant::VariantError> for PluginError {
    fn from(error: fc_base::variant::VariantError) -> Self {
        PluginError::Variant(error)
    }
}

/// `std::shared_ptr<abstract_plugin>`: the registry's handle to a plugin.
///
/// The `RefCell` stands in for the C++ object's mutable state, which the
/// application reaches through a `shared_ptr`.
pub type PluginPtr = Rc<RefCell<Box<dyn AbstractPlugin>>>;

/// `abstract_plugin`: a plugin of the application.
///
/// The lifecycle order is the application's: `plugin_initialize` before the
/// database is open, `plugin_startup` after it, and `plugin_shutdown` on the
/// way down.
pub trait AbstractPlugin {
    /// `plugin_name()`: the unique name.
    fn plugin_name(&self) -> String;

    /// `plugin_description()`: one line for the option help.
    fn plugin_description(&self) -> String;

    /// `app()`: the application the plugin belongs to.
    fn app(&self) -> Application;

    /// `plugin_initialize(options)`: early setup, before the database opens.
    fn plugin_initialize(&mut self, _options: &OptionsMap) -> Result<(), PluginError> {
        Ok(())
    }

    /// `plugin_startup()`: runtime setup, after the database opens.
    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    /// `plugin_shutdown()`: stop the plugin.
    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    /// `plugin_set_program_options(...)`: declare command-line and config
    /// options.
    fn plugin_set_program_options(
        &self,
        _command_line_options: &mut OptionsDescription,
        _config_file_options: &mut OptionsDescription,
    ) {
    }

    /// The names of the plugins this one needs, which must be enabled first.
    ///
    /// The C++ has no such declaration; see the module documentation.
    fn plugin_dependencies(&self) -> &'static [&'static str] {
        &[]
    }

    /// Handle the database notifications of one applied block (or pending
    /// transaction).
    ///
    /// The C++ connects every plugin that cares about blocks to
    /// `database::applied_block` and to the object signals in its
    /// `plugin_initialize`. This workspace has one central notification
    /// queue instead, so `Application::dispatch_notifications` hands the
    /// drained slice to every active plugin after a block or transaction is
    /// applied. The default implementation ignores notifications.
    fn on_notifications(
        &mut self,
        _notifications: &[chain_core::db_notify::Notification],
    ) -> Result<(), PluginError> {
        Ok(())
    }

    /// One tick of the application's driver loop.
    ///
    /// The C++ plugins schedule their periodic work with `fc::schedule` or
    /// `fc::async`. The port drives those plugins from here; the default does
    /// nothing.
    fn on_tick(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    /// Downcast support: `std::dynamic_pointer_cast` in the C++.
    fn as_any(&self) -> &dyn Any;

    /// Mutable downcast support.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A weak handle to the application, as a plugin's `application& _app`.
#[derive(Clone)]
pub struct ApplicationHandle {
    app: Weak<RefCell<ApplicationImpl>>,
}

impl ApplicationHandle {
    /// A handle to `app`.
    pub fn new(app: &Application) -> Self {
        ApplicationHandle {
            app: Rc::downgrade(app.handle()),
        }
    }

    /// The application, if it is still alive.
    pub fn upgrade(&self) -> Option<Application> {
        self.app.upgrade().map(Application::from_handle)
    }

    /// Whether the application is still alive.
    pub fn is_alive(&self) -> bool {
        self.upgrade().is_some()
    }
}

/// The C++ `plugin` base class: default lifecycle plus application access.
pub struct Plugin {
    app: ApplicationHandle,
}

impl Plugin {
    /// `plugin(application& a)`.
    pub fn new(app: ApplicationHandle) -> Self {
        Plugin { app }
    }

    /// `app()`: the application.
    ///
    /// Panics when the application is gone, where the C++ reference would
    /// dangle; the application outlives its plugins in normal use.
    pub fn app(&self) -> Application {
        self.app
            .upgrade()
            .expect("the application outlives its plugins")
    }

    /// `database()`: run `f` with the chain database.
    pub fn database<R>(
        &self,
        f: impl FnOnce(&chain_core::database::Database) -> R,
    ) -> Result<R, PluginError> {
        self.app().with_chain_database(f).ok_or_else(|| {
            PluginError::assert("chain database is not operational")
        })
    }

    /// The application handle.
    pub fn handle(&self) -> &ApplicationHandle {
        &self.app
    }
}

/// The plugin registry: available and active plugins, and their options.
#[derive(Default)]
pub struct PluginRegistry {
    available_plugins: std::collections::BTreeMap<String, PluginPtr>,
    active_plugins: std::collections::BTreeMap<String, PluginPtr>,
    command_line_options: OptionsDescription,
    config_file_options: OptionsDescription,
}

impl PluginRegistry {
    /// An empty registry, as the C++ maps in `application_impl`.
    pub fn new() -> Self {
        PluginRegistry::default()
    }

    /// Register a plugin and collect its options, as
    /// `application::register_plugin<PluginType>()` does.
    ///
    /// A plugin with an already registered name replaces the old one, as the
    /// C++ `_available_plugins[name] = p` does.
    pub fn register(
        &mut self,
        plugin: Box<dyn AbstractPlugin>,
        auto_load: bool,
    ) -> Result<PluginPtr, PluginError> {
        let name = plugin.plugin_name();
        let description = plugin.plugin_description();

        let mut plugin_cli_options =
            OptionsDescription::new(&format!("{name} plugin. {description}\nOptions"));
        let mut plugin_cfg_options = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut plugin_cli_options, &mut plugin_cfg_options);

        if !plugin_cli_options.options().is_empty() {
            extend_options(&mut self.command_line_options, &plugin_cli_options);
        }
        if !plugin_cfg_options.options().is_empty() {
            let header_name = format!("plugin-cfg-header-{name}");
            let header_description = format!("{name} plugin options");
            add_option(
                &mut self.config_file_options,
                OptionSpec::flag(&header_name).describe(&header_description),
            );
            extend_options(&mut self.config_file_options, &plugin_cfg_options);
        }

        let pointer: PluginPtr = Rc::new(RefCell::new(plugin));
        self.available_plugins.insert(name.clone(), pointer.clone());
        if auto_load {
            self.enable(&name)?;
        }
        Ok(pointer)
    }

    /// `add_available_plugin(p)`: register without collecting options.
    pub fn add_available(&mut self, plugin: Box<dyn AbstractPlugin>) -> PluginPtr {
        let name = plugin.plugin_name();
        let pointer: PluginPtr = Rc::new(RefCell::new(plugin));
        self.available_plugins.insert(name, pointer.clone());
        pointer
    }

    /// `enable_plugin(name)`: activate a registered plugin.
    ///
    /// Fails for an unknown name (the C++ `FC_ASSERT`) and, unlike the C++,
    /// when a declared dependency is not active yet.
    pub fn enable(&mut self, name: &str) -> Result<(), PluginError> {
        let Some(plugin) = self.available_plugins.get(name).cloned() else {
            return Err(PluginError::UnknownPlugin(name.to_string()));
        };
        let dependencies = plugin.borrow().plugin_dependencies().to_vec();
        for dependency in dependencies {
            if !self.active_plugins.contains_key(dependency) {
                return Err(PluginError::MissingDependency {
                    plugin: name.to_string(),
                    dependency: dependency.to_string(),
                });
            }
        }
        self.active_plugins.insert(name.to_string(), plugin);
        Ok(())
    }

    /// Whether the plugin is active.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.active_plugins.contains_key(name)
    }

    /// A registered plugin by name.
    pub fn available(&self, name: &str) -> Option<PluginPtr> {
        self.available_plugins.get(name).cloned()
    }

    /// An active plugin by name.
    pub fn active(&self, name: &str) -> Option<PluginPtr> {
        self.active_plugins.get(name).cloned()
    }

    /// The registered names, in map order.
    pub fn available_names(&self) -> Vec<String> {
        self.available_plugins.keys().cloned().collect()
    }

    /// The active names, in map order.
    pub fn active_names(&self) -> Vec<String> {
        self.active_plugins.keys().cloned().collect()
    }

    /// The active plugins, in the C++ `std::map` order (by name).
    pub fn active_plugins(&self) -> Vec<(String, PluginPtr)> {
        self.active_plugins
            .iter()
            .map(|(name, plugin)| (name.clone(), plugin.clone()))
            .collect()
    }

    /// The registered plugins, in map order.
    pub fn available_plugins(&self) -> Vec<(String, PluginPtr)> {
        self.available_plugins
            .iter()
            .map(|(name, plugin)| (name.clone(), plugin.clone()))
            .collect()
    }

    /// The options that plugins added to the command line.
    pub fn command_line_options(&self) -> &OptionsDescription {
        &self.command_line_options
    }

    /// The options that plugins added to the config file.
    pub fn config_file_options(&self) -> &OptionsDescription {
        &self.config_file_options
    }
}

/// `graphene::app::dejsonify<T>(s, max_depth)`.
pub fn dejsonify<T: FromVariant>(text: &str, max_depth: u32) -> Result<T, PluginError> {
    let variant = json::from_string(text)?;
    Ok(T::from_variant(&variant, max_depth)?)
}

/// `graphene::app::impl::dejsonify<T>(s)`: with the default depth limit.
pub fn dejsonify_default<T: FromVariant>(text: &str) -> Result<T, PluginError> {
    dejsonify(text, GRAPHENE_MAX_NESTED_OBJECTS)
}

/// `DEFAULT_VALUE_VECTOR(value)`: the JSON text used as a default value.
pub fn default_value_vector<T: ToVariant + ?Sized>(value: &T) -> String {
    let variant = value
        .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
        .expect("a variant conversion of a program option default cannot fail");
    json::to_string(&variant).expect("JSON output to a string cannot fail")
}

/// `LOAD_VALUE_SET(options, name, container, type)`: read a JSON value (or a
/// JSON array) and insert the converted items into `container`.
pub fn load_value_set<T: FromVariant + Ord>(
    options: &OptionsMap,
    name: &str,
    container: &mut BTreeSet<T>,
) -> Result<(), PluginError> {
    let Some(text) = options.value(name) else {
        return Ok(());
    };
    let variant = json::from_string(text)?;
    match variant {
        Variant::Array(items) => {
            for item in items {
                container.insert(T::from_variant(&item, GRAPHENE_MAX_NESTED_OBJECTS)?);
            }
        }
        other => {
            container.insert(T::from_variant(&other, GRAPHENE_MAX_NESTED_OBJECTS)?);
        }
    }
    Ok(())
}

/// `get_program_option` re-exported for plugins that read an option.
pub fn get_program_option<T: FromOptionValue>(
    from: &OptionsMap,
    key: &str,
    to: &mut T,
) -> Result<bool, OptionsError> {
    match from.get::<T>(key)? {
        Some(value) => {
            *to = value;
            Ok(true)
        }
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::application::Application;

    /// A plugin that records its lifecycle calls.
    struct MockPlugin {
        base: Plugin,
        name: String,
        dependencies: &'static [&'static str],
        log: Rc<RefCell<Vec<String>>>,
        option_name: Option<&'static str>,
    }

    impl MockPlugin {
        fn new(
            app: &Application,
            name: &str,
            dependencies: &'static [&'static str],
            log: Rc<RefCell<Vec<String>>>,
        ) -> Self {
            MockPlugin {
                base: Plugin::new(ApplicationHandle::new(app)),
                name: name.to_string(),
                dependencies,
                log,
                option_name: None,
            }
        }

        fn with_option(mut self, option_name: &'static str) -> Self {
            self.option_name = Some(option_name);
            self
        }
    }

    impl AbstractPlugin for MockPlugin {
        fn plugin_name(&self) -> String {
            self.name.clone()
        }
        fn plugin_description(&self) -> String {
            format!("the {} plugin", self.name)
        }
        fn app(&self) -> Application {
            self.base.app()
        }
        fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
            if let Some(name) = self.option_name {
                assert!(options.count(name) > 0, "the option {name} was registered");
            }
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
        fn plugin_set_program_options(
            &self,
            cli: &mut OptionsDescription,
            cfg: &mut OptionsDescription,
        ) {
            if let Some(name) = self.option_name {
                add_option(cli, OptionSpec::value(name).describe("a mock option"));
                add_option(cfg, OptionSpec::value(name).describe("a mock option"));
            }
        }
        fn plugin_dependencies(&self) -> &'static [&'static str] {
            self.dependencies
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn registry_enables_and_orders_plugins() {
        let app = Application::new();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut registry = PluginRegistry::new();
        registry
            .register(Box::new(MockPlugin::new(&app, "zeta", &[], log.clone())), false)
            .unwrap();
        registry
            .register(Box::new(MockPlugin::new(&app, "alpha", &[], log.clone())), true)
            .unwrap();
        assert!(registry.is_enabled("alpha"));
        assert!(!registry.is_enabled("zeta"));
        assert_eq!(registry.active_names(), vec!["alpha".to_string()]);
        assert_eq!(
            registry.available_names(),
            vec!["alpha".to_string(), "zeta".to_string()]
        );

        registry.enable("zeta").unwrap();
        assert_eq!(
            registry.active_names(),
            vec!["alpha".to_string(), "zeta".to_string()]
        );
        assert!(matches!(
            registry.enable("missing"),
            Err(PluginError::UnknownPlugin(name)) if name == "missing"
        ));
    }

    #[test]
    fn registry_checks_dependencies() {
        let app = Application::new();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut registry = PluginRegistry::new();
        registry
            .register(
                Box::new(MockPlugin::new(&app, "market_history", &["database"], log.clone())),
                false,
            )
            .unwrap();
        registry
            .register(Box::new(MockPlugin::new(&app, "database", &[], log)), false)
            .unwrap();

        assert!(matches!(
            registry.enable("market_history"),
            Err(PluginError::MissingDependency { plugin, dependency })
                if plugin == "market_history" && dependency == "database"
        ));
        registry.enable("database").unwrap();
        registry.enable("market_history").unwrap();
        assert!(registry.is_enabled("market_history"));
    }

    #[test]
    fn registry_collects_plugin_options() {
        let app = Application::new();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut registry = PluginRegistry::new();
        registry
            .register(
                Box::new(MockPlugin::new(&app, "mock", &[], log).with_option("mock-option")),
                false,
            )
            .unwrap();
        assert!(
            registry
                .command_line_options()
                .options()
                .iter()
                .any(|option| option.name() == "mock-option")
        );
        assert!(
            registry
                .config_file_options()
                .options()
                .iter()
                .any(|option| option.name() == "plugin-cfg-header-mock")
        );
        assert!(
            registry
                .config_file_options()
                .options()
                .iter()
                .any(|option| option.name() == "mock-option")
        );
    }

    #[test]
    fn application_handle_upgrades_while_alive() {
        let app = Application::new();
        let handle = ApplicationHandle::new(&app);
        assert!(handle.is_alive());
        let upgraded = handle.upgrade().unwrap();
        assert_eq!(upgraded.state(), app.state());
        drop(upgraded);
        drop(app);
        assert!(!handle.is_alive());
    }

    #[test]
    fn dejsonify_converts_json() {
        let value: Vec<u32> = dejsonify("[1, 2, 3]", 3).unwrap();
        assert_eq!(value, vec![1, 2, 3]);
        let text: String = dejsonify_default("\"hello\"").unwrap();
        assert_eq!(text, "hello");
        assert!(dejsonify::<u32>("not json", 3).is_err());
    }

    #[test]
    fn load_value_set_reads_arrays_and_scalars() {
        let description =
            OptionsDescription::new("set").add_option(OptionSpec::value("votes"));
        let cli = util_misc::program_options::parse_command_line(
            &[
                "prog".to_string(),
                "--votes".to_string(),
                "[1, 2, 2, 3]".to_string(),
            ],
            &description,
        )
        .unwrap();
        let options = OptionsMap::with_command_line(cli);
        let mut set = BTreeSet::new();
        load_value_set(&options, "votes", &mut set).unwrap();
        assert_eq!(set, BTreeSet::from([1u32, 2, 3]));

        let cli = util_misc::program_options::parse_command_line(
            &["prog".to_string(), "--votes".to_string(), "7".to_string()],
            &description,
        )
        .unwrap();
        let options = OptionsMap::with_command_line(cli);
        let mut set = BTreeSet::new();
        load_value_set(&options, "votes", &mut set).unwrap();
        assert_eq!(set, BTreeSet::from([7u32]));

        // A missing option leaves the set alone.
        let mut set = BTreeSet::from([9u32]);
        load_value_set(&OptionsMap::new(), "votes", &mut set).unwrap();
        assert_eq!(set, BTreeSet::from([9u32]));
    }

    #[test]
    fn default_value_vector_writes_json() {
        assert_eq!(default_value_vector(&vec![1u32, 2]), "[1,2]");
    }
}
