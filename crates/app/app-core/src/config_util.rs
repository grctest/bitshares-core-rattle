//! Port of `libraries/app/config_util.cpp` and
//! `libraries/app/include/graphene/app/config_util.hpp`.
//!
//! [`load_configuration_options`] makes sure `config.ini` and `logging.ini`
//! exist in the data directory, reads the witness-node options out of
//! `config.ini`, and applies the logging configuration from `logging.ini`
//! (or, for an old data directory, from the logging sections of
//! `config.ini`).
//!
//! ## Deliberate differences
//!
//! - `boost::program_options::variables_map` cannot be extended through the
//!   [`util_misc::program_options`] API, and the C++ merges the command line
//!   and the config file into one map. [`OptionsMap`] keeps the two layers
//!   apart and applies Boost's `store` precedence: an explicit command-line
//!   value wins, then the config file (which also replaces a command-line
//!   value that is only the option's default), then a command-line default.
//! - `boost::property_tree::ini_parser` is replaced by a small [`IniFile`]
//!   parser. It keeps the sections and `key=value` pairs the logging and
//!   node configuration use; comments after a value and duplicate sections
//!   are supported.
//! - `fc::configure_logging` is called with the ported
//!   [`LoggingConfig`](fc_base::log::logger_config::LoggingConfig) values.
//! - `fc::exists`, `fc::create_directories` and `fc::path` are
//!   `std::path`/`std::fs` operations.
//! - Errors are returned as [`ConfigError`] instead of thrown
//!   `fc::exception`s. The logging loader keeps the C++ behavior of warning
//!   and returning `false` instead of propagating them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fc_base::exception::LogLevel;
use fc_base::log::console_appender::{Color, ConsoleAppenderConfig, LevelColor, Stream};
use fc_base::log::file_appender::FileAppenderConfig;
use fc_base::log::logger_config::{
    configure_logging, AppenderConfig, LoggerConfig, LoggingConfig,
};
use fc_base::optional::Optional;
use fc_base::time::{days, minutes};
use fc_base::variant::{ToVariant, VariantError};
use chain_types::config::MAX_NESTED_OBJECTS;
use util_misc::program_options::{
    FromOptionValue, OptionSpec, OptionsDescription, OptionsError, ParsedOption, ParsedOptions,
    VariablesMap,
};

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

/// `GRAPHENE_MAX_NESTED_OBJECTS`: the depth limit for variant conversions.
pub const GRAPHENE_MAX_NESTED_OBJECTS: u32 = MAX_NESTED_OBJECTS as u32;

/// The prefix of a console-appender section in the logging INI.
pub const CONSOLE_APPENDER_SECTION_PREFIX: &str = "log.console_appender.";
/// The prefix of a file-appender section in the logging INI.
pub const FILE_APPENDER_SECTION_PREFIX: &str = "log.file_appender.";
/// The prefix of a logger section in the logging INI.
pub const LOGGER_SECTION_PREFIX: &str = "logger.";

/// A failure while loading the configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// Reading or writing a file failed.
    Io {
        /// The file involved.
        path: PathBuf,
        /// The operating system's error.
        error: std::io::Error,
    },
    /// The INI text is malformed.
    Ini {
        /// The file, when the text came from one.
        path: Option<PathBuf>,
        /// The 1-based line number.
        line: usize,
        /// What is wrong with it.
        message: String,
    },
    /// Storing a parsed option failed.
    Options(OptionsError),
    /// A variant conversion failed.
    Variant(VariantError),
    /// A value in the configuration is not usable.
    Log(String),
    /// A required key is missing from a section.
    MissingKey {
        /// The section name.
        section: String,
        /// The key.
        key: String,
    },
}

impl ConfigError {
    fn io(path: &Path, error: std::io::Error) -> Self {
        ConfigError::Io {
            path: path.to_path_buf(),
            error,
        }
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io { path, error } => {
                write!(f, "{}: {error}", path.display())
            }
            ConfigError::Ini {
                path,
                line,
                message,
            } => match path {
                Some(path) => write!(f, "{}:{line}: {message}", path.display()),
                None => write!(f, "line {line}: {message}"),
            },
            ConfigError::Options(error) => write!(f, "{error}"),
            ConfigError::Variant(error) => write!(f, "{}", error.message()),
            ConfigError::Log(message) => f.write_str(message),
            ConfigError::MissingKey { section, key } => {
                write!(f, "section [{section}] has no '{key}'")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<OptionsError> for ConfigError {
    fn from(error: OptionsError) -> Self {
        ConfigError::Options(error)
    }
}

impl From<VariantError> for ConfigError {
    fn from(error: VariantError) -> Self {
        ConfigError::Variant(error)
    }
}

/// A parsed INI file: sections (the unnamed top level is `""`) of ordered
/// key/value pairs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IniFile {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl IniFile {
    /// Parse INI text.
    ///
    /// A line is blank, a comment (`#` or `;`), a section header
    /// `[name]`, or a `key = value` pair. Anything else is an error.
    ///
    /// Boost's ini_parser supports comments after a value (e.g. `key = value # comment`)
    /// and duplicate sections (later values override earlier ones). Both are reproduced here.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut ini = IniFile::default();
        let mut section = String::new();
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let Some(name) = rest.strip_suffix(']') else {
                    return Err(ConfigError::Ini {
                        path: None,
                        line: line_number,
                        message: format!("unterminated section header '{line}'"),
                    });
                };
                section = name.trim().to_string();
                // Duplicate sections: keep the existing section, later values override.
                ini.sections.entry(section.clone()).or_default();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(ConfigError::Ini {
                    path: None,
                    line: line_number,
                    message: format!("expected 'key = value', found '{line}'"),
                });
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(ConfigError::Ini {
                    path: None,
                    line: line_number,
                    message: "empty key".to_string(),
                });
            }
            // Boost's ini_parser supports inline comments after values.
            // Strip comments starting with # or ; that are not inside quotes.
            let value = value.trim();
            let value = if let Some(rest) = strip_inline_comment(value) {
                rest.trim().to_string()
            } else {
                value.to_string()
            };
            // Duplicate keys in the same section: later values override.
            ini.sections
                .entry(section.clone())
                .or_default()
                .insert(key.to_string(), value);
        }
        Ok(ini)
    }

    /// Strip an inline comment from a value, if present.
    ///
    /// Boost's ini_parser treats `#` and `;` as comment start only when they
    /// appear after whitespace. A `#` or `;` inside quotes is preserved.
    /// Read and parse a file, reporting its path in errors.
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let text =
            std::fs::read_to_string(path).map_err(|error| ConfigError::io(path, error))?;
        Self::parse(&text).map_err(|error| match error {
            ConfigError::Ini {
                line, message, ..
            } => ConfigError::Ini {
                path: Some(path.to_path_buf()),
                line,
                message,
            },
            other => other,
        })
    }

    /// One section, if present.
    pub fn section(&self, name: &str) -> Option<&BTreeMap<String, String>> {
        self.sections.get(name)
    }

    /// One value, if present.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections
            .get(section)
            .and_then(|entries| entries.get(key))
            .map(String::as_str)
    }

    /// The sections in name order.
    pub fn sections(&self) -> impl Iterator<Item = (&String, &BTreeMap<String, String>)> {
        self.sections.iter()
    }
}

/// Strip an inline comment from a value, if present.
///
/// Boost's ini_parser treats `#` and `;` as comment start only when they
/// appear after whitespace. A `#` or `;` inside quotes is preserved.
pub fn strip_inline_comment(value: &str) -> Option<&str> {
    // Find the first unquoted # or ; that follows whitespace.
    let bytes = value.as_bytes();
    let mut in_quotes = false;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => in_quotes = !in_quotes,
            b'#' | b';' if !in_quotes && i > 0 && bytes[i - 1] == b' ' => {
                return Some(&value[..i]);
            }
            _ => {}
        }
    }
    None
}

/// The command-line variables map plus the config-file variables map.
///
/// This is the C++ `boost::program_options::variables_map` after the command
/// line and `config.ini` have both been stored into it. A key is looked up in
/// the command line first and in the config file second.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionsMap {
    command_line: VariablesMap,
    config_file: VariablesMap,
    /// Keys where the config file must win over a command-line value that is
    /// only the option's default.
    ///
    /// Boost's `variables_map` records whether a value was defaulted, and a
    /// later `store` replaces a defaulted value but not an explicit one. The
    /// ported [`VariablesMap`] does not record that flag, so it is
    /// reconstructed from the description: a command-line value equal to the
    /// option's default counts as defaulted.
    config_wins: BTreeSet<String>,
}

impl OptionsMap {
    /// An empty map, as `bpo::variables_map options;`.
    pub fn new() -> Self {
        OptionsMap::default()
    }

    /// The map with command-line values, before a config file is loaded.
    pub fn with_command_line(command_line: VariablesMap) -> Self {
        OptionsMap {
            command_line,
            config_file: VariablesMap::default(),
            config_wins: BTreeSet::new(),
        }
    }

    /// The map with config-file values only.
    pub fn with_config_file(config_file: VariablesMap) -> Self {
        OptionsMap {
            command_line: VariablesMap::default(),
            config_file,
            config_wins: BTreeSet::new(),
        }
    }

    /// The command-line layer.
    pub fn command_line(&self) -> &VariablesMap {
        &self.command_line
    }

    /// The config-file layer.
    pub fn config_file(&self) -> &VariablesMap {
        &self.config_file
    }

    /// Replace the config-file layer, as `bpo::store` does for a config file.
    ///
    /// A command-line value that is only `description`'s default for its
    /// option is marked as overridable, which is Boost's "defaulted value"
    /// rule.
    pub fn set_config_file(&mut self, config_file: VariablesMap, description: &OptionsDescription) {
        self.config_wins.clear();
        for option in description.options() {
            let Some(default) = option.default_value_text() else {
                continue;
            };
            if self.command_line.value(option.name()) == Some(default)
                && config_file.count(option.name()) > 0
            {
                self.config_wins.insert(option.name().to_string());
            }
        }
        self.config_file = config_file;
    }

    /// Whether neither layer has any option.
    pub fn is_empty(&self) -> bool {
        self.command_line == VariablesMap::default()
            && self.config_file == VariablesMap::default()
    }

    /// `options.count(key)`: 0 or 1, whichever layer has the key.
    pub fn count(&self, key: &str) -> usize {
        if self.command_line.count(key) > 0 || self.config_file.count(key) > 0 {
            1
        } else {
            0
        }
    }

    /// Whether the key is in either layer.
    pub fn contains(&self, key: &str) -> bool {
        self.count(key) > 0
    }

    /// The stored text of a value option.
    ///
    /// Precedence: an explicit command-line value, then the config file (or
    /// the config file over a defaulted command-line value), then a
    /// command-line default.
    pub fn value(&self, key: &str) -> Option<&str> {
        if self.config_wins.contains(key) {
            if let Some(value) = self.config_file.value(key) {
                return Some(value);
            }
        }
        self.command_line
            .value(key)
            .or_else(|| self.config_file.value(key))
    }

    /// `options[key].as<T>()`, with the same precedence as [`OptionsMap::value`].
    pub fn get<T: FromOptionValue>(&self, key: &str) -> Result<Option<T>, OptionsError> {
        if self.config_wins.contains(key) {
            if let Some(value) = self.config_file.get::<T>(key)? {
                return Ok(Some(value));
            }
        }
        match self.command_line.get::<T>(key)? {
            Some(value) => Ok(Some(value)),
            None => self.config_file.get::<T>(key),
        }
    }

    /// All values of a composing option, or the single value for a regular option.
    pub fn get_values(&self, key: &str) -> Result<Option<&util_misc::program_options::StoredValue>, util_misc::program_options::OptionsError> {
        Ok(self.command_line
            .values(key)
            .or_else(|| self.config_file.values(key)))
    }
}

/// `options.add_options()(...)`: append an option to a description.
///
/// [`OptionsDescription`]'s builder consumes `self`, so this takes the
/// description back out and puts the extended one in its place.
pub fn add_option(description: &mut OptionsDescription, option: OptionSpec) {
    let current = std::mem::take(description);
    *description = current.add_option(option);
}

/// `options.add(other_options)`: append every option of another description.
pub fn extend_options(target: &mut OptionsDescription, source: &OptionsDescription) {
    let current = std::mem::take(target);
    *target = current.add_options(source.options().iter().cloned());
}

/// The C++ `deduplicator`: drop an option whose long name was already seen,
/// optionally rewriting it first.
struct Deduplicator {
    seen: BTreeSet<String>,
    modifier: Option<fn(&OptionSpec) -> Option<OptionSpec>>,
}

impl Deduplicator {
    fn new(modifier: Option<fn(&OptionSpec) -> Option<OptionSpec>>) -> Self {
        Deduplicator {
            seen: BTreeSet::new(),
            modifier,
        }
    }

    /// `next(option)`: the option to keep, or `None` for a duplicate.
    fn next(&mut self, option: &OptionSpec) -> Option<OptionSpec> {
        let name = option.name().to_string();
        if !self.seen.insert(name) {
            return None;
        }
        match self.modifier {
            Some(modifier) => modifier(option),
            None => Some(option.clone()),
        }
    }
}

/// The logging configuration written by [`create_logging_config_file`].
pub fn default_logging_config_text() -> String {
    let mut out = String::new();
    out.push_str(
        "# declare an appender named \"stderr\" that writes messages to the console\n\
         [log.console_appender.stderr]\n\
         stream=std_error\n\n\
         # declare an appender named \"default\" that writes messages to default.log\n\
         [log.file_appender.default]\n\
         # filename can be absolute or relative to this config file\n\
         filename=logs/default/default.log\n\
         # Rotate log every ? minutes, if leave out default to 60\n\
         rotation_interval=60\n\
         # how long will logs be kept (in days), if leave out default to 1\n\
         rotation_limit=7\n\n\
         # declare an appender named \"p2p\" that writes messages to p2p.log\n\
         [log.file_appender.p2p]\n\
         # filename can be absolute or relative to this config file\n\
         filename=logs/p2p/p2p.log\n\
         # Rotate log every ? minutes, if leave out default to 60\n\
         rotation_interval=60\n\
         # how long will logs be kept (in days), if leave out default to 1\n\
         rotation_limit=7\n\n\
         # declare an appender named \"rpc\" that writes messages to rpc.log\n\
         [log.file_appender.rpc]\n\
         # filename can be absolute or relative to this config file\n\
         filename=logs/rpc/rpc.log\n\
         # Rotate log every ? minutes, if leave out default to 60\n\
         rotation_interval=60\n\
         # how long will logs be kept (in days), if leave out default to 1\n\
         rotation_limit=7\n\n\
         # route any messages logged to the default logger to the \"stderr\" appender and\n\
         # \"default\" appender we declared above, if they are info level or higher\n\
         [logger.default]\n\
         level=info\n\
         appenders=stderr,default\n\n\
         # route messages sent to the \"p2p\" logger to the \"p2p\" appender declared above\n\
         [logger.p2p]\n\
         level=warn\n\
         appenders=p2p\n\n\
         # route messages sent to the \"rpc\" logger to the \"rpc\" appender declared above\n\
         [logger.rpc]\n\
         level=error\n\
         appenders=rpc\n\n",
    );
    out
}

/// `load_logging_config_from_ini_file`: the logging configuration in an INI
/// file, or `None` when it has no logging sections.
pub fn load_logging_config_from_ini_file(
    config_ini_filename: &Path,
) -> Result<Option<LoggingConfig>, ConfigError> {
    let ini = IniFile::read(config_ini_filename)?;
    let mut logging_config = LoggingConfig::default();
    let mut found_logging_config = false;

    for (section_name, section_tree) in ini.sections() {
        if let Some(name) = section_name.strip_prefix(CONSOLE_APPENDER_SECTION_PREFIX) {
            let stream_name = section_tree.get("stream").ok_or_else(|| {
                ConfigError::MissingKey {
                    section: section_name.clone(),
                    key: "stream".to_string(),
                }
            })?;
            let stream = Stream::from_name(stream_name).ok_or_else(|| {
                ConfigError::Log(format!("unknown console appender stream '{stream_name}'"))
            })?;
            // stdout/stderr come from the ini file; everything else is
            // hard-coded here, as in the C++.
            let mut console_appender_config = ConsoleAppenderConfig::default();
            console_appender_config.stream = stream;
            console_appender_config.level_colors = vec![
                LevelColor::new(LogLevel::Debug, Color::Green),
                LevelColor::new(LogLevel::Warn, Color::Brown),
                LevelColor::new(LogLevel::Error, Color::Cyan),
            ];
            logging_config.appenders.push(AppenderConfig::new(
                name,
                "console",
                console_appender_config.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
            ));
            found_logging_config = true;
        } else if let Some(name) = section_name.strip_prefix(FILE_APPENDER_SECTION_PREFIX) {
            let filename = section_tree.get("filename").ok_or_else(|| {
                ConfigError::MissingKey {
                    section: section_name.clone(),
                    key: "filename".to_string(),
                }
            })?;
            let mut file_name = PathBuf::from(filename);
            if file_name.is_relative() {
                let absolute = if config_ini_filename.is_absolute() {
                    config_ini_filename.to_path_buf()
                } else {
                    std::env::current_dir()
                        .map_err(|error| ConfigError::io(config_ini_filename, error))?
                        .join(config_ini_filename)
                };
                file_name = absolute.parent().unwrap_or(Path::new("")).join(file_name);
            }

            let interval = parse_optional_int(section_tree, "rotation_interval", 60)?;
            let limit = parse_optional_int(section_tree, "rotation_limit", 1)?;

            let mut file_appender_config = FileAppenderConfig::new(file_name);
            file_appender_config.flush = true;
            file_appender_config.rotate = true;
            file_appender_config.rotation_interval = minutes(i64::from(interval));
            file_appender_config.rotation_limit = days(i64::from(limit));
            logging_config.appenders.push(AppenderConfig::new(
                name,
                "file",
                file_appender_config.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
            ));
            found_logging_config = true;
        } else if let Some(name) = section_name.strip_prefix(LOGGER_SECTION_PREFIX) {
            let level_string = section_tree.get("level").ok_or_else(|| {
                ConfigError::MissingKey {
                    section: section_name.clone(),
                    key: "level".to_string(),
                }
            })?;
            let appenders_string = section_tree.get("appenders").ok_or_else(|| {
                ConfigError::MissingKey {
                    section: section_name.clone(),
                    key: "appenders".to_string(),
                }
            })?;
            let level = LogLevel::from_str(level_string).ok_or_else(|| {
                ConfigError::Log(format!("unknown log level '{level_string}'"))
            })?;
            let mut logger_config = LoggerConfig::new(name);
            logger_config.level = Optional::from_value(level);
            logger_config.appenders = split_compressed(appenders_string, &[' ', ',']);
            logging_config.loggers.push(logger_config);
            found_logging_config = true;
        }
    }

    if found_logging_config {
        Ok(Some(logging_config))
    } else {
        Ok(None)
    }
}

/// `section_tree.get_optional<int>(key).get_value_or(default)`.
fn parse_optional_int(
    section: &BTreeMap<String, String>,
    key: &str,
    default: i32,
) -> Result<i32, ConfigError> {
    match section.get(key) {
        Some(text) => text
            .trim()
            .parse::<i32>()
            .map_err(|_| ConfigError::Log(format!("'{text}' is not an integer for '{key}'"))),
        None => Ok(default),
    }
}

/// `boost::split(.., is_any_of(" ,"), token_compress_on)`.
fn split_compressed(text: &str, separators: &[char]) -> Vec<String> {
    text.split(|c| separators.contains(&c))
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// `load_logging_config_file`: apply the logging configuration, returning
/// whether one was found. Parse errors are logged and leave the default.
pub fn load_logging_config_file(config_ini_path: &Path) -> bool {
    match load_logging_config_from_ini_file(config_ini_path) {
        Ok(Some(logging_config)) => {
            configure_logging(&logging_config);
            true
        }
        Ok(None) => false,
        Err(error) => {
            wlog!(
                "Error parsing logging config from logging config file ${config}, using default config",
                ("config", config_ini_path.display().to_string())
            );
            let _ = error;
            false
        }
    }
}

/// The unique options of a description, in declaration order.
fn unique_options(cfg_options: &OptionsDescription) -> OptionsDescription {
    let mut dedup = Deduplicator::new(None);
    let mut unique = OptionsDescription::new("BitShares Witness Node");
    for option in cfg_options.options() {
        if let Some(option) = dedup.next(option) {
            unique = unique.add_option(option);
        }
    }
    unique
}

/// `load_config_file`: read the INI values into the config-file layer.
pub fn load_config_file(
    config_ini_path: &Path,
    cfg_options: &OptionsDescription,
    options: &mut OptionsMap,
) -> Result<(), ConfigError> {
    let ini = IniFile::read(config_ini_path)?;
    let unique = unique_options(cfg_options);

    let mut parsed = ParsedOptions::default();
    for (section, entries) in ini.sections() {
        for (key, value) in entries {
            let name = if section.is_empty() {
                key.clone()
            } else {
                format!("{section}.{key}")
            };
            parsed.options.push(ParsedOption {
                name,
                // An empty value is a flag given without one, as in
                // `replay-blockchain =`.
                value: if value.is_empty() {
                    None
                } else {
                    Some(value.clone())
                },
            });
        }
    }
    options.set_config_file(parsed.store(&unique)?, &unique);
    Ok(())
}

/// `new_option_description(name, value, description)`.
fn new_option_description(name: &str, default: Option<&str>, description: &str) -> OptionSpec {
    match default {
        Some(default) => OptionSpec::value(name)
            .default_value(default)
            .describe(description),
        None => OptionSpec::value(name).describe(description),
    }
}

/// `create_new_config_file`: write every unique option with its default.
pub fn create_new_config_file(
    config_ini_path: &Path,
    data_dir: &Path,
    cfg_options: &OptionsDescription,
) -> Result<(), ConfigError> {
    ilog!(
        "Writing new config file at ${path}",
        ("path", config_ini_path.display().to_string())
    );
    if !data_dir.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| ConfigError::io(data_dir, error))?;
    }

    // The C++ gives these two options a default just for the generated file.
    let modify_option_defaults = |option: &OptionSpec| -> Option<OptionSpec> {
        match option.name() {
            "partial-operations" => Some(new_option_description(
                option.name(),
                Some("true"),
                option.description(),
            )),
            "max-ops-per-account" => Some(new_option_description(
                option.name(),
                Some("100"),
                option.description(),
            )),
            _ => Some(option.clone()),
        }
    };
    let mut dedup = Deduplicator::new(Some(modify_option_defaults));

    let mut out = String::new();
    let surrounding = "=".repeat(78);
    for option in cfg_options.options() {
        let Some(option) = dedup.next(option) else {
            continue;
        };

        if option.name().starts_with("plugin-cfg-header-") {
            out.push('\n');
            out.push_str(&format!("# {surrounding}\n"));
            out.push_str(&format!("# {}\n", option.description()));
            out.push_str(&format!("# {surrounding}\n"));
            out.push('\n');
            continue;
        }

        if !option.description().is_empty() {
            out.push_str(&format!("# {}\n", option.description()));
        }
        match option_default_example(&option) {
            // No default: leave the option commented out.
            None => out.push_str(&format!("# {} = \n", option.name())),
            Some(example) if example.is_empty() => {
                // A boolean switch.
                out.push_str(&format!("{} = false\n", option.name()));
            }
            Some(example) => {
                // The string is formatted "arg (=<interesting part>)".
                let interesting = &example[6..example.len() - 1];
                out.push_str(&format!("{} = {}\n", option.name(), interesting));
            }
        }
        out.push('\n');
    }

    out.push_str(&format!(
        "\n# {surrounding}\n\
         # logging options\n\
         # {surrounding}\n\
         #\n\
         # Logging configuration is loaded from logging.ini by default.\n\
         # If logging.ini exists, logging configuration added in this file will be ignored.\n"
    ));

    std::fs::write(config_ini_path, out)
        .map_err(|error| ConfigError::io(config_ini_path, error))
}

/// `option_description::format_parameter()`, or `None` when the option has no
/// default (Boost's `apply_default` returns false).
fn option_default_example(option: &OptionSpec) -> Option<String> {
    if !option.takes_value() {
        return None;
    }
    if let Some(default) = option.default_value_text() {
        return Some(format!("arg (={default})"));
    }
    // An implicit value is not a default: Boost's apply_default ignores it.
    None
}

/// `create_logging_config_file`: write the default logging INI.
pub fn create_logging_config_file(
    config_ini_path: &Path,
    data_dir: &Path,
) -> Result<(), ConfigError> {
    ilog!(
        "Writing new config file at ${path}",
        ("path", config_ini_path.display().to_string())
    );
    if !data_dir.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| ConfigError::io(data_dir, error))?;
    }
    std::fs::write(config_ini_path, default_logging_config_text())
        .map_err(|error| ConfigError::io(config_ini_path, error))
}

/// `load_configuration_options(data_dir, cfg_options, options)`.
pub fn load_configuration_options(
    data_dir: &Path,
    cfg_options: &OptionsDescription,
    options: &mut OptionsMap,
) -> Result<(), ConfigError> {
    let config_ini_path = data_dir.join("config.ini");
    let logging_ini_path = data_dir.join("logging.ini");

    if !config_ini_path.exists() && logging_ini_path.exists() {
        // This is an uncommon case: logging is configured, the node is not.
        create_new_config_file(&config_ini_path, data_dir, cfg_options)?;
    } else if !config_ini_path.exists() {
        // Create the default config.ini and logging.ini.
        create_new_config_file(&config_ini_path, data_dir, cfg_options)?;
        create_logging_config_file(&logging_ini_path, data_dir)?;
    }

    // Load the witness-node configuration.
    load_config_file(&config_ini_path, cfg_options, options)?;

    // Load the logging configuration.
    if logging_ini_path.exists() {
        load_logging_config_file(&logging_ini_path);
    } else {
        // This is the legacy config.ini case.
        load_logging_config_file(&config_ini_path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "app-core-config-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn options_description() -> OptionsDescription {
        OptionsDescription::new("Test options")
            .add_option(OptionSpec::value("option1").describe("first"))
            .add_option(OptionSpec::value("option2").describe("second"))
            .add_option(
                OptionSpec::value("with-default")
                    .default_value("42")
                    .describe("has a default"),
            )
            .add_option(
                OptionSpec::value("rpc-endpoint")
                    .implicit_value("127.0.0.1:8090")
                    .describe("rpc"),
            )
            .add_option(OptionSpec::flag("a-flag").describe("a flag"))
    }

    #[test]
    fn ini_parsing() {
        let ini = IniFile::parse(
            "# comment\n\
             ; another\n\
             root = 1\n\
             [section]\n\
             key = value with spaces \n\
             empty =\n\
             [log.file_appender.default]\n\
             filename = logs/default.log\n",
        )
        .unwrap();
        assert_eq!(ini.get("", "root"), Some("1"));
        assert_eq!(ini.get("section", "key"), Some("value with spaces"));
        assert_eq!(ini.get("section", "empty"), Some(""));
        assert_eq!(
            ini.get("log.file_appender.default", "filename"),
            Some("logs/default.log")
        );
        assert_eq!(ini.sections().count(), 3);
    }

    #[test]
    fn malformed_ini_is_an_error() {
        assert!(IniFile::parse("no equals sign\n").is_err());
        assert!(IniFile::parse("[unterminated\nkey = 1\n").is_err());
        assert!(IniFile::parse(" = value\n").is_err());
    }

    #[test]
    fn config_file_values_and_defaults() {
        let dir = temp_dir("values");
        let config = dir.join("config.ini");
        std::fs::write(&config, "option1=is present\noption2=1\n").unwrap();

        let mut options = OptionsMap::new();
        load_config_file(&config, &options_description(), &mut options).unwrap();
        assert_eq!(options.count("option1"), 1);
        assert_eq!(options.value("option1"), Some("is present"));
        assert_eq!(options.get::<u32>("option2").unwrap(), Some(1));
        // A default from the description fills a missing key.
        assert_eq!(options.get::<u32>("with-default").unwrap(), Some(42));
        // An option with neither value nor default is absent.
        assert_eq!(options.count("rpc-endpoint"), 0);
        // An empty value is a flag given without a value.
        std::fs::write(&config, "a-flag=\n").unwrap();
        let mut options = OptionsMap::new();
        load_config_file(&config, &options_description(), &mut options).unwrap();
        assert_eq!(options.count("a-flag"), 1);
    }

    #[test]
    fn command_line_wins_over_config_file() {
        let description = options_description();
        let cli = util_misc::program_options::parse_command_line(
            &[
                "prog".to_string(),
                "--option1".to_string(),
                "from cli".to_string(),
            ],
            &description,
        )
        .unwrap();
        let config = dir_of_config("option1=from config\noption2=2\n");
        let mut options = OptionsMap::with_command_line(cli);
        load_config_file(&config, &description, &mut options).unwrap();
        assert_eq!(options.value("option1"), Some("from cli"));
        assert_eq!(options.value("option2"), Some("2"));
    }

    fn dir_of_config(text: &str) -> PathBuf {
        let dir = temp_dir("merge");
        let path = dir.join("config.ini");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn config_overrides_a_defaulted_command_line_value() {
        let description = OptionsDescription::new("defaults")
            .add_option(OptionSpec::value("limited").default_value("100"))
            .add_option(OptionSpec::value("explicit"));
        let cli = util_misc::program_options::parse_command_line(
            &["prog".to_string(), "--explicit".to_string(), "5".to_string()],
            &description,
        )
        .unwrap();
        let config = dir_of_config("limited=7\nexplicit=8\n");
        let mut options = OptionsMap::with_command_line(cli);
        load_config_file(&config, &description, &mut options).unwrap();
        // The CLI value was only the default, so the config file replaces it.
        assert_eq!(options.get::<u32>("limited").unwrap(), Some(7));
        // The explicit CLI value stays.
        assert_eq!(options.get::<u32>("explicit").unwrap(), Some(5));
    }

    #[test]
    fn missing_config_files_are_created() {
        let dir = temp_dir("missing");
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &options_description(), &mut options).unwrap();

        let config = dir.join("config.ini");
        let logging = dir.join("logging.ini");
        assert!(config.exists());
        assert!(logging.exists());
        assert!(std::fs::metadata(&config).unwrap().len() > 0);
        assert!(std::fs::metadata(&logging).unwrap().len() > 0);

        // The generated config starts every option commented out.
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("# rpc-endpoint = "));
        assert!(text.contains("# a-flag = "));
        assert!(text.contains("# has a default"));
        assert!(text.contains("with-default = 42"));
        assert!(text.contains("# logging options"));
    }

    #[test]
    fn existing_config_does_not_create_logging_ini() {
        let dir = temp_dir("existing");
        std::fs::write(dir.join("config.ini"), "option1 = x\n").unwrap();
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &options_description(), &mut options).unwrap();
        assert!(!dir.join("logging.ini").exists());
        assert_eq!(options.value("option1"), Some("x"));
    }

    #[test]
    fn logging_ini_is_loaded_and_applied() {
        let dir = temp_dir("logging");
        let logging = dir.join("logging.ini");
        std::fs::write(
            &logging,
            "[log.file_appender.app-core-test]\n\
             filename=app-core-test.log\n\
             rotation_interval=5\n\
             rotation_limit=2\n\
             [logger.app-core-test]\n\
             level=info\n\
             appenders=app-core-test\n",
        )
        .unwrap();
        // The global logger registry is shared by the parallel tests, so the
        // loaded configuration is checked directly and only the outcome of
        // applying it is asserted.
        let config = load_logging_config_from_ini_file(&logging).unwrap().unwrap();
        assert_eq!(config.appenders.len(), 1);
        assert_eq!(config.loggers.len(), 1);
        assert_eq!(config.loggers[0].level.as_option(), Some(&LogLevel::Info));
        assert!(load_logging_config_file(&logging));
    }

    #[test]
    fn logging_config_parsing_keeps_the_cpp_shapes() {
        let dir = temp_dir("logging-parse");
        let ini = dir.join("logging.ini");
        std::fs::write(
            &ini,
            "[log.console_appender.console]\n\
             stream=std_error\n\
             [log.file_appender.file]\n\
             filename=relative.log\n\
             [logger.root]\n\
             level=debug\n\
             appenders=console, file\n",
        )
        .unwrap();
        let config = load_logging_config_from_ini_file(&ini).unwrap().unwrap();
        assert_eq!(config.appenders.len(), 2);
        assert_eq!(config.appenders[0].name, "console");
        assert_eq!(config.appenders[0].type_name, "console");
        assert_eq!(config.appenders[1].name, "file");
        // The relative file name is relative to the INI file's directory.
        let file_args = config.appenders[1]
            .args
            .get_object()
            .unwrap()
            .get("filename")
            .unwrap()
            .as_string()
            .unwrap();
        assert_eq!(PathBuf::from(file_args), dir.join("relative.log"));
        assert_eq!(config.loggers.len(), 1);
        assert_eq!(config.loggers[0].name, "root");
        assert_eq!(config.loggers[0].level.as_option(), Some(&LogLevel::Debug));
        assert_eq!(config.loggers[0].appenders, vec!["console", "file"]);

        // A file with no logging sections yields no config.
        let plain = dir.join("plain.ini");
        std::fs::write(&plain, "option = 1\n").unwrap();
        assert_eq!(load_logging_config_from_ini_file(&plain).unwrap(), None);
    }

    #[test]
    fn legacy_config_ini_logging() {
        let dir = temp_dir("legacy");
        let config = dir.join("config.ini");
        std::fs::write(
            &config,
            "option1 = present\n\
             [log.file_appender.app-core-legacy]\n\
             filename=legacy.log\n\
             [logger.app-core-legacy]\n\
             level=warn\n\
             appenders=app-core-legacy\n",
        )
        .unwrap();
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &options_description(), &mut options).unwrap();
        assert!(!dir.join("logging.ini").exists());
        assert_eq!(options.value("option1"), Some("present"));
        // Without logging.ini the logging sections of config.ini are used.
        let logging = load_logging_config_from_ini_file(&config).unwrap().unwrap();
        assert_eq!(logging.loggers[0].name, "app-core-legacy");
        assert_eq!(logging.loggers[0].level.as_option(), Some(&LogLevel::Warn));
    }
}
