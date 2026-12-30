//! `peer_probe`: the connection state machine and the message handlers.
//!
//! The C++ `peer_probe` is a `peer_connection_delegate` that owns one
//! `peer_connection` and completes an `fc::promise` when the connection
//! closes. Its handlers are:
//!
//! | C++ | here |
//! |---|---|
//! | `start` | [`PeerProbe::start`] |
//! | `on_message` | [`ProbeState::on_message`] |
//! | `on_hello_message` | [`ProbeState::on_hello_message`] |
//! | `on_connection_accepted_message` | [`ProbeState::on_connection_accepted_message`] |
//! | `on_connection_rejected_message` | [`ProbeState::on_connection_rejected_message`] |
//! | `on_address_request_message` | [`ProbeState::on_address_request_message`] |
//! | `on_address_message` | [`ProbeState::on_address_message`] |
//! | `on_closing_connection_message` | [`ProbeState::on_closing_connection_message`] |
//! | `on_connection_closed` | [`ProbeState::on_connection_closed`] |
//! | `get_message_for_item` | [`ProbeState::get_message_for_item`] |
//!
//! The state is split from the socket so it can be tested: the handlers take
//! a [`ProbePeer`], and the tests pass a fake that records sent messages.
//! [`PeerProbe`] is the real pair (`PeerConnection` plus shared state).
//!
//! ## The promise
//!
//! `_probe_complete_promise` is polled by the driver: [`ProbeStatus`] is
//! `Running`, `Complete` (the promise got a value) or `Failed` (it got an
//! exception). A `peer_probe` whose connection was rejected keeps running:
//! the C++ only drops it from the running list when the connection closes.
//!
//! ## The timeout
//!
//! The C++ schedules a handler after 180 seconds that logs, closes the
//! connection and sets `_we_closed_connection`. [`PeerProbe::poll`] checks the
//! same deadline with [`std::time::Instant`] before reading; the state
//! handlers themselves take no clock, so tests stay deterministic.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fc_base::variant_object::VariantObject;
use net_core::config::NET_PROTOCOL_VERSION;
use net_core::core_messages::{
    AddressInfo, AddressMessage, AddressRequestMessage, ClosingConnectionMessage,
    ConnectionAcceptedMessage, ConnectionRejectedMessage, CoreMessageType, HelloMessage,
    ItemId, ItemNotAvailableMessage, NodeId,
};
use net_core::message::Message;
use net_peer::peer_connection::{PeerConnection, PeerConnectionDelegate, PeerConnectionError};
use platform_crypto::ecc::PrivateKey;
use platform_crypto::sha256::Sha256;
use platform_net::ip::{Address, Endpoint};
use protocol::types::hash_types::ChainIdType;

/// How long the C++ timeout handler waits, in seconds.
pub const PROBE_TIMEOUT_SECONDS: u64 = 180;

/// The connection operations the handlers need.
pub trait ProbePeer {
    /// `originating_peer->send_message(message)`.
    fn send_message(&mut self, message: Message) -> Result<(), String>;
    /// `connection->close_connection()`.
    fn close_connection(&mut self) -> Result<(), String>;
    /// `originating_peer->get_remote_endpoint()`.
    fn remote_endpoint(&self) -> Option<Endpoint>;
}

/// The result the driver sees for a probe.
#[derive(Clone, Debug, PartialEq)]
pub enum ProbeStatus {
    /// The promise is still pending.
    Running,
    /// The promise got a value: the connection closed.
    Complete,
    /// The promise got an exception.
    Failed(String),
}

/// The state of one `peer_probe` (everything except the socket).
#[derive(Clone, Debug)]
pub struct ProbeState {
    /// `_connection_was_rejected`.
    pub connection_was_rejected: bool,
    /// `_peer_closed_connection`.
    pub peer_closed_connection: bool,
    /// `_we_closed_connection`.
    pub we_closed_connection: bool,
    /// `_done`.
    pub done: bool,
    /// `_remote`.
    pub remote: Endpoint,
    /// `_node_id`.
    pub node_id: NodeId,
    /// `_peers`.
    pub peers: Vec<AddressInfo>,
    /// The exception stored in the promise, if any.
    pub error: Option<String>,
}

impl ProbeState {
    /// A fresh probe for a remote endpoint.
    pub fn new(remote: Endpoint) -> Self {
        ProbeState {
            connection_was_rejected: false,
            peer_closed_connection: false,
            we_closed_connection: false,
            done: false,
            remote,
            node_id: NodeId::default(),
            peers: Vec::new(),
            error: None,
        }
    }

    /// The promise state.
    pub fn status(&self) -> ProbeStatus {
        if let Some(error) = &self.error {
            ProbeStatus::Failed(error.clone())
        } else if self.done {
            ProbeStatus::Complete
        } else {
            ProbeStatus::Running
        }
    }

    /// `on_message(originating_peer, received_message)`: dispatch on the core
    /// message type.
    pub fn on_message(&mut self, peer: &mut dyn ProbePeer, received_message: &Message) {
        let message_type = match CoreMessageType::from_value(received_message.msg_type()) {
            Some(message_type) => message_type,
            None => return,
        };
        let result = match message_type {
            CoreMessageType::HelloMessage => received_message
                .as_message::<HelloMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_hello_message(peer, &message)),
            CoreMessageType::ConnectionAcceptedMessage => received_message
                .as_message::<ConnectionAcceptedMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_connection_accepted_message(peer, &message)),
            CoreMessageType::ConnectionRejectedMessage => received_message
                .as_message::<ConnectionRejectedMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_connection_rejected_message(peer, &message)),
            CoreMessageType::AddressRequestMessage => received_message
                .as_message::<AddressRequestMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_address_request_message(peer, &message)),
            CoreMessageType::AddressMessage => received_message
                .as_message::<AddressMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_address_message(peer, &message)),
            CoreMessageType::ClosingConnectionMessage => received_message
                .as_message::<ClosingConnectionMessage>()
                .map_err(|error| error.to_string())
                .map(|message| self.on_closing_connection_message(peer, &message)),
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.error = Some(error);
        }
    }

    /// `on_hello_message`: the peer's node id, then reject the connection.
    pub fn on_hello_message(&mut self, peer: &mut dyn ProbePeer, hello: &HelloMessage) {
        self.node_id = hello.node_public_key;
        if hello.user_data.contains("node_id") {
            if let Some(value) = hello.user_data.get("node_id") {
                if let Ok(text) = value.as_string() {
                    match NodeId::from_hex(&text) {
                        Ok(node_id) => self.node_id = node_id,
                        Err(_) => {
                            // The C++ only dlog-s this and keeps the
                            // public key.
                        }
                    }
                }
            }
        }
        let _ = peer.send_message(connection_rejected_message());
    }

    /// `on_connection_accepted_message`: ask for addresses.
    pub fn on_connection_accepted_message(
        &mut self,
        peer: &mut dyn ProbePeer,
        _message: &ConnectionAcceptedMessage,
    ) {
        self.connection_was_rejected = false;
        let _ = peer.send_message(address_request_message());
    }

    /// `on_connection_rejected_message`: warn and still ask for addresses.
    ///
    /// We will be rejected and disconnected if our chain id differs from the
    /// peer's; if we are not disconnected, an address request is fine.
    pub fn on_connection_rejected_message(
        &mut self,
        peer: &mut dyn ProbePeer,
        message: &ConnectionRejectedMessage,
    ) {
        self.connection_was_rejected = true;
        let reason = message.reason_code.value;
        let _ = reason;
        let _ = peer.send_message(address_request_message());
    }

    /// `on_address_request_message`: answer with our (empty) address list.
    pub fn on_address_request_message(
        &mut self,
        peer: &mut dyn ProbePeer,
        _message: &AddressRequestMessage,
    ) {
        let _ = peer.send_message(address_message());
    }

    /// `on_address_message`: take the peers and start closing.
    pub fn on_address_message(&mut self, peer: &mut dyn ProbePeer, message: &AddressMessage) {
        self.peers = message.addresses.clone();
        let _ = peer.send_message(Message::from_payload(&ClosingConnectionMessage::new(
            "Thanks for the info".to_string(),
            false,
            None,
        ))
        .unwrap_or_else(|_| Message::with_data(0, Vec::new())));
        self.we_closed_connection = true;
    }

    /// `on_closing_connection_message`: close or remember the peer's close.
    pub fn on_closing_connection_message(
        &mut self,
        peer: &mut dyn ProbePeer,
        _message: &ClosingConnectionMessage,
    ) {
        if self.we_closed_connection {
            let _ = peer.close_connection();
        } else {
            self.peer_closed_connection = true;
        }
    }

    /// `on_connection_closed`: the promise gets a value and the timeout is
    /// cancelled.
    pub fn on_connection_closed(&mut self) {
        self.done = true;
    }

    /// `get_message_for_item`: this probe has no inventory.
    pub fn get_message_for_item(&self, item: &ItemId) -> Message {
        Message::from_payload(&ItemNotAvailableMessage::new(*item))
            .unwrap_or_else(|_| Message::with_data(0, Vec::new()))
    }
}

fn connection_rejected_message() -> Message {
    Message::from_payload(&ConnectionRejectedMessage::default())
        .unwrap_or_else(|_| Message::with_data(0, Vec::new()))
}

fn address_request_message() -> Message {
    Message::from_payload(&AddressRequestMessage)
        .unwrap_or_else(|_| Message::with_data(0, Vec::new()))
}

fn address_message() -> Message {
    Message::from_payload(&AddressMessage::default())
        .unwrap_or_else(|_| Message::with_data(0, Vec::new()))
}

/// The driver-facing interface of a probe.
pub trait Probe {
    /// Begin connecting and send the hello message.
    fn start(&mut self) -> Result<(), String>;
    /// Advance the probe once and report its state.
    fn poll(&mut self) -> ProbeStatus;
    /// The endpoint being probed.
    fn remote(&self) -> Endpoint;
    /// The peer's node id, once learned.
    fn node_id(&self) -> NodeId;
    /// The addresses the peer advertised.
    fn peers(&self) -> Vec<AddressInfo>;
    /// Close the connection.
    fn close(&mut self);
}

/// The bridge from [`ProbeState`] to a real [`PeerConnection`].
struct ConnectionPeer<'a> {
    connection: &'a mut PeerConnection,
}

impl ProbePeer for ConnectionPeer<'_> {
    fn send_message(&mut self, message: Message) -> Result<(), String> {
        self.connection
            .send_message(message, None)
            .map_err(|error| error.to_string())
    }

    fn close_connection(&mut self) -> Result<(), String> {
        self.connection
            .close_connection()
            .map_err(|error| error.to_string())
    }

    fn remote_endpoint(&self) -> Option<Endpoint> {
        self.connection.get_remote_endpoint()
    }
}

/// The delegate that `PeerConnection` calls back into.
struct ProbeDelegate {
    state: Rc<RefCell<ProbeState>>,
}

impl PeerConnectionDelegate for ProbeDelegate {
    fn on_message(&mut self, originating_peer: &mut PeerConnection, received_message: &Message) {
        let mut peer = ConnectionPeer {
            connection: originating_peer,
        };
        self.state.borrow_mut().on_message(&mut peer, received_message);
    }

    fn on_connection_closed(&mut self, _originating_peer: &mut PeerConnection) {
        self.state.borrow_mut().on_connection_closed();
    }

    fn get_message_for_item(
        &mut self,
        item: &ItemId,
    ) -> Result<Message, PeerConnectionError> {
        Ok(self.state.borrow().get_message_for_item(item))
    }
}

/// The real `peer_probe`: a `PeerConnection` and its shared state.
pub struct PeerProbe {
    state: Rc<RefCell<ProbeState>>,
    connection: PeerConnection,
    my_node_id: NodeId,
    my_node_key: PrivateKey,
    chain_id: ChainIdType,
    started: Option<Instant>,
}

impl PeerProbe {
    /// A probe for `remote`, with the identity the hello message signs with.
    pub fn new(
        remote: Endpoint,
        my_node_id: NodeId,
        my_node_key: PrivateKey,
        chain_id: ChainIdType,
    ) -> Self {
        let state = Rc::new(RefCell::new(ProbeState::new(remote)));
        let delegate = ProbeDelegate {
            state: state.clone(),
        };
        let connection = PeerConnection::make_shared(Box::new(delegate));
        PeerProbe {
            state,
            connection,
            my_node_id,
            my_node_key,
            chain_id,
            started: None,
        }
    }

    /// The shared state, for tests and inspection.
    pub fn state(&self) -> Rc<RefCell<ProbeState>> {
        self.state.clone()
    }

    /// The C++ `start`: connect (running the real ECDH key exchange in
    /// `net-peer`), sign the shared secret, send hello.
    ///
    /// [`PeerProbe::start_with_shared_secret`] remains for callers that
    /// provision the shared secret out of band.
    pub fn start(&mut self) -> Result<(), String> {
        let remote = self.state.borrow().remote;
        self.started = Some(Instant::now());
        self.connection
            .connect_to(remote, None)
            .map_err(|error| error.to_string())?;
        self.send_hello()
    }

    /// `start` for a caller that already did the key exchange.
    pub fn start_with_shared_secret(
        &mut self,
        shared_secret: [u8; 64],
    ) -> Result<(), String> {
        let remote = self.state.borrow().remote;
        self.started = Some(Instant::now());
        self.connection
            .connect_to_with_shared_secret(remote, None, shared_secret)
            .map_err(|error| error.to_string())?;
        self.send_hello()
    }

    fn send_hello(&mut self) -> Result<(), String> {
        let shared_secret = self.connection.get_shared_secret();
        let digest = Sha256::digest(&shared_secret);
        let signature = self.my_node_key.sign_compact(&digest, false);
        let signature = fc_crypto::ecc::CompactSignature::new(signature.to_bytes());
        let hello = HelloMessage::new(
            "network_mapper".to_string(),
            NET_PROTOCOL_VERSION,
            Address::default(),
            0,
            0,
            self.my_node_id,
            signature,
            self.chain_id,
            VariantObject::new(),
        );
        let message = Message::from_payload(&hello).map_err(|error| error.to_string())?;
        self.connection
            .send_message(message, None)
            .map_err(|error| error.to_string())
    }

    /// The C++ timeout handler, checked at poll time.
    pub fn timed_out(&self) -> bool {
        match self.started {
            Some(started) => started.elapsed() >= Duration::from_secs(PROBE_TIMEOUT_SECONDS),
            None => false,
        }
    }
}

impl Probe for PeerProbe {
    fn start(&mut self) -> Result<(), String> {
        PeerProbe::start(self)
    }

    fn poll(&mut self) -> ProbeStatus {
        {
            let state = self.state.borrow();
            if state.status() != ProbeStatus::Running {
                return state.status();
            }
        }
        if self.timed_out() {
            let mut state = self.state.borrow_mut();
            state.we_closed_connection = true;
            let _ = self.connection.close_connection();
            return state.status();
        }
        // One read and dispatch; the C++ read loop did this on its own fiber.
        if let Err(error) = self.connection.read_and_dispatch_message() {
            let mut state = self.state.borrow_mut();
            // A closed connection sets `done` (the C++ promise gets a
            // value); only a handler failure leaves it running.
            if !state.done && state.error.is_none() {
                state.error = Some(error.to_string());
            }
        }
        self.state.borrow().status()
    }

    fn remote(&self) -> Endpoint {
        self.state.borrow().remote
    }

    fn node_id(&self) -> NodeId {
        self.state.borrow().node_id
    }

    fn peers(&self) -> Vec<AddressInfo> {
        self.state.borrow().peers.clone()
    }

    fn close(&mut self) {
        let _ = self.connection.close_connection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::Variant;
    use net_core::core_messages::FirewalledState;
    use net_core::message::MessagePayload;

    /// Records what the handlers send and answers with what was scripted.
    #[derive(Default)]
    struct FakePeer {
        sent: Vec<u32>,
        closed: bool,
    }

    impl ProbePeer for FakePeer {
        fn send_message(&mut self, message: Message) -> Result<(), String> {
            self.sent.push(message.msg_type());
            Ok(())
        }

        fn close_connection(&mut self) -> Result<(), String> {
            self.closed = true;
            Ok(())
        }

        fn remote_endpoint(&self) -> Option<Endpoint> {
            None
        }
    }

    fn endpoint(text: &str) -> Endpoint {
        Endpoint::from_string(text).unwrap()
    }

    fn message_of<T: MessagePayload + fc_io::raw_fwd::Pack>(value: &T) -> Message {
        Message::from_payload(value).unwrap()
    }

    #[test]
    fn a_hello_is_answered_with_a_rejection() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let node = NodeId::new([7u8; 33]);
        let hello = HelloMessage::new(
            "peer".to_string(),
            106,
            Address::default(),
            0,
            0,
            node,
            Default::default(),
            ChainIdType::default(),
            VariantObject::new(),
        );
        state.on_hello_message(&mut peer, &hello);
        assert_eq!(state.node_id, node);
        assert_eq!(
            peer.sent,
            vec![CoreMessageType::ConnectionRejectedMessage.value()]
        );
    }

    #[test]
    fn a_hello_can_override_the_node_id_from_user_data() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let override_id = NodeId::new([3u8; 33]);
        let user_data = user_data_with("node_id", Variant::String(override_id.to_hex()));
        let hello = HelloMessage::new(
            "peer".to_string(),
            106,
            Address::default(),
            0,
            0,
            NodeId::new([7u8; 33]),
            Default::default(),
            ChainIdType::default(),
            user_data,
        );
        state.on_hello_message(&mut peer, &hello);
        assert_eq!(state.node_id, override_id);
    }

    fn user_data_with(key: &str, value: Variant) -> VariantObject {
        let mut mutable = fc_base::variant_object::MutableVariantObject::new();
        mutable.push(key, value);
        mutable.into_object()
    }

    #[test]
    fn an_invalid_node_id_in_user_data_keeps_the_public_key() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let public = NodeId::new([7u8; 33]);
        let user_data = user_data_with("node_id", Variant::String("zz".to_string()));
        let hello = HelloMessage::new(
            "peer".to_string(),
            106,
            Address::default(),
            0,
            0,
            public,
            Default::default(),
            ChainIdType::default(),
            user_data,
        );
        state.on_hello_message(&mut peer, &hello);
        assert_eq!(state.node_id, public);
    }

    #[test]
    fn accepted_connections_ask_for_addresses() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        state.connection_was_rejected = true;
        state.on_connection_accepted_message(&mut peer, &ConnectionAcceptedMessage);
        assert!(!state.connection_was_rejected);
        assert_eq!(
            peer.sent,
            vec![CoreMessageType::AddressRequestMessage.value()]
        );
    }

    #[test]
    fn rejected_connections_are_flagged_and_still_ask() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        state.on_connection_rejected_message(&mut peer, &ConnectionRejectedMessage::default());
        assert!(state.connection_was_rejected);
        assert_eq!(
            peer.sent,
            vec![CoreMessageType::AddressRequestMessage.value()]
        );
    }

    #[test]
    fn an_address_request_is_answered_with_our_empty_list() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        state.on_address_request_message(&mut peer, &AddressRequestMessage);
        assert_eq!(peer.sent, vec![CoreMessageType::AddressMessage.value()]);
    }

    #[test]
    fn an_address_message_stores_the_peers_and_closes() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let info = AddressInfo::new(
            endpoint("2.2.2.2:2"),
            Default::default(),
            Default::default(),
            NodeId::new([2u8; 33]),
            net_core::core_messages::PeerConnectionDirection::Outbound,
            FirewalledState::Unknown,
        );
        let message = AddressMessage {
            addresses: vec![info],
        };
        state.on_address_message(&mut peer, &message);
        assert_eq!(state.peers, vec![info]);
        assert!(state.we_closed_connection);
        assert_eq!(
            peer.sent,
            vec![CoreMessageType::ClosingConnectionMessage.value()]
        );
    }

    #[test]
    fn a_closing_message_closes_only_after_we_started() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        state.on_closing_connection_message(&mut peer, &ClosingConnectionMessage::default());
        assert!(state.peer_closed_connection);
        assert!(!peer.closed);

        let mut state = ProbeState::new(endpoint("1.1.1.1:2"));
        let mut peer = FakePeer::default();
        state.we_closed_connection = true;
        state.on_closing_connection_message(&mut peer, &ClosingConnectionMessage::default());
        assert!(peer.closed);
        assert!(!state.peer_closed_connection);
    }

    #[test]
    fn a_closed_connection_completes_the_probe() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        assert_eq!(state.status(), ProbeStatus::Running);
        state.on_connection_closed();
        assert_eq!(state.status(), ProbeStatus::Complete);
    }

    #[test]
    fn on_message_dispatches_by_type() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let message = message_of(&AddressRequestMessage);
        state.on_message(&mut peer, &message);
        assert_eq!(peer.sent, vec![CoreMessageType::AddressMessage.value()]);
        assert!(state.error.is_none());
    }

    #[test]
    fn an_unknown_message_type_is_ignored() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        let message = Message::with_data(9999, Vec::new());
        state.on_message(&mut peer, &message);
        assert!(peer.sent.is_empty());
        assert!(state.error.is_none());
    }

    #[test]
    fn a_bad_payload_is_an_error() {
        let mut state = ProbeState::new(endpoint("1.1.1.1:1"));
        let mut peer = FakePeer::default();
        // A hello message needs a string first; these bytes are not one.
        let message = Message::with_data(
            CoreMessageType::HelloMessage.value(),
            vec![1, 2, 3],
        );
        state.on_message(&mut peer, &message);
        assert!(state.error.is_some());
    }

    #[test]
    fn a_probe_without_inventory_answers_item_not_available() {
        let state = ProbeState::new(endpoint("1.1.1.1:1"));
        let item = ItemId::new(1, Default::default());
        let message = state.get_message_for_item(&item);
        assert_eq!(message.msg_type(), CoreMessageType::ItemNotAvailableMessage.value());
    }
}
