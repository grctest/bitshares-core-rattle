//! SameT fund evaluators, port of `libraries/chain/samet_fund_evaluator.cpp`.

use protocol::core::base::{ExtendableOperationResult, OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::samet_fund::{
    SametFundBorrowOperation, SametFundCreateOperation, SametFundDeleteOperation,
    SametFundRepayOperation, SametFundUpdateOperation,
};
use protocol::asset::asset::Asset;

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::defi::SametFundObject;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::hardfork_core_2351_time;
use crate::prelude::FlatSet;

crate::chain_op_fee_safe!(SametFundCreateOperation, 64, protocol::ops::samet_fund::SametFundCreateFeeParams);

crate::chain_op_fee_default!(SametFundDeleteOperation, 65, protocol::ops::samet_fund::SametFundDeleteFeeParams);

crate::chain_op_fee_safe!(SametFundUpdateOperation, 66, protocol::ops::samet_fund::SametFundUpdateFeeParams);

crate::chain_op_fee_safe!(SametFundBorrowOperation, 67, protocol::ops::samet_fund::SametFundBorrowFeeParams);

crate::chain_op_fee_safe!(SametFundRepayOperation, 68, protocol::ops::samet_fund::SametFundRepayFeeParams);

fn impacted_accounts(account: protocol::types::ids::AccountId) -> Option<FlatSet<protocol::types::ids::AccountId>> {
    let mut set = FlatSet::new();
    set.insert(account);
    Some(set)
}

/// The `OperationEvaluator` of `samet_fund_create_evaluator`.
pub struct SametFundCreateEvaluator;

impl OperationEvaluator for SametFundCreateEvaluator {
    fn operation_type(&self) -> u64 {
        64 // samet_fund_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::SametFundCreate(op) = op else {
            return Err(ChainError::Chain(
                "samet_fund_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2351_time() {
            return Err(ChainError::assert(
                "Not allowed until the core-2351 hardfork",
            ));
        }
        let asset = db.get::<AssetObject>(op.asset_type.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &asset) {
            return Err(ChainError::assert("The account is unauthorized by the asset"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.owner_account,
            Asset::new(op.balance.get(), op.asset_type)
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;
        let owner_account = op.owner_account;
        let asset_type = op.asset_type;
        let balance = op.balance;
        let fee_rate = op.fee_rate;
        let id = db.create::<SametFundObject, _>(|object| {
            object.owner_account = owner_account;
            object.asset_type = asset_type;
            object.balance = balance.get();
            object.fee_rate = fee_rate;
            // unpaid amount is 0 by default
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `samet_fund_delete_evaluator`.
pub struct SametFundDeleteEvaluator;

impl OperationEvaluator for SametFundDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        65 // samet_fund_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::SametFundDelete(op) = op else {
            return Err(ChainError::Chain(
                "samet_fund_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let fund_id = op.fund_id.to_object_id();
        let fund = db.get::<SametFundObject>(fund_id)?.clone();
        if fund.owner_account != op.owner_account {
            return Err(ChainError::assert(
                "The account is not the owner of the SameT Fund",
            ));
        }
        if fund.unpaid_amount != 0 {
            return Err(ChainError::assert(
                "Can only delete a SameT Fund when the unpaid amount is zero",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let released = Asset::new(fund.balance, fund.asset_type);
        db.adjust_balance(op.owner_account, released)?;
        db.remove(fund_id)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Asset(released))
    }
}

/// The `OperationEvaluator` of `samet_fund_update_evaluator`.
pub struct SametFundUpdateEvaluator;

impl OperationEvaluator for SametFundUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        66 // samet_fund_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::SametFundUpdate(op) = op else {
            return Err(ChainError::Chain(
                "samet_fund_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let fund_id = op.fund_id.to_object_id();
        let fund = db.get::<SametFundObject>(fund_id)?.clone();
        if fund.owner_account != op.owner_account {
            return Err(ChainError::assert(
                "The account is not the owner of the SameT Fund",
            ));
        }
        if let Some(delta) = &op.delta_amount {
            if fund.asset_type != delta.asset_id {
                return Err(ChainError::assert("Asset type mismatch"));
            }
            if fund.unpaid_amount != 0 {
                return Err(ChainError::assert(
                    "Can only update the balance of a SameT Fund when the unpaid amount is zero",
                ));
            }
            if delta.amount.get() > 0 {
                // Check asset authorization only when moving funds from
                // account balance to somewhere else.
                let asset = db.get::<AssetObject>(fund.asset_type.to_object_id())?.clone();
                let payer =
                    db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
                if !is_authorized_asset(db, payer, &asset) {
                    return Err(ChainError::assert("The account is unauthorized by the asset"));
                }
            } else if !(fund.balance > -delta.amount.get()) {
                return Err(ChainError::assert(
                    "Insufficient balance in the SameT Fund",
                ));
            }
        }
        if let Some(new_fee_rate) = op.new_fee_rate {
            if fund.fee_rate == new_fee_rate {
                return Err(ChainError::assert(
                    "New fee rate should not be the same as the original fee rate",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        if let Some(delta) = &op.delta_amount {
            db.adjust_balance(
                op.owner_account,
                delta.checked_neg().map_err(ChainError::Exception)?,
            )?;
        }
        db.modify::<SametFundObject, _>(fund_id, |object| {
            if let Some(delta) = &op.delta_amount {
                object.balance += delta.amount.get();
            }
            if let Some(new_fee_rate) = op.new_fee_rate {
                object.fee_rate = new_fee_rate;
            }
        })?;
        // Defensive check
        if db.get::<SametFundObject>(fund_id)?.balance <= 0 {
            return Err(ChainError::assert(
                "Balance in the SameT Fund should be positive",
            ));
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `samet_fund_borrow_evaluator`.
pub struct SametFundBorrowEvaluator;

impl OperationEvaluator for SametFundBorrowEvaluator {
    fn operation_type(&self) -> u64 {
        67 // samet_fund_borrow
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::SametFundBorrow(op) = op else {
            return Err(ChainError::Chain(
                "samet_fund_borrow evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let fund_id = op.fund_id.to_object_id();
        let fund = db.get::<SametFundObject>(fund_id)?.clone();
        if fund.asset_type != op.borrow_amount.asset_id {
            return Err(ChainError::assert("Asset type mismatch"));
        }
        if !(fund.balance >= fund.unpaid_amount + op.borrow_amount.amount.get()) {
            return Err(ChainError::assert(
                "Insufficient balance in the SameT Fund thus unable to borrow",
            ));
        }
        let asset = db.get::<AssetObject>(fund.asset_type.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &asset) {
            return Err(ChainError::assert("The account is unauthorized by the asset"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let borrow_amount = op.borrow_amount;
        db.modify::<SametFundObject, _>(fund_id, |object| {
            object.unpaid_amount += borrow_amount.amount.get();
        })?;
        db.adjust_balance(op.borrower, borrow_amount)?;
        // Defensive check
        let fund_owner = {
            let fund = db.get::<SametFundObject>(fund_id)?;
            if !(fund.balance >= fund.unpaid_amount) {
                return Err(ChainError::assert("Should not borrow more than available"));
            }
            fund.owner_account
        };

        debit_fee(db, op.fee_payer(), &fee_state)?;

        let mut result = ExtendableOperationResult::default();
        result.value.impacted_accounts = impacted_accounts(fund_owner);
        Ok(OperationResult::Extendable(result))
    }
}

/// The `OperationEvaluator` of `samet_fund_repay_evaluator`.
pub struct SametFundRepayEvaluator;

impl OperationEvaluator for SametFundRepayEvaluator {
    fn operation_type(&self) -> u64 {
        68 // samet_fund_repay
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::SametFundRepay(op) = op else {
            return Err(ChainError::Chain(
                "samet_fund_repay evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let fund_id = op.fund_id.to_object_id();
        let fund = db.get::<SametFundObject>(fund_id)?.clone();
        if fund.asset_type != op.repay_amount.asset_id {
            return Err(ChainError::assert("Asset type mismatch"));
        }
        let asset = db.get::<AssetObject>(fund.asset_type.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &asset) {
            return Err(ChainError::assert("The account is unauthorized by the asset"));
        }
        if !(op.repay_amount.amount.get() <= fund.unpaid_amount) {
            return Err(ChainError::assert(
                "Repay amount should not be greater than unpaid amount",
            ));
        }
        // The result can be larger than 64 bit, but since we don't store it,
        // it is allowed.
        let required_fee = ((op.repay_amount.amount.get() as u128)
            .wrapping_mul(u128::from(fund.fee_rate))
            .wrapping_add(u128::from(protocol::types::config::FEE_RATE_DENOM))
            - 1)
            / u128::from(protocol::types::config::FEE_RATE_DENOM);
        if !((op.fund_fee.amount.get() as u128) >= required_fee) {
            return Err(ChainError::assert(format!(
                "Insuffient fund fee, requires {required_fee}, offered {}",
                op.fund_fee.amount.get()
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let total = op
            .repay_amount
            .checked_add(&op.fund_fee)
            .map_err(ChainError::Exception)?;
        db.adjust_balance(
            op.account,
            total.checked_neg().map_err(ChainError::Exception)?,
        )?;
        let repay = op.repay_amount.amount.get();
        let fund_fee = op.fund_fee.amount.get();
        db.modify::<SametFundObject, _>(fund_id, |object| {
            object.balance += fund_fee;
            object.unpaid_amount -= repay;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;

        let mut result = ExtendableOperationResult::default();
        result.value.impacted_accounts =
            impacted_accounts(db.get::<SametFundObject>(fund_id)?.owner_account);
        Ok(OperationResult::Extendable(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{AccountObject, AccountStatisticsObject};
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::helpers::TimePointSec;
    use protocol::types::ids::{AccountId, AssetId, SametFundId};

    fn fixture() -> (Database, AccountId, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_700_143_200);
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
    fn create_borrow_and_repay() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = SametFundCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            owner_account: alice,
            asset_type: AssetId::default(),
            balance: 100.into(),
            fee_rate: 1_000,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(fund_id) = SametFundCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::SametFundCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        assert_eq!(
            db.get_balance(alice, AssetId::default()).unwrap(),
            Asset::new(0, AssetId::default())
        );

        let borrow = SametFundBorrowOperation {
            fee: Asset::new(0, AssetId::default()),
            borrower: bob,
            fund_id: SametFundId::from_object_id(fund_id).unwrap(),
            borrow_amount: Asset::new(10, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        SametFundBorrowEvaluator
            .evaluate(&mut db, &mut state, &Operation::SametFundBorrow(borrow), true)
            .unwrap();
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(10, AssetId::default())
        );
        assert_eq!(db.get::<SametFundObject>(fund_id).unwrap().unpaid_amount, 10);

        // required fund fee = ceil(5 * 1000 / 1e6) = 1
        let repay = SametFundRepayOperation {
            fee: Asset::new(0, AssetId::default()),
            account: bob,
            fund_id: SametFundId::from_object_id(fund_id).unwrap(),
            repay_amount: Asset::new(5, AssetId::default()),
            fund_fee: Asset::new(1, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        SametFundRepayEvaluator
            .evaluate(&mut db, &mut state, &Operation::SametFundRepay(repay), true)
            .unwrap();
        let fund = db.get::<SametFundObject>(fund_id).unwrap();
        assert_eq!(fund.unpaid_amount, 5);
        assert_eq!(fund.balance, 101);
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(4, AssetId::default())
        );
    }

    #[test]
    fn borrow_rejects_more_than_the_fund_holds() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(10, AssetId::default()))
            .unwrap();
        let create = SametFundCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            owner_account: alice,
            asset_type: AssetId::default(),
            balance: 10.into(),
            fee_rate: 0,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(fund_id) = SametFundCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::SametFundCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let borrow = SametFundBorrowOperation {
            fee: Asset::new(0, AssetId::default()),
            borrower: bob,
            fund_id: SametFundId::from_object_id(fund_id).unwrap(),
            borrow_amount: Asset::new(11, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(SametFundBorrowEvaluator
            .evaluate(&mut db, &mut state, &Operation::SametFundBorrow(borrow), true)
            .is_err());
    }
}
