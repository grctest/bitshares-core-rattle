//! History objects: block summaries, operation history, account history and
//! transaction history.
//!
//! Ported from `block_summary_object.hpp`, `operation_history_object.hpp` and
//! `transaction_history_object.hpp` with their reflection in
//! `small_objects.cpp`.

use std::cmp::Reverse;

use chain_types::impl_ids::{
    AccountHistoryKind, BlockSummaryKind, TransactionHistoryKind,
};
use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;
use protocol::types::hash_types::{BlockIdType, TransactionIdType};
use chain_types::impl_ids::AccountHistoryId;
use protocol::types::ids::{
    AccountId, OperationHistoryId, OperationHistoryKind,
};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::TimePointSec;
use crate::prelude::*;

crate::chain_object! {
    /// `block_summary_object`: minimal information about a past block for TaPOS.
    pub struct BlockSummaryObject: BlockSummaryKind {
        block_id: BlockIdType,
    }
}

crate::prelude::multi_index! {
    /// The single `by_id` index that the database declares for block summaries.
    pub struct BlockSummaryIndices for BlockSummaryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
    }
}

/// The block-summary index; the C++ database uses a plain `generic_index`.
db_core::concrete_generic_index!(BlockSummaryIndex, BlockSummaryObject, BlockSummaryIndices);

crate::chain_object! {
    /// `operation_history_object`: one logical operation on chain state.
    pub struct OperationHistoryObject: OperationHistoryKind {
        op: Operation,
        result: OperationResult,
        block_num: u32 = 0,
        trx_in_block: u16 = 0,
        op_in_trx: u16 = 0,
        virtual_op: u32 = 0,
        is_virtual: bool = false,
        block_time: TimePointSec,
    }
}

impl OperationHistoryObject {
    /// `operation_history_object(const operation& o)`.
    pub fn new(op: Operation) -> Self {
        OperationHistoryObject {
            op,
            ..OperationHistoryObject::default()
        }
    }

    /// The constructor that fills the block position and time.
    #[allow(clippy::too_many_arguments)]
    pub fn with_details(
        op: Operation,
        block_num: u32,
        trx_in_block: u16,
        op_in_trx: u16,
        virtual_op: u32,
        is_virtual: bool,
        block_time: TimePointSec,
    ) -> Self {
        OperationHistoryObject {
            op,
            block_num,
            trx_in_block,
            op_in_trx,
            virtual_op,
            is_virtual,
            block_time,
            ..OperationHistoryObject::default()
        }
    }
}

/// The composite key of `by_block`: block, transaction, operation, virtual op.
pub type OperationBlockKey = (u32, u16, u16, u32);

/// The composite key of `by_time`: newest first, then newest id first.
pub type OperationTimeKey = (Reverse<TimePointSec>, Reverse<ObjectIdType>);

crate::index_spec!(
    ByOperationBlock for OperationHistoryObject: OperationBlockKey,
    OrderedUnique,
    "by_block",
    |o| (o.block_num, o.trx_in_block, o.op_in_trx, o.virtual_op)
);

crate::index_spec!(
    ByOperationTime for OperationHistoryObject: OperationTimeKey,
    OrderedUnique,
    "by_time",
    |o| (Reverse(o.block_time), Reverse(o.base.id))
);

crate::prelude::multi_index! {
    /// `operation_history_mlti_idx_type`.
    pub struct OperationHistoryIndices for OperationHistoryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_block: ordered_unique<OperationBlockKey> = ByOperationBlock,
        by_time: ordered_unique<OperationTimeKey> = ByOperationTime,
    }
}

/// `operation_history_index`.
db_core::concrete_generic_index!(OperationHistoryIndex, OperationHistoryObject, OperationHistoryIndices);

crate::chain_object! {
    /// `account_history_object`: a node in one account's operation list.
    pub struct AccountHistoryObject: AccountHistoryKind {
        account: AccountId,
        operation_id: OperationHistoryId,
        sequence: u64 = 0,
        next: AccountHistoryId,
    }
}

/// The composite key of `by_seq`.
pub type AccountHistorySeqKey = (AccountId, u64);

/// The composite key of `by_op`: account ascending, operation id descending.
pub type AccountHistoryOpKey = (AccountId, Reverse<OperationHistoryId>);

crate::index_spec!(
    ByAccountSequence for AccountHistoryObject: AccountHistorySeqKey,
    OrderedUnique,
    "by_seq",
    |o| (o.account, o.sequence)
);

crate::index_spec!(
    ByAccountOperation for AccountHistoryObject: AccountHistoryOpKey,
    OrderedUnique,
    "by_op",
    |o| (o.account, Reverse(o.operation_id))
);

crate::index_spec!(
    ByOperationId for AccountHistoryObject: OperationHistoryId,
    OrderedNonUnique,
    "by_opid",
    |o| o.operation_id
);

crate::prelude::multi_index! {
    /// `account_history_multi_idx_type`.
    pub struct AccountHistoryIndices for AccountHistoryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_seq: ordered_unique<AccountHistorySeqKey> = ByAccountSequence,
        by_op: ordered_unique<AccountHistoryOpKey> = ByAccountOperation,
        by_opid: ordered_non_unique<OperationHistoryId> = ByOperationId,
    }
}

/// `account_history_index`.
db_core::concrete_generic_index!(AccountHistoryIndex, AccountHistoryObject, AccountHistoryIndices);

crate::chain_object! {
    no_eq
    /// `transaction_history_object`: a transaction in a block, for duplicate
    /// detection.
    pub struct TransactionHistoryObject: TransactionHistoryKind {
        trx: SignedTransaction,
        trx_id: TransactionIdType,
    }
}

impl TransactionHistoryObject {
    /// `get_expiration()`.
    pub fn get_expiration(&self) -> TimePointSec {
        self.trx.transaction.expiration
    }
}

crate::index_spec!(
    ByTransactionId for TransactionHistoryObject: TransactionIdType,
    HashedUnique,
    "by_trx_id",
    |o| o.trx_id
);

crate::index_spec!(
    ByTransactionExpiration for TransactionHistoryObject: TimePointSec,
    OrderedNonUnique,
    "by_expiration",
    |o| o.get_expiration()
);

crate::prelude::multi_index! {
    /// `transaction_multi_index_type`.
    pub struct TransactionHistoryIndices for TransactionHistoryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_trx_id: hashed_unique<TransactionIdType> = ByTransactionId,
        by_expiration: ordered_non_unique<TimePointSec> = ByTransactionExpiration,
    }
}

/// `transaction_index`.
db_core::concrete_generic_index!(TransactionHistoryIndex, TransactionHistoryObject, TransactionHistoryIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn block_summary_has_the_implementation_id() {
        let object = BlockSummaryObject::default();
        assert_eq!(object.base.id.to_string(), "2.8.0");
    }

    #[test]
    fn operation_history_round_trips_and_orders() {
        let mut object = OperationHistoryObject::default();
        object.base.id = ObjectIdType::new(1, 11, 4).unwrap();
        object.block_num = 10;
        object.trx_in_block = 2;
        object.op_in_trx = 1;
        object.virtual_op = 3;
        object.block_time = TimePointSec::new(100);

        let bytes = pack(&object).unwrap();
        let back: OperationHistoryObject = unpack(&bytes).unwrap();
        assert_eq!(back, object);

        let variant = object.to_variant(20).unwrap();
        let restored: OperationHistoryObject = FromVariant::from_variant(&variant, 20).unwrap();
        assert_eq!(restored, object);

        // by_block is unique over the four counters.
        let mut indices = OperationHistoryIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(
            indices
                .by_block
                .find(&(10, 2, 1, 3))
                .copied(),
            Some(id)
        );
        let mut duplicate = object.clone();
        duplicate.base.id = ObjectIdType::new(1, 11, 5).unwrap();
        assert!(indices.insert_object(duplicate).is_err());

        // by_time iterates newest time first, then newest id first.
        let mut second = object.clone();
        second.base.id = ObjectIdType::new(1, 11, 5).unwrap();
        second.block_time = TimePointSec::new(101);
        second.block_num = 11;
        let second_id = indices.insert_object(second).unwrap();
        let order: Vec<_> = indices.by_time.keys().copied().collect();
        assert_eq!(order, vec![
            (Reverse(TimePointSec::new(101)), Reverse(second_id)),
            (Reverse(TimePointSec::new(100)), Reverse(id)),
        ]);
    }

    #[test]
    fn account_history_indices_follow_the_composite_keys() {
        let mut indices = AccountHistoryIndices::new();
        let account = AccountId::new(1).unwrap();
        let op_a = OperationHistoryId::new(2).unwrap();
        let op_b = OperationHistoryId::new(3).unwrap();

        let mut first = AccountHistoryObject::default();
        first.account = account;
        first.operation_id = op_a;
        first.sequence = 1;
        let first_id = indices.insert_object(first).unwrap();

        let mut second = AccountHistoryObject::default();
        second.base.id = ObjectIdType::new(2, 9, 1).unwrap();
        second.account = account;
        second.operation_id = op_b;
        second.sequence = 2;
        let second_id = indices.insert_object(second).unwrap();

        assert_eq!(indices.by_seq.find(&(account, 1)), Some(&first_id));
        // by_op orders the operation ids descending.
        let keys: Vec<_> = indices.by_op.keys().copied().collect();
        assert_eq!(keys, vec![
            (account, Reverse(op_b)),
            (account, Reverse(op_a)),
        ]);
        // by_opid is non-unique and holds both.
        assert_eq!(indices.by_opid.find(&op_a).map(|v| v.to_vec()), Some(vec![first_id]));
        assert_eq!(indices.by_opid.find(&op_b).map(|v| v.to_vec()), Some(vec![second_id]));

        // by_seq is unique.
        let mut duplicate = AccountHistoryObject::default();
        duplicate.base.id = ObjectIdType::new(2, 9, 2).unwrap();
        duplicate.account = account;
        duplicate.sequence = 1;
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
    }

    #[test]
    fn transaction_history_hashed_index() {
        let mut indices = TransactionHistoryIndices::new();
        let object = TransactionHistoryObject::default();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(indices.by_trx_id.find(&object.trx_id), Some(&id));
        assert_eq!(
            indices.by_expiration.find(&object.get_expiration()).map(|ids| ids[0]),
            Some(id)
        );

        let mut duplicate = TransactionHistoryObject::default();
        duplicate.base.id = ObjectIdType::new(2, 7, 1).unwrap();
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
    }
}

db_core::concrete_simple_index!(BlockSummarySimpleIndex, BlockSummaryObject);
