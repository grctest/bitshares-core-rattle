//! Block and transaction application, port of `libraries/chain/db_block.cpp`.
//!
//! This module has the block push/pop machinery, transaction processing, the
//! operation dispatch and the header validation. The maintenance and update
//! steps that `_apply_block` calls are declared at the end as later-wave
//! hooks: their real bodies live in `db_update.cpp`, `db_maint.cpp`,
//! `db_witness_schedule.cpp` and `db_notify.cpp`.
//!
//! Deliberate differences:
//!
//! - `fc::future` is gone: [`Database::precompute_parallel_block`] does the
//!   same work synchronously and returns `()`. The C++ runs it on the io
//!   thread pool.
//! - `validate_block_header` returns the witness id, not a reference to the
//!   witness object, because the caller mutates the database afterwards.
//! - The C++ `catch`/rethrow blocks become `Result` propagation, with the same
//!   cleanup (undo session, fork database removal) on every path.
//! - Block signing and signee recovery go through the protocol's
//!   `SignedBlockHeader::sign`/`signee` methods, which use
//!   `platform_crypto`'s secp256k1 implementation.

use protocol::core::base::{GenericOperationResult, OperationResult, SignatureType};
use protocol::core::block::SignedBlock;
use protocol::core::operations::{operation_validate, Operation};
use protocol::core::transaction::{
    PrecomputableTransaction, ProcessedTransaction, PrivateKey, SignedTransaction,
};
use protocol::types::hash_types::{BlockIdType, TransactionIdType};
use protocol::types::ids::{AccountId, WitnessId};
use protocol::types::object_id::ObjectIdType;

use crate::account::AccountObject;
use crate::database::{now_sec_since_epoch, ChainError, Database};
use crate::db_init::TransactionEvaluationState;
use crate::db_with::{with_skip_flags, without_pending_transactions};
use crate::defi::SametFundIndex;
use crate::fork_database::ItemPtr;
use crate::governance::WitnessObject;
use crate::hardfork::{
    hardfork_483_time, hardfork_core_584_time, hardfork_core_1573_time,
    must_ignore_custom_op_reqd_auths,
};
use crate::helpers::TimePointSec;
use crate::history::{
    BlockSummaryObject, OperationHistoryObject, TransactionHistoryIndex, TransactionHistoryObject,
};
use crate::proposal::ProposalObject;

/// The block id of a signed block (the C++ inherited `id()`).
fn block_id(block: &SignedBlock) -> Result<BlockIdType, ChainError> {
    block.header.id().map_err(ChainError::Exception)
}

/// `public_key(compact_signature, digest, check_canonical)` for a block's
/// witness signature: the key that signed the block header, if the signature
/// bytes form a valid recoverable signature.
fn block_signee(
    block: &SignedBlock,
) -> Result<Option<protocol::auth::compat::PublicKey>, ChainError> {
    match block.header.signee() {
        Ok(key) => Ok(Some(key)),
        Err(_) => Ok(None),
    }
}

/// `validate_signee(expected_signee)` for a block, using the protocol header.
fn block_signature_matches(
    block: &SignedBlock,
    expected: &protocol::auth::compat::PublicKey,
) -> Result<bool, ChainError> {
    Ok(match block_signee(block)? {
        Some(signee) => signee == *expected,
        None => false,
    })
}

impl Database {
    /// `is_known_block(id)`: in the fork database or stored on disk.
    pub fn is_known_block(&self, id: &BlockIdType) -> bool {
        self.fork_db.is_known_block(id) || self.block_db.contains(id)
    }

    /// `is_known_transaction(id)`.
    ///
    /// Only returns true if the transaction has not expired or been
    /// invalidated. Very old transactions should be queried by block.
    pub fn is_known_transaction(&self, id: &TransactionIdType) -> bool {
        let index = self
            .get_index_type::<TransactionHistoryIndex>()
            .expect("the transaction index is registered");
        index.indices().by_trx_id.find(id).is_some()
    }

    /// `get_block_id_for_num(block_num)`.
    pub fn get_block_id_for_num(&self, block_num: u32) -> Result<BlockIdType, ChainError> {
        self.block_db.fetch_block_id(block_num)
    }

    /// `fetch_block_by_id(id)`.
    pub fn fetch_block_by_id(&self, id: &BlockIdType) -> Option<SignedBlock> {
        match self.fork_db.fetch_block(id) {
            Some(item) => Some(item.borrow().data.clone()),
            None => self.block_db.fetch_optional(id),
        }
    }

    /// `fetch_block_by_number(num)`.
    pub fn fetch_block_by_number(&self, num: u32) -> Option<SignedBlock> {
        let results = self.fork_db.fetch_block_by_number(num);
        if results.len() == 1 {
            Some(results[0].borrow().data.clone())
        } else {
            self.block_db.fetch_by_number(num)
        }
    }

    /// `get_recent_transaction(trx_id)`.
    pub fn get_recent_transaction(
        &self,
        trx_id: &TransactionIdType,
    ) -> Result<&SignedTransaction, ChainError> {
        let index = self.get_index_type::<TransactionHistoryIndex>()?;
        let found = index.indices().by_trx_id.find(trx_id).copied();
        match found {
            Some(id) => index
                .indices()
                .get(id)
                .map(|history| &history.trx)
                .ok_or_else(|| ChainError::Chain(format!("transaction {trx_id} is indexed but missing"))),
            None => Err(ChainError::assert(format!(
                "transaction {trx_id} is not in the database"
            ))),
        }
    }

    /// `get_block_ids_on_fork(head_of_fork)`.
    pub fn get_block_ids_on_fork(
        &self,
        head_of_fork: BlockIdType,
    ) -> Result<Vec<BlockIdType>, ChainError> {
        let (first, second) = self
            .fork_db
            .fetch_branch_from(self.head_block_id(), head_of_fork)?;
        let first_previous = first
            .last()
            .expect("a branch is never empty")
            .borrow()
            .previous_id();
        let second_previous = second
            .last()
            .expect("a branch is never empty")
            .borrow()
            .previous_id();
        if first_previous != second_previous {
            return Err(ChainError::Chain(format!(
                "fork branches do not share a previous block: {first_previous} != {second_previous}"
            )));
        }
        let mut result = Vec::new();
        for fork_block in &second {
            result.push(fork_block.borrow().id);
        }
        result.push(first_previous);
        Ok(result)
    }

    /// `push_block(new_block, skip)`: apply a block, "may fail" in which case
    /// every partial change is unwound.
    ///
    /// Returns true if we switched forks.
    pub fn push_block(&mut self, new_block: &SignedBlock, skip: u32) -> Result<bool, ChainError> {
        let pending = std::mem::take(&mut self.pending_tx);
        with_skip_flags(self, skip, |db| {
            without_pending_transactions(db, pending, |db| db._push_block(new_block))
        })
    }

    /// `_push_block(new_block)`.
    fn _push_block(&mut self, new_block: &SignedBlock) -> Result<bool, ChainError> {
        let skip = self.get_node_properties().skip_flags;

        let now = now_sec_since_epoch();
        let timestamp = i64::from(new_block.header.header.timestamp.sec_since_epoch());
        if self.fork_db.head().is_some() && timestamp > now - 86_400 {
            // Verify that the block signer is in the current set of active
            // witnesses.
            let previous = new_block.header.header.previous;
            let prev_block = self.fork_db.fetch_block(&previous).ok_or_else(|| {
                ChainError::UnlinkableBlock("block does not link to known chain".to_string())
            })?;
            let has_scheduled = prev_block.borrow().scheduled_witnesses.is_some();
            let skip_bits =
                skip & (Database::SKIP_WITNESS_SCHEDULE_CHECK | Database::SKIP_WITNESS_SIGNATURE);
            if has_scheduled && skip_bits == 0 {
                self.verify_signing_witness(new_block, &prev_block)?;
            }
        }

        let new_head = self.fork_db.push_block(new_block)?;
        // If the head block from the longest chain does not build off the
        // current head, we need to switch forks.
        if new_head.borrow().data.header.header.previous != self.head_block_id() {
            // If the newly pushed block is the same height as head, we get
            // head back in new_head. Only switch forks if new_head is
            // actually higher than head.
            if new_head.borrow().data.header.block_num() > self.head_block_num() {
                let new_head_id = new_head.borrow().id;
                let (first, second) =
                    self.fork_db.fetch_branch_from(new_head_id, self.head_block_id())?;

                // Pop blocks until we hit the forked block.
                while self.head_block_id()
                    != second
                        .last()
                        .expect("a branch is never empty")
                        .borrow()
                        .data
                        .header
                        .header
                        .previous
                {
                    self.pop_block()?;
                }

                // Push all blocks on the new fork.
                let mut index = first.len();
                while index > 0 {
                    index -= 1;
                    let item = first[index].clone();
                    let block = item.borrow().data.clone();
                    let id = item.borrow().id;
                    let session = self.start_undo_session(false);
                    let result = (|| -> Result<(), ChainError> {
                        self.apply_block(&block, skip)?;
                        self.update_witnesses(&item)?;
                        self.block_db.store(&id, &block)?;
                        Ok(())
                    })();
                    match result {
                        Ok(()) => self.commit_session(session)?,
                        Err(error) => {
                            self.undo_session(session)?;
                            // Remove the rest of the branch from the fork
                            // database, those blocks are invalid.
                            let mut remove = index;
                            loop {
                                let bad_id = first[remove].borrow().id;
                                self.fork_db.remove(bad_id)?;
                                if remove == 0 {
                                    break;
                                }
                                remove -= 1;
                            }
                            self.fork_db.set_head(second[0].clone());

                            // Pop all blocks from the bad fork.
                            while self.head_block_id()
                                != second
                                    .last()
                                    .expect("a branch is never empty")
                                    .borrow()
                                    .data
                                    .header
                                    .header
                                    .previous
                            {
                                self.pop_block()?;
                            }

                            // Restore all blocks from the good fork.
                            let mut index = second.len();
                            while index > 0 {
                                index -= 1;
                                let item = second[index].clone();
                                let block = item.borrow().data.clone();
                                let id = item.borrow().id;
                                let session = self.start_undo_session(false);
                                self.apply_block(&block, skip)?;
                                self.block_db.store(&id, &block)?;
                                self.commit_session(session)?;
                            }
                            return Err(error);
                        }
                    }
                }
                return Ok(true);
            } else {
                return Ok(false);
            }
        }

        let session = self.start_undo_session(false);
        let result = (|| -> Result<(), ChainError> {
            self.apply_block(new_block, skip)?;
            if timestamp > now - 86_400 {
                self.update_witnesses(&new_head)?;
            }
            let id = block_id(new_block)?;
            self.block_db.store(&id, new_block)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.commit_session(session)?;
            }
            Err(error) => {
                self.undo_session(session)?;
                let id = block_id(new_block)?;
                self.fork_db.remove(id)?;
                return Err(error);
            }
        }
        Ok(false)
    }

    /// `verify_signing_witness(new_block, fork_entry)`.
    fn verify_signing_witness(
        &self,
        new_block: &SignedBlock,
        fork_entry: &ItemPtr,
    ) -> Result<(), ChainError> {
        let (next_block_time, next_block_aslot, scheduled) = {
            let entry = fork_entry.borrow();
            (
                entry.next_block_time,
                entry.next_block_aslot,
                entry.scheduled_witnesses.clone(),
            )
        };
        let scheduled = scheduled.ok_or_else(|| {
            ChainError::Chain("scheduled witnesses are not set".to_string())
        })?;
        if scheduled.is_empty() {
            return Err(ChainError::Chain(
                "scheduled witnesses are empty".to_string(),
            ));
        }
        let timestamp = new_block.header.header.timestamp;
        if timestamp < next_block_time {
            return Err(ChainError::Chain(format!(
                "block timestamp {timestamp:?} is before next block time {next_block_time:?}"
            )));
        }
        let slot_num = (timestamp.sec_since_epoch() - next_block_time.sec_since_epoch())
            / u32::from(self.block_interval());
        let index = (next_block_aslot + u64::from(slot_num)) % scheduled.len() as u64;
        let (scheduled_witness, scheduled_key) = &scheduled[index as usize];
        if new_block.header.header.witness != *scheduled_witness {
            return Err(ChainError::Chain(format!(
                "Witness produced block at wrong time: block witness {} scheduled {} slot_num {}",
                new_block.header.header.witness, scheduled_witness, slot_num
            )));
        }
        let validated = block_signature_matches(new_block, scheduled_key)?;
        if !validated {
            return Err(ChainError::Chain(
                "block signature does not match the scheduled witness".to_string(),
            ));
        }
        Ok(())
    }

    /// `update_witnesses(fork_entry)`: cache the witnesses scheduled after a
    /// block has been applied.
    fn update_witnesses(&self, fork_entry: &ItemPtr) -> Result<(), ChainError> {
        if fork_entry.borrow().scheduled_witnesses.is_some() {
            return Ok(());
        }
        let (next_block_aslot, next_block_time) = {
            let dpo = self.get_dynamic_global_properties();
            (dpo.current_aslot + 1, self.get_slot_time(1)?)
        };

        let wso = self.get_witness_schedule_object();
        let mut scheduled = Vec::with_capacity(wso.current_shuffled_witnesses.len());
        for witness_id in &wso.current_shuffled_witnesses {
            let witness = self.get::<WitnessObject>(witness_id.to_object_id())?;
            scheduled.push((*witness_id, witness.signing_key.clone()));
        }

        let mut entry = fork_entry.borrow_mut();
        entry.next_block_aslot = next_block_aslot;
        entry.next_block_time = next_block_time;
        entry.scheduled_witnesses = Some(scheduled);
        Ok(())
    }

    /// `push_transaction(trx, skip)`.
    ///
    /// When pushing a locally generated transaction, set the
    /// `SKIP_BLOCK_SIZE_CHECK` bit in `skip` so it is accepted even if the
    /// pending block would grow past its maximum size.
    pub fn push_transaction(
        &mut self,
        trx: &PrecomputableTransaction,
        skip: u32,
    ) -> Result<ProcessedTransaction, ChainError> {
        // See bitshares-core issue #1573.
        let packed_size = fc_io::raw::pack_size(trx)?;
        if packed_size >= 1024 * 1024 {
            return Err(ChainError::assert(
                "Transaction exceeds maximum transaction size.",
            ));
        }
        let mut result = ProcessedTransaction::default();
        with_skip_flags(self, skip, |db| -> Result<(), ChainError> {
            result = db._push_transaction(trx)?;
            Ok(())
        })?;
        Ok(result)
    }

    /// `_push_transaction(trx)`: apply into the pending block state.
    pub fn _push_transaction(
        &mut self,
        trx: &PrecomputableTransaction,
    ) -> Result<ProcessedTransaction, ChainError> {
        // If this is the first transaction pushed after applying a block,
        // start a new undo session. This allows us to quickly rewind to the
        // clean state of the head block, in case a new block arrives.
        if self.pending_tx_session.is_none() {
            self.pending_tx_session = Some(self.start_undo_session(false));
        }

        // A temporary undo session as a child of the pending session. It is
        // discarded if _apply_transaction fails, and merged otherwise.
        let temp_session = self.start_undo_session(false);
        let processed = match self._apply_transaction(&trx.signed) {
            Ok(processed) => processed,
            Err(error) => {
                let _ = self.undo_session(temp_session);
                return Err(error);
            }
        };
        self.pending_tx.push(processed.clone());
        self.merge_session(temp_session)?;
        self.notify_on_pending_transaction(&trx.signed);
        Ok(processed)
    }

    /// `validate_transaction(trx)`: apply it without keeping the state.
    pub fn validate_transaction(
        &mut self,
        trx: &SignedTransaction,
    ) -> Result<ProcessedTransaction, ChainError> {
        let session = self.start_undo_session(false);
        let result = self._apply_transaction(trx);
        // The C++ session destructor undoes the state in every outcome.
        let undone = self.undo_session(session);
        match result {
            Ok(processed) => {
                undone?;
                Ok(processed)
            }
            Err(error) => {
                let _ = undone;
                Err(error)
            }
        }
    }

    /// `push_proposal(proposal)`: apply a proposal's operations.
    ///
    /// The object model stores a proposal's transaction without signatures,
    /// so one is rebuilt here (the C++ keeps a `signed_transaction`).
    pub fn push_proposal(
        &mut self,
        proposal: &ProposalObject,
    ) -> Result<ProcessedTransaction, ChainError> {
        let mut eval_state = TransactionEvaluationState::new();
        eval_state.is_proposed_trx = true;
        let proposed_signed =
            SignedTransaction::new(proposal.proposed_transaction.clone(), Vec::new());
        let mut ptrx = ProcessedTransaction::new(proposed_signed);
        eval_state.trx = Some(&ptrx.precomputable.signed);
        eval_state
            .operation_results
            .reserve(proposal.proposed_transaction.operations.len());
        let old_applied_ops_size = self.applied_ops.len();
        let old_vop = self.current_virtual_op;

        // undo_session_nesting_guard
        let max_nesting = self.get_global_properties().active_witnesses.len() as u32 * 2;
        if self.undo_session_nesting_depth >= max_nesting {
            return Err(ChainError::Chain(
                "Max undo session nesting depth exceeded!".to_string(),
            ));
        }
        self.undo_session_nesting_depth += 1;
        if self.undo_db.size() >= self.undo_db.max_size() {
            let size = self.undo_db.size();
            self.undo_db.set_max_size(size + 1);
        }
        let session = self.start_undo_session(true);
        let result = (|| -> Result<(), ChainError> {
            for op in &proposal.proposed_transaction.operations {
                // This is a virtual operation.
                let result = self.apply_operation(&mut eval_state, op, true)?;
                eval_state.operation_results.push(result);
            }
            // Make sure there is no unpaid samet fund debt.
            let samet_fund = self.get_index_type::<SametFundIndex>()?;
            if let Some((_, id)) = samet_fund.indices().by_unpaid.iter().next() {
                if let Some(fund) = samet_fund.indices().get(*id) {
                    if fund.unpaid_amount != 0 {
                        return Err(ChainError::assert("Unpaid SameT Fund debt detected"));
                    }
                }
            }
            let proposal_id = proposal.base.id;
            self.remove(proposal_id)?;
            Ok(())
        })();
        self.undo_session_nesting_depth -= 1;
        match result {
            Ok(()) => {
                self.merge_session(session)?;
            }
            Err(error) => {
                self.undo_session(session)?;
                if self.head_block_time() <= hardfork_483_time() {
                    for slot in &mut self.applied_ops[old_applied_ops_size..] {
                        *slot = None;
                    }
                } else {
                    self.current_virtual_op = old_vop;
                    self.applied_ops.truncate(old_applied_ops_size);
                }
                return Err(error);
            }
        }

        eval_state.trx = None;
        ptrx.operation_results = std::mem::take(&mut eval_state.operation_results);
        Ok(ptrx)
    }

    /// `generate_block(when, witness_id, key, skip)`.
    pub fn generate_block(
        &mut self,
        when: TimePointSec,
        witness_id: WitnessId,
        block_signing_private_key: &PrivateKey,
        skip: u32,
    ) -> Result<SignedBlock, ChainError> {
        with_skip_flags(self, skip, |db| {
            db._generate_block(when, witness_id, block_signing_private_key)
        })
    }

    /// `_generate_block(when, witness_id, key)`.
    ///
    /// The pending transaction session is thrown away and rebuilt by
    /// re-applying the pending transactions at the block time, because their
    /// validity may depend on it. Transactions that no longer apply or that
    /// would overflow the block are left in the pending queue.
    pub fn _generate_block(
        &mut self,
        when: TimePointSec,
        witness_id: WitnessId,
        block_signing_private_key: &PrivateKey,
    ) -> Result<SignedBlock, ChainError> {
        let skip = self.get_node_properties().skip_flags;
        let slot_num = self.get_slot_at_time(when)?;
        if slot_num == 0 {
            return Err(ChainError::assert("slot_num > 0"));
        }
        let scheduled_witness = self.get_scheduled_witness(slot_num)?;
        if scheduled_witness != witness_id {
            return Err(ChainError::assert(format!(
                "witness {witness_id} is not scheduled for slot {slot_num}: {scheduled_witness} is"
            )));
        }

        // Pop the pending state (reset to the head block state).
        self.reset_pending_tx_session()?;

        // The key is only used when the witness signature is not skipped.
        let signing = skip & Database::SKIP_WITNESS_SIGNATURE == 0;
        if signing {
            let key = platform_crypto::ecc::PrivateKey::from_bytes(&block_signing_private_key.0)
                .ok_or_else(|| ChainError::assert("invalid block signing private key"))?;
            let witness = self.get::<WitnessObject>(witness_id.to_object_id())?;
            if key.get_public_key().serialize() != witness.signing_key.key_data {
                return Err(ChainError::assert(
                    "witness signing key does not match the block signing key",
                ));
            }
        }

        // max_partial_block_header_size is the header without its witness id
        // plus 3 bytes for the transaction count, and the full maximum adds
        // the witness id back.
        let signed_header_size =
            fc_io::raw::pack_size(&protocol::core::block::SignedBlockHeader::default())? as usize;
        let default_witness_size = fc_io::raw::pack_size(&WitnessId::default())? as usize;
        let witness_size = fc_io::raw::pack_size(&witness_id)? as usize;
        let max_partial_block_header_size = signed_header_size - default_witness_size + 3;
        let max_block_header_size = max_partial_block_header_size + witness_size;
        let maximum_block_size =
            self.get_global_properties().parameters.maximum_block_size as usize;

        let mut pending_block = SignedBlock::default();
        let mut total_block_size = max_block_header_size;

        self.pending_tx_session = Some(self.start_undo_session(false));

        let mut postponed_tx_count: u64 = 0;
        // The C++ iterates over `_pending_tx` in place; iterating over a copy
        // leaves the queue for `push_block`'s restorer below, which is what
        // the C++ relies on.
        let pending_transactions = self.pending_tx.clone();
        for tx in pending_transactions {
            let new_total_size = total_block_size + fc_io::raw::pack_size(&tx)? as usize;
            // Postpone the transaction if it would make the block too big.
            if new_total_size > maximum_block_size {
                postponed_tx_count += 1;
                continue;
            }

            let temp_session = self.start_undo_session(false);
            match self._apply_transaction(&tx.precomputable.signed) {
                Ok(mut ptx) => {
                    // The C++ clears the results here to save space, which
                    // breaks the client confirmations that read them (see
                    // network_broadcast_api_tests). The port keeps them; the
                    // wire format carries them and consensus ignores them.
                    // The size may have changed with the results.
                    let new_total_size =
                        total_block_size + fc_io::raw::pack_size(&ptx)? as usize;
                    if new_total_size > maximum_block_size {
                        postponed_tx_count += 1;
                        self.undo_session(temp_session)?;
                        continue;
                    }
                    self.merge_session(temp_session)?;
                    total_block_size = new_total_size;
                    pending_block.transactions.push(ptx);
                }
                Err(_) => {
                    // The C++ logs and drops the transaction; the temporary
                    // session's destructor undoes its changes.
                    self.undo_session(temp_session)?;
                }
            }
        }
        if postponed_tx_count > 0 {
            // The C++ logs the count; there is no logger here.
        }

        self.reset_pending_tx_session()?;

        pending_block.header.header.previous = self.head_block_id();
        pending_block.header.header.timestamp = when;
        pending_block.header.header.transaction_merkle_root = pending_block
            .calculate_merkle_root()
            .map_err(ChainError::Exception)?;
        pending_block.header.header.witness = witness_id;

        if signing {
            pending_block
                .header
                .sign(block_signing_private_key)
                .map_err(ChainError::Exception)?;
        }

        // Skip the authority check when pushing a self-generated block.
        self.push_block(&pending_block, skip | Database::SKIP_TRANSACTION_SIGNATURES)?;

        Ok(pending_block)
    }

    /// `pop_block()`: remove the head block and undo its changes.
    pub fn pop_block(&mut self) -> Result<(), ChainError> {
        self.reset_pending_tx_session()?;
        let fork_db_head = match self.fork_db.head() {
            Some(head) => {
                if head.borrow().id == self.head_block_id() {
                    self.fork_db.pop_block()?;
                    head
                } else {
                    let head_id = self.head_block_id();
                    self.fork_db.fetch_block(&head_id).ok_or_else(|| {
                        ChainError::Chain(
                            "Trying to pop() block that's not in fork database!?".to_string(),
                        )
                    })?
                }
            }
            None => {
                return Err(ChainError::Chain(
                    "Trying to pop() from empty fork database!?".to_string(),
                ))
            }
        };
        self.pop_undo()?;
        let transactions = fork_db_head.borrow().data.transactions.clone();
        for transaction in transactions.into_iter().rev() {
            self.popped_tx.push_front(transaction.precomputable);
        }
        Ok(())
    }

    /// `pop_undo()`: protected in the C++, so outside code must use
    /// [`Database::pop_block`].
    pub(crate) fn pop_undo(&mut self) -> Result<(), ChainError> {
        self.odb.pop_undo()?;
        Ok(())
    }

    /// `clear_pending()`.
    pub fn clear_pending(&mut self) -> Result<(), ChainError> {
        assert!(self.pending_tx.is_empty() || self.pending_tx_session.is_some());
        self.pending_tx.clear();
        self.reset_pending_tx_session()
    }

    /// `push_applied_operation(op, is_virtual)`: record an operation applied
    /// during the current block.
    ///
    /// Returns the op id for [`Database::set_applied_operation_result`].
    pub fn push_applied_operation(&mut self, op: &Operation, is_virtual: bool) -> u32 {
        self.applied_ops.push(Some(OperationHistoryObject::with_details(
            op.clone(),
            self.current_block_num,
            self.current_trx_in_block,
            self.current_op_in_trx,
            self.current_virtual_op,
            is_virtual,
            self.current_block_time,
        )));
        self.current_virtual_op = self.current_virtual_op.wrapping_add(1);
        (self.applied_ops.len() - 1) as u32
    }

    /// `set_applied_operation_result(op_id, result)`.
    pub fn set_applied_operation_result(&mut self, op_id: u32, result: &OperationResult) {
        assert!((op_id as usize) < self.applied_ops.len());
        if let Some(op) = &mut self.applied_ops[op_id as usize] {
            op.result = result.clone();
        }
        // The C++ logs when the operation slot has been reset; there is no
        // logger in this crate.
    }

    /// `get_applied_operations()`.
    pub fn get_applied_operations(&self) -> &[Option<OperationHistoryObject>] {
        &self.applied_ops
    }

    /// The applied operations of the last finished block.
    ///
    /// The C++ `applied_block` signal runs while `_applied_ops` is populated;
    /// this crate has no signal, so an embedder that dispatches the block's
    /// notification afterwards reads the same operations here.
    pub fn get_last_applied_operations(&self) -> &[Option<OperationHistoryObject>] {
        &self.last_applied_ops
    }

    /// The applied operations an `applied_block` signal handler sees.
    ///
    /// The C++ emits the signal while `_applied_ops` still holds the block's
    /// operations. In this port `_apply_block` moves them to
    /// `last_applied_ops` before returning, while tests that build an applied
    /// operation by hand push it into `applied_ops`. Plugin and API handlers
    /// use this helper so both cases read the same slice.
    pub fn get_applied_operations_for_signal(&self) -> &[Option<OperationHistoryObject>] {
        if self.applied_ops.is_empty() {
            &self.last_applied_ops
        } else {
            &self.applied_ops
        }
    }

    /// Put the last finished block's operations back where the C++
    /// `applied_block` signal handlers read them
    /// ([`get_applied_operations`](Self::get_applied_operations)).
    ///
    /// The C++ emits the signal before clearing `_applied_ops`; the port keeps
    /// them in `last_applied_ops` for an embedder that dispatches the signal
    /// afterwards. This reproduces the signal's view; applying the next block
    /// clears them again.
    pub fn restore_applied_operations(&mut self) {
        self.applied_ops = std::mem::take(&mut self.last_applied_ops);
    }

    /// `apply_block(next_block, skip)`.
    pub fn apply_block(&mut self, next_block: &SignedBlock, mut skip: u32) -> Result<(), ChainError> {
        let block_num = next_block.header.block_num();
        if !self.checkpoints.is_empty()
            && self
                .checkpoints
                .iter()
                .next_back()
                .map(|(_, id)| *id != BlockIdType::default())
                .unwrap_or(false)
        {
            if let Some(checkpoint) = self.checkpoints.get(&block_num) {
                let id = block_id(next_block)?;
                if id != *checkpoint {
                    return Err(ChainError::Chain(format!(
                        "Block did not match checkpoint: checkpoint {checkpoint} block_id {id}"
                    )));
                }
            }
            if self
                .checkpoints
                .iter()
                .next_back()
                .map(|(last, _)| *last >= block_num)
                .unwrap_or(false)
            {
                skip = !0; // WE CAN SKIP ALMOST EVERYTHING
            }
        }

        with_skip_flags(self, skip, |db| db._apply_block(next_block))
    }

    /// `_apply_block(next_block)`.
    fn _apply_block(&mut self, next_block: &SignedBlock) -> Result<(), ChainError> {
        let next_block_num = next_block.header.block_num();
        let skip = self.get_node_properties().skip_flags;
        self.applied_ops.clear();

        if skip & Database::SKIP_BLOCK_SIZE_CHECK == 0 {
            let size = fc_io::raw::pack_size(next_block)?;
            if size > self.get_global_properties().parameters.maximum_block_size as usize {
                return Err(ChainError::assert(
                    "block is larger than the maximum block size",
                ));
            }
        }

        if skip & Database::SKIP_MERKLE_CHECK == 0 {
            let calculated = next_block.calculate_merkle_root()?;
            if next_block.header.header.transaction_merkle_root != calculated {
                return Err(ChainError::assert(format!(
                    "transaction merkle root mismatch: next_block.transaction_merkle_root {} calc {}",
                    next_block.header.header.transaction_merkle_root, calculated
                )));
            }
        }

        let signing_witness = self.validate_block_header(skip, next_block)?;
        let maint_needed = self.get_dynamic_global_properties().next_maintenance_time
            <= next_block.header.header.timestamp;

        // trx_in_block starts from 0. For real operations which are
        // explicitly included in a transaction, op_in_trx starts from 0 and
        // virtual_op is 0. For virtual operations derived directly from a real
        // operation, use the real operation's (block_num, trx_in_block,
        // op_in_trx) and start virtual_op from 1. For virtual operations
        // created after processing all transactions, trx_in_block is the
        // block's transaction count, op_in_trx is 0 and virtual_op starts
        // from 0.
        self.current_block_num = next_block_num;
        self.current_trx_in_block = 0;
        self.current_block_time = next_block.header.header.timestamp;
        self.issue_453_affected_assets.clear();

        let mut processed_block = next_block.clone();
        for trx in &mut processed_block.transactions {
            // We do not need to push the undo state for each transaction
            // because they either all apply and are valid or the entire
            // block fails to apply.
            trx.operation_results = self
                .apply_transaction(&trx.precomputable.signed, skip)?
                .operation_results;
            self.current_trx_in_block = self.current_trx_in_block.wrapping_add(1);
        }

        self.current_op_in_trx = 0;
        self.current_virtual_op = 0;

        let missed = self.update_witness_missed_blocks(next_block)?;
        self.update_global_dynamic_data(next_block, missed)?;
        self.update_signing_witness(signing_witness, next_block)?;
        self.update_last_irreversible_block()?;

        self.process_tickets()?;

        // Are we at the maintenance interval?
        if maint_needed {
            self.perform_chain_maintenance(next_block)?;
        }

        self.create_block_summary(next_block)?;
        self.clear_expired_transactions()?;
        self.clear_expired_proposals()?;
        self.clear_expired_orders()?;
        self.clear_expired_force_settlements()?;
        self.clear_expired_htlcs()?;
        // This updates expired feeds and some core exchange rates.
        self.update_expired_feeds()?;
        // This updates the remaining core exchange rates.
        self.update_core_exchange_rates()?;
        self.update_withdraw_permissions()?;
        self.update_credit_offers_and_deals()?;

        // n.b., update_maintenance_flag() happens this late because
        // get_slot_time() / get_slot_at_time() is needed above.
        self.update_maintenance_flag(maint_needed)?;
        self.update_witness_schedule()?;
        if !self.node_property_object.debug_updates.is_empty() {
            self.apply_debug_updates()?;
        }

        // Notify observers that the block has been applied.
        self.notify_applied_block(&processed_block);
        // The C++ clears `_applied_ops` after emitting the signal; keep the
        // block's operations for an embedder that runs the signal's handlers
        // afterwards.
        self.last_applied_ops = std::mem::take(&mut self.applied_ops);
        self.notify_changed_objects();
        Ok(())
    }

    /// `apply_transaction(trx, skip)`.
    pub fn apply_transaction(
        &mut self,
        trx: &SignedTransaction,
        skip: u32,
    ) -> Result<ProcessedTransaction, ChainError> {
        let mut result = ProcessedTransaction::default();
        with_skip_flags(self, skip, |db| -> Result<(), ChainError> {
            result = db._apply_transaction(trx)?;
            Ok(())
        })?;
        Ok(result)
    }

    /// `_apply_transaction(trx)`.
    ///
    /// If a `processed_transaction` is passed in C++, it is cast to a
    /// `signed_transaction`; its operation results are ignored by consensus.
    fn _apply_transaction(
        &mut self,
        trx: &SignedTransaction,
    ) -> Result<ProcessedTransaction, ChainError> {
        let skip = self.get_node_properties().skip_flags;

        trx.validate()?;

        let chain_id = self.get_chain_id().clone();
        if skip & Database::SKIP_TRANSACTION_DUPE_CHECK == 0 {
            let trx_id = trx.id()?;
            let index = self.get_index_type::<TransactionHistoryIndex>()?;
            if index.indices().by_trx_id.find(&trx_id).is_some() {
                return Err(ChainError::DuplicateTransaction(format!(
                    "Transaction '{trx_id}' is already in the database"
                )));
            }
        }
        let mut eval_state = TransactionEvaluationState::new();
        let chain_parameters = self.get_global_properties().parameters.clone();
        eval_state.trx = Some(trx);

        if skip & Database::SKIP_TRANSACTION_SIGNATURES == 0 {
            let allow_non_immediate_owner = self.head_block_time() >= hardfork_core_584_time();
            let get_active = |id: AccountId| {
                self.find::<AccountObject>(id.to_object_id())
                    .ok()
                    .flatten()
                    .map(|account| account.active.clone())
            };
            let get_owner = |id: AccountId| {
                self.find::<AccountObject>(id.to_object_id())
                    .ok()
                    .flatten()
                    .map(|account| account.owner.clone())
            };
            // The C++ `verify_authority` collects the rejecting custom
            // authority predicates and rethrows with them captured.
            let rejected = std::cell::RefCell::new(crate::db_getter::RejectedPredicateMap::new());
            let get_custom = |id: AccountId, op: &Operation| {
                self.get_viable_custom_authorities(id, op, Some(&mut rejected.borrow_mut()))
                    .unwrap_or_default()
            };

            if let Err(mut error) = trx.verify_authority(
                &chain_id,
                &get_active,
                &get_owner,
                &get_custom,
                allow_non_immediate_owner,
                must_ignore_custom_op_reqd_auths(self.head_block_time()),
                u32::from(chain_parameters.max_authority_depth),
            ) {
                // The C++ rethrows with the (possibly empty) map captured.
                let rejected = rejected.borrow();
                error.append_log(fc_base::exception::LogMessage::with_data(
                    fc_base::exception::LogContext::default(),
                    "${rejected_custom_auths}",
                    fc_base::exception::data(&[(
                        "rejected_custom_auths",
                        rejected_predicates_to_variant(&rejected),
                    )]),
                ));
                return Err(ChainError::Exception(error));
            }
        }

        // Skip expiration and TaPoS checking on block 1: the transaction
        // cannot be expired and TaPoS makes no sense with no blocks.
        if self.head_block_num() > 0 {
            if skip & Database::SKIP_TAPOS_CHECK == 0 {
                let summary_id = ObjectIdType::new(2, 8, u64::from(trx.transaction.ref_block_num))?;
                let tapos_block_summary = self.get::<BlockSummaryObject>(summary_id)?;
                let id = tapos_block_summary.block_id;
                let prefix =
                    u32::from_le_bytes([id.as_bytes()[4], id.as_bytes()[5], id.as_bytes()[6], id.as_bytes()[7]]);
                if trx.transaction.ref_block_prefix != prefix {
                    return Err(ChainError::assert("ref_block_prefix mismatch"));
                }
            }

            let now = self.head_block_time();
            let expiration = trx.transaction.expiration.sec_since_epoch();
            let maximum = now
                .sec_since_epoch()
                .wrapping_add(chain_parameters.maximum_time_until_expiration);
            if expiration > maximum {
                return Err(ChainError::assert(
                    "transaction expiration is too far in the future",
                ));
            }
            if now > trx.transaction.expiration {
                return Err(ChainError::assert("transaction has expired"));
            }
            if skip & Database::SKIP_BLOCK_SIZE_CHECK == 0
                && self.head_block_time() > hardfork_core_1573_time()
                && trx.get_packed_size()? > u64::from(chain_parameters.maximum_transaction_size)
            {
                return Err(ChainError::assert(
                    "Transaction exceeds maximum transaction size.",
                ));
            }
        }

        // Insert the transaction into the unique transactions database.
        if skip & Database::SKIP_TRANSACTION_DUPE_CHECK == 0 {
            let trx_id = trx.id()?;
            self.create::<TransactionHistoryObject, _>(|transaction| {
                transaction.trx_id = trx_id;
                transaction.trx = trx.clone();
            })?;
        }

        eval_state
            .operation_results
            .reserve(trx.transaction.operations.len());

        // Finally process the operations.
        let mut ptrx = ProcessedTransaction::new(trx.clone());
        self.current_op_in_trx = 0;
        for op in &ptrx.precomputable.signed.transaction.operations {
            self.current_virtual_op = 0;
            // This is NOT a virtual op.
            let result = self.apply_operation(&mut eval_state, op, false)?;
            eval_state.operation_results.push(result);
            self.current_op_in_trx = self.current_op_in_trx.wrapping_add(1);
        }
        ptrx.operation_results = std::mem::take(&mut eval_state.operation_results);

        // Make sure there is no unpaid samet fund debt.
        let samet_fund = self.get_index_type::<SametFundIndex>()?;
        if let Some((_, id)) = samet_fund.indices().by_unpaid.iter().next() {
            if let Some(fund) = samet_fund.indices().get(*id) {
                if fund.unpaid_amount != 0 {
                    return Err(ChainError::assert("Unpaid SameT Fund debt detected"));
                }
            }
        }

        Ok(ptrx)
    }

    /// `apply_operation(eval_state, op, is_virtual)`: dispatch to the
    /// registered evaluator.
    pub fn apply_operation(
        &mut self,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        is_virtual: bool,
    ) -> Result<OperationResult, ChainError> {
        let which = op.which();
        // The C++ also asserts that the signed tag is not negative; the Rust
        // tag is unsigned.
        if which >= self.operation_evaluators.len() as u64 {
            return Err(ChainError::Chain(format!(
                "No registered evaluator for operation {}",
                op.variant_name()
            )));
        }
        if self.operation_evaluators[which as usize].is_none() {
            return Err(ChainError::Chain(format!(
                "No registered evaluator for operation {}",
                op.variant_name()
            )));
        }
        let op_id = self.push_applied_operation(op, is_virtual);
        // The C++ calls the evaluator in place. Cloning the `Rc` ends the
        // borrow of the registry, so the evaluator can run recursively (a
        // proposal update may execute another proposal update).
        let evaluator = self.operation_evaluators[which as usize]
            .as_ref()
            .expect("checked above")
            .clone();
        let result = evaluator.evaluate(self, eval_state, op, true);
        let result = result?;
        self.set_applied_operation_result(op_id, &result);
        Ok(result)
    }

    /// `try_push_virtual_operation(eval_state, op)`: validate, evaluate and
    /// apply a virtual operation in a temporary undo session, rewinding on
    /// failure.
    pub fn try_push_virtual_operation(
        &mut self,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
    ) -> Result<OperationResult, ChainError> {
        operation_validate(op)?;

        let old_applied_ops_size = self.applied_ops.len();
        let old_vop = self.current_virtual_op;

        // undo_session_nesting_guard
        let max_nesting = self.get_global_properties().active_witnesses.len() as u32 * 2;
        if self.undo_session_nesting_depth >= max_nesting {
            return Err(ChainError::Chain(
                "Max undo session nesting depth exceeded!".to_string(),
            ));
        }
        self.undo_session_nesting_depth += 1;
        if self.undo_db.size() >= self.undo_db.max_size() {
            let size = self.undo_db.size();
            self.undo_db.set_max_size(size + 1);
        }
        let temp_session = self.start_undo_session(true);
        let result = self.apply_operation(eval_state, op, true);
        self.undo_session_nesting_depth -= 1;
        match result {
            Ok(result) => {
                self.merge_session(temp_session)?;
                Ok(result)
            }
            Err(error) => {
                self.undo_session(temp_session)?;
                self.current_virtual_op = old_vop;
                self.applied_ops.truncate(old_applied_ops_size);
                Err(error)
            }
        }
    }

    /// `validate_block_header(skip, next_block)`: check the link, the time and
    /// the witness, and return the signing witness's id.
    pub fn validate_block_header(
        &self,
        skip: u32,
        next_block: &SignedBlock,
    ) -> Result<WitnessId, ChainError> {
        let head_id = self.head_block_id();
        if head_id != next_block.header.header.previous {
            return Err(ChainError::assert(format!(
                "block previous {} does not match head block id {head_id}",
                next_block.header.header.previous
            )));
        }
        if !(self.head_block_time() < next_block.header.header.timestamp) {
            return Err(ChainError::assert(format!(
                "block timestamp {:?} is not after head block time {:?} (block {})",
                next_block.header.header.timestamp,
                self.head_block_time(),
                next_block.header.block_num()
            )));
        }
        let witness_id = next_block.header.header.witness;
        let signing_key = {
            let witness = self
                .find::<WitnessObject>(witness_id.to_object_id())?
                .ok_or_else(|| {
                    ChainError::Chain(format!("witness {witness_id} does not exist"))
                })?;
            witness.signing_key.clone()
        };

        if skip & Database::SKIP_WITNESS_SIGNATURE == 0 {
            let validated = block_signature_matches(next_block, &signing_key)?;
            if !validated {
                return Err(ChainError::Chain(
                    "block signature does not match the witness signing key".to_string(),
                ));
            }
        }

        if skip & Database::SKIP_WITNESS_SCHEDULE_CHECK == 0 {
            let slot_num = self.get_slot_at_time(next_block.header.header.timestamp)?;
            if slot_num == 0 {
                return Err(ChainError::assert("slot_num > 0"));
            }
            let scheduled_witness = self.get_scheduled_witness(slot_num)?;
            if next_block.header.header.witness != scheduled_witness {
                return Err(ChainError::Chain(format!(
                    "Witness produced block at wrong time: block witness {} scheduled {} slot_num {}",
                    next_block.header.header.witness, scheduled_witness, slot_num
                )));
            }
        }

        Ok(witness_id)
    }

    /// `create_block_summary(next_block)`.
    fn create_block_summary(&mut self, next_block: &SignedBlock) -> Result<(), ChainError> {
        let sid = ObjectIdType::new(2, 8, u64::from(next_block.header.block_num() & 0xffff))?;
        let id = block_id(next_block)?;
        self.modify::<BlockSummaryObject, _>(sid, |summary| {
            summary.block_id = id;
        })?;
        Ok(())
    }

    /// `add_checkpoints(checkpts)`.
    pub fn add_checkpoints(&mut self, checkpts: &std::collections::BTreeMap<u32, BlockIdType>) {
        for (block_num, id) in checkpts {
            self.checkpoints.insert(*block_num, *id);
        }
    }

    /// `get_checkpoints()`.
    pub fn get_checkpoints(&self) -> &std::collections::BTreeMap<u32, BlockIdType> {
        &self.checkpoints
    }

    /// `before_last_checkpoint()`.
    pub fn before_last_checkpoint(&self) -> bool {
        !self.checkpoints.is_empty()
            && self
                .checkpoints
                .iter()
                .next_back()
                .map(|(last, _)| *last >= self.head_block_num())
                .unwrap_or(false)
    }

    /// `_precompute_parallel(trx, count, skip)`: validate, size, id and check
    /// signatures as the skip flags allow.
    fn _precompute_parallel(
        &self,
        trx: &PrecomputableTransaction,
        skip: u32,
    ) -> Result<(), ChainError> {
        trx.validate()?;
        if skip & Database::SKIP_BLOCK_SIZE_CHECK == 0 {
            trx.get_packed_size()?;
        }
        if skip & Database::SKIP_TRANSACTION_DUPE_CHECK == 0 {
            trx.id()?;
        }
        if skip & Database::SKIP_TRANSACTION_SIGNATURES == 0 {
            trx.get_signature_keys(self.get_chain_id())?;
        }
        Ok(())
    }

    /// `precompute_parallel(block, skip)`: the C++ returns a future and runs
    /// the transactions on the io thread pool; this does the same work in
    /// order and returns when it is done.
    pub fn precompute_parallel_block(
        &self,
        block: &SignedBlock,
        skip: u32,
    ) -> Result<(), ChainError> {
        let skip_expensive = Database::SKIP_TRANSACTION_SIGNATURES
            | Database::SKIP_WITNESS_SIGNATURE
            | Database::SKIP_MERKLE_CHECK
            | Database::SKIP_TRANSACTION_DUPE_CHECK;
        if !block.transactions.is_empty() {
            if skip & skip_expensive == skip_expensive {
                for trx in &block.transactions {
                    self._precompute_parallel(&trx.precomputable, skip)?;
                }
            } else {
                // The C++ splits the list across io threads.
                for trx in &block.transactions {
                    self._precompute_parallel(&trx.precomputable, skip)?;
                }
            }
        }

        if skip & Database::SKIP_WITNESS_SIGNATURE == 0 {
            // The C++ calls `block.signee()` and discards the key; an
            // unrecoverable signature throws there, so it is an error here.
            if block_signee(block)?.is_none() {
                return Err(ChainError::Assert(
                    "invalid block witness signature".to_string(),
                ));
            }
        }
        if skip & Database::SKIP_MERKLE_CHECK == 0 {
            block.calculate_merkle_root()?;
        }
        block_id(block)?;
        Ok(())
    }

    /// `precompute_parallel(trx)`.
    pub fn precompute_parallel_transaction(
        &self,
        trx: &PrecomputableTransaction,
    ) -> Result<(), ChainError> {
        self._precompute_parallel(trx, Database::SKIP_NOTHING)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    use protocol::asset::asset::Asset;
    use protocol::core::base::{Extensions, VoidResult};
    use protocol::core::block::{BlockHeader, SignedBlockHeader};
    use protocol::core::operations::Operation;
    use protocol::core::transaction::Transaction;
    use protocol::ops::transfer::TransferOperation;

    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::db_init::OperationEvaluator;
    use crate::global::{ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::governance::{WitnessObject, WitnessScheduleObject};
    use crate::history::BlockSummaryObject;

    /// Every skip bit: the tests exercise the machinery, not the checks.
    fn all_skips() -> u32 {
        Database::SKIP_WITNESS_SIGNATURE
            | Database::SKIP_TRANSACTION_SIGNATURES
            | Database::SKIP_TRANSACTION_DUPE_CHECK
            | Database::SKIP_BLOCK_SIZE_CHECK
            | Database::SKIP_TAPOS_CHECK
            | Database::SKIP_MERKLE_CHECK
            | Database::SKIP_ASSERT_EVALUATION
            | Database::SKIP_UNDO_HISTORY_CHECK
            | Database::SKIP_WITNESS_SCHEDULE_CHECK
    }

    /// A temporary directory that removes itself.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "chain-core-db-block-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn test_database() -> (Database, TempDir) {
        let dir = temp_dir("database");
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.next_maintenance_time = TimePointSec::new(u32::MAX);
        })
        .unwrap();
        db.create::<AssetObject, _>(|_| {}).unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        db.create::<ChainPropertyObject, _>(|_| {}).unwrap();
        db.create::<WitnessScheduleObject, _>(|_| {}).unwrap();
        db.create::<WitnessObject, _>(|_| {}).unwrap();
        // Block summaries for the low block numbers the tests reach. The
        // summary of block n lives at instance n & 0xffff.
        for num in 0..16u64 {
            let mut summary = BlockSummaryObject::default();
            summary.base.id = ObjectIdType::new(2, 8, num).unwrap();
            db.insert(Box::new(summary)).unwrap();
        }
        db.block_db.open(&dir.0.join("blocks")).unwrap();
        (db, dir)
    }

    fn make_block(previous: BlockIdType, timestamp: u32) -> SignedBlock {
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous,
                timestamp: TimePointSec::new(timestamp).into(),
                witness: WitnessId::new(0).unwrap(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    fn id_of(block: &SignedBlock) -> BlockIdType {
        block.header.id().unwrap()
    }

    /// Stand in for `update_global_dynamic_data` (a later database wave).
    fn advance_head(db: &mut Database, block: &SignedBlock) {
        let id = id_of(block);
        let num = block.header.block_num();
        let time = block.header.header.timestamp;
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |d| {
            d.head_block_number = num;
            d.head_block_id = id;
            d.time = time;
        })
        .unwrap();
    }

    fn transfer() -> Operation {
        Operation::Transfer(TransferOperation {
            from: AccountId::new(0).unwrap(),
            to: AccountId::new(1).unwrap(),
            amount: Asset::new(1, protocol::types::ids::AssetId::default()),
            ..TransferOperation::default()
        })
    }

    fn signed_transfer(expiration: u32) -> SignedTransaction {
        SignedTransaction::new(
            Transaction {
                expiration: TimePointSec::new(expiration).into(),
                operations: vec![transfer()],
                extensions: Extensions::new(),
                ..Transaction::default()
            },
            Vec::new(),
        )
    }

    struct CountingEvaluator {
        calls: Rc<Cell<u32>>,
        fail: bool,
    }

    impl OperationEvaluator for CountingEvaluator {
        fn operation_type(&self) -> u64 {
            0
        }

        fn evaluate(
            &self,
            _db: &mut Database,
            _eval_state: &mut TransactionEvaluationState<'_>,
            _op: &Operation,
            _apply: bool,
        ) -> Result<OperationResult, ChainError> {
            self.calls.set(self.calls.get() + 1);
            if self.fail {
                return Err(ChainError::Chain("evaluator failed".to_string()));
            }
            Ok(OperationResult::Void(VoidResult::default()))
        }
    }

    #[test]
    fn push_block_pop_block_and_fork_switch() {
        let (mut db, _dir) = test_database();
        let skip = all_skips();

        let block1 = make_block(BlockIdType::default(), 10);
        assert!(!db.push_block(&block1, skip).unwrap());
        advance_head(&mut db, &block1);
        assert_eq!(db.head_block_num(), 1);
        assert!(db.is_known_block(&id_of(&block1)));

        let block2 = make_block(id_of(&block1), 20);
        assert!(!db.push_block(&block2, skip).unwrap());
        advance_head(&mut db, &block2);

        // A same-height fork does not switch.
        let block2b = make_block(id_of(&block1), 30);
        assert!(!db.push_block(&block2b, skip).unwrap());
        assert_eq!(db.head_block_id(), id_of(&block2));
        assert_eq!(db.fork_db.fetch_block_by_number(2).len(), 2);

        // get_block_ids_on_fork walks both branches back to their common
        // ancestor: block2b's branch, then block1.
        let ids = db.get_block_ids_on_fork(id_of(&block2b)).unwrap();
        assert_eq!(ids, vec![id_of(&block2b), id_of(&block1)]);

        // A taller fork switches to it: the witness schedule functions are
        // now ported, so the switch applies both new blocks and re-applying
        // the old branch is no longer needed. The undo states of the popped
        // branch restore the dynamic global properties, and the applied
        // blocks advance the head again.
        let block3b = make_block(id_of(&block2b), 40);
        assert!(db.push_block(&block3b, skip).unwrap());
        assert_eq!(db.head_block_id(), id_of(&block3b));
        assert_eq!(db.head_block_num(), 3);
        // Both branches remain known: a successful switch does not remove
        // the old one from the fork database.
        assert!(db.fetch_block_by_id(&id_of(&block3b)).is_some());
        assert!(db.fetch_block_by_id(&id_of(&block2b)).is_some());
        assert!(db.fetch_block_by_id(&id_of(&block2)).is_some());
    }

    #[test]
    fn push_block_with_a_transaction_and_undo_on_evaluator_failure() {
        let (mut db, _dir) = test_database();
        let skip = all_skips() & !Database::SKIP_TRANSACTION_DUPE_CHECK;
        let calls = Rc::new(Cell::new(0));

        let block1 = make_block(BlockIdType::default(), 10);
        db.push_block(&block1, skip).unwrap();
        advance_head(&mut db, &block1);

        // With no evaluator for the operation the block fails and is undone.
        let mut block2 = make_block(id_of(&block1), 20);
        block2
            .transactions
            .push(ProcessedTransaction::new(signed_transfer(1000)));
        assert!(db.push_block(&block2, skip).is_err());
        assert_eq!(db.head_block_id(), id_of(&block1));
        assert!(db.fetch_block_by_id(&id_of(&block2)).is_none());

        // A registered evaluator is called and the block applies.
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: false,
        }))
        .unwrap();
        db.push_block(&block2, skip).unwrap();
        advance_head(&mut db, &block2);
        assert_eq!(calls.get(), 1);
        assert_eq!(db.head_block_num(), 2);
        let trx_id = block2.transactions[0].precomputable.id().unwrap();
        assert!(db.is_known_transaction(&trx_id));

        // The block summary of block 2 now has block2's id.
        let summary = db
            .get::<BlockSummaryObject>(ObjectIdType::new(2, 8, 2).unwrap())
            .unwrap();
        assert_eq!(summary.block_id, id_of(&block2));

        // A failing evaluator rolls the block back again.
        let calls = Rc::new(Cell::new(0));
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: true,
        }))
        .unwrap();
        let block3 = {
            let mut block = make_block(id_of(&block2), 30);
            block
                .transactions
                .push(ProcessedTransaction::new(signed_transfer(1001)));
            block
        };
        assert!(db.push_block(&block3, skip).is_err());
        assert_eq!(calls.get(), 1);
        assert_eq!(db.head_block_id(), id_of(&block2));
    }

    #[test]
    fn apply_transaction_registers_history_and_dispatches() {
        let (mut db, _dir) = test_database();
        let skip = all_skips() & !Database::SKIP_TRANSACTION_DUPE_CHECK;
        let calls = Rc::new(Cell::new(0));
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: false,
        }))
        .unwrap();

        let trx = signed_transfer(1000);
        let processed = db.apply_transaction(&trx, skip).unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(processed.operation_results.len(), 1);
        assert!(db.is_known_transaction(&trx.id().unwrap()));
        assert_eq!(db.get_recent_transaction(&trx.id().unwrap()).unwrap(), &trx);

        // A second application is a duplicate.
        assert!(matches!(
            db.apply_transaction(&trx, skip & !Database::SKIP_TRANSACTION_DUPE_CHECK),
            Err(ChainError::DuplicateTransaction(_))
        ));

        // validate_transaction uses the node's skip flags and undoes its
        // changes.
        db.node_properties().skip_flags = skip;
        let other = signed_transfer(1001);
        let before = db.head_block_num();
        db.validate_transaction(&other).unwrap();
        assert_eq!(db.head_block_num(), before);
        assert!(!db.is_known_transaction(&other.id().unwrap()));
    }

    #[test]
    fn pending_transactions_are_undone_by_clear_pending() {
        let (mut db, _dir) = test_database();
        let skip = all_skips() & !Database::SKIP_TRANSACTION_DUPE_CHECK;
        let calls = Rc::new(Cell::new(0));
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: false,
        }))
        .unwrap();

        let trx = signed_transfer(1000);
        let pre = PrecomputableTransaction::new(trx.clone());
        db.push_transaction(&pre, skip).unwrap();
        assert_eq!(db.pending_tx.len(), 1);
        assert!(db.is_known_transaction(&trx.id().unwrap()));

        // A second transaction reuses the pending session.
        let trx2 = signed_transfer(1001);
        db.push_transaction(&PrecomputableTransaction::new(trx2.clone()), skip)
            .unwrap();
        assert_eq!(db.pending_tx.len(), 2);

        db.clear_pending().unwrap();
        assert!(db.pending_tx.is_empty());
        assert!(!db.is_known_transaction(&trx.id().unwrap()));
        assert!(!db.is_known_transaction(&trx2.id().unwrap()));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn validate_block_header_checks_the_link_and_time() {
        let (mut db, _dir) = test_database();
        let skip = all_skips();

        // No head yet: a block with a non-default previous does not link.
        let orphan = make_block(BlockIdType::from_bytes([1u8; 20]), 10);
        assert!(db.validate_block_header(skip, &orphan).is_err());

        let block1 = make_block(BlockIdType::default(), 10);
        assert_eq!(
            db.validate_block_header(skip, &block1).unwrap(),
            WitnessId::new(0).unwrap()
        );

        // Same timestamp as head time is not strictly later.
        db.push_block(&block1, skip).unwrap();
        advance_head(&mut db, &block1);
        let stale = make_block(id_of(&block1), 10);
        assert!(db.validate_block_header(skip, &stale).is_err());

        // A missing witness fails.
        let mut no_witness = make_block(id_of(&block1), 20);
        no_witness.header.header.witness = WitnessId::new(9).unwrap();
        assert!(db.validate_block_header(skip, &no_witness).is_err());
    }

    #[test]
    fn checkpoints_gate_block_numbers() {
        let (mut db, _dir) = test_database();
        assert!(!db.before_last_checkpoint());
        let mut checkpoints = std::collections::BTreeMap::new();
        checkpoints.insert(5u32, BlockIdType::from_bytes([7u8; 20]));
        db.add_checkpoints(&checkpoints);
        assert!(db.before_last_checkpoint());
        assert_eq!(db.get_checkpoints().len(), 1);

        // A block at a checkpointed number must match its id.
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&4u32.to_be_bytes());
        let block = make_block(BlockIdType::from_bytes(previous), 10);
        match db.apply_block(&block, all_skips()) {
            Err(ChainError::Chain(message)) => assert!(message.contains("checkpoint"), "{message}"),
            other => panic!("expected a checkpoint error, got {other:?}"),
        }
    }

    /// One active witness, so the undo nesting limit is not zero.
    fn allow_nesting(db: &mut Database) {
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |gpo| {
            gpo.active_witnesses.insert(WitnessId::new(0).unwrap());
        })
        .unwrap();
    }

    #[test]
    fn try_push_virtual_operation_merges_or_rolls_back() {
        let (mut db, _dir) = test_database();
        allow_nesting(&mut db);
        let calls = Rc::new(Cell::new(0));
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: false,
        }))
        .unwrap();

        let mut eval_state = TransactionEvaluationState::new();
        let op = transfer();
        let result = db.try_push_virtual_operation(&mut eval_state, &op).unwrap();
        assert!(matches!(result, OperationResult::Void(_)));
        assert_eq!(calls.get(), 1);
        assert_eq!(db.applied_ops.len(), 1);
        assert_eq!(db.current_virtual_op, 1);
        assert_eq!(db.undo_session_nesting_depth, 0);

        // A failing evaluator restores the counters and drops the op.
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: true,
        }))
        .unwrap();
        assert!(db.try_push_virtual_operation(&mut eval_state, &op).is_err());
        assert_eq!(db.applied_ops.len(), 1);
        assert_eq!(db.current_virtual_op, 1);
        assert_eq!(db.undo_session_nesting_depth, 0);
    }

    #[test]
    fn push_proposal_applies_and_removes_or_keeps() {
        let (mut db, _dir) = test_database();
        allow_nesting(&mut db);
        let calls = Rc::new(Cell::new(0));
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: false,
        }))
        .unwrap();

        let mut proposal = ProposalObject::default();
        proposal.proposed_transaction.operations = vec![transfer()];
        let id = db.insert(Box::new(proposal)).unwrap();
        let proposal = db.get::<ProposalObject>(id).unwrap().clone();
        let processed = db.push_proposal(&proposal).unwrap();
        assert_eq!(processed.operation_results.len(), 1);
        assert_eq!(calls.get(), 1);
        assert!(db.find_object(id).is_none());
        assert_eq!(db.undo_session_nesting_depth, 0);

        // A failing evaluator keeps the proposal and rolls the ops back.
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: calls.clone(),
            fail: true,
        }))
        .unwrap();
        let other_id = ObjectIdType::new(1, 10, 1).unwrap();
        let mut other = ProposalObject::default();
        other.base.id = other_id;
        other.proposed_transaction.operations = vec![transfer()];
        db.insert(Box::new(other)).unwrap();
        let other = db.get::<ProposalObject>(other_id).unwrap().clone();
        let applied_before = db.applied_ops.len();
        let virtual_before = db.current_virtual_op;
        assert!(db.push_proposal(&other).is_err());
        assert!(db.find_object(other_id).is_some());
        assert_eq!(db.undo_session_nesting_depth, 0);
        // Before hardfork 483 the applied-operation slots are reset but the
        // vector is not shortened, and the virtual-op counter is not restored.
        assert_eq!(db.applied_ops.len(), applied_before + 1);
        assert!(db.applied_ops[applied_before].is_none());
        assert_eq!(db.current_virtual_op, virtual_before + 1);

        // After hardfork 483 the vector is truncated and the counter restored.
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |d| {
            d.time = TimePointSec::new(hardfork_483_time().sec_since_epoch() + 1);
        })
        .unwrap();
        let mut third = ProposalObject::default();
        third.base.id = ObjectIdType::new(1, 10, 2).unwrap();
        third.proposed_transaction.operations = vec![transfer()];
        db.insert(Box::new(third)).unwrap();
        let third = db.get::<ProposalObject>(ObjectIdType::new(1, 10, 2).unwrap()).unwrap().clone();
        let applied_before = db.applied_ops.len();
        assert!(db.push_proposal(&third).is_err());
        assert_eq!(db.applied_ops.len(), applied_before);
    }

    #[test]
    fn reindex_replays_the_block_history() {
        let (mut db, _dir) = test_database();
        let skip = all_skips();

        let block1 = make_block(BlockIdType::default(), 10);
        db.push_block(&block1, skip).unwrap();
        let block2 = make_block(id_of(&block1), 20);
        db.push_block(&block2, skip).unwrap();
        assert_eq!(db.head_block_num(), 2);

        // Rewind the object state by one block; the block database still has
        // both blocks, so reindex replays from block 2.
        db.pop_block().unwrap();
        assert_eq!(db.head_block_num(), 1);

        db.node_properties().skip_flags = skip;
        db.reindex(std::path::Path::new("unused")).unwrap();
        assert_eq!(db.head_block_num(), 2);
        assert_eq!(db.head_block_id(), id_of(&block2));
    }

    #[test]
    fn precompute_parallel_checks_the_expensive_fields() {
        let (db, _dir) = test_database();
        let trx = PrecomputableTransaction::new(signed_transfer(1000));
        // With skip_nothing the C++ validates, packs, hashes and recovers the
        // signature keys. An unsigned transaction has none to recover.
        db.precompute_parallel_transaction(&trx).unwrap();

        // A signature that cannot be recovered is an error.
        let mut garbage = signed_transfer(1000);
        garbage.signatures.push(SignatureType::new([0xff; 65]));
        let garbage = PrecomputableTransaction::new(garbage);
        assert!(db.precompute_parallel_transaction(&garbage).is_err());

        let mut block = make_block(BlockIdType::default(), 10);
        block
            .transactions
            .push(ProcessedTransaction::new(signed_transfer(1000)));
        // With every expensive bit skipped, only `id()` is computed.
        let skip_expensive = Database::SKIP_TRANSACTION_SIGNATURES
            | Database::SKIP_WITNESS_SIGNATURE
            | Database::SKIP_MERKLE_CHECK
            | Database::SKIP_TRANSACTION_DUPE_CHECK;
        db.precompute_parallel_block(&block, skip_expensive)
            .unwrap();
        // Without skipping the witness signature, an unsigned block's
        // witness signature cannot be recovered.
        assert!(db.precompute_parallel_block(&block, Database::SKIP_NOTHING).is_err());
    }

    /// A valid block signing secret.
    const BLOCK_SECRET: [u8; 32] = [7u8; 32];

    fn block_key() -> PrivateKey {
        PrivateKey(BLOCK_SECRET)
    }

    /// The witness key as the protocol's opaque public key.
    fn block_public_key() -> protocol::auth::compat::PublicKey {
        let key = platform_crypto::ecc::PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
        protocol::auth::compat::PublicKey::new(key.get_public_key().serialize())
    }

    /// A database whose witness 0 signs with [`BLOCK_SECRET`] and whose
    /// schedule is just that witness.
    fn witness_database() -> (Database, TempDir) {
        let (mut db, dir) = test_database();
        db.modify::<WitnessObject, _>(WitnessId::new(0).unwrap().to_object_id(), |witness| {
            witness.signing_key = block_public_key();
        })
        .unwrap();
        db.modify::<WitnessScheduleObject, _>(ObjectIdType::new(2, 12, 0).unwrap(), |schedule| {
            schedule.current_shuffled_witnesses = vec![WitnessId::new(0).unwrap()];
        })
        .unwrap();
        (db, dir)
    }

    fn generate(db: &mut Database, skip: u32) -> SignedBlock {
        let when = db.get_slot_time(1).unwrap();
        let witness = db.get_scheduled_witness(1).unwrap();
        db.generate_block(when, witness, &block_key(), skip).unwrap()
    }

    #[test]
    fn generate_block_signs_and_pushes() {
        let (mut db, _dir) = witness_database();
        let block = generate(&mut db, Database::SKIP_TRANSACTION_SIGNATURES);

        assert_eq!(db.head_block_num(), 1);
        assert_eq!(db.head_block_id(), id_of(&block));
        assert_eq!(block.header.header.timestamp, db.head_block_time());
        assert_eq!(block.header.header.previous, BlockIdType::default());
        assert_eq!(block.header.header.witness, WitnessId::new(0).unwrap());

        // The witness signature recovers to the witness's key.
        let signee = block_signee(&block).unwrap().unwrap();
        assert_eq!(signee.key_data, block_public_key().key_data);
        // The block id is the signed header's id.
        assert_eq!(id_of(&block), block.header.id().unwrap());
        // A zero signature recovers nothing.
        let mut unsigned = block.clone();
        unsigned.header.witness_signature = SignatureType::default();
        assert!(block_signee(&unsigned).unwrap().is_none());

        // The next block builds on this one, one interval later.
        let block2 = generate(&mut db, Database::SKIP_TRANSACTION_SIGNATURES);
        assert_eq!(block2.header.header.previous, id_of(&block));
        assert_eq!(
            block2.header.header.timestamp.sec_since_epoch(),
            block.header.header.timestamp.sec_since_epoch() + u32::from(db.block_interval())
        );
    }

    #[test]
    fn a_generated_block_validates_in_another_database() {
        let (mut db, _dir) = witness_database();
        // One skip bit only: the witness signature and the schedule are
        // checked, both when generating and when pushing elsewhere.
        let block = generate(&mut db, Database::SKIP_TRANSACTION_SIGNATURES);

        let (mut other, _dir2) = witness_database();
        other
            .push_block(&block, Database::SKIP_TRANSACTION_SIGNATURES)
            .unwrap();
        assert_eq!(other.head_block_num(), 1);
        assert_eq!(other.head_block_id(), id_of(&block));
        assert_eq!(other.head_block_time(), block.header.header.timestamp);
    }

    #[test]
    fn generate_block_requires_the_scheduled_witness_and_a_future_slot() {
        let (mut db, _dir) = witness_database();
        let when = db.get_slot_time(1).unwrap();
        let scheduled = db.get_scheduled_witness(1).unwrap();
        // A witness that is not the scheduled one; it need not exist,
        // since the mismatch is detected first.
        let wrong = WitnessId::new(9).unwrap();
        assert!(matches!(
            db.generate_block(
                when,
                wrong,
                &block_key(),
                Database::SKIP_TRANSACTION_SIGNATURES
            ),
            Err(ChainError::Chain(_))
        ));

        // A time before the first slot has no slot at all.
        assert!(matches!(
            db.generate_block(
                TimePointSec::default(),
                scheduled,
                &block_key(),
                Database::SKIP_TRANSACTION_SIGNATURES
            ),
            Err(ChainError::Chain(_))
        ));
        // Nothing was applied.
        assert_eq!(db.head_block_num(), 0);
    }

    #[test]
    fn generate_block_packs_pending_transactions() {
        let (mut db, _dir) = witness_database();
        let skip = all_skips() & !Database::SKIP_TRANSACTION_DUPE_CHECK;
        db.register_evaluator(Box::new(CountingEvaluator {
            calls: Rc::new(Cell::new(0)),
            fail: false,
        }))
        .unwrap();
        db.node_properties().skip_flags = skip;

        let pre = PrecomputableTransaction::new(signed_transfer(1000));
        db.push_transaction(&pre, skip).unwrap();
        assert_eq!(db.pending_tx.len(), 1);

        let block = generate(&mut db, skip);
        assert_eq!(block.transactions.len(), 1);
        // The results are kept for the client confirmations.
        assert_eq!(block.transactions[0].operation_results.len(), 1);
        assert_eq!(
            block.header.header.transaction_merkle_root,
            block.calculate_merkle_root().unwrap()
        );
        // The transaction is now in the chain, not pending.
        assert!(db.pending_tx.is_empty());
        assert!(db.is_known_transaction(&pre.id().unwrap()));

        // A block that cannot fit any transaction postpones it: it stays
        // pending and is re-applied after the block is pushed.
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |global| {
            global.parameters.maximum_block_size = 1;
        })
        .unwrap();
        let pre = PrecomputableTransaction::new(signed_transfer(1001));
        db.push_transaction(&pre, skip).unwrap();
        let block = generate(&mut db, skip | Database::SKIP_BLOCK_SIZE_CHECK);
        assert!(block.transactions.is_empty());
        // It stays pending (and therefore applied in the pending session),
        // so it is re-applied after the block is pushed.
        assert_eq!(db.pending_tx.len(), 1);
        assert_eq!(db.pending_tx[0].precomputable.id().unwrap(), pre.id().unwrap());
    }
}

/// The C++ `rejected_predicate_map` as exception data: for each authority, the
/// rejecting predicate result (or the exception that building it raised).
fn rejected_predicates_to_variant(
    rejected: &crate::db_getter::RejectedPredicateMap,
) -> fc_base::variant::Variant {
    use crate::db_getter::RejectedPredicate;
    use fc_base::variant::{ToVariant, Variant};

    Variant::Array(
        rejected
            .iter()
            .map(|(id, rejected)| {
                // `static_variant<predicate_result, fc::exception>`: the
                // alternative tag, then the value.
                let value = match rejected {
                    RejectedPredicate::Predicate(result) => Variant::Array(vec![
                        Variant::Int64(0),
                        result.to_variant(200).unwrap_or(Variant::Null),
                    ]),
                    RejectedPredicate::Exception(error) => Variant::Array(vec![
                        Variant::Int64(1),
                        Variant::String(error.to_string()),
                    ]),
                };
                Variant::Array(vec![
                    Variant::String(id.to_object_id().to_string()),
                    value,
                ])
            })
            .collect(),
    )
}
