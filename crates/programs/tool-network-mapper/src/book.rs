//! The three node maps and the `network_graph.dot` writer.
//!
//! The C++ lambdas are `update_info_by_probe` and
//! `update_info_by_address_info`; the dot text is the tail of `main`.
//! [`AddressBook`] owns the maps:
//!
//! | C++ | field |
//! |---|---|
//! | `address_info_by_node_id` | [`AddressBook::address_info_by_node_id`] |
//! | `connections_by_node_id` | [`AddressBook::connections_by_node_id`] |
//! | `node_id_by_endpoint` | [`AddressBook::node_id_by_endpoint`] |
//!
//! The C++ uses `std::map`, so iteration order is the key order; the port uses
//! [`BTreeMap`], which has the same order (`node_id_t` is a byte array and
//! `endpoint` compares address then port).

use std::collections::{BTreeMap, BTreeSet};

use fc_base::time::{Microseconds, TimePointSec};
use fc_io::enum_type::EnumType;
use net_core::core_messages::{AddressInfo, FirewalledState, NodeId, PeerConnectionDirection};
use platform_net::ip::Endpoint;

use crate::queue::NodeQueue;

/// The maps of the C++ `main`.
#[derive(Clone, Debug, Default)]
pub struct AddressBook {
    /// `address_info_by_node_id`.
    pub address_info_by_node_id: BTreeMap<NodeId, AddressInfo>,
    /// `connections_by_node_id`.
    pub connections_by_node_id: BTreeMap<NodeId, Vec<AddressInfo>>,
    /// `node_id_by_endpoint`.
    pub node_id_by_endpoint: BTreeMap<Endpoint, NodeId>,
}

impl AddressBook {
    /// An empty book.
    pub fn new() -> Self {
        AddressBook::default()
    }

    /// `update_info_by_probe`: a finished probe's own address and its peers.
    pub fn update_by_probe(&mut self, node_id: NodeId, remote: Endpoint, peers: &[AddressInfo]) {
        let this_node_info = AddressInfo::new(
            remote,
            TimePointSec::default(),
            Microseconds::default(),
            node_id,
            PeerConnectionDirection::Outbound,
            FirewalledState::NotFirewalled,
        );
        // Note: the C++ updates if it already exists (usually unlikely).
        self.connections_by_node_id
            .insert(node_id, peers.to_vec());
        self.address_info_by_node_id.insert(node_id, this_node_info);
        self.node_id_by_endpoint.insert(remote, node_id);
    }

    /// `update_info_by_address_info`: learn one address a peer reported.
    ///
    /// Returns whether the endpoint was newly queued.
    pub fn update_by_address_info(
        &mut self,
        info: &AddressInfo,
        my_node_id: NodeId,
        nodes: &mut NodeQueue,
    ) -> bool {
        // We should not be in the list, be defensive.
        if info.node_id == my_node_id {
            return false;
        }
        let queued = nodes.enqueue(info.remote_endpoint);
        match self.address_info_by_node_id.get_mut(&info.node_id) {
            None => {
                let mut stored = *info;
                // Set it to unknown here, we will check later.
                stored.firewalled = EnumType::new(FirewalledState::Unknown);
                self.address_info_by_node_id.insert(info.node_id, stored);
            }
            Some(stored) => {
                // Replace private or local addresses with public addresses
                // when possible.
                if !stored.remote_endpoint.address().is_public_address()
                    && info.remote_endpoint.address().is_public_address()
                {
                    stored.remote_endpoint = info.remote_endpoint;
                }
            }
        }
        queued
    }

    /// The `network_graph.dot` contents.
    ///
    /// The C++ indexes the maps with `operator[]` while writing, which inserts
    /// missing entries; this clones the maps locally and does the same with
    /// `entry().or_default()` so that the output matches, including the
    /// zero seed node when `seed_node` was never discovered.
    pub fn render_dot(&self, seed_node: Endpoint, my_node_id: NodeId) -> String {
        let mut address_info_by_node_id = self.address_info_by_node_id.clone();
        let connections_by_node_id = self.connections_by_node_id.clone();

        let mut seed_node_id = NodeId::default();
        let mut non_firewalled_nodes_set: BTreeSet<NodeId> = BTreeSet::new();
        for (node_id, address_info_for_node) in &address_info_by_node_id {
            if address_info_for_node.remote_endpoint == seed_node {
                seed_node_id = *node_id;
            }
            if address_info_for_node.firewalled.value == FirewalledState::NotFirewalled {
                non_firewalled_nodes_set.insert(*node_id);
            }
        }

        let seed_node_connections: Vec<AddressInfo> = connections_by_node_id
            .get(&seed_node_id)
            .cloned()
            .unwrap_or_default();
        let mut seed_node_connections_set: BTreeSet<NodeId> = BTreeSet::new();
        let mut seed_node_non_fw_connections: BTreeSet<NodeId> = BTreeSet::new();
        for info in &seed_node_connections {
            seed_node_connections_set.insert(info.node_id);
            if non_firewalled_nodes_set.contains(&info.node_id) {
                seed_node_non_fw_connections.insert(info.node_id);
            }
        }
        let mut seed_node_missing_connections: BTreeSet<NodeId> =
            non_firewalled_nodes_set.difference(&seed_node_connections_set).copied().collect();
        seed_node_missing_connections.remove(&seed_node_id);

        let mut dot = String::new();
        dot.push_str("graph G {\n");
        dot.push_str(&format!(
            "  // Total {} nodes, firewalled: {}, non-firewalled: {}\n",
            address_info_by_node_id.len(),
            address_info_by_node_id.len() - non_firewalled_nodes_set.len(),
            non_firewalled_nodes_set.len()
        ));
        let seed_info = address_info_by_node_id.entry(seed_node_id).or_default();
        dot.push_str(&format!(
            "  // Seed node is {} id: {}\n",
            seed_info.remote_endpoint,
            seed_node_id.to_hex()
        ));
        dot.push_str(&format!(
            "  // Seed node is connected to {} nodes\n",
            connections_by_node_id.get(&seed_node_id).map_or(0, Vec::len)
        ));
        dot.push_str(&format!(
            "  // Seed node is connected to {} non-firewalled nodes:\n",
            seed_node_non_fw_connections.len()
        ));
        for id in &seed_node_non_fw_connections {
            dot.push_str(&format!(
                "  //           {}\n",
                address_info_by_node_id
                    .entry(*id)
                    .or_default()
                    .remote_endpoint
            ));
        }
        dot.push_str(&format!(
            "  // Seed node is missing connections to {} non-firewalled nodes:\n",
            seed_node_missing_connections.len()
        ));
        for id in &seed_node_missing_connections {
            dot.push_str(&format!(
                "  //           {}\n",
                address_info_by_node_id
                    .entry(*id)
                    .or_default()
                    .remote_endpoint
            ));
        }

        dot.push_str("  layout=\"circo\";\n");

        for (node_id, address_info_for_node) in &address_info_by_node_id {
            dot.push_str(&format!(
                "  \"{}\"[label=\"{}\"",
                node_id.to_hex(),
                address_info_for_node.remote_endpoint
            ));
            if address_info_for_node.firewalled.value != FirewalledState::NotFirewalled {
                dot.push_str(",shape=rectangle");
            }
            dot.push_str("];\n");
        }

        for (node_id, connections) in &connections_by_node_id {
            for this_connection in connections {
                // We should not be in the list, just be defensive here.
                if this_connection.node_id != my_node_id {
                    dot.push_str(&format!(
                        "  \"{}\" -- \"{}\";\n",
                        node_id.to_hex(),
                        this_connection.node_id.to_hex()
                    ));
                }
            }
        }

        dot.push_str("}\n");
        dot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(text: &str) -> Endpoint {
        Endpoint::from_string(text).unwrap()
    }

    fn node_id(byte: u8) -> NodeId {
        NodeId::new([byte; 33])
    }

    fn address_info(endpoint_text: &str, id: u8, firewalled: FirewalledState) -> AddressInfo {
        AddressInfo::new(
            endpoint(endpoint_text),
            TimePointSec::default(),
            Microseconds::default(),
            node_id(id),
            PeerConnectionDirection::Outbound,
            firewalled,
        )
    }

    #[test]
    fn a_finished_probe_fills_all_three_maps() {
        let mut book = AddressBook::new();
        let peers = vec![address_info("2.2.2.2:2", 2, FirewalledState::Unknown)];
        book.update_by_probe(node_id(1), endpoint("1.1.1.1:1"), &peers);
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].remote_endpoint,
            endpoint("1.1.1.1:1")
        );
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].direction.value,
            PeerConnectionDirection::Outbound
        );
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].firewalled.value,
            FirewalledState::NotFirewalled
        );
        assert_eq!(book.connections_by_node_id[&node_id(1)], peers);
        assert_eq!(book.node_id_by_endpoint[&endpoint("1.1.1.1:1")], node_id(1));
    }

    #[test]
    fn our_own_address_is_ignored() {
        let mut book = AddressBook::new();
        let mut nodes = NodeQueue::new();
        let info = address_info("1.1.1.1:1", 9, FirewalledState::Unknown);
        assert!(!book.update_by_address_info(&info, node_id(9), &mut nodes));
        assert!(book.address_info_by_node_id.is_empty());
        assert!(nodes.is_empty());
    }

    #[test]
    fn a_new_address_is_queued_and_stored_as_unknown_firewalled() {
        let mut book = AddressBook::new();
        let mut nodes = NodeQueue::new();
        let info = address_info("1.1.1.1:1", 1, FirewalledState::NotFirewalled);
        assert!(book.update_by_address_info(&info, node_id(9), &mut nodes));
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].firewalled.value,
            FirewalledState::Unknown
        );
        // The second time it is neither queued again nor re-added.
        assert!(!book.update_by_address_info(&info, node_id(9), &mut nodes));
        assert_eq!(nodes.len(), 1);
    }

    #[test]
    fn a_private_address_is_replaced_by_a_public_one() {
        let mut book = AddressBook::new();
        let mut nodes = NodeQueue::new();
        let private = address_info("10.0.0.1:1", 1, FirewalledState::Unknown);
        let public = address_info("8.8.8.8:1", 1, FirewalledState::Unknown);
        book.update_by_address_info(&private, node_id(9), &mut nodes);
        book.update_by_address_info(&public, node_id(9), &mut nodes);
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].remote_endpoint,
            endpoint("8.8.8.8:1")
        );
        // ... but a public address is never replaced by a private one.
        let other_private = address_info("10.0.0.2:2", 1, FirewalledState::Unknown);
        book.update_by_address_info(&other_private, node_id(9), &mut nodes);
        assert_eq!(
            book.address_info_by_node_id[&node_id(1)].remote_endpoint,
            endpoint("8.8.8.8:1")
        );
    }

    #[test]
    fn a_visited_address_is_not_queued_again() {
        let mut book = AddressBook::new();
        let mut nodes = NodeQueue::new();
        nodes.mark_visited(endpoint("1.1.1.1:1"));
        let info = address_info("1.1.1.1:1", 1, FirewalledState::Unknown);
        assert!(!book.update_by_address_info(&info, node_id(9), &mut nodes));
        assert!(nodes.is_empty());
        // It is still recorded in the address book.
        assert!(book.address_info_by_node_id.contains_key(&node_id(1)));
    }

    #[test]
    fn the_dot_graph_reports_the_seed_and_its_edges() {
        let mut book = AddressBook::new();
        let seed_endpoint = endpoint("1.1.1.1:1");
        let other_endpoint = endpoint("2.2.2.2:2");
        book.update_by_probe(node_id(1), seed_endpoint, &[]);
        book.update_by_probe(
            node_id(2),
            other_endpoint,
            &[address_info("3.3.3.3:3", 3, FirewalledState::Unknown)],
        );
        // Peer 2 is not firewalled and connects to 3.
        book.connections_by_node_id.insert(
            node_id(2),
            vec![address_info("3.3.3.3:3", 3, FirewalledState::Unknown)],
        );
        book.connections_by_node_id
            .insert(node_id(1), vec![address_info("2.2.2.2:2", 2, FirewalledState::Unknown)]);
        let dot = book.render_dot(seed_endpoint, node_id(99));
        assert!(dot.starts_with("graph G {\n"));
        assert!(dot.ends_with("}\n"));
        assert!(dot.contains("// Total 2 nodes, firewalled: 0, non-firewalled: 2"));
        assert!(dot.contains(&format!("// Seed node is {seed_endpoint} id: {}", node_id(1).to_hex())));
        assert!(dot.contains("// Seed node is connected to 1 nodes"));
        assert!(dot.contains("// Seed node is connected to 1 non-firewalled nodes:"));
        assert!(dot.contains(&format!(
            "  \"{}\" -- \"{}\";",
            node_id(1).to_hex(),
            node_id(2).to_hex()
        )));
        assert!(dot.contains("layout=\"circo\";"));
    }

    #[test]
    fn non_firewalled_nodes_have_no_rectangle() {
        let mut book = AddressBook::new();
        book.update_by_probe(node_id(1), endpoint("1.1.1.1:1"), &[]);
        book.address_info_by_node_id
            .get_mut(&node_id(1))
            .unwrap()
            .firewalled = EnumType::new(FirewalledState::Firewalled);
        let dot = book.render_dot(endpoint("1.1.1.1:1"), node_id(9));
        assert!(dot.contains(&format!("\"{}\"[label=\"1.1.1.1:1\",shape=rectangle];", node_id(1).to_hex())));
        assert!(dot.contains("// Total 1 nodes, firewalled: 1, non-firewalled: 0"));
    }

    #[test]
    fn edges_to_ourselves_are_left_out() {
        let mut book = AddressBook::new();
        book.connections_by_node_id.insert(
            node_id(1),
            vec![address_info("9.9.9.9:9", 9, FirewalledState::Unknown)],
        );
        let dot = book.render_dot(endpoint("1.1.1.1:1"), node_id(9));
        assert!(!dot.contains(&format!(
            "\"{}\" -- \"{}\"",
            node_id(1).to_hex(),
            node_id(9).to_hex()
        )));
    }
}
