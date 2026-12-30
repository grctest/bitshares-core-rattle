//! The errors of the grouped-orders crate.
//!
//! Port of the `fc::exception`s of `grouped_orders_plugin.cpp` and of
//! `orders_api` in `libraries/app/api.cpp`. The C++ wraps the bodies in
//! `try { .. } FC_CAPTURE_AND_RETHROW`, so the messages are those of the
//! underlying JSON/variant/assert failures.

use std::fmt;

use db_core::index::IndexError;

/// A failure of the grouped-orders plugin or API.
#[derive(Debug)]
pub enum GroupedOrdersError {
    /// The `tracked-groups` option is not a JSON array of numbers.
    Json(fc_io::json::Error),
    /// A JSON value could not be converted to a set of groups.
    Variant(fc_base::variant::VariantError),
    /// An error from the object database.
    Index(IndexError),
    /// `FC_ASSERT( plugin )`: the grouped_orders plugin is not enabled.
    PluginNotEnabled,
    /// The plugin is registered but has not started: its secondary index is
    /// missing.
    PluginNotStarted,
    /// `FC_ASSERT( limit <= configured_limit, ... )`.
    ApiLimitExceeded { configured_limit: u32 },
    /// An error from the app API helpers (asset lookup).
    Api(app_core::database_api::ApiError),
    /// The method name is not in the API.
    MethodNotFound(String),
}

impl fmt::Display for GroupedOrdersError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroupedOrdersError::Json(error) => write!(f, "{error}"),
            GroupedOrdersError::Variant(error) => write!(f, "{error}"),
            GroupedOrdersError::Index(error) => write!(f, "{error}"),
            GroupedOrdersError::PluginNotEnabled => {
                f.write_str("grouped_orders plugin is not enabled")
            }
            GroupedOrdersError::PluginNotStarted => {
                f.write_str("grouped_orders plugin is not started")
            }
            GroupedOrdersError::ApiLimitExceeded { configured_limit } => write!(
                f,
                "limit can not be greater than {configured_limit}"
            ),
            GroupedOrdersError::Api(error) => write!(f, "{error}"),
            GroupedOrdersError::MethodNotFound(name) => write!(f, "unknown method {name}"),
        }
    }
}

impl std::error::Error for GroupedOrdersError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GroupedOrdersError::Index(error) => Some(error),
            GroupedOrdersError::Api(error) => Some(error),
            _ => None,
        }
    }
}

impl From<fc_io::json::Error> for GroupedOrdersError {
    fn from(error: fc_io::json::Error) -> Self {
        GroupedOrdersError::Json(error)
    }
}

impl From<fc_base::variant::VariantError> for GroupedOrdersError {
    fn from(error: fc_base::variant::VariantError) -> Self {
        GroupedOrdersError::Variant(error)
    }
}

impl From<IndexError> for GroupedOrdersError {
    fn from(error: IndexError) -> Self {
        GroupedOrdersError::Index(error)
    }
}

impl From<app_core::database_api::ApiError> for GroupedOrdersError {
    fn from(error: app_core::database_api::ApiError) -> Self {
        GroupedOrdersError::Api(error)
    }
}
