//! `blockchain_tied_message_cache`: messages kept for a few blocks so the
//! node can serve items that peers request, and so propagation statistics can
//! be looked up by content hash.
//!
//! The C++ keeps a Boost.MultiIndex container with three indices: unique by
//! message hash, non-unique by content hash and non-unique by the block clock
//! when the message was received. The port keeps a `Vec` in insertion order
//! plus a `HashSet` for the unique index; the cache only holds messages from
//! the last [`MESSAGE_CACHE_DURATION_IN_BLOCKS`](net_core::config::MESSAGE_CACHE_DURATION_IN_BLOCKS)
//! blocks, so linear lookup is the same work as the C++ index.
//!
//! `fc::key_not_found_exception` becomes [`NodeError::KeyNotFound`], which the
//! callers catch exactly where the C++ did.

use std::collections::HashSet;

use fc_base::time::TimePoint;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use net_core::core_messages::NodeId;
use net_core::message::{Message, MessageHashType};

use crate::error::NodeError;

/// `message_propagation_data`: when a message was received and validated, and
/// from which peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessagePropagationData {
    /// When the message arrived.
    pub received_time: TimePoint,
    /// When the node delegate finished validating it.
    pub validated_time: TimePoint,
    /// The peer that sent it to us.
    pub originating_peer: NodeId,
}

impl ToVariant for MessagePropagationData {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("received_time", self.received_time.to_variant(depth)?);
        object.push("validated_time", self.validated_time.to_variant(depth)?);
        object.push(
            "originating_peer",
            Variant::String(self.originating_peer.to_hex()),
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for MessagePropagationData {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = MessagePropagationData::default();
        if let Some(item) = object.get("received_time") {
            result.received_time =
                TimePoint::from_variant(item).map_err(|_| VariantError::BadCast {
                    from: item.get_type(),
                    to: "fc::time_point",
                })?;
        }
        if let Some(item) = object.get("validated_time") {
            result.validated_time =
                TimePoint::from_variant(item).map_err(|_| VariantError::BadCast {
                    from: item.get_type(),
                    to: "fc::time_point",
                })?;
        }
        if let Some(item) = object.get("originating_peer") {
            let text = item.as_string()?;
            result.originating_peer =
                NodeId::from_hex(&text).map_err(|_| VariantError::BadCast {
                    from: item.get_type(),
                    to: "public_key_data",
                })?;
        }
        Ok(result)
    }
}

/// One `message_info` row.
#[derive(Clone, Debug)]
struct MessageInfo {
    message_hash: MessageHashType,
    message_body: Message,
    block_clock_when_received: u32,
    propagation_data: MessagePropagationData,
    message_contents_hash: MessageHashType,
}

/// `blockchain_tied_message_cache`.
#[derive(Debug)]
pub struct BlockchainTiedMessageCache {
    cache_duration_in_blocks: u32,
    block_clock: u32,
    /// Insertion order, like the ordered indices of the C++ container.
    message_cache: Vec<MessageInfo>,
    /// The unique-by-message-hash index.
    message_hashes: HashSet<MessageHashType>,
}

impl BlockchainTiedMessageCache {
    /// The C++ constructor of the enclosing node: an empty cache tied to
    /// `GRAPHENE_NET_MESSAGE_CACHE_DURATION_IN_BLOCKS`.
    pub fn new() -> Self {
        Self::with_duration(net_core::config::MESSAGE_CACHE_DURATION_IN_BLOCKS)
    }

    /// A cache that keeps messages this many blocks.
    pub fn with_duration(cache_duration_in_blocks: u32) -> Self {
        BlockchainTiedMessageCache {
            cache_duration_in_blocks,
            block_clock: 0,
            message_cache: Vec::new(),
            message_hashes: HashSet::new(),
        }
    }

    /// `block_accepted()`: advance the clock and drop messages that fell out
    /// of the window.
    pub fn block_accepted(&mut self) {
        self.block_clock += 1;
        if self.block_clock > self.cache_duration_in_blocks {
            let earliest_kept = self.block_clock - self.cache_duration_in_blocks;
            self.message_cache
                .retain(|info| info.block_clock_when_received >= earliest_kept);
            self.message_hashes = self
                .message_cache
                .iter()
                .map(|info| info.message_hash)
                .collect();
        }
    }

    /// `cache_message(..)`: insert a message. The unique index rejects a
    /// second copy of the same message hash, as the C++ `insert` did.
    pub fn cache_message(
        &mut self,
        message_to_cache: Message,
        hash_of_message_to_cache: MessageHashType,
        propagation_data: MessagePropagationData,
        message_content_hash: MessageHashType,
    ) -> bool {
        if !self.message_hashes.insert(hash_of_message_to_cache) {
            return false;
        }
        self.message_cache.push(MessageInfo {
            message_hash: hash_of_message_to_cache,
            message_body: message_to_cache,
            block_clock_when_received: self.block_clock,
            propagation_data,
            message_contents_hash: message_content_hash,
        });
        true
    }

    /// `get_message(hash)`: the cached message, or a key-not-found error.
    pub fn get_message(
        &self,
        hash_of_message_to_lookup: &MessageHashType,
    ) -> Result<Message, NodeError> {
        self.message_cache
            .iter()
            .find(|info| info.message_hash == *hash_of_message_to_lookup)
            .map(|info| info.message_body.clone())
            .ok_or_else(|| NodeError::key_not_found("Requested message not in cache"))
    }

    /// `get_message_propagation_data(content_hash)`: the first cached message
    /// with this content hash. The C++ skips the lookup for a default hash and
    /// throws when it finds nothing.
    pub fn get_message_propagation_data(
        &self,
        hash_of_message_contents_to_lookup: &MessageHashType,
    ) -> Result<MessagePropagationData, NodeError> {
        if *hash_of_message_contents_to_lookup != MessageHashType::default() {
            if let Some(info) = self
                .message_cache
                .iter()
                .find(|info| info.message_contents_hash == *hash_of_message_contents_to_lookup)
            {
                return Ok(info.propagation_data);
            }
        }
        Err(NodeError::key_not_found("Requested message not in cache"))
    }

    /// `size()`.
    pub fn size(&self) -> usize {
        self.message_cache.len()
    }

    /// Whether the cache holds nothing.
    pub fn is_empty(&self) -> bool {
        self.message_cache.is_empty()
    }

    /// The block clock, for tests and status output.
    pub fn block_clock(&self) -> u32 {
        self.block_clock
    }
}

impl Default for BlockchainTiedMessageCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use net_core::core_messages::ItemHash;

    fn hash(byte: u8) -> MessageHashType {
        ItemHash::from_bytes([byte; 20])
    }

    fn message(byte: u8) -> Message {
        Message::with_data(1000, vec![byte; 4])
    }

    fn data(peer: u8) -> MessagePropagationData {
        MessagePropagationData {
            received_time: TimePoint::default(),
            validated_time: TimePoint::default(),
            originating_peer: NodeId::new([peer; 33]),
        }
    }

    #[test]
    fn caches_and_finds_by_message_hash() {
        let mut cache = BlockchainTiedMessageCache::with_duration(5);
        assert_eq!(cache.size(), 0);
        assert!(cache.cache_message(message(1), hash(1), data(1), hash(11)));
        assert_eq!(cache.size(), 1);
        assert_eq!(cache.get_message(&hash(1)).unwrap(), message(1));
        assert!(cache.get_message(&hash(2)).unwrap_err().is_key_not_found());
    }

    #[test]
    fn duplicate_message_hash_is_rejected() {
        let mut cache = BlockchainTiedMessageCache::with_duration(5);
        assert!(cache.cache_message(message(1), hash(1), data(1), hash(11)));
        assert!(!cache.cache_message(message(2), hash(1), data(2), hash(12)));
        assert_eq!(cache.size(), 1);
        assert_eq!(cache.get_message(&hash(1)).unwrap(), message(1));
    }

    #[test]
    fn propagation_data_is_looked_up_by_content_hash() {
        let mut cache = BlockchainTiedMessageCache::with_duration(5);
        cache.cache_message(message(1), hash(1), data(1), hash(11));
        cache.cache_message(message(2), hash(2), data(2), hash(12));
        assert_eq!(
            cache.get_message_propagation_data(&hash(11)).unwrap(),
            data(1)
        );
        assert_eq!(
            cache.get_message_propagation_data(&hash(12)).unwrap(),
            data(2)
        );
        // A default content hash is never looked up.
        assert!(
            cache
                .get_message_propagation_data(&MessageHashType::default())
                .is_err()
        );
        assert!(cache.get_message_propagation_data(&hash(13)).is_err());
    }

    #[test]
    fn propagation_data_variant_round_trip() {
        // The variant form keeps whole seconds (fc's ISO form), so use a
        // second-aligned time.
        let second = TimePoint::new(fc_base::time::Microseconds::new(1_700_000_000 * 1_000_000));
        let data = MessagePropagationData {
            received_time: second,
            validated_time: second,
            originating_peer: NodeId::new([4u8; 33]),
        };
        let variant = data.to_variant(5).unwrap();
        let object = variant.get_object().unwrap();
        assert!(matches!(
            object.get("originating_peer"),
            Some(Variant::String(_))
        ));
        let restored = MessagePropagationData::from_variant(&variant, 5).unwrap();
        assert_eq!(restored, data);
    }

    #[test]
    fn block_accepted_expires_old_messages() {
        let mut cache = BlockchainTiedMessageCache::with_duration(2);
        cache.cache_message(message(1), hash(1), data(1), hash(11));
        cache.block_accepted(); // clock 1, cache 1 stays (1 >= -1)
        assert_eq!(cache.size(), 1);
        cache.cache_message(message(2), hash(2), data(2), hash(12));
        cache.block_accepted(); // clock 2
        assert_eq!(cache.size(), 2);
        cache.block_accepted(); // clock 3, earliest kept = 1: message 1 goes
        assert_eq!(cache.size(), 1);
        assert!(cache.get_message(&hash(1)).is_err());
        assert!(cache.get_message(&hash(2)).is_ok());
        cache.block_accepted(); // clock 4, earliest kept = 2: message 2 goes
        assert_eq!(cache.size(), 0);
        assert!(cache.get_message(&hash(2)).is_err());
        assert_eq!(cache.block_clock(), 4);
        // The unique index was rebuilt: the same hash can be inserted again.
        assert!(cache.cache_message(message(3), hash(2), data(3), hash(13)));
    }
}
