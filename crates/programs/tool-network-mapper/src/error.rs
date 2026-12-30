//! The local error enum that replaces the C++ uncaught `fc::exception`s.
//!
//! The C++ `main` has no `try`/`catch`: a bad port number, a failed resolve or
//! an unparsable chain id terminates the process. The port returns a
//! [`MapperError`] instead, and [`crate::run::run`] turns it into a message on
//! standard error and a non-zero exit code.

use std::fmt;

/// A failure of the mapper.
#[derive(Debug)]
pub enum MapperError {
    /// `argc < 3`: the usage line.
    Usage,
    /// `boost::lexical_cast<uint16_t>` on the port failed.
    BadPort(String),
    /// The chain id is not a valid SHA-256 hex string.
    BadChainId(String),
    /// No seed address resolved to an endpoint.
    NoSeeds,
    /// `fc::resolve` failed.
    Resolve {
        /// The endpoint argument it came from.
        endpoint: String,
        /// The underlying error.
        error: std::io::Error,
    },
    /// A filesystem operation failed.
    Io(std::io::Error),
    /// A probe failed (connect, send, ...).
    Probe(String),
}

impl fmt::Display for MapperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MapperError::Usage => write!(f, "missing arguments"),
            MapperError::BadPort(port) => write!(f, "bad port number: {port}"),
            MapperError::BadChainId(id) => write!(f, "bad chain id: {id}"),
            MapperError::NoSeeds => write!(f, "no seed address resolved to an endpoint"),
            MapperError::Resolve { endpoint, error } => {
                write!(f, "could not resolve {endpoint}: {error}")
            }
            MapperError::Io(error) => write!(f, "{error}"),
            MapperError::Probe(error) => write!(f, "probe failed: {error}"),
        }
    }
}

impl std::error::Error for MapperError {}

impl From<std::io::Error> for MapperError {
    fn from(error: std::io::Error) -> Self {
        MapperError::Io(error)
    }
}
