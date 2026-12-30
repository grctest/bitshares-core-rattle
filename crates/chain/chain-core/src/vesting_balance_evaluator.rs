//! Vesting balance evaluators, port of
//! `libraries/chain/vesting_balance_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::vesting::{
    VestingBalanceCreateOperation, VestingBalanceWithdrawOperation, VestingPolicyInitializer,
};

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::hardfork_core_973_time;
use crate::helpers::{TimePointSec, Uint128};
use crate::vesting::{
    CddVestingPolicy, InstantVestingPolicy, LinearVestingPolicy, VestingBalanceObject,
    VestingPolicy,
};

crate::chain_op_fee_safe!(VestingBalanceCreateOperation, 32, protocol::ops::vesting::VestingBalanceCreateFeeParams);

crate::chain_op_fee_safe!(VestingBalanceWithdrawOperation, 33, protocol::ops::vesting::VestingBalanceWithdrawFeeParams);

/// `init_policy_visitor`: the policy an initializer describes.
fn init_policy(
    initializer: &VestingPolicyInitializer,
    begin_balance: crate::helpers::ShareType,
    now: TimePointSec,
) -> VestingPolicy {
    match initializer {
        VestingPolicyInitializer::Linear(initializer) => {
            VestingPolicy::Linear(LinearVestingPolicy {
                begin_timestamp: initializer.begin_timestamp,
                vesting_cliff_seconds: initializer.vesting_cliff_seconds,
                vesting_duration_seconds: initializer.vesting_duration_seconds,
                begin_balance,
            })
        }
        VestingPolicyInitializer::Cdd(initializer) => VestingPolicy::Cdd(CddVestingPolicy {
            vesting_seconds: initializer.vesting_seconds,
            start_claim: initializer.start_claim,
            coin_seconds_earned: Uint128::default(),
            coin_seconds_earned_last_update: now,
        }),
        VestingPolicyInitializer::Instant(_) => VestingPolicy::Instant(InstantVestingPolicy {}),
    }
}

/// The `OperationEvaluator` of `vesting_balance_create_evaluator`.
pub struct VestingBalanceCreateEvaluator;

impl OperationEvaluator for VestingBalanceCreateEvaluator {
    fn operation_type(&self) -> u64 {
        32 // vesting_balance_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::VestingBalanceCreate(op) = op else {
            return Err(ChainError::Chain(
                "vesting_balance_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let creator_account = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        let owner_account = db.get::<AccountObject>(op.owner.to_object_id())?;
        let asset_obj = db.get::<AssetObject>(op.amount.asset_id.to_object_id())?;

        if asset_obj.is_transfer_restricted() {
            return Err(ChainError::assert(
                "Asset has transfer_restricted flag enabled",
            ));
        }
        if db.head_block_time() >= hardfork_core_973_time() {
            if !is_authorized_asset(db, creator_account, asset_obj) {
                return Err(ChainError::Chain(
                    "The creator account is not allowed to transact the asset".to_string(),
                ));
            }
            if !is_authorized_asset(db, owner_account, asset_obj) {
                return Err(ChainError::Chain(
                    "The owner account is not allowed to transact the asset".to_string(),
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let now = db.head_block_time();
        db.adjust_balance(
            op.creator,
            op.amount.checked_neg().map_err(ChainError::Exception)?,
        )?;

        let owner = op.owner;
        let amount = op.amount;
        let policy = init_policy(&op.policy, op.amount.amount.get(), now);
        let id = db.create::<VestingBalanceObject, _>(|object| {
            object.owner = owner;
            object.balance = amount;
            object.policy = policy;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `vesting_balance_withdraw_evaluator`.
pub struct VestingBalanceWithdrawEvaluator;

impl OperationEvaluator for VestingBalanceWithdrawEvaluator {
    fn operation_type(&self) -> u64 {
        33 // vesting_balance_withdraw
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::VestingBalanceWithdraw(op) = op else {
            return Err(ChainError::Chain(
                "vesting_balance_withdraw evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        let id = op.vesting_balance.to_object_id();
        let vbo = db.get::<VestingBalanceObject>(id)?;
        if op.owner != vbo.owner {
            return Err(ChainError::assert(format!(
                "owner mismatch: {} != {}",
                op.owner, vbo.owner
            )));
        }
        if !vbo.is_withdraw_allowed(now, &op.amount) {
            return Err(ChainError::assert("withdrawal is not allowed"));
        }
        // is_withdraw_allowed should fail before this check is reached.
        assert!(op
            .amount
            .checked_le(&vbo.balance)
            .expect("asset ids match"));

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let amount = op.amount;
        db.modify::<VestingBalanceObject, _>(id, |vbo| {
            vbo.withdraw(now, &amount);
        })?;
        db.adjust_balance(op.owner, amount)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::asset::asset::Asset;
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, LinearVestingPolicyInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId, VestingBalanceId};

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
            .create::<AccountObject, _>(|object| object.name = "alice".to_string())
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

    #[test]
    fn create_linear_and_withdraw() {
        let (mut db, alice) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let op = VestingBalanceCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            creator: alice,
            owner: alice,
            amount: Asset::new(100, AssetId::default()),
            policy: VestingPolicyInitializer::Linear(LinearVestingPolicyInitializer {
                begin_timestamp: TimePointSec::new(0),
                vesting_cliff_seconds: 0,
                vesting_duration_seconds: 10,
            }),
        };
        let mut state = eval_state();
        let result = VestingBalanceCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::VestingBalanceCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let balance = db.get::<VestingBalanceObject>(id).unwrap();
        assert_eq!(balance.balance, Asset::new(100, AssetId::default()));
        assert!(matches!(balance.policy, VestingPolicy::Linear(_)));

        // At t=10 the whole linear balance has vested (begin 0 + duration 10).
        db.modify::<DynamicGlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 1, 0).unwrap(),
            |dynamic| dynamic.time = TimePointSec::new(10),
        )
        .unwrap();
        let withdraw = VestingBalanceWithdrawOperation {
            fee: Asset::new(0, AssetId::default()),
            vesting_balance: VestingBalanceId::from_object_id(id).unwrap(),
            owner: alice,
            amount: Asset::new(100, AssetId::default()),
        };
        let mut state = eval_state();
        VestingBalanceWithdrawEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::VestingBalanceWithdraw(withdraw),
                true,
            )
            .unwrap();
        assert_eq!(
            db.get_balance(alice, AssetId::default()).unwrap(),
            Asset::new(100, AssetId::default())
        );
    }

    #[test]
    fn withdraw_rejects_an_early_claim() {
        let (mut db, alice) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let op = VestingBalanceCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            creator: alice,
            owner: alice,
            amount: Asset::new(100, AssetId::default()),
            policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
                start_claim: TimePointSec::new(100),
                vesting_seconds: 100,
            }),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = VestingBalanceCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::VestingBalanceCreate(op), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let withdraw = VestingBalanceWithdrawOperation {
            fee: Asset::new(0, AssetId::default()),
            vesting_balance: VestingBalanceId::from_object_id(id).unwrap(),
            owner: alice,
            amount: Asset::new(10, AssetId::default()),
        };
        let mut state = eval_state();
        assert!(VestingBalanceWithdrawEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::VestingBalanceWithdraw(withdraw),
                true
            )
            .is_err());
    }
}
