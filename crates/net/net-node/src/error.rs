//! Local error types replacing the fc exceptions the C++ node throws.
//!
//! The C++ uses `FC_THROW_EXCEPTION` with a mix of fc and graphene-net
//! exception classes, and `catch` clauses that discriminate by class. In Rust
//! each case that callers treat differently is its own enum variant, so the
//! control flow of the C++ survives: for example a block that is older than
//! the undo history inhibits fetching from a peer, while an unlinkable block
//! restarts sync.
//!
//! | C++ exception | Here |
//! |---|---|
//! | `fc::key_not_found_exception` | [`NodeError::KeyNotFound`] / [`DelegateError::KeyNotFound`] |
//! | `graphene::net::already_connected_to_requested_peer` | [`NodeError::AlreadyConnectedToRequestedPeer`] |
//! | `graphene::net::peer_is_on_an_unreachable_fork` | [`DelegateError::PeerIsOnUnreachableFork`] |
//! | `graphene::chain::block_older_than_undo_history` | [`DelegateError::BlockOlderThanUndoHistory`] |
//! | `graphene::chain::unlinkable_block_exception` | [`DelegateError::UnlinkableBlock`] |
//! | `graphene::chain::block_timestamp_in_future_exception` | [`DelegateError::BlockTimestampInFuture`] |
//! | `fc::canceled_exception` | [`NodeError::ShuttingDown`] |
//! | `fc::exception` (rejected by the delegate) | [`DelegateError::Rejected`] |
//! | anything else | [`NodeError::Other`] / [`DelegateError::Other`] |

use std::fmt;

use fc_base::exception::{Exception, ExceptionKind};
use fc_io::json;
use net_core::message::MessageError;
use net_peer::peer_connection::PeerConnectionError;
use net_peer::peer_database::PeerDatabaseError;
use platform_net::ip::Endpoint;

/// The categories of delegate failure the node reacts to differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DelegateErrorKind {
    /// The requested item is unknown (`fc::key_not_found_exception`).
    KeyNotFound,
    /// The block does not connect to anything we know.
    UnlinkableBlock,
    /// The block is on a fork older than our undo history.
    BlockOlderThanUndoHistory,
    /// The block's timestamp is in the future.
    BlockTimestampInFuture,
    /// The peer is on a fork we cannot switch them away from.
    PeerIsOnUnreachableFork,
    /// The delegate rejected the item for a chain rule.
    Rejected,
    /// The call was canceled (the C++ `fc::canceled_exception`, which every
    /// handler rethrows instead of treating as a peer error).
    Canceled,
    /// Anything else.
    Other,
}

/// An error reported by a [`NodeDelegate`](crate::delegate::NodeDelegate).
///
/// The C++ delegates throw `fc::exception` subclasses. Keeping the kind
/// separate from the text lets the node branch exactly where the C++ catches
/// a specific class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegateError {
    /// What kind of failure this is.
    pub kind: DelegateErrorKind,
    /// The message, the C++ exception's `what()`.
    pub message: String,
    /// The C++ exception code, when the delegate has one. The node only uses
    /// it for logging, mirroring the C++ `switch( e.code() )`.
    pub code: Option<i64>,
}

impl DelegateError {
    /// An error of a kind, with a message.
    pub fn new(kind: DelegateErrorKind, message: impl Into<String>) -> Self {
        DelegateError {
            kind,
            message: message.into(),
            code: None,
        }
    }

    /// Attach the C++ exception code.
    pub fn with_code(mut self, code: i64) -> Self {
        self.code = Some(code);
        self
    }

    /// The item was not found.
    pub fn key_not_found(message: impl Into<String>) -> Self {
        Self::new(DelegateErrorKind::KeyNotFound, message)
    }

    /// A generic rejection.
    pub fn rejected(message: impl Into<String>) -> Self {
        Self::new(DelegateErrorKind::Rejected, message)
    }
}

impl fmt::Display for DelegateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for DelegateError {}

impl DelegateError {
    /// The C++ exception form, for messages that carry one.
    pub fn to_exception(&self) -> Exception {
        let kind = match self.kind {
            DelegateErrorKind::UnlinkableBlock
            | DelegateErrorKind::BlockOlderThanUndoHistory
            | DelegateErrorKind::BlockTimestampInFuture => ExceptionKind::Assert,
            DelegateErrorKind::Canceled => ExceptionKind::Canceled,
            _ => ExceptionKind::Exception,
        };
        Exception::with_message(kind, self.to_string())
    }
}

/// A failed node operation.
#[derive(Debug)]
pub enum NodeError {
    /// A requested message or item is not in a cache or database.
    KeyNotFound(String),
    /// `connect_to_endpoint` was called for an endpoint we are connected to.
    AlreadyConnectedToRequestedPeer(Endpoint),
    /// A peer is on a fork that we cannot serve.
    PeerIsOnUnreachableFork,
    /// The node is shutting down (the C++ `fc::canceled_exception`).
    ShuttingDown,
    /// A JSON configuration file failed to parse.
    Json(json::Error),
    /// The peer database failed.
    PeerDatabase(PeerDatabaseError),
    /// A peer connection failed.
    PeerConnection(PeerConnectionError),
    /// A message envelope failed to build or parse.
    Message(MessageError),
    /// A socket or file operation failed.
    Io(std::io::Error),
    /// The node delegate failed.
    Delegate(DelegateError),
    /// The node has no delegate configured.
    NoDelegate,
    /// The listen endpoint could not be bound.
    UnableToListen(Endpoint),
    /// The user asked for something invalid (the C++ `FC_ASSERT` on input).
    InvalidArgument(String),
    /// A protocol-level failure with the peer (the C++ `fc::exception`
    /// passed to `disconnect_from_peer`).
    Protocol(String),
    /// Anything else, with the C++ context.
    Other(String),
}

impl NodeError {
    /// A `KeyNotFound` with a message.
    pub fn key_not_found(message: impl Into<String>) -> Self {
        NodeError::KeyNotFound(message.into())
    }

    /// Whether this is a cancellation, which the C++ rethrew instead of
    /// logging.
    pub fn is_cancellation(&self) -> bool {
        matches!(self, NodeError::ShuttingDown)
            || matches!(self, NodeError::Delegate(error) if error.kind == DelegateErrorKind::Canceled)
    }

    /// Whether this is a "item not found" failure, which the C++ caught at
    /// specific call sites.
    pub fn is_key_not_found(&self) -> bool {
        matches!(self, NodeError::KeyNotFound(_))
            || matches!(self, NodeError::Delegate(error) if error.kind == DelegateErrorKind::KeyNotFound)
    }

    /// The C++ exception form, for `closing_connection_message` and the
    /// delegate's `error_encountered`.
    pub fn to_exception(&self) -> Exception {
        let kind = match self {
            NodeError::InvalidArgument(_) | NodeError::Protocol(_) => ExceptionKind::Assert,
            _ => ExceptionKind::Exception,
        };
        Exception::with_message(kind, self.to_string())
    }
}

impl fmt::Display for NodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeError::KeyNotFound(text) => write!(f, "key not found: {text}"),
            NodeError::AlreadyConnectedToRequestedPeer(endpoint) => {
                write!(f, "already connected to requested endpoint {endpoint}")
            }
            NodeError::PeerIsOnUnreachableFork => {
                write!(f, "peer is on a fork I'm unable to switch to")
            }
            NodeError::ShuttingDown => write!(f, "node is shutting down"),
            NodeError::Json(error) => write!(f, "{error}"),
            NodeError::PeerDatabase(error) => write!(f, "{error}"),
            NodeError::PeerConnection(error) => write!(f, "{error}"),
            NodeError::Message(error) => write!(f, "{error}"),
            NodeError::Io(error) => write!(f, "{error}"),
            NodeError::Delegate(error) => write!(f, "{error}"),
            NodeError::NoDelegate => write!(f, "node has no delegate"),
            NodeError::UnableToListen(endpoint) => {
                write!(f, "unable to listen on endpoint {endpoint}")
            }
            NodeError::InvalidArgument(text) => write!(f, "{text}"),
            NodeError::Protocol(text) => write!(f, "{text}"),
            NodeError::Other(text) => write!(f, "{text}"),
        }
    }
}

impl std::error::Error for NodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NodeError::Json(error) => Some(error),
            NodeError::PeerDatabase(error) => Some(error),
            NodeError::PeerConnection(error) => Some(error),
            NodeError::Message(error) => Some(error),
            NodeError::Io(error) => Some(error),
            NodeError::Delegate(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for NodeError {
    fn from(error: std::io::Error) -> Self {
        NodeError::Io(error)
    }
}

impl From<json::Error> for NodeError {
    fn from(error: json::Error) -> Self {
        NodeError::Json(error)
    }
}

impl From<PeerDatabaseError> for NodeError {
    fn from(error: PeerDatabaseError) -> Self {
        NodeError::PeerDatabase(error)
    }
}

impl From<PeerConnectionError> for NodeError {
    fn from(error: PeerConnectionError) -> Self {
        NodeError::PeerConnection(error)
    }
}

impl From<MessageError> for NodeError {
    fn from(error: MessageError) -> Self {
        NodeError::Message(error)
    }
}

impl From<DelegateError> for NodeError {
    fn from(error: DelegateError) -> Self {
        NodeError::Delegate(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_not_found_is_distinguished() {
        let local = NodeError::key_not_found("message");
        assert!(local.is_key_not_found());
        assert!(!local.is_cancellation());
        let delegate = NodeError::Delegate(DelegateError::key_not_found("block"));
        assert!(delegate.is_key_not_found());
        let rejected = NodeError::Delegate(DelegateError::rejected("bad block"));
        assert!(!rejected.is_key_not_found());
        assert!(matches!(NodeError::ShuttingDown.is_cancellation(), true));
        let canceled = NodeError::Delegate(DelegateError::new(DelegateErrorKind::Canceled, "stop"));
        assert!(canceled.is_cancellation());
    }

    #[test]
    fn delegate_kinds_survive_the_conversion() {
        for kind in [
            DelegateErrorKind::KeyNotFound,
            DelegateErrorKind::UnlinkableBlock,
            DelegateErrorKind::BlockOlderThanUndoHistory,
            DelegateErrorKind::BlockTimestampInFuture,
            DelegateErrorKind::PeerIsOnUnreachableFork,
            DelegateErrorKind::Rejected,
            DelegateErrorKind::Other,
        ] {
            let error = DelegateError::new(kind, "text").with_code(7);
            assert_eq!(error.kind, kind);
            assert_eq!(error.code, Some(7));
            let node = NodeError::from(error);
            match node {
                NodeError::Delegate(inner) => assert_eq!(inner.kind, kind),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn errors_convert_to_fc_exceptions() {
        let invalid = NodeError::InvalidArgument("bad".to_string());
        assert_eq!(invalid.to_exception().kind(), ExceptionKind::Assert);
        let other = NodeError::Other("oops".to_string());
        assert_eq!(other.to_exception().kind(), ExceptionKind::Exception);
        assert!(other.to_exception().what().contains("oops"));
    }
}
