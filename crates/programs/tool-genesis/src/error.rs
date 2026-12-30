//! The local error type that replaces `fc::exception`.
//!
//! The C++ tools throw `fc::exception`s (and, in a few places, `std::`
//! exceptions) and print `e.to_detail_string()`, which appends logging
//! context and a stack trace. Neither is reproducible here, so each failure
//! case keeps its own variant with the message of the throw site:
//!
//! | Variant | C++ source |
//! |---|---|
//! | [`ToolError::Options`] | `boost::program_options::error` |
//! | [`ToolError::MissingOption`] | the explicit `--... option is required` checks |
//! | [`ToolError::GenesisFile`] | a failed file read (the C++ silently reads nothing) |
//! | [`ToolError::GenesisJson`] | `fc::json::from_string` on the genesis file |
//! | [`ToolError::GenesisOutput`] | `fc::json::save_to_file` |
//! | [`ToolError::Variant`] | `fc::variant::as<genesis_state_type>` |
//! | [`ToolError::Genesis`] | inconsistent genesis data (undefined behavior in C++) |
//! | [`ToolError::Number`] | `std::stoi` in `get_dev_key` |
//! | [`ToolError::ActiveWitnesses`] | the init-accounts check in `genesis_update` |
//! | [`ToolError::Ecc`] | `fc::ecc` public-key derivation (secp256k1) |
//! | [`ToolError::PtsAddress`] | `pts_address` construction in `convert_address` |
//! | [`ToolError::Json`] | `fc::json::to_string` |

use std::fmt;
use std::io;

use fc_base::variant::VariantError;
use fc_io::json;
use protocol::types::pts_address::PtsAddressError;
use util_misc::program_options::OptionsError;

use crate::ecc::EccError;

/// Why `std::stoi` would have thrown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberError {
    /// `std::invalid_argument`: no digits after the optional sign.
    InvalidArgument,
    /// `std::out_of_range`: the value does not fit an `int`.
    OutOfRange,
}

impl fmt::Display for NumberError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NumberError::InvalidArgument => f.write_str("invalid argument"),
            NumberError::OutOfRange => f.write_str("out of range"),
        }
    }
}

/// A failure of one of the genesis tools.
#[derive(Debug)]
pub enum ToolError {
    /// A command-line parse or value-conversion error.
    Options(OptionsError),
    /// A required option was not given.
    MissingOption(&'static str),
    /// The genesis file could not be read.
    GenesisFile { path: String, source: io::Error },
    /// The genesis file is not valid JSON.
    GenesisJson(json::Error),
    /// The output genesis file could not be written.
    GenesisOutput { path: String, error: json::Error },
    /// The JSON value is not a genesis state.
    Variant(VariantError),
    /// Genesis data that the C++ indexes out of bounds or assigns unchecked.
    Genesis(String),
    /// A command-line integer that `std::stoi` would reject.
    Number { text: String, reason: NumberError },
    /// The `initial_active_witnesses` entries are not prefixed `init`.
    ActiveWitnesses { count: u64 },
    /// Public-key derivation failed (invalid secp256k1 private key).
    Ecc(EccError),
    /// A PTS address could not be parsed.
    PtsAddress(PtsAddressError),
    /// A JSON value could not be written.
    Json(json::Error),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::Options(error) => write!(f, "{error}"),
            ToolError::MissingOption(name) => write!(f, "--{name} option is required"),
            ToolError::GenesisFile { path, source } => {
                write!(f, "could not read genesis file {path}: {source}")
            }
            ToolError::GenesisJson(error) => write!(f, "invalid genesis JSON: {error}"),
            ToolError::GenesisOutput { path, error } => {
                write!(f, "could not write genesis file {path}: {error}")
            }
            ToolError::Variant(error) => write!(f, "invalid genesis state: {error}"),
            ToolError::Genesis(message) => f.write_str(message),
            ToolError::Number { text, reason } => {
                write!(f, "invalid number '{text}': {reason}")
            }
            ToolError::ActiveWitnesses { count } => write!(
                f,
                "need {count} init accounts as first entries in initial_active_witnesses"
            ),
            ToolError::Ecc(error) => write!(f, "{error}"),
            ToolError::PtsAddress(error) => write!(f, "{error}"),
            ToolError::Json(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ToolError::GenesisFile { source, .. } => Some(source),
            ToolError::GenesisOutput { error, .. } | ToolError::Json(error) => Some(error),
            ToolError::Variant(error) => Some(error),
            ToolError::Options(error) => Some(error),
            ToolError::Ecc(error) => Some(error),
            _ => None,
        }
    }
}

impl From<EccError> for ToolError {
    fn from(error: EccError) -> Self {
        ToolError::Ecc(error)
    }
}

impl From<VariantError> for ToolError {
    fn from(error: VariantError) -> Self {
        ToolError::Variant(error)
    }
}

impl From<json::Error> for ToolError {
    fn from(error: json::Error) -> Self {
        ToolError::Json(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_the_cpp_text() {
        assert_eq!(
            ToolError::MissingOption("genesis-json").to_string(),
            "--genesis-json option is required"
        );
        assert_eq!(
            ToolError::ActiveWitnesses { count: 11 }.to_string(),
            "need 11 init accounts as first entries in initial_active_witnesses"
        );
        assert_eq!(
            ToolError::Options(OptionsError::UnknownOption {
                name: "--nope".to_string()
            })
            .to_string(),
            "unrecognised option '--nope'"
        );
    }

    #[test]
    fn number_reasons_name_the_stoi_exceptions() {
        assert_eq!(NumberError::InvalidArgument.to_string(), "invalid argument");
        assert_eq!(NumberError::OutOfRange.to_string(), "out of range");
    }

    #[test]
    fn ecc_errors_are_distinguishable() {
        let error = ToolError::Ecc(EccError::InvalidPrivateKey);
        assert_eq!(error.to_string(), "invalid secp256k1 private key");
        assert!(matches!(error, ToolError::Ecc(_)));
    }
}
