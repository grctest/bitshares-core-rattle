//! `node_delegate`: the interface the node uses to reach the application
//! (the blockchain), and the statistics-gathering wrapper the C++ puts in
//! front of it.
//!
//! The C++ wrapper measures every delegate call with Boost accumulators
//! (min, rolling mean, max, sum, count) for the execution time, the delay
//! before the delegate thread starts and the delay after it finishes. In this
//! port the call is direct on the node thread, so the two delays are always
//! zero; they are still recorded so the statistics object keeps its C++ shape.
//! The rolling mean covers the last [`ROLLING_WINDOW_SIZE`] calls.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use fc_base::exception::Exception;
use fc_base::time::TimePoint;
use fc_base::time::TimePointSec;
use fc_base::variant::Variant;
use fc_base::variant_object::MutableVariantObject;
use net_core::core_messages::{BlockMessage, ItemHash, ItemId, TrxMessage};
use net_core::message::{Message, MessageHashType};
use protocol::types::hash_types::ChainIdType;

use crate::error::DelegateError;

/// `node_delegate`: used by the node to report status to the client and to
/// fetch data from it.
///
/// The C++ methods that are `const` stay `&self`; the others take `&mut self`
/// because the node calls them from its single thread.
pub trait NodeDelegate {
    /// If the delegate has the item, the network has no need to fetch it.
    fn has_item(&mut self, id: &ItemId) -> bool;

    /// A new block arrived from the network.
    ///
    /// `sync_mode` is true when the block was fetched through the sync
    /// process. `contained_transaction_msg_ids` is filled with the
    /// transaction message ids in the block. Returns true if the message
    /// caused the blockchain to switch forks.
    fn handle_block(
        &mut self,
        blk_msg: &BlockMessage,
        sync_mode: bool,
        contained_transaction_msg_ids: &mut Vec<MessageHashType>,
    ) -> Result<bool, DelegateError>;

    /// A new transaction arrived from the network.
    fn handle_transaction(&mut self, trx_msg: &TrxMessage) -> Result<(), DelegateError>;

    /// A new message other than a block or transaction arrived.
    fn handle_message(&mut self, message_to_process: &Message) -> Result<(), DelegateError>;

    /// Up to `limit` ids of the blockchain that occur after `from_id`.
    ///
    /// `remaining_item_count` is the number of items after the last returned
    /// one, or 0 when the result contains the last item.
    fn get_block_ids(
        &mut self,
        blockchain_synopsis: &[ItemHash],
        remaining_item_count: &mut u32,
        limit: u32,
    ) -> Result<Vec<ItemHash>, DelegateError>;

    /// The body of the item with this id.
    fn get_item(&mut self, id: &ItemId) -> Result<Message, DelegateError>;

    /// The chain this delegate is on.
    fn get_chain_id(&self) -> ChainIdType;

    /// A synopsis of our preferred blockchain for a peer that is at
    /// `reference_point` with `number_of_blocks_after_reference_point`
    /// blocks after it: exponentially spaced hashes, oldest first.
    ///
    /// The C++ can throw `block_older_than_undo_history` here when the
    /// reference point fell out of the undo history; that case stays
    /// distinguishable so the node can disconnect the peer.
    fn get_blockchain_synopsis(
        &mut self,
        reference_point: &ItemHash,
        number_of_blocks_after_reference_point: u32,
    ) -> Result<Vec<ItemHash>, DelegateError>;

    /// The number of items of `item_type` we still have to fetch.
    fn sync_status(&mut self, item_type: u32, item_count: u32);

    /// The number of connected peers changed.
    fn connection_count_changed(&mut self, c: u32);

    /// The block number of a block id (0 when unknown).
    fn get_block_number(&mut self, block_id: &ItemHash) -> u32;

    /// The time a block was produced; the genesis time for a zero id, and
    /// `TimePointSec::min()` when the block is unknown.
    fn get_block_time(&mut self, block_id: &ItemHash) -> TimePointSec;

    /// The head block id.
    fn get_head_block_id(&self) -> ItemHash;

    /// Estimate the last known fork block number from a git revision
    /// timestamp.
    fn estimate_last_known_fork_from_git_revision_timestamp(&self, unix_timestamp: u32) -> u32;

    /// Report a problem to the application.
    fn error_encountered(&mut self, message: &str, error: Option<&Exception>);

    /// The current block interval in seconds.
    fn get_current_block_interval_in_seconds(&self) -> u8;
}

/// The rolling window of the C++ accumulators.
pub const ROLLING_WINDOW_SIZE: usize = 1000;

/// The delegate methods that the C++ wrapper measures.
pub const NODE_DELEGATE_METHOD_NAMES: [&str; 16] = [
    "has_item",
    "handle_message",
    "handle_block",
    "handle_transaction",
    "get_block_ids",
    "get_item",
    "get_chain_id",
    "get_blockchain_synopsis",
    "sync_status",
    "connection_count_changed",
    "get_block_number",
    "get_block_time",
    "get_head_block_id",
    "estimate_last_known_fork_from_git_revision_timestamp",
    "error_encountered",
    "get_current_block_interval_in_seconds",
];

/// One Boost accumulator set: all-time min/max/sum/count and a rolling mean.
#[derive(Clone, Debug, Default)]
pub struct RollingStats {
    values: VecDeque<i64>,
    min: Option<i64>,
    max: Option<i64>,
    sum: i64,
    count: u64,
}

impl RollingStats {
    /// Record one measurement.
    pub fn add(&mut self, value: i64) {
        if self.values.len() == ROLLING_WINDOW_SIZE {
            self.values.pop_front();
        }
        self.values.push_back(value);
        self.min = Some(match self.min {
            Some(current) => current.min(value),
            None => value,
        });
        self.max = Some(match self.max {
            Some(current) => current.max(value),
            None => value,
        });
        self.sum = self.sum.saturating_add(value);
        self.count += 1;
    }

    /// `boost::accumulators::min`; 0 for an empty accumulator (the C++ value
    /// is the numeric limit, which is not useful in the statistics object).
    pub fn min(&self) -> i64 {
        self.min.unwrap_or(0)
    }

    /// `boost::accumulators::max`.
    pub fn max(&self) -> i64 {
        self.max.unwrap_or(0)
    }

    /// `boost::accumulators::sum`.
    pub fn sum(&self) -> i64 {
        self.sum
    }

    /// `boost::accumulators::count`.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// `boost::accumulators::rolling_mean` over the window.
    pub fn rolling_mean(&self) -> f64 {
        if self.values.is_empty() {
            return 0.0;
        }
        let total: i64 = self.values.iter().sum();
        total as f64 / self.values.len() as f64
    }
}

/// The three accumulators the C++ keeps per delegate method.
#[derive(Clone, Debug, Default)]
pub struct CallStatistics {
    /// Execution time.
    pub execution: RollingStats,
    /// Time between the request and the start of execution.
    pub delay_before: RollingStats,
    /// Time between the end of execution and the reply being handled.
    pub delay_after: RollingStats,
}

impl CallStatistics {
    fn record(&mut self, start: TimePoint, end: TimePoint, before: i64, after: i64) {
        self.execution.add((end - start).count());
        self.delay_before.add(before);
        self.delay_after.add(after);
    }
}

/// `statistics_gathering_node_delegate_wrapper`.
pub struct StatisticsGatheringNodeDelegateWrapper {
    node_delegate: Box<dyn NodeDelegate>,
    statistics: RefCell<HashMap<&'static str, CallStatistics>>,
}

impl StatisticsGatheringNodeDelegateWrapper {
    /// Wrap a delegate.
    pub fn new(delegate: Box<dyn NodeDelegate>) -> Self {
        let mut statistics = HashMap::new();
        for name in NODE_DELEGATE_METHOD_NAMES {
            statistics.insert(name, CallStatistics::default());
        }
        StatisticsGatheringNodeDelegateWrapper {
            node_delegate: delegate,
            statistics: RefCell::new(statistics),
        }
    }

    /// The delegate underneath.
    pub fn inner(&mut self) -> &mut dyn NodeDelegate {
        self.node_delegate.as_mut()
    }

    fn record(&self, method: &'static str, start: TimePoint, before: i64, after: i64) {
        let end = TimePoint::now();
        if let Some(stats) = self.statistics.borrow_mut().get_mut(method) {
            stats.record(start, end, before, after);
        }
    }

    /// Measure one mutable call. The delays are zero: there is no thread hop.
    fn measure_mut<T>(
        &mut self,
        method: &'static str,
        work: impl FnOnce(&mut dyn NodeDelegate) -> T,
    ) -> T {
        let start = TimePoint::now();
        let result = work(self.node_delegate.as_mut());
        self.record(method, start, 0, 0);
        result
    }

    /// Measure one `const` call.
    fn measure_ref<T>(&self, method: &'static str, work: impl FnOnce(&dyn NodeDelegate) -> T) -> T {
        let start = TimePoint::now();
        let result = work(self.node_delegate.as_ref());
        self.record(method, start, 0, 0);
        result
    }

    /// `get_call_statistics()`: the C++ variant object.
    pub fn get_call_statistics(&self) -> fc_base::variant_object::VariantObject {
        let mut statistics = MutableVariantObject::new();
        statistics.push(
            "_note",
            Variant::String(format!(
                "All times are in microseconds, mean is the average of the last {ROLLING_WINDOW_SIZE} call times"
            )),
        );
        let gathered = self.statistics.borrow();
        for name in NODE_DELEGATE_METHOD_NAMES {
            let Some(stats) = gathered.get(name) else {
                continue;
            };
            let mut entry = MutableVariantObject::new();
            entry.push("min", Variant::Int64(stats.execution.min()));
            entry.push("mean", Variant::Double(stats.execution.rolling_mean()));
            entry.push("max", Variant::Int64(stats.execution.max()));
            entry.push("sum", Variant::Int64(stats.execution.sum()));
            entry.push("delay_before_min", Variant::Int64(stats.delay_before.min()));
            entry.push(
                "delay_before_mean",
                Variant::Double(stats.delay_before.rolling_mean()),
            );
            entry.push("delay_before_max", Variant::Int64(stats.delay_before.max()));
            entry.push("delay_before_sum", Variant::Int64(stats.delay_before.sum()));
            entry.push("delay_after_min", Variant::Int64(stats.delay_after.min()));
            entry.push(
                "delay_after_mean",
                Variant::Double(stats.delay_after.rolling_mean()),
            );
            entry.push("delay_after_max", Variant::Int64(stats.delay_after.max()));
            entry.push("delay_after_sum", Variant::Int64(stats.delay_after.sum()));
            entry.push("count", Variant::Uint64(stats.execution.count()));
            statistics.push(name, entry.into_object().as_variant());
        }
        statistics.into_object()
    }
}

impl NodeDelegate for StatisticsGatheringNodeDelegateWrapper {
    fn has_item(&mut self, id: &ItemId) -> bool {
        self.measure_mut("has_item", |delegate| delegate.has_item(id))
    }

    fn handle_block(
        &mut self,
        blk_msg: &BlockMessage,
        sync_mode: bool,
        contained_transaction_msg_ids: &mut Vec<MessageHashType>,
    ) -> Result<bool, DelegateError> {
        self.measure_mut("handle_block", |delegate| {
            delegate.handle_block(blk_msg, sync_mode, contained_transaction_msg_ids)
        })
    }

    fn handle_transaction(&mut self, trx_msg: &TrxMessage) -> Result<(), DelegateError> {
        self.measure_mut("handle_transaction", |delegate| {
            delegate.handle_transaction(trx_msg)
        })
    }

    fn handle_message(&mut self, message_to_process: &Message) -> Result<(), DelegateError> {
        self.measure_mut("handle_message", |delegate| {
            delegate.handle_message(message_to_process)
        })
    }

    fn get_block_ids(
        &mut self,
        blockchain_synopsis: &[ItemHash],
        remaining_item_count: &mut u32,
        limit: u32,
    ) -> Result<Vec<ItemHash>, DelegateError> {
        self.measure_mut("get_block_ids", |delegate| {
            delegate.get_block_ids(blockchain_synopsis, remaining_item_count, limit)
        })
    }

    fn get_item(&mut self, id: &ItemId) -> Result<Message, DelegateError> {
        self.measure_mut("get_item", |delegate| delegate.get_item(id))
    }

    fn get_chain_id(&self) -> ChainIdType {
        self.measure_ref("get_chain_id", |delegate| delegate.get_chain_id())
    }

    fn get_blockchain_synopsis(
        &mut self,
        reference_point: &ItemHash,
        number_of_blocks_after_reference_point: u32,
    ) -> Result<Vec<ItemHash>, DelegateError> {
        self.measure_mut("get_blockchain_synopsis", |delegate| {
            delegate
                .get_blockchain_synopsis(reference_point, number_of_blocks_after_reference_point)
        })
    }

    fn sync_status(&mut self, item_type: u32, item_count: u32) {
        self.measure_mut("sync_status", |delegate| {
            delegate.sync_status(item_type, item_count)
        })
    }

    fn connection_count_changed(&mut self, c: u32) {
        self.measure_mut("connection_count_changed", |delegate| {
            delegate.connection_count_changed(c)
        })
    }

    fn get_block_number(&mut self, block_id: &ItemHash) -> u32 {
        // The C++ asserts that this call is not preemptable and does not
        // measure it, but measuring is harmless.
        self.measure_mut("get_block_number", |delegate| {
            delegate.get_block_number(block_id)
        })
    }

    fn get_block_time(&mut self, block_id: &ItemHash) -> TimePointSec {
        self.measure_mut("get_block_time", |delegate| {
            delegate.get_block_time(block_id)
        })
    }

    fn get_head_block_id(&self) -> ItemHash {
        self.measure_ref("get_head_block_id", |delegate| delegate.get_head_block_id())
    }

    fn estimate_last_known_fork_from_git_revision_timestamp(&self, unix_timestamp: u32) -> u32 {
        self.measure_ref(
            "estimate_last_known_fork_from_git_revision_timestamp",
            |delegate| {
                delegate.estimate_last_known_fork_from_git_revision_timestamp(unix_timestamp)
            },
        )
    }

    fn error_encountered(&mut self, message: &str, error: Option<&Exception>) {
        self.measure_mut("error_encountered", |delegate| {
            delegate.error_encountered(message, error)
        })
    }

    fn get_current_block_interval_in_seconds(&self) -> u8 {
        self.measure_ref("get_current_block_interval_in_seconds", |delegate| {
            delegate.get_current_block_interval_in_seconds()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct CountingDelegate {
        has_item_calls: std::rc::Rc<std::cell::Cell<u32>>,
        last_item: Option<ItemId>,
    }

    impl NodeDelegate for CountingDelegate {
        fn has_item(&mut self, id: &ItemId) -> bool {
            self.has_item_calls.set(self.has_item_calls.get() + 1);
            self.last_item = Some(*id);
            true
        }
        fn handle_block(
            &mut self,
            _blk_msg: &BlockMessage,
            _sync_mode: bool,
            _contained: &mut Vec<MessageHashType>,
        ) -> Result<bool, DelegateError> {
            Ok(false)
        }
        fn handle_transaction(&mut self, _trx_msg: &TrxMessage) -> Result<(), DelegateError> {
            Ok(())
        }
        fn handle_message(&mut self, _message: &Message) -> Result<(), DelegateError> {
            Ok(())
        }
        fn get_block_ids(
            &mut self,
            _synopsis: &[ItemHash],
            remaining: &mut u32,
            _limit: u32,
        ) -> Result<Vec<ItemHash>, DelegateError> {
            *remaining = 0;
            Ok(Vec::new())
        }
        fn get_item(&mut self, _id: &ItemId) -> Result<Message, DelegateError> {
            Err(DelegateError::key_not_found("no item"))
        }
        fn get_chain_id(&self) -> ChainIdType {
            ChainIdType::default()
        }
        fn get_blockchain_synopsis(
            &mut self,
            _reference: &ItemHash,
            _n: u32,
        ) -> Result<Vec<ItemHash>, DelegateError> {
            Ok(Vec::new())
        }
        fn sync_status(&mut self, _item_type: u32, _item_count: u32) {}
        fn connection_count_changed(&mut self, _c: u32) {}
        fn get_block_number(&mut self, _block_id: &ItemHash) -> u32 {
            0
        }
        fn get_block_time(&mut self, _block_id: &ItemHash) -> TimePointSec {
            TimePointSec::default()
        }
        fn get_head_block_id(&self) -> ItemHash {
            ItemHash::default()
        }
        fn estimate_last_known_fork_from_git_revision_timestamp(&self, _ts: u32) -> u32 {
            0
        }
        fn error_encountered(&mut self, _message: &str, _error: Option<&Exception>) {}
        fn get_current_block_interval_in_seconds(&self) -> u8 {
            1
        }
    }

    #[test]
    fn wrapper_forwards_and_records() {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut wrapper = StatisticsGatheringNodeDelegateWrapper::new(Box::new(CountingDelegate {
            has_item_calls: calls.clone(),
            ..CountingDelegate::default()
        }));
        let item = ItemId::new(1001, ItemHash::default());
        assert!(wrapper.has_item(&item));
        assert!(wrapper.has_item(&item));
        assert_eq!(calls.get(), 2);
        let stats = wrapper.get_call_statistics();
        let entry = stats.get("has_item").unwrap().get_object().unwrap();
        assert_eq!(entry.get("count"), Some(&Variant::Uint64(2)));
        assert!(matches!(entry.get("min"), Some(Variant::Int64(_))));
        assert!(matches!(entry.get("mean"), Some(Variant::Double(_))));
        // Every measured method is present.
        assert!(stats.get("handle_block").is_some());
        assert!(stats.get("_note").is_some());
    }

    #[test]
    fn rolling_stats_keep_a_window() {
        let mut stats = RollingStats::default();
        assert_eq!(stats.min(), 0);
        assert_eq!(stats.max(), 0);
        assert_eq!(stats.rolling_mean(), 0.0);
        for value in 1..=10 {
            stats.add(value);
        }
        assert_eq!(stats.min(), 1);
        assert_eq!(stats.max(), 10);
        assert_eq!(stats.sum(), 55);
        assert_eq!(stats.count(), 10);
        assert_eq!(stats.rolling_mean(), 5.5);
    }
}
