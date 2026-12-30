//! Worker evaluator, port of `libraries/chain/worker_evaluator.cpp`.
//!
//! A worker proposal gets a vote-for and a vote-against id from the global
//! property's vote-id counter, and, for a vesting-balance worker, a vesting
//! balance object owned by the worker account. The `pay_worker` methods of the
//! worker types live with the maintenance code (`db_maint`), which calls them.

use protocol::auth::vote::{VoteIdType, VoteType};
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::governance::{WorkerCreateOperation, WorkerInitializer};
use protocol::types::ids::VestingBalanceId;

use crate::account::AccountObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::global::GlobalPropertyObject;
use crate::governance::{
    BurnWorkerType, RefundWorkerType, VestingBalanceWorkerType, WorkerObject, WorkerType,
};
use crate::helpers::{TimePointSec, Uint128};
use crate::vesting::{CddVestingPolicy, VestingBalanceObject, VestingPolicy};

crate::chain_op_fee_safe!(WorkerCreateOperation, 34, protocol::ops::governance::WorkerCreateFeeParams);

/// The `OperationEvaluator` of `worker_create_evaluator`.
pub struct WorkerCreateEvaluator;

/// `worker_init_visitor`: fill the worker's variant and, for a vesting
/// balance worker, create its balance object.
fn init_worker(
    db: &mut Database,
    worker_id: protocol::types::object_id::ObjectIdType,
    worker_account: protocol::types::ids::AccountId,
    initializer: &WorkerInitializer,
) -> Result<(), ChainError> {
    match initializer {
        WorkerInitializer::Refund(_) => {
            let worker_type = WorkerType::Refund(RefundWorkerType::default());
            db.modify::<WorkerObject, _>(worker_id, |worker| worker.worker = worker_type)?;
        }
        WorkerInitializer::VestingBalance(initializer) => {
            let now = db.head_block_time();
            // fc::days(n).to_seconds() truncates into the u32 member.
            let vesting_seconds =
                (u64::from(initializer.pay_vesting_period_days) * 86_400) as u32;
            let balance = db.create::<VestingBalanceObject, _>(|balance| {
                balance.owner = worker_account;
                balance.balance = protocol::asset::asset::Asset::default();
                balance.balance_type = crate::vesting::VestingBalanceType::Worker;
                balance.policy = VestingPolicy::Cdd(CddVestingPolicy {
                    vesting_seconds,
                    start_claim: TimePointSec::default(),
                    coin_seconds_earned: Uint128::default(),
                    coin_seconds_earned_last_update: now,
                });
            })?;
            let balance = VestingBalanceId::from_object_id(balance)
                .expect("a vesting balance id fits");
            let worker_type = WorkerType::VestingBalance(VestingBalanceWorkerType { balance });
            db.modify::<WorkerObject, _>(worker_id, |worker| worker.worker = worker_type)?;
        }
        WorkerInitializer::Burn(_) => {
            let worker_type = WorkerType::Burn(BurnWorkerType::default());
            db.modify::<WorkerObject, _>(worker_id, |worker| worker.worker = worker_type)?;
        }
    }
    Ok(())
}

impl OperationEvaluator for WorkerCreateEvaluator {
    fn operation_type(&self) -> u64 {
        34 // worker_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WorkerCreate(op) = op else {
            return Err(ChainError::Chain(
                "worker_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let owner = db.get::<AccountObject>(op.owner.to_object_id())?;
        if !owner.is_lifetime_member() {
            return Err(ChainError::assert("not a lifetime member"));
        }
        if op.work_begin_date < db.head_block_time() {
            return Err(ChainError::assert(
                "work_begin_date must not be in the past",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let global_id = GlobalPropertyObject::default().base.id;
        let mut for_id = VoteIdType::default();
        let mut against_id = VoteIdType::default();
        db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            for_id = VoteIdType::with_type(VoteType::Worker, global.next_available_vote_id);
            global.next_available_vote_id += 1;
            against_id = VoteIdType::with_type(VoteType::Worker, global.next_available_vote_id);
            global.next_available_vote_id += 1;
        })?;

        let owner = op.owner;
        let daily_pay = op.daily_pay.get();
        let work_begin_date = op.work_begin_date;
        let work_end_date = op.work_end_date;
        let name = op.name.clone();
        let url = op.url.clone();
        let id = db.create::<WorkerObject, _>(|worker| {
            worker.worker_account = owner;
            worker.daily_pay = daily_pay;
            worker.work_begin_date = work_begin_date;
            worker.work_end_date = work_end_date;
            worker.name = name;
            worker.url = url;
            worker.vote_for = for_id;
            worker.vote_against = against_id;
        })?;
        init_worker(db, id, op.owner, &op.initializer)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::DynamicGlobalPropertyObject;
    use protocol::asset::asset::Asset;
    use protocol::ops::governance::{
        BurnWorkerInitializer, RefundWorkerInitializer, VestingBalanceWorkerInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId};

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(10);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<AccountObject, _>(|object| {
                object.name = "worker".to_string();
                object.membership_expiration_date = TimePointSec::new(u32::MAX);
            })
            .unwrap();
        let account_id = AccountId::from_object_id(account).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
        })
        .unwrap();
        let stats_id =
            chain_types::impl_ids::AccountStatisticsId::new(account_id.instance).unwrap();
        db.modify::<AccountObject, _>(account, |object| {
            object.statistics = stats_id;
        })
        .unwrap();
        (db, account_id)
    }

    fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    fn create_op(owner: AccountId, initializer: WorkerInitializer) -> WorkerCreateOperation {
        WorkerCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            owner,
            work_begin_date: TimePointSec::new(20),
            work_end_date: TimePointSec::new(100),
            daily_pay: 7.into(),
            name: "w".to_string(),
            url: String::new(),
            initializer,
        }
    }

    #[test]
    fn create_refund_worker_takes_two_vote_ids() {
        let (mut db, alice) = fixture();
        let op = create_op(alice, WorkerInitializer::Refund(RefundWorkerInitializer {}));
        let mut state = eval_state();
        let result = WorkerCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::WorkerCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let worker = db.get::<WorkerObject>(id).unwrap();
        assert!(matches!(worker.worker, WorkerType::Refund(_)));
        assert_eq!(db.get_global_properties().next_available_vote_id, 2);
    }

    #[test]
    fn create_vesting_worker_makes_a_balance() {
        let (mut db, alice) = fixture();
        let op = create_op(
            alice,
            WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
                pay_vesting_period_days: 2,
            }),
        );
        let mut state = eval_state();
        let result = WorkerCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::WorkerCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let worker = db.get::<WorkerObject>(id).unwrap();
        let WorkerType::VestingBalance(vesting) = &worker.worker else {
            panic!("expected a vesting worker");
        };
        let balance = db
            .get::<VestingBalanceObject>(vesting.balance.to_object_id())
            .unwrap();
        assert_eq!(balance.owner, alice);
        let VestingPolicy::Cdd(policy) = &balance.policy else {
            panic!("expected a cdd policy");
        };
        assert_eq!(policy.vesting_seconds, 2 * 86_400);
    }

    #[test]
    fn create_rejects_a_past_begin_date() {
        let (mut db, alice) = fixture();
        let mut op = create_op(alice, WorkerInitializer::Burn(BurnWorkerInitializer {}));
        op.work_begin_date = TimePointSec::new(5);
        let mut state = eval_state();
        assert!(matches!(
            WorkerCreateEvaluator.evaluate(
                &mut db,
                &mut state,
                &Operation::WorkerCreate(op),
                true
            ),
            Err(ChainError::Chain(_))
        ));
    }
}
