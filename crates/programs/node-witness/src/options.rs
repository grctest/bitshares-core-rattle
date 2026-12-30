//! The option descriptions and small parsing helpers of `main.cpp`.
//!
//! `main` builds two `bpo::options_description`s, both titled "BitShares
//! Witness Node":
//!
//! - `app_options` holds the five program options plus everything the
//!   application and its plugins declare on the command line;
//! - `cfg_options` holds the application's configuration-file options plus
//!   the plugin selection, and is what `config.ini` is validated against.
//!
//! The C++ adds the plugin selection to `cfg_options` by hand (not through
//! `application::set_program_options`), which is why [`plugin_selection_options`]
//! is separate from the application's own description.

use std::collections::BTreeSet;
use std::path::PathBuf;

use app_core::config_util::OptionsMap;
use platform_os::filesystem::current_path;
use util_misc::program_options::{
    FromOptionValue, OptionSpec, OptionsDescription, OptionsError,
};

use crate::error::NodeWitnessError;

/// The title of both option descriptions in `main.cpp`.
pub const WITNESS_NODE_TITLE: &str = "BitShares Witness Node";

/// The `data-dir` default.
pub const DEFAULT_DATA_DIR: &str = "witness_node_data_dir";

/// The default plugin list of `main.cpp`.
pub const DEFAULT_PLUGINS: &str = "witness account_history market_history grouped_orders \
                                    api_helper_indexes custom_operations";

/// The `app_options` that `main` declares itself.
pub fn app_options() -> OptionsDescription {
    OptionsDescription::new(WITNESS_NODE_TITLE)
        .add_option(
            OptionSpec::flag("help")
                .short('h')
                .describe("Print this help message and exit."),
        )
        .add_option(
            OptionSpec::value("data-dir")
                .short('d')
                .default_value(DEFAULT_DATA_DIR)
                .describe("Directory containing databases, configuration file, etc."),
        )
        .add_option(OptionSpec::flag("version").short('v').describe("Display version information"))
        .add_option(
            OptionSpec::value("plugins")
                .default_value(DEFAULT_PLUGINS)
                .describe("Space-separated list of plugins to activate"),
        )
        .add_option(
            OptionSpec::flag("ignore-api-helper-indexes-warning")
                .describe("Do not exit if api_helper_indexes plugin is not enabled."),
        )
}

/// The options `main` adds to `cfg_options` a second time, after the
/// application's own description: plugin selection and the API-node warning.
pub fn plugin_selection_options() -> OptionsDescription {
    OptionsDescription::new(WITNESS_NODE_TITLE)
        .add_option(
            OptionSpec::value("plugins")
                .default_value(DEFAULT_PLUGINS)
                .describe("Space-separated list of plugins to activate"),
        )
        .add_option(
            OptionSpec::flag("ignore-api-helper-indexes-warning")
                .describe("Do not exit if api_helper_indexes plugin is not enabled."),
        )
}

/// `boost::split(plugins, text, [](char c) { return c == ' '; })` followed by
/// insertion into a `std::set`.
///
/// Like the C++, this keeps the empty strings that consecutive or trailing
/// spaces produce; the enable loop skips them.
pub fn split_plugins(text: &str) -> BTreeSet<String> {
    text.split(' ').map(str::to_string).collect()
}

/// The `data-dir` value, made absolute against the current directory like
/// `fc::path::is_relative` handling in `main`.
pub fn resolve_data_dir(options: &OptionsMap) -> Result<PathBuf, NodeWitnessError> {
    let path = options
        .get::<PathBuf>("data-dir")?
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR));
    if path.is_relative() {
        Ok(current_path()?.join(path))
    } else {
        Ok(path)
    }
}

/// A boolean option with Boost's implicit-value rule.
///
/// `options.get::<bool>` fails for an option that is present without a value,
/// because the INI parser stores it as a flag; Boost's
/// `value<bool>()->implicit_value(true)` gives `true` there. This helper keeps
/// that behavior: absent is `default`, present without a value is `true`, and
/// a text value is parsed like Boost validates it.
pub fn bool_option(
    options: &OptionsMap,
    name: &str,
    default: bool,
) -> Result<bool, NodeWitnessError> {
    match options.value(name) {
        Some(text) => match bool::from_option_value(text) {
            Some(value) => Ok(value),
            None => Err(OptionsError::Conversion {
                key: name.to_string(),
                value: text.to_string(),
                expected: <bool as FromOptionValue>::EXPECTED,
            }
            .into()),
        },
        None => Ok(if options.count(name) > 0 { true } else { default }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use util_misc::program_options::parse_command_line;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn the_five_main_options_and_their_defaults() {
        let description = app_options();
        let names: Vec<&str> = description.options().iter().map(OptionSpec::name).collect();
        assert_eq!(
            names,
            vec![
                "help",
                "data-dir",
                "version",
                "plugins",
                "ignore-api-helper-indexes-warning"
            ]
        );
        let data_dir = description
            .options()
            .iter()
            .find(|option| option.name() == "data-dir")
            .unwrap();
        assert_eq!(data_dir.short_name(), Some('d'));
        assert_eq!(data_dir.default_value_text(), Some(DEFAULT_DATA_DIR));
        let plugins = description
            .options()
            .iter()
            .find(|option| option.name() == "plugins")
            .unwrap();
        assert_eq!(plugins.default_value_text(), Some(DEFAULT_PLUGINS));
    }

    #[test]
    fn plugins_split_on_every_space() {
        assert_eq!(
            split_plugins("witness  account_history "),
            BTreeSet::from([
                String::new(),
                "account_history".to_string(),
                "witness".to_string()
            ])
        );
        assert!(split_plugins("").contains(""));
    }

    #[test]
    fn data_dir_defaults_and_resolves_relative_paths() {
        let description = app_options();
        let command_line = parse_command_line(&argv(&["witness_node"]), &description).unwrap();
        let options = OptionsMap::with_command_line(command_line);
        let dir = resolve_data_dir(&options).unwrap();
        assert!(dir.is_absolute());
        assert!(dir.ends_with(DEFAULT_DATA_DIR));

        let command_line =
            parse_command_line(&argv(&["witness_node", "-d", "/tmp/absolute"]), &description)
                .unwrap();
        let options = OptionsMap::with_command_line(command_line);
        assert_eq!(resolve_data_dir(&options).unwrap(), PathBuf::from("/tmp/absolute"));
    }

    #[test]
    fn help_text_starts_with_the_title() {
        let text = app_options().help_text();
        assert!(text.starts_with("BitShares Witness Node:\n"));
        assert!(text.contains("--data-dir"));
        assert!(text.contains("arg (=witness_node_data_dir)"));
    }

    #[test]
    fn bool_options_follow_boosts_implicit_value() {
        let description = OptionsDescription::new("test")
            .add_option(OptionSpec::flag("a-flag"))
            .add_option(OptionSpec::value("a-bool").implicit_value("true"));
        let options = OptionsMap::with_command_line(
            parse_command_line(&argv(&["witness_node"]), &description).unwrap(),
        );
        // Absent: the caller's default.
        assert!(bool_option(&options, "a-bool", true).unwrap());
        assert!(!bool_option(&options, "a-bool", false).unwrap());

        // Present without a value: Boost's implicit true.
        let options = OptionsMap::with_command_line(
            parse_command_line(&argv(&["witness_node", "--a-flag"]), &description).unwrap(),
        );
        assert!(bool_option(&options, "a-flag", false).unwrap());

        // A text value is parsed.
        let options = OptionsMap::with_command_line(
            parse_command_line(&argv(&["witness_node", "--a-bool=false"]), &description).unwrap(),
        );
        assert!(!bool_option(&options, "a-bool", true).unwrap());

        let options = OptionsMap::with_command_line(
            parse_command_line(&argv(&["witness_node", "--a-bool=maybe"]), &description).unwrap(),
        );
        assert!(matches!(
            bool_option(&options, "a-bool", true),
            Err(NodeWitnessError::Options(OptionsError::Conversion { .. }))
        ));
    }
}
