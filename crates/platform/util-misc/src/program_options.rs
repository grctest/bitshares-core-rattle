//! Port of `libraries/utilities/include/graphene/utilities/boost_program_options.hpp`
//! plus a small, std-only replacement for the parts of Boost.Program_options
//! that the BitShares programs use.
//!
//! [`get_program_option`] is the direct port of the C++ template: it copies a
//! value out of the parsed map only when the key is present.
//!
//! The parser supports long options (`--name value`, `--name=value`), short
//! options (`-n value`, `-nvalue`, grouped flags `-abc`), flags, options with
//! an implicit value, default values, positional arguments, the `--`
//! terminator, and help text. A token that starts with `-` (other than `-`
//! itself) is an option, so a negative number is a value only as
//! `--count=-5`, as in Boost.
//!
//! Not reproduced from Boost.Program_options:
//!
//! - long-option abbreviation/guessing (`--hel` for `--help`);
//! - `required`, `notifier` and `bool_switch`;
//! - the config-file and environment parsers;
//! - the `any`-based type erasure of `variables_map`: values are strings and
//!   [`FromOptionValue`] converts them;
//! - the exact help layout (column widths are computed, descriptions are not
//!   wrapped at 80 columns).
//!   (`composing` and `multitoken` are now supported.)

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::path::PathBuf;

/// An error from parsing or reading options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionsError {
    /// An option name that the description does not declare.
    UnknownOption { name: String },
    /// An option that needs a value was given none.
    MissingValue { name: String },
    /// A flag was given a value.
    UnexpectedValue { name: String },
    /// A value option was given more than once.
    DuplicateOption { name: String },
    /// A value could not be converted to the requested type.
    Conversion {
        key: String,
        value: String,
        expected: &'static str,
    },
}

impl fmt::Display for OptionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OptionsError::UnknownOption { name } => write!(f, "unrecognised option '{name}'"),
            OptionsError::MissingValue { name } => {
                write!(f, "the option '{name}' requires an argument")
            }
            OptionsError::UnexpectedValue { name } => {
                write!(f, "the option '{name}' does not take any arguments")
            }
            OptionsError::DuplicateOption { name } => {
                write!(f, "the option '{name}' was given more than once")
            }
            OptionsError::Conversion {
                key,
                value,
                expected,
            } => write!(
                f,
                "the value '{value}' of '{key}' is not a valid {expected}"
            ),
        }
    }
}

impl Error for OptionsError {}

/// A value that can be read from the parsed options.
///
/// This stands in for the `as<T>()` conversion of a Boost
/// `variables_map`.
pub trait FromOptionValue: Sized {
    /// The type name shown in [`OptionsError::Conversion`].
    const EXPECTED: &'static str;

    /// Convert the textual value, or `None` when it does not fit.
    fn from_option_value(value: &str) -> Option<Self>;
}

impl FromOptionValue for String {
    const EXPECTED: &'static str = "string";

    fn from_option_value(value: &str) -> Option<Self> {
        Some(value.to_string())
    }
}

impl FromOptionValue for bool {
    const EXPECTED: &'static str = "boolean";

    /// The spellings Boost's `validate` for `bool` accepts.
    fn from_option_value(value: &str) -> Option<Self> {
        match value {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        }
    }
}

impl FromOptionValue for u32 {
    const EXPECTED: &'static str = "32-bit unsigned integer";

    fn from_option_value(value: &str) -> Option<Self> {
        value.parse::<u32>().ok()
    }
}

impl FromOptionValue for u64 {
    const EXPECTED: &'static str = "64-bit unsigned integer";

    fn from_option_value(value: &str) -> Option<Self> {
        value.parse::<u64>().ok()
    }
}

impl FromOptionValue for i64 {
    const EXPECTED: &'static str = "64-bit signed integer";

    fn from_option_value(value: &str) -> Option<Self> {
        value.parse::<i64>().ok()
    }
}

impl FromOptionValue for usize {
    const EXPECTED: &'static str = "size";

    fn from_option_value(value: &str) -> Option<Self> {
        value.parse::<usize>().ok()
    }
}

impl FromOptionValue for PathBuf {
    const EXPECTED: &'static str = "path";

    fn from_option_value(value: &str) -> Option<Self> {
        Some(PathBuf::from(value))
    }
}

/// One declared option, like a `boost::program_options::option_description`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionSpec {
    name: String,
    short: Option<char>,
    description: String,
    takes_value: bool,
    /// Boost's `composing()`: the option accumulates multiple values instead of
    /// rejecting repeats.
    composing: bool,
    /// Boost's `multitoken()`: the option consumes all following tokens that do
    /// not look like options.
    multitoken: bool,
    implicit_value: Option<String>,
    default_value: Option<String>,
}

impl OptionSpec {
    /// A flag: `("name,h", "description")` in Boost.
    pub fn flag(name: &str) -> OptionSpec {
        OptionSpec {
            name: name.to_string(),
            short: None,
            description: String::new(),
            takes_value: false,
            composing: false,
            multitoken: false,
            implicit_value: None,
            default_value: None,
        }
    }

    /// An option with a value: `("name,h", bpo::value<T>(), "description")`.
    pub fn value(name: &str) -> OptionSpec {
        OptionSpec {
            takes_value: true,
            composing: false,
            multitoken: false,
            ..OptionSpec::flag(name)
        }
    }

    /// The single-character alias, as in `"data-dir,d"`.
    pub fn short(mut self, short: char) -> Self {
        self.short = Some(short);
        self
    }

    /// The help text.
    pub fn describe(mut self, description: &str) -> Self {
        self.description = description.to_string();
        self
    }

    /// `bpo::value<T>()->implicit_value(v)`: the value used when the option
    /// is given without one.
    pub fn implicit_value(mut self, value: &str) -> Self {
        self.implicit_value = Some(value.to_string());
        self
    }

    /// `bpo::value<T>()->default_value(v)`: the value stored when the option
    /// is absent.
    pub fn default_value(mut self, value: &str) -> Self {
        self.default_value = Some(value.to_string());
        self
    }

    /// `bpo::value<T>()->composing()`: the option accumulates multiple values.
    pub fn composing(mut self) -> Self {
        self.composing = true;
        self
    }

    /// `bpo::value<T>()->multitoken()`: the option consumes all following
    /// non-option tokens.
    pub fn multitoken(mut self) -> Self {
        self.multitoken = true;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn short_name(&self) -> Option<char> {
        self.short
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn takes_value(&self) -> bool {
        self.takes_value
    }

    pub fn is_composing(&self) -> bool {
        self.composing
    }

    pub fn is_multitoken(&self) -> bool {
        self.multitoken
    }

    pub fn implicit_value_text(&self) -> Option<&str> {
        self.implicit_value.as_deref()
    }

    pub fn default_value_text(&self) -> Option<&str> {
        self.default_value.as_deref()
    }
}

/// A set of declared options, like a `bpo::options_description`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsDescription {
    title: String,
    options: Vec<OptionSpec>,
}

impl OptionsDescription {
    pub fn new(title: &str) -> Self {
        OptionsDescription {
            title: title.to_string(),
            options: Vec::new(),
        }
    }

    /// `options.add_options()(...)`.
    pub fn add_option(mut self, option: OptionSpec) -> Self {
        self.options.push(option);
        self
    }

    /// `options.add_options()(...)(...)` for a batch.
    pub fn add_options<I: IntoIterator<Item = OptionSpec>>(mut self, options: I) -> Self {
        for option in options {
            self.options.push(option);
        }
        self
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn options(&self) -> &[OptionSpec] {
        &self.options
    }

    fn find_long(&self, name: &str) -> Option<&OptionSpec> {
        self.options.iter().find(|option| option.name == name)
    }

    fn find_short(&self, short: char) -> Option<&OptionSpec> {
        self.options
            .iter()
            .find(|option| option.short == Some(short))
    }

    /// The help text, in the spirit of `std::ostream& operator<<(std::ostream&,
    /// const options_description&)`.
    ///
    /// Each option is one line: `-h [ --help ]` or `--help`, then a value
    /// marker (`arg`, `[=arg(=implicit)]` or `arg (=default)`), then the
    /// description, aligned in a column.
    pub fn help_text(&self) -> String {
        let mut rows: Vec<(String, String)> = Vec::new();
        for option in &self.options {
            let mut left = match option.short {
                Some(short) => format!("  -{short} [ --{} ]", option.name),
                None => format!("  --{}", option.name),
            };
            if option.takes_value {
                let mut marker = String::new();
                if option.is_composing() {
                    marker.push_str(" (multi)");
                }
                if option.is_multitoken() {
                    marker.push_str(" (multitoken)");
                }
                match (&option.implicit_value, &option.default_value) {
                    (Some(implicit), _) => {
                        marker.push_str(&format!(" [=arg(={implicit})]"));
                    }
                    (None, Some(default)) => {
                        marker.push_str(&format!(" arg (={default})"));
                    }
                    (None, None) => marker.push_str(" arg"),
                }
                left.push_str(&marker);
            }
            rows.push((left, option.description.clone()));
        }

        let mut width = 0;
        for (left, _) in &rows {
            if left.len() > width {
                width = left.len();
            }
        }

        let mut out = String::new();
        out.push_str(&self.title);
        out.push_str(":\n");
        for (left, right) in rows {
            out.push_str(&left);
            let mut column = left.len();
            while column < width + 2 {
                out.push(' ');
                column += 1;
            }
            out.push_str(&right);
            out.push('\n');
        }
        out
    }
}

/// One option occurrence from the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOption {
    pub name: String,
    pub value: Option<String>,
}

/// The raw parse result, before it is stored in a [`VariablesMap`]. The
/// Boost equivalent is `bpo::parsed_options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedOptions {
    pub options: Vec<ParsedOption>,
    pub positional: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredValue {
    Flag,
    Value(String),
    /// A composing option accumulates multiple values.
    Vector(Vec<String>),
}

impl StoredValue {
    fn to_storage_string(&self) -> String {
        match self {
            StoredValue::Value(s) => s.clone(),
            StoredValue::Vector(v) => v.join(" "),
            StoredValue::Flag => String::new(),
        }
    }
}

/// The parsed and stored options. The Boost equivalent is
/// `bpo::variables_map`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariablesMap {
    values: BTreeMap<String, StoredValue>,
}

impl VariablesMap {
    /// Whether `key` is present, as 0 or 1.
    ///
    /// Boost's `variables_map` is a `std::map`, so its `count` is 0 or 1 even
    /// for a flag given several times.
    pub fn count(&self, key: &str) -> usize {
        if self.values.contains_key(key) { 1 } else { 0 }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// The stored text of a value option.
    pub fn value(&self, key: &str) -> Option<&str> {
        match self.values.get(key) {
            Some(StoredValue::Value(value)) => Some(value),
            Some(StoredValue::Vector(vec)) if !vec.is_empty() => {
                // Return the first value for backward compatibility.
                Some(&vec[0])
            }
            _ => None,
        }
    }

    /// All values of a composing option, or a single value for a regular option.
    pub fn values(&self, key: &str) -> Option<&StoredValue> {
        self.values.get(key)
    }

    /// `variables_map[key].as<T>()`, except that a missing key is `Ok(None)`
    /// instead of an exception.
    pub fn get<T: FromOptionValue>(&self, key: &str) -> Result<Option<T>, OptionsError> {
        match self.values.get(key) {
            Some(StoredValue::Value(value)) => match T::from_option_value(value) {
                Some(converted) => Ok(Some(converted)),
                None => Err(OptionsError::Conversion {
                    key: key.to_string(),
                    value: value.clone(),
                    expected: T::EXPECTED,
                }),
            },
            Some(StoredValue::Vector(vec)) => {
                if vec.is_empty() {
                    return Err(OptionsError::Conversion {
                        key: key.to_string(),
                        value: String::new(),
                        expected: T::EXPECTED,
                    });
                }
                // For vectors, try to convert the first value.
                match T::from_option_value(&vec[0]) {
                    Some(converted) => Ok(Some(converted)),
                    None => Err(OptionsError::Conversion {
                        key: key.to_string(),
                        value: vec[0].clone(),
                        expected: T::EXPECTED,
                    }),
                }
            }
            Some(StoredValue::Flag) => Err(OptionsError::Conversion {
                key: key.to_string(),
                value: String::new(),
                expected: T::EXPECTED,
            }),
            None => Ok(None),
        }
    }

    /// [`get_program_option`] as a method.
    pub fn get_program_option<T: FromOptionValue>(
        &self,
        key: &str,
        to: &mut T,
    ) -> Result<bool, OptionsError> {
        match self.get(key)? {
            Some(value) => {
                *to = value;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// `bpo::notify`. Required options are not modelled, so this only keeps
    /// call sites in their C++ shape.
    pub fn notify(&self) -> Result<(), OptionsError> {
        Ok(())
    }
}

/// `graphene::utilities::get_program_option`: assign `to` only when `from`
/// has `key`.
///
/// The C++ returns `void` and throws on a bad conversion; the port returns
/// whether it assigned and reports conversion failures in the error.
pub fn get_program_option<T: FromOptionValue>(
    from: &VariablesMap,
    key: &str,
    to: &mut T,
) -> Result<bool, OptionsError> {
    from.get_program_option(key, to)
}

impl ParsedOptions {
    /// `bpo::store`: reject repeated value options unless the option is
    /// `composing`, keep repeated flags as one entry, and fill in default
    /// values.
    pub fn store(&self, description: &OptionsDescription) -> Result<VariablesMap, OptionsError> {
        let mut map = VariablesMap::default();
        for option in &self.options {
            match &option.value {
                Some(value) => {
                    if let Some(spec) = description.find_long(&option.name) {
                        if spec.is_composing() {
                            // Composing options accumulate: append to the stored
                            // vector, creating it if needed.
                            if let Some(existing) = map.values.get_mut(&option.name) {
                                if let StoredValue::Vector(ref mut vec) = *existing {
                                    vec.push(value.clone());
                                } else {
                                    let values: Vec<String> = match *existing {
                                        StoredValue::Value(ref s) => vec![s.clone()],
                                        StoredValue::Flag => vec![],
                                        StoredValue::Vector(_) => vec![],
                                    };
                                    let mut vec = values;
                                    vec.push(value.clone());
                                    *existing = StoredValue::Vector(vec);
                                }
                            } else {
                                map.values
                                    .insert(option.name.clone(), StoredValue::Vector(vec![value.clone()]));
                            }
                        } else if map.values.contains_key(&option.name) {
                            return Err(OptionsError::DuplicateOption {
                                name: format!("--{}", option.name),
                            });
                        } else {
                            map.values
                                .insert(option.name.clone(), StoredValue::Value(value.clone()));
                        }
                    } else {
                        // Unknown option: treat as a single value.
                        if map.values.contains_key(&option.name) {
                            return Err(OptionsError::DuplicateOption {
                                name: format!("--{}", option.name),
                            });
                        }
                        map.values
                            .insert(option.name.clone(), StoredValue::Value(value.clone()));
                    }
                }
                // Repeated flags are allowed: Boost's zero-token semantic
                // ignores the extra tokens and the map keeps one entry.
                None => {
                    if !map.values.contains_key(&option.name) {
                        map.values.insert(option.name.clone(), StoredValue::Flag);
                    }
                }
            }
        }
        for spec in &description.options {
            if !map.values.contains_key(&spec.name) {
                if let Some(default) = &spec.default_value {
                    map.values
                        .insert(spec.name.clone(), StoredValue::Value(default.clone()));
                }
            }
        }
        Ok(map)
    }
}

/// A token that the parser treats as an option rather than a value.
fn is_option_like(token: &str) -> bool {
    token.len() > 1 && token.starts_with('-')
}

fn take_long_value(
    spec: &OptionSpec,
    inline: Option<String>,
    tokens: &[String],
    i: &mut usize,
) -> Result<ParsedOption, OptionsError> {
    let name = format!("--{}", spec.name);
    if !spec.takes_value {
        if inline.is_some() {
            return Err(OptionsError::UnexpectedValue { name });
        }
        return Ok(ParsedOption {
            name: spec.name.clone(),
            value: None,
        });
    }
    if let Some(value) = inline {
        return Ok(ParsedOption {
            name: spec.name.clone(),
            value: Some(value),
        });
    }
    if spec.is_multitoken() {
        // Multitoken: consume all following non-option tokens.
        let mut values = Vec::new();
        while *i + 1 < tokens.len() && !is_option_like(&tokens[*i + 1]) {
            *i += 1;
            values.push(tokens[*i].clone());
        }
        if values.is_empty() && spec.implicit_value.is_some() {
            return Ok(ParsedOption {
                name: spec.name.clone(),
                value: spec.implicit_value.clone(),
            });
        }
        if values.is_empty() {
            return Err(OptionsError::MissingValue { name });
        }
        // Join multiple values with spaces for multitoken.
        return Ok(ParsedOption {
            name: spec.name.clone(),
            value: Some(values.join(" ")),
        });
    }
    if *i + 1 < tokens.len() && !is_option_like(&tokens[*i + 1]) {
        *i += 1;
        return Ok(ParsedOption {
            name: spec.name.clone(),
            value: Some(tokens[*i].clone()),
        });
    }
    if spec.implicit_value.is_some() {
        return Ok(ParsedOption {
            name: spec.name.clone(),
            value: spec.implicit_value.clone(),
        });
    }
    Err(OptionsError::MissingValue { name })
}

/// Parse tokens without a program name. This is `bpo::parse_command_line`
/// after it drops `argv[0]`.
pub fn parse_tokens(
    tokens: &[String],
    description: &OptionsDescription,
) -> Result<ParsedOptions, OptionsError> {
    let mut parsed = ParsedOptions::default();
    let mut i = 0;
    let mut positional_only = false;
    while i < tokens.len() {
        let token = &tokens[i];
        if positional_only {
            parsed.positional.push(token.clone());
            i += 1;
            continue;
        }
        if token == "--" {
            positional_only = true;
            i += 1;
            continue;
        }
        if token.starts_with("--") {
            let body = &token[2..];
            let (name, inline) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (body, None),
            };
            let spec = match description.find_long(name) {
                Some(spec) => spec,
                None => {
                    return Err(OptionsError::UnknownOption {
                        name: format!("--{name}"),
                    });
                }
            };
            let parsed_option = take_long_value(spec, inline, tokens, &mut i)?;
            parsed.options.push(parsed_option);
            i += 1;
            continue;
        }
        if token.len() > 1 && token.starts_with('-') {
            let chars: Vec<char> = token.chars().collect();
            let mut j = 1;
            while j < chars.len() {
                let short = chars[j];
                let spec = match description.find_short(short) {
                    Some(spec) => spec,
                    None => {
                        return Err(OptionsError::UnknownOption {
                            name: format!("-{short}"),
                        });
                    }
                };
                if !spec.takes_value {
                    parsed.options.push(ParsedOption {
                        name: spec.name.clone(),
                        value: None,
                    });
                    j += 1;
                    continue;
                }
                let mut adjacent = String::new();
                let mut k = j + 1;
                while k < chars.len() {
                    adjacent.push(chars[k]);
                    k += 1;
                }
                let value = if !adjacent.is_empty() {
                    Some(adjacent)
                } else if i + 1 < tokens.len() && !is_option_like(&tokens[i + 1]) {
                    i += 1;
                    Some(tokens[i].clone())
                } else if spec.implicit_value.is_some() {
                    spec.implicit_value.clone()
                } else {
                    return Err(OptionsError::MissingValue {
                        name: format!("-{short}"),
                    });
                };
                parsed.options.push(ParsedOption {
                    name: spec.name.clone(),
                    value,
                });
                j = chars.len();
            }
            i += 1;
            continue;
        }
        parsed.positional.push(token.clone());
        i += 1;
    }
    Ok(parsed)
}

/// `bpo::parse_command_line` + `bpo::store` + default values.
///
/// `args` is `argv`, so its first element (the program name) is skipped.
pub fn parse_command_line(
    args: &[String],
    description: &OptionsDescription,
) -> Result<VariablesMap, OptionsError> {
    let tokens = if args.is_empty() { args } else { &args[1..] };
    parse_tokens(tokens, description)?.store(description)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description() -> OptionsDescription {
        OptionsDescription::new("Test options")
            .add_option(OptionSpec::flag("help").short('h').describe("Print help"))
            .add_option(
                OptionSpec::flag("version")
                    .short('v')
                    .describe("Print version"),
            )
            .add_option(
                OptionSpec::value("data-dir")
                    .short('d')
                    .describe("Data directory")
                    .default_value("data"),
            )
            .add_option(
                OptionSpec::value("rpc-endpoint")
                    .short('r')
                    .describe("RPC endpoint")
                    .implicit_value("127.0.0.1:8091"),
            )
            .add_option(OptionSpec::value("chain-id").describe("Chain id"))
    }

    fn argv(args: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < args.len() {
            out.push(args[i].to_string());
            i += 1;
        }
        out
    }

    #[test]
    fn parses_long_and_short_values() {
        let options = description();
        let parsed = parse_command_line(
            &argv(&[
                "prog",
                "--data-dir",
                "/tmp/x",
                "-r",
                "1.2.3.4:9",
                "--chain-id=abc",
            ]),
            &options,
        )
        .unwrap();
        assert_eq!(parsed.count("data-dir"), 1);
        assert_eq!(parsed.value("data-dir"), Some("/tmp/x"));
        assert_eq!(parsed.value("rpc-endpoint"), Some("1.2.3.4:9"));
        assert_eq!(parsed.value("chain-id"), Some("abc"));
    }

    #[test]
    fn adjacent_short_value() {
        let options = description();
        let parsed = parse_command_line(&argv(&["prog", "-d/tmp/y"]), &options).unwrap();
        assert_eq!(parsed.value("data-dir"), Some("/tmp/y"));
    }

    #[test]
    fn implicit_and_default_values() {
        let options = description();

        let parsed = parse_command_line(&argv(&["prog", "--rpc-endpoint"]), &options).unwrap();
        assert_eq!(parsed.value("rpc-endpoint"), Some("127.0.0.1:8091"));
        // The default is stored even when the option is absent.
        assert_eq!(parsed.value("data-dir"), Some("data"));

        let parsed = parse_command_line(&argv(&["prog"]), &options).unwrap();
        assert_eq!(parsed.value("data-dir"), Some("data"));
        assert_eq!(parsed.count("rpc-endpoint"), 0);
        assert!(!parsed.contains("rpc-endpoint"));
    }

    #[test]
    fn implicit_value_yields_to_an_explicit_one() {
        let options = description();
        let parsed =
            parse_command_line(&argv(&["prog", "--rpc-endpoint=ws://node"]), &options).unwrap();
        assert_eq!(parsed.value("rpc-endpoint"), Some("ws://node"));
    }

    #[test]
    fn flags_group_and_count() {
        let options = description();
        let parsed = parse_command_line(&argv(&["prog", "-hv", "--help"]), &options).unwrap();
        // Boost's map holds one entry, however often the flag is given.
        assert_eq!(parsed.count("help"), 1);
        assert_eq!(parsed.count("version"), 1);
        assert_eq!(parsed.value("help"), None);
    }

    #[test]
    fn positional_arguments_and_terminator() {
        let options = description();
        let parsed = parse_tokens(&argv(&["one", "--", "--two", "-h", "three"]), &options).unwrap();
        assert_eq!(parsed.positional, argv(&["one", "--two", "-h", "three"]));
        assert_eq!(parsed.store(&options).unwrap().count("help"), 0);

        // A lone `-` is positional, not an option.
        let parsed = parse_tokens(&argv(&["-"]), &options).unwrap();
        assert_eq!(parsed.positional, argv(&["-"]));
    }

    #[test]
    fn unknown_option_is_an_error() {
        let options = description();
        assert_eq!(
            parse_command_line(&argv(&["prog", "--nope"]), &options),
            Err(OptionsError::UnknownOption {
                name: "--nope".to_string()
            })
        );
        assert_eq!(
            parse_command_line(&argv(&["prog", "-z"]), &options),
            Err(OptionsError::UnknownOption {
                name: "-z".to_string()
            })
        );
    }

    #[test]
    fn missing_and_unexpected_values_are_errors() {
        let options = description();
        assert_eq!(
            parse_command_line(&argv(&["prog", "--chain-id"]), &options),
            Err(OptionsError::MissingValue {
                name: "--chain-id".to_string()
            })
        );
        assert_eq!(
            parse_command_line(&argv(&["prog", "--help=yes"]), &options),
            Err(OptionsError::UnexpectedValue {
                name: "--help".to_string()
            })
        );
    }

    #[test]
    fn repeated_value_option_is_an_error() {
        let options = description();
        assert_eq!(
            parse_command_line(
                &argv(&["prog", "--chain-id", "a", "--chain-id", "b"]),
                &options
            ),
            Err(OptionsError::DuplicateOption {
                name: "--chain-id".to_string()
            })
        );
    }

    #[test]
    fn composing_option_accumulates_values() {
        let mut options = OptionsDescription::new("Test")
            .add_option(
                OptionSpec::value("seed-node")
                    .composing()
                    .describe("Seed node"),
            );
        let parsed = parse_command_line(
            &argv(&["prog", "--seed-node", "a:1", "--seed-node", "b:2"]),
            &options,
        )
        .unwrap();
        assert_eq!(parsed.count("seed-node"), 1);
        // The first value is returned by value().
        assert_eq!(parsed.value("seed-node"), Some("a:1"));
        // The full vector is available via values().
        let stored = parsed.values("seed-node").unwrap();
        match stored {
            StoredValue::Vector(ref vec) => assert_eq!(vec, &vec!["a:1".to_string(), "b:2".to_string()]),
            _ => panic!("expected vector"),
        }
    }

    #[test]
    fn multitoken_option_consumes_following_tokens() {
        let mut options = OptionsDescription::new("Test")
            .add_option(
                OptionSpec::value("args")
                    .multitoken()
                    .describe("Arguments"),
            );
        let parsed = parse_command_line(
            &argv(&["prog", "--args", "one", "two", "three"]),
            &options,
        )
        .unwrap();
        assert_eq!(parsed.value("args"), Some("one two three"));
    }

    #[test]
    fn get_program_option_matches_the_cpp_template() {
        let options = description();
        let parsed = parse_command_line(
            &argv(&["prog", "--data-dir", "/tmp/x", "--chain-id", "abc"]),
            &options,
        )
        .unwrap();

        let mut data_dir = String::from("unchanged");
        assert!(get_program_option(&parsed, "data-dir", &mut data_dir).unwrap());
        assert_eq!(data_dir, "/tmp/x");

        let mut missing = String::from("unchanged");
        assert!(!get_program_option(&parsed, "rpc-endpoint", &mut missing).unwrap());
        assert_eq!(missing, "unchanged");

        let mut number = 0u32;
        assert!(get_program_option(&parsed, "chain-id", &mut number).is_err());
    }

    #[test]
    fn converts_typed_values() {
        let options = OptionsDescription::new("Typed")
            .add_option(OptionSpec::value("count"))
            .add_option(OptionSpec::value("enabled"))
            .add_option(OptionSpec::value("path"));
        let parsed = parse_command_line(
            &argv(&["prog", "--count", "7", "--enabled", "yes", "--path", "/tmp"]),
            &options,
        )
        .unwrap();
        assert_eq!(parsed.get::<u32>("count").unwrap(), Some(7));
        assert_eq!(parsed.get::<u64>("count").unwrap(), Some(7));
        assert_eq!(parsed.get::<bool>("enabled").unwrap(), Some(true));
        assert_eq!(
            parsed.get::<PathBuf>("path").unwrap(),
            Some(PathBuf::from("/tmp"))
        );
        assert_eq!(
            parsed.get::<String>("path").unwrap(),
            Some("/tmp".to_string())
        );
        assert_eq!(parsed.get::<u32>("missing").unwrap(), None);
        assert_eq!(parsed.notify(), Ok(()));
    }

    #[test]
    fn help_text_lists_options() {
        let text = description().help_text();
        assert!(text.starts_with("Test options:\n"));
        assert!(text.contains("-h [ --help ]"));
        assert!(text.contains("--chain-id"));
        assert!(text.contains("Print help"));
        assert!(text.contains("arg (=data)"));
        assert!(text.contains("[=arg(=127.0.0.1:8091)]"));
    }

    #[test]
    fn error_messages_are_readable() {
        assert_eq!(
            OptionsError::UnknownOption {
                name: "--nope".to_string()
            }
            .to_string(),
            "unrecognised option '--nope'"
        );
    }
}
