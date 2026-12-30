//! The errors of the market-history crate.
//!
//! Port of the `fc::exception`s of `market_history_plugin.cpp` and of
//! `history_api`'s market-history methods in `libraries/app/api.cpp`.
//!
//! The C++ plugin wraps its processing in `FC_CAPTURE_AND_LOG` (log and
//! continue) and the API in `FC_CAPTURE_AND_RETHROW`; the API errors are
//! variants here, and the plugin's processing errors are returned from the
//! lower-level functions while the block driver keeps the C++ continue
//! behavior.

use std::fmt;

use app_core::database_api::ApiError;
use chain_core::database::ChainError;
use db_core::index::IndexError;
use protocol::types::object_id::ObjectIdError;
use util_misc::program_options::OptionsError;

/// A failure of the market-history plugin or API.
#[derive(Debug)]
pub enum MarketHistoryError {
    /// An error from the object database.
    Index(IndexError),
    /// An error from the chain database.
    Chain(ChainError),
    /// A program option could not be read.
    Options(OptionsError),
    /// The `bucket-size` option is not a JSON array of numbers.
    Json(fc_io::json::Error),
    /// A JSON value could not be converted.
    Variant(fc_base::variant::VariantError),
    /// A typed id could not be built from a generic one.
    ObjectId(ObjectIdError),
    /// An error from the app API helper (asset lookup).
    Api(ApiError),
    /// `FC_ASSERT( _app.get_options().has_market_history_plugin, "Market history
    /// plugin is not enabled." )`.
    PluginNotEnabled,
    /// The plugin is registered but its indices are missing.
    PluginNotStarted,
    /// `FC_ASSERT( limit <= configured_limit, ... )`.
    ApiLimitExceeded { configured_limit: u32 },
    /// A price operation failed (zero or negative amount, equal asset ids).
    Price(String),
}

impl fmt::Display for MarketHistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MarketHistoryError::Index(error) => write!(f, "{error}"),
            MarketHistoryError::Chain(error) => write!(f, "{error}"),
            MarketHistoryError::Options(error) => write!(f, "{error}"),
            MarketHistoryError::Json(error) => write!(f, "{error}"),
            MarketHistoryError::Variant(error) => write!(f, "{error}"),
            MarketHistoryError::ObjectId(error) => write!(f, "{error}"),
            MarketHistoryError::Api(error) => write!(f, "{error}"),
            MarketHistoryError::PluginNotEnabled => {
                f.write_str("Market history plugin is not enabled")
            }
            MarketHistoryError::PluginNotStarted => {
                f.write_str("Market history plugin is not started")
            }
            MarketHistoryError::ApiLimitExceeded { configured_limit } => {
                write!(f, "limit can not be greater than {configured_limit}")
            }
            MarketHistoryError::Price(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for MarketHistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MarketHistoryError::Index(error) => Some(error),
            MarketHistoryError::Chain(error) => Some(error),
            MarketHistoryError::Options(error) => Some(error),
            MarketHistoryError::Api(error) => Some(error),
            _ => None,
        }
    }
}

impl From<IndexError> for MarketHistoryError {
    fn from(error: IndexError) -> Self {
        MarketHistoryError::Index(error)
    }
}

impl From<ChainError> for MarketHistoryError {
    fn from(error: ChainError) -> Self {
        MarketHistoryError::Chain(error)
    }
}

impl From<OptionsError> for MarketHistoryError {
    fn from(error: OptionsError) -> Self {
        MarketHistoryError::Options(error)
    }
}

impl From<fc_io::json::Error> for MarketHistoryError {
    fn from(error: fc_io::json::Error) -> Self {
        MarketHistoryError::Json(error)
    }
}

impl From<fc_base::variant::VariantError> for MarketHistoryError {
    fn from(error: fc_base::variant::VariantError) -> Self {
        MarketHistoryError::Variant(error)
    }
}

impl From<ObjectIdError> for MarketHistoryError {
    fn from(error: ObjectIdError) -> Self {
        MarketHistoryError::ObjectId(error)
    }
}

impl From<ApiError> for MarketHistoryError {
    fn from(error: ApiError) -> Self {
        MarketHistoryError::Api(error)
    }
}

impl From<fc_base::exception::Exception> for MarketHistoryError {
    fn from(error: fc_base::exception::Exception) -> Self {
        MarketHistoryError::Price(error.what().to_string())
    }
}
