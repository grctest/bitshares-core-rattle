//! Withdraw permission evaluators, port of
//! `libraries/chain/withdraw_permission_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::withdraw_permission::{
    WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    WithdrawPermissionDeleteOperation, WithdrawPermissionUpdateOperation,
};

use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::helpers::TimePointSec;
use crate::vesting::{add_seconds, seconds_between};
use crate::withdraw_permission::WithdrawPermissionObject;

crate::chain_op_fee_safe!(WithdrawPermissionCreateOperation, 25, protocol::ops::withdraw_permission::WithdrawPermissionCreateFeeParams);

crate::chain_op_fee_safe!(WithdrawPermissionUpdateOperation, 26, protocol::ops::withdraw_permission::WithdrawPermissionUpdateFeeParams);

crate::chain_op_fee_safe!(WithdrawPermissionClaimOperation, 27, protocol::ops::withdraw_permission::WithdrawPermissionClaimFeeParams);

crate::chain_op_fee_safe!(WithdrawPermissionDeleteOperation, 28, protocol::ops::withdraw_permission::WithdrawPermissionDeleteFeeParams);

/// The `OperationEvaluator` of `withdraw_permission_create_evaluator`.
pub struct WithdrawPermissionCreateEvaluator;

impl OperationEvaluator for WithdrawPermissionCreateEvaluator {
    fn operation_type(&self) -> u64 {
        25 // withdraw_permission_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WithdrawPermissionCreate(op) = op else {
            return Err(ChainError::Chain(
                "withdraw_permission_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        if db.find_object(op.withdraw_from_account.to_object_id()).is_none() {
            return Err(ChainError::assert("withdraw_from_account does not exist"));
        }
        if db.find_object(op.authorized_account.to_object_id()).is_none() {
            return Err(ChainError::assert("authorized_account does not exist"));
        }
        if db.find_object(op.withdrawal_limit.asset_id.to_object_id()).is_none() {
            return Err(ChainError::assert("withdrawal_limit asset does not exist"));
        }
        let head_time = db.head_block_time();
        if !(op.period_start_time > head_time) {
            return Err(ChainError::assert("period_start_time is not in the future"));
        }
        let periods = op.period_start_time.sec_since_epoch()
            .wrapping_add(op.periods_until_expiration.wrapping_mul(op.withdrawal_period_sec));
        if !(TimePointSec::new(periods) > head_time) {
            return Err(ChainError::assert("permission would expire before it starts"));
        }
        if op.withdrawal_period_sec < u32::from(db.get_global_properties().parameters.block_interval)
        {
            return Err(ChainError::assert(
                "withdrawal_period_sec is shorter than the block interval",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let expiration = TimePointSec::new(periods);
        let id = db.create::<WithdrawPermissionObject, _>(|permission| {
            permission.withdraw_from_account = op.withdraw_from_account;
            permission.authorized_account = op.authorized_account;
            permission.withdrawal_limit = op.withdrawal_limit;
            permission.withdrawal_period_sec = op.withdrawal_period_sec;
            permission.expiration = expiration;
            permission.period_start_time = op.period_start_time;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `withdraw_permission_claim_evaluator`.
pub struct WithdrawPermissionClaimEvaluator;

impl OperationEvaluator for WithdrawPermissionClaimEvaluator {
    fn operation_type(&self) -> u64 {
        27 // withdraw_permission_claim
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WithdrawPermissionClaim(op) = op else {
            return Err(ChainError::Chain(
                "withdraw_permission_claim evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let head_time = db.head_block_time();
        let permit_id = op.withdraw_permission.to_object_id();
        let permit = db.get::<WithdrawPermissionObject>(permit_id)?.clone();
        if !(permit.expiration > head_time) {
            return Err(ChainError::assert("permission has expired"));
        }
        if permit.authorized_account != op.withdraw_to_account {
            return Err(ChainError::assert("authorized account mismatch"));
        }
        if permit.withdraw_from_account != op.withdraw_from_account {
            return Err(ChainError::assert("withdraw from account mismatch"));
        }
        if !(permit.period_start_time <= head_time) {
            return Err(ChainError::assert("permission period has not started"));
        }
        if !(op
            .amount_to_withdraw
            .checked_le(&permit.available_this_period(head_time))
            .map_err(ChainError::Exception)?)
        {
            return Err(ChainError::assert(
                "amount to withdraw exceeds the amount available this period",
            ));
        }
        let balance = db.get_balance(op.withdraw_from_account, op.amount_to_withdraw.asset_id)?;
        if !(balance
            .checked_ge(&op.amount_to_withdraw)
            .map_err(ChainError::Exception)?)
        {
            return Err(ChainError::assert("insufficient balance"));
        }

        let asset = db.get::<AssetObject>(op.amount_to_withdraw.asset_id.to_object_id())?.clone();
        if asset.is_transfer_restricted() {
            if !(asset.issuer == permit.authorized_account
                || asset.issuer == permit.withdraw_from_account)
            {
                return Err(ChainError::Chain(format!(
                    "Asset {} '{}' has transfer_restricted flag enabled",
                    asset.base.id, asset.symbol
                )));
            }
        }

        let to = db.get::<crate::account::AccountObject>(permit.authorized_account.to_object_id())?;
        if !is_authorized_asset(db, to, &asset) {
            return Err(ChainError::Chain(format!(
                "Account {} is unauthorized to transact asset {} due to whitelist / blacklist",
                to.name, asset.symbol
            )));
        }
        let from = db.get::<crate::account::AccountObject>(op.withdraw_from_account.to_object_id())?;
        if !is_authorized_asset(db, from, &asset) {
            return Err(ChainError::Chain(format!(
                "Account {} is unauthorized to withdraw asset {} due to whitelist / blacklist",
                from.name, asset.symbol
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let amount = op.amount_to_withdraw;
        db.modify::<WithdrawPermissionObject, _>(permit_id, |permission| {
            let periods = seconds_between(head_time, permission.period_start_time) / i64::from(permission.withdrawal_period_sec);
            permission.period_start_time = add_seconds(
                permission.period_start_time,
                (periods * i64::from(permission.withdrawal_period_sec)) as u32,
            );
            if periods == 0 {
                permission.claimed_this_period += amount.amount.get();
            } else {
                permission.claimed_this_period = amount.amount.get();
            }
        })?;
        db.adjust_balance(
            op.withdraw_from_account,
            amount.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.adjust_balance(op.withdraw_to_account, amount)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `withdraw_permission_update_evaluator`.
pub struct WithdrawPermissionUpdateEvaluator;

impl OperationEvaluator for WithdrawPermissionUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        26 // withdraw_permission_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WithdrawPermissionUpdate(op) = op else {
            return Err(ChainError::Chain(
                "withdraw_permission_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let permit_id = op.permission_to_update.to_object_id();
        let permit = db.get::<WithdrawPermissionObject>(permit_id)?;
        if permit.authorized_account != op.authorized_account {
            return Err(ChainError::assert("authorized account mismatch"));
        }
        if permit.withdraw_from_account != op.withdraw_from_account {
            return Err(ChainError::assert("withdraw from account mismatch"));
        }
        if db.find_object(op.withdrawal_limit.asset_id.to_object_id()).is_none() {
            return Err(ChainError::assert("withdrawal_limit asset does not exist"));
        }
        let head_time = db.head_block_time();
        if !(op.period_start_time >= head_time) {
            return Err(ChainError::assert("period_start_time is in the past"));
        }
        let periods = op.period_start_time.sec_since_epoch()
            .wrapping_add(op.periods_until_expiration.wrapping_mul(op.withdrawal_period_sec));
        if !(TimePointSec::new(periods) > head_time) {
            return Err(ChainError::assert("permission would expire before it starts"));
        }
        if op.withdrawal_period_sec < u32::from(db.get_global_properties().parameters.block_interval)
        {
            return Err(ChainError::assert(
                "withdrawal_period_sec is shorter than the block interval",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.modify::<WithdrawPermissionObject, _>(permit_id, |permission| {
            permission.period_start_time = op.period_start_time;
            permission.expiration = TimePointSec::new(periods);
            permission.withdrawal_limit = op.withdrawal_limit;
            permission.withdrawal_period_sec = op.withdrawal_period_sec;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `withdraw_permission_delete_evaluator`.
pub struct WithdrawPermissionDeleteEvaluator;

impl OperationEvaluator for WithdrawPermissionDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        28 // withdraw_permission_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WithdrawPermissionDelete(op) = op else {
            return Err(ChainError::Chain(
                "withdraw_permission_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let permit_id = op.withdrawal_permission.to_object_id();
        let permit = db.get::<WithdrawPermissionObject>(permit_id)?;
        if permit.authorized_account != op.authorized_account {
            return Err(ChainError::assert("authorized account mismatch"));
        }
        if permit.withdraw_from_account != op.withdraw_from_account {
            return Err(ChainError::assert("withdraw from account mismatch"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.remove(permit_id)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{AccountObject, AccountStatisticsObject};
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    fn fixture() -> (Database, AccountId, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(10);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let mut accounts = Vec::new();
        for name in ["alice", "bob"] {
            let account = db
                .create::<AccountObject, _>(|object| object.name = name.to_string())
                .unwrap();
            let account_id = AccountId::from_object_id(account).unwrap();
            db.create::<AccountStatisticsObject, _>(|statistics| {
                statistics.owner = account_id;
                statistics.name = name.to_string();
            })
            .unwrap();
            let stats_id =
                chain_types::impl_ids::AccountStatisticsId::new(account_id.instance).unwrap();
            db.modify::<AccountObject, _>(account, |object| {
                object.statistics = stats_id;
            })
            .unwrap();
            accounts.push(account_id);
        }
        (db, accounts[0], accounts[1])
    }

    fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    #[test]
    fn create_then_claim_within_the_limit() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = WithdrawPermissionCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            withdraw_from_account: alice,
            authorized_account: bob,
            withdrawal_limit: Asset::new(50, AssetId::default()),
            withdrawal_period_sec: 60,
            periods_until_expiration: 5,
            period_start_time: TimePointSec::new(20),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = WithdrawPermissionCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::WithdrawPermissionCreate(create),
                true,
            )
            .unwrap()
        else {
            panic!("expected an object id");
        };
        assert_eq!(
            db.get::<WithdrawPermissionObject>(id).unwrap().expiration,
            TimePointSec::new(20 + 5 * 60)
        );

        // Claim after the period starts.
        db.modify::<DynamicGlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 1, 0).unwrap(),
            |dynamic| dynamic.time = TimePointSec::new(25),
        )
        .unwrap();
        let claim = WithdrawPermissionClaimOperation {
            fee: Asset::new(0, AssetId::default()),
            withdraw_permission: WithdrawPermissionId::from_object_id(id).unwrap(),
            withdraw_from_account: alice,
            withdraw_to_account: bob,
            amount_to_withdraw: Asset::new(30, AssetId::default()),
            memo: None,
        };
        let mut state = eval_state();
        WithdrawPermissionClaimEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::WithdrawPermissionClaim(claim),
                true,
            )
            .unwrap();
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(30, AssetId::default())
        );
    }

    #[test]
    fn claim_over_the_limit_is_rejected() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = WithdrawPermissionCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            withdraw_from_account: alice,
            authorized_account: bob,
            withdrawal_limit: Asset::new(10, AssetId::default()),
            withdrawal_period_sec: 60,
            periods_until_expiration: 5,
            period_start_time: TimePointSec::new(20),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = WithdrawPermissionCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::WithdrawPermissionCreate(create),
                true,
            )
            .unwrap()
        else {
            panic!("expected an object id");
        };
        db.modify::<DynamicGlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 1, 0).unwrap(),
            |dynamic| dynamic.time = TimePointSec::new(25),
        )
        .unwrap();
        let claim = WithdrawPermissionClaimOperation {
            fee: Asset::new(0, AssetId::default()),
            withdraw_permission: WithdrawPermissionId::from_object_id(id).unwrap(),
            withdraw_from_account: alice,
            withdraw_to_account: bob,
            amount_to_withdraw: Asset::new(11, AssetId::default()),
            memo: None,
        };
        let mut state = eval_state();
        assert!(WithdrawPermissionClaimEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::WithdrawPermissionClaim(claim),
                true
            )
            .is_err());
    }
}
