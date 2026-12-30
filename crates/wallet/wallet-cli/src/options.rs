//! Command-line options of `cli_wallet`.
//!
//! Ports the `boost::program_options::options_description opts;` block of
//! `main.cpp`, including its option names, short names, implicit and default
//! values and help strings.

use util_misc::program_options::{
    parse_command_line, OptionSpec, OptionsDescription, OptionsError, VariablesMap,
};

/// The default wallet file, `wallet.json`.
pub const DEFAULT_WALLET_FILE: &str = "wallet.json";

/// The option descriptions of `cli_wallet`.
pub fn cli_options() -> OptionsDescription {
    OptionsDescription::new("Allowed options")
        .add_option(
            OptionSpec::flag("help")
                .short('h')
                .describe("Print this help message and exit."),
        )
        .add_option(
            OptionSpec::value("server-rpc-endpoint")
                .short('s')
                .implicit_value("ws://127.0.0.1:8090")
                .describe("Server websocket RPC endpoint"),
        )
        .add_option(
            OptionSpec::value("server-rpc-user")
                .short('u')
                .describe("Server Username"),
        )
        .add_option(
            OptionSpec::value("server-rpc-password")
                .short('p')
                .describe("Server Password"),
        )
        .add_option(
            OptionSpec::value("rpc-endpoint")
                .short('r')
                .implicit_value("127.0.0.1:8091")
                .describe(
                    "Endpoint for wallet websocket RPC to listen on (DEPRECATED, use rpc-http-endpoint instead)",
                ),
        )
        .add_option(
            OptionSpec::value("rpc-tls-endpoint")
                .short('t')
                .implicit_value("127.0.0.1:8092")
                .describe("Endpoint for wallet websocket TLS RPC to listen on"),
        )
        .add_option(
            OptionSpec::value("rpc-tls-certificate")
                .short('c')
                .implicit_value("server.pem")
                .describe("PEM certificate for wallet websocket TLS RPC"),
        )
        .add_option(
            OptionSpec::value("rpc-http-endpoint")
                .short('H')
                .implicit_value("127.0.0.1:8093")
                .describe("Endpoint for wallet HTTP and websocket RPC to listen on"),
        )
        .add_option(OptionSpec::flag("daemon").short('d').describe("Run the wallet in daemon mode"))
        .add_option(
            OptionSpec::value("wallet-file")
                .short('w')
                .implicit_value(DEFAULT_WALLET_FILE)
                .describe("wallet to load"),
        )
        .add_option(OptionSpec::value("chain-id").describe("chain ID to connect to"))
        .add_option(
            OptionSpec::flag("suggest-brain-key")
                .describe("Suggest a safe brain key to use for creating your account"),
        )
        .add_option(
            OptionSpec::value("logs-rpc-console-level")
                .default_value("info")
                .describe("Level of console logging. Allowed levels: info, debug, warn, error, all"),
        )
        .add_option(
            OptionSpec::value("logs-rpc-file")
                .default_value("false")
                .describe("Turn on/off file logging"),
        )
        .add_option(
            OptionSpec::value("logs-rpc-file-level")
                .default_value("debug")
                .describe("Level of file logging. Allowed levels: info, debug, warn, error, all"),
        )
        .add_option(
            OptionSpec::value("logs-rpc-file-name")
                .default_value("rpc.log")
                .describe("File name for file rpc logs"),
        )
        .add_option(
            OptionSpec::flag("version")
                .short('v')
                .describe("Display version information"),
        )
}

/// The parsed options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOptions {
    /// `--help`.
    pub help: bool,
    /// `--version`.
    pub version: bool,
    /// `--suggest-brain-key`.
    pub suggest_brain_key: bool,
    /// `--daemon`.
    pub daemon: bool,
    /// `--wallet-file`.
    pub wallet_file: String,
    /// `--chain-id`.
    pub chain_id: Option<String>,
    /// `--server-rpc-endpoint`.
    pub server_rpc_endpoint: Option<String>,
    /// `--server-rpc-user`.
    pub server_rpc_user: Option<String>,
    /// `--server-rpc-password`.
    pub server_rpc_password: Option<String>,
    /// `--rpc-endpoint`.
    pub rpc_endpoint: Option<String>,
    /// `--rpc-tls-endpoint`.
    pub rpc_tls_endpoint: Option<String>,
    /// `--rpc-tls-certificate`.
    pub rpc_tls_certificate: String,
    /// `--rpc-http-endpoint`.
    pub rpc_http_endpoint: Option<String>,
    /// `--logs-rpc-console-level`.
    pub logs_rpc_console_level: String,
    /// `--logs-rpc-file`.
    pub logs_rpc_file: bool,
    /// `--logs-rpc-file-level`.
    pub logs_rpc_file_level: String,
    /// `--logs-rpc-file-name`.
    pub logs_rpc_file_name: String,
}

impl CliOptions {
    /// Read the options out of a variables map.
    pub fn from_variables(options: &VariablesMap) -> Result<Self, OptionsError> {
        let flag = |name: &str| options.contains(name);
        let value = |name: &str| options.value(name).map(|text| text.to_string());
        Ok(CliOptions {
            help: flag("help"),
            version: flag("version"),
            suggest_brain_key: flag("suggest-brain-key"),
            daemon: flag("daemon"),
            wallet_file: value("wallet-file").unwrap_or_else(|| DEFAULT_WALLET_FILE.to_string()),
            chain_id: value("chain-id"),
            server_rpc_endpoint: value("server-rpc-endpoint"),
            server_rpc_user: value("server-rpc-user"),
            server_rpc_password: value("server-rpc-password"),
            rpc_endpoint: value("rpc-endpoint"),
            rpc_tls_endpoint: value("rpc-tls-endpoint"),
            rpc_tls_certificate: value("rpc-tls-certificate")
                .unwrap_or_else(|| "server.pem".to_string()),
            rpc_http_endpoint: value("rpc-http-endpoint"),
            logs_rpc_console_level: value("logs-rpc-console-level")
                .unwrap_or_else(|| "info".to_string()),
            logs_rpc_file: options.get::<bool>("logs-rpc-file")?.unwrap_or(false),
            logs_rpc_file_level: value("logs-rpc-file-level")
                .unwrap_or_else(|| "debug".to_string()),
            logs_rpc_file_name: value("logs-rpc-file-name")
                .unwrap_or_else(|| "rpc.log".to_string()),
        })
    }
}

/// Parse `argv` (`argv[0]` is the program name).
pub fn parse(argv: &[String]) -> Result<CliOptions, OptionsError> {
    let description = cli_options();
    let variables = parse_command_line(argv, &description)?;
    CliOptions::from_variables(&variables)
}

/// The help text printed for `--help`.
pub fn help_text() -> String {
    format!("{}\n", cli_options().help_text())
}

/// The version text printed for `--version`.
///
/// The C++ prints the git revision, SSL, Boost and Websocket++ versions.
/// This port has no equivalent libraries, so their lines say `n/a`; the
/// labels and order stay the same.
pub fn version_text() -> String {
    use util_misc::git_revision::{
        GIT_REVISION_DESCRIPTION, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
    };
    let mut text = String::new();
    text.push_str(&format!("Version: {GIT_REVISION_DESCRIPTION}\n"));
    text.push_str(&format!("SHA: {GIT_REVISION_SHA}\n"));
    text.push_str(&format!(
        "Timestamp: {}\n",
        wallet_api::time::approximate_relative_time_string(
            GIT_REVISION_UNIX_TIMESTAMP,
            wallet_api::time::now_seconds(),
            ""
        )
    ));
    text.push_str("SSL: n/a\n");
    text.push_str("Boost: n/a\n");
    text.push_str("Websocket++: n/a\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn version_text_prints_the_real_revision_constants() {
        use util_misc::git_revision::{
            GIT_REVISION_DESCRIPTION, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
        };
        let text = version_text();
        assert!(text.contains(&format!("Version: {GIT_REVISION_DESCRIPTION}\n")));
        assert!(text.contains(&format!("SHA: {GIT_REVISION_SHA}\n")));
        assert!(text.contains("Timestamp: "));
        assert!(text.ends_with("Websocket++: n/a\n"));
        assert_eq!(GIT_REVISION_SHA.len(), 40);
        assert!(GIT_REVISION_SHA.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(GIT_REVISION_SHA, "0".repeat(40));
        assert!(GIT_REVISION_UNIX_TIMESTAMP > 0);
    }

    #[test]
    fn defaults_match_the_cpp() {
        let options = parse(&argv(&["cli_wallet"])).unwrap();
        assert_eq!(options.wallet_file, "wallet.json");
        assert!(!options.daemon);
        assert!(!options.help);
        assert_eq!(options.logs_rpc_console_level, "info");
        assert_eq!(options.logs_rpc_file_level, "debug");
        assert_eq!(options.logs_rpc_file_name, "rpc.log");
        assert!(!options.logs_rpc_file);
        assert_eq!(options.rpc_tls_certificate, "server.pem");
    }

    #[test]
    fn short_and_long_options_parse() {
        let options = parse(&argv(&[
            "cli_wallet",
            "-w",
            "w.json",
            "--chain-id=abc",
            "-s",
            "ws://host:1",
            "-u",
            "user",
            "-p",
            "pass",
            "-d",
        ]))
        .unwrap();
        assert_eq!(options.wallet_file, "w.json");
        assert_eq!(options.chain_id.as_deref(), Some("abc"));
        assert_eq!(options.server_rpc_endpoint.as_deref(), Some("ws://host:1"));
        assert_eq!(options.server_rpc_user.as_deref(), Some("user"));
        assert_eq!(options.server_rpc_password.as_deref(), Some("pass"));
        assert!(options.daemon);
    }

    #[test]
    fn implicit_values_apply() {
        let options = parse(&argv(&["cli_wallet", "-w", "-s"])).unwrap();
        assert_eq!(options.wallet_file, "wallet.json");
        assert_eq!(
            options.server_rpc_endpoint.as_deref(),
            Some("ws://127.0.0.1:8090")
        );
    }

    #[test]
    fn unknown_options_are_errors() {
        assert!(matches!(
            parse(&argv(&["cli_wallet", "--nope"])),
            Err(OptionsError::UnknownOption { .. })
        ));
    }

    #[test]
    fn help_lists_every_cpp_option() {
        let text = help_text();
        for option in [
            "help",
            "server-rpc-endpoint",
            "server-rpc-user",
            "server-rpc-password",
            "rpc-endpoint",
            "rpc-tls-endpoint",
            "rpc-tls-certificate",
            "rpc-http-endpoint",
            "daemon",
            "wallet-file",
            "chain-id",
            "suggest-brain-key",
            "logs-rpc-console-level",
            "logs-rpc-file",
            "logs-rpc-file-level",
            "logs-rpc-file-name",
            "version",
        ] {
            assert!(text.contains(option), "help misses {option}:\n{text}");
        }
    }
}
