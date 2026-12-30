//! The errors of the api-helper-indexes crate.
//!
//! Port of the `fc::exception`s that the C++ plugin throws. The C++ code wraps
//! every body in `try { .. } FC_CAPTURE_AND_RETHROW`, so the only messages are
//! the ones of the underlying `fc::assert_exception` / `std::out_of_range`.
//! Here they are variants of one enum, plus a conversion to and from
//! [`IndexError`] so the secondary-index callbacks can report them.

use std::fmt;

use db_core::index::IndexError;

/// A failure of the helper indices or of their plugin.
#[derive(Debug)]
pub enum ApiHelperIndexesError {
    /// `_next_ids.at(std::make_pair(space_id, type_id))`: no object index with
    /// this space and type was registered when the map was filled.
    ObjectTypeNotFound { space_id: u8, type_id: u8 },
    /// A `share_type` sum or difference left the `int64_t` range. The C++
    /// `fc::safe<int64_t>` throws `fc::overflow_exception` there.
    CollateralOverflow { current: i64, amount: i64 },
    /// The plugin's secondary indices are not registered: the plugin has not
    /// started.
    PluginNotStarted,
    /// An error from the object database or an index.
    Index(IndexError),
}

impl fmt::Display for ApiHelperIndexesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiHelperIndexesError::ObjectTypeNotFound { space_id, type_id } => write!(
                f,
                "no object index for {space_id}.{type_id} in next_object_ids_index"
            ),
            ApiHelperIndexesError::CollateralOverflow { current, amount } => write!(
                f,
                "collateral overflow: {current} + {amount} does not fit a share type"
            ),
            ApiHelperIndexesError::PluginNotStarted => {
                f.write_str("api_helper_indexes plugin is not enabled on this server.")
            }
            ApiHelperIndexesError::Index(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ApiHelperIndexesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ApiHelperIndexesError::Index(error) => Some(error),
            _ => None,
        }
    }
}

impl From<IndexError> for ApiHelperIndexesError {
    fn from(error: IndexError) -> Self {
        ApiHelperIndexesError::Index(error)
    }
}

impl From<ApiHelperIndexesError> for IndexError {
    fn from(error: ApiHelperIndexesError) -> Self {
        IndexError::Callback(error.to_string())
    }
}
