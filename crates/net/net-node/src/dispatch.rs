//! Message dispatch: `node_impl::on_message` and the handlers that do not
//! belong to synchronization or inventory.
//!
//! This covers the hello exchange and its validation (chain id, the
//! secp256k1 signature over the shared secret, self/duplicate checks, hard
//! fork compatibility, endpoint bookkeeping), the address exchange, item
//! requests and replies, closing/time messages and ordinary application
//! messages.
//!
//! The C++ handlers take a raw `peer_connection*` and call back into the node
//! freely. Here a peer is a [`PeerConnectionPtr`] and handlers take short
//! `RefCell` borrows of it; see the crate docs.

use crate::delegate::NodeDelegate;
use fc_base::time::{TimePoint, TimePointSec};
use fc_base::variant::{ToVariant, Variant};
use fc_base::variant_object::VariantObject;
use fc_io::raw_fwd::{Pack, Unpack};
use net_core::config::MAX_NESTED_OBJECTS;
use net_core::core_messages::{
    AddressInfo, AddressMessage, AddressRequestMessage, BlockMessage, ClosingConnectionMessage,
    ConnectionAcceptedMessage, ConnectionRejectedMessage, CoreMessageType, CurrentTimeReplyMessage,
    CurrentTimeRequestMessage, FetchBlockchainItemIdsMessage, FetchItemsMessage, HelloMessage,
    ItemHash, ItemId, ItemIdsInventoryMessage, ItemNotAvailableMessage, NodeId,
    PeerConnectionDirection, RejectionReasonCode, TrxMessage,
};
use net_core::message::{Message, MessageHashType, MessagePayload};
use net_peer::peer_connection::{
    ConnectionNegotiationStatus, OurConnectionState, TheirConnectionState,
};
use platform_crypto::secp256k1::CompactSignature as RawCompactSignature;
use platform_crypto::sha256::Sha256;
use platform_net::ip::Endpoint;

use crate::error::{DelegateErrorKind, NodeError};
use crate::inventory::PrioritizedItemId;
use crate::node::{
    CURRENT_TIME_REPLY_TRANSMITTED_TIME_OFFSET, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
    NodeImpl,
};
use crate::peer::PeerConnectionPtr;

/// `node_delegate::get_block_ids`'s default `limit = 2000`.
pub const DEFAULT_BLOCK_IDS_LIMIT: u32 = 2000;

/// Send a prepared message to a peer, closing the connection if the write
/// fails (the C++ exception would unwind the peer's read loop).
pub(crate) fn send_message_to_peer(
    peer: &PeerConnectionPtr,
    message: Message,
    message_send_time_field_offset: Option<usize>,
) {
    if let Err(error) = peer
        .borrow_mut()
        .send_message(message, message_send_time_field_offset)
    {
        eprintln!("error sending message to peer: {error}");
        let _ = peer.borrow_mut().close_connection();
    }
}

/// Build and send a core message payload.
pub(crate) fn send_payload<T: MessagePayload + Pack>(peer: &PeerConnectionPtr, payload: &T) {
    match Message::from_payload(payload) {
        Ok(message) => send_message_to_peer(peer, message, None),
        Err(error) => eprintln!("unable to build message: {error}"),
    }
}

/// A `node_id_t` from its variant form (hex string).
pub(crate) fn node_id_from_variant(value: &Variant) -> Result<NodeId, NodeError> {
    let text = value
        .as_string()
        .map_err(|_| NodeError::Other("node_id must be a hex string".to_string()))?;
    NodeId::from_hex(&text).map_err(|_| NodeError::Other("node_id is not valid hex".to_string()))
}

fn variant_string(value: &Variant) -> Result<String, NodeError> {
    value
        .as_string()
        .map_err(|_| NodeError::Other("expected a string in user data".to_string()))
}

fn variant_u32(value: &Variant) -> Result<u32, NodeError> {
    let number = value
        .as_uint64()
        .map_err(|_| NodeError::Other("expected an integer in user data".to_string()))?;
    u32::try_from(number)
        .map_err(|_| NodeError::Other("integer out of range in user data".to_string()))
}

impl NodeImpl {
    /// `on_message(originating_peer, received_message)`: the dispatcher.
    pub fn on_message(&mut self, originating_peer: &PeerConnectionPtr, received_message: &Message) {
        let message_hash = received_message.id();

        // Gatekeeping: once we asked to close, only hello and closing
        // messages are meaningful.
        if originating_peer.borrow().we_have_requested_close
            && received_message.msg_type() != CoreMessageType::HelloMessage.value()
            && received_message.msg_type() != CoreMessageType::ClosingConnectionMessage.value()
        {
            return;
        }

        match CoreMessageType::from_value(received_message.msg_type()) {
            Some(CoreMessageType::HelloMessage) => {
                if let Some(hello) =
                    self.parse_payload::<HelloMessage>(originating_peer, received_message)
                {
                    self.on_hello_message(originating_peer, &hello);
                }
            }
            Some(CoreMessageType::ConnectionAcceptedMessage) => {
                if let Some(accepted) = self
                    .parse_payload::<ConnectionAcceptedMessage>(originating_peer, received_message)
                {
                    self.on_connection_accepted_message(originating_peer, &accepted);
                }
            }
            Some(CoreMessageType::ConnectionRejectedMessage) => {
                if let Some(rejected) = self
                    .parse_payload::<ConnectionRejectedMessage>(originating_peer, received_message)
                {
                    self.on_connection_rejected_message(originating_peer, &rejected);
                }
            }
            Some(CoreMessageType::AddressRequestMessage) => {
                if let Some(request) =
                    self.parse_payload::<AddressRequestMessage>(originating_peer, received_message)
                {
                    self.on_address_request_message(originating_peer, &request);
                }
            }
            Some(CoreMessageType::AddressMessage) => {
                if let Some(addresses) =
                    self.parse_payload::<AddressMessage>(originating_peer, received_message)
                {
                    self.on_address_message(originating_peer, &addresses);
                }
            }
            Some(CoreMessageType::FetchBlockchainItemIdsMessage) => {
                if let Some(request) = self.parse_payload::<FetchBlockchainItemIdsMessage>(
                    originating_peer,
                    received_message,
                ) {
                    self.on_fetch_blockchain_item_ids_message(originating_peer, &request);
                }
            }
            Some(CoreMessageType::BlockchainItemIdsInventoryMessage) => {
                if let Some(inventory) = self
                    .parse_payload::<net_core::core_messages::BlockchainItemIdsInventoryMessage>(
                    originating_peer,
                    received_message,
                ) {
                    self.on_blockchain_item_ids_inventory_message(originating_peer, &inventory);
                }
            }
            Some(CoreMessageType::FetchItemsMessage) => {
                if let Some(fetch) =
                    self.parse_payload::<FetchItemsMessage>(originating_peer, received_message)
                {
                    self.on_fetch_items_message(originating_peer, &fetch);
                }
            }
            Some(CoreMessageType::ItemNotAvailableMessage) => {
                if let Some(not_available) = self
                    .parse_payload::<ItemNotAvailableMessage>(originating_peer, received_message)
                {
                    self.on_item_not_available_message(originating_peer, &not_available);
                }
            }
            Some(CoreMessageType::ItemIdsInventoryMessage) => {
                if let Some(inventory) = self
                    .parse_payload::<ItemIdsInventoryMessage>(originating_peer, received_message)
                {
                    self.on_item_ids_inventory_message(originating_peer, &inventory);
                }
            }
            Some(CoreMessageType::ClosingConnectionMessage) => {
                if let Some(closing) = self
                    .parse_payload::<ClosingConnectionMessage>(originating_peer, received_message)
                {
                    self.on_closing_connection_message(originating_peer, &closing);
                }
            }
            Some(CoreMessageType::BlockMessage) => {
                self.process_block_message(originating_peer, received_message, &message_hash);
            }
            Some(CoreMessageType::CurrentTimeRequestMessage) => {
                if let Some(request) = self
                    .parse_payload::<CurrentTimeRequestMessage>(originating_peer, received_message)
                {
                    self.on_current_time_request_message(originating_peer, &request);
                }
            }
            Some(CoreMessageType::CurrentTimeReplyMessage) => {
                if let Some(reply) = self
                    .parse_payload::<CurrentTimeReplyMessage>(originating_peer, received_message)
                {
                    self.on_current_time_reply_message(originating_peer, &reply);
                }
            }
            // Firewall checks and connection listings are not implemented by
            // the node: it ignores them, as the C++ switch does.
            Some(CoreMessageType::CheckFirewallMessage)
            | Some(CoreMessageType::CheckFirewallReplyMessage)
            | Some(CoreMessageType::GetCurrentConnectionsRequestMessage)
            | Some(CoreMessageType::GetCurrentConnectionsReplyMessage) => {}
            _ => {
                // Ignore any unhandled message in the reserved core range so
                // new message types can be added; everything else is an
                // ordinary application message.
                if !CoreMessageType::is_reserved(received_message.msg_type()) {
                    self.process_ordinary_message(
                        originating_peer,
                        received_message,
                        &message_hash,
                    );
                }
            }
        }
    }

    /// Parse a message payload, disconnecting the peer when it is malformed
    /// (the C++ exception unwinds the read loop).
    fn parse_payload<T: MessagePayload + Unpack>(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        received_message: &Message,
    ) -> Option<T> {
        match received_message.as_message::<T>() {
            Ok(value) => Some(value),
            Err(error) => {
                self.disconnect_from_peer(
                    originating_peer,
                    "Received a malformed message",
                    true,
                    Some(NodeError::from(error).to_exception()),
                );
                None
            }
        }
    }

    /// `generate_hello_user_data()`: the `user_data` variant of our hello.
    pub fn generate_hello_user_data(&mut self) -> Result<VariantObject, NodeError> {
        let mut user_data = fc_base::variant_object::MutableVariantObject::new();
        user_data.set(
            "fc_git_revision_sha",
            Variant::String(GIT_REVISION_SHA.to_string()),
        );
        user_data.set(
            "fc_git_revision_unix_timestamp",
            Variant::Uint64(u64::from(GIT_REVISION_UNIX_TIMESTAMP)),
        );
        user_data.set(
            "platform",
            Variant::String(
                match std::env::consts::OS {
                    "linux" => "linux",
                    "macos" => "osx",
                    "openbsd" => "obsd",
                    "windows" => "win32",
                    _ => "other",
                }
                .to_string(),
            ),
        );
        user_data.set(
            "bitness",
            Variant::Uint64((std::mem::size_of::<usize>() * 8) as u64),
        );
        user_data.set("node_id", Variant::String(self.node_id.to_hex()));

        let (head_block_id, head_block_number, head_block_time) = {
            let delegate = self.delegate_mut()?;
            let head_block_id = delegate.get_head_block_id();
            let head_block_number = delegate.get_block_number(&head_block_id);
            let head_block_time = delegate.get_block_time(&head_block_id);
            (head_block_id, head_block_number, head_block_time)
        };
        // fc's ripemd160 variant form is the hex string of the bytes (it
        // converts through std::vector<char>); a blob could not be packed
        // into a variant object.
        user_data.set(
            "last_known_block_hash",
            Variant::String(head_block_id.to_hex()),
        );
        user_data.set(
            "last_known_block_number",
            Variant::Uint64(u64::from(head_block_number)),
        );
        user_data.set(
            "last_known_block_time",
            head_block_time
                .to_variant(MAX_NESTED_OBJECTS)
                .unwrap_or(Variant::Null),
        );
        if let Some(last_fork) = self.hard_fork_block_numbers.last() {
            user_data.set(
                "last_known_fork_block_number",
                Variant::Uint64(u64::from(*last_fork)),
            );
        }
        Ok(user_data.into_object())
    }

    /// `parse_hello_user_data_for_peer(peer, user_data)`.
    pub fn parse_hello_user_data_for_peer(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        user_data: &VariantObject,
    ) -> Result<(), NodeError> {
        // Parse into locals first: a failure leaves the peer untouched, like
        // an exception thrown part way through the C++ assignments.
        let mut graphene_sha = None;
        let mut graphene_timestamp = None;
        let mut fc_sha = None;
        let mut fc_timestamp = None;
        let mut platform = None;
        let mut bitness = None;
        let mut node_id = None;
        let mut last_fork = None;

        if let Some(value) = user_data.get("graphene_git_revision_sha") {
            graphene_sha = Some(variant_string(value)?);
        }
        if let Some(value) = user_data.get("graphene_git_revision_unix_timestamp") {
            graphene_timestamp = Some(TimePointSec::new(variant_u32(value)?));
        }
        if let Some(value) = user_data.get("fc_git_revision_sha") {
            fc_sha = Some(variant_string(value)?);
        }
        if let Some(value) = user_data.get("fc_git_revision_unix_timestamp") {
            fc_timestamp = Some(TimePointSec::new(variant_u32(value)?));
        }
        if let Some(value) = user_data.get("platform") {
            platform = Some(variant_string(value)?);
        }
        if let Some(value) = user_data.get("bitness") {
            bitness = Some(variant_u32(value)?);
        }
        if let Some(value) = user_data.get("node_id") {
            node_id = Some(node_id_from_variant(value)?);
        }
        if let Some(value) = user_data.get("last_known_fork_block_number") {
            last_fork = Some(variant_u32(value)?);
        }

        let mut peer = originating_peer.borrow_mut();
        if let Some(value) = graphene_sha {
            peer.graphene_git_revision_sha = Some(value);
        }
        if let Some(value) = graphene_timestamp {
            peer.graphene_git_revision_unix_timestamp = Some(value);
        }
        if let Some(value) = fc_sha {
            peer.fc_git_revision_sha = Some(value);
        }
        if let Some(value) = fc_timestamp {
            peer.fc_git_revision_unix_timestamp = Some(value);
        }
        if let Some(value) = platform {
            peer.platform = Some(value);
        }
        if let Some(value) = bitness {
            peer.bitness = Some(value);
        }
        if let Some(value) = node_id {
            peer.node_id = value;
        }
        if let Some(value) = last_fork {
            peer.last_known_fork_block_number = value;
        }
        Ok(())
    }

    /// `on_hello_message(originating_peer, hello)`.
    pub fn on_hello_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        hello_message_received: &HelloMessage,
    ) {
        let remote_endpoint = originating_peer
            .borrow()
            .get_remote_endpoint()
            .unwrap_or_default();

        // Gatekeeping first: a hello is only expected right after connecting.
        if originating_peer.borrow().their_state != TheirConnectionState::JustConnected {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected hello_message",
                false,
                None,
            );
            return;
        }

        // The peer must be on the same chain.
        if hello_message_received.chain_id != self.chain_id {
            if originating_peer.borrow().direction == PeerConnectionDirection::Outbound {
                self.greatly_delay_next_conn_to(remote_endpoint);
            }
            let rejection_message = format!(
                "You're on a different chain than I am.  I'm on {} and you're on {}",
                self.chain_id, hello_message_received.chain_id
            );
            let rejected = ConnectionRejectedMessage::new(
                self.user_agent_string.clone(),
                net_core::config::NET_PROTOCOL_VERSION,
                remote_endpoint,
                RejectionReasonCode::DifferentChain,
                rejection_message,
            );
            originating_peer.borrow_mut().their_state = TheirConnectionState::ConnectionRejected;
            send_payload(originating_peer, &rejected);
            self.disconnect_from_peer(
                originating_peer,
                "You are on a different chain from me",
                false,
                None,
            );
            return;
        }

        // Validate the peer's public key: the hello signature over the shared
        // secret must recover the claimed key. The node_id in user_data is not
        // verified here.
        let shared_secret = originating_peer.borrow().get_shared_secret();
        let shared_secret_digest = Sha256::digest(&shared_secret);
        let expected_node_public_key =
            RawCompactSignature::from_bytes(hello_message_received.signed_shared_secret.as_bytes())
                .and_then(|signature| signature.recover(&shared_secret_digest))
                .map(|key| net_core::core_messages::NodeId::new(key.to_compressed()));

        if expected_node_public_key.is_none()
            || hello_message_received.node_public_key != expected_node_public_key.unwrap()
        {
            let rejected = ConnectionRejectedMessage::new(
                self.user_agent_string.clone(),
                net_core::config::NET_PROTOCOL_VERSION,
                remote_endpoint,
                RejectionReasonCode::InvalidHelloMessage,
                "Invalid signature in hello message".to_string(),
            );
            originating_peer.borrow_mut().their_state = TheirConnectionState::ConnectionRejected;
            send_payload(originating_peer, &rejected);
            self.disconnect_from_peer(
                originating_peer,
                "Invalid signature in hello message",
                false,
                None,
            );
            return;
        }

        // The already-connected check must come before peer data is filled in.
        let mut peer_node_id = hello_message_received.node_public_key;
        if let Some(value) = hello_message_received.user_data.get("node_id") {
            if let Ok(parsed) = node_id_from_variant(value) {
                peer_node_id = parsed;
            }
        }
        if peer_node_id == NodeId::default() {
            self.disconnect_from_peer(
                originating_peer,
                "Your node_id in the hello_message is null",
                false,
                None,
            );
            return;
        }
        if self.node_id == peer_node_id {
            if originating_peer.borrow().direction == PeerConnectionDirection::Outbound {
                self.greatly_delay_next_conn_to(remote_endpoint);
            }
            let rejected = ConnectionRejectedMessage::new(
                self.user_agent_string.clone(),
                net_core::config::NET_PROTOCOL_VERSION,
                remote_endpoint,
                RejectionReasonCode::ConnectedToSelf,
                "I'm connecting to myself".to_string(),
            );
            originating_peer.borrow_mut().their_state = TheirConnectionState::ConnectionRejected;
            send_payload(originating_peer, &rejected);
            self.disconnect_from_peer(originating_peer, "I'm connecting to myself", false, None);
            return;
        }
        let already_connected_peer = self.get_peer_by_node_id(&peer_node_id);

        // Store the hello data.
        {
            let mut peer = originating_peer.borrow_mut();
            peer.user_agent = hello_message_received.user_agent.clone();
            peer.node_public_key = hello_message_received.node_public_key;
            peer.core_protocol_version = hello_message_received.core_protocol_version;
            peer.inbound_address = hello_message_received.inbound_address;
            peer.inbound_port = hello_message_received.inbound_port;
            peer.outbound_port = hello_message_received.outbound_port;
        }

        // Outbound connections already know the remote inbound endpoint;
        // inbound ones initialize it here from unverified data.
        if originating_peer.borrow().remote_inbound_endpoint.is_none() {
            let (inbound_port, inbound_address) = {
                let peer = originating_peer.borrow();
                (peer.inbound_port, peer.inbound_address)
            };
            let endpoint = if inbound_port == 0 {
                Endpoint::new(remote_endpoint.address(), 0)
            } else if inbound_address.is_public_address()
                || inbound_address == remote_endpoint.address()
            {
                Endpoint::new(inbound_address, inbound_port)
            } else {
                remote_endpoint
            };
            originating_peer.borrow_mut().remote_inbound_endpoint = Some(endpoint);
        }

        originating_peer.borrow_mut().node_id = hello_message_received.node_public_key;
        if let Err(error) =
            self.parse_hello_user_data_for_peer(originating_peer, &hello_message_received.user_data)
        {
            self.disconnect_from_peer(
                originating_peer,
                "Received a malformed hello_message user_data",
                true,
                Some(error.to_exception()),
            );
            return;
        }

        // If they did not provide a last known fork, try to guess it.
        let (last_known_fork, revision_timestamp) = {
            let peer = originating_peer.borrow();
            (
                peer.last_known_fork_block_number,
                peer.graphene_git_revision_unix_timestamp,
            )
        };
        if last_known_fork == 0 {
            if let Some(timestamp) = revision_timestamp {
                if let Some(delegate) = &self.delegate {
                    let guessed = delegate.estimate_last_known_fork_from_git_revision_timestamp(
                        timestamp.sec_since_epoch(),
                    );
                    originating_peer.borrow_mut().last_known_fork_block_number = guessed;
                }
            }
        }

        // If we know about a fork they don't, and we are already past it,
        // they could not follow us: reject.
        let their_last_fork = originating_peer.borrow().last_known_fork_block_number;
        if their_last_fork != 0 {
            let next_fork_block_number =
                self.get_next_known_hard_fork_block_number(their_last_fork);
            if next_fork_block_number != 0 {
                let head_block_num = match &mut self.delegate {
                    Some(delegate) => {
                        let head = delegate.get_head_block_id();
                        delegate.get_block_number(&head)
                    }
                    None => 0,
                };
                if next_fork_block_number < head_block_num {
                    let rejection_message = format!(
                        "Your client is outdated -- you can only understand blocks up to #{next_fork_block_number}, but I'm already on block #{head_block_num}"
                    );
                    let rejected = ConnectionRejectedMessage::new(
                        self.user_agent_string.clone(),
                        net_core::config::NET_PROTOCOL_VERSION,
                        remote_endpoint,
                        RejectionReasonCode::Unspecified,
                        rejection_message,
                    );
                    originating_peer.borrow_mut().their_state =
                        TheirConnectionState::ConnectionRejected;
                    send_payload(originating_peer, &rejected);
                    self.disconnect_from_peer(
                        originating_peer,
                        "Your client is too old, please upgrade",
                        false,
                        None,
                    );
                    return;
                }
            }
        }

        if let Some(already_connected_peer) = already_connected_peer {
            // If this is an outbound connection to an endpoint we already know,
            // remember the verified endpoint on the existing connection.
            let same_public_key = originating_peer.borrow().node_public_key
                == already_connected_peer.borrow().node_public_key;
            let outbound = originating_peer.borrow().direction == PeerConnectionDirection::Outbound;
            if outbound && same_public_key {
                let (
                    already_direction,
                    already_firewalled,
                    already_connect_endpoint,
                    already_complete,
                ) = {
                    let peer = already_connected_peer.borrow();
                    (
                        peer.direction,
                        peer.is_firewalled,
                        peer.get_endpoint_for_connecting(),
                        peer.negotiation_status == ConnectionNegotiationStatus::NegotiationComplete,
                    )
                };
                already_connected_peer
                    .borrow_mut()
                    .additional_inbound_endpoints
                    .insert(remote_endpoint);
                if already_direction == PeerConnectionDirection::Inbound {
                    already_connected_peer
                        .borrow_mut()
                        .potential_inbound_endpoints
                        .insert(
                            remote_endpoint,
                            net_core::core_messages::FirewalledState::NotFirewalled,
                        );
                }
                let remote_is_public = remote_endpoint.address().is_public_address();
                let known_is_public = already_connect_endpoint
                    .map(|endpoint| endpoint.address().is_public_address())
                    .unwrap_or(false);
                if already_firewalled != net_core::core_messages::FirewalledState::NotFirewalled
                    || remote_is_public
                    || !known_is_public
                {
                    {
                        let mut peer = already_connected_peer.borrow_mut();
                        peer.remote_inbound_endpoint = Some(remote_endpoint);
                        peer.is_firewalled =
                            net_core::core_messages::FirewalledState::NotFirewalled;
                    }
                }
                if already_complete {
                    self.save_successful_address(remote_endpoint);
                }
            }

            let rejected = ConnectionRejectedMessage::new(
                self.user_agent_string.clone(),
                net_core::config::NET_PROTOCOL_VERSION,
                remote_endpoint,
                RejectionReasonCode::AlreadyConnected,
                "I'm already connected to you".to_string(),
            );
            originating_peer.borrow_mut().their_state = TheirConnectionState::ConnectionRejected;
            send_payload(originating_peer, &rejected);
            self.disconnect_from_peer(
                originating_peer,
                "I'm already connected to you",
                false,
                None,
            );
        } else if !self.allowed_peers.is_empty()
            && !self
                .allowed_peers
                .contains(&originating_peer.borrow().node_id)
        {
            let rejected = ConnectionRejectedMessage::new(
                self.user_agent_string.clone(),
                net_core::config::NET_PROTOCOL_VERSION,
                remote_endpoint,
                RejectionReasonCode::Blocked,
                "you are not in my allowed_peers list".to_string(),
            );
            originating_peer.borrow_mut().their_state = TheirConnectionState::ConnectionRejected;
            send_payload(originating_peer, &rejected);
        } else {
            // Add a valid, non-firewalled peer to the database.
            let direction = originating_peer.borrow().direction;
            let inbound_port = originating_peer.borrow().inbound_port;
            let inbound_address = originating_peer.borrow().inbound_address;
            if direction == PeerConnectionDirection::Outbound {
                // We already know it is not firewalled and it is in the db.
            } else if inbound_port == 0 {
                originating_peer.borrow_mut().is_firewalled =
                    net_core::core_messages::FirewalledState::Firewalled;
            } else {
                let mut endpoints_to_save = std::collections::BTreeSet::new();
                endpoints_to_save.insert(Endpoint::new(inbound_address, inbound_port));
                endpoints_to_save.insert(remote_endpoint);
                endpoints_to_save.insert(Endpoint::new(remote_endpoint.address(), inbound_port));
                for endpoint in endpoints_to_save {
                    let mut record = self
                        .potential_peer_db
                        .lookup_or_create_entry_for_ep(endpoint);
                    record.last_seen_time = TimePointSec::from(TimePoint::now());
                    self.potential_peer_db.update_entry(record);
                    originating_peer
                        .borrow_mut()
                        .potential_inbound_endpoints
                        .insert(endpoint, net_core::core_messages::FirewalledState::Unknown);
                }
            }

            if !self.is_accepting_new_connections() {
                let rejected = ConnectionRejectedMessage::new(
                    self.user_agent_string.clone(),
                    net_core::config::NET_PROTOCOL_VERSION,
                    remote_endpoint,
                    RejectionReasonCode::NotAcceptingConnections,
                    "not accepting any more incoming connections".to_string(),
                );
                originating_peer.borrow_mut().their_state =
                    TheirConnectionState::ConnectionRejected;
                send_payload(originating_peer, &rejected);
            } else {
                originating_peer.borrow_mut().their_state =
                    TheirConnectionState::ConnectionAccepted;
                send_payload(originating_peer, &ConnectionAcceptedMessage);
            }
        }
    }

    /// `on_connection_accepted_message(originating_peer)`.
    pub fn on_connection_accepted_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        _accepted: &ConnectionAcceptedMessage,
    ) {
        if originating_peer.borrow().our_state != OurConnectionState::JustConnected {
            return;
        }
        originating_peer
            .borrow_mut()
            .mark_peer_connection_accepted();
        originating_peer.borrow_mut().expecting_address_message = true;
        send_payload(originating_peer, &AddressRequestMessage);
    }

    /// `on_connection_rejected_message(originating_peer, rejected)`.
    pub fn on_connection_rejected_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        connection_rejected_message_received: &ConnectionRejectedMessage,
    ) {
        if originating_peer.borrow().our_state == OurConnectionState::JustConnected {
            originating_peer
                .borrow_mut()
                .mark_peer_connection_rejected();

            let reason_code = connection_rejected_message_received.reason_code.value;
            if reason_code == RejectionReasonCode::ConnectedToSelf
                || reason_code == RejectionReasonCode::DifferentChain
            {
                if let Some(endpoint) = originating_peer.borrow().get_remote_endpoint() {
                    self.greatly_delay_next_conn_to(endpoint);
                }
                self.move_peer_to_closing_list(originating_peer);
                let _ = originating_peer.borrow_mut().close_connection();
            } else {
                // Record the rejection so we do not reconnect immediately.
                let remote = originating_peer
                    .borrow()
                    .get_socket()
                    .get_socket()
                    .remote_endpoint()
                    .ok();
                if let Some(remote) = remote {
                    if let Some(mut record) =
                        self.potential_peer_db.lookup_entry_for_endpoint(remote)
                    {
                        record.last_connection_disposition =
                            net_peer::peer_database::PotentialPeerLastConnectionDisposition::LastConnectionRejected;
                        record.last_connection_attempt_time = TimePointSec::from(TimePoint::now());
                        self.potential_peer_db.update_entry(record);
                    }
                }
                originating_peer.borrow_mut().expecting_address_message = true;
                send_payload(originating_peer, &AddressRequestMessage);
            }
        } else {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected connection_rejected_message",
                false,
                None,
            );
        }
    }

    /// `on_address_request_message(originating_peer)`.
    pub fn on_address_request_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        _request: &AddressRequestMessage,
    ) {
        let their_state = originating_peer.borrow().their_state;
        if their_state != TheirConnectionState::ConnectionAccepted
            && their_state != TheirConnectionState::ConnectionRejected
        {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected address_request_message",
                false,
                None,
            );
            return;
        }

        let mut reply = AddressMessage::default();
        // Take the builder out: `build` needs `&mut self` for the peer
        // database while the builder lives in a field.
        let builder = self.address_builder.take();
        if let Some(builder) = &builder {
            builder.build(self, &mut reply);
        }
        self.address_builder = builder;
        send_payload(originating_peer, &reply);

        // If we rejected their connection, disconnect now.
        if originating_peer.borrow().their_state == TheirConnectionState::ConnectionRejected {
            self.disconnect_from_peer(
                originating_peer,
                "I rejected your connection request (hello message) so I'm disconnecting",
                false,
                None,
            );
        }
    }

    /// `on_address_message(originating_peer, address_message)`.
    pub fn on_address_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        address_message_received: &AddressMessage,
    ) {
        if !originating_peer.borrow().expecting_address_message {
            return;
        }
        originating_peer.borrow_mut().expecting_address_message = false;

        if self.node_configuration.connect_to_new_peers {
            let now = TimePointSec::from(TimePoint::now());
            let mut updated_addresses = Vec::new();
            let mut count = 0usize;
            for address in &address_message_received.addresses {
                if address.remote_endpoint.port() == 0 {
                    continue;
                }
                updated_addresses.push(AddressInfo::new(
                    address.remote_endpoint,
                    now,
                    address.latency,
                    address.node_id,
                    address.direction.value,
                    address.firewalled.value,
                ));
                count += 1;
                if count >= self.max_addrs_to_handle_at_once {
                    break;
                }
            }
            if self.merge_address_info_with_potential_peer_database(&updated_addresses) {
                self.trigger_p2p_network_connect_loop();
            }
        }

        // If we were handshaking, continue to the next step: end handshaking
        // and start syncing, or disconnect.
        let was_handshaking = self.handshaking_connections.contains(originating_peer);
        if was_handshaking {
            let our_state = originating_peer.borrow().our_state;
            let their_state = originating_peer.borrow().their_state;
            if our_state == OurConnectionState::ConnectionRejected {
                self.disconnect_from_peer(
                    originating_peer,
                    "You rejected my connection request (hello message) so I'm disconnecting",
                    false,
                    None,
                );
            } else if their_state == TheirConnectionState::ConnectionRejected {
                self.disconnect_from_peer(
                    originating_peer,
                    "I rejected your connection request (hello message) so I'm disconnecting",
                    false,
                    None,
                );
            } else {
                if originating_peer.borrow().direction == PeerConnectionDirection::Outbound {
                    if let Some(endpoint) = originating_peer.borrow().get_remote_endpoint() {
                        self.save_successful_address(endpoint);
                    }
                }
                originating_peer.borrow_mut().mark_negotiation_complete();
                self.move_peer_to_active_list(originating_peer);
                self.new_peer_just_added(originating_peer);
            }
        }
    }

    /// `on_fetch_blockchain_item_ids_message(peer, request)`.
    pub fn on_fetch_blockchain_item_ids_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        fetch_blockchain_item_ids_message_received: &FetchBlockchainItemIdsMessage,
    ) {
        if originating_peer.borrow().their_state != TheirConnectionState::ConnectionAccepted {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected fetch_blockchain_item_ids_message",
                false,
                None,
            );
            return;
        }

        let peers_last_item_seen = ItemId::new(
            fetch_blockchain_item_ids_message_received.item_type,
            ItemHash::default(),
        );
        let peers_last_item_seen = if fetch_blockchain_item_ids_message_received
            .blockchain_synopsis
            .is_empty()
        {
            peers_last_item_seen
        } else {
            ItemId::new(
                fetch_blockchain_item_ids_message_received.item_type,
                *fetch_blockchain_item_ids_message_received
                    .blockchain_synopsis
                    .last()
                    .unwrap(),
            )
        };

        let mut reply_message = net_core::core_messages::BlockchainItemIdsInventoryMessage::new(
            0,
            fetch_blockchain_item_ids_message_received.item_type,
            Vec::new(),
        );
        let block_ids_result = match &mut self.delegate {
            Some(delegate) => delegate.get_block_ids(
                &fetch_blockchain_item_ids_message_received.blockchain_synopsis,
                &mut reply_message.total_remaining_item_count,
                DEFAULT_BLOCK_IDS_LIMIT,
            ),
            None => Err(crate::error::DelegateError::new(
                DelegateErrorKind::Other,
                "no delegate",
            )),
        };
        match block_ids_result {
            Ok(hashes) => reply_message.item_hashes_available = hashes,
            Err(error) if error.kind == DelegateErrorKind::PeerIsOnUnreachableFork => {
                // Reply with an empty list as if our blockchain were empty; do
                // not disconnect, they may still serve us blocks.
            }
            Err(error) => {
                self.disconnect_from_peer(
                    originating_peer,
                    "Error while fetching block ids",
                    true,
                    Some(error.to_exception()),
                );
                return;
            }
        }

        let mut disconnect_from_inhibited_peer = false;
        if reply_message.item_hashes_available.is_empty() {
            originating_peer.borrow_mut().peer_needs_sync_items_from_us = false;
            self.trigger_advertise_inventory_loop();
        } else if !fetch_blockchain_item_ids_message_received
            .blockchain_synopsis
            .is_empty()
            && reply_message.item_hashes_available.len() == 1
            && fetch_blockchain_item_ids_message_received
                .blockchain_synopsis
                .contains(reply_message.item_hashes_available.last().unwrap())
        {
            originating_peer.borrow_mut().peer_needs_sync_items_from_us = false;
            self.trigger_advertise_inventory_loop();
            if originating_peer.borrow().inhibit_fetching_sync_blocks {
                disconnect_from_inhibited_peer = true;
            }
        } else {
            originating_peer.borrow_mut().peer_needs_sync_items_from_us = true;
        }

        let peer_needs_sync = originating_peer.borrow().peer_needs_sync_items_from_us;
        let we_need_sync = originating_peer.borrow().we_need_sync_items_from_peer;
        let synopsis_not_empty = !fetch_blockchain_item_ids_message_received
            .blockchain_synopsis
            .is_empty();
        let has_last_item = match &mut self.delegate {
            Some(delegate) => delegate.has_item(&peers_last_item_seen),
            None => false,
        };
        if !peer_needs_sync {
            if !we_need_sync && synopsis_not_empty && !has_last_item {
                self.start_synchronizing_with_peer(originating_peer);
            }
        } else if !we_need_sync && synopsis_not_empty && !has_last_item {
            self.start_synchronizing_with_peer(originating_peer);
        }

        send_payload(originating_peer, &reply_message);

        if disconnect_from_inhibited_peer {
            self.disconnect_from_peer(
                originating_peer,
                "you are on a fork that I'm unable to switch to",
                false,
                None,
            );
            return;
        }

        // Only inbound connections finish handshaking here.
        if originating_peer.borrow().direction == PeerConnectionDirection::Inbound
            && self.handshaking_connections.contains(originating_peer)
        {
            originating_peer.borrow_mut().mark_negotiation_complete();
            self.move_peer_to_active_list(originating_peer);
            self.new_peer_just_added(originating_peer);
        }
    }

    /// `get_message_for_item(item)`: cache, then delegate, then
    /// `item_not_available`.
    pub fn get_message_for_item(&mut self, item: &ItemId) -> Result<Message, NodeError> {
        if let Ok(message) = self.message_cache.borrow().get_message(&item.item_hash) {
            return Ok(message);
        }
        let delegate_result = match &mut self.delegate {
            Some(delegate) => delegate.get_item(item),
            None => Err(crate::error::DelegateError::key_not_found("no delegate")),
        };
        match delegate_result {
            Ok(message) => Ok(message),
            Err(error) if error.kind == DelegateErrorKind::KeyNotFound => {
                let not_available = ItemNotAvailableMessage::new(*item);
                Ok(Message::from_payload(&not_available)?)
            }
            Err(error) => Err(NodeError::Delegate(error)),
        }
    }

    /// `on_fetch_items_message(peer, fetch_items_message)`.
    pub fn on_fetch_items_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        fetch_items_message_received: &FetchItemsMessage,
    ) {
        if originating_peer.borrow().their_state != TheirConnectionState::ConnectionAccepted {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected fetch_items_message",
                false,
                None,
            );
            return;
        }

        let mut last_block_message_sent: Option<Message> = None;
        let mut reply_messages: Vec<Message> = Vec::new();

        for item_hash in &fetch_items_message_received.items_to_fetch {
            if let Ok(requested) = self.message_cache.borrow().get_message(item_hash) {
                if fetch_items_message_received.item_type == CoreMessageType::BlockMessage.value() {
                    last_block_message_sent = Some(requested.clone());
                }
                reply_messages.push(requested);
                continue;
            }

            let item_to_fetch = ItemId::new(fetch_items_message_received.item_type, *item_hash);
            let delegate_result = match &mut self.delegate {
                Some(delegate) => delegate.get_item(&item_to_fetch),
                None => Err(crate::error::DelegateError::key_not_found("no delegate")),
            };
            match delegate_result {
                Ok(requested) => {
                    if fetch_items_message_received.item_type
                        == CoreMessageType::BlockMessage.value()
                    {
                        last_block_message_sent = Some(requested.clone());
                    }
                    reply_messages.push(requested);
                }
                Err(error) if error.kind == DelegateErrorKind::KeyNotFound => {
                    reply_messages.push(
                        Message::from_payload(&ItemNotAvailableMessage::new(item_to_fetch))
                            .unwrap_or_default(),
                    );
                }
                Err(error) => {
                    self.disconnect_from_peer(
                        originating_peer,
                        "Error while fetching item",
                        true,
                        Some(error.to_exception()),
                    );
                    return;
                }
            }
        }

        // If we sent them a block, remember the last block they have seen.
        if let Some(last_block_message) = last_block_message_sent {
            if let Ok(block) = last_block_message.as_message::<BlockMessage>() {
                let block_time = match &mut self.delegate {
                    Some(delegate) => delegate.get_block_time(&block.block_id),
                    None => TimePointSec::default(),
                };
                let mut peer = originating_peer.borrow_mut();
                peer.last_block_delegate_has_seen = block.block_id;
                peer.last_block_time_delegate_has_seen = block_time;
            }
        }

        for reply in reply_messages {
            send_message_to_peer(originating_peer, reply, None);
        }
    }

    /// `on_item_not_available_message(peer, message)`.
    pub fn on_item_not_available_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        item_not_available_message_received: &ItemNotAvailableMessage,
    ) {
        let requested_item = item_not_available_message_received.requested_item;

        let regular_requested = originating_peer
            .borrow()
            .items_requested_from_peer
            .contains_key(&requested_item);
        if regular_requested {
            originating_peer
                .borrow_mut()
                .items_requested_from_peer
                .remove(&requested_item);
            originating_peer
                .borrow_mut()
                .inventory_peer_advertised_to_us
                .erase(&requested_item);
            if self.is_item_in_any_peers_inventory(&requested_item) {
                self.items_to_fetch.insert(PrioritizedItemId::new(
                    requested_item,
                    self.items_to_fetch_seq_counter,
                ));
                self.items_to_fetch_seq_counter += 1;
            }
            self.trigger_fetch_items_loop();
            return;
        }

        let sync_item_requested = originating_peer
            .borrow()
            .sync_items_requested_from_peer
            .contains(&requested_item.item_hash);
        if sync_item_requested {
            originating_peer
                .borrow_mut()
                .sync_items_requested_from_peer
                .remove(&requested_item.item_hash);
            self.active_sync_requests.remove(&requested_item.item_hash);
            let peer_needs_sync = originating_peer.borrow().peer_needs_sync_items_from_us;
            if peer_needs_sync {
                originating_peer.borrow_mut().inhibit_fetching_sync_blocks = true;
            } else {
                self.disconnect_from_peer(
                    originating_peer,
                    "You are missing a sync item you claim to have, your database is probably corrupted. Try --rebuild-index.",
                    true,
                    Some(fc_base::exception::Exception::with_message(
                        fc_base::exception::ExceptionKind::Exception,
                        "You are missing a sync item you claim to have, your database is probably corrupted. Try --rebuild-index.",
                    )),
                );
            }
            self.trigger_fetch_sync_items_loop();
            return;
        }
    }

    /// `on_item_ids_inventory_message(peer, inventory)`.
    pub fn on_item_ids_inventory_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        item_ids_inventory_message_received: &ItemIdsInventoryMessage,
    ) {
        if originating_peer.borrow().their_state != TheirConnectionState::ConnectionAccepted {
            self.disconnect_from_peer(
                originating_peer,
                "Received an unexpected item_ids_inventory_message",
                false,
                None,
            );
            return;
        }

        originating_peer.borrow_mut().clear_old_inventory();

        for item_hash in &item_ids_inventory_message_received.item_hashes_available {
            let advertised_item_id =
                ItemId::new(item_ids_inventory_message_received.item_type, *item_hash);
            let mut we_advertised_this_item_to_a_peer = false;
            let mut we_requested_this_item_from_a_peer = false;
            for peer in self.active_connections.snapshot() {
                let peer_ref = peer.borrow();
                if peer_ref
                    .inventory_advertised_to_peer
                    .contains(&advertised_item_id)
                {
                    we_advertised_this_item_to_a_peer = true;
                    break;
                }
                if peer_ref
                    .items_requested_from_peer
                    .contains_key(&advertised_item_id)
                {
                    we_requested_this_item_from_a_peer = true;
                }
            }

            if we_advertised_this_item_to_a_peer {
                continue;
            }

            // Don't let a flooding peer grow our inventory without bound.
            let is_transaction = item_ids_inventory_message_received.item_type
                == CoreMessageType::TrxMessage.value();
            if (is_transaction
                && originating_peer
                    .borrow()
                    .is_inventory_advertised_to_us_list_full_for_transactions())
                || originating_peer
                    .borrow()
                    .is_inventory_advertised_to_us_list_full()
            {
                break;
            }
            originating_peer
                .borrow_mut()
                .inventory_peer_advertised_to_us
                .insert(advertised_item_id, TimePointSec::from(TimePoint::now()));

            if we_requested_this_item_from_a_peer {
                continue;
            }
            if self.recently_failed_items.contains(&advertised_item_id) {
                continue;
            }
            match self.items_to_fetch.find(&advertised_item_id) {
                Some(existing) => {
                    let _ = existing;
                    self.items_to_fetch
                        .modify_timestamp(&advertised_item_id, TimePoint::now());
                }
                None => {
                    self.items_to_fetch.insert(PrioritizedItemId::new(
                        advertised_item_id,
                        self.items_to_fetch_seq_counter,
                    ));
                    self.items_to_fetch_seq_counter += 1;
                    self.trigger_fetch_items_loop();
                }
            }
        }
    }

    /// `on_closing_connection_message(peer, closing)`.
    pub fn on_closing_connection_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        closing_connection_message_received: &ClosingConnectionMessage,
    ) {
        originating_peer.borrow_mut().mark_they_requested_close();

        if closing_connection_message_received.closing_due_to_error {
            let endpoint = originating_peer
                .borrow()
                .get_remote_endpoint()
                .map(|endpoint| endpoint.to_string())
                .unwrap_or_default();
            let text = format!(
                "Peer {endpoint} disconnected us: {}",
                closing_connection_message_received.reason_for_closing
            );
            if let Some(delegate) = &mut self.delegate {
                delegate
                    .error_encountered(&text, closing_connection_message_received.error.as_ref());
            }
        }

        if originating_peer.borrow().we_have_requested_close {
            let _ = originating_peer.borrow_mut().close_connection();
        }
    }

    /// `on_current_time_request_message(peer, request)`.
    pub fn on_current_time_request_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        current_time_request_message_received: &CurrentTimeRequestMessage,
    ) {
        let request_received_time = TimePoint::now();
        let reply = CurrentTimeReplyMessage::new(
            current_time_request_message_received.request_sent_time,
            request_received_time,
            TimePoint::now(),
        );
        if let Ok(message) = Message::from_payload(&reply) {
            send_message_to_peer(
                originating_peer,
                message,
                Some(CURRENT_TIME_REPLY_TRANSMITTED_TIME_OFFSET),
            );
        }
    }

    /// `on_current_time_reply_message(peer, reply)`.
    pub fn on_current_time_reply_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        current_time_reply_message_received: &CurrentTimeReplyMessage,
    ) {
        let reply_received_time = TimePoint::now();
        let two = 2i64;
        let clock_offset = ((current_time_reply_message_received.request_received_time
            - current_time_reply_message_received.request_sent_time)
            + (current_time_reply_message_received.reply_transmitted_time - reply_received_time))
            .count()
            / two;
        let round_trip_delay = (reply_received_time
            - current_time_reply_message_received.request_sent_time)
            - (current_time_reply_message_received.reply_transmitted_time
                - current_time_reply_message_received.request_received_time);
        let mut peer = originating_peer.borrow_mut();
        peer.clock_offset = fc_base::time::Microseconds::new(clock_offset);
        peer.round_trip_delay = round_trip_delay;
    }

    /// `process_ordinary_message(peer, message, message_hash)`: hand an
    /// application message to the delegate and rebroadcast it.
    pub fn process_ordinary_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        message_to_process: &Message,
        message_hash: &MessageHashType,
    ) {
        let message_receive_time = TimePoint::now();
        let item = ItemId::new(message_to_process.msg_type(), *message_hash);
        let requested = originating_peer
            .borrow()
            .items_requested_from_peer
            .contains_key(&item);
        if !requested {
            self.disconnect_from_peer(
                originating_peer,
                "You sent me a message that I didn't request",
                true,
                Some(fc_base::exception::Exception::with_message(
                    fc_base::exception::ExceptionKind::Exception,
                    format!(
                        "You sent me a message that I didn't ask for, message_hash: {message_hash}"
                    ),
                )),
            );
            return;
        }
        originating_peer
            .borrow_mut()
            .items_requested_from_peer
            .remove(&item);
        if originating_peer.borrow().idle() {
            self.trigger_fetch_items_loop();
        }

        let validated = if message_to_process.msg_type() == CoreMessageType::TrxMessage.value() {
            match message_to_process.as_message::<TrxMessage>() {
                Ok(transaction_message) => match &mut self.delegate {
                    Some(delegate) => delegate.handle_transaction(&transaction_message),
                    None => Err(crate::error::DelegateError::new(
                        DelegateErrorKind::Other,
                        "no delegate",
                    )),
                },
                Err(error) => Err(crate::error::DelegateError::new(
                    DelegateErrorKind::Other,
                    error.to_string(),
                )),
            }
        } else {
            match &mut self.delegate {
                Some(delegate) => delegate.handle_message(message_to_process),
                None => Err(crate::error::DelegateError::new(
                    DelegateErrorKind::Other,
                    "no delegate",
                )),
            }
        };

        let message_validated_time = TimePoint::now();
        if let Err(error) = validated {
            if error.kind == DelegateErrorKind::Canceled {
                // The C++ rethrows a canceled exception; there is no
                // unwinding here, so the handler just stops.
                return;
            }
            // The C++ logs at debug level for the chain's common rejections
            // and at warn level for the rest; the ported DelegateError keeps
            // the kind instead of the numeric chain code.
            eprintln!(
                "client rejected message sent by peer {}: {error}",
                originating_peer
                    .borrow()
                    .get_remote_endpoint()
                    .map(|endpoint| endpoint.to_string())
                    .unwrap_or_default()
            );
            // Record it so we do not fetch the item again.
            self.recently_failed_items
                .insert(item, TimePointSec::from(TimePoint::now()));
            return;
        }

        let propagation_data = crate::message_cache::MessagePropagationData {
            received_time: message_receive_time,
            validated_time: message_validated_time,
            originating_peer: originating_peer.borrow().node_id,
        };
        self.broadcast_with_propagation(message_to_process, propagation_data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::time::Microseconds;
    use net_core::core_messages::{
        AddressInfo, BlockchainItemIdsInventoryMessage, FirewalledState,
        PeerConnectionDirection as Direction,
    };
    use net_peer::peer_connection::{
        ConnectionNegotiationStatus, OurConnectionState, TheirConnectionState,
    };

    use crate::node::test_support::{
        cross_loopback, dispatch, loopback_pair, node_and_mock, signed_hello,
    };

    fn setup_hello() -> (
        std::rc::Rc<std::cell::RefCell<NodeImpl>>,
        PeerConnectionPtr,
        PeerConnectionPtr,
        net_peer::stcp_socket::SharedSecret,
    ) {
        let (node, _mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.connect_to_p2p_network();
        }
        let (peer, server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        (node, peer, server, secret)
    }

    #[test]
    fn our_hello_user_data_carries_the_real_git_revision() {
        let (node, _mock) = node_and_mock();
        let user_data = node.borrow_mut().generate_hello_user_data().unwrap();
        let sha = user_data
            .get("fc_git_revision_sha")
            .unwrap()
            .as_string()
            .unwrap();
        assert_eq!(sha, GIT_REVISION_SHA);
        assert_eq!(sha.len(), 40);
        assert!(sha.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(sha, "0".repeat(40));
        assert_eq!(
            user_data
                .get("fc_git_revision_unix_timestamp")
                .unwrap()
                .as_uint64()
                .unwrap(),
            u64::from(GIT_REVISION_UNIX_TIMESTAMP)
        );
        assert!(
            !user_data
                .get("platform")
                .unwrap()
                .as_string()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            user_data
                .get("bitness")
                .unwrap()
                .as_uint64()
                .unwrap(),
            (std::mem::size_of::<usize>() * 8) as u64
        );
    }

    #[test]
    fn connected_peer_status_reports_revision_sha_and_age() {
        let (node, peer, _server, _secret) = setup_hello();
        {
            let mut borrowed = peer.borrow_mut();
            borrowed.fc_git_revision_sha = Some(GIT_REVISION_SHA.to_string());
            borrowed.fc_git_revision_unix_timestamp =
                Some(fc_base::time::TimePointSec::new(GIT_REVISION_UNIX_TIMESTAMP));
        }
        node.borrow_mut().move_peer_to_active_list(&peer);
        let statuses = node.borrow_mut().get_connected_peers();
        assert_eq!(statuses.len(), 1);
        let info = &statuses[0].info;
        let sha = info
            .get("fc_git_revision_sha")
            .unwrap()
            .as_string()
            .unwrap();
        assert!(sha.contains(GIT_REVISION_SHA));
        assert!(sha.contains("(same as ours)"));
        let age = info
            .get("fc_git_revision_age")
            .unwrap()
            .as_string()
            .unwrap();
        assert!(!age.is_empty());
        assert!(age.contains("(same as ours)"));
    }

    #[test]
    fn hello_revision_timestamp_reaches_the_fork_estimate_delegate() {
        let (node, mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.connect_to_p2p_network();
        }
        let (peer, _server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let mut hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        let mut user_data = fc_base::variant_object::MutableVariantObject::new();
        for entry in hello.user_data.entries() {
            user_data.set(entry.key(), entry.value().clone());
        }
        let timestamp = GIT_REVISION_UNIX_TIMESTAMP;
        user_data.set(
            "graphene_git_revision_unix_timestamp",
            Variant::Uint64(u64::from(timestamp)),
        );
        hello.user_data = user_data.into_object();
        dispatch(&node, &peer, &hello);
        assert_eq!(mock.borrow().fork_estimate_timestamps, vec![timestamp]);
        assert_eq!(peer.borrow().last_known_fork_block_number, 0);
    }

    #[test]
    fn valid_hello_is_accepted() {
        let (node, peer, _server, secret) = setup_hello();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionAccepted
        );
    }

    #[test]
    fn hello_with_a_bad_signature_is_rejected() {
        let (node, peer, _server, secret) = setup_hello();
        let chain_id = node.borrow().chain_id;
        let mut hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        hello.signed_shared_secret = fc_crypto::ecc::CompactSignature::default();
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_from_a_different_chain_is_rejected() {
        let (node, peer, _server, secret) = setup_hello();
        let other_chain = protocol::types::hash_types::Sha256::hash(b"other");
        let hello = signed_hello(&node, secret, other_chain, NodeId::new([9u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_from_self_is_rejected() {
        let (node, peer, _server, secret) = setup_hello();
        let chain_id = node.borrow().chain_id;
        let own_id = node.borrow().node_id;
        let hello = signed_hello(&node, secret, chain_id, own_id, None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_with_a_null_node_id_is_disconnected() {
        let (node, peer, _server, secret) = setup_hello();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::default(), None);
        dispatch(&node, &peer, &hello);
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_from_a_client_that_cannot_follow_a_fork_is_rejected() {
        let (node, mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.hard_fork_block_numbers = vec![10];
        }
        let head = ItemHash::from_bytes([7u8; 20]);
        {
            let mut state = mock.borrow_mut();
            state.head_block_id = head;
            state.block_numbers.insert(head, 20);
        }
        let (peer, _server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), Some(9));
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_without_inbound_port_marks_the_peer_firewalled() {
        let (node, _mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.connect_to_p2p_network();
        }
        let (_client, accepted) = loopback_pair(&node);
        let secret = accepted.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        dispatch(&node, &accepted, &hello);
        assert_eq!(
            accepted.borrow().their_state,
            TheirConnectionState::ConnectionAccepted
        );
        assert_eq!(accepted.borrow().is_firewalled, FirewalledState::Firewalled);
    }

    #[test]
    fn hello_is_rejected_before_the_connection_loop_starts() {
        // The C++ `is_accepting_new_connections` treats an invalid loop
        // future as canceled, so a node that never connected accepts nothing.
        let (node, _mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
        }
        let (peer, _server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
    }

    #[test]
    fn hello_from_an_already_connected_node_is_rejected() {
        let (node, _mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
        }
        let (peer, _server) = loopback_pair(&node);
        let remote = peer.borrow().get_remote_endpoint().unwrap();
        let existing = crate::node::test_support::detached_peer(&node);
        {
            let mut existing_ref = existing.borrow_mut();
            existing_ref.node_public_key = node.borrow().node_public_key;
            existing_ref.node_id = NodeId::new([8u8; 33]);
            existing_ref.negotiation_status = ConnectionNegotiationStatus::NegotiationComplete;
        }
        node.borrow_mut()
            .active_connections
            .insert(existing.clone());

        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([8u8; 33]), None);
        dispatch(&node, &peer, &hello);

        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
        assert!(
            existing
                .borrow()
                .additional_inbound_endpoints
                .contains(&remote)
        );
    }

    #[test]
    fn hello_from_a_blocked_node_is_rejected_without_disconnect() {
        let (node, _mock) = node_and_mock();
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.set_allowed_peers(&[NodeId::new([1u8; 33])]);
        }
        let (peer, _server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([2u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
        assert!(!node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn hello_from_an_allowed_node_is_accepted() {
        let (node, _mock) = node_and_mock();
        let allowed = NodeId::new([1u8; 33]);
        {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey([4u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.set_allowed_peers(&[allowed]);
            this.connect_to_p2p_network();
        }
        let (peer, _server) = loopback_pair(&node);
        let secret = peer.borrow().get_shared_secret();
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, allowed, None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionAccepted
        );
    }

    #[test]
    fn hello_is_still_handled_once_we_asked_to_close() {
        // The C++ gate lets hello and closing messages through even after a
        // close request, so that we can learn more about the peer.
        let (node, peer, _server, secret) = setup_hello();
        peer.borrow_mut().we_have_requested_close = true;
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert_eq!(
            peer.borrow().their_state,
            TheirConnectionState::ConnectionAccepted
        );
    }

    #[test]
    fn other_messages_are_ignored_once_we_asked_to_close() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().we_have_requested_close = true;
        assert_eq!(peer.borrow().our_state, OurConnectionState::JustConnected);
        dispatch(&node, &peer, &ConnectionAcceptedMessage);
        assert_eq!(peer.borrow().our_state, OurConnectionState::JustConnected);
    }

    #[test]
    fn connection_accepted_moves_to_the_next_handshake_step() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        assert_eq!(peer.borrow().our_state, OurConnectionState::JustConnected);
        dispatch(&node, &peer, &ConnectionAcceptedMessage);
        assert_eq!(
            peer.borrow().our_state,
            OurConnectionState::ConnectionAccepted
        );
        assert_eq!(
            peer.borrow().negotiation_status,
            ConnectionNegotiationStatus::PeerConnectionAccepted
        );
        assert!(peer.borrow().expecting_address_message);
    }

    #[test]
    fn connection_rejected_on_a_fatal_reason_closes_the_peer() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        let rejected = ConnectionRejectedMessage::new(
            "remote".to_string(),
            106,
            Endpoint::from_string("127.0.0.1:1").unwrap(),
            RejectionReasonCode::DifferentChain,
            "wrong chain".to_string(),
        );
        dispatch(&node, &peer, &rejected);
        assert_eq!(
            peer.borrow().our_state,
            OurConnectionState::ConnectionRejected
        );
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn address_message_merges_new_peers() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        peer.borrow_mut().expecting_address_message = true;
        let endpoint = Endpoint::from_string("10.1.2.3:4567").unwrap();
        let addresses = AddressMessage {
            addresses: vec![AddressInfo::new(
                endpoint,
                TimePointSec::new(100),
                Microseconds::default(),
                NodeId::new([3u8; 33]),
                Direction::Inbound,
                FirewalledState::NotFirewalled,
            )],
        };
        dispatch(&node, &peer, &addresses);
        assert!(!peer.borrow().expecting_address_message);
        assert!(
            node.borrow()
                .potential_peer_db
                .lookup_entry_for_endpoint(endpoint)
                .is_some()
        );
    }

    #[test]
    fn unexpected_address_message_is_ignored() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        let endpoint = Endpoint::from_string("10.1.2.3:4567").unwrap();
        let addresses = AddressMessage {
            addresses: vec![AddressInfo::new(
                endpoint,
                TimePointSec::new(100),
                Microseconds::default(),
                NodeId::new([3u8; 33]),
                Direction::Inbound,
                FirewalledState::NotFirewalled,
            )],
        };
        dispatch(&node, &peer, &addresses);
        assert!(
            node.borrow()
                .potential_peer_db
                .lookup_entry_for_endpoint(endpoint)
                .is_none()
        );
    }

    /// `p2p_node_tests/address_request_without_hello`: an address request
    /// before the hello handshake disconnects the peer, and a repeat is
    /// ignored (the closing gate).
    #[test]
    fn address_request_before_hello_disconnects_the_peer() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        assert_eq!(peer.borrow().their_state, TheirConnectionState::JustConnected);

        let request = AddressRequestMessage::default();
        dispatch(&node, &peer, &request);
        assert!(node.borrow().closing_connections.contains(&peer));
        assert!(peer.borrow().we_have_requested_close);

        // The second request changes nothing: the peer is not moved again
        // and no new closing message is built.
        dispatch(&node, &peer, &request);
        assert_eq!(node.borrow().closing_connections.len(), 1);
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    /// `p2p_node_tests/hello_unexpected`: a hello after the handshake has
    /// completed disconnects the peer.
    #[test]
    fn hello_after_the_handshake_is_unexpected() {
        let (node, peer, _server, secret) = setup_hello();
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        let chain_id = node.borrow().chain_id;
        let hello = signed_hello(&node, secret, chain_id, NodeId::new([9u8; 33]), None);
        dispatch(&node, &peer, &hello);
        assert!(node.borrow().closing_connections.contains(&peer));
        assert!(peer.borrow().we_have_requested_close);
    }

    #[test]
    fn current_time_reply_updates_offset_and_delay() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        let reply = CurrentTimeReplyMessage::new(
            TimePoint::new(Microseconds::new(1_000_000)),
            TimePoint::new(Microseconds::new(1_100_000)),
            TimePoint::new(Microseconds::new(1_200_000)),
        );
        let before = TimePoint::now();
        dispatch(&node, &peer, &reply);
        let after = TimePoint::now();
        let peer = peer.borrow();
        // offset = ((received - sent) + (transmitted - now)) / 2
        assert!(peer.clock_offset.count() < 0);
        // rtt = (now - sent) - (transmitted - received)
        assert!(
            peer.round_trip_delay.count()
                >= (before - TimePoint::new(Microseconds::new(1_000_000))).count() - 100_000
        );
        assert!(
            peer.round_trip_delay.count()
                <= (after - TimePoint::new(Microseconds::new(1_000_000))).count() - 100_000 + 1
        );
    }

    #[test]
    fn ordinary_message_is_handled_and_rebroadcast() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        let message = Message::with_data(1234, vec![1, 2, 3]);
        let hash = message.id();
        peer.borrow_mut()
            .items_requested_from_peer
            .insert(ItemId::new(1234, hash), TimePoint::now());

        node.borrow_mut().on_message(&peer, &message);

        assert_eq!(mock.borrow().messages, vec![message]);
        assert!(
            node.borrow()
                .new_inventory
                .iter()
                .any(|item| *item == ItemId::new(1234, hash))
        );
        assert!(node.borrow().message_cache.borrow().get_message(&hash).is_ok());
        assert!(node.borrow().advertise_inventory_triggered);
    }

    #[test]
    fn requested_transaction_reaches_the_delegate() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        let trx = TrxMessage::new(protocol::core::transaction::SignedTransaction::default());
        let message = Message::from_payload(&trx).unwrap();
        peer.borrow_mut().items_requested_from_peer.insert(
            ItemId::new(CoreMessageType::TrxMessage.value(), message.id()),
            TimePoint::now(),
        );

        node.borrow_mut().on_message(&peer, &message);

        assert_eq!(mock.borrow().transactions.len(), 1);
        assert!(node.borrow().new_inventory.iter().any(|queued| {
            *queued == ItemId::new(CoreMessageType::TrxMessage.value(), message.id())
        }));
    }

    #[test]
    fn unrequested_ordinary_message_disconnects() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        let message = Message::with_data(1234, vec![1, 2, 3]);
        node.borrow_mut().on_message(&peer, &message);
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn rejected_ordinary_message_is_remembered_as_failed() {
        let (node, mock) = node_and_mock();
        mock.borrow_mut().handle_message_error =
            Some(crate::error::DelegateError::rejected("bad message"));
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        let message = Message::with_data(1234, vec![1, 2, 3]);
        let item = ItemId::new(1234, message.id());
        peer.borrow_mut()
            .items_requested_from_peer
            .insert(item, TimePoint::now());

        node.borrow_mut().on_message(&peer, &message);

        assert!(node.borrow().recently_failed_items.contains(&item));
        assert!(node.borrow().new_inventory.is_empty());
    }

    #[test]
    fn malformed_payload_disconnects() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        let malformed = Message::with_data(CoreMessageType::HelloMessage.value(), vec![1, 2]);
        node.borrow_mut().on_message(&peer, &malformed);
        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn fetch_items_serves_cache_and_delegate() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        let cached = Message::with_data(1234, vec![7; 4]);
        let cached_hash = cached.id();
        node.borrow_mut().message_cache.borrow_mut().cache_message(
            cached.clone(),
            cached_hash,
            crate::message_cache::MessagePropagationData::default(),
            ItemHash::default(),
        );
        let delegate_item = Message::with_data(1234, vec![8; 4]);
        let delegate_id = ItemId::new(1234, delegate_item.id());
        mock.borrow_mut()
            .items
            .insert(delegate_id, delegate_item.clone());

        let fetch = FetchItemsMessage::new(
            1234,
            vec![
                cached_hash,
                delegate_id.item_hash,
                ItemHash::from_bytes([1; 20]),
            ],
        );
        dispatch(&node, &peer, &fetch);

        // One cached reply, one delegate reply and one item_not_available are
        // queued on the peer; read them on the other end.
        let (_client, server) = (peer, _server);
        let mut received = Vec::new();
        for _ in 0..3 {
            server.borrow_mut().read_and_dispatch_message().unwrap();
            received.extend(crate::node::test_support::pop_inbox_messages(&node));
        }
        assert_eq!(received.len(), 3);
        assert_eq!(received[0], cached);
        assert_eq!(received[1], delegate_item);
        assert_eq!(
            received[2]
                .as_message::<ItemNotAvailableMessage>()
                .unwrap()
                .requested_item,
            ItemId::new(1234, ItemHash::from_bytes([1; 20]))
        );
    }

    #[test]
    fn fetch_blockchain_item_ids_replies_with_available_ids() {
        let (node, mock) = node_and_mock();
        {
            let mut state = mock.borrow_mut();
            state.block_ids = vec![ItemHash::from_bytes([1; 20]), ItemHash::from_bytes([2; 20])];
            state.block_ids_remaining = 7;
        }
        let (peer, server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        let request = FetchBlockchainItemIdsMessage::new(
            CoreMessageType::BlockMessage.value(),
            vec![ItemHash::from_bytes([1; 20])],
        );
        dispatch(&node, &peer, &request);

        server.borrow_mut().read_and_dispatch_message().unwrap();
        let messages = crate::node::test_support::pop_inbox_messages(&node);
        assert_eq!(messages.len(), 1);
        let reply = messages[0]
            .as_message::<BlockchainItemIdsInventoryMessage>()
            .unwrap();
        assert_eq!(reply.total_remaining_item_count, 7);
        assert_eq!(reply.item_type, CoreMessageType::BlockMessage.value());
        assert_eq!(reply.item_hashes_available.len(), 2);
    }

    #[test]
    fn two_nodes_complete_the_hello_handshake_over_loopback() {
        let (node_a, _mock_a) = node_and_mock();
        let (node_b, _mock_b) = node_and_mock();
        for (node, key) in [(&node_a, [4u8; 32]), (&node_b, [5u8; 32])] {
            let mut this = node.borrow_mut();
            this.node_configuration.private_key = crate::node::PrivateKey(key);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.connect_to_p2p_network();
        }
        let (client, accepted) = cross_loopback(&node_a, &node_b);
        node_a
            .borrow_mut()
            .handshaking_connections
            .insert(client.clone());
        node_b
            .borrow_mut()
            .handshaking_connections
            .insert(accepted.clone());

        node_a.borrow_mut().send_hello_message(&client).unwrap();
        accepted.borrow_mut().read_and_dispatch_message().unwrap();
        node_b.borrow_mut().process_events(); // hello -> connection_accepted
        client.borrow_mut().read_and_dispatch_message().unwrap();
        node_a.borrow_mut().process_events(); // accepted -> address request
        accepted.borrow_mut().read_and_dispatch_message().unwrap();
        node_b.borrow_mut().process_events(); // address request -> address reply
        client.borrow_mut().read_and_dispatch_message().unwrap();
        node_a.borrow_mut().process_events(); // address -> active + sync request

        eprintln!(
            "A client: our={:?} their={:?} neg={:?} handshaking={} active={}",
            client.borrow().our_state,
            client.borrow().their_state,
            client.borrow().negotiation_status,
            node_a.borrow().handshaking_connections.contains(&client),
            node_a.borrow().active_connections.contains(&client)
        );
        eprintln!(
            "B accepted: our={:?} their={:?} neg={:?} handshaking={} active={}",
            accepted.borrow().our_state,
            accepted.borrow().their_state,
            accepted.borrow().negotiation_status,
            node_b.borrow().handshaking_connections.contains(&accepted),
            node_b.borrow().active_connections.contains(&accepted)
        );
        assert!(node_a.borrow().active_connections.contains(&client));
        assert!(node_b.borrow().handshaking_connections.contains(&accepted));

        // The new active peer gets a time request and a block-id request.
        accepted.borrow_mut().read_and_dispatch_message().unwrap();
        node_b.borrow_mut().process_events();
        accepted.borrow_mut().read_and_dispatch_message().unwrap();
        node_b.borrow_mut().process_events();

        assert!(node_b.borrow().active_connections.contains(&accepted));
        assert!(!accepted.borrow().peer_needs_sync_items_from_us);
    }

    #[test]
    fn get_message_for_item_falls_back_to_not_available() {
        let (node, _mock) = node_and_mock();
        let item = ItemId::new(1001, ItemHash::from_bytes([2; 20]));
        let message = node.borrow_mut().get_message_for_item(&item).unwrap();
        let not_available = message.as_message::<ItemNotAvailableMessage>().unwrap();
        assert_eq!(not_available.requested_item, item);
    }
}
