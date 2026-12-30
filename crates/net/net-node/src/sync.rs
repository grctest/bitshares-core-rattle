//! Blockchain synchronization: the sync item fetch loop, the blockchain
//! item-id exchange, the sync block backlog, and block processing.
//!
//! This is the `node.cpp` half that implements `sync_from`: a peer is asked
//! for the ids of the blocks it has after our synopsis, the ids are queued per
//! peer, blocks are fetched in batches, and received blocks are pushed to the
//! delegate in order. Blocks that do not form a prefix are kept in
//! `received_sync_items` until the missing earlier block arrives.
//!
//! "Checkpoint" logic here is the hard-fork set: a block number in
//! `hard_fork_block_numbers` is a checkpoint where peers that cannot
//! understand later blocks are disconnected, and a peer's last-known fork is
//! used to reject clients that are too old to follow us.

use crate::delegate::NodeDelegate;
use std::collections::{BTreeMap, HashSet, VecDeque};

use fc_base::time::{TimePoint, TimePointSec};
use net_core::config::{FUTURE_SYNC_BLOCKS_GRACE_PERIOD_SEC, MIN_BLOCK_IDS_TO_PREFETCH};
use net_core::core_messages::{
    BlockMessage, BlockchainItemIdsInventoryMessage, CoreMessageType,
    FetchBlockchainItemIdsMessage, FetchItemsMessage, ItemHash, ItemId,
};
use net_core::message::{Message, MessageHashType};
use net_peer::peer_database::PotentialPeerRecord;
use platform_net::ip::Endpoint;

use crate::dispatch::{send_message_to_peer, send_payload};
use crate::error::{DelegateErrorKind, NodeError};
use crate::node::NodeImpl;
use crate::peer::PeerConnectionPtr;

/// `GRAPHENE_MIN_BLOCK_INTERVAL`: one second.
pub const MIN_BLOCK_INTERVAL_SECONDS: u32 = 1;

impl NodeImpl {
    /// `have_already_received_sync_item(item_hash)`.
    pub fn have_already_received_sync_item(&self, item_hash: &ItemHash) -> bool {
        self.received_sync_items
            .iter()
            .any(|message| message.block_id == *item_hash)
            || self
                .new_received_sync_items
                .iter()
                .any(|message| message.block_id == *item_hash)
    }

    /// `request_sync_item_from_peer(peer, item)`.
    pub fn request_sync_item_from_peer(
        &mut self,
        peer: &PeerConnectionPtr,
        item_to_request: ItemHash,
    ) {
        let item_id_to_request =
            ItemId::new(CoreMessageType::BlockMessage.value(), item_to_request);
        self.active_sync_requests
            .insert(item_to_request, TimePoint::now());
        {
            let mut peer_ref = peer.borrow_mut();
            peer_ref.last_sync_item_received_time = TimePoint::now();
            peer_ref
                .sync_items_requested_from_peer
                .insert(item_to_request);
        }
        let message = FetchItemsMessage::new(
            item_id_to_request.item_type,
            vec![item_id_to_request.item_hash],
        );
        send_payload(peer, &message);
    }

    /// `request_sync_items_from_peer(peer, items)`.
    pub fn request_sync_items_from_peer(
        &mut self,
        peer: &PeerConnectionPtr,
        items_to_request: &[ItemHash],
    ) {
        {
            let mut peer_ref = peer.borrow_mut();
            for item in items_to_request {
                self.active_sync_requests.insert(*item, TimePoint::now());
                peer_ref.last_sync_item_received_time = TimePoint::now();
                peer_ref.sync_items_requested_from_peer.insert(*item);
            }
        }
        let message = FetchItemsMessage::new(
            CoreMessageType::BlockMessage.value(),
            items_to_request.to_vec(),
        );
        send_payload(peer, &message);
    }

    /// `fetch_sync_items_loop()`, one iteration.
    pub fn fetch_sync_items_loop_once(&mut self) {
        self.sync_items_to_fetch_updated = false;

        if !self.suspend_fetching_sync_blocks {
            let mut sync_item_requests_to_send: Vec<(PeerConnectionPtr, Vec<ItemHash>)> =
                Vec::new();
            let mut sync_items_to_request: HashSet<ItemHash> = HashSet::new();

            for peer in self.active_connections.snapshot() {
                let (needs, idle, inhibited, ids) = {
                    let peer_ref = peer.borrow();
                    (
                        peer_ref.we_need_sync_items_from_peer,
                        peer_ref.idle(),
                        peer_ref.inhibit_fetching_sync_blocks,
                        peer_ref
                            .ids_of_items_to_get
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>(),
                    )
                };
                if !needs || !idle || inhibited {
                    continue;
                }
                if sync_item_requests_to_send
                    .iter()
                    .any(|(scheduled, _)| std::rc::Rc::ptr_eq(scheduled, &peer))
                {
                    continue;
                }
                for item in ids {
                    if !self.have_already_received_sync_item(&item)
                        && !sync_items_to_request.contains(&item)
                        && !self.active_sync_requests.contains_key(&item)
                    {
                        match sync_item_requests_to_send
                            .iter_mut()
                            .find(|(scheduled, _)| std::rc::Rc::ptr_eq(scheduled, &peer))
                        {
                            Some((_, items)) => items.push(item),
                            None => sync_item_requests_to_send.push((peer.clone(), vec![item])),
                        }
                        sync_items_to_request.insert(item);
                        let count = sync_item_requests_to_send
                            .iter()
                            .find(|(scheduled, _)| std::rc::Rc::ptr_eq(scheduled, &peer))
                            .map(|(_, items)| items.len())
                            .unwrap_or(0);
                        if count >= self.max_sync_blocks_per_peer {
                            break;
                        }
                    }
                }
            }

            for (peer, items) in sync_item_requests_to_send {
                self.request_sync_items_from_peer(&peer, &items);
            }
        }
    }

    /// `trigger_fetch_sync_items_loop()`.
    pub fn trigger_fetch_sync_items_loop(&mut self) {
        self.sync_items_to_fetch_updated = true;
    }

    /// `calculate_unsynced_block_count_from_all_peers()`.
    pub fn calculate_unsynced_block_count_from_all_peers(&self) -> u32 {
        let mut max_number_of_unfetched_items = 0u32;
        for peer in self.active_connections.snapshot() {
            let peer_ref = peer.borrow();
            let this_peer_count = (peer_ref.ids_of_items_to_get.len() as u32)
                .saturating_add(peer_ref.number_of_unfetched_item_ids);
            max_number_of_unfetched_items = max_number_of_unfetched_items.max(this_peer_count);
        }
        max_number_of_unfetched_items
    }

    /// `create_blockchain_synopsis_for_peer(peer)`.
    pub fn create_blockchain_synopsis_for_peer(
        &mut self,
        peer: &PeerConnectionPtr,
    ) -> Result<Vec<ItemHash>, NodeError> {
        let (reference_point, original_ids_of_items_to_get) = {
            let peer_ref = peer.borrow();
            (
                peer_ref.last_block_delegate_has_seen,
                peer_ref
                    .ids_of_items_to_get
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let number_of_blocks_after_reference_point = original_ids_of_items_to_get.len() as u32;

        let mut synopsis = match &mut self.delegate {
            Some(delegate) => delegate
                .get_blockchain_synopsis(&reference_point, number_of_blocks_after_reference_point)
                .map_err(NodeError::Delegate)?,
            None => Vec::new(),
        };

        if number_of_blocks_after_reference_point != 0 {
            let first_block_num_in_ids_to_get = match &mut self.delegate {
                Some(delegate) => delegate.get_block_number(&original_ids_of_items_to_get[0]),
                None => 0,
            };
            let true_high_block_num = first_block_num_in_ids_to_get
                .wrapping_add(number_of_blocks_after_reference_point)
                .wrapping_sub(1);
            let low_block_num = if synopsis.is_empty() {
                1
            } else {
                match &mut self.delegate {
                    Some(delegate) => delegate.get_block_number(&synopsis[0]),
                    None => 1,
                }
            };
            let mut low_block_num = low_block_num;
            loop {
                if low_block_num >= first_block_num_in_ids_to_get {
                    let index = (low_block_num - first_block_num_in_ids_to_get) as usize;
                    if let Some(item) = original_ids_of_items_to_get.get(index) {
                        synopsis.push(*item);
                    }
                }
                let step = true_high_block_num
                    .wrapping_sub(low_block_num)
                    .wrapping_add(2)
                    / 2;
                if step == 0 {
                    break;
                }
                low_block_num = low_block_num.wrapping_add(step);
                if low_block_num > true_high_block_num {
                    break;
                }
            }
            debug_assert_eq!(synopsis.last(), original_ids_of_items_to_get.last());
        }
        Ok(synopsis)
    }

    /// `fetch_next_batch_of_item_ids_from_peer(peer, reset_fork_tracking)`.
    pub fn fetch_next_batch_of_item_ids_from_peer(
        &mut self,
        peer: &PeerConnectionPtr,
        reset_fork_tracking_data_for_peer: bool,
    ) {
        if reset_fork_tracking_data_for_peer {
            let genesis_time = match &mut self.delegate {
                Some(delegate) => delegate.get_block_time(&ItemHash::default()),
                None => TimePointSec::default(),
            };
            let mut peer_ref = peer.borrow_mut();
            peer_ref.last_block_delegate_has_seen = ItemHash::default();
            peer_ref.last_block_time_delegate_has_seen = genesis_time;
        }

        match self.create_blockchain_synopsis_for_peer(peer) {
            Ok(blockchain_synopsis) => {
                {
                    let mut peer_ref = peer.borrow_mut();
                    peer_ref.item_ids_requested_from_peer =
                        Some((blockchain_synopsis.clone(), TimePoint::now()));
                }
                let message =
                    FetchBlockchainItemIdsMessage::new(self.sync_item_type, blockchain_synopsis);
                send_payload(peer, &message);
            }
            Err(NodeError::Delegate(error))
                if error.kind == DelegateErrorKind::BlockOlderThanUndoHistory =>
            {
                self.disconnect_from_peer(
                    peer,
                    "You are on a fork I'm unable to switch to",
                    false,
                    None,
                );
            }
            Err(NodeError::Delegate(error)) if error.kind == DelegateErrorKind::Canceled => {}
            Err(error) => {
                self.disconnect_from_peer(
                    peer,
                    &format!("Error creating blockchain synopsis: {error}"),
                    true,
                    Some(error.to_exception()),
                );
            }
        }
    }

    /// `on_blockchain_item_ids_inventory_message(peer, inventory)`.
    pub fn on_blockchain_item_ids_inventory_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        blockchain_item_ids_inventory_message_received: &BlockchainItemIdsInventoryMessage,
    ) {
        let item_ids_requested = originating_peer
            .borrow()
            .item_ids_requested_from_peer
            .clone();
        let Some(synopsis_sent_in_request) = item_ids_requested else {
            return;
        };
        let synopsis_sent_in_request = synopsis_sent_in_request.0;

        // Validate that the reply is a sequential list of blocks that builds
        // off something in the synopsis we sent.
        if !blockchain_item_ids_inventory_message_received
            .item_hashes_available
            .is_empty()
        {
            let hashes = &blockchain_item_ids_inventory_message_received.item_hashes_available;
            let first_block_number_in_response = match &mut self.delegate {
                Some(delegate) => delegate.get_block_number(&hashes[0]),
                None => 0,
            };
            let total_items = hashes.len() as u32;
            for index in 1..total_items {
                let actual_num = match &mut self.delegate {
                    Some(delegate) => delegate.get_block_number(&hashes[index as usize]),
                    None => 0,
                };
                let expected_num = first_block_number_in_response.wrapping_add(index);
                if actual_num != expected_num {
                    self.disconnect_from_peer(
                        originating_peer,
                        "You gave an invalid response to my request for sync blocks",
                        true,
                        Some(NodeError::Protocol(format!(
                            "The list of blocks you provided is not sequential, the {index}th block in their reply was block number {actual_num}, but it should have been number {expected_num}"
                        ))
                        .to_exception()),
                    );
                    return;
                }
            }

            let first_item_hash = hashes[0];
            if synopsis_sent_in_request.is_empty() {
                // We asked for all blocks, so the first must be block 1.
                let first_number = match &mut self.delegate {
                    Some(delegate) => delegate.get_block_number(&first_item_hash),
                    None => 0,
                };
                if first_number != 1 {
                    self.disconnect_from_peer(
                        originating_peer,
                        "You gave an invalid response to my request for sync blocks",
                        true,
                        Some(NodeError::Protocol(format!(
                            "I asked for blocks starting from the beginning of the chain, but you returned a list starting with {first_item_hash}"
                        ))
                        .to_exception()),
                    );
                    return;
                }
            } else if !synopsis_sent_in_request.contains(&first_item_hash) {
                self.disconnect_from_peer(
                    originating_peer,
                    "You gave an invalid response to my request for sync blocks",
                    true,
                    Some(NodeError::Protocol(format!(
                        "I asked for blocks following something in {synopsis_sent_in_request:?}, but you returned a list starting with {first_item_hash}"
                    ))
                    .to_exception()),
                );
                return;
            }
        }
        originating_peer.borrow_mut().item_ids_requested_from_peer = None;

        let hashes = &blockchain_item_ids_inventory_message_received.item_hashes_available;

        // If the peer has nothing after what we asked for, we are in sync.
        let peer_has_nothing_new =
            blockchain_item_ids_inventory_message_received.total_remaining_item_count == 0
                && (hashes.is_empty()
                    || (hashes.len() == 1
                        && match &mut self.delegate {
                            Some(delegate) => delegate.has_item(&ItemId::new(
                                blockchain_item_ids_inventory_message_received.item_type,
                                hashes[0],
                            )),
                            None => false,
                        }))
                && originating_peer.borrow().ids_of_items_to_get.is_empty()
                && originating_peer.borrow().number_of_unfetched_item_ids == 0;
        if peer_has_nothing_new {
            originating_peer.borrow_mut().we_need_sync_items_from_peer = false;
            let new_number_of_unfetched_items =
                self.calculate_unsynced_block_count_from_all_peers();
            self.total_num_of_unfetched_items = new_number_of_unfetched_items;
            if new_number_of_unfetched_items == 0 {
                if let Some(delegate) = &mut self.delegate {
                    delegate
                        .sync_status(blockchain_item_ids_inventory_message_received.item_type, 0);
                }
            }
            return;
        }

        let mut item_hashes_received: VecDeque<ItemHash> = hashes.iter().copied().collect();
        originating_peer.borrow_mut().number_of_unfetched_item_ids =
            blockchain_item_ids_inventory_message_received.total_remaining_item_count;

        if !item_hashes_received.is_empty()
            && originating_peer.borrow().ids_of_items_to_get.is_empty()
        {
            // Flush items other peers already gave us.
            let mut is_first_item_for_other_peer = false;
            let first = *item_hashes_received.front().unwrap();
            for peer in self.active_connections.snapshot() {
                if std::rc::Rc::ptr_eq(&peer, originating_peer) {
                    continue;
                }
                let peer_ref = peer.borrow();
                if !peer_ref.ids_of_items_to_get.is_empty()
                    && peer_ref.ids_of_items_to_get.front() == Some(&first)
                {
                    is_first_item_for_other_peer = true;
                    break;
                }
            }
            if !is_first_item_for_other_peer {
                loop {
                    let Some(front) = item_hashes_received.front().copied() else {
                        break;
                    };
                    let have = match &mut self.delegate {
                        Some(delegate) => delegate.has_item(&ItemId::new(
                            blockchain_item_ids_inventory_message_received.item_type,
                            front,
                        )),
                        None => false,
                    };
                    if !have {
                        break;
                    }
                    let block_time = match &mut self.delegate {
                        Some(delegate) => delegate.get_block_time(&front),
                        None => TimePointSec::default(),
                    };
                    {
                        let mut peer_ref = originating_peer.borrow_mut();
                        peer_ref.last_block_delegate_has_seen = front;
                        peer_ref.last_block_time_delegate_has_seen = block_time.into();
                    }
                    item_hashes_received.pop_front();
                }
            }
        } else if !item_hashes_received.is_empty() {
            // The new list should extend the existing one, but the peer may
            // have switched forks; pop until the lists meet.
            loop {
                if originating_peer.borrow().ids_of_items_to_get.is_empty() {
                    break;
                }
                let back = originating_peer
                    .borrow()
                    .ids_of_items_to_get
                    .back()
                    .copied()
                    .unwrap();
                if Some(&back) == item_hashes_received.front() {
                    break;
                }
                originating_peer.borrow_mut().ids_of_items_to_get.pop_back();
            }
            if originating_peer.borrow().ids_of_items_to_get.is_empty() {
                // Fork switch with no common unfetched item: the front must be
                // a block we knew about from the initial synopsis.
                let front = *item_hashes_received.front().unwrap();
                debug_assert!(match &mut self.delegate {
                    Some(delegate) => delegate.has_item(&ItemId::new(self.sync_item_type, front)),
                    None => false,
                });
                let block_time = match &mut self.delegate {
                    Some(delegate) => delegate.get_block_time(&front),
                    None => TimePointSec::default(),
                };
                {
                    let mut peer_ref = originating_peer.borrow_mut();
                    peer_ref.last_block_delegate_has_seen = front;
                    peer_ref.last_block_time_delegate_has_seen = block_time.into();
                }
                item_hashes_received.pop_front();
            } else {
                originating_peer.borrow_mut().ids_of_items_to_get.pop_back();
            }
        }

        if !item_hashes_received.is_empty()
            && !originating_peer.borrow().ids_of_items_to_get.is_empty()
        {
            debug_assert_ne!(
                item_hashes_received.front(),
                originating_peer.borrow().ids_of_items_to_get.back()
            );
        }

        // Nobody can have more blocks than fit between genesis and now.
        let minimum_time_of_last_offered_block = {
            let peer_ref = originating_peer.borrow();
            TimePointSec::from(peer_ref.last_block_time_delegate_has_seen.to_time_point())
                + peer_ref
                    .number_of_unfetched_item_ids
                    .saturating_mul(MIN_BLOCK_INTERVAL_SECONDS)
        };
        let now = TimePointSec::from(TimePoint::now());
        if minimum_time_of_last_offered_block > now + FUTURE_SYNC_BLOCKS_GRACE_PERIOD_SEC {
            self.disconnect_from_peer(
                originating_peer,
                "You offered me a list of more sync blocks than could possibly exist",
                true,
                Some(NodeError::Protocol(format!(
                    "You offered me a list of more sync blocks than could possibly exist. Total blocks offered: {}, Minimum time of the last block you offered: {minimum_time_of_last_offered_block}, Now: {now}",
                    originating_peer.borrow().number_of_unfetched_item_ids
                ))
                .to_exception()),
            );
            return;
        }

        {
            let mut peer_ref = originating_peer.borrow_mut();
            for item in item_hashes_received {
                peer_ref.ids_of_items_to_get.push_back(item);
            }
        }

        let new_number_of_unfetched_items = self.calculate_unsynced_block_count_from_all_peers();
        if new_number_of_unfetched_items != self.total_num_of_unfetched_items {
            if let Some(delegate) = &mut self.delegate {
                delegate.sync_status(
                    blockchain_item_ids_inventory_message_received.item_type,
                    new_number_of_unfetched_items,
                );
            }
        }
        self.total_num_of_unfetched_items = new_number_of_unfetched_items;

        if blockchain_item_ids_inventory_message_received.total_remaining_item_count != 0 {
            if originating_peer.borrow().ids_of_items_to_get.len() as u32
                > MIN_BLOCK_IDS_TO_PREFETCH
            {
                self.trigger_fetch_sync_items_loop();
            } else {
                self.fetch_next_batch_of_item_ids_from_peer(originating_peer, false);
            }
        } else if !originating_peer.borrow().ids_of_items_to_get.is_empty() {
            self.trigger_fetch_sync_items_loop();
        } else {
            self.fetch_next_batch_of_item_ids_from_peer(originating_peer, false);
        }
    }

    /// `process_block_during_syncing(peer, block, hash)`.
    pub fn process_block_during_syncing(
        &mut self,
        _originating_peer: &PeerConnectionPtr,
        block_message_to_process: &BlockMessage,
        _message_hash: &MessageHashType,
    ) {
        self.new_received_sync_items
            .push_front(block_message_to_process.clone());
        self.trigger_process_backlog_of_sync_blocks();
    }

    /// `process_block_when_in_sync(peer, block, hash)`.
    pub fn process_block_when_in_sync(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        block_message_to_process: &BlockMessage,
        message_hash: &MessageHashType,
    ) {
        let message_receive_time = TimePoint::now();
        let block_number = block_message_to_process.block.header.block_num();
        let block_time = block_message_to_process.block.header.header.timestamp;

        let mut peers_to_disconnect: Vec<PeerConnectionPtr> = Vec::new();
        let mut disconnect_reason = String::new();
        let mut disconnect_exception: Option<fc_base::exception::Exception> = None;
        let mut restart_sync = false;

        if !self
            .most_recent_blocks_accepted
            .iter()
            .any(|hash| *hash == block_message_to_process.block_id)
        {
            let mut contained_transaction_msg_ids = Vec::new();
            let handle_result = match &mut self.delegate {
                Some(delegate) => delegate.handle_block(
                    block_message_to_process,
                    false,
                    &mut contained_transaction_msg_ids,
                ),
                None => Err(crate::error::DelegateError::new(
                    DelegateErrorKind::Other,
                    "no delegate",
                )),
            };
            match handle_result {
                Ok(_) => {
                    let message_validated_time = TimePoint::now();
                    self.most_recent_blocks_accepted
                        .push_back(block_message_to_process.block_id);

                    let block_message_item_id =
                        ItemId::new(CoreMessageType::BlockMessage.value(), *message_hash);
                    for peer in self.active_connections.snapshot() {
                        let mut peer_ref = peer.borrow_mut();
                        if peer_ref
                            .inventory_peer_advertised_to_us
                            .contains(&block_message_item_id)
                        {
                            peer_ref.last_block_delegate_has_seen =
                                block_message_to_process.block_id;
                            peer_ref.last_block_time_delegate_has_seen = block_time.into();
                        }
                        peer_ref.clear_old_inventory();
                    }
                    let propagation_data = crate::message_cache::MessagePropagationData {
                        received_time: message_receive_time,
                        validated_time: message_validated_time,
                        originating_peer: originating_peer.borrow().node_id,
                    };
                    if let Ok(message) = Message::from_payload(block_message_to_process) {
                        self.broadcast_with_propagation(&message, propagation_data);
                    }
                    self.message_cache.borrow_mut().block_accepted();

                    // Transactions contained in the block will never be fetched
                    // separately; drop any queued request for them.
                    for transaction_message_hash in &contained_transaction_msg_ids {
                        self.items_to_fetch.erase(&ItemId::new(
                            CoreMessageType::TrxMessage.value(),
                            *transaction_message_hash,
                        ));
                    }

                    if self.is_hard_fork_block(block_number) {
                        let mut peers = Vec::new();
                        for peer in self.active_connections.snapshot() {
                            let last_fork = peer.borrow().last_known_fork_block_number;
                            if last_fork != 0 {
                                let next_fork =
                                    self.get_next_known_hard_fork_block_number(last_fork);
                                if next_fork != 0 && next_fork <= block_number {
                                    peers.push(peer);
                                }
                            }
                        }
                        if !peers.is_empty() {
                            disconnect_reason = format!(
                                "You need to upgrade your client due to hard fork at block {block_number}"
                            );
                            disconnect_exception =
                                Some(fc_base::exception::Exception::with_message(
                                    fc_base::exception::ExceptionKind::Exception,
                                    disconnect_reason.clone(),
                                ));
                            peers_to_disconnect = peers;
                        }
                    }
                }
                Err(error) if error.kind == DelegateErrorKind::Canceled => {
                    return;
                }
                Err(error) if error.kind == DelegateErrorKind::UnlinkableBlock => {
                    restart_sync = true;
                }
                Err(error) => {
                    disconnect_reason =
                        "You offered me a block that I have deemed to be invalid".to_string();
                    disconnect_exception = Some(error.to_exception());
                    peers_to_disconnect.push(originating_peer.clone());
                    let block_id = block_message_to_process.block_id;
                    for peer in self.active_connections.snapshot() {
                        let matches = peer
                            .borrow()
                            .ids_of_items_to_get
                            .front()
                            .map(|front| *front == block_id)
                            .unwrap_or(false);
                        if matches {
                            peers_to_disconnect.push(peer);
                        }
                    }
                }
            }
        } else {
            // Already accepted through the sync mechanism.
        }

        if restart_sync {
            self.start_synchronizing_with_peer(originating_peer);
        }

        for peer in peers_to_disconnect {
            let exception = disconnect_exception.clone();
            self.disconnect_from_peer(&peer, &disconnect_reason, true, exception);
        }
    }

    /// `process_block_message(peer, message, message_hash)`.
    pub fn process_block_message(
        &mut self,
        originating_peer: &PeerConnectionPtr,
        message_to_process: &Message,
        message_hash: &MessageHashType,
    ) {
        let block_message_to_process = match message_to_process.as_message::<BlockMessage>() {
            Ok(block) => block,
            Err(error) => {
                self.disconnect_from_peer(
                    originating_peer,
                    "Received a malformed block message",
                    true,
                    Some(NodeError::from(error).to_exception()),
                );
                return;
            }
        };

        // Was it requested during normal operation?
        let requested_normal = originating_peer
            .borrow()
            .items_requested_from_peer
            .contains_key(&ItemId::new(
                CoreMessageType::BlockMessage.value(),
                *message_hash,
            ));
        if requested_normal {
            originating_peer
                .borrow_mut()
                .items_requested_from_peer
                .remove(&ItemId::new(
                    CoreMessageType::BlockMessage.value(),
                    *message_hash,
                ));
            self.process_block_when_in_sync(
                originating_peer,
                &block_message_to_process,
                message_hash,
            );
            if originating_peer.borrow().idle() {
                self.trigger_fetch_items_loop();
            }
            return;
        }

        // Or during sync?
        if originating_peer
            .borrow()
            .sync_items_requested_from_peer
            .contains(&block_message_to_process.block_id)
        {
            originating_peer
                .borrow_mut()
                .sync_items_requested_from_peer
                .remove(&block_message_to_process.block_id);
            originating_peer.borrow_mut().last_sync_item_received_time = TimePoint::now();
            self.active_sync_requests
                .remove(&block_message_to_process.block_id);
            self.process_block_during_syncing(
                originating_peer,
                &block_message_to_process,
                message_hash,
            );
            if originating_peer.borrow().idle() {
                let unfetched = originating_peer.borrow().number_of_unfetched_item_ids;
                let queued = originating_peer.borrow().ids_of_items_to_get.len() as u32;
                if unfetched > 0 && queued < MIN_BLOCK_IDS_TO_PREFETCH {
                    self.fetch_next_batch_of_item_ids_from_peer(originating_peer, false);
                } else {
                    self.trigger_fetch_sync_items_loop();
                }
            }
            return;
        }

        // Not requested at all: a misbehaving peer.
        self.disconnect_from_peer(
            originating_peer,
            "You sent me a block that I didn't ask for",
            true,
            Some(
                NodeError::Protocol(format!(
                    "You sent me a block that I didn't ask for, block_id: {}",
                    block_message_to_process.block_id
                ))
                .to_exception(),
            ),
        );
    }

    /// `send_sync_block_to_node_delegate(block)`.
    pub fn send_sync_block_to_node_delegate(&mut self, block_message_to_send: &BlockMessage) {
        let mut client_accepted_block = false;
        let mut discontinue_fetching_blocks_from_peer = false;
        let mut handle_message_exception: Option<crate::error::DelegateError> = None;

        let mut contained_transaction_msg_ids = Vec::new();
        let handle_result = match &mut self.delegate {
            Some(delegate) => delegate.handle_block(
                block_message_to_send,
                true,
                &mut contained_transaction_msg_ids,
            ),
            None => Err(crate::error::DelegateError::new(
                DelegateErrorKind::Other,
                "no delegate",
            )),
        };
        match handle_result {
            Ok(_) => {
                self.most_recent_blocks_accepted
                    .push_back(block_message_to_send.block_id);
                client_accepted_block = true;
            }
            Err(error) if error.kind == DelegateErrorKind::BlockOlderThanUndoHistory => {
                handle_message_exception = Some(error);
                discontinue_fetching_blocks_from_peer = true;
            }
            Err(error) if error.kind == DelegateErrorKind::Canceled => {
                // Rethrown in the C++; stop quietly here.
                return;
            }
            Err(error) => {
                handle_message_exception = Some(error);
            }
        }

        let mut peers_with_newly_empty_item_lists: Vec<PeerConnectionPtr> = Vec::new();
        let mut peers_we_need_to_sync_to: Vec<PeerConnectionPtr> = Vec::new();
        // peer -> (reason, exception)
        let mut peers_to_disconnect: BTreeMap<
            usize,
            (
                PeerConnectionPtr,
                String,
                Option<fc_base::exception::Exception>,
            ),
        > = BTreeMap::new();

        let block_id = block_message_to_send.block_id;
        let block_number = block_message_to_send.block.header.block_num();

        if client_accepted_block {
            self.total_num_of_unfetched_items = self.total_num_of_unfetched_items.saturating_sub(1);
            let is_fork_block = self.is_hard_fork_block(block_number);
            for peer in self.active_connections.snapshot() {
                let mut disconnecting_this_peer = false;
                if is_fork_block {
                    let last_fork = peer.borrow().last_known_fork_block_number;
                    if last_fork != 0 {
                        let next_fork = self.get_next_known_hard_fork_block_number(last_fork);
                        if next_fork != 0 && next_fork <= block_number {
                            peers_to_disconnect.insert(
                                (&*peer.borrow() as *const _) as usize,
                                (
                                    peer.clone(),
                                    format!(
                                        "You need to upgrade your client due to hard fork at block {block_number}"
                                    ),
                                    Some(fc_base::exception::Exception::with_message(
                                        fc_base::exception::ExceptionKind::Exception,
                                        format!(
                                            "You need to upgrade your client due to hard fork at block {block_number}"
                                        ),
                                    )),
                                ),
                            );
                            disconnecting_this_peer = true;
                        }
                    }
                }
                if !disconnecting_this_peer {
                    let (ids_empty, processing_empty) = {
                        let peer_ref = peer.borrow();
                        (
                            peer_ref.ids_of_items_to_get.is_empty(),
                            peer_ref.ids_of_items_being_processed.is_empty(),
                        )
                    };
                    if ids_empty && processing_empty {
                        let (peer_needs, we_need) = {
                            let peer_ref = peer.borrow();
                            (
                                peer_ref.peer_needs_sync_items_from_us,
                                peer_ref.we_need_sync_items_from_peer,
                            )
                        };
                        if !peer_needs && !we_need {
                            peers_we_need_to_sync_to.push(peer);
                        }
                    } else {
                        let mut peer_ref = peer.borrow_mut();
                        if peer_ref.ids_of_items_being_processed.remove(&block_id) {
                            peer_ref.last_block_delegate_has_seen = block_id;
                            peer_ref.last_block_time_delegate_has_seen =
                                block_message_to_send.block.header.header.timestamp.into();
                            if peer_ref.ids_of_items_to_get.is_empty()
                                && peer_ref.number_of_unfetched_item_ids == 0
                                && peer_ref.ids_of_items_being_processed.is_empty()
                            {
                                drop(peer_ref);
                                peers_with_newly_empty_item_lists.push(peer);
                            }
                        }
                    }
                }
            }
        } else {
            for peer in self.active_connections.snapshot() {
                let offered = peer
                    .borrow()
                    .ids_of_items_being_processed
                    .contains(&block_id);
                if offered {
                    if discontinue_fetching_blocks_from_peer {
                        peer.borrow_mut().inhibit_fetching_sync_blocks = true;
                    } else {
                        let exception = handle_message_exception
                            .as_ref()
                            .map(|error| error.to_exception());
                        let peer_key = { let borrowed = peer.borrow(); (&*borrowed as *const _) as usize };
                        peers_to_disconnect.insert(
                            peer_key,
                            (
                                peer,
                                "You offered us a block that we reject as invalid".to_string(),
                                exception,
                            ),
                        );
                    }
                }
            }
        }

        for (_, (peer, reason, exception)) in peers_to_disconnect {
            self.disconnect_from_peer(&peer, &reason, true, exception);
        }
        for peer in peers_with_newly_empty_item_lists {
            self.fetch_next_batch_of_item_ids_from_peer(&peer, false);
        }
        for peer in peers_we_need_to_sync_to {
            self.start_synchronizing_with_peer(&peer);
        }

        // The C++ schedules another backlog pass here; the flag is drained by
        // `process_backlog_of_sync_blocks` or the driver.
        self.backlog_processing_requested = true;
    }

    /// `trigger_process_backlog_of_sync_blocks()`.
    pub fn trigger_process_backlog_of_sync_blocks(&mut self) {
        self.backlog_processing_requested = true;
    }

    /// `process_backlog_of_sync_blocks()`.
    pub fn process_backlog_of_sync_blocks(&mut self) {
        self.backlog_processing_requested = false;

        if self.suspend_fetching_sync_blocks
            && self.received_sync_items.len() < self.max_sync_blocks_to_prefetch
        {
            self.suspend_fetching_sync_blocks = false;
        }

        let mut blocks_processed = 0usize;
        loop {
            // New blocks go to the front of the list to be processed first.
            while let Some(block) = self.new_received_sync_items.pop_front() {
                self.received_sync_items.push_front(block);
            }

            let mut block_processed_this_iteration = false;
            let mut index = 0usize;
            while index < self.received_sync_items.len() {
                let block_id = self.received_sync_items[index].block_id;

                let mut potential_first_block = false;
                for peer in self.active_connections.snapshot() {
                    let mut peer_ref = peer.borrow_mut();
                    if peer_ref
                        .ids_of_items_to_get
                        .front()
                        .map(|front| *front == block_id)
                        .unwrap_or(false)
                    {
                        potential_first_block = true;
                        peer_ref.ids_of_items_to_get.pop_front();
                        peer_ref.ids_of_items_being_processed.insert(block_id);
                    }
                }

                if potential_first_block {
                    if !self
                        .most_recent_blocks_accepted
                        .iter()
                        .any(|accepted| *accepted == block_id)
                    {
                        let block_message_to_process =
                            self.received_sync_items.remove(index).unwrap();
                        self.send_sync_block_to_node_delegate(&block_message_to_process);
                        blocks_processed += 1;
                        block_processed_this_iteration = true;
                    } else {
                        let mut peers_needing_next_batch = Vec::new();
                        for peer in self.active_connections.snapshot() {
                            let mut peer_ref = peer.borrow_mut();
                            if peer_ref.ids_of_items_being_processed.remove(&block_id) {
                                if peer_ref.ids_of_items_to_get.is_empty()
                                    && peer_ref.number_of_unfetched_item_ids == 0
                                    && peer_ref.ids_of_items_being_processed.is_empty()
                                {
                                    drop(peer_ref);
                                    peers_needing_next_batch.push(peer);
                                }
                            }
                        }
                        for peer in peers_needing_next_batch {
                            self.fetch_next_batch_of_item_ids_from_peer(&peer, false);
                        }
                    }
                    break; // restart from the beginning
                }
                index += 1;
            }

            if blocks_processed >= self.max_blocks_to_handle_at_once {
                if self.received_sync_items.len() >= self.max_sync_blocks_to_prefetch {
                    self.suspend_fetching_sync_blocks = true;
                }
                break;
            }
            if !block_processed_this_iteration {
                break;
            }
        }

        if !self.suspend_fetching_sync_blocks {
            self.trigger_fetch_sync_items_loop();
        }
    }

    /// `start_synchronizing_with_peer(peer)`.
    pub fn start_synchronizing_with_peer(&mut self, peer: &PeerConnectionPtr) {
        {
            let mut peer_ref = peer.borrow_mut();
            peer_ref.ids_of_items_to_get.clear();
            peer_ref.number_of_unfetched_item_ids = 0;
            peer_ref.we_need_sync_items_from_peer = true;
            peer_ref.last_block_delegate_has_seen = ItemHash::default();
            peer_ref.inhibit_fetching_sync_blocks = false;
        }
        let genesis_time = match &mut self.delegate {
            Some(delegate) => delegate.get_block_time(&ItemHash::default()),
            None => TimePointSec::default(),
        };
        peer.borrow_mut().last_block_time_delegate_has_seen = genesis_time;
        self.fetch_next_batch_of_item_ids_from_peer(peer, false);
    }

    /// `start_synchronizing()`: every active peer.
    pub fn start_synchronizing(&mut self) {
        for peer in self.active_connections.snapshot() {
            self.start_synchronizing_with_peer(&peer);
        }
    }

    /// `new_peer_just_added(peer)`.
    pub fn new_peer_just_added(&mut self, peer: &PeerConnectionPtr) {
        let keepalive = net_core::core_messages::CurrentTimeRequestMessage::new(TimePoint::now());
        if let Ok(message) = Message::from_payload(&keepalive) {
            send_message_to_peer(
                peer,
                message,
                Some(crate::node::CURRENT_TIME_REQUEST_SENT_TIME_OFFSET),
            );
        }
        self.start_synchronizing_with_peer(peer);
        let active_count = self.active_connections.len() as u32;
        if active_count != self.last_reported_number_of_conns {
            self.last_reported_number_of_conns = active_count;
            if let Some(delegate) = &mut self.delegate {
                delegate.connection_count_changed(active_count);
            }
        }
        if peer.borrow().direction == net_core::core_messages::PeerConnectionDirection::Inbound {
            let endpoints: Vec<Endpoint> = peer
                .borrow()
                .potential_inbound_endpoints
                .keys()
                .copied()
                .collect();
            for endpoint in endpoints {
                self.add_once_node_list
                    .push(PotentialPeerRecord::new(endpoint));
            }
        }
    }

    /// `sync_from(current_head_block, hard_fork_block_numbers)`.
    pub fn sync_from(&mut self, current_head_block: &ItemId, hard_fork_block_numbers: &[u32]) {
        self.most_recent_blocks_accepted.clear();
        self.sync_item_type = current_head_block.item_type;
        self.most_recent_blocks_accepted
            .push_back(current_head_block.item_hash);
        self.hard_fork_block_numbers = hard_fork_block_numbers.to_vec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::test_support::{block_at, dispatch, loopback_pair, node_and_mock};
    use net_core::core_messages::{BlockchainItemIdsInventoryMessage, CoreMessageType, ItemHash};
    use net_peer::peer_connection::TheirConnectionState;

    fn hash(byte: u8) -> ItemHash {
        ItemHash::from_bytes([byte; 20])
    }

    #[test]
    fn peer_up_to_date_ends_sync() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        peer.borrow_mut().item_ids_requested_from_peer = Some((Vec::new(), TimePoint::now()));

        let inventory = BlockchainItemIdsInventoryMessage::new(
            0,
            CoreMessageType::BlockMessage.value(),
            Vec::new(),
        );
        dispatch(&node, &peer, &inventory);

        assert!(!peer.borrow().we_need_sync_items_from_peer);
        assert_eq!(
            mock.borrow().sync_status,
            vec![(CoreMessageType::BlockMessage.value(), 0)]
        );
    }

    #[test]
    fn inventory_item_ids_are_queued_for_fetching() {
        let (node, mock) = node_and_mock();
        mock.borrow_mut().block_numbers.insert(hash(1), 1);
        mock.borrow_mut().block_numbers.insert(hash(2), 2);
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        peer.borrow_mut().item_ids_requested_from_peer = Some((vec![hash(1)], TimePoint::now()));

        let inventory = BlockchainItemIdsInventoryMessage::new(
            0,
            CoreMessageType::BlockMessage.value(),
            vec![hash(1), hash(2)],
        );
        dispatch(&node, &peer, &inventory);

        assert_eq!(
            peer.borrow()
                .ids_of_items_to_get
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![hash(1), hash(2)]
        );
        assert!(node.borrow().sync_items_to_fetch_updated);
        assert_eq!(peer.borrow().number_of_unfetched_item_ids, 0);
    }

    #[test]
    fn non_sequential_block_ids_disconnect_the_peer() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        peer.borrow_mut().item_ids_requested_from_peer = Some((Vec::new(), TimePoint::now()));
        mock.borrow_mut().block_numbers.insert(hash(1), 5);
        mock.borrow_mut().block_numbers.insert(hash(2), 7);

        let inventory = BlockchainItemIdsInventoryMessage::new(
            0,
            CoreMessageType::BlockMessage.value(),
            vec![hash(1), hash(2)],
        );
        dispatch(&node, &peer, &inventory);

        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn first_block_must_start_the_chain_when_synopsis_was_empty() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        peer.borrow_mut().item_ids_requested_from_peer = Some((Vec::new(), TimePoint::now()));
        mock.borrow_mut().block_numbers.insert(hash(1), 2);

        let inventory = BlockchainItemIdsInventoryMessage::new(
            0,
            CoreMessageType::BlockMessage.value(),
            vec![hash(1)],
        );
        dispatch(&node, &peer, &inventory);

        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn synopsis_fills_missing_ids_with_exponential_spacing() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        let reference = hash(10);
        let ids: Vec<ItemHash> = (1..=4).map(hash).collect();
        {
            let mut state = mock.borrow_mut();
            state.synopsis = vec![reference];
            state.block_numbers.insert(reference, 1);
            for (index, id) in ids.iter().enumerate() {
                state.block_numbers.insert(*id, 2 + index as u32);
            }
        }
        peer.borrow_mut().ids_of_items_to_get = ids.iter().copied().collect();
        let synopsis = node
            .borrow_mut()
            .create_blockchain_synopsis_for_peer(&peer)
            .unwrap();
        // Low block 1 skips to block 4, then 5: [reference, ids[2], ids[3]].
        assert_eq!(synopsis, vec![reference, ids[2], ids[3]]);
    }

    #[test]
    fn start_synchronizing_sets_peer_state_and_requests_ids() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        node.borrow_mut().start_synchronizing_with_peer(&peer);

        let peer = peer.borrow();
        assert!(peer.we_need_sync_items_from_peer);
        assert!(peer.ids_of_items_to_get.is_empty());
        assert_eq!(peer.number_of_unfetched_item_ids, 0);
        assert!(!peer.inhibit_fetching_sync_blocks);
        assert!(peer.item_ids_requested_from_peer.is_some());
    }

    #[test]
    fn backlog_processes_received_blocks_in_chain_order() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        let first = BlockMessage::new(block_at(1)).unwrap();
        let second = BlockMessage::new(block_at(2)).unwrap();
        peer.borrow_mut()
            .ids_of_items_to_get
            .push_back(first.block_id);
        peer.borrow_mut()
            .ids_of_items_to_get
            .push_back(second.block_id);

        let message_hash = MessageHashType::default();
        node.borrow_mut()
            .process_block_during_syncing(&peer, &second, &message_hash);
        node.borrow_mut()
            .process_block_during_syncing(&peer, &first, &message_hash);
        node.borrow_mut().process_backlog_of_sync_blocks();

        let handled: Vec<ItemHash> = mock
            .borrow()
            .blocks
            .iter()
            .map(|(block, _)| block.block_id)
            .collect();
        assert_eq!(handled, vec![first.block_id, second.block_id]);
        assert!(peer.borrow().ids_of_items_being_processed.is_empty());
    }

    #[test]
    fn hard_fork_checkpoint_disconnects_old_peer() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        node.borrow_mut().hard_fork_block_numbers = vec![10];
        peer.borrow_mut().last_known_fork_block_number = 9;

        let block = BlockMessage::new(block_at(10)).unwrap();
        assert_eq!(block.block.header.block_num(), 10);
        let message_hash = MessageHashType::default();
        node.borrow_mut()
            .process_block_when_in_sync(&peer, &block, &message_hash);

        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn block_older_than_undo_history_inhibits_the_peer() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        mock.borrow_mut().handle_block_error = Some(crate::error::DelegateError::new(
            DelegateErrorKind::BlockOlderThanUndoHistory,
            "too old",
        ));

        let block = BlockMessage::new(block_at(3)).unwrap();
        peer.borrow_mut()
            .ids_of_items_being_processed
            .insert(block.block_id);
        node.borrow_mut().send_sync_block_to_node_delegate(&block);

        assert!(peer.borrow().inhibit_fetching_sync_blocks);
    }

    #[test]
    fn unlinkable_block_restarts_sync_with_the_peer() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());
        mock.borrow_mut().handle_block_error = Some(crate::error::DelegateError::new(
            DelegateErrorKind::UnlinkableBlock,
            "does not link",
        ));

        let block = BlockMessage::new(block_at(4)).unwrap();
        node.borrow_mut()
            .process_block_when_in_sync(&peer, &block, &MessageHashType::default());

        assert!(peer.borrow().we_need_sync_items_from_peer);
        assert!(peer.borrow().item_ids_requested_from_peer.is_some());
    }

    #[test]
    fn already_accepted_block_is_not_reprocessed() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        let block = BlockMessage::new(block_at(5)).unwrap();
        node.borrow_mut()
            .most_recent_blocks_accepted
            .push_back(block.block_id);
        node.borrow_mut()
            .process_block_when_in_sync(&peer, &block, &MessageHashType::default());

        assert!(mock.borrow().blocks.is_empty());
    }

    #[test]
    fn unrequested_block_message_disconnects() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        let block = BlockMessage::new(block_at(6)).unwrap();
        let message = Message::from_payload(&block).unwrap();
        let message_hash = message.id();
        node.borrow_mut()
            .process_block_message(&peer, &message, &message_hash);

        assert!(node.borrow().closing_connections.contains(&peer));
    }

    #[test]
    fn requested_sync_block_is_queued() {
        let (node, _mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        node.borrow_mut().active_connections.insert(peer.clone());

        let block = BlockMessage::new(block_at(7)).unwrap();
        peer.borrow_mut()
            .sync_items_requested_from_peer
            .insert(block.block_id);
        node.borrow_mut()
            .active_sync_requests
            .insert(block.block_id, TimePoint::now());
        let message = Message::from_payload(&block).unwrap();
        let message_hash = message.id();
        node.borrow_mut()
            .process_block_message(&peer, &message, &message_hash);

        assert_eq!(node.borrow().new_received_sync_items.len(), 1);
        assert!(
            !node
                .borrow()
                .active_sync_requests
                .contains_key(&block.block_id)
        );
        assert!(node.borrow().backlog_processing_requested);
    }

    #[test]
    fn requested_normal_block_goes_to_the_delegate() {
        let (node, mock) = node_and_mock();
        let (peer, _server) = loopback_pair(&node);
        peer.borrow_mut().their_state = TheirConnectionState::ConnectionAccepted;
        peer.borrow_mut().direction = net_core::core_messages::PeerConnectionDirection::Outbound;
        node.borrow_mut().active_connections.insert(peer.clone());

        let block = BlockMessage::new(block_at(8)).unwrap();
        let message = Message::from_payload(&block).unwrap();
        let message_hash = message.id();
        peer.borrow_mut().items_requested_from_peer.insert(
            ItemId::new(CoreMessageType::BlockMessage.value(), message_hash),
            TimePoint::now(),
        );
        node.borrow_mut()
            .process_block_message(&peer, &message, &message_hash);

        assert_eq!(mock.borrow().blocks.len(), 1);
        assert!(
            !mock.borrow().blocks[0].1,
            "normal operation, not sync mode"
        );
        assert!(
            node.borrow()
                .most_recent_blocks_accepted
                .iter()
                .any(|id| *id == block.block_id)
        );
    }
}
