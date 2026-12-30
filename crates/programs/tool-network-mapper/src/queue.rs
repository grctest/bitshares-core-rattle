//! The three endpoint sets of the C++ `main`.
//!
//! ```text
//! std::queue<fc::ip::endpoint> nodes_to_visit;
//! std::set<fc::ip::endpoint> nodes_to_visit_set;
//! std::set<fc::ip::endpoint> nodes_already_visited;
//! ```
//!
//! The queue holds the endpoints to try, the set is its membership test (so
//! an endpoint is queued once), and the visited set holds every endpoint that
//! was popped, whether it was reachable or not. [`NodeQueue`] keeps the three
//! together because every C++ mutation touches two of them:
//!
//! - enqueue: `push` and `insert` if it is in neither set;
//! - pop: `front`/`pop`, `erase` from the set, `insert` into visited.

use std::collections::{BTreeSet, VecDeque};

use platform_net::ip::Endpoint;

/// The queue plus the two sets.
#[derive(Clone, Debug, Default)]
pub struct NodeQueue {
    queue: VecDeque<Endpoint>,
    queued: BTreeSet<Endpoint>,
    visited: BTreeSet<Endpoint>,
}

impl NodeQueue {
    /// An empty queue.
    pub fn new() -> Self {
        NodeQueue::default()
    }

    /// Queue an endpoint unless it is already queued or was visited.
    ///
    /// This is the condition in `update_info_by_address_info`:
    /// `nodes_already_visited.find(ep) == end() && nodes_to_visit_set.find(ep) == end()`.
    pub fn enqueue(&mut self, endpoint: Endpoint) -> bool {
        if self.visited.contains(&endpoint) || self.queued.contains(&endpoint) {
            return false;
        }
        self.queue.push_back(endpoint);
        self.queued.insert(endpoint);
        true
    }

    /// Pop the next endpoint to try and mark it visited.
    pub fn pop(&mut self) -> Option<Endpoint> {
        let endpoint = self.queue.pop_front()?;
        self.queued.remove(&endpoint);
        self.visited.insert(endpoint);
        Some(endpoint)
    }

    /// `nodes_already_visited.insert(remote)` for an endpoint that was never
    /// queued.
    pub fn mark_visited(&mut self, endpoint: Endpoint) {
        self.queued.remove(&endpoint);
        self.visited.insert(endpoint);
    }

    /// Was it queued or visited?
    pub fn was_seen(&self, endpoint: &Endpoint) -> bool {
        self.visited.contains(endpoint) || self.queued.contains(endpoint)
    }

    /// The number of endpoints waiting, `nodes_to_visit.size()`.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Is the queue empty?
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// `nodes_already_visited.size()`.
    pub fn visited_len(&self) -> usize {
        self.visited.len()
    }

    /// `nodes_to_visit_set.size()`.
    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    /// The queued endpoints in order, for tests and callers.
    pub fn iter(&self) -> impl Iterator<Item = &Endpoint> {
        self.queue.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(text: &str) -> Endpoint {
        Endpoint::from_string(text).unwrap()
    }

    #[test]
    fn an_endpoint_is_queued_once() {
        let mut queue = NodeQueue::new();
        assert!(queue.enqueue(endpoint("1.1.1.1:1")));
        assert!(!queue.enqueue(endpoint("1.1.1.1:1")));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.queued_len(), 1);
    }

    #[test]
    fn popping_moves_it_to_visited() {
        let mut queue = NodeQueue::new();
        queue.enqueue(endpoint("1.1.1.1:1"));
        assert_eq!(queue.pop(), Some(endpoint("1.1.1.1:1")));
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.queued_len(), 0);
        assert_eq!(queue.visited_len(), 1);
        assert!(!queue.enqueue(endpoint("1.1.1.1:1")));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn the_queue_is_fifo() {
        let mut queue = NodeQueue::new();
        queue.enqueue(endpoint("1.1.1.1:1"));
        queue.enqueue(endpoint("2.2.2.2:2"));
        assert_eq!(queue.pop(), Some(endpoint("1.1.1.1:1")));
        assert_eq!(queue.pop(), Some(endpoint("2.2.2.2:2")));
    }

    #[test]
    fn marking_visited_removes_it_from_the_queue_set() {
        let mut queue = NodeQueue::new();
        queue.enqueue(endpoint("1.1.1.1:1"));
        queue.mark_visited(endpoint("1.1.1.1:1"));
        assert_eq!(queue.queued_len(), 0);
        assert_eq!(queue.visited_len(), 1);
        // It is still in the deque (the C++ only erases on pop), but it is
        // never enqueued again.
        assert!(!queue.enqueue(endpoint("1.1.1.1:1")));
        assert!(queue.was_seen(&endpoint("1.1.1.1:1")));
    }
}
