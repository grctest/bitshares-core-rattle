//! Port of `libraries/net/peer_connection.cpp` and
//! `libraries/net/include/graphene/net/peer_connection.hpp`.
//!
//! A [`PeerConnection`] is one peer: it owns a
//! [`MessageOrientedConnection`], the outgoing message queue, the connection
//! state machine (ours, theirs and the negotiation status), and the bookkeeping
//! the node uses (inventory advertised in both directions, items requested,
//! sync progress, firewall information).
//!
//! The C++ is driven by fc cooperative futures: `_send_queued_messages_done`
//! is an async task, `accept_or_connect_task_done` another, and the class
//! assumes it runs on one fc thread (the `VERIFY_CORRECT_THREAD` assertions).
//! The port keeps the single-threaded `&mut self` model, and drains the send
//! queue synchronously in [`PeerConnection::send_queued_messages_task`] instead
//! of starting a fiber; [`std::sync::atomic`] guards still mirror the C++
//! no-parallel-execution guards in the message connection. A caller that wants
//! concurrency puts a peer behind a `Mutex` on its own thread.
//!
//! The node itself is not part of this crate yet. Its interface is the
//! [`PeerConnectionDelegate`] trait (the C++ `peer_connection_delegate` plus
//! `node_delegate::get_item`), and [`PeerConnection`] stores one boxed
//! delegate. The state-transition helpers (`mark_hello_sent`, ...) and the
//! timeout predicates are the pieces of `node.cpp`'s connection management
//! that belong to a peer; the node's loops are left for the `net-node` crate.
//!
//! `connection_terminated_time` keeps the C++ `close_connection` condition
//! (`!= time_point::min()`), which looks inverted but is what the source does;
//! see [`PeerConnection::close_connection`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use fc_base::time::{seconds, Microseconds, TimePoint, TimePointSec};
use platform_net::ip::{Address, Endpoint};
use platform_net::tcp_socket::TcpServer;

use net_core::config::{
    MAXIMUM_QUEUED_MESSAGES_IN_BYTES, MAX_INVENTORY_SIZE_IN_MINUTES, MAX_TRX_PER_SECOND,
    PEER_DISCONNECT_TIMEOUT,
};
use net_core::core_messages::{ItemHash, ItemId, NodeId};
use net_core::message::Message;

use crate::message_oriented_connection::{
    ConnectionError, MessageOrientedConnection,
};
use crate::stcp_socket::SharedSecret;

pub use net_core::core_messages::{FirewalledState, PeerConnectionDirection};

/// `peer_connection::our_connection_state`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OurConnectionState {
    /// `disconnected`.
    #[default]
    Disconnected,
    /// `just_connected`: if in this state, we have sent a hello message.
    JustConnected,
    /// `connection_accepted`: the remote side sent us a connection_accepted.
    ConnectionAccepted,
    /// `connection_rejected`: the remote side rejected us.
    ConnectionRejected,
}

impl OurConnectionState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::JustConnected => "just_connected",
            Self::ConnectionAccepted => "connection_accepted",
            Self::ConnectionRejected => "connection_rejected",
        }
    }
}

/// `peer_connection::their_connection_state`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TheirConnectionState {
    /// `disconnected`.
    #[default]
    Disconnected,
    /// `just_connected`: we have not yet received a hello message.
    JustConnected,
    /// `connection_accepted`: we have sent them a connection_accepted.
    ConnectionAccepted,
    /// `connection_rejected`: we have sent them a connection_rejected.
    ConnectionRejected,
}

impl TheirConnectionState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::JustConnected => "just_connected",
            Self::ConnectionAccepted => "connection_accepted",
            Self::ConnectionRejected => "connection_rejected",
        }
    }
}

/// `peer_connection::connection_negotiation_status`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnectionNegotiationStatus {
    /// `disconnected`.
    #[default]
    Disconnected,
    /// `connecting`.
    Connecting,
    /// `connected`.
    Connected,
    /// `accepting`.
    Accepting,
    /// `accepted`.
    Accepted,
    /// `hello_sent`.
    HelloSent,
    /// `peer_connection_accepted`.
    PeerConnectionAccepted,
    /// `peer_connection_rejected`.
    PeerConnectionRejected,
    /// `negotiation_complete`.
    NegotiationComplete,
    /// `closing`.
    Closing,
    /// `closed`.
    Closed,
}

impl ConnectionNegotiationStatus {
    pub fn name(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Accepting => "accepting",
            Self::Accepted => "accepted",
            Self::HelloSent => "hello_sent",
            Self::PeerConnectionAccepted => "peer_connection_accepted",
            Self::PeerConnectionRejected => "peer_connection_rejected",
            Self::NegotiationComplete => "negotiation_complete",
            Self::Closing => "closing",
            Self::Closed => "closed",
        }
    }
}

/// `GRAPHENE_MIN_BLOCK_INTERVAL` from `graphene/protocol/config.hpp`: one
/// second. The chain crate has its own `MIN_BLOCK_INTERVAL`; this is only the
/// divisor in the inventory-cap formula.
const MIN_BLOCK_INTERVAL_SECONDS: u32 = 1;

/// `boost::multi_index` row of the timestamped item sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampedItemId {
    pub item: ItemId,
    pub timestamp: TimePointSec,
}

/// The C++ `timestamped_items_set_type`: unique by item, ordered by
/// timestamp (non-unique). The ordered part is a vector sorted by timestamp;
/// a hash set answers the hashed-unique membership check.
#[derive(Clone, Debug, Default)]
pub struct TimestampedItemsSet {
    entries: Vec<TimestampedItemId>,
    members: HashSet<ItemId>,
}

impl TimestampedItemsSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert unless the item is already present (hashed-unique). Equal
    /// timestamps keep insertion order, like the ordered index's upper bound.
    pub fn insert(&mut self, item: ItemId, timestamp: TimePointSec) -> bool {
        if !self.members.insert(item) {
            return false;
        }
        let at = self
            .entries
            .partition_point(|entry| entry.timestamp <= timestamp);
        self.entries.insert(
            at,
            TimestampedItemId {
                item,
                timestamp,
            },
        );
        true
    }

    pub fn contains(&self, item: &ItemId) -> bool {
        self.members.contains(item)
    }

    pub fn erase(&mut self, item: &ItemId) -> bool {
        match self.entries.iter().position(|entry| &entry.item == item) {
            Some(at) => {
                self.entries.remove(at);
                self.members.remove(item);
                true
            }
            None => false,
        }
    }

    /// Erase every entry whose timestamp is before `cutoff`; returns how
    /// many. This is the C++ `erase(begin, lower_bound(cutoff))`.
    pub fn erase_before(&mut self, cutoff: TimePointSec) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.timestamp >= cutoff);
        if self.entries.len() != before {
            self.members = self.entries.iter().map(|entry| entry.item).collect();
        }
        before - self.entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, TimestampedItemId> {
        self.entries.iter()
    }
}

/// A message waiting on a peer's send queue.
#[derive(Clone, Debug)]
pub enum QueuedMessageKind {
    /// `real_queued_message`: a full message, possibly with a field to patch
    /// with the send time.
    Real {
        message: Message,
        message_send_time_field_offset: Option<usize>,
    },
    /// `virtual_queued_message`: only the item id; the node builds the
    /// message when it reaches the front.
    Virtual { item_to_send: ItemId },
}

/// One entry of the C++ `_queued_messages` queue.
#[derive(Clone, Debug)]
pub struct QueuedMessage {
    pub enqueue_time: TimePoint,
    pub transmission_start_time: TimePoint,
    pub transmission_finish_time: TimePoint,
    pub kind: QueuedMessageKind,
}

impl QueuedMessage {
    /// `real_queued_message(message, offset)`.
    pub fn real(message: Message, message_send_time_field_offset: Option<usize>) -> Self {
        Self {
            enqueue_time: TimePoint::now(),
            transmission_start_time: TimePoint::default(),
            transmission_finish_time: TimePoint::default(),
            kind: QueuedMessageKind::Real {
                message,
                message_send_time_field_offset,
            },
        }
    }

    /// `virtual_queued_message(item)`.
    pub fn virtual_item(item_to_send: ItemId) -> Self {
        Self {
            enqueue_time: TimePoint::now(),
            transmission_start_time: TimePoint::default(),
            transmission_finish_time: TimePoint::default(),
            kind: QueuedMessageKind::Virtual { item_to_send },
        }
    }

    /// Roughly the bytes the entry holds while queued.
    pub fn get_size_in_queue(&self) -> usize {
        match &self.kind {
            // std::vector<char>::size()
            QueuedMessageKind::Real { message, .. } => message.data.len(),
            // sizeof(item_id): a uint32_t and a 20-byte hash, padded to 24.
            QueuedMessageKind::Virtual { .. } => 24,
        }
    }

    /// `get_message(node)`: patch the send time, or ask the node for the
    /// item's message.
    pub fn get_message(
        &mut self,
        node: Option<&mut dyn PeerConnectionDelegate>,
    ) -> Result<Message, PeerConnectionError> {
        match &mut self.kind {
            QueuedMessageKind::Real {
                message,
                message_send_time_field_offset,
            } => {
                if let Some(offset) = *message_send_time_field_offset {
                    // fc::raw::pack(fc::time_point::now()): microseconds since
                    // the epoch as a little-endian int64.
                    let packed = TimePoint::now().time_since_epoch().count().to_le_bytes();
                    debug_assert!(
                        offset + packed.len() <= message.data.len(),
                        "the send-time field lies outside the message"
                    );
                    if offset + packed.len() <= message.data.len() {
                        message.data[offset..offset + packed.len()]
                            .copy_from_slice(&packed);
                    }
                }
                Ok(message.clone())
            }
            QueuedMessageKind::Virtual { item_to_send } => match node {
                Some(node) => node.get_message_for_item(item_to_send),
                None => Err(PeerConnectionError::NoDelegate),
            },
        }
    }
}

/// The interface a peer uses to reach its owning node.
pub trait PeerConnectionDelegate {
    /// Hand a message from the peer to the node.
    fn on_message(&mut self, originating_peer: &mut PeerConnection, received_message: &Message);
    /// The peer's connection closed.
    fn on_connection_closed(&mut self, originating_peer: &mut PeerConnection);
    /// Build the message for an item the peer queued.
    fn get_message_for_item(&mut self, item: &ItemId) -> Result<Message, PeerConnectionError>;
}

/// A failed peer operation.
#[derive(Debug)]
pub enum PeerConnectionError {
    /// The message connection failed.
    Connection(ConnectionError),
    /// The send queue is over its byte limit.
    QueueFull {
        /// The queue's size after the push.
        size: usize,
        /// The configured limit.
        max: usize,
    },
    /// The peer is shutting down.
    ShuttingDown,
    /// A virtual queued message had no delegate to build it.
    NoDelegate,
    /// The operation is not valid in this state.
    InvalidState(&'static str),
}

impl std::fmt::Display for PeerConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PeerConnectionError::Connection(error) => write!(f, "{error}"),
            PeerConnectionError::QueueFull { size, max } => {
                write!(f, "send queue exceeded maximum size of {max} bytes (current size {size} bytes)")
            }
            PeerConnectionError::ShuttingDown => {
                write!(f, "attempting to send a message on a connection that is being shut down")
            }
            PeerConnectionError::NoDelegate => write!(f, "peer has no delegate"),
            PeerConnectionError::InvalidState(what) => write!(f, "invalid peer state: {what}"),
        }
    }
}

impl std::error::Error for PeerConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PeerConnectionError::Connection(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConnectionError> for PeerConnectionError {
    fn from(error: ConnectionError) -> Self {
        PeerConnectionError::Connection(error)
    }
}

impl From<std::io::Error> for PeerConnectionError {
    fn from(error: std::io::Error) -> Self {
        PeerConnectionError::Connection(ConnectionError::Io(error))
    }
}

/// `peer_connection`: one connected (or connecting) peer.
pub struct PeerConnection {
    delegate: Option<Box<dyn PeerConnectionDelegate>>,
    remote_endpoint: Option<Endpoint>,
    message_connection: MessageOrientedConnection,

    queued_messages: VecDeque<QueuedMessage>,
    total_queued_messages_size: usize,

    pub connection_initiation_time: TimePoint,
    pub connection_closed_time: TimePoint,
    pub connection_terminated_time: TimePoint,
    pub direction: PeerConnectionDirection,
    pub is_firewalled: FirewalledState,
    pub clock_offset: Microseconds,
    pub round_trip_delay: Microseconds,

    pub our_state: OurConnectionState,
    pub they_have_requested_close: bool,
    pub their_state: TheirConnectionState,
    pub we_have_requested_close: bool,

    pub negotiation_status: ConnectionNegotiationStatus,
    /// Whether the cooperative ECDH handshake has already completed.
    pub coop_handshake_done: bool,
    pub connection_closed_error: Option<ConnectionError>,

    /// `node_public_key` from the hello message; zero before it.
    pub node_public_key: NodeId,
    /// The id we refer to the node with; filled from the hello.
    pub node_id: NodeId,
    pub core_protocol_version: u32,
    pub user_agent: String,
    pub graphene_git_revision_sha: Option<String>,
    pub graphene_git_revision_unix_timestamp: Option<TimePointSec>,
    pub fc_git_revision_sha: Option<String>,
    pub fc_git_revision_unix_timestamp: Option<TimePointSec>,
    pub platform: Option<String>,
    pub bitness: Option<u32>,

    /// Local socket info until a hello message replaces it (except
    /// `remote_inbound_endpoint` for outbound connections).
    pub inbound_address: Address,
    pub inbound_port: u16,
    pub outbound_port: u16,
    /// The inbound endpoint of the remote peer (our best guess).
    pub remote_inbound_endpoint: Option<Endpoint>,
    /// Some nodes may be listening on multiple endpoints.
    pub additional_inbound_endpoints: BTreeSet<Endpoint>,
    /// Potential inbound endpoints of the peer.
    pub potential_inbound_endpoints: BTreeMap<Endpoint, FirewalledState>,

    pub ids_of_items_to_get: VecDeque<ItemHash>,
    pub ids_of_items_being_processed: BTreeSet<ItemHash>,
    pub number_of_unfetched_item_ids: u32,
    pub peer_needs_sync_items_from_us: bool,
    pub we_need_sync_items_from_peer: bool,
    pub item_ids_requested_from_peer: Option<(Vec<ItemHash>, TimePoint)>,
    pub last_sync_item_received_time: TimePoint,
    pub sync_items_requested_from_peer: BTreeSet<ItemHash>,
    pub last_block_delegate_has_seen: ItemHash,
    pub last_block_time_delegate_has_seen: TimePointSec,
    pub inhibit_fetching_sync_blocks: bool,

    pub inventory_peer_advertised_to_us: TimestampedItemsSet,
    pub inventory_advertised_to_peer: TimestampedItemsSet,
    pub items_requested_from_peer: HashMap<ItemId, TimePoint>,

    pub transaction_fetching_inhibited_until: TimePoint,
    pub last_known_fork_block_number: u32,
    pub expecting_address_message: bool,

    currently_handling_message: bool,
    shutting_down: bool,
}

impl std::fmt::Debug for PeerConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerConnection")
            .field("remote_endpoint", &self.remote_endpoint)
            .field("direction", &self.direction)
            .field("our_state", &self.our_state)
            .field("their_state", &self.their_state)
            .field("negotiation_status", &self.negotiation_status)
            .finish_non_exhaustive()
    }
}

impl PeerConnection {
    /// The C++ protected constructor through `make_shared`.
    pub fn new(delegate: Box<dyn PeerConnectionDelegate>) -> Self {
        Self {
            delegate: Some(delegate),
            remote_endpoint: None,
            message_connection: MessageOrientedConnection::new(),
            queued_messages: VecDeque::new(),
            total_queued_messages_size: 0,
            connection_initiation_time: TimePoint::default(),
            connection_closed_time: TimePoint::default(),
            connection_terminated_time: TimePoint::default(),
            direction: PeerConnectionDirection::Unknown,
            is_firewalled: FirewalledState::Unknown,
            clock_offset: Microseconds::default(),
            round_trip_delay: Microseconds::default(),
            our_state: OurConnectionState::Disconnected,
            they_have_requested_close: false,
            their_state: TheirConnectionState::Disconnected,
            we_have_requested_close: false,
            negotiation_status: ConnectionNegotiationStatus::Disconnected,
            coop_handshake_done: false,
            connection_closed_error: None,
            node_public_key: NodeId::default(),
            node_id: NodeId::default(),
            core_protocol_version: 0,
            user_agent: String::new(),
            graphene_git_revision_sha: None,
            graphene_git_revision_unix_timestamp: None,
            fc_git_revision_sha: None,
            fc_git_revision_unix_timestamp: None,
            platform: None,
            bitness: None,
            inbound_address: Address::default(),
            inbound_port: 0,
            outbound_port: 0,
            remote_inbound_endpoint: None,
            additional_inbound_endpoints: BTreeSet::new(),
            potential_inbound_endpoints: BTreeMap::new(),
            ids_of_items_to_get: VecDeque::new(),
            ids_of_items_being_processed: BTreeSet::new(),
            number_of_unfetched_item_ids: 0,
            peer_needs_sync_items_from_us: true,
            we_need_sync_items_from_peer: true,
            item_ids_requested_from_peer: None,
            last_sync_item_received_time: TimePoint::default(),
            sync_items_requested_from_peer: BTreeSet::new(),
            last_block_delegate_has_seen: ItemHash::default(),
            last_block_time_delegate_has_seen: TimePointSec::default(),
            inhibit_fetching_sync_blocks: false,
            inventory_peer_advertised_to_us: TimestampedItemsSet::new(),
            inventory_advertised_to_peer: TimestampedItemsSet::new(),
            items_requested_from_peer: HashMap::new(),
            transaction_fetching_inhibited_until: TimePoint::min(),
            last_known_fork_block_number: 0,
            expecting_address_message: false,
            currently_handling_message: false,
            shutting_down: false,
        }
    }

    /// The C++ `make_shared`; in Rust the constructor is enough.
    pub fn make_shared(delegate: Box<dyn PeerConnectionDelegate>) -> Self {
        Self::new(delegate)
    }

    /// `destroy()`: close and shut the message connection down.
    fn destroy(&mut self) {
        let _ = self.close_connection();
        let _ = self.message_connection.destroy_connection();
    }

    /// `destroy_connection()`.
    pub fn destroy_connection(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::Closing;
        self.destroy();
    }

    /// `get_socket()`.
    pub fn get_socket(&self) -> &crate::stcp_socket::StcpSocket {
        self.message_connection.get_socket()
    }

    /// Mutable access to the socket below the message connection.
    pub fn get_socket_mut(&mut self) -> &mut crate::stcp_socket::StcpSocket {
        self.message_connection.get_socket_mut()
    }

    /// Install the node's rate-limiting hooks on the TCP socket below this
    /// peer (`rate_limiting_group::add_tcp_socket`). Call before connecting or
    /// accepting so handshake traffic is limited too.
    pub fn set_rate_limit_hooks(&mut self, hooks: platform_net::rate_limiting::RateLimitHooks) {
        self.message_connection
            .get_socket_mut()
            .get_socket_mut()
            .set_io_hooks(Some(hooks));
    }

    /// Remove the rate-limiting hooks (`remove_tcp_socket`).
    pub fn clear_rate_limit_hooks(&mut self) {
        self.message_connection
            .get_socket_mut()
            .get_socket_mut()
            .clear_io_hooks();
    }

    /// `get_connection_time()`.
    pub fn get_connection_time(&self) -> TimePoint {
        self.message_connection.get_connection_time()
    }

    /// `get_connection_terminated_time()`.
    pub fn get_connection_terminated_time(&self) -> TimePoint {
        self.connection_terminated_time
    }

    /// `accept_connection()`: accept from a listening server, then run the
    /// transport handshake.
    pub fn accept_connection(&mut self, server: &mut TcpServer) -> Result<(), PeerConnectionError> {
        self.accept_connection_inner(server, None)
    }

    /// Non-blocking companion to [`Self::accept_connection`] for cooperative
    /// P2P event loops; returns `WouldBlock` instead of blocking the driver.
    pub fn accept_connection_try(
        &mut self,
        server: &mut TcpServer,
    ) -> Result<(), PeerConnectionError> {
        self.accept_connection_inner_try(server, None)
    }

    /// `accept_connection` with an explicit shared secret instead of running
    /// the ECDH key exchange.
    pub fn accept_connection_with_shared_secret(
        &mut self,
        server: &mut TcpServer,
        shared_secret: SharedSecret,
    ) -> Result<(), PeerConnectionError> {
        self.accept_connection_inner(server, Some(shared_secret))
    }

    fn accept_connection_inner(
        &mut self,
        server: &mut TcpServer,
        shared_secret: Option<SharedSecret>,
    ) -> Result<(), PeerConnectionError> {
        if self.our_state != OurConnectionState::Disconnected
            || self.their_state != TheirConnectionState::Disconnected
        {
            return Err(PeerConnectionError::InvalidState(
                "accept_connection needs both sides disconnected",
            ));
        }
        self.direction = PeerConnectionDirection::Inbound;
        self.negotiation_status = ConnectionNegotiationStatus::Accepting;
        self.connection_initiation_time = TimePoint::now();
        match shared_secret {
            Some(secret) => self
                .message_connection
                .accept_from_with_shared_secret(server, secret)?,
            None => self.message_connection.accept_from(server)?,
        }
        self.negotiation_status = ConnectionNegotiationStatus::Accepted;
        self.remote_endpoint = Some(self.message_connection.get_tcp_socket().remote_endpoint()?);
        // Firewall-detecting info is useless for inbound connections, but
        // initialize it the best we can.
        let local_endpoint = self.message_connection.get_tcp_socket().local_endpoint()?;
        self.inbound_address = local_endpoint.address();
        self.inbound_port = local_endpoint.port();
        self.outbound_port = self.inbound_port;
        self.their_state = TheirConnectionState::JustConnected;
        self.our_state = OurConnectionState::JustConnected;
        Ok(())
    }

    /// Accept a TCP connection non-blockingly and start the cooperative
    /// ECDH handshake on it.
    pub fn start_coop_handshake_inbound(
        &mut self,
        server: &mut TcpServer,
    ) -> Result<(), PeerConnectionError> {
        self.direction = PeerConnectionDirection::Inbound;
        self.negotiation_status = ConnectionNegotiationStatus::Accepting;
        self.connection_initiation_time = TimePoint::now();
        self.message_connection.accept_from_try(server)?;
        self.message_connection.start_coop_handshake(None)?;
        Ok(())
    }

    /// Start a cooperative (non-blocking) outbound or inbound handshake.
    pub fn start_coop_handshake(
        &mut self,
        remote: Option<Endpoint>,
    ) -> Result<(), PeerConnectionError> {
        self.direction = if remote.is_some() {
            PeerConnectionDirection::Outbound
        } else {
            PeerConnectionDirection::Inbound
        };
        self.negotiation_status = ConnectionNegotiationStatus::Connecting;
        self.connection_initiation_time = TimePoint::now();
        if let Some(endpoint) = remote {
            self.remote_endpoint = Some(endpoint);
        }
        self.message_connection.start_coop_handshake(remote)?;
        Ok(())
    }

    /// Advance the cooperative handshake; `Ok(true)` means the peer connection
    /// is established and ready for hello messages.
    pub fn step_coop_handshake(&mut self) -> Result<bool, PeerConnectionError> {
        if self.coop_handshake_done {
            return Ok(false);
        }
        if !self.message_connection.step_coop_handshake()? {
            return Ok(false);
        }
        self.negotiation_status = if self.direction == PeerConnectionDirection::Inbound {
            ConnectionNegotiationStatus::Accepted
        } else {
            ConnectionNegotiationStatus::Connected
        };
        self.their_state = TheirConnectionState::JustConnected;
        self.our_state = OurConnectionState::JustConnected;
        self.coop_handshake_done = true;
        Ok(true)
    }

    /// `connect_to(remote_endpoint, local_endpoint)`.
    pub fn connect_to(
        &mut self,
        remote_endpoint: Endpoint,
        local_endpoint: Option<Endpoint>,
    ) -> Result<(), PeerConnectionError> {
        self.connect_to_inner(remote_endpoint, local_endpoint, None)
    }

    fn accept_connection_inner_try(
        &mut self,
        server: &mut TcpServer,
        shared_secret: Option<SharedSecret>,
    ) -> Result<(), PeerConnectionError> {
        if self.our_state != OurConnectionState::Disconnected
            || self.their_state != TheirConnectionState::Disconnected
        {
            return Err(PeerConnectionError::InvalidState(
                "accept_connection needs both sides disconnected",
            ));
        }
        self.direction = PeerConnectionDirection::Inbound;
        self.negotiation_status = ConnectionNegotiationStatus::Accepting;
        self.connection_initiation_time = TimePoint::now();
        match shared_secret {
            Some(secret) => self
                .message_connection
                .accept_from_with_shared_secret(server, secret)?,
            None => self.message_connection.accept_from_try(server)?,
        }
        self.negotiation_status = ConnectionNegotiationStatus::Accepted;
        self.remote_endpoint = Some(self.message_connection.get_tcp_socket().remote_endpoint()?);
        // Firewall-detecting info is useless for inbound connections, but
        // initialize it the best we can.
        let local_endpoint = self.message_connection.get_tcp_socket().local_endpoint()?;
        self.inbound_address = local_endpoint.address();
        self.inbound_port = local_endpoint.port();
        self.outbound_port = self.inbound_port;
        self.their_state = TheirConnectionState::JustConnected;
        self.our_state = OurConnectionState::JustConnected;
        Ok(())
    }

    /// `connect_to` with an explicit shared secret instead of running the
    /// ECDH key exchange.
    pub fn connect_to_with_shared_secret(
        &mut self,
        remote_endpoint: Endpoint,
        local_endpoint: Option<Endpoint>,
        shared_secret: SharedSecret,
    ) -> Result<(), PeerConnectionError> {
        self.connect_to_inner(remote_endpoint, local_endpoint, Some(shared_secret))
    }

    fn connect_to_inner(
        &mut self,
        remote_endpoint: Endpoint,
        local_endpoint: Option<Endpoint>,
        shared_secret: Option<SharedSecret>,
    ) -> Result<(), PeerConnectionError> {
        if self.our_state != OurConnectionState::Disconnected
            || self.their_state != TheirConnectionState::Disconnected
        {
            return Err(PeerConnectionError::InvalidState(
                "connect_to needs both sides disconnected",
            ));
        }
        self.direction = PeerConnectionDirection::Outbound;
        self.remote_endpoint = Some(remote_endpoint);
        self.connection_initiation_time = TimePoint::now();
        // The C++ `initiate_connect_to` opens the socket and sets
        // SO_REUSEADDR before bind/connect; do the same for direct callers of
        // `connect_to_with_shared_secret` too.
        {
            let socket = self.message_connection.get_socket_mut().get_socket_mut();
            let _ = socket.open();
            let _ = socket.set_reuse_address(true);
        }
        let mut failed_to_bind = false;
        if let Some(local) = local_endpoint {
            // The caller wants a specific local ip/port. That depends on it
            // being unused and on SO_REUSEADDR/PORT, either of which can fail,
            // so a bind failure only warns (the C++ does the same).
            if let Err(error) = self.message_connection.bind(local) {
                failed_to_bind = true;
                eprintln!(
                    "Failed to bind to desired local endpoint {local}, will connect using an \
                     OS-selected endpoint: {error}"
                );
            }
        }
        self.negotiation_status = ConnectionNegotiationStatus::Connecting;
        let connect_result = match shared_secret {
            Some(secret) => self
                .message_connection
                .connect_to_with_shared_secret(remote_endpoint, secret),
            None => self.message_connection.connect_to(remote_endpoint),
        };
        if let Err(error) = connect_result {
            // If we bound a local endpoint but the connect failed, retry once
            // without it, as the C++ does; a socket cannot be reconnected
            // here, so the retry is only possible when nothing was bound.
            if local_endpoint.is_some() && !failed_to_bind {
                eprintln!(
                    "Failed to connect to remote endpoint {remote_endpoint} from local endpoint, \
                     will connect using an OS-selected endpoint: {error}"
                );
                self.message_connection.get_socket_mut().get_socket_mut().close();
                match shared_secret {
                    Some(secret) => self
                        .message_connection
                        .connect_to_with_shared_secret(remote_endpoint, secret)?,
                    None => self.message_connection.connect_to(remote_endpoint)?,
                }
            } else {
                return Err(error.into());
            }
        }
        self.negotiation_status = ConnectionNegotiationStatus::Connected;
        self.their_state = TheirConnectionState::JustConnected;
        self.our_state = OurConnectionState::JustConnected;
        self.remote_inbound_endpoint = Some(remote_endpoint);
        Ok(())
    }

    /// `on_message(origin, message)`: hand the message to the node delegate.
    pub fn on_message(&mut self, received_message: &Message) {
        self.currently_handling_message = true;
        let mut delegate = self.delegate.take();
        if let Some(delegate) = delegate.as_mut() {
            delegate.on_message(self, received_message);
        }
        self.delegate = delegate;
        self.currently_handling_message = false;
    }

    /// `on_connection_closed(origin)`.
    pub fn on_connection_closed(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::Closed;
        let mut delegate = self.delegate.take();
        if let Some(delegate) = delegate.as_mut() {
            delegate.on_connection_closed(self);
        }
        self.delegate = delegate;
    }

    /// Read one message from the message connection and dispatch it.
    ///
    /// This is the body of the C++ read loop, which ran as a background task
    /// and called `peer_connection::on_message`.
    pub fn read_and_dispatch_message(&mut self) -> Result<(), PeerConnectionError> {
        match self.message_connection.read_message() {
            Ok(message) => {
                self.on_message(&message);
                Ok(())
            }
            Err(error) => {
                self.on_connection_closed();
                Err(error.into())
            }
        }
    }

    /// Non-blocking companion to [`Self::read_and_dispatch_message`] for
    /// cooperative P2P drivers: `WouldBlock` means "no message yet".
    pub fn read_and_dispatch_message_try(&mut self) -> Result<(), PeerConnectionError> {
        match self.message_connection.try_read_message() {
            Ok(Some(message)) => {
                self.on_message(&message);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(ConnectionError::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(error) => {
                self.on_connection_closed();
                Err(error.into())
            }
        }
    }

    /// Run the read loop until the connection closes.
    pub fn read_loop(&mut self) {
        while self.read_and_dispatch_message().is_ok() {}
    }

    /// `send_queued_messages_task()`: drain the queue in order.
    pub fn send_queued_messages_task(&mut self) -> Result<(), PeerConnectionError> {
        while !self.queued_messages.is_empty() {
            let (message_result, size) = {
                let front = self.queued_messages.front_mut().unwrap();
                front.transmission_start_time = TimePoint::now();
                let size = front.get_size_in_queue();
                // The virtual message's item is copied out so that the
                // delegate can be borrowed without holding the queue borrow.
                let virtual_item = match &front.kind {
                    QueuedMessageKind::Real { .. } => None,
                    QueuedMessageKind::Virtual { item_to_send } => Some(*item_to_send),
                };
                (virtual_item, size)
            };
            let message_result = match message_result {
                None => self
                    .queued_messages
                    .front_mut()
                    .unwrap()
                    .get_message(None),
                Some(item) => match self.delegate.as_mut() {
                    Some(delegate) => delegate.get_message_for_item(&item),
                    None => Err(PeerConnectionError::NoDelegate),
                },
            };
            match message_result {
                Ok(message) => {
                    if let Err(error) = self.message_connection.send_message(&message) {
                        let _ = self.close_connection();
                        return Err(error.into());
                    }
                    if let Some(front) = self.queued_messages.front_mut() {
                        front.transmission_finish_time = TimePoint::now();
                    }
                    self.total_queued_messages_size =
                        self.total_queued_messages_size.saturating_sub(size);
                    self.queued_messages.pop_front();
                }
                Err(error) => {
                    let _ = self.close_connection();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// `send_queueable_message(message)`: enqueue, enforce the size cap, and
    /// drain.
    pub fn send_queueable_message(
        &mut self,
        message_to_send: QueuedMessage,
    ) -> Result<(), PeerConnectionError> {
        self.total_queued_messages_size += message_to_send.get_size_in_queue();
        self.queued_messages.push_back(message_to_send);
        if self.total_queued_messages_size > MAXIMUM_QUEUED_MESSAGES_IN_BYTES {
            let size = self.total_queued_messages_size;
            let _ = self.close_connection();
            return Err(PeerConnectionError::QueueFull {
                size,
                max: MAXIMUM_QUEUED_MESSAGES_IN_BYTES,
            });
        }
        if self.shutting_down {
            return Err(PeerConnectionError::ShuttingDown);
        }
        self.send_queued_messages_task()
    }

    /// `send_message(message, offset)`.
    pub fn send_message(
        &mut self,
        message_to_send: Message,
        message_send_time_field_offset: Option<usize>,
    ) -> Result<(), PeerConnectionError> {
        self.send_queueable_message(QueuedMessage::real(
            message_to_send,
            message_send_time_field_offset,
        ))
    }

    /// `send_item(item)`.
    pub fn send_item(&mut self, item_to_send: ItemId) -> Result<(), PeerConnectionError> {
        self.send_queueable_message(QueuedMessage::virtual_item(item_to_send))
    }

    /// `close_connection()`.
    ///
    /// The C++ condition `if (connection_terminated_time != time_point::min())`
    /// is kept as written: the time only updates when it was already set.
    pub fn close_connection(&mut self) -> Result<(), PeerConnectionError> {
        self.negotiation_status = ConnectionNegotiationStatus::Closing;
        if self.connection_terminated_time != TimePoint::min() {
            self.connection_terminated_time = TimePoint::now();
        }
        self.message_connection.close_connection()?;
        Ok(())
    }

    /// `get_total_bytes_sent()`.
    pub fn get_total_bytes_sent(&self) -> u64 {
        self.message_connection.get_total_bytes_sent()
    }

    /// `get_total_bytes_received()`.
    pub fn get_total_bytes_received(&self) -> u64 {
        self.message_connection.get_total_bytes_received()
    }

    /// `get_last_message_sent_time()`.
    pub fn get_last_message_sent_time(&self) -> TimePoint {
        self.message_connection.get_last_message_sent_time()
    }

    /// `get_last_message_received_time()`.
    pub fn get_last_message_received_time(&self) -> TimePoint {
        self.message_connection.get_last_message_received_time()
    }

    /// The TCP peer address of the underlying socket (unlike
    /// `get_remote_endpoint`, which is the verified protocol endpoint).
    pub fn socket_remote_endpoint(&self) -> Option<Endpoint> {
        self.message_connection.get_tcp_socket().remote_endpoint().ok()
    }

    /// `get_remote_endpoint()`.
    pub fn get_remote_endpoint(&self) -> Option<Endpoint> {
        self.remote_endpoint
    }

    /// `get_local_endpoint()`.
    pub fn get_local_endpoint(&self) -> Result<Endpoint, PeerConnectionError> {
        Ok(self.message_connection.get_tcp_socket().local_endpoint()?)
    }

    /// `set_remote_endpoint(endpoint)`.
    pub fn set_remote_endpoint(&mut self, new_remote_endpoint: Option<Endpoint>) {
        self.remote_endpoint = new_remote_endpoint;
    }

    /// `busy()`.
    pub fn busy(&self) -> bool {
        !self.items_requested_from_peer.is_empty()
            || !self.sync_items_requested_from_peer.is_empty()
            || self.item_ids_requested_from_peer.is_some()
    }

    /// `idle()`.
    pub fn idle(&self) -> bool {
        !self.busy()
    }

    /// `is_currently_handling_message()`.
    pub fn is_currently_handling_message(&self) -> bool {
        self.currently_handling_message
    }

    /// `is_transaction_fetching_inhibited()`.
    pub fn is_transaction_fetching_inhibited(&self) -> bool {
        self.transaction_fetching_inhibited_until > TimePoint::now()
    }

    /// `get_shared_secret()`.
    pub fn get_shared_secret(&self) -> SharedSecret {
        self.message_connection.get_shared_secret()
    }

    /// `clear_old_inventory()`: drop inventory entries older than
    /// `MAX_INVENTORY_SIZE_IN_MINUTES`.
    pub fn clear_old_inventory(&mut self) {
        let oldest_inventory_to_keep =
            TimePointSec::from(TimePoint::now()) - MAX_INVENTORY_SIZE_IN_MINUTES * 60;
        self.inventory_advertised_to_peer
            .erase_before(oldest_inventory_to_keep);
        self.inventory_peer_advertised_to_us
            .erase_before(oldest_inventory_to_keep);
    }

    /// `is_inventory_advertised_to_us_list_full_for_transactions()`.
    pub fn is_inventory_advertised_to_us_list_full_for_transactions(&self) -> bool {
        let limit =
            (MAX_INVENTORY_SIZE_IN_MINUTES * MAX_TRX_PER_SECOND * 60) as usize;
        self.inventory_peer_advertised_to_us.len() > limit
    }

    /// `is_inventory_advertised_to_us_list_full()`.
    pub fn is_inventory_advertised_to_us_list_full(&self) -> bool {
        let transactions =
            (MAX_INVENTORY_SIZE_IN_MINUTES * MAX_TRX_PER_SECOND * 60) as usize;
        let blocks =
            ((MAX_INVENTORY_SIZE_IN_MINUTES + 1) * 60 / MIN_BLOCK_INTERVAL_SECONDS) as usize;
        self.inventory_peer_advertised_to_us.len() > transactions + blocks
    }

    /// `get_endpoint_for_connecting()`.
    pub fn get_endpoint_for_connecting(&self) -> Option<Endpoint> {
        self.remote_inbound_endpoint
    }

    // -----------------------------------------------------------------
    // State transitions (from node.cpp's connection management).
    // -----------------------------------------------------------------

    /// We sent a hello message; `node.cpp` sets this before writing it.
    pub fn mark_hello_sent(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::HelloSent;
    }

    /// The peer accepted our connection: we received a
    /// `connection_accepted_message`.
    pub fn mark_peer_connection_accepted(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::PeerConnectionAccepted;
        self.our_state = OurConnectionState::ConnectionAccepted;
    }

    /// The peer rejected our connection.
    pub fn mark_peer_connection_rejected(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::PeerConnectionRejected;
        self.our_state = OurConnectionState::ConnectionRejected;
    }

    /// Both sides agreed; the peer is usable.
    pub fn mark_negotiation_complete(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::NegotiationComplete;
    }

    /// The peer asked us to close (`closing_connection_message`).
    pub fn mark_they_requested_close(&mut self) {
        self.they_have_requested_close = true;
    }

    /// The connection is closed and no further messages will be sent.
    pub fn mark_closed(&mut self) {
        self.negotiation_status = ConnectionNegotiationStatus::Closed;
        self.connection_closed_time = TimePoint::now();
    }

    /// The handshaking timeout: no message in either direction since
    /// `connection_initiation_time` (the `kill_inactive_conns_loop` check).
    pub fn handshaking_timed_out(&self, now: TimePoint, inactivity_timeout_seconds: u32) -> bool {
        let threshold = now - seconds(i64::from(inactivity_timeout_seconds));
        self.connection_initiation_time < threshold
            && self.get_last_message_received_time() < threshold
            && self.get_last_message_sent_time() < threshold
    }

    /// An established connection with no traffic for the active timeout.
    pub fn active_disconnect_timed_out(&self, now: TimePoint, timeout_seconds: u32) -> bool {
        let threshold = now - seconds(i64::from(timeout_seconds));
        self.connection_initiation_time < threshold
            && self.get_last_message_received_time() < threshold
    }

    /// A keepalive is due on an idle established connection.
    pub fn keepalive_due(&self, now: TimePoint, keepalive_timeout_seconds: u32) -> bool {
        let threshold = now - seconds(i64::from(keepalive_timeout_seconds));
        self.connection_initiation_time < threshold
            && self.get_last_message_received_time() < threshold
    }

    /// An outstanding item request has gone unanswered for too long.
    pub fn request_timed_out(&self, now: TimePoint, ignored_request_timeout_seconds: u32) -> bool {
        let threshold = now - seconds(i64::from(ignored_request_timeout_seconds));
        if !self.sync_items_requested_from_peer.is_empty()
            && self.last_sync_item_received_time < threshold
        {
            return true;
        }
        if let Some((_, requested_at)) = &self.item_ids_requested_from_peer {
            if *requested_at < threshold {
                return true;
            }
        }
        self.items_requested_from_peer
            .values()
            .any(|requested_at| *requested_at < threshold)
    }

    /// The peer did not close within [`PEER_DISCONNECT_TIMEOUT`].
    pub fn closing_timed_out(&self, now: TimePoint) -> bool {
        let threshold = now - seconds(i64::from(PEER_DISCONNECT_TIMEOUT));
        self.connection_closed_time < threshold
    }

    /// Closing the connection did not work within 120 seconds, as
    /// `node.cpp` checks on the terminating list.
    pub fn terminate_timed_out(&self, now: TimePoint) -> bool {
        let threshold = now - seconds(120);
        self.connection_terminated_time != TimePoint::min()
            && self.connection_terminated_time < threshold
    }
}

impl Drop for PeerConnection {
    fn drop(&mut self) {
        self.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use net_core::message::Message;

    fn endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    fn secret(seed: u8) -> SharedSecret {
        let mut secret = [0u8; 64];
        for (index, byte) in secret.iter_mut().enumerate() {
            *byte = seed.wrapping_add(index as u8);
        }
        secret
    }

    #[derive(Default)]
    struct DelegateState {
        messages: Vec<Message>,
        closed: bool,
        items: HashMap<ItemId, Message>,
        item_requests: Vec<ItemId>,
    }

    struct TestDelegate {
        state: Rc<RefCell<DelegateState>>,
    }

    impl PeerConnectionDelegate for TestDelegate {
        fn on_message(
            &mut self,
            _originating_peer: &mut PeerConnection,
            received_message: &Message,
        ) {
            self.state.borrow_mut().messages.push(received_message.clone());
        }

        fn on_connection_closed(&mut self, _originating_peer: &mut PeerConnection) {
            self.state.borrow_mut().closed = true;
        }

        fn get_message_for_item(
            &mut self,
            item: &ItemId,
        ) -> Result<Message, PeerConnectionError> {
            let mut state = self.state.borrow_mut();
            state.item_requests.push(*item);
            state
                .items
                .get(item)
                .cloned()
                .ok_or(PeerConnectionError::NoDelegate)
        }
    }

    fn delegate() -> (Rc<RefCell<DelegateState>>, Box<dyn PeerConnectionDelegate>) {
        let state = Rc::new(RefCell::new(DelegateState::default()));
        let delegate = Box::new(TestDelegate {
            state: state.clone(),
        });
        (state, delegate)
    }

    /// Two connected peers over loopback TCP with the same shared secret.
    fn loopback_pair() -> (
        PeerConnection,
        PeerConnection,
        Rc<RefCell<DelegateState>>,
        Rc<RefCell<DelegateState>>,
    ) {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let shared = secret(21);

        let (client_state, client_delegate) = delegate();
        let mut client = PeerConnection::new(client_delegate);
        client
            .connect_to_with_shared_secret(endpoint(port), None, shared)
            .unwrap();

        let (server_state, server_delegate) = delegate();
        let mut accepted = PeerConnection::new(server_delegate);
        accepted
            .accept_connection_with_shared_secret(&mut server, shared)
            .unwrap();
        // A deadlock fails instead of hanging the test run.
        for peer in [&client, &accepted] {
            peer.message_connection
                .get_tcp_socket()
                .set_read_timeout(Some(std::time::Duration::from_secs(30)))
                .unwrap();
        }

        (client, accepted, client_state, server_state)
    }

    #[test]
    fn state_transitions_over_loopback() {
        let (client, accepted, _, _) = loopback_pair();
        assert_eq!(client.direction, PeerConnectionDirection::Outbound);
        assert_eq!(accepted.direction, PeerConnectionDirection::Inbound);
        assert_eq!(client.our_state, OurConnectionState::JustConnected);
        assert_eq!(client.their_state, TheirConnectionState::JustConnected);
        assert_eq!(client.negotiation_status, ConnectionNegotiationStatus::Connected);
        assert_eq!(accepted.negotiation_status, ConnectionNegotiationStatus::Accepted);
        assert_eq!(client.get_shared_secret(), secret(21));
        assert_eq!(client.get_shared_secret(), accepted.get_shared_secret());
        assert!(client.get_remote_endpoint().is_some());
        assert!(client.get_local_endpoint().is_ok());
        assert!(client.idle());
        assert!(!client.busy());
        assert!(!client.is_currently_handling_message());
    }

    #[test]
    fn messages_flow_between_peers() {
        let (mut client, mut accepted, _, server_state) = loopback_pair();
        let message = Message::with_data(1000, vec![1, 2, 3, 4]);
        client.send_message(message.clone(), None).unwrap();
        accepted.read_and_dispatch_message().unwrap();
        assert_eq!(server_state.borrow().messages, vec![message]);

        // And the other direction.
        let reply = Message::with_data(1001, vec![9; 32]);
        accepted.send_message(reply.clone(), None).unwrap();
        client.read_and_dispatch_message().unwrap();
    }

    #[test]
    fn virtual_queued_message_asks_the_node() {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let shared = secret(22);
        let item = ItemId::new(1001, ItemHash::default());
        let built = Message::with_data(1001, vec![7, 7, 7]);

        let client_state = Rc::new(RefCell::new(DelegateState::default()));
        client_state.borrow_mut().items.insert(item, built.clone());
        let mut client = PeerConnection::new(Box::new(TestDelegate {
            state: client_state.clone(),
        }));
        client
            .connect_to_with_shared_secret(endpoint(port), None, shared)
            .unwrap();

        let (server_state, server_delegate) = delegate();
        let mut accepted = PeerConnection::new(server_delegate);
        accepted
            .accept_connection_with_shared_secret(&mut server, shared)
            .unwrap();

        client.send_item(item).unwrap();
        assert_eq!(client_state.borrow().item_requests, vec![item]);
        assert!(client.queued_messages.is_empty(), "the queue drained");
        accepted.read_and_dispatch_message().unwrap();
        assert_eq!(server_state.borrow().messages, vec![built]);
    }

    #[test]
    fn virtual_queued_message_without_a_delegate_item_fails() {
        let (mut client, _accepted, _, _) = loopback_pair();
        let item = ItemId::new(1001, ItemHash::default());
        let error = client.send_item(item).unwrap_err();
        assert!(matches!(error, PeerConnectionError::NoDelegate));
    }

    #[test]
    fn queue_overflow_closes_the_connection() {
        let (mut client, _accepted, _, _) = loopback_pair();
        // One message just over the cap.
        let big = Message::with_data(1000, vec![0u8; MAXIMUM_QUEUED_MESSAGES_IN_BYTES + 1]);
        let error = client.send_message(big, None).unwrap_err();
        assert!(matches!(error, PeerConnectionError::QueueFull { .. }));
        assert_eq!(
            client.negotiation_status,
            ConnectionNegotiationStatus::Closing
        );
    }

    #[test]
    fn send_time_field_is_patched() {
        let mut message = Message::with_data(5012, vec![0u8; 16]);
        // Offset 4 is inside the payload.
        let queued = QueuedMessage::real(message.clone(), Some(4));
        let mut queued = queued;
        let patched = queued.get_message(None).unwrap();
        assert_ne!(&patched.data[4..12], &[0u8; 8]);
        // The header is untouched.
        assert_eq!(patched.header, message.header);
        message.data[4..12].copy_from_slice(&patched.data[4..12]);
        assert_eq!(patched, message);
    }

    #[test]
    fn queued_message_sizes() {
        let item = QueuedMessage::virtual_item(ItemId::new(1, ItemHash::default()));
        assert_eq!(item.get_size_in_queue(), 24);
        let real = QueuedMessage::real(Message::with_data(1, vec![0; 10]), None);
        assert_eq!(real.get_size_in_queue(), 10);
    }

    #[test]
    fn inventory_sets_expire_old_entries() {
        let item = ItemId::new(1, ItemHash::default());
        let other = ItemId::new(2, ItemHash::default());
        let mut set = TimestampedItemsSet::new();
        assert!(set.insert(item, TimePointSec::new(100)));
        assert!(!set.insert(item, TimePointSec::new(200)), "unique by item");
        assert!(set.insert(other, TimePointSec::new(300)));
        assert_eq!(set.len(), 2);
        // Ordered by timestamp.
        let order: Vec<ItemId> = set.iter().map(|entry| entry.item).collect();
        assert_eq!(order, vec![item, other]);
        assert_eq!(set.erase_before(TimePointSec::new(200)), 1);
        assert_eq!(set.len(), 1);
        assert!(set.contains(&other));
        assert!(set.erase(&other));
        assert!(set.is_empty());
    }

    #[test]
    fn inventory_fullness_limits() {
        let (mut client, _, _, _) = loopback_pair();
        assert!(!client.is_inventory_advertised_to_us_list_full_for_transactions());
        assert!(!client.is_inventory_advertised_to_us_list_full());
        let limit = (MAX_INVENTORY_SIZE_IN_MINUTES * MAX_TRX_PER_SECOND * 60) as usize;
        for index in 0..=limit {
            let item = ItemId::new(index as u32, ItemHash::default());
            client
                .inventory_peer_advertised_to_us
                .insert(item, TimePointSec::new(index as u32));
        }
        assert!(client.is_inventory_advertised_to_us_list_full_for_transactions());
        assert!(!client.is_inventory_advertised_to_us_list_full());
        // Expiring everything empties it again.
        client.inventory_peer_advertised_to_us.erase_before(TimePointSec::new(u32::MAX));
        assert!(!client.is_inventory_advertised_to_us_list_full_for_transactions());
    }

    #[test]
    fn busy_tracks_outstanding_requests() {
        let (mut client, _, _, _) = loopback_pair();
        assert!(client.idle());
        let item = ItemId::new(1, ItemHash::default());
        client.items_requested_from_peer.insert(item, TimePoint::now());
        assert!(client.busy());
        assert!(!client.idle());
        client.items_requested_from_peer.clear();
        assert!(client.idle());
        client.sync_items_requested_from_peer.insert(ItemHash::default());
        assert!(client.busy());
        client.sync_items_requested_from_peer.clear();
        client.item_ids_requested_from_peer = Some((vec![], TimePoint::now()));
        assert!(client.busy());
    }

    #[test]
    fn state_helpers_follow_the_node_transitions() {
        let (mut client, _, _, _) = loopback_pair();
        client.mark_hello_sent();
        assert_eq!(client.negotiation_status, ConnectionNegotiationStatus::HelloSent);
        client.mark_peer_connection_accepted();
        assert_eq!(
            client.negotiation_status,
            ConnectionNegotiationStatus::PeerConnectionAccepted
        );
        assert_eq!(client.our_state, OurConnectionState::ConnectionAccepted);
        client.mark_negotiation_complete();
        assert_eq!(
            client.negotiation_status,
            ConnectionNegotiationStatus::NegotiationComplete
        );
        client.mark_they_requested_close();
        assert!(client.they_have_requested_close);
        client.mark_closed();
        assert_eq!(client.negotiation_status, ConnectionNegotiationStatus::Closed);
        assert!(client.connection_closed_time > TimePoint::min());
    }

    #[test]
    fn timeouts() {
        let (mut client, _, _, _) = loopback_pair();
        let now = TimePoint::now();
        // A fresh connection is not timed out.
        assert!(!client.handshaking_timed_out(now, 5));
        assert!(!client.active_disconnect_timed_out(now, 30));
        assert!(!client.keepalive_due(now, 15));
        assert!(!client.request_timed_out(now, 6));

        // An old initiation time (and no traffic) trips the handshake check.
        client.connection_initiation_time = now - seconds(10);
        assert!(client.handshaking_timed_out(now, 5));
        assert!(client.active_disconnect_timed_out(now, 5));

        // Outstanding requests trip the request timeout.
        client
            .items_requested_from_peer
            .insert(ItemId::new(1, ItemHash::default()), now - seconds(10));
        assert!(client.request_timed_out(now, 6));

        // The closing and terminating thresholds.
        client.connection_closed_time = now - seconds(PEER_DISCONNECT_TIMEOUT as i64 + 1);
        assert!(client.closing_timed_out(now));
        client.connection_terminated_time = now - seconds(121);
        assert!(client.terminate_timed_out(now));
        client.connection_terminated_time = TimePoint::min();
        assert!(!client.terminate_timed_out(now));
    }

    #[test]
    fn transaction_fetching_inhibition() {
        let (mut client, _, _, _) = loopback_pair();
        assert!(!client.is_transaction_fetching_inhibited());
        client.transaction_fetching_inhibited_until = TimePoint::now() + seconds(10);
        assert!(client.is_transaction_fetching_inhibited());
    }

    #[test]
    fn double_accept_is_rejected() {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let (_, delegate) = delegate();
        let mut peer = PeerConnection::new(delegate);
        peer.our_state = OurConnectionState::JustConnected;
        let error = peer.accept_connection(&mut server).unwrap_err();
        assert!(matches!(error, PeerConnectionError::InvalidState(_)));
    }

    #[test]
    fn connect_to_to_a_closed_port_is_an_io_error() {
        // Bind a port, then release it so nothing is listening.
        let port = {
            let mut server = TcpServer::new();
            server.listen_endpoint(endpoint(0)).unwrap();
            server.get_port().unwrap()
        };
        let (_, delegate) = delegate();
        let mut peer = PeerConnection::new(delegate);
        let error = peer.connect_to(endpoint(port), None).unwrap_err();
        assert!(matches!(
            error,
            PeerConnectionError::Connection(ConnectionError::Stcp(
                crate::stcp_socket::StcpError::Io(_)
            )) | PeerConnectionError::Connection(ConnectionError::Io(_))
        ));
    }
}
