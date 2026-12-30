//! The node's connection lifecycle and its background loops.
//!
//! This is `node.cpp`'s peer management: accepting and initiating
//! connections, the hello exchange, disconnecting, the peer database updates,
//! the connect/keepalive/timeout loop, seed node resolution, listening,
//! bandwidth accounting and the public facade methods that do not belong to
//! message handling.
//!
//! The C++ runs all of this on one `fc::thread` and lets each loop yield on
//! its promises. Here every loop is a `*_once` method that performs one
//! iteration without waiting; a driver calls them at whatever cadence it
//! wants, and checks the [`NodeLoopControls`] stop flags. See the crate docs
//! for the full mapping.

use crate::delegate::NodeDelegate;
use std::fmt::Write as FmtWrite;
use std::path::Path;
use std::time::Duration;

use fc_base::time::{TimePoint, TimePointSec, hours, minutes, seconds};
use fc_base::variant::{ToVariant, Variant};
use fc_base::variant_object::VariantObject;
use fc_io::json;
use net_core::config::{DEFAULT_P2P_PORT, MAX_NESTED_OBJECTS};
use net_core::core_messages::{
    AddressRequestMessage, ClosingConnectionMessage, CurrentTimeRequestMessage, HelloMessage,
    NodeId,
};
use net_core::message::Message;
use net_peer::message_oriented_connection::ConnectionError;
use net_peer::peer_connection::{PeerConnectionError, TheirConnectionState};
use net_peer::peer_database::PotentialPeerLastConnectionDisposition;
use platform_crypto::sha256::Sha256;
use platform_net::ip::{Address, Endpoint};
use platform_net::rate_limiting::now_micros;
use platform_net::resolve::resolve;
use platform_thread::parallel::WorkerPool;
use std::sync::Arc;

use crate::address::{AllAddressBuilder, ExcludeAddressBuilder, ListAddressBuilder};
use crate::error::NodeError;
use crate::inventory::PrioritizedItemId;
use crate::message_cache::MessagePropagationData;
use crate::node::{
    GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP, NODE_CONFIGURATION_FILENAME, NodeImpl,
    NodeLoopControls, POTENTIAL_PEER_DATABASE_FILENAME, PrivateKey,
};
use crate::peer::PeerConnectionPtr;

impl NodeImpl {
    // -----------------------------------------------------------------
    // Configuration
    // -----------------------------------------------------------------

    /// `save_node_configuration()`.
    ///
    /// The C++ logs a write failure instead of throwing; the error is
    /// returned here so a caller can log it.
    pub fn save_node_configuration(&self) -> Result<(), NodeError> {
        let Some(directory) = &self.node_configuration_directory else {
            return Ok(());
        };
        if !directory.exists() {
            std::fs::create_dir_all(directory)?;
        }
        let filename = directory.join(NODE_CONFIGURATION_FILENAME);
        json::save_value_to_file(
            &self.node_configuration,
            &filename,
            true,
            fc_base::variant::OutputFormatting::StringifyLargeIntsAndDoubles,
            MAX_NESTED_OBJECTS,
        )?;
        Ok(())
    }

    /// `load_configuration(configuration_directory)`.
    ///
    /// A malformed node configuration file is logged and replaced by the
    /// defaults, as in the C++; a failure to open the peer database is
    /// returned.
    pub fn load_configuration(&mut self, configuration_directory: &Path) -> Result<(), NodeError> {
        self.node_configuration_directory = Some(configuration_directory.to_path_buf());
        let configuration_file_name = configuration_directory.join(NODE_CONFIGURATION_FILENAME);
        let mut node_configuration_loaded = false;
        if configuration_file_name.exists() {
            match json::from_file_as::<crate::node::NodeConfiguration>(
                &configuration_file_name,
                json::ParseType::Legacy,
                MAX_NESTED_OBJECTS,
            ) {
                Ok(mut configuration) => {
                    if configuration.private_key.is_empty() {
                        configuration.private_key = PrivateKey::generate()?;
                    }
                    self.node_configuration = configuration;
                    node_configuration_loaded = true;
                }
                Err(error) => {
                    eprintln!(
                        "unable to read node configuration file {}: {error}",
                        configuration_file_name.display()
                    );
                }
            }
        }

        if !node_configuration_loaded {
            self.node_configuration = crate::node::NodeConfiguration::new();
            self.node_configuration
                .listen_endpoint
                .set_port(DEFAULT_P2P_PORT);
            self.node_configuration.private_key = PrivateKey::generate()?;
            if let Err(error) = self.save_node_configuration() {
                eprintln!("error writing node configuration: {error}");
            }
        }

        self.node_public_key = self
            .node_configuration
            .private_key
            .public_key()
            .ok_or_else(|| NodeError::Other("the node's private key is invalid".to_string()))?;

        let potential_peer_database_file_name =
            configuration_directory.join(POTENTIAL_PEER_DATABASE_FILENAME);
        self.potential_peer_db
            .open(&potential_peer_database_file_name);

        // Push back the attempt time on every loaded peer so the retry delay
        // does not hold at startup.
        let records: Vec<_> = self.potential_peer_db.iter().cloned().collect();
        for mut record in records {
            let retry_cutoff = TimePointSec::from(
                TimePoint::now() - seconds(i64::from(self.peer_connection_retry_timeout)),
            );
            record.last_connection_attempt_time =
                record.last_connection_attempt_time.min(retry_cutoff);
            self.potential_peer_db.update_entry(record);
        }
        self.trigger_p2p_network_connect_loop();
        Ok(())
    }

    /// `set_listen_endpoint(ep, wait_if_not_available)`.
    pub fn set_listen_endpoint(&mut self, endpoint: Endpoint, wait_if_not_available: bool) {
        self.node_configuration.listen_endpoint = endpoint;
        self.node_configuration.wait_if_endpoint_is_busy = wait_if_not_available;
        if let Err(error) = self.save_node_configuration() {
            eprintln!("error writing node configuration: {error}");
        }
    }

    /// `set_inbound_endpoint(ep)`.
    pub fn set_inbound_endpoint(&mut self, endpoint: Endpoint) {
        self.node_configuration.inbound_endpoint = Some(endpoint);
        if let Err(error) = self.save_node_configuration() {
            eprintln!("error writing node configuration: {error}");
        }
    }

    /// `set_accept_incoming_connections(accept)`.
    pub fn set_accept_incoming_connections(&mut self, accept: bool) {
        self.node_configuration.accept_incoming_connections = accept;
        if let Err(error) = self.save_node_configuration() {
            eprintln!("error writing node configuration: {error}");
        }
    }

    /// `set_connect_to_new_peers(connect)`.
    pub fn set_connect_to_new_peers(&mut self, connect: bool) {
        self.node_configuration.connect_to_new_peers = connect;
        if let Err(error) = self.save_node_configuration() {
            eprintln!("error writing node configuration: {error}");
        }
    }

    /// `set_advertise_algorithm(algo, advertise_or_exclude_list)`.
    pub fn set_advertise_algorithm(
        &mut self,
        algo: &str,
        advertise_or_exclude_list: &[String],
    ) -> Result<(), NodeError> {
        self.address_builder = match algo {
            "exclude_list" => Some(Box::new(ExcludeAddressBuilder::new(
                advertise_or_exclude_list,
            )?)),
            "list" => Some(Box::new(ListAddressBuilder::new(
                advertise_or_exclude_list,
            )?)),
            "nothing" => None,
            _ => Some(Box::new(AllAddressBuilder)),
        };
        Ok(())
    }

    // -----------------------------------------------------------------
    // Peer database helpers
    // -----------------------------------------------------------------

    /// Greatly delay the next connection to an endpoint (used when a peer is
    /// on another chain or is ourselves).
    pub fn greatly_delay_next_conn_to(&mut self, endpoint: Endpoint) {
        if let Some(mut record) = self.potential_peer_db.lookup_entry_for_endpoint(endpoint) {
            record.last_connection_disposition =
                PotentialPeerLastConnectionDisposition::LastConnectionRejected;
            record.last_connection_attempt_time = TimePointSec::from(TimePoint::now());
            // 120 failed attempts * 30 seconds = one hour.
            const FAILED_ATTEMPTS_TO_ADD: u32 = 120;
            record.number_of_failed_connection_attempts = record
                .number_of_failed_connection_attempts
                .saturating_add(FAILED_ATTEMPTS_TO_ADD);
            self.potential_peer_db.update_entry(record);
        }
    }

    /// Save a successfully connected endpoint to the peer database.
    pub fn save_successful_address(&mut self, endpoint: Endpoint) {
        let mut record = self
            .potential_peer_db
            .lookup_or_create_entry_for_ep(endpoint);
        record.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionSucceeded;
        record.last_connection_attempt_time = TimePointSec::from(TimePoint::now());
        record.number_of_failed_connection_attempts /= 2;
        record.last_seen_time = TimePointSec::from(TimePoint::now());
        self.potential_peer_db.update_entry(record);
    }

    /// Mark a connected peer's inbound endpoint as seen now.
    pub fn update_address_seen_time(&mut self, active_peer: &PeerConnectionPtr) {
        let inbound_endpoint = active_peer.borrow().get_endpoint_for_connecting();
        if let Some(endpoint) = inbound_endpoint {
            if endpoint.port() != 0 {
                if let Some(mut record) = self.potential_peer_db.lookup_entry_for_endpoint(endpoint)
                {
                    record.last_seen_time = TimePointSec::from(TimePoint::now());
                    self.potential_peer_db.update_entry(record);
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Peer lists and lookup
    // -----------------------------------------------------------------

    /// `move_peer_to_active_list(peer)`.
    pub fn move_peer_to_active_list(&mut self, peer: &PeerConnectionPtr) {
        self.active_connections.insert(peer.clone());
        self.handshaking_connections.erase(peer);
        self.closing_connections.erase(peer);
        self.terminating_connections.erase(peer);
    }

    /// `move_peer_to_closing_list(peer)`.
    pub fn move_peer_to_closing_list(&mut self, peer: &PeerConnectionPtr) {
        self.active_connections.erase(peer);
        self.handshaking_connections.erase(peer);
        self.closing_connections.insert(peer.clone());
        self.terminating_connections.erase(peer);
    }

    /// `move_peer_to_terminating_list(peer)`.
    pub fn move_peer_to_terminating_list(&mut self, peer: &PeerConnectionPtr) {
        self.active_connections.erase(peer);
        self.handshaking_connections.erase(peer);
        self.closing_connections.erase(peer);
        self.terminating_connections.insert(peer.clone());
    }

    /// `get_number_of_connections()`: handshaking plus active.
    pub fn get_number_of_connections(&self) -> u32 {
        (self.handshaking_connections.len() + self.active_connections.len()) as u32
    }

    /// `is_accepting_new_connections()`.
    ///
    /// The C++ checks `!_p2p_network_connect_loop_done.canceled()`, and an
    /// invalid future counts as canceled: before [`connect_to_p2p_network`]
    /// the node accepts nothing. `loops_started` keeps that state.
    pub fn is_accepting_new_connections(&self) -> bool {
        self.loops_started
            && !self.loops.p2p_network_connect_loop_done
            && self.get_number_of_connections() <= self.maximum_number_of_connections
    }

    /// `is_wanting_new_connections()`.
    pub fn is_wanting_new_connections(&self) -> bool {
        self.loops_started
            && !self.loops.p2p_network_connect_loop_done
            && self.get_number_of_connections() < self.desired_number_of_connections
    }

    /// `get_peer_by_node_id(node_id)`.
    pub fn get_peer_by_node_id(&self, node_id: &NodeId) -> Option<PeerConnectionPtr> {
        for peer in self.active_connections.snapshot() {
            if peer.borrow().node_id == *node_id {
                return Some(peer);
            }
        }
        for peer in self.handshaking_connections.snapshot() {
            if peer.borrow().node_id == *node_id {
                return Some(peer);
            }
        }
        None
    }

    /// `get_active_conn_for_endpoint(remote_endpoint)`.
    pub fn get_active_conn_for_endpoint(
        &self,
        remote_endpoint: Endpoint,
    ) -> Option<PeerConnectionPtr> {
        for peer in self.active_connections.snapshot() {
            let borrowed = peer.borrow();
            if borrowed.direction == net_core::core_messages::PeerConnectionDirection::Outbound
                && borrowed.get_remote_endpoint() == Some(remote_endpoint)
            {
                return Some(peer.clone());
            }
            if borrowed
                .additional_inbound_endpoints
                .contains(&remote_endpoint)
            {
                return Some(peer.clone());
            }
        }
        None
    }

    /// `get_connection_for_endpoint(remote_endpoint)`: active or handshaking.
    pub fn get_connection_for_endpoint(
        &self,
        remote_endpoint: Endpoint,
    ) -> Option<PeerConnectionPtr> {
        if let Some(active) = self.get_active_conn_for_endpoint(remote_endpoint) {
            return Some(active);
        }
        for peer in self.handshaking_connections.snapshot() {
            let borrowed = peer.borrow();
            if borrowed.get_remote_endpoint() == Some(remote_endpoint)
                || borrowed
                    .additional_inbound_endpoints
                    .contains(&remote_endpoint)
            {
                return Some(peer.clone());
            }
        }
        None
    }

    /// `is_connected_to_endpoint(remote_endpoint)`.
    pub fn is_connected_to_endpoint(&self, remote_endpoint: Endpoint) -> bool {
        self.get_connection_for_endpoint(remote_endpoint).is_some()
    }

    // -----------------------------------------------------------------
    // Establishing connections
    // -----------------------------------------------------------------

    /// Flush queued messages and read incoming ones on active connections,
    /// without blocking, for cooperative P2P drivers.
    pub fn step_coop_active(&mut self) {
        for peer in self.active_connections.snapshot() {
            let _ = { peer.borrow_mut().send_queued_messages_task() };
            let _ = { peer.borrow_mut().read_and_dispatch_message_try() };
        }
    }

    /// Advance every in-progress cooperative ECDH handshake one step. Sends
    /// the hello message once a handshake finishes, without blocking.
    pub fn step_coop_handshakes(&mut self) {
        let peers: Vec<_> = self.handshaking_connections.iter().cloned().collect();
        for peer in peers {
            let result = peer.borrow_mut().step_coop_handshake();
            match result {
                Ok(false) => {
                    if peer.borrow().get_shared_secret() == [0u8; 64] {
                        continue;
                    }
                    let _ = { peer.borrow_mut().send_queued_messages_task() };
                    let _ = { peer.borrow_mut().read_and_dispatch_message_try() };
                }
                Ok(true) => {
                    if let Err(error) = self.send_hello_message(&peer) {
                        self.disconnect_from_peer(
                            &peer,
                            "failed to send hello message",
                            true,
                            Some(fc_base::exception::Exception::with_message(fc_base::exception::ExceptionKind::Assert, error.to_string())),
                        );
                    } else {
                        let _ = { peer.borrow_mut().send_queued_messages_task() };
                        let _ = { peer.borrow_mut().read_and_dispatch_message_try() };
                    }
                }
                Err(error) => {
                    if is_would_block(&error) {
                        continue;
                    }
                    self.disconnect_from_peer(
                        &peer,
                        "cooperative handshake failed",
                        true,
                        Some(fc_base::exception::Exception::with_message(fc_base::exception::ExceptionKind::Assert, error.to_string())),
                    );
                }
            }
        }
    }

    /// One iteration of the C++ accept loop: accept a TCP connection, run the
    /// transport handshake and send our hello.
    ///
    /// The C++ accept ran in its own fiber; this call blocks until a peer
    /// connects, like a blocking `accept`. A non-blocking listener surfaces
    /// `WouldBlock` as `Ok(None)`.
    pub fn accept_once(&mut self) -> Result<Option<PeerConnectionPtr>, NodeError> {
        let new_peer = self.make_peer();
        let coop = self.shared_secret_override.is_none();
        let accept_result = match self.shared_secret_override {
            Some(secret) => new_peer
                .borrow_mut()
                .accept_connection_with_shared_secret(&mut self.tcp_server, secret),
            None => new_peer
                .borrow_mut()
                .start_coop_handshake_inbound(&mut self.tcp_server),
        };
        match accept_result {
            Ok(()) => {}
            Err(error) => {
                if is_would_block(&error) {
                    return Ok(None);
                }
                return Err(NodeError::from(error));
            }
        }
        if self.node_is_shutting_down {
            return Ok(None);
        }
        new_peer.borrow_mut().connection_initiation_time = TimePoint::now();
        self.handshaking_connections.insert(new_peer.clone());
        // `make_peer` already installed the rate-limiter hooks before accept.
        if coop {
            let socket_remote = new_peer.borrow().socket_remote_endpoint();
            new_peer.borrow_mut().set_remote_endpoint(socket_remote);
            return Ok(Some(new_peer));
        }
        if let Err(error) = self.send_hello_message(&new_peer) {
            self.disconnect_from_peer(
                &new_peer,
                "failed to send hello message",
                true,
                Some(fc_base::exception::Exception::with_message(fc_base::exception::ExceptionKind::Assert, error.to_string())),
            );
            return Ok(None);
        }
        Ok(Some(new_peer))
    }

    /// `accept_loop()`: accept connections until the loop is asked to stop.
    ///
    /// Blocks like the C++ fiber while no connection is pending; a
    /// non-blocking listener's `WouldBlock` ends this iteration.
    pub fn accept_loop(&mut self) -> Result<(), NodeError> {
        while !self.loops.accept_loop_done {
            if self.accept_once()?.is_none() {
                break;
            }
        }
        Ok(())
    }

    /// `accept_connection_task(new_peer)`: the handshake is done by
    /// [`NodeImpl::accept_once`] in this port, so this only sends the hello.
    pub fn accept_connection_task(
        &mut self,
        new_peer: &PeerConnectionPtr,
    ) -> Result<(), NodeError> {
        self.send_hello_message(new_peer)
    }

    /// `send_hello_message(peer)`.
    pub fn send_hello_message(&mut self, peer: &PeerConnectionPtr) -> Result<(), NodeError> {
        peer.borrow_mut().mark_hello_sent();

        let shared_secret = peer.borrow().get_shared_secret();
        let shared_secret_digest = Sha256::digest(&shared_secret);
        let signature = self
            .node_configuration
            .private_key
            .sign_compact(&shared_secret_digest)
            .ok_or_else(|| NodeError::Other("the node's private key is invalid".to_string()))?;

        // In the hello message we send our inbound address and port and the
        // outbound port. If we don't accept incoming connections, we send
        // nothing.
        let mut inbound_address = Address::default();
        let mut inbound_port = 0u16;
        let mut outbound_port = 0u16;
        if self.node_configuration.accept_incoming_connections {
            let local_endpoint = peer.borrow().get_local_endpoint()?;
            inbound_address = local_endpoint.address();
            inbound_port = self.actual_listening_endpoint.port();
            outbound_port = local_endpoint.port();
            if let Some(inbound_endpoint) = self.node_configuration.inbound_endpoint {
                if inbound_endpoint.address() != Address::default() {
                    inbound_address = inbound_endpoint.address();
                }
                inbound_port = inbound_endpoint.port();
            }
        }

        let hello = HelloMessage::new(
            self.user_agent_string.clone(),
            net_core::config::NET_PROTOCOL_VERSION,
            inbound_address,
            inbound_port,
            outbound_port,
            self.node_public_key,
            signature,
            self.chain_id,
            self.generate_hello_user_data()?,
        );
        let message = Message::from_payload(&hello)?;
        peer.borrow_mut().send_message(message, None)?;
        Ok(())
    }

    /// `initiate_connect_to(new_peer)`: register the peer and connect.
    pub fn initiate_connect_to(&mut self, new_peer: PeerConnectionPtr) -> Result<(), NodeError> {
        // The C++ `initiate_connect_to` opens the socket and sets
        // SO_REUSEADDR here before connect; `make_peer` already installed the
        // rate-limiter hooks.
        {
            let mut peer = new_peer.borrow_mut();
            let socket = peer.get_socket_mut().get_socket_mut();
            socket.open()?;
            socket.set_reuse_address(true)?;
        }
        new_peer.borrow_mut().connection_initiation_time = TimePoint::now();
        self.handshaking_connections.insert(new_peer.clone());
        if self.node_is_shutting_down {
            return Ok(());
        }
        let remote_endpoint = new_peer
            .borrow()
            .get_remote_endpoint()
            .ok_or_else(|| NodeError::Other("connect_to without a remote endpoint".to_string()))?;
        self.connect_to_task(new_peer, remote_endpoint)
    }

    /// `connect_to_task(new_peer, remote_endpoint)`: connect, record the
    /// attempt in the peer database, and send the hello.
    pub fn connect_to_task(
        &mut self,
        new_peer: PeerConnectionPtr,
        remote_endpoint: Endpoint,
    ) -> Result<(), NodeError> {
        let mut updated_peer_record = self
            .potential_peer_db
            .lookup_or_create_entry_for_ep(remote_endpoint);
        updated_peer_record.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionFailed;
        updated_peer_record.last_connection_attempt_time = TimePointSec::from(TimePoint::now());
        self.potential_peer_db
            .update_entry(updated_peer_record.clone());

        let bind_to_endpoint = if self.node_configuration.accept_incoming_connections {
            Some(self.actual_listening_endpoint)
        } else {
            None
        };
        let connect_result = match self.shared_secret_override {
            Some(secret) => new_peer.borrow_mut().connect_to_with_shared_secret(
                remote_endpoint,
                bind_to_endpoint,
                secret,
            ),
            None => new_peer
                .borrow_mut()
                .connect_to(remote_endpoint, bind_to_endpoint),
        };

        match connect_result {
            Ok(()) => {
                new_peer.borrow_mut().is_firewalled =
                    net_core::core_messages::FirewalledState::NotFirewalled;
                updated_peer_record = self
                    .potential_peer_db
                    .lookup_or_create_entry_for_ep(remote_endpoint);
                updated_peer_record.last_connection_disposition =
                    PotentialPeerLastConnectionDisposition::LastConnectionHandshakingFailed;
                updated_peer_record.number_of_successful_connection_attempts = updated_peer_record
                    .number_of_successful_connection_attempts
                    .saturating_add(1);
                updated_peer_record.last_seen_time = TimePointSec::from(TimePoint::now());
                self.potential_peer_db.update_entry(updated_peer_record);
            }
            Err(error) => {
                let mut record = self
                    .potential_peer_db
                    .lookup_or_create_entry_for_ep(remote_endpoint);
                record.last_connection_disposition =
                    PotentialPeerLastConnectionDisposition::LastConnectionFailed;
                record.number_of_failed_connection_attempts = record
                    .number_of_failed_connection_attempts
                    .saturating_add(1);
                record.last_error = Some(
                    new_peer
                        .borrow()
                        .connection_closed_error
                        .as_ref()
                        .map(|inner| inner.to_string())
                        .unwrap_or_else(|| error.to_string()),
                );
                self.potential_peer_db.update_entry(record);

                self.handshaking_connections.erase(&new_peer);
                self.terminating_connections.erase(&new_peer);
                self.active_connections.erase(&new_peer);
                self.closing_connections.erase(&new_peer);
                self.display_current_connections();
                self.trigger_p2p_network_connect_loop();
                self.schedule_peer_for_deletion(new_peer);
                return Err(NodeError::from(error));
            }
        }

        let local_endpoint = new_peer.borrow().get_local_endpoint()?;
        {
            let mut peer = new_peer.borrow_mut();
            peer.inbound_address = local_endpoint.address();
            peer.inbound_port = if self.node_configuration.accept_incoming_connections {
                self.actual_listening_endpoint.port()
            } else {
                0
            };
            peer.outbound_port = local_endpoint.port();
            peer.our_state = net_peer::peer_connection::OurConnectionState::JustConnected;
            peer.their_state = TheirConnectionState::JustConnected;
        }
        self.send_hello_message(&new_peer)?;
        Ok(())
    }

    /// Start a cooperative (non-blocking) outbound connection and handshake.
    pub fn connect_to_endpoint_coop(
        &mut self,
        remote_endpoint: Endpoint,
    ) -> Result<(), NodeError> {
        if self.is_connected_to_endpoint(remote_endpoint) {
            return Err(NodeError::AlreadyConnectedToRequestedPeer(remote_endpoint));
        }
        let mut record = self
            .potential_peer_db
            .lookup_or_create_entry_for_ep(remote_endpoint);
        record.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionFailed;
        record.last_connection_attempt_time = TimePointSec::from(TimePoint::now());
        self.potential_peer_db.update_entry(record);
        let new_peer = self.make_peer();
        new_peer
            .borrow_mut()
            .set_remote_endpoint(Some(remote_endpoint));
        {
            let mut peer = new_peer.borrow_mut();
            let socket = peer.get_socket_mut().get_socket_mut();
            socket.open()?;
            socket.set_reuse_address(true)?;
        }
        new_peer
            .borrow_mut()
            .start_coop_handshake(Some(remote_endpoint))
            .map_err(NodeError::from)?;
        new_peer.borrow_mut().connection_initiation_time = TimePoint::now();
        self.handshaking_connections.insert(new_peer);
        Ok(())
    }

    /// `connect_to_endpoint(remote_endpoint)`.
    pub fn connect_to_endpoint(&mut self, remote_endpoint: Endpoint) -> Result<(), NodeError> {
        if self.is_connected_to_endpoint(remote_endpoint) {
            return Err(NodeError::AlreadyConnectedToRequestedPeer(remote_endpoint));
        }
        // Production connections use the cooperative non-blocking path. The
        // shared-secret test override keeps its deterministic synchronous
        // transport setup.
        if self.shared_secret_override.is_some() {
            let new_peer = self.make_peer();
            new_peer
                .borrow_mut()
                .set_remote_endpoint(Some(remote_endpoint));
            return self.initiate_connect_to(new_peer);
        }
        self.connect_to_endpoint_coop(remote_endpoint)
    }

    // -----------------------------------------------------------------
    // Disconnecting and deletion
    // -----------------------------------------------------------------

    /// `disconnect_from_peer(peer, reason, caused_by_error, error)`.
    pub fn disconnect_from_peer(
        &mut self,
        peer_to_disconnect: &PeerConnectionPtr,
        reason_for_disconnect: &str,
        caused_by_error: bool,
        error: Option<fc_base::exception::Exception>,
    ) {
        self.move_peer_to_closing_list(peer_to_disconnect);

        let (they_requested, we_requested, inbound_endpoint) = {
            let peer = peer_to_disconnect.borrow();
            (
                peer.they_have_requested_close,
                peer.we_have_requested_close,
                peer.get_endpoint_for_connecting(),
            )
        };

        if they_requested {
            let _ = peer_to_disconnect.borrow_mut().close_connection();
        } else if we_requested {
            return;
        } else {
            if let Some(endpoint) = inbound_endpoint {
                if endpoint.port() != 0 {
                    if let Some(mut record) =
                        self.potential_peer_db.lookup_entry_for_endpoint(endpoint)
                    {
                        record.last_seen_time = TimePointSec::from(TimePoint::now());
                        record.last_error = Some(match &error {
                            Some(error) => error.what().to_string(),
                            None => reason_for_disconnect.to_string(),
                        });
                        self.potential_peer_db.update_entry(record);
                    }
                }
            }
            {
                let mut peer = peer_to_disconnect.borrow_mut();
                peer.we_have_requested_close = true;
                peer.connection_closed_time = TimePoint::now();
            }
            let closing_message = ClosingConnectionMessage::new(
                reason_for_disconnect.to_string(),
                caused_by_error,
                error,
            );
            match Message::from_payload(&closing_message) {
                Ok(message) => {
                    let _ = peer_to_disconnect.borrow_mut().send_message(message, None);
                }
                Err(error) => eprintln!("unable to build closing_connection_message: {error}"),
            }
        }

        if caused_by_error {
            let endpoint = peer_to_disconnect
                .borrow()
                .get_remote_endpoint()
                .map(|endpoint| endpoint.to_string())
                .unwrap_or_default();
            let text =
                format!("I am disconnecting peer {endpoint} for reason: {reason_for_disconnect}");
            if let Some(delegate) = &mut self.delegate {
                delegate.error_encountered(&text, None);
            }
        }
    }

    /// `on_connection_closed(originating_peer)`.
    pub fn on_connection_closed(&mut self, originating_peer: &PeerConnectionPtr) {
        // Clear the hooks for the C++ `remove_tcp_socket`; dropping the peer
        // would also release the shared handle.
        originating_peer.borrow_mut().clear_rate_limit_hooks();

        let inbound_endpoint = originating_peer.borrow().get_endpoint_for_connecting();
        let closed_error = originating_peer
            .borrow()
            .connection_closed_error
            .as_ref()
            .map(|error| error.to_string());
        if let (Some(error_text), Some(endpoint)) = (closed_error, inbound_endpoint) {
            if endpoint.port() != 0 {
                if let Some(mut record) = self.potential_peer_db.lookup_entry_for_endpoint(endpoint)
                {
                    record.last_error = Some(error_text);
                    self.potential_peer_db.update_entry(record);
                }
            }
        }

        self.closing_connections.erase(originating_peer);
        self.handshaking_connections.erase(originating_peer);
        self.terminating_connections.erase(originating_peer);
        if self.active_connections.erase(originating_peer) {
            self.update_address_seen_time(originating_peer);
        }

        self.display_current_connections();
        self.trigger_p2p_network_connect_loop();

        let active_count = self.active_connections.len() as u32;
        if active_count != self.last_reported_number_of_conns {
            self.last_reported_number_of_conns = active_count;
            if let Some(delegate) = &mut self.delegate {
                delegate.connection_count_changed(active_count);
            }
        }

        // Reschedule items we had requested from this peer.
        let sync_items: Vec<_> = originating_peer
            .borrow()
            .sync_items_requested_from_peer
            .iter()
            .cloned()
            .collect();
        if !sync_items.is_empty() {
            for item in sync_items {
                self.active_sync_requests.remove(&item);
            }
            self.trigger_fetch_sync_items_loop();
        }

        let regular_items: Vec<_> = originating_peer
            .borrow()
            .items_requested_from_peer
            .keys()
            .cloned()
            .collect();
        if !regular_items.is_empty() {
            for item in regular_items {
                if self.is_item_in_any_peers_inventory(&item) {
                    self.items_to_fetch.insert(PrioritizedItemId::new(
                        item,
                        self.items_to_fetch_seq_counter,
                    ));
                    self.items_to_fetch_seq_counter += 1;
                }
            }
            self.trigger_fetch_items_loop();
        }

        self.schedule_peer_for_deletion(originating_peer.clone());
    }

    /// `schedule_peer_for_deletion(peer)`.
    pub fn schedule_peer_for_deletion(&mut self, peer_to_delete: PeerConnectionPtr) {
        debug_assert!(!self.handshaking_connections.contains(&peer_to_delete));
        debug_assert!(!self.active_connections.contains(&peer_to_delete));
        debug_assert!(!self.closing_connections.contains(&peer_to_delete));
        debug_assert!(!self.terminating_connections.contains(&peer_to_delete));
        self.peers_to_delete.push(peer_to_delete);
    }

    /// `delayed_peer_deletion_task()`: drop the queued peer handles.
    pub fn delayed_peer_deletion_task(&mut self) {
        self.peers_to_delete.clear();
    }

    // -----------------------------------------------------------------
    // Loops, one iteration each
    // -----------------------------------------------------------------

    /// `p2p_network_connect_loop()`, one iteration.
    pub fn p2p_network_connect_loop_once(&mut self) {
        self.display_current_connections();

        // "Add once" peers bypass the connection-count checks.
        if !self.add_once_node_list.is_empty() {
            let add_once_list = std::mem::take(&mut self.add_once_node_list);
            for add_once_peer in &add_once_list {
                if self
                    .get_connection_for_endpoint(add_once_peer.endpoint)
                    .is_none()
                {
                    if let Err(error) = self.connect_to_endpoint(add_once_peer.endpoint) {
                        eprintln!("unable to connect to {}: {error}", add_once_peer.endpoint);
                    }
                }
            }
        }

        while self.is_wanting_new_connections() {
            let mut initiated_connection_this_pass = false;
            self.potential_peer_db_updated = false;
            // Snapshot: connect_to_endpoint updates the database.
            let records: Vec<_> = self.potential_peer_db.iter().cloned().collect();
            for record in records {
                if !self.is_wanting_new_connections() {
                    break;
                }
                let delay_until_retry = seconds(
                    (i64::from(record.number_of_failed_connection_attempts) + 1)
                        * i64::from(self.peer_connection_retry_timeout),
                );
                let last_connection_not_ok = matches!(
                    record.last_connection_disposition,
                    PotentialPeerLastConnectionDisposition::LastConnectionFailed
                        | PotentialPeerLastConnectionDisposition::LastConnectionRejected
                        | PotentialPeerLastConnectionDisposition::LastConnectionHandshakingFailed
                );
                let since_attempt =
                    TimePoint::now() - TimePoint::from(record.last_connection_attempt_time);
                if !self.is_connected_to_endpoint(record.endpoint)
                    && (!last_connection_not_ok || since_attempt > delay_until_retry)
                {
                    if let Err(error) = self.connect_to_endpoint(record.endpoint) {
                        eprintln!("unable to connect to {}: {error}", record.endpoint);
                    }
                    initiated_connection_this_pass = true;
                }
            }
            if !initiated_connection_this_pass && !self.potential_peer_db_updated {
                break;
            }
        }

        self.display_current_connections();
    }

    /// `trigger_p2p_network_connect_loop()`.
    pub fn trigger_p2p_network_connect_loop(&mut self) {
        self.potential_peer_db_updated = true;
    }

    /// `update_seed_nodes_task()`: re-resolve every seed node.
    pub fn update_seed_nodes_task(&mut self) {
        for seed in self.seed_nodes.clone() {
            let _ = self.resolve_seed_node_and_add(&seed);
        }
        let _ = self.schedule_next_update_seed_nodes_task();
    }

    /// `schedule_next_update_seed_nodes_task()`: the C++ schedules in five
    /// minutes without active connections and in an hour otherwise. The
    /// interval is returned for the driver to schedule.
    pub fn schedule_next_update_seed_nodes_task(&mut self) -> Option<Duration> {
        if self.node_is_shutting_down || self.loops.update_seed_nodes_loop_done {
            return None;
        }
        if self.active_connections.is_empty() {
            Some(Duration::from_secs(minutes(5).count() as u64 / 1_000_000))
        } else {
            Some(Duration::from_secs(hours(1).count() as u64 / 1_000_000))
        }
    }

    /// `kill_inactive_conns_loop(self)`, one iteration.
    ///
    /// Sorts peers into gentle disconnect, forced disconnect, keepalive and
    /// terminate lists, then acts on them.
    pub fn kill_inactive_conns_loop_once(&mut self) {
        let mut peers_to_disconnect_gently: Vec<PeerConnectionPtr> = Vec::new();
        let mut peers_to_disconnect_forcibly: Vec<PeerConnectionPtr> = Vec::new();
        let mut peers_to_send_keep_alive: Vec<PeerConnectionPtr> = Vec::new();
        let mut peers_to_terminate: Vec<PeerConnectionPtr> = Vec::new();

        if let Some(delegate) = &self.delegate {
            self.recent_block_interval_seconds = delegate.get_current_block_interval_in_seconds();
        }

        let now = TimePoint::now();
        let handshaking_timeout = self.peer_inactivity_timeout;
        let handshaking_threshold = now - seconds(i64::from(handshaking_timeout));
        for peer in self.handshaking_connections.snapshot() {
            let timed_out = {
                let peer = peer.borrow();
                peer.connection_initiation_time < handshaking_threshold
                    && peer.get_last_message_received_time() < handshaking_threshold
                    && peer.get_last_message_sent_time() < handshaking_threshold
            };
            if timed_out {
                let details = {
                    let peer = peer.borrow();
                    format!(
                        "Terminating handshaking connection due to inactivity of {handshaking_timeout} seconds. \
                         Negotiating status: {}, bytes sent: {}, bytes received: {}",
                        peer.negotiation_status.name(),
                        peer.get_total_bytes_sent(),
                        peer.get_total_bytes_received()
                    )
                };
                peer.borrow_mut().connection_closed_error = Some(ConnectionError::Io(
                    std::io::Error::new(std::io::ErrorKind::TimedOut, details),
                ));
                peers_to_disconnect_forcibly.push(peer);
            }
        }

        // A timeout for active peers is ten block intervals.
        let active_disconnect_timeout =
            10u32.saturating_mul(u32::from(self.recent_block_interval_seconds));
        let active_send_keepalive_timeout = active_disconnect_timeout / 2;
        // Six seconds, the C++ value after #1660.
        let active_ignored_request_timeout = 6u32;
        let active_disconnect_threshold = now - seconds(i64::from(active_disconnect_timeout));
        let active_send_keepalive_threshold =
            now - seconds(i64::from(active_send_keepalive_timeout));
        let active_ignored_request_threshold =
            now - seconds(i64::from(active_ignored_request_timeout));

        for peer in self.active_connections.snapshot() {
            let (inactive, request_timeout, keepalive_due, sync_stalled) = {
                let active_peer = peer.borrow();
                let inactive = active_peer.connection_initiation_time < active_disconnect_threshold
                    && active_peer.get_last_message_received_time() < active_disconnect_threshold;
                let mut request_timeout = false;
                if !active_peer.sync_items_requested_from_peer.is_empty()
                    && active_peer.last_sync_item_received_time < active_ignored_request_threshold
                {
                    request_timeout = true;
                }
                if !request_timeout {
                    if let Some((_, requested_at)) = &active_peer.item_ids_requested_from_peer {
                        if *requested_at < active_ignored_request_threshold {
                            request_timeout = true;
                        }
                    }
                }
                if !request_timeout {
                    request_timeout = active_peer
                        .items_requested_from_peer
                        .values()
                        .any(|requested_at| *requested_at < active_ignored_request_threshold);
                }
                let keepalive_due = active_peer.connection_initiation_time
                    < active_send_keepalive_threshold
                    && active_peer.get_last_message_received_time()
                        < active_send_keepalive_threshold;
                let sync_stalled = active_peer.we_need_sync_items_from_peer
                    && !active_peer.is_currently_handling_message()
                    && active_peer.item_ids_requested_from_peer.is_none()
                    && active_peer.ids_of_items_to_get.is_empty();
                (inactive, request_timeout, keepalive_due, sync_stalled)
            };
            if inactive {
                peers_to_disconnect_gently.push(peer);
            } else if request_timeout {
                peers_to_disconnect_forcibly.push(peer);
            } else if keepalive_due {
                peers_to_send_keep_alive.push(peer);
            } else if sync_stalled {
                peers_to_disconnect_forcibly.push(peer);
            }
        }

        let closing_threshold = now - seconds(i64::from(net_core::config::PEER_DISCONNECT_TIMEOUT));
        for peer in self.closing_connections.snapshot() {
            if peer.borrow().connection_closed_time < closing_threshold {
                peers_to_disconnect_forcibly.push(peer);
            }
        }

        let failed_terminate_threshold = now - seconds(120);
        for peer in self.terminating_connections.snapshot() {
            let timed_out = {
                let peer = peer.borrow();
                peer.get_connection_terminated_time() != TimePoint::min()
                    && peer.get_connection_terminated_time() < failed_terminate_threshold
            };
            if timed_out {
                peers_to_terminate.push(peer);
            }
        }

        for peer in peers_to_terminate {
            self.terminating_connections.erase(&peer);
            self.schedule_peer_for_deletion(peer);
        }

        for peer in peers_to_disconnect_forcibly {
            self.move_peer_to_terminating_list(&peer);
            let _ = peer.borrow_mut().close_connection();
        }

        for peer in peers_to_disconnect_gently {
            let endpoint = peer.borrow().get_remote_endpoint();
            let details = {
                let peer_ref = peer.borrow();
                format!(
                    "Disconnecting due to inactivity: last message received {} seconds ago, \
                     last message sent {} seconds ago, inactivity timeout {}",
                    (peer_ref.get_last_message_received_time() - TimePoint::now()).count()
                        / seconds(1).count(),
                    (peer_ref.get_last_message_sent_time() - TimePoint::now()).count()
                        / seconds(1).count(),
                    if self.active_connections.contains(&peer) {
                        self.peer_inactivity_timeout * 10
                    } else {
                        self.peer_inactivity_timeout
                    }
                )
            };
            let _ = endpoint;
            self.disconnect_from_peer(
                &peer,
                "Disconnecting due to inactivity",
                false,
                Some(fc_base::exception::Exception::with_message(
                    fc_base::exception::ExceptionKind::Exception,
                    details,
                )),
            );
        }

        for peer in peers_to_send_keep_alive {
            let keepalive = CurrentTimeRequestMessage::new(TimePoint::now());
            match Message::from_payload(&keepalive) {
                Ok(message) => {
                    let _ = peer.borrow_mut().send_message(
                        message,
                        Some(crate::node::CURRENT_TIME_REQUEST_SENT_TIME_OFFSET),
                    );
                }
                Err(error) => eprintln!("unable to build keepalive: {error}"),
            }
        }
    }

    /// `fetch_updated_peer_lists_loop()`, one iteration: ask every active peer
    /// for its address list and prune old failed items.
    pub fn fetch_updated_peer_lists_loop_once(&mut self) {
        let peers = self.active_connections.snapshot();
        for peer in peers {
            peer.borrow_mut().expecting_address_message = true;
            match Message::from_payload(&AddressRequestMessage) {
                Ok(message) => {
                    if let Err(error) = peer.borrow_mut().send_message(message, None) {
                        eprintln!("caught exception while sending address request: {error}");
                    }
                }
                Err(error) => eprintln!("unable to build address request: {error}"),
            }
        }

        let oldest_failed_ids_to_keep = TimePointSec::from(TimePoint::now() - minutes(15));
        self.recently_failed_items
            .erase_before(oldest_failed_ids_to_keep);
    }

    /// `update_bandwidth_data(bytes_read, bytes_written)`.
    pub fn update_bandwidth_data(
        &mut self,
        bytes_read_this_second: u32,
        bytes_written_this_second: u32,
    ) {
        self.avg_net_read_speed_seconds
            .push_back(bytes_read_this_second);
        self.avg_net_write_speed_seconds
            .push_back(bytes_written_this_second);
        self.avg_net_usage_second_counter += 1;
        const SECONDS_PER_MINUTE: usize = 60;
        const MINUTES_PER_HOUR: usize = 60;
        if self.avg_net_usage_second_counter >= SECONDS_PER_MINUTE {
            self.avg_net_usage_second_counter = 0;
            self.avg_net_usage_minute_counter += 1;
            let read_total: u64 = self
                .avg_net_read_speed_seconds
                .iter()
                .map(|v| u64::from(*v))
                .sum();
            let write_total: u64 = self
                .avg_net_write_speed_seconds
                .iter()
                .map(|v| u64::from(*v))
                .sum();
            let read_len = self.avg_net_read_speed_seconds.len() as u64;
            let write_len = self.avg_net_write_speed_seconds.len() as u64;
            self.avg_net_read_speed_minutes.push_back(if read_len == 0 {
                0
            } else {
                (read_total / read_len) as u32
            });
            self.avg_net_write_speed_minutes
                .push_back(if write_len == 0 {
                    0
                } else {
                    (write_total / write_len) as u32
                });
            if self.avg_net_usage_minute_counter >= MINUTES_PER_HOUR {
                self.avg_net_usage_minute_counter = 0;
                let read_total: u64 = self
                    .avg_net_read_speed_minutes
                    .iter()
                    .map(|v| u64::from(*v))
                    .sum();
                let write_total: u64 = self
                    .avg_net_write_speed_minutes
                    .iter()
                    .map(|v| u64::from(*v))
                    .sum();
                let read_len = self.avg_net_read_speed_minutes.len() as u64;
                let write_len = self.avg_net_write_speed_minutes.len() as u64;
                self.avg_net_read_speed_hours.push_back(if read_len == 0 {
                    0
                } else {
                    (read_total / read_len) as u32
                });
                self.avg_net_write_speed_hours.push_back(if write_len == 0 {
                    0
                } else {
                    (write_total / write_len) as u32
                });
            }
        }
    }

    /// The sum of the byte counters of every active peer.
    fn total_peer_bytes(&self) -> (u64, u64) {
        let mut read = 0u64;
        let mut written = 0u64;
        for peer in self.active_connections.snapshot() {
            let peer = peer.borrow();
            read = read.saturating_add(peer.get_total_bytes_received());
            written = written.saturating_add(peer.get_total_bytes_sent());
        }
        (read, written)
    }

    /// `bandwidth_monitor_loop()`, one iteration.
    ///
    /// The socket hooks feed the rate limiter's actual-rate meters; this loop
    /// samples them into the smoothing buffers just as the C++ did.
    pub fn bandwidth_monitor_loop_once(&mut self) {
        let now_micros = now_micros();
        let current_time = TimePointSec::from(TimePoint::now());
        if self.bandwidth_monitor_last_update_time == TimePointSec::min() {
            self.bandwidth_monitor_last_update_time = current_time;
        }
        let seconds_since_last_update = current_time
            .sec_since_epoch()
            .saturating_sub(self.bandwidth_monitor_last_update_time.sec_since_epoch())
            .max(1);

        let bytes_read_this_second = self.rate_limiter.get_actual_download_rate(now_micros);
        let bytes_written_this_second = self.rate_limiter.get_actual_upload_rate(now_micros);
        for _ in 0..seconds_since_last_update - 1 {
            self.update_bandwidth_data(0, 0);
        }
        self.update_bandwidth_data(bytes_read_this_second, bytes_written_this_second);
        self.bandwidth_monitor_last_update_time = current_time;
    }

    /// `dump_node_status()` as a report string (the C++ logs it).
    pub fn node_status_report(&mut self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "----------------- PEER STATUS UPDATE --------------------"
        );
        let _ = writeln!(
            out,
            " number of peers: {} active, {} handshaking, {} closing. attempting to maintain {} - {} peers",
            self.active_connections.len(),
            self.handshaking_connections.len(),
            self.closing_connections.len(),
            self.desired_number_of_connections,
            self.maximum_number_of_connections
        );
        for peer in self.active_connections.snapshot() {
            let peer = peer.borrow();
            let _ = writeln!(
                out,
                "       active peer {:?} [{:?}] ({:?} {:?}) peer_is_in_sync_with_us:{} we_are_in_sync_with_peer:{}",
                peer.get_remote_endpoint(),
                peer.direction,
                peer.get_endpoint_for_connecting(),
                peer.is_firewalled,
                !peer.peer_needs_sync_items_from_us,
                !peer.we_need_sync_items_from_peer
            );
            if peer.we_need_sync_items_from_peer {
                let _ = writeln!(
                    out,
                    "              above peer has {} sync items we might need",
                    peer.ids_of_items_to_get.len()
                );
            }
            if peer.inhibit_fetching_sync_blocks {
                let _ = writeln!(
                    out,
                    "              we are not fetching sync blocks from the above peer (inhibit_fetching_sync_blocks == true)"
                );
            }
        }
        for peer in self.handshaking_connections.snapshot() {
            let peer = peer.borrow();
            let _ = writeln!(
                out,
                "  handshaking peer {:?} [{:?}] in state ours({}) theirs({})",
                peer.get_remote_endpoint(),
                peer.direction,
                peer.our_state.name(),
                peer.their_state.name()
            );
        }
        let _ = writeln!(out, "--------- MEMORY USAGE ------------");
        let _ = writeln!(
            out,
            "node._active_sync_requests size: {}",
            self.active_sync_requests.len()
        );
        let _ = writeln!(
            out,
            "node._received_sync_items size: {}",
            self.received_sync_items.len()
        );
        let _ = writeln!(
            out,
            "node._new_received_sync_items size: {}",
            self.new_received_sync_items.len()
        );
        let _ = writeln!(
            out,
            "node._items_to_fetch size: {}",
            self.items_to_fetch.len()
        );
        let _ = writeln!(
            out,
            "node._new_inventory size: {}",
            self.new_inventory.len()
        );
        let _ = writeln!(
            out,
            "node._message_cache size: {}",
            self.message_cache.borrow().size()
        );
        for peer in self.active_connections.snapshot() {
            let peer = peer.borrow();
            let _ = writeln!(out, "  peer {:?}", peer.get_remote_endpoint());
            let _ = writeln!(
                out,
                "    peer.ids_of_items_to_get size: {}",
                peer.ids_of_items_to_get.len()
            );
            let _ = writeln!(
                out,
                "    peer.inventory_peer_advertised_to_us size: {}",
                peer.inventory_peer_advertised_to_us.len()
            );
            let _ = writeln!(
                out,
                "    peer.inventory_advertised_to_peer size: {}",
                peer.inventory_advertised_to_peer.len()
            );
            let _ = writeln!(
                out,
                "    peer.items_requested_from_peer size: {}",
                peer.items_requested_from_peer.len()
            );
            let _ = writeln!(
                out,
                "    peer.sync_items_requested_from_peer size: {}",
                peer.sync_items_requested_from_peer.len()
            );
        }
        let _ = writeln!(out, "--------- END MEMORY USAGE ------------");
        out
    }

    /// `dump_node_status()`: print the report.
    pub fn dump_node_status(&mut self) {
        eprint!("{}", self.node_status_report());
    }

    /// `dump_node_status_task()`, one iteration.
    pub fn dump_node_status_task(&mut self) {
        self.dump_node_status();
    }

    // -----------------------------------------------------------------
    // Listening and the network driver
    // -----------------------------------------------------------------

    /// `listen_to_p2p_network()`.
    ///
    /// Tries the configured endpoint; when the port is busy it falls back to
    /// port 0, or waits and retries if `wait_if_endpoint_is_busy` is set.
    pub fn listen_to_p2p_network(&mut self) -> Result<(), NodeError> {
        if !self.node_configuration.accept_incoming_connections {
            eprintln!(
                "accept_incoming_connections is false, p2p network will not accept any incoming connections"
            );
            return Ok(());
        }
        debug_assert!(!self.node_public_key.is_empty());

        let mut listen_endpoint = self.node_configuration.listen_endpoint;
        let mut first = true;
        loop {
            self.tcp_server.set_reuse_address(true);
            let result = if listen_endpoint.address() != Address::default() {
                self.tcp_server.listen_endpoint(listen_endpoint)
            } else {
                self.tcp_server.listen(listen_endpoint.port())
            };
            match result {
                Ok(()) => {
                    self.actual_listening_endpoint = self.tcp_server.get_local_endpoint()?;
                    return Ok(());
                }
                Err(error) => {
                    eprintln!("Failed to listen on endpoint {listen_endpoint}, error {error}");
                    if !self.node_configuration.wait_if_endpoint_is_busy
                        && listen_endpoint.port() == 0
                    {
                        return Err(NodeError::UnableToListen(listen_endpoint));
                    }
                }
            }

            if !self.node_configuration.wait_if_endpoint_is_busy {
                let message = format!(
                    "Unable to listen for connections on endpoint {listen_endpoint}, \
                     which probably means the port is already in use, will try to listen on port 0"
                );
                eprintln!("{message}");
                listen_endpoint.set_port(0);
                self.tcp_server.close();
            } else {
                let message = if first {
                    first = false;
                    format!(
                        "Unable to listen for connections on endpoint {listen_endpoint}, retrying in a few seconds"
                    )
                } else {
                    format!("Still waiting for endpoint {listen_endpoint} to become available")
                };
                if let Some(delegate) = &mut self.delegate {
                    delegate.error_encountered(&message, None);
                }
                self.tcp_server.close();
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }

    /// `connect_to_p2p_network(self)`: mark the loops as running.
    ///
    /// The C++ starts the accept loop and the long-running loops as fibers.
    /// In this port the driver calls the `*_once` methods; this only records
    /// that they are enabled.
    pub fn connect_to_p2p_network(&mut self) {
        debug_assert!(!self.node_public_key.is_empty());
        if self.loops_started {
            return;
        }
        self.loops = NodeLoopControls::default();
        self.loops_started = true;
        let interval = if self.active_connections.is_empty() {
            minutes(5)
        } else {
            hours(1)
        };
        self.update_seed_nodes_next_time = Some(TimePoint::now() + interval);
    }

    /// `add_node(endpoint)`.
    pub fn add_node(&mut self, endpoint: Endpoint) {
        let mut updated_peer_record = self
            .potential_peer_db
            .lookup_or_create_entry_for_ep(endpoint);
        let delay_until_retry = seconds(
            (i64::from(updated_peer_record.number_of_failed_connection_attempts) + 1)
                * i64::from(self.peer_connection_retry_timeout),
        );
        updated_peer_record.last_connection_attempt_time = updated_peer_record
            .last_connection_attempt_time
            .min(TimePointSec::from(TimePoint::now() - delay_until_retry));
        self.add_once_node_list.push(updated_peer_record.clone());
        self.potential_peer_db.update_entry(updated_peer_record);
        self.trigger_p2p_network_connect_loop();
    }

    /// `add_seed_node(seed)`.
    pub fn add_seed_node(&mut self, endpoint_string: &str) -> Result<(), NodeError> {
        self.seed_nodes.insert(endpoint_string.to_string());
        self.resolve_seed_node_and_add(endpoint_string)
    }

    /// `add_seed_nodes(seeds)`: failures are logged, not propagated.
    pub fn add_seed_nodes(&mut self, seeds: &[String]) {
        for seed in seeds {
            if let Err(error) = self.add_seed_node(seed) {
                eprintln!("caught exception while adding seed node {seed}: {error}");
            }
        }
    }

    /// `resolve_seed_node_and_add(endpoint_string)`.
    ///
    /// With an `io-threads` pool configured, the blocking resolver runs on a
    /// worker and the node drains the result in [`Self::poll_async_resolutions`].
    pub fn resolve_seed_node_and_add(&mut self, endpoint_string: &str) -> Result<(), NodeError> {
        if let Some(pool) = self.io_pool.clone() {
            let sender = self.resolution_sender.clone();
            let input = endpoint_string.to_string();
            pool.post(move || {
                let result = resolve_string_to_ip_endpoints(&input).map_err(|e| e.to_string());
                let _ = sender.send((input, result));
            });
            return Ok(());
        }
        let endpoints = match resolve_string_to_ip_endpoints(endpoint_string) {
            Ok(endpoints) => endpoints,
            Err(error) => {
                eprintln!(
                    "Unable to resolve endpoint during attempt to add seed node {endpoint_string}: {error}"
                );
                return Ok(());
            }
        };
        for endpoint in endpoints {
            self.add_node(endpoint);
        }
        Ok(())
    }

    /// Drain completed worker-pool seed resolutions and add their endpoints.
    pub fn poll_async_resolutions(&mut self) {
        loop {
            let message = self.resolution_receiver.try_recv().ok();
            let Some((endpoint_string, result)) = message else {
                break;
            };
            match result {
                Ok(endpoints) => {
                    for endpoint in endpoints {
                        self.add_node(endpoint);
                    }
                }
                Err(error) => eprintln!(
                    "Unable to resolve endpoint during attempt to add seed node {endpoint_string}: {error}"
                ),
            }
        }
    }

    /// Install the `io-threads` worker pool used for seed resolution.
    pub fn set_io_pool(&mut self, pool: Option<Arc<WorkerPool>>) {
        self.io_pool = pool;
    }

    /// `close()`: stop everything and release the peers.
    pub fn close(&mut self) {
        if self.node_is_shutting_down {
            return;
        }
        self.node_is_shutting_down = true;

        for peer in self.active_connections.snapshot() {
            self.update_address_seen_time(&peer);
        }

        if let Err(error) = self.potential_peer_db.close() {
            eprintln!("Exception thrown while closing P2P peer database, ignoring: {error}");
        }
        self.tcp_server.close();
        self.loops.stop_all();
        self.loops_started = false;

        let mut all_peers = Vec::new();
        all_peers.extend(self.active_connections.snapshot());
        all_peers.extend(self.handshaking_connections.snapshot());
        all_peers.extend(self.closing_connections.snapshot());
        for peer in all_peers {
            peer.borrow_mut().destroy_connection();
        }
        self.active_connections.clear();
        self.handshaking_connections.clear();
        self.closing_connections.clear();
        self.terminating_connections.clear();
        self.peers_to_delete.clear();
        self.inbox.clear();
    }

    /// `display_current_connections()`: the C++ debug log. Logging is not
    /// ported into this crate, so this is a no-op kept for the call sites.
    pub fn display_current_connections(&self) {}

    // -----------------------------------------------------------------
    // Public interface
    // -----------------------------------------------------------------

    /// `get_actual_listening_endpoint()`.
    pub fn get_actual_listening_endpoint(&self) -> Endpoint {
        self.actual_listening_endpoint
    }

    /// `get_connected_peers()`.
    pub fn get_connected_peers(&mut self) -> Vec<crate::node::PeerStatus> {
        let mut statuses = Vec::new();
        for peer in self.active_connections.snapshot() {
            let (
                endpoint,
                local_endpoint,
                last_sent,
                last_recv,
                bytes_sent,
                bytes_recv,
                conn_time,
                user_agent,
                inbound,
                firewall,
                fc_sha,
                fc_ts,
                platform,
                last_block,
                last_block_time,
                peer_needs,
                we_need,
            ) = {
                let peer = peer.borrow();
                (
                    peer.get_remote_endpoint(),
                    peer.get_local_endpoint().ok(),
                    peer.get_last_message_sent_time(),
                    peer.get_last_message_received_time(),
                    peer.get_total_bytes_sent(),
                    peer.get_total_bytes_received(),
                    peer.get_connection_time(),
                    peer.user_agent.clone(),
                    peer.direction == net_core::core_messages::PeerConnectionDirection::Inbound,
                    peer.is_firewalled,
                    peer.fc_git_revision_sha.clone(),
                    peer.fc_git_revision_unix_timestamp,
                    peer.platform.clone(),
                    peer.last_block_delegate_has_seen,
                    peer.last_block_time_delegate_has_seen,
                    peer.peer_needs_sync_items_from_us,
                    peer.we_need_sync_items_from_peer,
                )
            };
            let mut peer_details = fc_base::variant_object::MutableVariantObject::new();
            peer_details.set(
                "addr",
                Variant::String(endpoint.map(|ep| ep.to_string()).unwrap_or_default()),
            );
            peer_details.set(
                "addrlocal",
                Variant::String(local_endpoint.map(|ep| ep.to_string()).unwrap_or_default()),
            );
            peer_details.set("services", Variant::String("00000001".to_string()));
            peer_details.set(
                "lastsend",
                Variant::Uint64(u64::from(last_sent.sec_since_epoch())),
            );
            peer_details.set(
                "lastrecv",
                Variant::Uint64(u64::from(last_recv.sec_since_epoch())),
            );
            peer_details.set("bytessent", Variant::Uint64(bytes_sent));
            peer_details.set("bytesrecv", Variant::Uint64(bytes_recv));
            peer_details.set("conntime", conn_time.to_variant(1).unwrap_or(Variant::Null));
            peer_details.set("pingtime", Variant::String(String::new()));
            peer_details.set("pingwait", Variant::String(String::new()));
            peer_details.set("version", Variant::String(String::new()));
            peer_details.set("subver", Variant::String(user_agent));
            peer_details.set("inbound", Variant::Bool(inbound));
            peer_details.set(
                "firewall_status",
                Variant::String(net_core::core_messages::ReflectedEnum::name(firewall).to_string()),
            );
            peer_details.set("startingheight", Variant::String(String::new()));
            peer_details.set("banscore", Variant::String(String::new()));
            peer_details.set("syncnode", Variant::String(String::new()));

            if let Some(revision) = fc_sha {
                let mut revision_string = revision;
                revision_string.push_str(if revision_string == GIT_REVISION_SHA {
                    " (same as ours)"
                } else {
                    " (different from ours)"
                });
                peer_details.set("fc_git_revision_sha", Variant::String(revision_string));
            }
            if let Some(timestamp) = fc_ts {
                peer_details.set(
                    "fc_git_revision_unix_timestamp",
                    timestamp.to_variant(1).unwrap_or(Variant::Null),
                );
                let mut age_string = fc_base::time::get_approximate_relative_time_string(timestamp);
                let ours = TimePointSec::new(GIT_REVISION_UNIX_TIMESTAMP);
                if timestamp == ours {
                    age_string.push_str(" (same as ours)");
                } else if timestamp > ours {
                    age_string.push_str(" (newer than ours)");
                } else {
                    age_string.push_str(" (older than ours)");
                }
                peer_details.set("fc_git_revision_age", Variant::String(age_string));
            }
            if let Some(platform) = platform {
                peer_details.set("platform", Variant::String(platform));
            }

            let block_number = match &mut self.delegate {
                Some(delegate) => delegate.get_block_number(&last_block),
                None => 0,
            };
            peer_details.set(
                "current_head_block",
                last_block.to_variant(1).unwrap_or(Variant::Null),
            );
            peer_details.set(
                "current_head_block_number",
                Variant::Uint64(u64::from(block_number)),
            );
            peer_details.set(
                "current_head_block_time",
                last_block_time.to_variant(1).unwrap_or(Variant::Null),
            );
            peer_details.set("peer_needs_sync_items_from_us", Variant::Bool(peer_needs));
            peer_details.set("we_need_sync_items_from_peer", Variant::Bool(we_need));

            statuses.push(crate::node::PeerStatus {
                version: 0,
                host: endpoint.unwrap_or_default(),
                info: peer_details.into_object(),
            });
        }
        statuses
    }

    /// `get_connection_count()`.
    pub fn get_connection_count(&self) -> u32 {
        self.active_connections.len() as u32
    }

    /// `is_connected()`.
    pub fn is_connected(&self) -> bool {
        !self.active_connections.is_empty()
    }

    /// `get_potential_peers()`.
    pub fn get_potential_peers(&self) -> Vec<net_peer::peer_database::PotentialPeerRecord> {
        self.potential_peer_db.iter().cloned().collect()
    }

    /// `set_advanced_node_parameters(params)`.
    pub fn set_advanced_node_parameters(
        &mut self,
        params: &VariantObject,
    ) -> Result<(), NodeError> {
        if let Some(value) = variant_u32(params, "peer_connection_retry_timeout")? {
            self.peer_connection_retry_timeout = value;
        }
        if let Some(value) = variant_u32(params, "desired_number_of_connections")? {
            self.desired_number_of_connections = value;
        }
        if let Some(value) = variant_u32(params, "maximum_number_of_connections")? {
            self.maximum_number_of_connections = value;
        }
        if let Some(value) = variant_u32(params, "max_addresses_to_handle_at_once")? {
            self.max_addrs_to_handle_at_once = value as usize;
        }
        if let Some(value) = variant_u32(params, "max_blocks_to_handle_at_once")? {
            self.max_blocks_to_handle_at_once = value as usize;
        }
        if let Some(value) = variant_u32(params, "max_sync_blocks_to_prefetch")? {
            self.max_sync_blocks_to_prefetch = value as usize;
        }
        if let Some(value) = variant_u32(params, "max_sync_blocks_per_peer")? {
            self.max_sync_blocks_per_peer = value as usize;
        }
        self.desired_number_of_connections = self
            .desired_number_of_connections
            .min(self.maximum_number_of_connections);

        while self.active_connections.len() as u32 > self.maximum_number_of_connections {
            if let Some(peer) = self.active_connections.first() {
                self.disconnect_from_peer(&peer, "I have too many connections open", false, None);
            } else {
                break;
            }
        }
        self.trigger_p2p_network_connect_loop();
        Ok(())
    }

    /// `get_advanced_node_parameters()`.
    pub fn get_advanced_node_parameters(&self) -> VariantObject {
        let mut result = fc_base::variant_object::MutableVariantObject::new();
        result.set(
            "peer_connection_retry_timeout",
            Variant::Uint64(u64::from(self.peer_connection_retry_timeout)),
        );
        result.set(
            "desired_number_of_connections",
            Variant::Uint64(u64::from(self.desired_number_of_connections)),
        );
        result.set(
            "maximum_number_of_connections",
            Variant::Uint64(u64::from(self.maximum_number_of_connections)),
        );
        result.set(
            "max_addresses_to_handle_at_once",
            Variant::Uint64(self.max_addrs_to_handle_at_once as u64),
        );
        result.set(
            "max_blocks_to_handle_at_once",
            Variant::Uint64(self.max_blocks_to_handle_at_once as u64),
        );
        result.set(
            "max_sync_blocks_to_prefetch",
            Variant::Uint64(self.max_sync_blocks_to_prefetch as u64),
        );
        result.set(
            "max_sync_blocks_per_peer",
            Variant::Uint64(self.max_sync_blocks_per_peer as u64),
        );
        result.into_object()
    }

    /// `get_tx_propagation_data(transaction_id)`.
    pub fn get_tx_propagation_data(
        &self,
        transaction_id: &protocol::types::hash_types::TransactionIdType,
    ) -> Result<MessagePropagationData, NodeError> {
        self.message_cache
            .borrow()
            .get_message_propagation_data(transaction_id)
    }

    /// `get_block_propagation_data(block_id)`.
    pub fn get_block_propagation_data(
        &self,
        block_id: &protocol::types::hash_types::BlockIdType,
    ) -> Result<MessagePropagationData, NodeError> {
        self.message_cache.borrow().get_message_propagation_data(block_id)
    }

    /// `get_node_id()`.
    pub fn get_node_id(&self) -> NodeId {
        self.node_id
    }

    /// `set_allowed_peers(allowed_peers)`.
    pub fn set_allowed_peers(&mut self, allowed_peers: &[NodeId]) {
        self.allowed_peers.clear();
        self.allowed_peers.extend(allowed_peers.iter().copied());
        let mut peers_to_disconnect = Vec::new();
        if !self.allowed_peers.is_empty() {
            for peer in self.active_connections.snapshot() {
                if !self.allowed_peers.contains(&peer.borrow().node_id) {
                    peers_to_disconnect.push(peer);
                }
            }
        }
        for peer in peers_to_disconnect {
            self.disconnect_from_peer(
                &peer,
                "My allowed_peers list has changed, and you're no longer allowed. Bye.",
                false,
                None,
            );
        }
    }

    /// `clear_peer_database()`.
    pub fn clear_peer_database(&mut self) {
        self.potential_peer_db.clear();
    }

    /// `set_total_bandwidth_limit(upload, download)`.
    pub fn set_total_bandwidth_limit(
        &mut self,
        upload_bytes_per_second: u32,
        download_bytes_per_second: u32,
    ) {
        self.rate_limiter.set_upload_limit(upload_bytes_per_second);
        self.rate_limiter
            .set_download_limit(download_bytes_per_second);
    }

    /// `network_get_info()`.
    pub fn network_get_info(&self) -> VariantObject {
        let mut info = fc_base::variant_object::MutableVariantObject::new();
        info.set(
            "listening_on",
            Variant::String(self.actual_listening_endpoint.to_string()),
        );
        info.set(
            "node_public_key",
            Variant::String(self.node_public_key.to_hex()),
        );
        info.set("node_id", Variant::String(self.node_id.to_hex()));
        info.into_object()
    }

    /// `network_get_usage_stats()`.
    pub fn network_get_usage_stats(&self) -> VariantObject {
        let by_second = self
            .avg_net_read_speed_seconds
            .iter()
            .zip(self.avg_net_write_speed_seconds.iter())
            .map(|(read, write)| Variant::Uint64(u64::from(read.saturating_add(*write))))
            .collect();
        let by_minute = self
            .avg_net_read_speed_minutes
            .iter()
            .zip(self.avg_net_write_speed_minutes.iter())
            .map(|(read, write)| Variant::Uint64(u64::from(read.saturating_add(*write))))
            .collect();
        let by_hour = self
            .avg_net_read_speed_hours
            .iter()
            .zip(self.avg_net_write_speed_hours.iter())
            .map(|(read, write)| Variant::Uint64(u64::from(read.saturating_add(*write))))
            .collect();
        let mut result = fc_base::variant_object::MutableVariantObject::new();
        result.set("usage_by_second", Variant::Array(by_second));
        result.set("usage_by_minute", Variant::Array(by_minute));
        result.set("usage_by_hour", Variant::Array(by_hour));
        result.into_object()
    }

    /// `get_call_statistics()`.
    pub fn get_call_statistics(&self) -> VariantObject {
        match &self.delegate {
            Some(delegate) => delegate.get_call_statistics(),
            None => VariantObject::new(),
        }
    }

    /// `merge_address_info_with_potential_peer_database(addresses)`.
    pub fn merge_address_info_with_potential_peer_database(
        &mut self,
        addresses: &[net_core::core_messages::AddressInfo],
    ) -> bool {
        let mut new_information_received = false;
        for address in addresses {
            if address.remote_endpoint.port() == 0 {
                continue;
            }
            let mut updated_peer_record = self
                .potential_peer_db
                .lookup_or_create_entry_for_ep(address.remote_endpoint);
            if address.last_seen_time > updated_peer_record.last_seen_time {
                new_information_received = true;
                updated_peer_record.last_seen_time = address.last_seen_time;
                self.potential_peer_db.update_entry(updated_peer_record);
            }
        }
        new_information_received
    }
}

/// Parse `host:port` and resolve it to endpoints.
///
/// The C++ throws for a missing port, a bad port or an unresolvable host.
pub fn resolve_string_to_ip_endpoints(input: &str) -> Result<Vec<Endpoint>, NodeError> {
    let colon = input.find(':').ok_or_else(|| {
        NodeError::InvalidArgument(format!(
            "Missing required port number in endpoint string \"{input}\""
        ))
    })?;
    let port_text = &input[colon + 1..];
    let port: u16 = port_text
        .parse()
        .map_err(|_| NodeError::InvalidArgument(format!("Bad port: {port_text}")))?;
    let hostname = &input[..colon];
    let endpoints = resolve(hostname, port)?;
    if endpoints.is_empty() {
        return Err(NodeError::Other(format!(
            "The host name can not be resolved: {hostname}"
        )));
    }
    Ok(endpoints)
}

/// The C++ reads `params["key"].as<uint32_t>(1)`: a wrong type throws.
fn variant_u32(params: &VariantObject, key: &str) -> Result<Option<u32>, NodeError> {
    match params.get(key) {
        None => Ok(None),
        Some(value) => match value {
            Variant::Uint64(number) => u32::try_from(*number)
                .map(Some)
                .map_err(|_| NodeError::InvalidArgument(format!("{key} is out of range"))),
            Variant::Int64(number) => u32::try_from(*number)
                .map(Some)
                .map_err(|_| NodeError::InvalidArgument(format!("{key} is out of range"))),
            _ => Err(NodeError::InvalidArgument(format!(
                "{key} must be an integer"
            ))),
        },
    }
}

/// Whether a peer error is a non-blocking socket condition.
pub fn is_would_block(error: &PeerConnectionError) -> bool {
    match error {
        PeerConnectionError::Connection(ConnectionError::Io(io)) => {
            matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::test_support::{loopback_pair, node_with_mock};
    use fc_base::variant::FromVariant;
    use net_peer::peer_connection::ConnectionNegotiationStatus;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn seed_node_strings_parse() {
        let endpoints = resolve_string_to_ip_endpoints("127.0.0.1:1776").unwrap();
        assert_eq!(
            endpoints,
            vec![Endpoint::from_string("127.0.0.1:1776").unwrap()]
        );
        assert!(matches!(
            resolve_string_to_ip_endpoints("127.0.0.1"),
            Err(NodeError::InvalidArgument(_))
        ));
        assert!(matches!(
            resolve_string_to_ip_endpoints("127.0.0.1:notaport"),
            Err(NodeError::InvalidArgument(_))
        ));
    }

    #[test]
    fn peers_install_the_rate_limiter_hooks() {
        let node = node_with_mock();
        node.borrow_mut().set_total_bandwidth_limit(10, 20);
        let peer = node.borrow().make_peer();
        let borrowed = peer.borrow();
        let socket = borrowed.get_socket().get_socket();
        assert!(socket.io_hooks().is_some());
        drop(borrowed);
        drop(peer);
        // New peers share the same group; changing the limit stays visible.
        assert_eq!(node.borrow().rate_limiter.get_upload_limit(), 10);
        assert_eq!(node.borrow().rate_limiter.get_download_limit(), 20);
    }

    #[test]
    fn io_pool_resolves_seed_nodes_off_thread() {
        let node = node_with_mock();
        let pool = std::sync::Arc::new(WorkerPool::new(1));
        node.borrow_mut().set_io_pool(Some(pool));
        node.borrow_mut()
            .resolve_seed_node_and_add("127.0.0.1:4321")
            .unwrap();
        let endpoint = Endpoint::from_string("127.0.0.1:4321").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            node.borrow_mut().poll_async_resolutions();
            if node
                .borrow()
                .potential_peer_db
                .lookup_entry_for_endpoint(endpoint)
                .is_some()
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "resolution did not finish");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn listen_on_an_os_chosen_port() {
        let node = node_with_mock();
        node.borrow_mut().node_configuration.listen_endpoint =
            Endpoint::from_string("127.0.0.1:0").unwrap();
        node.borrow_mut().node_public_key = NodeId::new([3u8; 33]);
        node.borrow_mut().listen_to_p2p_network().unwrap();
        let endpoint = node.borrow().actual_listening_endpoint;
        assert_ne!(endpoint.port(), 0);
        node.borrow_mut().close();
    }

    #[test]
    fn peer_lists_move_between_states() {
        let node = node_with_mock();
        let peer = node.borrow().make_peer();
        {
            let mut this = node.borrow_mut();
            this.handshaking_connections.insert(peer.clone());
            assert_eq!(this.get_number_of_connections(), 1);
            this.move_peer_to_active_list(&peer);
            assert!(this.active_connections.contains(&peer));
            assert!(this.handshaking_connections.is_empty());
            this.move_peer_to_closing_list(&peer);
            assert!(this.closing_connections.contains(&peer));
            assert!(this.active_connections.is_empty());
            this.move_peer_to_terminating_list(&peer);
            assert!(this.terminating_connections.contains(&peer));
            assert!(this.closing_connections.is_empty());
        }
    }

    #[test]
    fn connection_wanting_respects_limits() {
        let node = node_with_mock();
        {
            let mut this = node.borrow_mut();
            this.node_public_key = NodeId::new([3u8; 33]);
            this.connect_to_p2p_network();
            this.maximum_number_of_connections = 2;
            this.desired_number_of_connections = 1;
            assert!(this.is_accepting_new_connections());
            assert!(this.is_wanting_new_connections());
            let first = this.make_peer();
            let second = this.make_peer();
            this.handshaking_connections.insert(first);
            assert!(!this.is_wanting_new_connections());
            this.handshaking_connections.insert(second);
            // The C++ accepts while count <= maximum.
            assert!(this.is_accepting_new_connections());
            this.maximum_number_of_connections = 1;
            assert!(!this.is_accepting_new_connections());
        }
    }

    #[test]
    fn peer_lookup_by_endpoint_and_node_id() {
        let node = node_with_mock();
        let endpoint = Endpoint::from_string("127.0.0.1:9999").unwrap();
        let peer = node.borrow().make_peer();
        peer.borrow_mut().set_remote_endpoint(Some(endpoint));
        peer.borrow_mut().direction = net_core::core_messages::PeerConnectionDirection::Outbound;
        peer.borrow_mut().node_id = NodeId::new([5u8; 33]);
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(peer.clone());
            assert!(this.get_active_conn_for_endpoint(endpoint).is_some());
            assert!(this.get_connection_for_endpoint(endpoint).is_some());
            assert!(this.is_connected_to_endpoint(endpoint));
            assert!(this.get_peer_by_node_id(&NodeId::new([5u8; 33])).is_some());
            assert!(this.get_peer_by_node_id(&NodeId::new([6u8; 33])).is_none());
            assert!(
                this.get_active_conn_for_endpoint(Endpoint::default())
                    .is_none()
            );
        }
    }

    #[test]
    fn endpoint_lookup_covers_handshaking_and_additional_endpoints() {
        let node = node_with_mock();
        let endpoint = Endpoint::from_string("127.0.0.1:7000").unwrap();
        let extra = Endpoint::from_string("127.0.0.1:7001").unwrap();
        let peer = crate::node::test_support::detached_peer(&node);
        peer.borrow_mut().set_remote_endpoint(Some(endpoint));
        peer.borrow_mut().additional_inbound_endpoints.insert(extra);
        node.borrow_mut().handshaking_connections.insert(peer);
        assert!(
            node.borrow()
                .get_connection_for_endpoint(endpoint)
                .is_some()
        );
        assert!(node.borrow().get_connection_for_endpoint(extra).is_some());
        assert!(
            !node
                .borrow()
                .is_connected_to_endpoint(Endpoint::from_string("127.0.0.1:7002").unwrap())
        );
    }

    #[test]
    fn hello_from_ourselves_over_loopback_is_rejected() {
        let node = node_with_mock();
        node.borrow_mut().node_configuration.private_key = PrivateKey([4u8; 32]);
        let public_key = node
            .borrow()
            .node_configuration
            .private_key
            .public_key()
            .unwrap();
        node.borrow_mut().node_public_key = public_key;
        let (client, server) = loopback_pair(&node);
        node.borrow_mut()
            .handshaking_connections
            .insert(client.clone());
        node.borrow_mut().send_hello_message(&client).unwrap();
        assert_eq!(
            client.borrow().negotiation_status,
            ConnectionNegotiationStatus::HelloSent
        );
        server.borrow_mut().read_and_dispatch_message().unwrap();
        node.borrow_mut().process_events();
        // Both peers belong to the same node, so the node_id in the hello's
        // user data is our own and the hello is rejected as a self connection
        // (the two-node test covers the accepted path).
        assert_eq!(
            server.borrow().their_state,
            TheirConnectionState::ConnectionRejected
        );
    }

    #[test]
    fn connect_loop_skips_endpoints_we_are_connected_to() {
        let node = node_with_mock();
        let endpoint = Endpoint::from_string("127.0.0.1:7100").unwrap();
        let peer = crate::node::test_support::detached_peer(&node);
        peer.borrow_mut().set_remote_endpoint(Some(endpoint));
        {
            let mut this = node.borrow_mut();
            this.node_public_key = NodeId::new([6u8; 33]);
            this.connect_to_p2p_network();
            this.handshaking_connections.insert(peer);
            this.potential_peer_db
                .update_entry(net_peer::peer_database::PotentialPeerRecord::new(endpoint));
            this.p2p_network_connect_loop_once();
        }
        let record = node
            .borrow()
            .potential_peer_db
            .lookup_entry_for_endpoint(endpoint)
            .unwrap();
        assert_eq!(record.last_connection_attempt_time, TimePointSec::default());
        assert_eq!(node.borrow().handshaking_connections.len(), 1);
    }

    #[test]
    fn connect_loop_connects_to_database_peers() {
        let node = node_with_mock();
        let port;
        {
            let mut this = node.borrow_mut();
            this.node_public_key = NodeId::new([6u8; 33]);
            this.connect_to_p2p_network();
            this.node_configuration.private_key = PrivateKey([6u8; 32]);
            this.node_public_key = this.node_configuration.private_key.public_key().unwrap();
            this.node_configuration.listen_endpoint = Endpoint::from_string("127.0.0.1:0").unwrap();
            this.listen_to_p2p_network().unwrap();
            port = this.actual_listening_endpoint.port();
            this.shared_secret_override = Some(crate::node::test_support::shared_secret(51));
            this.potential_peer_db
                .update_entry(net_peer::peer_database::PotentialPeerRecord::new(
                    Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap(),
                ));
            this.p2p_network_connect_loop_once();
        }
        assert_eq!(node.borrow().handshaking_connections.len(), 1);

        let accepted = node.borrow_mut().accept_once().unwrap();
        assert!(accepted.is_some());
        assert_eq!(node.borrow().handshaking_connections.len(), 2);
    }

    #[test]
    fn listen_falls_back_to_port_zero_when_the_port_is_busy() {
        let mut occupied = platform_net::tcp_socket::TcpServer::new();
        occupied
            .listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap())
            .unwrap();
        let busy_port = occupied.get_port().unwrap();

        let node = node_with_mock();
        {
            let mut this = node.borrow_mut();
            this.node_public_key = NodeId::new([3u8; 33]);
            this.node_configuration.listen_endpoint =
                Endpoint::from_string(&format!("127.0.0.1:{busy_port}")).unwrap();
            this.node_configuration.wait_if_endpoint_is_busy = false;
            this.listen_to_p2p_network().unwrap();
            assert_ne!(this.actual_listening_endpoint.port(), busy_port);
            assert_ne!(this.actual_listening_endpoint.port(), 0);
        }
    }

    #[test]
    fn allowed_peers_change_disconnects_others() {
        let node = node_with_mock();
        let allowed = NodeId::new([1u8; 33]);
        let blocked = NodeId::new([2u8; 33]);
        let peer = crate::node::test_support::detached_peer(&node);
        peer.borrow_mut().node_id = blocked;
        node.borrow_mut().active_connections.insert(peer.clone());
        node.borrow_mut().set_allowed_peers(&[allowed]);
        assert!(node.borrow().closing_connections.contains(&peer));
        assert!(node.borrow().allowed_peers.contains(&allowed));
    }

    #[test]
    fn fetch_updated_peer_lists_requests_addresses_and_prunes_failed_items() {
        let node = node_with_mock();
        let (peer, _server) = loopback_pair(&node);
        let stale = net_core::core_messages::ItemId::new(
            1000,
            net_core::core_messages::ItemHash::default(),
        );
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(peer.clone());
            this.recently_failed_items
                .insert(stale, TimePointSec::new(0));
            this.fetch_updated_peer_lists_loop_once();
        }
        assert!(peer.borrow().expecting_address_message);
        assert!(node.borrow().recently_failed_items.is_empty());
    }

    #[test]
    fn bandwidth_monitor_records_a_sample() {
        let node = node_with_mock();
        {
            let mut this = node.borrow_mut();
            this.bandwidth_monitor_loop_once();
            assert_eq!(this.avg_net_read_speed_seconds.len(), 1);
            assert_eq!(this.avg_net_write_speed_seconds.len(), 1);
            assert_ne!(this.bandwidth_monitor_last_update_time, TimePointSec::min());
        }
    }

    #[test]
    fn kill_inactive_conns_disconnects_timed_out_handshaking_peers() {
        let node = node_with_mock();
        let peer = crate::node::test_support::detached_peer(&node);
        {
            let mut this = node.borrow_mut();
            this.recent_block_interval_seconds = 1;
            peer.borrow_mut().connection_initiation_time =
                TimePoint::new(fc_base::time::Microseconds::new(0));
            this.handshaking_connections.insert(peer.clone());
            this.kill_inactive_conns_loop_once();
        }
        assert!(node.borrow().terminating_connections.contains(&peer));
        assert!(peer.borrow().connection_closed_error.is_some());
    }

    #[test]
    fn peer_status_variant_round_trip() {
        let mut info = fc_base::variant_object::MutableVariantObject::new();
        info.set("subver", Variant::String("peer/1".to_string()));
        let status = crate::node::PeerStatus {
            version: 3,
            host: Endpoint::from_string("127.0.0.1:42").unwrap(),
            info: info.into_object(),
        };
        let variant = status.to_variant(5).unwrap();
        let restored = crate::node::PeerStatus::from_variant(&variant, 5).unwrap();
        assert_eq!(restored.version, 3);
        assert_eq!(restored.host, status.host);
        assert!(
            restored
                .info
                .get("subver")
                .unwrap()
                .identical(&Variant::String("peer/1".to_string()))
        );
    }

    #[test]
    fn run_loops_once_drives_the_enabled_loops() {
        let node = crate::node::Node::new("test");
        let (delegate, _state) = crate::node::test_support::MockDelegate::new();
        node.set_node_delegate(Box::new(delegate));
        node.my().borrow_mut().node_public_key = NodeId::new([3u8; 33]);
        node.connect_to_p2p_network();
        node.run_loops_once();
        node.run_loops_once();
        node.close();
        assert!(node.my().borrow().loops.all_stopped());
    }

    #[test]
    fn kill_inactive_conns_disconnects_peers_with_timed_out_requests() {
        let node = node_with_mock();
        let (client, accepted) = loopback_pair(&node);
        // A recent received message, so the peer is not "inactive".
        client
            .borrow_mut()
            .send_message(net_core::message::Message::with_data(1234, vec![1]), None)
            .unwrap();
        accepted.borrow_mut().read_and_dispatch_message().unwrap();
        {
            let mut this = node.borrow_mut();
            this.recent_block_interval_seconds = 1;
            accepted.borrow_mut().connection_initiation_time = TimePoint::now();
            accepted.borrow_mut().items_requested_from_peer.insert(
                net_core::core_messages::ItemId::new(
                    1234,
                    net_core::core_messages::ItemHash::default(),
                ),
                TimePoint::new(fc_base::time::Microseconds::new(0)),
            );
            this.active_connections.insert(accepted.clone());
            this.kill_inactive_conns_loop_once();
        }
        assert!(node.borrow().terminating_connections.contains(&accepted));
    }

    #[test]
    fn kill_inactive_conns_sends_keepalives() {
        let node = node_with_mock();
        let (client, accepted) = loopback_pair(&node);
        {
            let mut this = node.borrow_mut();
            this.recent_block_interval_seconds = 1;
            accepted.borrow_mut().connection_initiation_time =
                TimePoint::now() - fc_base::time::seconds(7);
            this.active_connections.insert(accepted.clone());
            this.kill_inactive_conns_loop_once();
        }
        client.borrow_mut().read_and_dispatch_message().unwrap();
        let messages = crate::node::test_support::pop_inbox_messages(&node);
        assert_eq!(messages.len(), 1);
        assert!(
            messages[0]
                .as_message::<net_core::core_messages::CurrentTimeRequestMessage>()
                .is_ok()
        );
    }

    #[test]
    fn add_node_fills_the_peer_database_and_add_once_list() {
        let node = node_with_mock();
        let endpoint = Endpoint::from_string("127.0.0.1:1234").unwrap();
        node.borrow_mut().add_node(endpoint);
        assert_eq!(node.borrow().add_once_node_list.len(), 1);
        assert!(
            node.borrow()
                .potential_peer_db
                .lookup_entry_for_endpoint(endpoint)
                .is_some()
        );
    }

    #[test]
    fn advanced_parameters_round_trip() {
        let node = node_with_mock();
        let mut params = fc_base::variant_object::MutableVariantObject::new();
        params.set("desired_number_of_connections", Variant::Uint64(5));
        params.set("maximum_number_of_connections", Variant::Uint64(4));
        params.set("max_sync_blocks_per_peer", Variant::Uint64(7));
        node.borrow_mut()
            .set_advanced_node_parameters(&params.into_object())
            .unwrap();
        let this = node.borrow();
        assert_eq!(this.desired_number_of_connections, 4);
        assert_eq!(this.maximum_number_of_connections, 4);
        assert_eq!(this.max_sync_blocks_per_peer, 7);
        let returned = this.get_advanced_node_parameters();
        assert_eq!(
            returned.get("max_sync_blocks_per_peer"),
            Some(&Variant::Uint64(7))
        );
        drop(this);
        let mut bad = fc_base::variant_object::MutableVariantObject::new();
        bad.set(
            "desired_number_of_connections",
            Variant::String("x".to_string()),
        );
        assert!(
            node.borrow_mut()
                .set_advanced_node_parameters(&bad.into_object())
                .is_err()
        );
    }

    #[test]
    fn network_info_and_usage_stats_have_the_cpp_shape() {
        let node = node_with_mock();
        {
            let mut this = node.borrow_mut();
            this.node_id = NodeId::new([1u8; 33]);
            this.node_public_key = NodeId::new([2u8; 33]);
            this.actual_listening_endpoint = Endpoint::from_string("127.0.0.1:42").unwrap();
            this.update_bandwidth_data(10, 20);
            this.update_bandwidth_data(1, 2);
        }
        let info = node.borrow().network_get_info();
        assert_eq!(
            info.get("listening_on"),
            Some(&Variant::String("127.0.0.1:42".to_string()))
        );
        assert_eq!(
            info.get("node_id"),
            Some(&Variant::String(NodeId::new([1u8; 33]).to_hex()))
        );
        let usage = node.borrow().network_get_usage_stats();
        assert!(
            usage
                .get("usage_by_second")
                .unwrap()
                .identical(&Variant::Array(vec![
                    Variant::Uint64(30),
                    Variant::Uint64(3)
                ]))
        );
    }

    #[test]
    fn connected_peer_status_lists_the_fields() {
        let node = node_with_mock();
        let endpoint = Endpoint::from_string("127.0.0.1:5555").unwrap();
        let peer = node.borrow().make_peer();
        peer.borrow_mut().set_remote_endpoint(Some(endpoint));
        peer.borrow_mut().user_agent = "peer/1".to_string();
        peer.borrow_mut().direction = net_core::core_messages::PeerConnectionDirection::Inbound;
        node.borrow_mut().active_connections.insert(peer);
        let statuses = node.borrow_mut().get_connected_peers();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].host, endpoint);
        assert_eq!(statuses[0].version, 0);
        let info = &statuses[0].info;
        assert_eq!(
            info.get("subver"),
            Some(&Variant::String("peer/1".to_string()))
        );
        assert!(info.get("inbound").unwrap().identical(&Variant::Bool(true)));
        assert_eq!(
            info.get("services"),
            Some(&Variant::String("00000001".to_string()))
        );
        assert!(info.get("current_head_block_number").is_some());
    }

    #[test]
    fn bandwidth_data_rolls_up() {
        let mut node = crate::node::NodeImpl::new("test");
        for _ in 0..60 {
            node.update_bandwidth_data(2, 1);
        }
        assert_eq!(node.avg_net_read_speed_minutes.len(), 1);
        assert_eq!(*node.avg_net_read_speed_minutes.iter().next().unwrap(), 2);
        assert_eq!(*node.avg_net_write_speed_minutes.iter().next().unwrap(), 1);
        assert_eq!(node.avg_net_usage_second_counter, 0);
        assert_eq!(node.avg_net_usage_minute_counter, 1);
    }

    #[test]
    fn listen_endpoint_settings_are_saved() {
        let dir = std::env::temp_dir().join(format!(
            "net-node-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let node = node_with_mock();
        {
            let mut this = node.borrow_mut();
            this.load_configuration(&dir).unwrap();
            this.set_listen_endpoint(Endpoint::from_string("127.0.0.1:12345").unwrap(), true);
            this.set_inbound_endpoint(Endpoint::from_string("10.1.2.3:5").unwrap());
            this.set_accept_incoming_connections(false);
            this.set_connect_to_new_peers(false);
        }
        assert!(dir.join(NODE_CONFIGURATION_FILENAME).exists());
        {
            let mut this = node.borrow_mut();
            this.node_configuration = crate::node::NodeConfiguration::new();
            this.load_configuration(&dir).unwrap();
        }
        let this = node.borrow();
        assert_eq!(
            this.node_configuration.listen_endpoint,
            Endpoint::from_string("127.0.0.1:12345").unwrap()
        );
        assert_eq!(
            this.node_configuration.inbound_endpoint,
            Some(Endpoint::from_string("10.1.2.3:5").unwrap())
        );
        assert!(!this.node_configuration.accept_incoming_connections);
        assert!(!this.node_configuration.connect_to_new_peers);
        assert!(!this.node_public_key.is_empty());
        drop(this);
        // Close before removing the directory, or the drop of the node writes
        // the peer database back into it.
        node.borrow_mut().close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn advertise_algorithm_selects_a_builder() {
        let node = node_with_mock();
        node.borrow_mut()
            .set_advertise_algorithm("list", &["127.0.0.1:1".to_string()])
            .unwrap();
        assert!(
            node.borrow()
                .address_builder
                .as_ref()
                .unwrap()
                .should_advertise(&Endpoint::from_string("127.0.0.1:1").unwrap())
        );
        node.borrow_mut()
            .set_advertise_algorithm("nothing", &[])
            .unwrap();
        assert!(node.borrow().address_builder.is_none());
        node.borrow_mut()
            .set_advertise_algorithm("other", &[])
            .unwrap();
        assert!(node.borrow().address_builder.is_some());
        assert!(
            node.borrow_mut()
                .set_advertise_algorithm("list", &[])
                .is_err()
        );
        let _: Rc<RefCell<crate::node::NodeImpl>> = node;
    }
}
