//! The wallet's error type.
//!
//! The C++ throws `fc::assert_exception`, `fc::invalid_arg_exception`,
//! `fc::canceled_exception`, `fc::key_not_found_exception`, `fc::parse_error_exception`
//! and the wallet's own `fc::exception` cases. They all become [`WalletError`],
//! one variant per distinct failure, so callers can still tell them apart.

use std::fmt;

/// A failed wallet operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalletError {
    /// `FC_ASSERT` and `FC_THROW` without a more specific type.
    Assert(String),
    /// `fc::invalid_arg_exception`.
    InvalidArgument(String),
    /// `fc::canceled_exception`, thrown by `quit()`.
    Canceled,
    /// `fc::key_not_found_exception`.
    KeyNotFound(String),
    /// The wallet is locked and the operation needs the private keys.
    WalletLocked,
    /// A WIF string does not decode to a private key.
    InvalidPrivateKey,
    /// An account name or id did not resolve.
    AccountNotFound(String),
    /// An asset symbol or id did not resolve.
    AssetNotFound(String),
    /// The wallet's chain id and the remote node's differ.
    ChainIdMismatch {
        /// The chain id stored in the wallet.
        wallet: String,
        /// The chain id the remote node reported.
        remote: String,
    },
    /// The wallet file is not a wallet or has a bad shape.
    InvalidWalletFile(String),
    /// A chain id string is not a 32-byte hex digest.
    InvalidChainId(String),
    /// A JSON parse or conversion failure.
    Json(String),
    /// A file system failure.
    Io {
        /// The Rust error kind.
        kind: std::io::ErrorKind,
        /// The original message.
        message: String,
    },
    /// A cryptographic failure: a bad AES padding, a bad curve point, ...
    Crypto(String),
    /// The operation needs a component that this port does not have (yet).
    Unsupported(String),
    /// The remote node rejected a broadcast.
    BroadcastFailed(String),
    /// A builder handle is not open.
    BuilderNotFound(u32),
    /// An operation index outside a builder transaction.
    OperationIndexOutOfRange {
        /// The builder handle.
        handle: u32,
        /// The requested index.
        index: u32,
        /// The number of operations in the transaction.
        count: usize,
    },
    /// No label maps to the requested public key.
    MissingKey(String),
    /// A label is already used for another key.
    DuplicateLabel(String),
    /// A command line or JSON argument could not be parsed.
    Parse(String),
    /// The remote node returned an error.
    Remote(String),
}

impl WalletError {
    /// The C++ exception class this case came from, for diagnostics.
    pub fn kind_name(&self) -> &'static str {
        match self {
            WalletError::Assert(_) => "assert_exception",
            WalletError::InvalidArgument(_) => "invalid_arg_exception",
            WalletError::Canceled => "canceled_exception",
            WalletError::KeyNotFound(_) => "key_not_found_exception",
            WalletError::WalletLocked => "wallet_locked_exception",
            WalletError::InvalidPrivateKey => "invalid_private_key",
            WalletError::AccountNotFound(_) => "account_not_found",
            WalletError::AssetNotFound(_) => "asset_not_found",
            WalletError::ChainIdMismatch { .. } => "chain_id_mismatch",
            WalletError::InvalidWalletFile(_) => "invalid_wallet_file",
            WalletError::InvalidChainId(_) => "invalid_chain_id",
            WalletError::Json(_) => "parse_error_exception",
            WalletError::Io { .. } => "io_error",
            WalletError::Crypto(_) => "crypto_error",
            WalletError::Unsupported(_) => "unsupported",
            WalletError::BroadcastFailed(_) => "broadcast_failed",
            WalletError::BuilderNotFound(_) => "builder_not_found",
            WalletError::OperationIndexOutOfRange { .. } => "operation_index_out_of_range",
            WalletError::MissingKey(_) => "missing_key",
            WalletError::DuplicateLabel(_) => "duplicate_label",
            WalletError::Parse(_) => "parse_error_exception",
            WalletError::Remote(_) => "rpc_error",
        }
    }
}

impl fmt::Display for WalletError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WalletError::Assert(message) => write!(f, "{message}"),
            WalletError::InvalidArgument(message) => write!(f, "{message}"),
            WalletError::Canceled => write!(f, "Canceled"),
            WalletError::KeyNotFound(key) => write!(f, "Key '{key}' not found!"),
            WalletError::WalletLocked => write!(f, "Wallet is locked"),
            WalletError::InvalidPrivateKey => write!(f, "Invalid private key"),
            WalletError::AccountNotFound(name) => write!(f, "Unable to find account '{name}'"),
            WalletError::AssetNotFound(name) => write!(f, "Unable to find asset '{name}'"),
            WalletError::ChainIdMismatch { wallet, remote } => write!(
                f,
                "Remote server gave us an unexpected chain_id: remote {remote}, wallet {wallet}"
            ),
            WalletError::InvalidWalletFile(message) => write!(f, "Invalid wallet file: {message}"),
            WalletError::InvalidChainId(text) => write!(f, "Invalid chain ID: {text}"),
            WalletError::Json(message) => write!(f, "{message}"),
            WalletError::Io { message, .. } => write!(f, "{message}"),
            WalletError::Crypto(message) => write!(f, "{message}"),
            WalletError::Unsupported(message) => write!(f, "{message}"),
            WalletError::BroadcastFailed(message) => write!(f, "{message}"),
            WalletError::BuilderNotFound(handle) => {
                write!(f, "Builder transaction {handle} not found")
            }
            WalletError::OperationIndexOutOfRange {
                handle,
                index,
                count,
            } => write!(
                f,
                "Operation index {index} is out of range for builder transaction {handle} (has {count} operations)"
            ),
            WalletError::MissingKey(key) => write!(f, "Key '{key}' not found in the wallet"),
            WalletError::DuplicateLabel(label) => write!(f, "Label '{label}' is already in use"),
            WalletError::Parse(message) => write!(f, "{message}"),
            WalletError::Remote(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for WalletError {}

impl From<std::io::Error> for WalletError {
    fn from(error: std::io::Error) -> Self {
        WalletError::Io {
            kind: error.kind(),
            message: error.to_string(),
        }
    }
}

impl From<WalletError> for std::io::Error {
    fn from(error: WalletError) -> Self {
        match error {
            WalletError::Io { kind, message } => std::io::Error::new(kind, message),
            other => std::io::Error::new(std::io::ErrorKind::Other, other.to_string()),
        }
    }
}

impl From<fc_io::json::Error> for WalletError {
    fn from(error: fc_io::json::Error) -> Self {
        WalletError::Json(error.message())
    }
}

impl From<fc_base::variant::VariantError> for WalletError {
    fn from(error: fc_base::variant::VariantError) -> Self {
        WalletError::Json(error.message())
    }
}

impl From<fc_crypto::hex::HexError> for WalletError {
    fn from(error: fc_crypto::hex::HexError) -> Self {
        WalletError::Parse(format!("invalid hexadecimal digit '{}'", error.byte as char))
    }
}

impl From<fc_crypto::base58::Base58Error> for WalletError {
    fn from(error: fc_crypto::base58::Base58Error) -> Self {
        WalletError::Parse(error.to_string())
    }
}

/// The wallet's result type.
pub type WalletResult<T> = Result<T, WalletError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_the_failure_cases_distinct() {
        assert_eq!(
            WalletError::KeyNotFound("BTS".into()).to_string(),
            "Key 'BTS' not found!"
        );
        assert_eq!(
            WalletError::ChainIdMismatch {
                wallet: "aa".into(),
                remote: "bb".into()
            }
            .to_string(),
            "Remote server gave us an unexpected chain_id: remote bb, wallet aa"
        );
        assert_eq!(WalletError::WalletLocked.to_string(), "Wallet is locked");
        assert_eq!(
            WalletError::BuilderNotFound(3).to_string(),
            "Builder transaction 3 not found"
        );
    }

    #[test]
    fn io_errors_round_trip() {
        let io = std::io::Error::new(std::io::ErrorKind::NotFound, "no wallet");
        let wallet: WalletError = io.into();
        assert_eq!(
            wallet,
            WalletError::Io {
                kind: std::io::ErrorKind::NotFound,
                message: "no wallet".to_string()
            }
        );
        let back: std::io::Error = wallet.into();
        assert_eq!(back.kind(), std::io::ErrorKind::NotFound);
    }
}
