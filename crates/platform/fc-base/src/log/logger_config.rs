//! Port of `libraries/fc/include/fc/log/logger_config.hpp` and
//! `libraries/fc/src/log/logger_config.cpp`.
//!
//! [`LoggingConfig`] describes named appenders and the loggers that use them;
//! [`configure_logging`] replaces the process-wide registries with it. The
//! structures convert from and to [`Variant`] like their `FC_REFLECT`
//! counterparts, with absent object members keeping their defaults.
//!
//! ## Deliberate differences
//!
//! - `configure_logging(const fc::path&)` reads JSON through `fc::json`. This
//!   crate has no JSON reader, so [`configure_logging_from_variant`] accepts
//!   an already parsed variant.
//! - `logger_config::parent` is an `ostring` (`optional<string>`) and
//!   `level` an `optional<log_level>`; both become
//!   [`Optional`](crate::optional::Optional), which converts from a null
//!   variant or a missing member.
//! - The C++ catches `fc::exception`, prints its detail string and returns
//!   `false`. This port prints [`LogError`]'s message instead.
//! - The C++ `logging_config::default_config()` is applied by a static
//!   initializer in `logger.cpp`. The port installs it lazily the first time
//!   [`Logger::get`](crate::log::logger::Logger::get) is called, and an
//!   explicit [`configure_logging`] cancels that default.

use crate::exception::LogLevel;
use crate::log::appender::{self, LogError};
use crate::log::logger::Logger;
use crate::optional::Optional;
use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use crate::variant_object::MutableVariantObject;

/// `fc::appender_config`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppenderConfig {
    /// The name other configuration refers to.
    pub name: String,
    /// The registered factory type, such as `"console"`.
    pub type_name: String,
    /// The argument object passed to the factory.
    pub args: Variant,
    /// The C++ field, which `configure_logging` does not read yet.
    pub enabled: bool,
}

impl AppenderConfig {
    /// The C++ constructor with its defaults.
    pub fn new(name: &str, type_name: &str, args: Variant) -> Self {
        AppenderConfig {
            name: name.to_string(),
            type_name: type_name.to_string(),
            args,
            enabled: true,
        }
    }
}

impl FromVariant for AppenderConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = AppenderConfig::new("", "", Variant::Null);
        if let Some(item) = object.get("name") {
            config.name = item.as_string()?;
        }
        if let Some(item) = object.get("type") {
            config.type_name = item.as_string()?;
        }
        if let Some(item) = object.get("args") {
            config.args = item.clone();
        }
        if let Some(item) = object.get("enabled") {
            config.enabled = bool::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for AppenderConfig {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("name", Variant::from(&self.name))
            .set("type", Variant::from(&self.type_name))
            .set("args", self.args.clone())
            .set("enabled", Variant::from(self.enabled));
        Ok(Variant::Object(object.into_object()))
    }
}

/// `fc::logger_config`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoggerConfig {
    /// The logger's name.
    pub name: String,
    /// The parent logger's name, if any.
    pub parent: Optional<String>,
    /// The level, if it overrides the parent's.
    pub level: Optional<LogLevel>,
    /// The C++ field, which `configure_logging` does not read yet.
    pub enabled: bool,
    /// Forward messages to the parent's appenders.
    pub additivity: bool,
    /// Names of appenders to attach.
    pub appenders: Vec<String>,
}

impl LoggerConfig {
    /// `logger_config(const std::string& name = "")`.
    pub fn new(name: &str) -> Self {
        LoggerConfig {
            name: name.to_string(),
            parent: Optional::new(),
            level: Optional::new(),
            enabled: true,
            additivity: false,
            appenders: Vec::new(),
        }
    }

    /// `add_appender`.
    pub fn add_appender(&mut self, name: &str) -> &mut Self {
        self.appenders.push(name.to_string());
        self
    }
}

impl FromVariant for LoggerConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = LoggerConfig::new("");
        if let Some(item) = object.get("name") {
            config.name = item.as_string()?;
        }
        if let Some(item) = object.get("parent") {
            config.parent = Optional::<String>::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("level") {
            config.level = Optional::<LogLevel>::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("enabled") {
            config.enabled = bool::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("additivity") {
            config.additivity = bool::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("appenders") {
            config.appenders = Vec::<String>::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for LoggerConfig {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("name", Variant::from(&self.name));
        // The C++ reflector only writes optional members when they are set.
        if let Some(parent) = self.parent.as_option() {
            object.set("parent", parent.to_variant(max_depth)?);
        }
        if let Some(level) = self.level.as_option() {
            object.set("level", level.to_variant(max_depth)?);
        }
        object
            .set("enabled", Variant::from(self.enabled))
            .set("additivity", Variant::from(self.additivity))
            .set("appenders", self.appenders.to_variant(max_depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// `fc::logging_config`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoggingConfig {
    /// Other configuration files to include.
    pub includes: Vec<String>,
    /// The appenders to create.
    pub appenders: Vec<AppenderConfig>,
    /// The loggers to configure.
    pub loggers: Vec<LoggerConfig>,
}

impl LoggingConfig {
    /// The C++ `logging_config::default_config()`: console appenders on
    /// stderr and stdout with green/brown/red level colors, and a `default`
    /// logger at `debug` on stderr.
    pub fn default_config() -> Self {
        let mut level_colors = Vec::new();
        let mut debug = MutableVariantObject::new();
        debug
            .set("level", Variant::from("debug"))
            .set("color", Variant::from("green"));
        level_colors.push(Variant::Object(debug.into_object()));
        let mut warn = MutableVariantObject::new();
        warn.set("level", Variant::from("warn"))
            .set("color", Variant::from("brown"));
        level_colors.push(Variant::Object(warn.into_object()));
        let mut error = MutableVariantObject::new();
        error
            .set("level", Variant::from("error"))
            .set("color", Variant::from("red"));
        level_colors.push(Variant::Object(error.into_object()));

        let mut stderr_args = MutableVariantObject::new();
        stderr_args
            .set("stream", Variant::from("std_error"))
            .set("level_colors", Variant::Array(level_colors.clone()));
        let mut stdout_args = MutableVariantObject::new();
        stdout_args
            .set("stream", Variant::from("std_out"))
            .set("level_colors", Variant::Array(level_colors));

        let mut default_logger = LoggerConfig::new("default");
        default_logger.level = Optional::from_value(LogLevel::Debug);
        default_logger.add_appender("stderr");

        LoggingConfig {
            includes: Vec::new(),
            appenders: vec![
                AppenderConfig::new("stderr", "console", Variant::Object(stderr_args.into_object())),
                AppenderConfig::new("stdout", "console", Variant::Object(stdout_args.into_object())),
            ],
            loggers: vec![default_logger],
        }
    }

    /// `configure_logging(const variant&)` for an already parsed object.
    pub fn from_variant(value: &Variant) -> Result<Self, VariantError> {
        <LoggingConfig as FromVariant>::from_variant(value, crate::log::FC_MAX_LOG_OBJECT_DEPTH)
    }
}

impl FromVariant for LoggingConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = LoggingConfig::default();
        if let Some(item) = object.get("includes") {
            config.includes = Vec::<String>::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("appenders") {
            config.appenders = Vec::<AppenderConfig>::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("loggers") {
            config.loggers = Vec::<LoggerConfig>::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for LoggingConfig {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("includes", self.includes.to_variant(max_depth)?)
            .set("appenders", self.appenders.to_variant(max_depth)?)
            .set("loggers", self.loggers.to_variant(max_depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// Set when the implicit default configuration no longer applies.
///
/// A mutex rather than a `OnceLock`: an explicit [`configure_logging`] must
/// win over the lazy default even when both run at the same time.
static DEFAULT_CONFIG_STATE: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Install the C++ static initializer's default configuration, once.
pub(crate) fn ensure_default_config() {
    let mut applied = crate::log::lock(&DEFAULT_CONFIG_STATE);
    if *applied {
        return;
    }
    configure_logging_impl(&LoggingConfig::default_config());
    *applied = true;
}

/// `configure_logging(const logging_config&)`: replace the appender and
/// logger registries. Returns whether the built-in appenders were registered.
///
/// Also cancels [`ensure_default_config`], so an explicit configuration is
/// never overwritten by the default one.
pub fn configure_logging(config: &LoggingConfig) -> bool {
    let mut applied = crate::log::lock(&DEFAULT_CONFIG_STATE);
    let result = configure_logging_impl(config);
    *applied = true;
    result
}

fn configure_logging_impl(config: &LoggingConfig) -> bool {
    crate::log::logger::clear();
    appender::clear();

    for appender_config in &config.appenders {
        if let Err(error) = appender::create(
            &appender_config.name,
            &appender_config.type_name,
            &appender_config.args,
        ) {
            eprintln!("{error}");
            return false;
        }
        // The C++ has a TODO for appender_config::enabled.
    }
    for logger_config in &config.loggers {
        let logger = Logger::get_raw(&logger_config.name);
        if let Some(parent) = logger_config.parent.as_option() {
            logger.set_parent(&Logger::get_raw(parent));
        }
        logger.set_name(&logger_config.name);
        if let Some(level) = logger_config.level.as_option() {
            logger.set_log_level(*level);
        }
        for name in &logger_config.appenders {
            if let Some(appender) = appender::get(name) {
                logger.add_appender(appender);
            }
        }
        // The C++ leaves logger_config::enabled and ::additivity unapplied.
    }
    true
}

/// `configure_logging(fc::json::from_file<logging_config>(path))`: the
/// variant is already parsed here.
pub fn configure_logging_from_variant(value: &Variant) -> Result<bool, LogError> {
    let config = <LoggingConfig as FromVariant>::from_variant(
        value,
        crate::log::FC_MAX_LOG_OBJECT_DEPTH,
    )?;
    Ok(configure_logging(&config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::{LogContext, LogMessage};
    use crate::log::appender::{Appender, AppenderPtr};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Capture {
        messages: Arc<Mutex<Vec<String>>>,
    }

    impl Appender for Capture {
        fn log(&self, message: &LogMessage) {
            crate::log::lock(&self.messages).push(message.get_message());
        }
    }

    #[test]
    fn default_config_matches_the_cpp() {
        let config = LoggingConfig::default_config();
        assert_eq!(config.appenders.len(), 2);
        assert_eq!(config.appenders[0].name, "stderr");
        assert_eq!(config.appenders[0].type_name, "console");
        assert_eq!(config.appenders[1].name, "stdout");
        let stderr_args = config.appenders[0].args.get_object().unwrap();
        assert_eq!(
            stderr_args.get("stream").unwrap().as_string().unwrap(),
            "std_error"
        );
        assert_eq!(
            stderr_args.get("level_colors").unwrap().get_array().unwrap().len(),
            3
        );
        assert_eq!(config.loggers.len(), 1);
        assert_eq!(config.loggers[0].name, "default");
        assert_eq!(config.loggers[0].level.as_option(), Some(&LogLevel::Debug));
        assert_eq!(config.loggers[0].appenders, vec!["stderr".to_string()]);
    }

    #[test]
    fn logging_config_from_variant() {
        let mut appender_object = MutableVariantObject::new();
        appender_object
            .set("name", Variant::from("a"))
            .set("type", Variant::from("console"))
            .set("args", Variant::Object(crate::variant_object::VariantObject::new()))
            .set("enabled", Variant::from(false));
        let mut logger_object = MutableVariantObject::new();
        logger_object
            .set("name", Variant::from("child"))
            .set("parent", Variant::from("root"))
            .set("level", Variant::from("debug"))
            .set("additivity", Variant::from(true))
            .set("appenders", Variant::Array(vec![Variant::from("a")]));
        let mut object = MutableVariantObject::new();
        object
            .set("includes", Variant::Array(vec![Variant::from("other.json")]))
            .set(
                "appenders",
                Variant::Array(vec![Variant::Object(appender_object.into_object())]),
            )
            .set(
                "loggers",
                Variant::Array(vec![Variant::Object(logger_object.into_object())]),
            );
        let variant = Variant::Object(object.into_object());
        let config = LoggingConfig::from_variant(&variant).unwrap();
        assert_eq!(config.includes, vec!["other.json".to_string()]);
        assert_eq!(config.appenders[0].name, "a");
        assert!(!config.appenders[0].enabled);
        assert_eq!(config.loggers[0].name, "child");
        assert_eq!(config.loggers[0].parent.as_option(), Some(&"root".to_string()));
        assert_eq!(config.loggers[0].level.as_option(), Some(&LogLevel::Debug));
        assert!(config.loggers[0].additivity);

        let round_trip = config.to_variant(200).unwrap();
        let restored = LoggingConfig::from_variant(&round_trip).unwrap();
        assert_eq!(restored.includes, config.includes);
        assert_eq!(restored.appenders.len(), config.appenders.len());
        assert_eq!(restored.appenders[0].name, config.appenders[0].name);
        assert_eq!(restored.appenders[0].type_name, config.appenders[0].type_name);
        assert_eq!(restored.appenders[0].enabled, config.appenders[0].enabled);
        // Variant's C++-style `==` never equates two objects; `identical` does.
        assert!(restored.appenders[0].args.identical(&config.appenders[0].args));
        assert_eq!(restored.loggers, config.loggers);

        // Missing members keep their defaults.
        let empty = LoggingConfig::from_variant(&Variant::Object(
            crate::variant_object::VariantObject::new(),
        ))
        .unwrap();
        assert_eq!(empty, LoggingConfig::default());
    }

    #[test]
    fn configure_logging_builds_the_hierarchy() {
        let _guard = crate::log::test_lock();
        let capture = Capture::default();
        let capture_for_factory = capture.clone();
        appender::register_appender(
            "capture-config-test",
            Arc::new(move |_args: &Variant| {
                Ok(Arc::new(capture_for_factory.clone()) as AppenderPtr)
            }),
        );

        let mut appender_object = MutableVariantObject::new();
        appender_object
            .set("name", Variant::from("capture"))
            .set("type", Variant::from("capture-config-test"))
            .set("args", Variant::Object(crate::variant_object::VariantObject::new()));
        let mut child = MutableVariantObject::new();
        child
            .set("name", Variant::from("child"))
            .set("parent", Variant::from("root"))
            .set("level", Variant::from("debug"))
            .set("appenders", Variant::Array(vec![Variant::from("capture")]));
        let mut root = MutableVariantObject::new();
        root.set("name", Variant::from("root"))
            .set("level", Variant::from("warn"));
        let mut object = MutableVariantObject::new();
        object
            .set(
                "appenders",
                Variant::Array(vec![Variant::Object(appender_object.into_object())]),
            )
            .set(
                "loggers",
                Variant::Array(vec![
                    Variant::Object(child.into_object()),
                    Variant::Object(root.into_object()),
                ]),
            );

        assert!(configure_logging_from_variant(&Variant::Object(object.into_object())).unwrap());

        let child = Logger::get("child");
        assert_eq!(child.get_log_level(), LogLevel::Debug);
        assert_eq!(child.get_parent().unwrap().name(), "root");
        assert_eq!(child.get_appenders().len(), 1);
        let root = Logger::get("root");
        assert_eq!(root.get_log_level(), LogLevel::Warn);

        child.log(LogMessage::with_data(
            LogContext::default(),
            "configured ${x}",
            crate::exception::data(&[("x", Variant::from(1))]),
        ));
        assert_eq!(*crate::log::lock(&capture.messages), vec!["configured 1"]);
    }

    #[test]
    fn configure_logging_reports_bad_appenders() {
        let _guard = crate::log::test_lock();
        appender::register_appender(
            "rejecting-config-test",
            Arc::new(|_args: &Variant| -> Result<AppenderPtr, LogError> {
                Err(LogError::InvalidConfig("rejected".to_string()))
            }),
        );
        let mut appender_object = MutableVariantObject::new();
        appender_object
            .set("name", Variant::from("bad"))
            .set("type", Variant::from("rejecting-config-test"));
        let mut object = MutableVariantObject::new();
        object.set(
            "appenders",
            Variant::Array(vec![Variant::Object(appender_object.into_object())]),
        );
        assert!(!configure_logging_from_variant(&Variant::Object(object.into_object())).unwrap());
    }
}
