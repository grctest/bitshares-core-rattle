//! Transfer evaluators, port of `libraries/chain/transfer_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::transfer::{OverrideTransferOperation, TransferOperation};

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::hardfork_core_2295_time;

crate::chain_op_fee_safe!(TransferOperation, 0, protocol::ops::transfer::TransferFeeParams);

crate::chain_op_fee_safe!(OverrideTransferOperation, 38, protocol::ops::transfer::OverrideTransferFeeParams);

/// The `OperationEvaluator` of `transfer_evaluator`.
pub struct TransferEvaluator;

impl OperationEvaluator for TransferEvaluator {
    fn operation_type(&self) -> u64 {
        0 // transfer
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::Transfer(op) = op else {
            return Err(ChainError::Chain(
                "transfer evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let from_account = db.get::<AccountObject>(op.from.to_object_id())?.clone();
        let to_account = db.get::<AccountObject>(op.to.to_object_id())?.clone();
        let asset_type = db.get::<AssetObject>(op.amount.asset_id.to_object_id())?.clone();

        if !is_authorized_asset(db, &from_account, &asset_type) {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::TRANSFER_FROM_ACCOUNT_NOT_WHITELISTED,
                format!("'from' account {} is not whitelisted for asset {}", op.from, op.amount.asset_id),
            )));
        }
        if !is_authorized_asset(db, &to_account, &asset_type) {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::TRANSFER_TO_ACCOUNT_NOT_WHITELISTED,
                format!("'to' account {} is not whitelisted for asset {}", op.to, op.amount.asset_id),
            )));
        }
        if asset_type.is_transfer_restricted()
            && !(from_account.base.id == asset_type.issuer.to_object_id()
                || to_account.base.id == asset_type.issuer.to_object_id())
        {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::TRANSFER_RESTRICTED_TRANSFER_ASSET,
                format!("Asset {} has transfer_restricted flag enabled", op.amount.asset_id),
            )));
        }

        let balance = db.get_balance(op.from, op.amount.asset_id)?;
        if balance.amount.get() < op.amount.amount.get() {
            return Err(ChainError::Chain(format!(
                "Insufficient Balance: {}, unable to transfer '{}' from account '{}' to '{}'",
                db.to_pretty_string(&balance)?,
                db.to_pretty_string(&op.amount)?,
                from_account.name,
                to_account.name
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.from,
            op.amount.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.adjust_balance(op.to, op.amount)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `override_transfer_evaluator`.
pub struct OverrideTransferEvaluator;

impl OperationEvaluator for OverrideTransferEvaluator {
    fn operation_type(&self) -> u64 {
        38 // override_transfer
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::OverrideTransfer(op) = op else {
            return Err(ChainError::Chain(
                "override_transfer evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset_type = db.get::<AssetObject>(op.amount.asset_id.to_object_id())?.clone();
        if !asset_type.can_override() {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::OVERRIDE_TRANSFER_NOT_PERMITTED,
                format!("override_transfer not permitted for asset {}", op.amount.asset_id),
            )));
        }
        if asset_type.issuer != op.issuer {
            return Err(ChainError::assert("issuer mismatch"));
        }

        let from_account = db.get::<AccountObject>(op.from.to_object_id())?.clone();
        let to_account = db.get::<AccountObject>(op.to.to_object_id())?.clone();

        if !is_authorized_asset(db, &to_account, &asset_type) {
            return Err(ChainError::Chain(
                "The to_account is not allowed to transact the asset".to_string(),
            ));
        }
        // Since hard fork core-2295, do not check asset authorization
        // limitations on from_account for override_transfer.
        if db.head_block_time() < hardfork_core_2295_time()
            && !is_authorized_asset(db, &from_account, &asset_type)
        {
            return Err(ChainError::Chain(
                "The from_account is not allowed to transact the asset".to_string(),
            ));
        }

        let balance = db.get_balance(op.from, op.amount.asset_id)?;
        if balance.amount.get() < op.amount.amount.get() {
            return Err(ChainError::Chain(format!(
                "Insufficient balance: {} < {}",
                balance.amount.get(),
                op.amount.amount.get()
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.from,
            op.amount.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.adjust_balance(op.to, op.amount)?;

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
    use crate::helpers::TimePointSec;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId};

    pub(crate) fn fixture() -> (Database, AccountId, AccountId) {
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

    pub(crate) fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    #[test]
    fn transfer_moves_the_balance() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let op = TransferOperation {
            fee: Asset::new(0, AssetId::default()),
            from: alice,
            to: bob,
            amount: Asset::new(40, AssetId::default()),
            ..Default::default()
        };
        let mut state = eval_state();
        TransferEvaluator
            .evaluate(&mut db, &mut state, &Operation::Transfer(op), true)
            .unwrap();
        assert_eq!(
            db.get_balance(alice, AssetId::default()).unwrap(),
            Asset::new(60, AssetId::default())
        );
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(40, AssetId::default())
        );
    }

    #[test]
    fn transfer_rejects_an_insufficient_balance() {
        let (mut db, alice, bob) = fixture();
        let op = TransferOperation {
            fee: Asset::new(0, AssetId::default()),
            from: alice,
            to: bob,
            amount: Asset::new(1, AssetId::default()),
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(matches!(
            TransferEvaluator.evaluate(&mut db, &mut state, &Operation::Transfer(op), true),
            Err(ChainError::Chain(_))
        ));
    }
}
