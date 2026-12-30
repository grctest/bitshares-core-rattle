//! The program's error type.
//!
//! The C++ `main` catches `fc::exception` and prints `to_detail_string()`.
//! The port has one enum per failure family of the crates it drives, so a
//! caller can still tell a bad option from a chain error. Errors are not
//! lost: every variant keeps the ported crate's own error.

use app_core::application::ApplicationError;
use app_core::config_util::ConfigError;
use fc_base::variant::VariantError;
use fc_io::json;
use net_node::error::NodeError;
use platform_net::ip::EndpointParseError;
use util_misc::program_options::OptionsError;

use platform_net::rpc::state::RpcError;

/// A failure of the witness node program.
#[derive(Debug)]
pub enum NodeWitnessError {
    /// A command-line or configuration-file option could not be read.
    Options(OptionsError),
    /// `config.ini`/`logging.ini` could not be created or loaded.
    Config(ConfigError),
    /// The application, a plugin or the chain database failed.
    Application(ApplicationError),
    /// The P2P node failed.
    Node(NodeError),
    /// An endpoint string (`ip:port`) could not be parsed.
    Endpoint(EndpointParseError),
    /// A file or socket operation failed.
    Io(std::io::Error),
    /// A JSON text could not be parsed.
    Json(json::Error),
    /// A variant value could not be converted.
    Variant(VariantError),
    /// An RPC message could not be dispatched.
    Rpc(RpcError),
    /// An option that the C++ `options.at` requires is missing.
    MissingOption(&'static str),
}

impl std::fmt::Display for NodeWitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NodeWitnessError::Options(error) => write!(f, "{error}"),
            NodeWitnessError::Config(error) => write!(f, "{error}"),
            NodeWitnessError::Application(error) => write!(f, "{error}"),
            NodeWitnessError::Node(error) => write!(f, "{error}"),
            NodeWitnessError::Endpoint(error) => write!(f, "{error}"),
            NodeWitnessError::Io(error) => write!(f, "{error}"),
            NodeWitnessError::Json(error) => write!(f, "{error}"),
            NodeWitnessError::Variant(error) => write!(f, "{}", error.message()),
            NodeWitnessError::Rpc(error) => write!(f, "{error}"),
            NodeWitnessError::MissingOption(name) => {
                write!(f, "the option '{name}' is missing")
            }
        }
    }
}

impl std::error::Error for NodeWitnessError {}

impl From<OptionsError> for NodeWitnessError {
    fn from(error: OptionsError) -> Self {
        NodeWitnessError::Options(error)
    }
}

impl From<ConfigError> for NodeWitnessError {
    fn from(error: ConfigError) -> Self {
        NodeWitnessError::Config(error)
    }
}

impl From<ApplicationError> for NodeWitnessError {
    fn from(error: ApplicationError) -> Self {
        NodeWitnessError::Application(error)
    }
}

impl From<NodeError> for NodeWitnessError {
    fn from(error: NodeError) -> Self {
        NodeWitnessError::Node(error)
    }
}

impl From<EndpointParseError> for NodeWitnessError {
    fn from(error: EndpointParseError) -> Self {
        NodeWitnessError::Endpoint(error)
    }
}

impl From<std::io::Error> for NodeWitnessError {
    fn from(error: std::io::Error) -> Self {
        NodeWitnessError::Io(error)
    }
}

impl From<json::Error> for NodeWitnessError {
    fn from(error: json::Error) -> Self {
        NodeWitnessError::Json(error)
    }
}

impl From<VariantError> for NodeWitnessError {
    fn from(error: VariantError) -> Self {
        NodeWitnessError::Variant(error)
    }
}

impl From<RpcError> for NodeWitnessError {
    fn from(error: RpcError) -> Self {
        NodeWitnessError::Rpc(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_option_is_displayed() {
        let error = NodeWitnessError::MissingOption("plugins");
        assert_eq!(error.to_string(), "the option 'plugins' is missing");
    }

    #[test]
    fn option_errors_are_wrapped() {
        let error: NodeWitnessError = OptionsError::UnknownOption {
            name: "--nope".to_string(),
        }
        .into();
        assert!(matches!(error, NodeWitnessError::Options(_)));
        assert!(error.to_string().contains("--nope"));
    }
}
