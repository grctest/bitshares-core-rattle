//! Item inventory: the set of items we know a peer has, the set of items we
//! want to fetch, and the loops that fetch and advertise them.
//!
//! The C++ uses two Boost.MultiIndex containers here:
//!
//! * `_items_to_fetch` is unique by [`PrioritizedItemId`] (blocks first, then
//!   by sequence number) and hashed-unique by [`ItemId`].
//! * `_new_inventory` is a `concurrent_unordered_set<item_id>`; since the node
//!   core is single-threaded in this port, a plain `HashSet` is the same set.
//!
//! [`ItemsToFetch`] keeps a `BTreeSet` ordered like the C++ identity index and
//! a `HashMap` for the item-id index.

use std::collections::{BTreeSet, HashMap, HashSet};

use fc_base::time::TimePoint;
use net_core::core_messages::{ItemHash, ItemId};

/// `prioritized_item_id`: an item plus the sequence number that orders items
/// of the same type, and the time we last heard about it.
///
/// The C++ `operator<` is the ordering of the ordered index: blocks before
/// transactions (`block_message_type > trx_message_type`), then by ascending
/// sequence number. The timestamp is not part of the ordering.
#[derive(Clone, Copy, Debug)]
pub struct PrioritizedItemId {
    /// The item.
    pub item: ItemId,
    /// The insertion counter, unique per queued item.
    pub sequence_number: usize,
    /// The time we last heard about the item in an inventory message.
    pub timestamp: TimePoint,
}

impl PrioritizedItemId {
    /// `prioritized_item_id(item, sequence_number)`: the timestamp is now.
    pub fn new(item: ItemId, sequence_number: usize) -> Self {
        PrioritizedItemId {
            item,
            sequence_number,
            timestamp: TimePoint::now(),
        }
    }
}

impl PartialEq for PrioritizedItemId {
    fn eq(&self, other: &Self) -> bool {
        self.item == other.item && self.sequence_number == other.sequence_number
    }
}

impl Eq for PrioritizedItemId {}

impl PartialOrd for PrioritizedItemId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PrioritizedItemId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Higher item_type first (block_message_type sorts before
        // trx_message_type), then lower sequence number first.
        if self.item.item_type != other.item.item_type {
            other.item.item_type.cmp(&self.item.item_type)
        } else {
            self.sequence_number.cmp(&other.sequence_number)
        }
    }
}

/// `items_to_fetch_set_type`: the priority-ordered and item-id-unique set.
#[derive(Clone, Debug, Default)]
pub struct ItemsToFetch {
    ordered: BTreeSet<PrioritizedItemId>,
    by_item: HashMap<ItemId, PrioritizedItemId>,
}

impl ItemsToFetch {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert unless the item is already queued.
    pub fn insert(&mut self, item: PrioritizedItemId) -> bool {
        if self.by_item.contains_key(&item.item) {
            return false;
        }
        self.by_item.insert(item.item, item);
        self.ordered.insert(item);
        true
    }

    /// The row for an item, by the item-id index.
    pub fn find(&self, item: &ItemId) -> Option<&PrioritizedItemId> {
        self.by_item.get(item)
    }

    /// Erase an item by id.
    pub fn erase(&mut self, item: &ItemId) -> bool {
        match self.by_item.remove(item) {
            Some(entry) => {
                self.ordered.remove(&entry);
                true
            }
            None => false,
        }
    }

    /// Update the timestamp of a queued item (the C++ `index.modify`).
    pub fn modify_timestamp(&mut self, item: &ItemId, timestamp: TimePoint) -> bool {
        match self.by_item.get_mut(item) {
            Some(entry) => {
                let old = *entry;
                entry.timestamp = timestamp;
                let new = *entry;
                // PartialEq ignores the timestamp (it follows the C++ ordered
                // index), so compare the field itself before reordering.
                if old.timestamp != new.timestamp {
                    self.ordered.remove(&old);
                    self.ordered.insert(new);
                }
                true
            }
            None => false,
        }
    }

    /// Number of queued items.
    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    /// Iterate in priority order.
    pub fn iter(&self) -> impl Iterator<Item = &PrioritizedItemId> {
        self.ordered.iter()
    }

    /// Every queued item, in priority order.
    pub fn to_vec(&self) -> Vec<PrioritizedItemId> {
        self.ordered.iter().copied().collect()
    }

    /// Drop everything.
    pub fn clear(&mut self) {
        self.ordered.clear();
        self.by_item.clear();
    }
}

/// The C++ `std::unordered_set<item_id>` of new inventory, with the
/// operations the node uses.
#[derive(Clone, Debug, Default)]
pub struct InventorySet {
    items: HashSet<ItemId>,
}

impl InventorySet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert an item.
    pub fn insert(&mut self, item: ItemId) -> bool {
        self.items.insert(item)
    }

    /// Take everything out, leaving the set empty (the C++ `swap`).
    pub fn swap_out(&mut self) -> HashSet<ItemId> {
        std::mem::take(&mut self.items)
    }

    /// Remove a single item once it has been advertised to a synced peer.
    pub fn remove(&mut self, item: &ItemId) -> bool {
        self.items.remove(item)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Iterate the items.
    pub fn iter(&self) -> impl Iterator<Item = &ItemId> {
        self.items.iter()
    }

    /// Drop everything.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A fixed-capacity circular buffer, like the `boost::circular_buffer` the
/// node uses for recent blocks and bandwidth averages: pushing to a full
/// buffer drops the oldest element.
#[derive(Clone, Debug)]
pub struct CircularBuffer<T> {
    capacity: usize,
    values: std::collections::VecDeque<T>,
}

impl<T> CircularBuffer<T> {
    /// A buffer that keeps at most `capacity` values.
    pub fn new(capacity: usize) -> Self {
        CircularBuffer {
            capacity,
            values: std::collections::VecDeque::with_capacity(capacity),
        }
    }

    /// `push_back`: append, dropping the front when full.
    pub fn push_back(&mut self, value: T) {
        if self.capacity == 0 {
            return;
        }
        if self.values.len() == self.capacity {
            self.values.pop_front();
        }
        self.values.push_back(value);
    }

    /// Number of values.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether there are no values.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Iterate oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.values.iter()
    }

    /// Drop everything.
    pub fn clear(&mut self) {
        self.values.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(item_type: u32, byte: u8) -> ItemId {
        ItemId::new(item_type, ItemHash::from_bytes([byte; 20]))
    }

    #[test]
    fn prioritized_items_order_blocks_before_transactions() {
        let trx = PrioritizedItemId::new(item(1000, 1), 0);
        let block_late = PrioritizedItemId::new(item(1001, 2), 5);
        let block_early = PrioritizedItemId::new(item(1001, 3), 1);
        let mut all = vec![trx, block_late, block_early];
        all.sort();
        // block_message_type (1001) sorts before trx_message_type (1000),
        // and lower sequence numbers first.
        assert_eq!(all[0].item, block_early.item);
        assert_eq!(all[1].item, block_late.item);
        assert_eq!(all[2].item, trx.item);
    }

    #[test]
    fn items_to_fetch_is_unique_by_item() {
        let first = PrioritizedItemId::new(item(1001, 1), 0);
        let second = PrioritizedItemId::new(item(1001, 2), 1);
        let mut set = ItemsToFetch::new();
        assert!(set.is_empty());
        assert!(set.insert(first));
        assert!(
            !set.insert(PrioritizedItemId::new(item(1001, 1), 9)),
            "unique by item"
        );
        assert!(set.insert(second));
        assert_eq!(set.len(), 2);
        let order: Vec<ItemId> = set.iter().map(|entry| entry.item).collect();
        assert_eq!(order, vec![first.item, second.item]);
        assert!(set.find(&first.item).is_some());
        assert!(set.erase(&first.item));
        assert!(!set.erase(&first.item));
        assert_eq!(set.len(), 1);
        set.clear();
        assert!(set.is_empty());
    }

    #[test]
    fn items_to_fetch_updates_timestamps() {
        let entry = PrioritizedItemId::new(item(1001, 1), 0);
        let mut set = ItemsToFetch::new();
        set.insert(entry);
        let later = entry.timestamp + fc_base::time::seconds(30);
        assert!(set.modify_timestamp(&entry.item, later));
        assert_eq!(set.find(&entry.item).unwrap().timestamp, later);
        // Both indices see the update.
        assert_eq!(set.iter().next().unwrap().timestamp, later);
        assert!(!set.modify_timestamp(&item(1001, 9), later));
        // The ordering ignores the timestamp.
        assert_eq!(set.iter().next().unwrap().item, entry.item);
    }

    #[test]
    fn inventory_set_swaps_out() {
        let mut set = InventorySet::new();
        assert!(set.insert(item(1000, 1)));
        assert!(!set.insert(item(1000, 1)));
        assert_eq!(set.len(), 1);
        let taken = set.swap_out();
        assert_eq!(taken.len(), 1);
        assert!(set.is_empty());
    }

    #[test]
    fn circular_buffer_drops_the_oldest() {
        let mut buffer = CircularBuffer::new(3);
        assert!(buffer.is_empty());
        for value in 1..=5 {
            buffer.push_back(value);
        }
        assert_eq!(buffer.len(), 3);
        assert_eq!(buffer.capacity(), 3);
        assert_eq!(buffer.iter().copied().collect::<Vec<_>>(), vec![3, 4, 5]);
        buffer.clear();
        assert!(buffer.is_empty());
        let mut zero = CircularBuffer::new(0);
        zero.push_back(1);
        assert!(zero.is_empty());
    }
}

// ---------------------------------------------------------------------------
// The inventory loops (node.cpp)
// ---------------------------------------------------------------------------

use std::collections::BTreeMap;

use fc_base::time::{TimePointSec, seconds};
use net_core::config::{
    MAX_ITEMS_PER_PEER_DURING_NORMAL_OPERATION, MESSAGE_CACHE_DURATION_IN_BLOCKS,
};
use net_core::core_messages::{
    BlockMessage, CoreMessageType, FetchItemsMessage, ItemIdsInventoryMessage, TrxMessage,
};
use net_core::message::{Message, MessageHashType};

use crate::dispatch::send_payload;
use crate::node::NodeImpl;
use crate::peer::PeerConnectionPtr;

impl NodeImpl {
    /// `is_item_in_any_peers_inventory(item)`.
    pub fn is_item_in_any_peers_inventory(&self, item: &ItemId) -> bool {
        for peer in self.active_connections.snapshot() {
            if peer.borrow().inventory_peer_advertised_to_us.contains(item) {
                return true;
            }
        }
        false
    }

    /// `fetch_items_loop()`, one iteration: assign queued items to idle peers
    /// that advertised them (least loaded peer first) and send the requests.
    pub fn fetch_items_loop_once(&mut self) {
        self.items_to_fetch_updated = false;

        let oldest_timestamp_to_fetch = TimePoint::now()
            - seconds(
                i64::from(self.recent_block_interval_seconds)
                    * i64::from(MESSAGE_CACHE_DURATION_IN_BLOCKS),
            );

        struct PeerAndItems {
            peer: PeerConnectionPtr,
            item_ids: Vec<ItemId>,
        }
        let mut items_by_peer: Vec<PeerAndItems> = Vec::new();
        for peer in self.active_connections.snapshot() {
            if peer.borrow().idle() {
                items_by_peer.push(PeerAndItems {
                    peer,
                    item_ids: Vec::new(),
                });
            }
        }

        // A snapshot: entries are erased as they are assigned.
        let queued = self.items_to_fetch.to_vec();
        for entry in queued {
            if entry.timestamp < oldest_timestamp_to_fetch {
                // Probably already out of every peer's cache.
                self.items_to_fetch.erase(&entry.item);
                continue;
            }

            let mut chosen: Option<usize> = None;
            for (index, candidate) in items_by_peer.iter().enumerate() {
                if candidate.item_ids.len() >= MAX_ITEMS_PER_PEER_DURING_NORMAL_OPERATION as usize {
                    continue;
                }
                if !candidate
                    .peer
                    .borrow()
                    .inventory_peer_advertised_to_us
                    .contains(&entry.item)
                {
                    continue;
                }
                if entry.item.item_type == CoreMessageType::TrxMessage.value()
                    && candidate.peer.borrow().is_transaction_fetching_inhibited()
                {
                    // The C++ records when the peer unblocks and tries the
                    // next peer; the driver retries this loop later.
                    continue;
                }
                let better = match chosen {
                    None => true,
                    Some(current) => {
                        candidate.item_ids.len() < items_by_peer[current].item_ids.len()
                    }
                };
                if better {
                    chosen = Some(index);
                }
            }

            let Some(index) = chosen else { continue };
            let peer = items_by_peer[index].peer.clone();
            peer.borrow_mut()
                .items_requested_from_peer
                .insert(entry.item, TimePoint::now());
            self.items_to_fetch.erase(&entry.item);
            items_by_peer[index].item_ids.push(entry.item);
        }

        // The item lists are heterogeneous; fetch_items_message carries one
        // type at a time.
        for group in &items_by_peer {
            let mut items_to_fetch_by_type: BTreeMap<u32, Vec<ItemHash>> = BTreeMap::new();
            for item in &group.item_ids {
                items_to_fetch_by_type
                    .entry(item.item_type)
                    .or_default()
                    .push(item.item_hash);
            }
            for (item_type, hashes) in items_to_fetch_by_type {
                let message = FetchItemsMessage::new(item_type, hashes);
                send_payload(&group.peer, &message);
            }
        }
    }

    /// `trigger_fetch_items_loop()`.
    pub fn trigger_fetch_items_loop(&mut self) {
        self.items_to_fetch_updated = true;
    }

    /// `advertise_inventory_loop()`, one iteration: tell every synced peer
    /// about the new inventory it has not seen from us or advertised to us.
    pub fn advertise_inventory_loop_once(&mut self) {
        self.advertise_inventory_triggered = false;
        // Keep items that no synced peer has advertised to yet; the C++ loop
        // swaps out the whole set, which drops an item when a peer is still
        // syncing at that tick. Cooperative steps run much more frequently
        // than the C++'s one-second loop, so retaining unsent items matches
        // the intended behavior.
        let inventory_to_advertise: Vec<ItemId> = self.new_inventory.iter().copied().collect();
        let mut advertised_items = Vec::new();

        let mut inventory_messages_to_send: Vec<(PeerConnectionPtr, ItemIdsInventoryMessage)> =
            Vec::new();
        for peer in self.active_connections.snapshot() {
            // Only advertise to peers that are in sync with us.
            if !peer.borrow().peer_needs_sync_items_from_us {
                let mut items_to_advertise_by_type: BTreeMap<u32, Vec<ItemHash>> = BTreeMap::new();
                for item_to_advertise in &inventory_to_advertise {
                    let (advertised_to_peer, advertised_to_us) = {
                        let peer_ref = peer.borrow();
                        (
                            peer_ref
                                .inventory_advertised_to_peer
                                .contains(item_to_advertise),
                            peer_ref
                                .inventory_peer_advertised_to_us
                                .contains(item_to_advertise),
                        )
                    };
                    if !advertised_to_peer && !advertised_to_us {
                        items_to_advertise_by_type
                            .entry(item_to_advertise.item_type)
                            .or_default()
                            .push(item_to_advertise.item_hash);
                        peer.borrow_mut()
                            .inventory_advertised_to_peer
                            .insert(*item_to_advertise, TimePointSec::from(TimePoint::now()));
                        advertised_items.push(*item_to_advertise);
                    }
                }
                for (item_type, hashes) in items_to_advertise_by_type {
                    inventory_messages_to_send.push((
                        peer.clone(),
                        ItemIdsInventoryMessage::new(item_type, hashes),
                    ));
                }
            }
            peer.borrow_mut().clear_old_inventory();
        }

        for item in advertised_items {
            self.new_inventory.remove(&item);
        }
        for (peer, message) in inventory_messages_to_send {
            send_payload(&peer, &message);
        }
    }

    /// `trigger_advertise_inventory_loop()`.
    pub fn trigger_advertise_inventory_loop(&mut self) {
        self.advertise_inventory_triggered = true;
    }

    /// `broadcast(message, propagation_data)`: cache the message and queue it
    /// for inventory advertisement.
    pub fn broadcast_with_propagation(
        &mut self,
        item_to_broadcast: &Message,
        propagation_data: crate::message_cache::MessagePropagationData,
    ) {
        let mut hash_of_message_contents = MessageHashType::default();
        if item_to_broadcast.msg_type() == CoreMessageType::BlockMessage.value() {
            if let Ok(block_message_to_broadcast) = item_to_broadcast.as_message::<BlockMessage>() {
                hash_of_message_contents = block_message_to_broadcast.block_id;
                self.most_recent_blocks_accepted
                    .push_back(block_message_to_broadcast.block_id);
            }
        } else if item_to_broadcast.msg_type() == CoreMessageType::TrxMessage.value() {
            if let Ok(transaction_message_to_broadcast) =
                item_to_broadcast.as_message::<TrxMessage>()
            {
                hash_of_message_contents = transaction_message_to_broadcast
                    .trx
                    .id()
                    .unwrap_or_default();
            }
        }
        let hash_of_item_to_broadcast = item_to_broadcast.id();
        self.message_cache.borrow_mut().cache_message(
            item_to_broadcast.clone(),
            hash_of_item_to_broadcast,
            propagation_data,
            hash_of_message_contents,
        );
        self.new_inventory.insert(ItemId::new(
            item_to_broadcast.msg_type(),
            hash_of_item_to_broadcast,
        ));
        self.trigger_advertise_inventory_loop();
    }

    /// `broadcast(message)`: from the client, with propagation data "now".
    pub fn broadcast(&mut self, item_to_broadcast: &Message) {
        let now = TimePoint::now();
        let propagation_data = crate::message_cache::MessagePropagationData {
            received_time: now,
            validated_time: now,
            originating_peer: self.node_id,
        };
        self.broadcast_with_propagation(item_to_broadcast, propagation_data);
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    use crate::node::test_support::node_and_mock;
    use net_core::core_messages::ItemNotAvailableMessage;

    fn item(item_type: u32, byte: u8) -> ItemId {
        ItemId::new(item_type, ItemHash::from_bytes([byte; 20]))
    }

    #[test]
    fn fetch_loop_assigns_items_to_peers_that_have_them() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = crate::node::test_support::loopback_pair(&node);
        let wanted = item(1001, 1);
        peer.borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(wanted, TimePointSec::from(TimePoint::now()));
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(peer.clone());
            this.items_to_fetch
                .insert(PrioritizedItemId::new(wanted, 0));
            this.fetch_items_loop_once();
        }
        assert!(
            peer.borrow()
                .items_requested_from_peer
                .contains_key(&wanted)
        );
        assert!(node.borrow().items_to_fetch.is_empty());
    }

    #[test]
    fn fetch_loop_distributes_across_peers() {
        let (node, _mock) = node_and_mock();
        let (first, _server1) = crate::node::test_support::loopback_pair(&node);
        let (second, _server2) = crate::node::test_support::loopback_pair(&node);
        let first_item = item(1001, 1);
        let second_item = item(1001, 2);
        first
            .borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(first_item, TimePointSec::from(TimePoint::now()));
        second
            .borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(second_item, TimePointSec::from(TimePoint::now()));
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(first.clone());
            this.active_connections.insert(second.clone());
            this.items_to_fetch
                .insert(PrioritizedItemId::new(first_item, 0));
            this.items_to_fetch
                .insert(PrioritizedItemId::new(second_item, 1));
            this.fetch_items_loop_once();
        }
        assert!(node.borrow().items_to_fetch.is_empty());
        assert!(
            first
                .borrow()
                .items_requested_from_peer
                .contains_key(&first_item)
        );
        assert!(
            second
                .borrow()
                .items_requested_from_peer
                .contains_key(&second_item)
        );
    }

    #[test]
    fn fetch_loop_drops_items_that_are_too_old() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = crate::node::test_support::loopback_pair(&node);
        let wanted = item(1001, 1);
        peer.borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(wanted, TimePointSec::from(TimePoint::now()));
        {
            let mut this = node.borrow_mut();
            this.recent_block_interval_seconds = 60;
            this.active_connections.insert(peer.clone());
            let mut stale = PrioritizedItemId::new(wanted, 0);
            // More than interval * cache duration (60 * 5) seconds old.
            stale.timestamp = TimePoint::now() - fc_base::time::seconds(400);
            this.items_to_fetch.insert(stale);
            this.fetch_items_loop_once();
        }
        assert!(node.borrow().items_to_fetch.is_empty());
        assert!(peer.borrow().items_requested_from_peer.is_empty());
    }

    #[test]
    fn advertise_loop_sends_new_inventory_to_synced_peers() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = crate::node::test_support::loopback_pair(&node);
        peer.borrow_mut().peer_needs_sync_items_from_us = false;
        let advertised = item(1001, 3);
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(peer.clone());
            this.new_inventory.insert(advertised);
            this.advertise_inventory_loop_once();
        }
        assert!(node.borrow().new_inventory.is_empty());
        assert!(
            peer.borrow()
                .inventory_advertised_to_peer
                .contains(&advertised)
        );
    }

    #[test]
    fn advertise_loop_skips_peers_that_still_need_sync_from_us() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = crate::node::test_support::loopback_pair(&node);
        peer.borrow_mut().peer_needs_sync_items_from_us = true;
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(peer.clone());
            this.new_inventory.insert(item(1001, 3));
            this.advertise_inventory_loop_once();
        }
        assert!(peer.borrow().inventory_advertised_to_peer.is_empty());
    }

    #[test]
    fn broadcast_caches_the_message_and_queues_inventory() {
        let (node, _mock) = node_and_mock();
        let message = Message::with_data(1234, vec![4, 5, 6]);
        let hash = message.id();
        node.borrow_mut().broadcast(&message);
        assert!(node.borrow().message_cache.borrow().get_message(&hash).is_ok());
        assert!(
            node.borrow()
                .new_inventory
                .iter()
                .any(|queued| *queued == ItemId::new(1234, hash))
        );
        assert!(node.borrow().advertise_inventory_triggered);
    }

    #[test]
    fn transaction_broadcast_uses_the_transaction_id_as_content_hash() {
        let (node, _mock) = node_and_mock();
        let trx = net_core::core_messages::TrxMessage::new(
            protocol::core::transaction::SignedTransaction::default(),
        );
        let message = Message::from_payload(&trx).unwrap();
        node.borrow_mut().broadcast(&message);
        let content_hash = trx.trx.id().unwrap();
        let data = node
            .borrow()
            .get_tx_propagation_data(&content_hash)
            .unwrap();
        assert_eq!(data.originating_peer, node.borrow().node_id);
        assert!(
            node.borrow()
                .new_inventory
                .iter()
                .any(|queued| *queued == ItemId::new(1000, message.id()))
        );
    }

    #[test]
    fn broadcast_block_updates_recent_blocks_and_propagation_data() {
        let (node, _mock) = node_and_mock();
        let block = net_core::core_messages::BlockMessage::new(
            protocol::core::block::SignedBlock::default(),
        )
        .unwrap();
        let message = Message::from_payload(&block).unwrap();
        node.borrow_mut().broadcast(&message);
        let node = node.borrow();
        assert!(
            node.most_recent_blocks_accepted
                .iter()
                .any(|accepted| *accepted == block.block_id)
        );
        let data = node.get_block_propagation_data(&block.block_id).unwrap();
        assert_eq!(data.originating_peer, node.node_id);
        assert!(data.received_time <= data.validated_time);
    }

    #[test]
    fn item_not_available_requeues_when_another_peer_has_it() {
        let (node, _mock) = node_and_mock();
        let (first, _server1) = crate::node::test_support::loopback_pair(&node);
        let (second, _server2) = crate::node::test_support::loopback_pair(&node);
        let missing = item(1001, 9);
        first
            .borrow_mut()
            .items_requested_from_peer
            .insert(missing, TimePoint::now());
        second
            .borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(missing, TimePointSec::from(TimePoint::now()));
        {
            let mut this = node.borrow_mut();
            this.active_connections.insert(first.clone());
            this.active_connections.insert(second.clone());
            this.on_item_not_available_message(&first, &ItemNotAvailableMessage::new(missing));
        }
        assert!(first.borrow().items_requested_from_peer.is_empty());
        assert!(
            first
                .borrow()
                .inventory_peer_advertised_to_us
                .contains(&missing)
                == false
        );
        assert!(node.borrow().items_to_fetch.find(&missing).is_some());
    }

    #[test]
    fn item_in_some_peers_inventory() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = crate::node::test_support::loopback_pair(&node);
        let advertised = item(1000, 1);
        peer.borrow_mut()
            .inventory_peer_advertised_to_us
            .insert(advertised, TimePointSec::from(TimePoint::now()));
        node.borrow_mut().active_connections.insert(peer);
        assert!(node.borrow().is_item_in_any_peers_inventory(&advertised));
        assert!(!node.borrow().is_item_in_any_peers_inventory(&item(1000, 2)));
    }
}
