//! Governance objects: committee members, witnesses, the witness schedule,
//! workers and the budget record.
//!
//! Ported from `committee_member_object.hpp`, `witness_object.hpp`,
//! `witness_schedule_object.hpp`, `worker_object.hpp` and
//! `budget_record_object.hpp`, with their reflection in `small_objects.cpp`.

use chain_types::impl_ids::{BudgetRecordKind, WitnessScheduleKind};
use protocol::types::ids::{CommitteeMemberKind, WitnessKind};
use protocol::auth::compat::PublicKey;
use protocol::auth::vote::{VoteIdType, VoteType};
use protocol::types::ids::{AccountId, VestingBalanceId, WitnessId, WorkerKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;

crate::chain_object! {
    /// `committee_member_object`: a committee member account.
    pub struct CommitteeMemberObject: CommitteeMemberKind {
        committee_member_account: AccountId,
        vote_id: VoteIdType,
        total_votes: u64 = 0,
        url: String,
    }
}

crate::index_spec!(ByCommitteeAccount for CommitteeMemberObject: AccountId, OrderedUnique, "by_account", |o| o.committee_member_account);
crate::index_spec!(ByCommitteeVoteId for CommitteeMemberObject: VoteIdType, OrderedUnique, "by_vote_id", |o| o.vote_id);

crate::prelude::multi_index! {
    /// `committee_member_multi_index_type`.
    pub struct CommitteeMemberIndices for CommitteeMemberObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_unique<AccountId> = ByCommitteeAccount,
        by_vote_id: ordered_unique<VoteIdType> = ByCommitteeVoteId,
    }
}

/// `committee_member_index`.
db_core::concrete_generic_index!(CommitteeMemberIndex, CommitteeMemberObject, CommitteeMemberIndices);

crate::chain_object! {
    /// `witness_object`: a block-producing account.
    pub struct WitnessObject: WitnessKind {
        witness_account: AccountId,
        last_aslot: u64 = 0,
        signing_key: PublicKey,
        pay_vb: Option<VestingBalanceId>,
        vote_id: VoteIdType = VoteIdType::with_type(VoteType::Witness, 0),
        total_votes: u64 = 0,
        url: String,
        total_missed: i64 = 0,
        last_confirmed_block_num: u32 = 0,
    }
}

crate::index_spec!(ByWitnessAccount for WitnessObject: AccountId, OrderedUnique, "by_account", |o| o.witness_account);
crate::index_spec!(ByWitnessVoteId for WitnessObject: VoteIdType, OrderedUnique, "by_vote_id", |o| o.vote_id);

crate::prelude::multi_index! {
    /// `witness_multi_index_type`.
    pub struct WitnessIndices for WitnessObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_unique<AccountId> = ByWitnessAccount,
        by_vote_id: ordered_unique<VoteIdType> = ByWitnessVoteId,
    }
}

/// `witness_index`.
db_core::concrete_generic_index!(WitnessIndex, WitnessObject, WitnessIndices);

crate::chain_object! {
    /// `witness_schedule_object`: the shuffled witness order.
    pub struct WitnessScheduleObject: WitnessScheduleKind {
        current_shuffled_witnesses: Vec<WitnessId>,
    }
}

crate::chain_struct! {
    /// `budget_record`: one maintenance interval's budget accounting.
    pub struct BudgetRecord {
        time_since_last_budget: u64 = 0,
        from_initial_reserve: ShareType = 0,
        from_accumulated_fees: ShareType = 0,
        from_unused_witness_budget: ShareType = 0,
        requested_witness_budget: ShareType = 0,
        total_budget: ShareType = 0,
        witness_budget: ShareType = 0,
        worker_budget: ShareType = 0,
        leftover_worker_funds: ShareType = 0,
        supply_delta: ShareType = 0,
        max_supply: ShareType,
        current_supply: ShareType,
    }
}

crate::chain_object! {
    /// `budget_record_object`: a budget record with its time.
    pub struct BudgetRecordObject: BudgetRecordKind {
        time: TimePointSec,
        record: BudgetRecord,
    }
}

crate::prelude::multi_index! {
    /// The `by_id` index of budget records.
    pub struct BudgetRecordIndices for BudgetRecordObject {
        by_id: ordered_unique<ObjectIdType> = ById,
    }
}

/// The budget-record index.
db_core::concrete_generic_index!(BudgetRecordIndex, BudgetRecordObject, BudgetRecordIndices);

crate::chain_struct! {
    eq
    /// `refund_worker_type`: pay goes back to the reserve.
    pub struct RefundWorkerType {
        total_burned: ShareType,
    }
}

crate::chain_struct! {
    eq
    /// `vesting_balance_worker_type`: pay goes into a vesting balance.
    pub struct VestingBalanceWorkerType {
        balance: VestingBalanceId,
    }
}

crate::chain_struct! {
    eq
    /// `burn_worker_type`: pay is destroyed.
    pub struct BurnWorkerType {
        total_burned: ShareType,
    }
}

protocol::impl_static_variant!(WorkerType, Refund {
    Refund => 0 => RefundWorkerType,
    VestingBalance => 1 => VestingBalanceWorkerType,
    Burn => 2 => BurnWorkerType,
});

crate::chain_object! {
    /// `worker_object`: a worker proposal.
    pub struct WorkerObject: WorkerKind {
        worker_account: AccountId,
        work_begin_date: TimePointSec,
        work_end_date: TimePointSec,
        daily_pay: ShareType,
        worker: WorkerType,
        vote_for: VoteIdType,
        vote_against: VoteIdType,
        total_votes_for: u64 = 0,
        total_votes_against: u64 = 0,
        name: String,
        url: String,
    }
}

impl WorkerObject {
    /// `is_active(now)`.
    pub fn is_active(&self, now: TimePointSec) -> bool {
        now >= self.work_begin_date && now <= self.work_end_date
    }

    /// `approving_stake()`: for votes minus against votes.
    pub fn approving_stake(&self) -> ShareType {
        (self.total_votes_for as i64).wrapping_sub(self.total_votes_against as i64)
    }
}

crate::index_spec!(ByWorkerAccount for WorkerObject: AccountId, OrderedNonUnique, "by_account", |o| o.worker_account);
crate::index_spec!(ByWorkerVoteFor for WorkerObject: VoteIdType, OrderedUnique, "by_vote_for", |o| o.vote_for);
crate::index_spec!(ByWorkerVoteAgainst for WorkerObject: VoteIdType, OrderedUnique, "by_vote_against", |o| o.vote_against);
crate::index_spec!(ByWorkerEndDate for WorkerObject: TimePointSec, OrderedNonUnique, "by_end_date", |o| o.work_end_date);

crate::prelude::multi_index! {
    /// `worker_object_multi_index_type`.
    pub struct WorkerIndices for WorkerObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_non_unique<AccountId> = ByWorkerAccount,
        by_vote_for: ordered_unique<VoteIdType> = ByWorkerVoteFor,
        by_vote_against: ordered_unique<VoteIdType> = ByWorkerVoteAgainst,
        by_end_date: ordered_non_unique<TimePointSec> = ByWorkerEndDate,
    }
}

/// `worker_index`.
db_core::concrete_generic_index!(WorkerIndex, WorkerObject, WorkerIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn committee_member_indices() {
        let mut indices = CommitteeMemberIndices::new();
        let mut object = CommitteeMemberObject::default();
        object.committee_member_account = AccountId::new(3).unwrap();
        object.vote_id = VoteIdType::with_type(VoteType::Committee, 3);
        let id = indices.insert_object(object).unwrap();
        assert_eq!(indices.by_account.find(&AccountId::new(3).unwrap()), Some(&id));
        assert_eq!(
            indices.by_vote_id.find(&VoteIdType::with_type(VoteType::Committee, 3)),
            Some(&id)
        );

        let mut duplicate = CommitteeMemberObject::default();
        duplicate.base.id = ObjectIdType::new(1, 5, 1).unwrap();
        duplicate.committee_member_account = AccountId::new(3).unwrap();
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
    }

    #[test]
    fn witness_default_vote_id_is_a_witness_vote() {
        let witness = WitnessObject::default();
        assert_eq!(witness.vote_id.type_(), VoteType::Witness.value());
        assert_eq!(witness.base.id.to_string(), "1.6.0");

        let mut indices = WitnessIndices::new();
        let id = indices.insert_object(witness.clone()).unwrap();
        assert_eq!(indices.by_vote_id.find(&witness.vote_id), Some(&id));
        assert_eq!(
            indices.by_account.find(&witness.witness_account),
            Some(&id)
        );
    }

    #[test]
    fn worker_indices_and_helpers() {
        let mut indices = WorkerIndices::new();
        let mut worker = WorkerObject::default();
        worker.worker_account = AccountId::new(1).unwrap();
        worker.vote_for = VoteIdType::with_type(VoteType::Worker, 1);
        worker.vote_against = VoteIdType::with_type(VoteType::Worker, 2);
        worker.work_begin_date = TimePointSec::new(10);
        worker.work_end_date = TimePointSec::new(20);
        worker.total_votes_for = 100;
        worker.total_votes_against = 40;
        assert_eq!(worker.approving_stake(), 60);
        assert!(worker.is_active(TimePointSec::new(15)));
        assert!(!worker.is_active(TimePointSec::new(25)));

        let id = indices.insert_object(worker.clone()).unwrap();
        assert_eq!(indices.by_account.find(&AccountId::new(1).unwrap()).map(|ids| ids[0]), Some(id));
        assert_eq!(indices.by_vote_for.find(&worker.vote_for), Some(&id));
        assert_eq!(indices.by_vote_against.find(&worker.vote_against), Some(&id));
        assert_eq!(indices.by_end_date.find(&TimePointSec::new(20)).map(|ids| ids[0]), Some(id));

        // Two workers may share an account (non-unique).
        let mut other = WorkerObject::default();
        other.base.id = ObjectIdType::new(1, 14, 1).unwrap();
        other.worker_account = AccountId::new(1).unwrap();
        other.vote_for = VoteIdType::with_type(VoteType::Worker, 3);
        other.vote_against = VoteIdType::with_type(VoteType::Worker, 4);
        indices.insert_object(other).unwrap();
        assert_eq!(indices.by_account.find(&AccountId::new(1).unwrap()).unwrap().len(), 2);
    }

    #[test]
    fn worker_type_is_a_static_variant() {
        let value = WorkerType::Burn(BurnWorkerType { total_burned: 5 });
        assert_eq!(value.which(), 2);
        let bytes = pack(&value).unwrap();
        assert_eq!(bytes[0], 2);
        assert_eq!(unpack::<WorkerType>(&bytes).unwrap(), value);
        let variant = value.to_variant(4).unwrap();
        assert_eq!(WorkerType::from_variant(&variant, 4).unwrap(), value);
    }

    #[test]
    fn budget_record_round_trips() {
        let mut record = BudgetRecord::default();
        record.time_since_last_budget = 3600;
        record.max_supply = 1_000;
        record.current_supply = 500;
        let bytes = pack(&record).unwrap();
        assert_eq!(unpack::<BudgetRecord>(&bytes).unwrap(), record);
        let variant = record.to_variant(5).unwrap();
        assert_eq!(BudgetRecord::from_variant(&variant, 5).unwrap(), record);

        let mut object = BudgetRecordObject::default();
        object.record = record;
        object.time = TimePointSec::new(1);
        assert_eq!(object.base.id.to_string(), "2.13.0");
        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<BudgetRecordObject>(&bytes).unwrap(), object);
    }

    #[test]
    fn witness_schedule_round_trips() {
        let mut object = WitnessScheduleObject::default();
        object.current_shuffled_witnesses.push(WitnessId::new(2).unwrap());
        assert_eq!(object.base.id.to_string(), "2.12.0");
        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<WitnessScheduleObject>(&bytes).unwrap(), object);
    }
}

db_core::concrete_simple_index!(WitnessScheduleSimpleIndex, WitnessScheduleObject);

db_core::concrete_simple_index!(BudgetRecordSimpleIndex, BudgetRecordObject);
