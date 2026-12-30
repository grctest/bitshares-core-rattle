//! Peer bookkeeping shared by the node and its connections.
//!
//! The C++ `node_impl` keeps four `concurrent_unordered_set<peer_connection_ptr>`
//! (handshaking, active, closing, terminating) and peers call back into the node
//! through a raw `peer_connection_delegate*`. Here the sets are [`PeerList`]s
//! of [`PeerConnectionPtr`] handles, and the callback bridge
//! ([`PeerDelegate`]) queues [`PeerEvent`]s in the node instead of re-entering
//! it, so the node never has to hand out a mutable borrow of itself.
//!
//! A peer's delegate is built with `Rc::new_cyclic`, which is how it gets a
//! `Weak` handle to the very `RefCell<PeerConnection>` that owns it without a
//! reference cycle.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use net_core::core_messages::{ItemId, ItemNotAvailableMessage};
use net_core::message::Message;
use net_peer::peer_connection::{PeerConnection, PeerConnectionDelegate, PeerConnectionError};

use crate::message_cache::BlockchainTiedMessageCache;
use crate::node::NodeImpl;

/// The node's owning handle to one peer (`peer_connection_ptr`).
pub type PeerConnectionPtr = Rc<RefCell<PeerConnection>>;
/// A non-owning handle to a peer, used for identity.
pub type PeerConnectionWeak = Weak<RefCell<PeerConnection>>;

/// Something a peer reported to the node, waiting to be handled.
#[derive(Clone, Debug)]
pub enum PeerEvent {
    /// A message arrived from the peer.
    Message(Message),
    /// The peer's connection closed.
    ConnectionClosed,
}

/// The bridge from a [`PeerConnection`] back to its [`NodeImpl`].
///
/// The C++ peer holds a raw delegate pointer and calls it synchronously. A
/// Rust peer cannot hold `&mut NodeImpl` (the node owns the peer), so events
/// are queued and the node drains them at a point where it can borrow both
/// itself and the peer.
pub struct PeerDelegate {
    node: Weak<RefCell<NodeImpl>>,
    peer: Rc<std::sync::OnceLock<PeerConnectionWeak>>,
    /// Shared directly with `NodeImpl` so item-backed sends can resolve cached
    /// blocks/transactions even while the node's `RefCell` is borrowed.
    message_cache: Rc<RefCell<BlockchainTiedMessageCache>>,
}

thread_local! {
    /// Events queued while the node's `RefCell` is already borrowed by a
    /// cooperative driver step; drained by `Node::step`.
    pub static PENDING_PEER_EVENTS: std::cell::RefCell<
        Vec<(Weak<std::cell::RefCell<crate::node::NodeImpl>>, PeerConnectionWeak, PeerEvent)>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

impl PeerDelegate {
    fn queue(&self, event: PeerEvent) {
        if let Some(node) = self.node.upgrade() {
            let peer = self.peer.get().cloned().unwrap_or_else(Weak::new);
            if let Ok(mut node) = node.try_borrow_mut() {
                node.queue_peer_event(peer, event);
            } else {
                PENDING_PEER_EVENTS.with(|pending| pending.borrow_mut().push((std::rc::Rc::downgrade(&node), peer, event)));
            }
        }
    }
}

impl PeerConnectionDelegate for PeerDelegate {
    fn on_message(&mut self, _originating_peer: &mut PeerConnection, received_message: &Message) {
        self.queue(PeerEvent::Message(received_message.clone()));
    }

    fn on_connection_closed(&mut self, _originating_peer: &mut PeerConnection) {
        self.queue(PeerEvent::ConnectionClosed);
    }

    /// The C++ builds a virtual queued message here from the node's message
    /// cache or delegate.
    fn get_message_for_item(&mut self, item: &ItemId) -> Result<Message, PeerConnectionError> {
        if let Ok(message) = self.message_cache.borrow().get_message(&item.item_hash) {
            return Ok(message);
        }
        if let Some(node) = self.node.upgrade() {
            if let Ok(mut node) = node.try_borrow_mut() {
                return node
                    .get_message_for_item(item)
                    .map_err(|_| PeerConnectionError::NoDelegate);
            }
        }
        // The node is already borrowed by the cooperative driver; the C++
        // fallback when the delegate has no item is the not-available notice.
        let notice = ItemNotAvailableMessage::new(*item);
        Message::from_payload(&notice).map_err(|_| PeerConnectionError::NoDelegate)
    }
}

/// Build a peer connected to `node`.
///
/// `Rc::new_cyclic` gives the delegate a `Weak` to the peer that will own it,
/// so the delegate can name the peer without keeping it alive.
pub fn make_peer(node: &Rc<RefCell<NodeImpl>>) -> PeerConnectionPtr {
    let message_cache = node.borrow().message_cache.clone();
    make_peer_with_cache(node, message_cache)
}

pub(crate) fn make_peer_with_cache(
    node: &Rc<RefCell<NodeImpl>>,
    message_cache: Rc<RefCell<BlockchainTiedMessageCache>>,
) -> PeerConnectionPtr {
    let node_weak = Rc::downgrade(node);
    let peer_weak = Rc::new(std::sync::OnceLock::<PeerConnectionWeak>::new());
    let delegate_weak = peer_weak.clone();
    let peer = Rc::new(RefCell::new(PeerConnection::new(Box::new(PeerDelegate {
        node: node_weak,
        peer: delegate_weak,
        message_cache,
    }))));
    let _ = peer_weak.set(Rc::downgrade(&peer));
    peer
}

/// The C++ `concurrent_unordered_set<peer_connection_ptr>` without the mutex:
/// the node core is single-threaded in this port.
#[derive(Clone, Debug, Default)]
pub struct PeerList {
    peers: Vec<PeerConnectionPtr>,
}

impl PeerList {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of peers.
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// Whether this exact peer (by identity) is in the list.
    pub fn contains(&self, peer: &PeerConnectionPtr) -> bool {
        self.peers.iter().any(|entry| Rc::ptr_eq(entry, peer))
    }

    /// Whether the peer with this weak handle is in the list.
    pub fn contains_weak(&self, peer: &PeerConnectionWeak) -> bool {
        self.peers
            .iter()
            .any(|entry| Rc::as_ptr(entry) == Weak::as_ptr(peer))
    }

    /// Insert if not already present (the C++ set's `insert`).
    pub fn insert(&mut self, peer: PeerConnectionPtr) -> bool {
        if self.contains(&peer) {
            return false;
        }
        self.peers.push(peer);
        true
    }

    /// Erase by identity.
    pub fn erase(&mut self, peer: &PeerConnectionPtr) -> bool {
        match self.peers.iter().position(|entry| Rc::ptr_eq(entry, peer)) {
            Some(index) => {
                self.peers.remove(index);
                true
            }
            None => false,
        }
    }

    /// Erase by weak identity.
    pub fn erase_weak(&mut self, peer: &PeerConnectionWeak) -> bool {
        match self
            .peers
            .iter()
            .position(|entry| Rc::as_ptr(entry) == Weak::as_ptr(peer))
        {
            Some(index) => {
                self.peers.remove(index);
                true
            }
            None => false,
        }
    }

    /// The owning handle for a peer, by identity.
    pub fn find(&self, peer: &PeerConnectionPtr) -> Option<PeerConnectionPtr> {
        self.peers
            .iter()
            .find(|entry| Rc::ptr_eq(entry, peer))
            .cloned()
    }

    /// The first peer, like `*begin()`.
    pub fn first(&self) -> Option<PeerConnectionPtr> {
        self.peers.first().cloned()
    }

    /// Iterate the handles.
    pub fn iter(&self) -> impl Iterator<Item = &PeerConnectionPtr> {
        self.peers.iter()
    }

    /// A copy of the handles, so a handler can borrow peers while mutating the
    /// node's lists.
    pub fn snapshot(&self) -> Vec<PeerConnectionPtr> {
        self.peers.clone()
    }

    /// Drop all handles.
    pub fn clear(&mut self) {
        self.peers.clear();
    }
}

/// Whether a peer handle and a weak handle name the same connection.
pub fn same_peer(peer: &PeerConnectionPtr, weak: &PeerConnectionWeak) -> bool {
    Rc::as_ptr(peer) == Weak::as_ptr(weak)
}

#[cfg(test)]
mod tests {
    use super::*;
use crate::node::NodeImpl;

    fn plain_node() -> Rc<RefCell<NodeImpl>> {
        Rc::new(RefCell::new(NodeImpl::new("test")))
    }

    #[test]
    fn peer_list_is_a_set_by_identity() {
        let node = plain_node();
        let first = make_peer(&node);
        let second = make_peer(&node);
        let mut list = PeerList::new();
        assert!(list.is_empty());
        assert!(list.insert(first.clone()));
        assert!(!list.insert(first.clone()));
        assert!(list.insert(second.clone()));
        assert_eq!(list.len(), 2);
        assert!(list.contains(&first));
        assert!(list.find(&second).is_some());
        assert!(list.erase(&first));
        assert!(!list.erase(&first));
        assert_eq!(list.len(), 1);
        list.clear();
        assert!(list.is_empty());
    }

    #[test]
    fn weak_identity_matches_without_borrowing() {
        let node = plain_node();
        let peer = make_peer(&node);
        let weak = Rc::downgrade(&peer);
        assert!(same_peer(&peer, &weak));
        let mut list = PeerList::new();
        list.insert(peer.clone());
        assert!(list.contains_weak(&weak));
        assert!(list.erase_weak(&weak));
        assert!(!list.contains_weak(&weak));
    }

    #[test]
    fn delegate_resolves_virtual_items_from_the_shared_cache_while_node_is_borrowed() {
        let node = plain_node();
        let message = Message::with_data(1001, vec![4, 5, 6]);
        let hash = message.id();
        let item = tests_item(hash);
        node.borrow().message_cache.borrow_mut().cache_message(
            message.clone(),
            hash,
            crate::message_cache::MessagePropagationData::default(),
            hash,
        );
        let cache = node.borrow().message_cache.clone();
        let weak = Rc::new(std::sync::OnceLock::<PeerConnectionWeak>::new());
        let mut delegate = PeerDelegate {
            node: Rc::downgrade(&node),
            peer: weak,
            message_cache: cache,
        };
        // Hold the node's RefCell borrow: the shared cache still resolves.
        let _held = node.borrow_mut();
        let resolved = delegate.get_message_for_item(&item).unwrap();
        assert_eq!(resolved.data, message.data);
    }

    fn tests_item(hash: net_core::core_messages::ItemHash) -> ItemId {
        let message = Message::with_data(1001, vec![]);
        ItemId::new(message.msg_type(), hash)
    }

    #[test]
    fn delegate_queues_events_instead_of_reentering() {
        let node = plain_node();
        let peer = make_peer(&node);
        // A message pushed through the peer's own callback path lands in the
        // node's inbox.
        let message = Message::with_data(1000, vec![1, 2, 3]);
        let weak = Rc::new(std::sync::OnceLock::<PeerConnectionWeak>::new());
        let _ = weak.set(Rc::downgrade(&peer));
        let mut delegate = PeerDelegate {
            node: Rc::downgrade(&node),
            peer: weak,
            message_cache: node.borrow().message_cache.clone(),
        };
        delegate.on_message(&mut peer.borrow_mut(), &message);
        delegate.on_connection_closed(&mut peer.borrow_mut());
        let inbox = &node.borrow().inbox;
        assert_eq!(inbox.len(), 2);
        assert!(matches!(inbox[0].1, PeerEvent::Message(_)));
        assert!(matches!(inbox[1].1, PeerEvent::ConnectionClosed));
    }
}
