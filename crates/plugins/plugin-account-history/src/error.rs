//! The errors of the account-history crate.
//!
//! Port of the `fc::exception`s of `account_history_plugin.cpp`. The C++ code
//! wraps every body in `try { .. } FC_CAPTURE_AND_RETHROW`, which adds context
//! but no new messages; here the underlying errors are variants of one enum.

use std::fmt;

use chain_core::database::ChainError;
use db_core::index::IndexError;
use app_core::plugin::PluginError;
use protocol::types::object_id::ObjectIdError;
use util_misc::program_options::OptionsError;

/// A failure of the account-history plugin.
#[derive(Debug)]
pub enum AccountHistoryError {
    /// An error from the object database.
    Index(IndexError),
    /// An error from the chain database.
    Chain(ChainError),
    /// A program option could not be read.
    Options(OptionsError),
    /// The operation history object referenced by an account history entry is
    /// missing. The C++ `operation_id(db)` would assert in the database.
    MissingOperationHistory(protocol::types::ids::OperationHistoryId),
    /// The plugin's index was not registered.
    IndexNotRegistered,
    /// A generic object id could not be converted to its typed form.
    ObjectId(ObjectIdError),
    /// An error from the plugin layer (option loading).
    Plugin(PluginError),
}

impl fmt::Display for AccountHistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccountHistoryError::Index(error) => write!(f, "{error}"),
            AccountHistoryError::Chain(error) => write!(f, "{error}"),
            AccountHistoryError::Options(error) => write!(f, "{error}"),
            AccountHistoryError::MissingOperationHistory(id) => {
                write!(f, "unable to find operation history object {id}")
            }
            AccountHistoryError::IndexNotRegistered => {
                f.write_str("the account history index is not registered")
            }
            AccountHistoryError::ObjectId(error) => write!(f, "{error}"),
            AccountHistoryError::Plugin(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AccountHistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AccountHistoryError::Index(error) => Some(error),
            AccountHistoryError::Chain(error) => Some(error),
            AccountHistoryError::Options(error) => Some(error),
            _ => None,
        }
    }
}

impl From<IndexError> for AccountHistoryError {
    fn from(error: IndexError) -> Self {
        AccountHistoryError::Index(error)
    }
}

impl From<ChainError> for AccountHistoryError {
    fn from(error: ChainError) -> Self {
        AccountHistoryError::Chain(error)
    }
}

impl From<OptionsError> for AccountHistoryError {
    fn from(error: OptionsError) -> Self {
        AccountHistoryError::Options(error)
    }
}

impl From<ObjectIdError> for AccountHistoryError {
    fn from(error: ObjectIdError) -> Self {
        AccountHistoryError::ObjectId(error)
    }
}

impl From<PluginError> for AccountHistoryError {
    fn from(error: PluginError) -> Self {
        AccountHistoryError::Plugin(error)
    }
}
