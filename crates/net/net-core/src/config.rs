//! P2P configuration constants, from
//! `libraries/net/include/graphene/net/config.hpp`.

/// The peer wire protocol version.
pub const NET_PROTOCOL_VERSION: u32 = 106;
/// Whether the debugging P2P API is compiled in.
pub const ENABLE_P2P_DEBUGGING_API: bool = true;
/// 2 MiB, the largest peer message.
pub const MAX_MESSAGE_SIZE: usize = 1024 * 1024 * 2;
/// Seconds to wait before retrying a peer connection.
pub const PEER_CONNECTION_RETRY_TIME: u32 = 30;
/// Seconds to wait after trying all peers.
pub const PEER_DATABASE_RETRY_DELAY: u32 = 15;
/// Handshake inactivity timeout in seconds.
pub const PEER_HANDSHAKE_INACTIVITY_TIMEOUT: u32 = 5;
/// Peer disconnect timeout in seconds.
pub const PEER_DISCONNECT_TIMEOUT: u32 = 20;

pub const TEST_SEED_IP: &str = "104.236.44.210";
pub const TEST_P2P_PORT: u16 = 1700;
pub const DEFAULT_P2P_PORT: u16 = 1776;
pub const DEFAULT_DESIRED_CONNECTIONS: u32 = 20;
pub const DEFAULT_MAX_CONNECTIONS: u32 = 200;

/// Bytes of queued messages allowed per connection.
pub const MAXIMUM_QUEUED_MESSAGES_IN_BYTES: usize = 1024 * 1024;

/// Blocks after which cached items expire.
pub const MESSAGE_CACHE_DURATION_IN_BLOCKS: u32 = 5;
/// Grace period for a peer claiming future blocks.
pub const FUTURE_SYNC_BLOCKS_GRACE_PERIOD_SEC: u32 = 60 * 60;
pub const MAX_INVENTORY_SIZE_IN_MINUTES: u32 = 2;
pub const MAX_BLOCKS_PER_PEER_DURING_SYNCING: u32 = 200;
pub const MAX_ITEMS_PER_PEER_DURING_NORMAL_OPERATION: u32 = 1;
pub const MIN_BLOCK_IDS_TO_PREFETCH: u32 = 10_000;
pub const MAX_TRX_PER_SECOND: u32 = 1000;
pub const MAX_NESTED_OBJECTS: u32 = 250;
pub const MAXIMUM_PEERDB_SIZE: usize = 1000;
pub const MAX_ADDRESSES_TO_HANDLE_AT_ONCE: usize = 200;
pub const MAX_BLOCKS_TO_HANDLE_AT_ONCE: usize = 200;
pub const MAX_SYNC_BLOCKS_TO_PREFETCH: usize = 10 * MAX_BLOCKS_TO_HANDLE_AT_ONCE;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_the_cpp() {
        assert_eq!(NET_PROTOCOL_VERSION, 106);
        assert_eq!(MAX_MESSAGE_SIZE, 2 * 1024 * 1024);
        assert_eq!(MAXIMUM_QUEUED_MESSAGES_IN_BYTES, 1024 * 1024);
        assert_eq!(FUTURE_SYNC_BLOCKS_GRACE_PERIOD_SEC, 3600);
        assert_eq!(MAX_SYNC_BLOCKS_TO_PREFETCH, 2000);
        assert_eq!(DEFAULT_P2P_PORT, 1776);
        assert_eq!(TEST_P2P_PORT, 1700);
    }

    #[test]
    fn connection_limits_are_ordered() {
        assert!(DEFAULT_DESIRED_CONNECTIONS < DEFAULT_MAX_CONNECTIONS);
        assert!(MAX_BLOCKS_PER_PEER_DURING_SYNCING < MIN_BLOCK_IDS_TO_PREFETCH);
    }
}
