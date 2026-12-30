//! `main`: the witness node program.
//!
//! The C++ `main` builds the application, the option descriptions, registers
//! the plugins, parses the command line, loads `config.ini`, enables the
//! plugins, initializes and starts the application, then waits for a signal.
//! Errors are caught at the top: `fc::exception` prints "Exiting with error"
//! and returns `EXIT_FAILURE`.
//!
//! [`run`] returns a [`RunOutput`] with the exit code and the text that the
//! C++ would have written to standard error, instead of printing it. That is
//! the convention of the other program ports in this workspace
//! (`tool-network-mapper`'s `RunOutput`); the crate root is a library because
//! `rust_check.py` checks library roots, so there is no `main` to print it.
//! The `ilog` lines still go through fc's logger; the `my_log` text and the
//! final `elog` of an unhandled exception are collected in the output.
//!
//! The C++ `main` never calls `shutdown` itself: the `unique_ptr<application>`
//! destructor does. [`run_inner`] has the same order through
//! [`Services`]'s `Drop`, but calls it explicitly first so its errors are
//! reported.

use app_core::application::{Application, GenesisLoader};
use app_core::config_util::{extend_options, load_configuration_options, OptionsMap};
use fc_base::log::logger::Logger;
use util_misc::program_options::{parse_command_line, OptionsDescription};

use crate::error::NodeWitnessError;
use crate::genesis;
use crate::options;
use crate::plugins;
use crate::services::Services;
use crate::version;

/// `EXIT_SUCCESS`.
pub const EXIT_SUCCESS: i32 = 0;
/// `EXIT_FAILURE`.
pub const EXIT_FAILURE: i32 = 1;

/// What a `main` would have written and returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The value `main` returns.
    pub exit_code: i32,
    /// Everything written to `std::cout`.
    pub stdout: String,
    /// Everything written to `std::cerr`.
    pub stderr: String,
}

impl RunOutput {
    /// Append text to the captured standard output.
    pub fn print_stdout(&mut self, text: impl AsRef<str>) {
        self.stdout.push_str(text.as_ref());
    }

    /// Append text to the captured standard error.
    pub fn print_stderr(&mut self, text: impl AsRef<str>) {
        self.stderr.push_str(text.as_ref());
    }
}

/// What the program does after startup: wait for a signal (the real thing) or
/// return at once (tests).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wait {
    /// Install the signal handlers and wait for one.
    #[default]
    ForSignal,
    /// Return immediately with this signal number.
    Immediately(i32),
}

/// The parts of the run a test can replace.
#[derive(Default)]
pub struct RunHooks {
    /// Installed on the application instead of the witness node's genesis
    /// loader. Tests use one that creates the core objects, or a full
    /// `chain_genesis::db_genesis::init_genesis` loader.
    pub genesis_loader: Option<GenesisLoader>,
    /// How the program waits after startup.
    pub wait: Wait,
}

/// The program, as `main`.
pub fn run(args: &[String]) -> RunOutput {
    run_with(args, RunHooks::default())
}

/// [`run`] with replaceable parts.
pub fn run_with(args: &[String], hooks: RunHooks) -> RunOutput {
    let mut output = RunOutput::default();
    match run_inner(args, hooks, &mut output) {
        Ok(exit_code) => output.exit_code = exit_code,
        Err(error) => {
            // `elog("Exiting with error:\n${e}", ...)`.
            output.print_stderr(format!("Exiting with error:\n{error}\n"));
            output.exit_code = EXIT_FAILURE;
        }
    }
    output
}

/// `my_log`: a message with no format. The C++ writes it through a console
/// appender; the port records it in the output.
pub fn my_log(output: &mut RunOutput, text: &str) {
    output.print_stderr(text);
    output.print_stderr("\n");
}

/// `disable_default_logging()`: `fc::configure_logging(fc::logging_config())`.
pub fn disable_default_logging() {
    fc_base::log::logger_config::configure_logging(
        &fc_base::log::logger_config::LoggingConfig::default(),
    );
}

/// The `ilog` line of `main`, with the head block number.
fn log_started(head_block_num: u32) {
    fc_base::fc_ilog!(
        Logger::get("default"),
        "Started BitShares node on a chain with ${h} blocks.",
        ("h", head_block_num.to_string())
    );
}

/// The `ilog` line of `main`, with the chain id.
fn log_chain_id(chain_id: &str) {
    fc_base::fc_ilog!(
        Logger::get("default"),
        "Chain ID is ${id}",
        ("id", chain_id.to_string())
    );
}

/// The `ilog` line of `main` after the wait.
fn log_exiting(signal: i32) {
    fc_base::fc_ilog!(
        Logger::get("default"),
        "Exiting from signal ${n}",
        ("n", signal.to_string())
    );
}

fn run_inner(
    args: &[String],
    hooks: RunHooks,
    output: &mut RunOutput,
) -> Result<i32, NodeWitnessError> {
    fc_base::stacktrace::print_stacktrace_on_segfault();

    let app = Application::new();

    let mut app_options = options::app_options();
    let mut cfg_options = options::app_options();

    let mut cli = OptionsDescription::new(options::WITNESS_NODE_TITLE);
    let mut cfg = OptionsDescription::new(options::WITNESS_NODE_TITLE);
    app.set_program_options(&mut cli, &mut cfg);
    extend_options(&mut cfg_options, &cfg);
    extend_options(&mut cfg_options, &options::plugin_selection_options());

    plugins::register_plugins(&app)?;

    let mut tmp_cli = OptionsDescription::new(options::WITNESS_NODE_TITLE);
    let mut tmp_cfg = OptionsDescription::new(options::WITNESS_NODE_TITLE);
    app.set_program_options(&mut tmp_cli, &mut tmp_cfg);
    extend_options(&mut app_options, &tmp_cli);
    extend_options(&mut cfg_options, &tmp_cfg);

    let command_line = match parse_command_line(args, &app_options) {
        Ok(command_line) => command_line,
        Err(error) => {
            disable_default_logging();
            my_log(output, &format!("Error parsing command line: {error}"));
            return Ok(EXIT_FAILURE);
        }
    };
    let mut options = OptionsMap::with_command_line(command_line);

    if options.count("version") > 0 {
        disable_default_logging();
        my_log(output, &version::version_text());
        return Ok(EXIT_SUCCESS);
    }
    if options.count("help") > 0 {
        disable_default_logging();
        my_log(output, &format!("{}\n", app_options.help_text()));
        return Ok(EXIT_SUCCESS);
    }

    let data_dir = options::resolve_data_dir(&options)?;
    load_configuration_options(&data_dir, &cfg_options, &mut options)?;

    let plugins_text = options
        .value("plugins")
        .ok_or(NodeWitnessError::MissingOption("plugins"))?;
    let enabled_plugins = options::split_plugins(plugins_text);

    if let Some(message) = plugins::plugin_conflict(&enabled_plugins) {
        disable_default_logging();
        my_log(output, message);
        return Ok(EXIT_FAILURE);
    }
    if let Some(message) = plugins::api_helper_indexes_warning(&enabled_plugins, &options) {
        disable_default_logging();
        my_log(output, message);
        return Ok(EXIT_FAILURE);
    }

    plugins::enable_plugins(&app, &enabled_plugins)?;

    // bpo::notify(options).
    options.command_line().notify()?;
    options.config_file().notify()?;

    app.initialize(&data_dir, options.clone())?;

    // The C++ installs the loader before `initialize`; here it must come
    // after, because `initialize_genesis_state` reads the options that
    // `initialize` stores in the application, and the loader runs inside
    // `startup` (see the genesis module docs).
    let genesis_loader = match hooks.genesis_loader {
        Some(loader) => loader,
        None => genesis::prepare_genesis_loader(&app, &data_dir)?,
    };
    app.set_genesis_loader(genesis_loader);

    app.startup()?;
    let mut services = Services::start(app.clone(), &options)?;

    let (head_block_num, chain_id) = app
        .with_chain_database(|database| {
            (database.head_block_num(), database.get_chain_id().to_string())
        })
        .unwrap_or((0, String::new()));
    log_started(head_block_num);
    log_chain_id(&chain_id);

    let caught_signal = match hooks.wait {
        Wait::ForSignal => services.wait_for_signal()?,
        Wait::Immediately(signal) => signal,
    };
    log_exiting(caught_signal);
    services.shutdown()?;
    Ok(EXIT_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use chain_core::database::{ChainError, Database};

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "node-witness-run-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn load_genesis(database: &mut Database) -> Result<(), ChainError> {
        use chain_core::asset::{AssetDynamicDataObject, AssetObject};
        use chain_core::global::{
            ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
        };
        use chain_core::governance::WitnessScheduleObject;
        database.create::<GlobalPropertyObject, _>(|_| {})?;
        database.create::<DynamicGlobalPropertyObject, _>(|_| {})?;
        database.create::<AssetObject, _>(|_| {})?;
        database.create::<AssetDynamicDataObject, _>(|_| {})?;
        database.create::<ChainPropertyObject, _>(|_| {})?;
        database.create::<WitnessScheduleObject, _>(|_| {})?;
        Ok(())
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn test_hooks() -> RunHooks {
        RunHooks {
            genesis_loader: Some(Box::new(load_genesis)),
            wait: Wait::Immediately(0),
        }
    }

    #[test]
    fn a_bad_option_is_reported_and_exits_with_failure() {
        let output = run(&args(&["witness_node", "--no-such-option"]));
        assert_eq!(output.exit_code, EXIT_FAILURE);
        assert!(output.stderr.contains("Error parsing command line:"));
        assert!(output.stderr.contains("--no-such-option"));
    }

    #[test]
    fn version_prints_the_cpp_labels() {
        let output = run(&args(&["witness_node", "--version"]));
        assert_eq!(output.exit_code, EXIT_SUCCESS);
        assert!(output.stderr.starts_with("Version: "));
        assert!(output.stderr.contains("\nSHA: "));
        assert!(output.stderr.contains("\nSSL: n/a\nBoost: n/a\nWebsocket++: n/a\n"));
        assert!(output.stdout.is_empty());
    }

    #[test]
    fn help_prints_every_option() {
        let output = run(&args(&["witness_node", "--help"]));
        assert_eq!(output.exit_code, EXIT_SUCCESS);
        assert!(output.stderr.starts_with("BitShares Witness Node:\n"));
        for option in [
            "--help",
            "--data-dir",
            "--version",
            "--plugins",
            "--ignore-api-helper-indexes-warning",
            // From the application and its plugins.
            "--rpc-endpoint",
            "--p2p-endpoint",
            "--api-access",
            "--enable-stale-production",
        ] {
            assert!(output.stderr.contains(option), "{option} missing from help");
        }
    }

    #[test]
    fn the_history_plugin_conflict_exits_with_failure() {
        let dir = temp_dir("conflict");
        let output = run(&args(&[
            "witness_node",
            "-d",
            dir.to_str().unwrap(),
            "--plugins",
            "account_history elasticsearch",
        ]));
        assert_eq!(output.exit_code, EXIT_FAILURE);
        assert_eq!(
            output.stderr,
            format!("{}\n", plugins::PLUGIN_CONFLICT_MESSAGE)
        );
    }

    #[test]
    fn an_api_node_without_api_helper_indexes_exits_with_failure() {
        let dir = temp_dir("api-warning");
        let output = run(&args(&[
            "witness_node",
            "-d",
            dir.to_str().unwrap(),
            "--rpc-endpoint",
            // The default set contains api_helper_indexes; leave it out.
            "--plugins",
            "witness",
        ]));
        assert_eq!(output.exit_code, EXIT_FAILURE);
        assert_eq!(
            output.stderr,
            format!("{}\n", plugins::API_HELPER_INDEXES_MESSAGE)
        );
    }

    #[test]
    fn a_run_creates_the_config_and_starts_and_stops() {
        let dir = temp_dir("startup");
        // The data directory itself does not exist yet: `run` creates it
        // through `load_configuration_options`, like the C++.
        let data_dir = dir.join("data");
        let output = run_with(
            &args(&[
                "witness_node",
                "-d",
                data_dir.to_str().unwrap(),
                "--p2p-endpoint",
                "127.0.0.1:0",
                "--seed-nodes",
                "[]",
                "--ignore-api-helper-indexes-warning",
            ]),
            test_hooks(),
        );
        assert_eq!(output.exit_code, EXIT_SUCCESS, "{}", output.stderr);

        let config = std::fs::read_to_string(data_dir.join("config.ini")).unwrap();
        assert!(config.contains("plugins = witness account_history market_history"));
        assert!(config.contains("rpc-endpoint"));
        assert!(data_dir.join("logging.ini").exists());
        assert!(data_dir.join("blockchain").exists());
        assert!(data_dir.join("p2p").exists());
        // The database was closed cleanly: a second run opens it again.
        let second = run_with(
            &args(&[
                "witness_node",
                "-d",
                data_dir.to_str().unwrap(),
                "--p2p-endpoint",
                "127.0.0.1:0",
                "--seed-nodes",
                "[]",
                "--ignore-api-helper-indexes-warning",
            ]),
            test_hooks(),
        );
        assert_eq!(second.exit_code, EXIT_SUCCESS, "{}", second.stderr);
    }

    #[test]
    fn a_fresh_database_reports_the_genesis_boundary() {
        let dir = temp_dir("genesis-boundary");
        let genesis_path = dir.join("genesis.json");
        std::fs::write(&genesis_path, "{}").unwrap();
        std::fs::write(
            dir.join("config.ini"),
            format!("genesis-json = {}\n", genesis_path.display()),
        )
        .unwrap();
        let output = run_with(
            &args(&[
                "witness_node",
                "-d",
                dir.to_str().unwrap(),
                "--p2p-endpoint",
                "127.0.0.1:0",
                "--seed-nodes",
                "[]",
                "--ignore-api-helper-indexes-warning",
            ]),
            RunHooks {
                wait: Wait::Immediately(0),
                ..RunHooks::default()
            },
        );
        assert_eq!(output.exit_code, EXIT_FAILURE);
        assert!(output.stderr.contains("Exiting with error:"));
        // The empty genesis has no timestamp, which init_genesis rejects.
        assert!(
            output.stderr.contains("Must initialize genesis timestamp"),
            "{}",
            output.stderr
        );
    }

    #[test]
    fn an_unknown_plugin_exits_with_failure() {
        let dir = temp_dir("unknown-plugin");
        let output = run(&args(&[
            "witness_node",
            "-d",
            dir.to_str().unwrap(),
            "--plugins",
            "witness nope",
        ]));
        assert_eq!(output.exit_code, EXIT_FAILURE);
        assert!(
            output.stderr.contains("Unknown plugin 'nope'"),
            "{}",
            output.stderr
        );
    }

    #[test]
    fn my_log_appends_a_newline() {
        let mut output = RunOutput::default();
        my_log(&mut output, "hello");
        assert_eq!(output.stderr, "hello\n");
        assert!(output.stdout.is_empty());
    }

    #[test]
    fn the_plugins_option_comes_from_the_config_file_too() {
        let dir = temp_dir("config-plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.ini"),
            "plugins = witness\nenable-p2p-network = false\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("logging.ini"),
            "[log.console_appender.stderr]\nstream = std_error\n",
        )
        .unwrap();
        let output = run_with(
            &args(&[
                "witness_node",
                "-d",
                dir.to_str().unwrap(),
                "--ignore-api-helper-indexes-warning",
            ]),
            test_hooks(),
        );
        assert_eq!(output.exit_code, EXIT_SUCCESS, "{}", output.stderr);
    }
}
