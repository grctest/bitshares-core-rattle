//! Port of `libraries/fc/include/fc/rpc/cli.hpp` and
//! `libraries/fc/src/rpc/cli.cpp`.
//!
//! | C++ | Here |
//! |---|---|
//! | `cli::format_result`, `set_prompt` | [`Cli`] |
//! | `cli::run` | [`Cli::run`], [`Cli::handle_line`] |
//! | `cli::start`, `cancel`, `stop`, `wait` | [`Cli::run`] is synchronous; [`Cli::cancel`] stops it between lines |
//! | `cli::send_call`, `send_callback`, `send_notice` | [`Cli::send_call`], ... (the C++ `FC_ASSERT(false)`) |
//! | `cli::getline` (virtual) | [`Cli::run`] takes any [`BufRead`] and [`Write`] |
//!
//! ## Deliberate differences
//!
//! - The C++ runs the loop in an `fc::async` task and `stop()` cancels and
//!   joins it. The port runs the loop on the calling thread; [`Cli::cancel`]
//!   makes it stop before the next prompt, and [`Cli::wait`] has nothing left
//!   to wait for.
//! - `getline` is virtual so a subclass can read from editline. The port has
//!   no editline (the C++ only uses it with `HAVE_EDITLINE`), so `run` reads
//!   lines from a [`BufRead`].
//! - `set_regex_secret` configured a `boost::regex` that hid a password while
//!   it was typed. `std` has no regex and the port has no echo control, so the
//!   expression is only recorded; [`Cli::regex_secret`] returns it.
//! - The C++ appends `char(EOF)` to the line before parsing it as a sequence of
//!   variants. The ported parser already stops at the end of the text, so the
//!   extra byte is not needed.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, Write};

use fc_base::variant::Variant;
use fc_io::json;

use super::api_connection::{ApiConnection, ApiSetDispatcher, API_SET_DATABASE};
use super::state::RpcError;

/// A failure of one CLI line.
#[derive(Debug)]
pub enum CliError {
    /// The line was not a sequence of JSON variants.
    Json(json::Error),
    /// The call failed.
    Rpc(RpcError),
    /// Reading a line or writing the result failed.
    Io(io::Error),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Json(error) => write!(f, "{error}"),
            CliError::Rpc(error) => write!(f, "{error}"),
            CliError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CliError {}

impl From<json::Error> for CliError {
    fn from(error: json::Error) -> Self {
        CliError::Json(error)
    }
}

impl From<RpcError> for CliError {
    fn from(error: RpcError) -> Self {
        CliError::Rpc(error)
    }
}

impl From<io::Error> for CliError {
    fn from(error: io::Error) -> Self {
        CliError::Io(error)
    }
}

/// `std::function<string(variant,const variants&)>`: a result formatter, given
/// the result and the whole argument list.
pub type ResultFormatter = Box<dyn FnMut(&Variant, &[Variant]) -> String>;

/// `fc::rpc::cli`: the interactive client.
pub struct Cli<D: ApiSetDispatcher> {
    connection: ApiConnection<D>,
    prompt: String,
    result_formatters: BTreeMap<String, ResultFormatter>,
    regex_secret: Option<String>,
    canceled: bool,
}

impl<D: ApiSetDispatcher> Cli<D> {
    /// A CLI over a connection, with the C++ prompt `>>>`.
    pub fn new(connection: ApiConnection<D>) -> Self {
        Cli {
            connection,
            prompt: ">>>".to_string(),
            result_formatters: BTreeMap::new(),
            regex_secret: None,
            canceled: false,
        }
    }

    /// A CLI over a bare dispatcher.
    pub fn with_dispatcher(dispatcher: D) -> Self {
        Self::new(ApiConnection::new(dispatcher))
    }

    /// The connection calls go through.
    pub fn connection(&self) -> &ApiConnection<D> {
        &self.connection
    }

    /// The connection, mutably (for callback registration).
    pub fn connection_mut(&mut self) -> &mut ApiConnection<D> {
        &mut self.connection
    }

    /// The prompt written before each line.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// `set_prompt`.
    pub fn set_prompt(&mut self, prompt: &str) {
        self.prompt = prompt.to_string();
    }

    /// `set_regex_secret`: recorded only (see the module docs).
    pub fn set_regex_secret(&mut self, expr: &str) {
        self.regex_secret = Some(expr.to_string());
    }

    /// The recorded secret expression.
    pub fn regex_secret(&self) -> Option<&str> {
        self.regex_secret.as_deref()
    }

    /// `format_result(method, formatter)`.
    pub fn format_result<F>(&mut self, method: &str, formatter: F)
    where
        F: FnMut(&Variant, &[Variant]) -> String + 'static,
    {
        self.result_formatters
            .insert(method.to_string(), Box::new(formatter));
    }

    /// `send_call`: the C++ `FC_ASSERT(false)`; a CLI is not a remote
    /// connection.
    pub fn send_call(
        &mut self,
        _api_id: u32,
        _method_name: &str,
        _args: &[Variant],
    ) -> Result<Variant, RpcError> {
        Err(RpcError::Assert(
            "cli::send_call is not supported".to_string(),
        ))
    }

    /// `send_callback`: the C++ `FC_ASSERT(false)`.
    pub fn send_callback(
        &mut self,
        _callback_id: u64,
        _args: &[Variant],
    ) -> Result<Variant, RpcError> {
        Err(RpcError::Assert(
            "cli::send_callback is not supported".to_string(),
        ))
    }

    /// `send_notice`: the C++ `FC_ASSERT(false)`.
    pub fn send_notice(
        &mut self,
        _callback_id: u64,
        _args: &[Variant],
    ) -> Result<(), RpcError> {
        Err(RpcError::Assert(
            "cli::send_notice is not supported".to_string(),
        ))
    }

    /// `cancel`: stop before the next prompt.
    pub fn cancel(&mut self) {
        self.canceled = true;
    }

    /// Whether [`Cli::cancel`] was called.
    pub fn is_canceled(&self) -> bool {
        self.canceled
    }

    /// `wait`: the C++ joins the async loop; the port's loop is synchronous.
    pub fn wait(&mut self) {}

    /// Handle one line: parse it as a sequence of variants, call the first as
    /// a method on API set 0 with the rest as arguments, and format the
    /// result.
    ///
    /// Returns `None` for an empty line.
    pub fn handle_line(&mut self, line: &str) -> Result<Option<String>, CliError> {
        let args = json::variants_from_string(line)?;
        if args.is_empty() {
            return Ok(None);
        }
        let method = match args[0].get_string() {
            Ok(method) => method.to_string(),
            Err(_) => {
                return Err(RpcError::InvalidParams(
                    "the first argument must be a method name".to_string(),
                )
                .into())
            }
        };
        let result = self
            .connection
            .receive_call(API_SET_DATABASE, &method, &args[1..])?;
        match self.result_formatters.get_mut(&method) {
            Some(formatter) => Ok(Some(formatter(&result, &args))),
            None => Ok(Some(json::to_pretty_string(&result)?)),
        }
    }

    /// `run` over the process's standard input and output (the C++
    /// `start()`'s default `getline`).
    pub fn run_stdio(&mut self) -> Result<(), CliError> {
        let stdin = io::stdin();
        let mut input = stdin.lock();
        let stdout = io::stdout();
        let mut output = stdout.lock();
        let input = &mut input as &mut (dyn BufRead + 'static);
        let output = &mut output as &mut (dyn Write + 'static);
        self.run(input, output)
    }

    /// `run`: prompt, read a line, handle it, until end of input or
    /// [`Cli::cancel`].
    pub fn run(
        &mut self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
    ) -> Result<(), CliError> {
        loop {
            if self.canceled {
                break;
            }
            output.write_all(self.prompt.as_bytes())?;
            output.flush()?;
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                break;
            }
            match self.handle_line(&line) {
                Ok(Some(text)) => writeln!(output, "{text}")?,
                Ok(None) => {}
                Err(error) => writeln!(output, "{error}")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl ApiSetDispatcher for Echo {
        fn receive_call(
            &mut self,
            api_id: u32,
            method_name: &str,
            args: &[Variant],
        ) -> Result<Variant, RpcError> {
            match (api_id, method_name) {
                (API_SET_DATABASE, "echo") => {
                    Ok(args.first().cloned().unwrap_or(Variant::Null))
                }
                (_, other) => Err(RpcError::MethodNotFound(other.to_string())),
            }
        }
    }

    fn cli() -> Cli<Echo> {
        Cli::with_dispatcher(Echo)
    }

    #[test]
    fn a_line_calls_api_set_zero() {
        let mut cli = cli();
        assert_eq!(
            cli.handle_line(r#""echo" 7"#).unwrap(),
            Some("7".to_string())
        );
        assert_eq!(cli.handle_line("").unwrap(), None);
    }

    #[test]
    fn a_formatter_replaces_the_default_output() {
        let mut cli = cli();
        cli.format_result("echo", |result, args| {
            format!("{} args, first {}", args.len() - 1, result.as_int64().unwrap_or_default())
        });
        assert_eq!(
            cli.handle_line(r#""echo" 7 8"#).unwrap(),
            Some("2 args, first 7".to_string())
        );
    }

    #[test]
    fn a_bad_method_name_is_an_error() {
        let mut cli = cli();
        assert!(matches!(
            cli.handle_line("7"),
            Err(CliError::Rpc(RpcError::InvalidParams(_)))
        ));
    }

    #[test]
    fn an_unknown_method_reports_the_dispatch_error() {
        let mut cli = cli();
        assert!(matches!(
            cli.handle_line(r#""nope""#),
            Err(CliError::Rpc(RpcError::MethodNotFound(_)))
        ));
    }

    #[test]
    fn run_prompts_each_line_and_prints_results_and_errors() {
        let mut cli = cli();
        let mut input = std::io::Cursor::new(
            b"\"echo\" 1\n\"nope\"\n\"echo\" \"two\"\n".to_vec(),
        );
        let mut output = Vec::new();
        cli.run(&mut input, &mut output).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(
            text,
            ">>>1\n>>>No method with name 'nope'\n>>>\"two\"\n>>>"
        );
    }

    #[test]
    fn cancel_stops_run() {
        let mut cli = cli();
        cli.cancel();
        assert!(cli.is_canceled());
        let mut input = std::io::Cursor::new(b"\"echo\" 1\n".to_vec());
        let mut output = Vec::new();
        cli.run(&mut input, &mut output).unwrap();
        assert!(output.is_empty());
        cli.wait();
    }

    #[test]
    fn prompt_and_secret_are_recorded() {
        let mut cli = cli();
        cli.set_prompt("rpc> ");
        cli.set_regex_secret("^wallet");
        assert_eq!(cli.prompt(), "rpc> ");
        assert_eq!(cli.regex_secret(), Some("^wallet"));
    }

    #[test]
    fn a_cli_is_not_a_remote_connection() {
        let mut cli = cli();
        assert!(cli.send_call(0, "m", &[]).is_err());
        assert!(cli.send_callback(0, &[]).is_err());
        assert!(cli.send_notice(0, &[]).is_err());
    }
}
