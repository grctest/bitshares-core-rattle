//! `address_builder`: decides which of our connected peers to advertise in
//! reply to an `address_request_message`.
//!
//! The C++ has a base class with a non-virtual `build` and four
//! implementations chosen by `set_advertise_algorithm`: advertise all peers
//! (the default), only a configured list, all but a configured list, or
//! nothing. The list is parsed from endpoint strings, and a malformed entry is
//! logged and skipped.

use std::collections::BTreeSet;

use fc_base::time::{TimePoint, TimePointSec};
use net_core::core_messages::{AddressInfo, AddressMessage};
use platform_net::ip::Endpoint;

use crate::error::NodeError;
use crate::node::NodeImpl;

/// `node_impl::address_builder`.
pub trait AddressBuilder {
    /// Whether this endpoint may be advertised.
    fn should_advertise(&self, endpoint: &Endpoint) -> bool;

    /// `build(impl, reply)`: fill an `address_message` with the active peers
    /// that should be advertised.
    ///
    /// The C++ takes a lock on the active connection set and updates each
    /// peer's `last_seen_time` in the peer database as it goes.
    fn build(&self, node: &mut NodeImpl, reply: &mut AddressMessage) {
        reply.addresses.clear();
        let peers = node.active_connections.snapshot();
        reply.addresses.reserve(peers.len());
        let now = TimePointSec::from(TimePoint::now());
        for active_peer in peers {
            // Only advertise peers that are allowed and connected. An
            // outbound peer's inbound endpoint is the endpoint we connected
            // to; an inbound peer's is what it told us, possibly port 0.
            let (inbound_endpoint, round_trip_delay, node_id, direction, firewalled) = {
                let peer = active_peer.borrow();
                (
                    peer.get_endpoint_for_connecting(),
                    peer.round_trip_delay,
                    peer.node_id,
                    peer.direction,
                    peer.is_firewalled,
                )
            };
            if let Some(inbound_endpoint) = inbound_endpoint {
                if self.should_advertise(&inbound_endpoint) {
                    node.update_address_seen_time(&active_peer);
                    reply.addresses.push(AddressInfo::new(
                        inbound_endpoint,
                        now,
                        round_trip_delay,
                        node_id,
                        direction,
                        firewalled,
                    ));
                }
            }
        }
    }
}

/// The common part of the list and exclude-list builders: a set of endpoints
/// parsed from strings.
#[derive(Clone, Debug, Default)]
pub struct GenericListAddressBuilder {
    /// The parsed endpoints.
    pub list: BTreeSet<Endpoint>,
}

impl GenericListAddressBuilder {
    /// Parse the list. The C++ asserts that it is not empty and warns about
    /// entries that do not parse.
    pub fn new(address_list: &[String]) -> Result<Self, NodeError> {
        if address_list.is_empty() {
            return Err(NodeError::InvalidArgument(
                "The peer node list must not be empty".to_string(),
            ));
        }
        let mut list = BTreeSet::new();
        for text in address_list {
            match Endpoint::from_string(text) {
                Ok(endpoint) => {
                    list.insert(endpoint);
                }
                Err(error) => {
                    eprintln!("Address {text} invalid: {error}");
                }
            }
        }
        Ok(GenericListAddressBuilder { list })
    }
}

/// Advertise only the endpoints in the configured list.
#[derive(Clone, Debug)]
pub struct ListAddressBuilder {
    /// The parsed list.
    pub inner: GenericListAddressBuilder,
}

impl ListAddressBuilder {
    /// Parse the list.
    pub fn new(address_list: &[String]) -> Result<Self, NodeError> {
        Ok(ListAddressBuilder {
            inner: GenericListAddressBuilder::new(address_list)?,
        })
    }
}

impl AddressBuilder for ListAddressBuilder {
    fn should_advertise(&self, endpoint: &Endpoint) -> bool {
        self.inner.list.contains(endpoint)
    }
}

/// Advertise every connected peer except the endpoints in the configured
/// list.
#[derive(Clone, Debug)]
pub struct ExcludeAddressBuilder {
    /// The parsed list.
    pub inner: GenericListAddressBuilder,
}

impl ExcludeAddressBuilder {
    /// Parse the list.
    pub fn new(address_list: &[String]) -> Result<Self, NodeError> {
        Ok(ExcludeAddressBuilder {
            inner: GenericListAddressBuilder::new(address_list)?,
        })
    }
}

impl AddressBuilder for ExcludeAddressBuilder {
    fn should_advertise(&self, endpoint: &Endpoint) -> bool {
        !self.inner.list.contains(endpoint)
    }
}

/// Advertise every connected peer (the default).
#[derive(Clone, Copy, Debug, Default)]
pub struct AllAddressBuilder;

impl AllAddressBuilder {
    /// `node_impl::address_builder::create_default_address_builder()`.
    pub fn create_default_address_builder() -> Box<dyn AddressBuilder> {
        Box::new(AllAddressBuilder)
    }
}

impl AddressBuilder for AllAddressBuilder {
    fn should_advertise(&self, _endpoint: &Endpoint) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::test_support::{detached_peer, node_and_mock};

    fn endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    #[test]
    fn build_advertises_active_peers() {
        let (node, _mock) = node_and_mock();
        let peer = detached_peer(&node);
        let inbound = endpoint(4100);
        {
            let mut peer_ref = peer.borrow_mut();
            peer_ref.remote_inbound_endpoint = Some(inbound);
            peer_ref.direction = net_core::core_messages::PeerConnectionDirection::Outbound;
            peer_ref.node_id = net_core::core_messages::NodeId::new([7u8; 33]);
        }
        node.borrow_mut().active_connections.insert(peer);
        let mut reply = AddressMessage::default();
        AllAddressBuilder.build(&mut node.borrow_mut(), &mut reply);
        assert_eq!(reply.addresses.len(), 1);
        assert_eq!(reply.addresses[0].remote_endpoint, inbound);
        assert_eq!(
            reply.addresses[0].node_id,
            net_core::core_messages::NodeId::new([7u8; 33])
        );
        assert_eq!(
            reply.addresses[0].direction.value,
            net_core::core_messages::PeerConnectionDirection::Outbound
        );
    }

    #[test]
    fn build_skips_peers_without_an_inbound_endpoint() {
        let (node, _mock) = node_and_mock();
        let peer = detached_peer(&node);
        node.borrow_mut().active_connections.insert(peer);
        let mut reply = AddressMessage::default();
        AllAddressBuilder.build(&mut node.borrow_mut(), &mut reply);
        assert!(reply.addresses.is_empty());
    }

    #[test]
    fn list_builder_only_advertises_members() {
        let builder = ListAddressBuilder::new(&["127.0.0.1:10".to_string()]).unwrap();
        assert!(builder.should_advertise(&endpoint(10)));
        assert!(!builder.should_advertise(&endpoint(11)));
    }

    #[test]
    fn exclude_builder_advertises_everyone_else() {
        let builder = ExcludeAddressBuilder::new(&["127.0.0.1:10".to_string()]).unwrap();
        assert!(!builder.should_advertise(&endpoint(10)));
        assert!(builder.should_advertise(&endpoint(11)));
    }

    #[test]
    fn all_builder_advertises_everything() {
        assert!(AllAddressBuilder.should_advertise(&endpoint(1)));
        assert!(AllAddressBuilder.should_advertise(&endpoint(65535)));
    }

    #[test]
    fn empty_list_is_an_error_and_bad_entries_are_skipped() {
        assert!(matches!(
            GenericListAddressBuilder::new(&[]),
            Err(NodeError::InvalidArgument(_))
        ));
        let builder = GenericListAddressBuilder::new(&[
            "not an endpoint".to_string(),
            "127.0.0.1:5".to_string(),
        ])
        .unwrap();
        assert_eq!(builder.list.len(), 1);
        assert!(builder.list.contains(&endpoint(5)));
    }
}
