//! Bridge between `net_node`'s `NodeDelegate` and the application's `Database`.
//!
//! The C++ `detail::application_impl` implements `node_delegate` through
//! inheritance; here a lightweight delegate holds a `Weak` reference to the
//! shared `ApplicationImpl` and translates P2P item/block/transaction messages
//! into `Database` calls.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use chain_core::database::Database;
use fc_base::exception::Exception;
use fc_base::time::TimePointSec;
use net_core::core_messages::{BlockMessage, ItemHash, ItemId, TrxMessage};
use net_core::message::{Message, MessageHashType};
use net_node::delegate::NodeDelegate as P2PNodeDelegate;
use net_node::error::{DelegateError, DelegateErrorKind};
use protocol::types::hash_types::{BlockIdType, ChainIdType};

use crate::application::ApplicationImpl;

pub const BLOCK_INTERVAL_SECONDS: u8 = 1;

fn to_item_hash(id: &BlockIdType) -> ItemHash {
    ItemHash::from_bytes(*id.as_bytes())
}

fn to_block_id(hash: &ItemHash) -> BlockIdType {
    BlockIdType::from_bytes(*hash.as_bytes())
}

fn delegate_error(error: impl std::fmt::Display) -> DelegateError {
    DelegateError::new(DelegateErrorKind::Rejected, error.to_string())
}

/// The `node_delegate` implementation installed by `Application::startup`.
pub struct AppNodeDelegate {
    app: Weak<RefCell<ApplicationImpl>>,
}

impl AppNodeDelegate {
    pub fn new(app: &Rc<RefCell<ApplicationImpl>>) -> Self {
        AppNodeDelegate { app: Rc::downgrade(app) }
    }

    fn with_db<T>(&self, f: impl FnOnce(&mut Database) -> T) -> Option<T> {
        self.app.upgrade().and_then(|app| {
            let mut app = app.borrow_mut();
            app.chain_db_mut().map(f)
        })
    }
}

impl P2PNodeDelegate for AppNodeDelegate {
    fn has_item(&mut self, id: &ItemId) -> bool {
        if id.item_type == BlockMessage::TYPE as u32 {
            let hash = ItemHash::from_bytes(*id.item_hash.as_bytes());
            self.with_db(|db| db.fetch_block_by_id(&to_block_id(&hash)).is_some())
                .unwrap_or(false)
        } else {
            false
        }
    }

    fn handle_block(
        &mut self,
        blk_msg: &BlockMessage,
        _sync_mode: bool,
        contained_transaction_msg_ids: &mut Vec<MessageHashType>,
    ) -> Result<bool, DelegateError> {
        let now = fc_base::time::TimePoint::now();
        let block_time = fc_base::time::TimePoint::from(fc_base::time::TimePointSec::new(
            blk_msg.block.header.header.timestamp.sec_since_epoch(),
        ));
        let latency_micros = now.time_since_epoch().count() - block_time.time_since_epoch().count();
        if latency_micros < -2_500_000 {
            return Err(DelegateError::new(
                DelegateErrorKind::BlockTimestampInFuture,
                "Rejecting block with timestamp in the future".to_string(),
            ));
        }

        let skip = match self.app.upgrade() {
            Some(app) => {
                let app = crate::application::Application::from_handle(app);
                if app.is_block_production() || app.is_force_validate() {
                    Database::SKIP_NOTHING
                } else {
                    Database::SKIP_TRANSACTION_SIGNATURES
                }
            }
            None => Database::SKIP_TRANSACTION_SIGNATURES,
        };
        let result = self.with_db(|db| db.push_block(&blk_msg.block, skip));
        match result {
            Some(Ok(switched)) => {
                // The C++ fills these with the transaction message ids in the
                // block when not syncing, so the node can drop the pending
                // transaction fetches. We fill them unconditionally; a
                // superset is harmless.
                for trx in &blk_msg.block.transactions {
                    if let Ok(message) = Message::from_payload(&TrxMessage::new(
                        trx.precomputable.signed.clone(),
                    )) {
                        contained_transaction_msg_ids.push(message.id());
                    }
                }
                if let Some(app) = self.app.upgrade() {
                    let app = crate::application::Application::from_handle(app);
                    app.dispatch_notifications();
                }
                Ok(switched)
            }
            Some(Err(error)) => Err(delegate_error(error)),
            None => Err(delegate_error("database unavailable")),
        }
    }

    fn handle_transaction(&mut self, trx_msg: &TrxMessage) -> Result<(), DelegateError> {
        let result = self.with_db(|db| db.push_transaction(&trx_msg.trx, 0));
        match result {
            Some(Ok(_)) => {
                if let Some(app) = self.app.upgrade() {
                    let app = crate::application::Application::from_handle(app);
                    app.dispatch_notifications();
                }
                Ok(())
            }
            Some(Err(error)) => Err(delegate_error(error)),
            None => Err(delegate_error("database unavailable")),
        }
    }

    fn handle_message(&mut self, _message_to_process: &Message) -> Result<(), DelegateError> {
        // The C++ throws "Invalid Message Type" here.
        Err(delegate_error("Invalid Message Type"))
    }

    fn get_block_ids(
        &mut self,
        blockchain_synopsis: &[ItemHash],
        remaining_item_count: &mut u32,
        limit: u32,
    ) -> Result<Vec<ItemHash>, DelegateError> {
        *remaining_item_count = 0;
        let head = match self.with_db(|db| db.head_block_num()) {
            Some(head) => head,
            None => return Err(delegate_error("database unavailable")),
        };
        if head == 0 {
            return Ok(Vec::new());
        }

        let mut last_known_block_id = BlockIdType::default();
        let no_blocks_in_synopsis = blockchain_synopsis.is_empty()
            || (blockchain_synopsis.len() == 1 && blockchain_synopsis[0] == ItemHash::default());
        if !no_blocks_in_synopsis {
            let mut found = false;
            for hash in blockchain_synopsis.iter().rev() {
                if *hash == ItemHash::default() {
                    last_known_block_id = to_block_id(hash);
                    found = true;
                    break;
                }
                let block_id = to_block_id(hash);
                let known = self
                    .with_db(|db| {
                        db.is_known_block(&block_id)
                            && db
                                .get_block_id_for_num(protocol::core::block::num_from_id(&block_id))
                                .map(|preferred| preferred == block_id)
                                .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if known {
                    last_known_block_id = block_id;
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(DelegateError::new(
                    DelegateErrorKind::PeerIsOnUnreachableFork,
                    "Unable to provide a list of blocks starting at any of the blocks in peer's synopsis"
                        .to_string(),
                ));
            }
        }

        let first_num = protocol::core::block::num_from_id(&last_known_block_id);
        let ids = self
            .with_db(|db| -> Result<Vec<BlockIdType>, DelegateError> {
                let mut result = Vec::new();
                let mut num = first_num;
                while num <= head && result.len() < limit as usize {
                    if num > 0 {
                        result.push(db.get_block_id_for_num(num).map_err(delegate_error)?);
                    }
                    num = num.wrapping_add(1);
                }
                Ok(result)
            })
            .ok_or_else(|| delegate_error("database unavailable"))??;

        if let Some(last) = ids.last() {
            let last_num = protocol::core::block::num_from_id(last);
            if last_num < head {
                *remaining_item_count = head - last_num;
            }
        }
        Ok(ids.iter().map(to_item_hash).collect())
    }

    fn get_item(&mut self, id: &ItemId) -> Result<Message, DelegateError> {
        let hash = ItemHash::from_bytes(*id.item_hash.as_bytes());
        let block = self
            .with_db(|db| db.fetch_block_by_id(&to_block_id(&hash)))
            .flatten()
            .ok_or_else(|| delegate_error("item not found"))?;
        Message::from_payload(&BlockMessage::new(block).map_err(delegate_error)?).map_err(delegate_error)
    }

    fn get_chain_id(&self) -> ChainIdType {
        self.app
            .upgrade()
            .and_then(|app| {
                app.borrow().chain_db_ref().map(|db| {
                    db.find_object(
                        chain_types::impl_ids::ChainPropertyId::default().to_object_id(),
                    )
                    .and_then(|object| {
                        object
                            .as_any()
                            .downcast_ref::<chain_core::global::ChainPropertyObject>()
                    })
                    .map(|property| property.chain_id)
                    .unwrap_or_default()
                })
            })
            .unwrap_or_default()
    }

    fn get_blockchain_synopsis(
        &mut self,
        reference_point: &ItemHash,
        number_of_blocks_after_reference_point: u32,
    ) -> Result<Vec<ItemHash>, DelegateError> {
        let reference = to_block_id(reference_point);
        let result = self.with_db(|db| -> Result<Vec<BlockIdType>, DelegateError> {
            let mut synopsis: Vec<BlockIdType> = Vec::new();
            let mut low_block_num = db.last_non_undoable_block_num();
            let high_block_num: u32;
            let non_fork_high_block_num: u32;
            let mut fork_history: Vec<BlockIdType> = Vec::new();

            if reference != BlockIdType::default() {
                let reference_point_block_num =
                    protocol::core::block::num_from_id(&reference);
                let included = db
                    .get_block_id_for_num(reference_point_block_num)
                    .map(|preferred| preferred == reference)
                    .unwrap_or(false);
                if included {
                    high_block_num = reference_point_block_num;
                    non_fork_high_block_num = reference_point_block_num;
                    if reference_point_block_num < low_block_num {
                        low_block_num = reference_point_block_num;
                    }
                } else {
                    fork_history = db
                        .get_block_ids_on_fork(reference)
                        .map_err(delegate_error)?;
                    if fork_history.len() < 2 {
                        return Err(delegate_error("fork history is too short"));
                    }
                    if fork_history[0] != reference {
                        return Err(delegate_error(
                            "fork history does not start at the reference point",
                        ));
                    }
                    let last_non_fork_block =
                        *fork_history.last().expect("checked non-empty");
                    fork_history.pop(); // remove the common ancestor
                    fork_history.reverse();
                    non_fork_high_block_num =
                        if last_non_fork_block == BlockIdType::default() {
                            0
                        } else {
                            protocol::core::block::num_from_id(&last_non_fork_block)
                        };
                    high_block_num =
                        non_fork_high_block_num.wrapping_add(fork_history.len() as u32);
                    if fork_history.is_empty()
                        || protocol::core::block::num_from_id(
                            fork_history.last().expect("checked non-empty"),
                        ) != high_block_num
                    {
                        return Err(delegate_error("fork history does not link"));
                    }
                }
                if non_fork_high_block_num < low_block_num {
                    return Err(DelegateError::new(
                        DelegateErrorKind::BlockOlderThanUndoHistory,
                        "Peer is on a fork I'm unable to switch to".to_string(),
                    ));
                }
            } else {
                high_block_num = db.head_block_num();
                non_fork_high_block_num = high_block_num;
                if high_block_num == 0 {
                    return Ok(synopsis);
                }
            }

            if low_block_num == 0 {
                low_block_num = 1;
            }
            let true_high_block_num =
                high_block_num.wrapping_add(number_of_blocks_after_reference_point);
            loop {
                if low_block_num <= non_fork_high_block_num {
                    synopsis.push(
                        db.get_block_id_for_num(low_block_num)
                            .map_err(delegate_error)?,
                    );
                } else {
                    let index = (low_block_num - non_fork_high_block_num - 1) as usize;
                    let id = *fork_history
                        .get(index)
                        .ok_or_else(|| delegate_error("fork history index out of range"))?;
                    synopsis.push(id);
                }
                let step = true_high_block_num
                    .wrapping_sub(low_block_num)
                    .wrapping_add(2)
                    / 2;
                if step == 0 {
                    break;
                }
                low_block_num = low_block_num.wrapping_add(step);
                if low_block_num > high_block_num {
                    break;
                }
            }
            Ok(synopsis)
        });
        let ids = result.ok_or_else(|| delegate_error("database unavailable"))??;
        Ok(ids.iter().map(to_item_hash).collect())
    }

    fn sync_status(&mut self, _item_type: u32, _item_count: u32) {}

    fn connection_count_changed(&mut self, _c: u32) {}

    fn get_block_number(&mut self, block_id: &ItemHash) -> u32 {
        // The C++ `application_impl::get_block_number` is
        // `block_header::num_from_id(block_id)`: the block number is encoded
        // big-endian in the first four bytes of the block id, so it is known
        // even for a block we have not received yet.
        u32::from_be_bytes([
            block_id.as_bytes()[0],
            block_id.as_bytes()[1],
            block_id.as_bytes()[2],
            block_id.as_bytes()[3],
        ])
    }

    fn get_block_time(&mut self, block_id: &ItemHash) -> TimePointSec {
        let num = self.get_block_number(block_id);
        if num == 0 {
            return TimePointSec::new(0);
        }
        self.with_db(|db| {
            db.fetch_block_by_id(&to_block_id(block_id))
                .map(|block| block.header.header.timestamp.0)
                .unwrap_or_else(|| TimePointSec::new(0))
        }).unwrap_or_else(|| TimePointSec::new(0))
    }

    fn get_head_block_id(&self) -> ItemHash {
        self.app
            .upgrade()
            .and_then(|app| {
                app.borrow().chain_db_ref().map(|db| {
                    db.find_object(
                        chain_types::impl_ids::DynamicGlobalPropertyId::default()
                            .to_object_id(),
                    )
                    .and_then(|object| {
                        object
                            .as_any()
                            .downcast_ref::<chain_core::global::DynamicGlobalPropertyObject>()
                    })
                    .map(|dynamic| to_item_hash(&dynamic.head_block_id))
                    .unwrap_or_default()
                })
            })
            .unwrap_or_default()
    }

    fn estimate_last_known_fork_from_git_revision_timestamp(&self, _unix_timestamp: u32) -> u32 {
        0
    }

    fn error_encountered(&mut self, message: &str, _error: Option<&Exception>) {
        eprintln!("P2P delegate error: {message}");
    }

    fn get_current_block_interval_in_seconds(&self) -> u8 {
        BLOCK_INTERVAL_SECONDS
    }
}
