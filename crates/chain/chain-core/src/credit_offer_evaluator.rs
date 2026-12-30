//! Credit offer evaluators, port of `libraries/chain/credit_offer_evaluator.cpp`.
//!
//! The C++ evaluators keep pointers to the offer, the deal and the deal
//! summary between evaluation and application; this port keeps their object
//! ids and looks them up again.

use protocol::asset::asset::Asset;
use protocol::core::base::{
    ExtendableOperationResult, ObjectIdSet, OperationResult, VoidResult,
};
use protocol::core::operations::Operation;
use protocol::ops::credit::{
    CreditDealRepayOperation, CreditDealUpdateOperation, CreditOfferAcceptOperation,
    CreditOfferCreateOperation, CreditOfferDeleteOperation, CreditOfferUpdateOperation,
};
use protocol::types::config::{FEE_RATE_DENOM, MAX_CREDIT_DEAL_SECS, MAX_CREDIT_OFFER_SECS};

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::defi::{CreditDealIndex, CreditDealObject, CreditDealSummaryIndex, CreditDealSummaryObject, CreditOfferIndex, CreditOfferObject};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::{
    hardfork_core_2362_time, hardfork_core_2595_time,
};
use crate::helpers::TimePointSec;
use crate::prelude::FlatSet;
use crate::vesting::{add_seconds, seconds_between};

crate::chain_op_fee_safe!(CreditOfferCreateOperation, 69, protocol::ops::credit::CreditOfferCreateFeeParams);
crate::chain_op_fee_default!(CreditOfferDeleteOperation, 70, protocol::ops::credit::CreditOfferDeleteFeeParams);
crate::chain_op_fee_safe!(CreditOfferUpdateOperation, 71, protocol::ops::credit::CreditOfferUpdateFeeParams);
crate::chain_op_fee_safe!(CreditOfferAcceptOperation, 72, protocol::ops::credit::CreditOfferAcceptFeeParams);
crate::chain_op_fee_default!(CreditDealRepayOperation, 73, protocol::ops::credit::CreditDealRepayFeeParams);
crate::chain_op_fee_safe!(CreditDealUpdateOperation, 76, protocol::ops::credit::CreditDealUpdateFeeParams);

/// `fc::days(GRAPHENE_MAX_CREDIT_OFFER_DAYS)` as seconds.
fn max_credit_offer_secs() -> i64 {
    MAX_CREDIT_OFFER_SECS
}

/// `fc::days(GRAPHENE_MAX_CREDIT_DEAL_DAYS)` as seconds.
fn max_credit_deal_secs() -> i64 {
    MAX_CREDIT_DEAL_SECS
}

/// The `OperationEvaluator` of `credit_offer_create_evaluator`.
pub struct CreditOfferCreateEvaluator;

impl OperationEvaluator for CreditOfferCreateEvaluator {
    fn operation_type(&self) -> u64 {
        69 // credit_offer_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditOfferCreate(op) = op else {
            return Err(ChainError::Chain(
                "credit_offer_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2362_time() {
            return Err(ChainError::assert(
                "Not allowed until the core-2362 hardfork",
            ));
        }
        if op.enabled {
            if !(op.auto_disable_time > block_time) {
                return Err(ChainError::assert(
                    "Auto-disable time should be in the future",
                ));
            }
            if !(seconds_between(op.auto_disable_time, block_time) <= max_credit_offer_secs()) {
                return Err(ChainError::assert(
                    "Auto-disable time should not be later than the maximum days in the future",
                ));
            }
        }
        // Make sure all the collateral asset types exist.
        for (collateral, _) in op.acceptable_collateral.iter() {
            db.get::<AssetObject>(collateral.to_object_id())?;
        }
        // Make sure all the accounts exist.
        for (borrower, _) in op.acceptable_borrowers.iter() {
            db.get::<AccountObject>(borrower.to_object_id())?;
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
        let balance = op.balance.get();
        let fee_rate = op.fee_rate;
        let max_duration_seconds = op.max_duration_seconds;
        let min_deal_amount = op.min_deal_amount.get();
        let enabled = op.enabled;
        let auto_disable_time = op.auto_disable_time;
        let acceptable_collateral = op.acceptable_collateral.clone();
        let acceptable_borrowers = op.acceptable_borrowers.clone();
        let id = db.create::<CreditOfferObject, _>(|object| {
            object.owner_account = owner_account;
            object.asset_type = asset_type;
            object.total_balance = balance;
            object.current_balance = balance;
            object.fee_rate = fee_rate;
            object.max_duration_seconds = max_duration_seconds;
            object.min_deal_amount = min_deal_amount;
            object.enabled = enabled;
            object.auto_disable_time = auto_disable_time;
            for (asset, price) in acceptable_collateral.iter() {
                object.acceptable_collateral.insert(*asset, *price);
            }
            for (account, amount) in acceptable_borrowers.iter() {
                object.acceptable_borrowers.insert(*account, amount.get());
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `credit_offer_delete_evaluator`.
pub struct CreditOfferDeleteEvaluator;

impl OperationEvaluator for CreditOfferDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        70 // credit_offer_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditOfferDelete(op) = op else {
            return Err(ChainError::Chain(
                "credit_offer_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let offer_id = op.offer_id.to_object_id();
        let offer = db.get::<CreditOfferObject>(offer_id)?.clone();
        if offer.owner_account != op.owner_account {
            return Err(ChainError::assert(
                "The account is not the owner of the credit offer",
            ));
        }
        if offer.total_balance != offer.current_balance {
            return Err(ChainError::assert(
                "Can only delete a credit offer when the unpaid amount is zero",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let released = Asset::new(offer.current_balance, offer.asset_type);
        if offer.current_balance != 0 {
            db.adjust_balance(op.owner_account, released)?;
        }
        db.remove(offer_id)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Asset(released))
    }
}

/// The `OperationEvaluator` of `credit_offer_update_evaluator`.
pub struct CreditOfferUpdateEvaluator;

impl OperationEvaluator for CreditOfferUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        71 // credit_offer_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditOfferUpdate(op) = op else {
            return Err(ChainError::Chain(
                "credit_offer_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        let offer_id = op.offer_id.to_object_id();
        let offer = db.get::<CreditOfferObject>(offer_id)?.clone();
        if offer.owner_account != op.owner_account {
            return Err(ChainError::assert(
                "The account is not the owner of the credit offer",
            ));
        }
        if let Some(delta) = &op.delta_amount {
            if offer.asset_type != delta.asset_id {
                return Err(ChainError::assert("Asset type mismatch"));
            }
            if delta.amount.get() > 0 {
                let asset = db.get::<AssetObject>(offer.asset_type.to_object_id())?.clone();
                let payer =
                    db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
                if !is_authorized_asset(db, payer, &asset) {
                    return Err(ChainError::assert("The account is unauthorized by the asset"));
                }
            } else {
                if !(offer.total_balance > -delta.amount.get()) {
                    return Err(ChainError::assert(
                        "Should leave some funds in the credit offer when updating",
                    ));
                }
                if !(offer.current_balance >= -delta.amount.get()) {
                    return Err(ChainError::assert(
                        "Insufficient balance in the credit offer",
                    ));
                }
            }
        }

        let enabled = op.enabled.unwrap_or(offer.enabled);
        if enabled {
            let auto_disable_time = op.auto_disable_time.unwrap_or(offer.auto_disable_time);
            if !(auto_disable_time > block_time) {
                return Err(ChainError::assert(
                    "Auto-disable time should be in the future",
                ));
            }
            if !(seconds_between(auto_disable_time, block_time) <= max_credit_offer_secs()) {
                return Err(ChainError::assert(
                    "Auto-disable time should not be later than the maximum days in the future",
                ));
            }
        }

        if let Some(collateral_map) = &op.acceptable_collateral {
            for (collateral, price) in collateral_map.iter() {
                db.get::<AssetObject>(collateral.to_object_id())?;
                if offer.asset_type != price.base.asset_id {
                    return Err(ChainError::assert(
                        "Asset type mismatch in a price of acceptable collateral",
                    ));
                }
            }
        }
        if let Some(borrowers) = &op.acceptable_borrowers {
            for (borrower, _) in borrowers.iter() {
                db.get::<AccountObject>(borrower.to_object_id())?;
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
        db.modify::<CreditOfferObject, _>(offer_id, |object| {
            if let Some(delta) = &op.delta_amount {
                object.total_balance += delta.amount.get();
                object.current_balance += delta.amount.get();
            }
            if let Some(fee_rate) = op.fee_rate {
                object.fee_rate = fee_rate;
            }
            if let Some(max_duration) = op.max_duration_seconds {
                object.max_duration_seconds = max_duration;
            }
            if let Some(min_deal) = op.min_deal_amount {
                object.min_deal_amount = min_deal.get();
            }
            if let Some(enabled) = op.enabled {
                object.enabled = enabled;
            }
            if let Some(auto_disable_time) = op.auto_disable_time {
                object.auto_disable_time = auto_disable_time;
            }
            if let Some(collateral) = &op.acceptable_collateral {
                object.acceptable_collateral.clear();
                for (asset, price) in collateral.iter() {
                    object.acceptable_collateral.insert(*asset, *price);
                }
            }
            if let Some(borrowers) = &op.acceptable_borrowers {
                object.acceptable_borrowers.clear();
                for (account, amount) in borrowers.iter() {
                    object.acceptable_borrowers.insert(*account, amount.get());
                }
            }
        })?;

        // Defensive checks
        {
            let offer = db.get::<CreditOfferObject>(offer_id)?;
            if !(offer.total_balance > 0) {
                return Err(ChainError::assert(
                    "Total balance in the credit offer should be positive",
                ));
            }
            if !(offer.current_balance >= 0) {
                return Err(ChainError::assert(
                    "Current balance in the credit offer should not be negative",
                ));
            }
            if !(offer.total_balance >= offer.current_balance) {
                return Err(ChainError::assert(
                    "Total balance in the credit offer should not be less than current balance",
                ));
            }
            if offer.enabled {
                if !(offer.auto_disable_time > db.head_block_time()) {
                    return Err(ChainError::assert(
                        "Auto-disable time should be in the future if the credit offer is enabled",
                    ));
                }
                if !(seconds_between(offer.auto_disable_time, db.head_block_time())
                    <= max_credit_offer_secs())
                {
                    return Err(ChainError::assert(
                        "Auto-disable time should not be too late in the future",
                    ));
                }
            }
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `credit_offer_accept_evaluator`.
pub struct CreditOfferAcceptEvaluator;

impl OperationEvaluator for CreditOfferAcceptEvaluator {
    fn operation_type(&self) -> u64 {
        72 // credit_offer_accept
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditOfferAccept(op) = op else {
            return Err(ChainError::Chain(
                "credit_offer_accept evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2595_time() && op.extensions.value.auto_repay.is_some() {
            return Err(ChainError::assert(
                "auto_repay unavailable until the core-2595 hardfork",
            ));
        }

        let offer_id = op.offer_id.to_object_id();
        let offer = db.get::<CreditOfferObject>(offer_id)?.clone();
        if !offer.enabled {
            return Err(ChainError::assert("The credit offer is not enabled"));
        }
        if offer.asset_type != op.borrow_amount.asset_id {
            return Err(ChainError::assert("Asset type mismatch"));
        }
        if !(offer.current_balance >= op.borrow_amount.amount.get()) {
            return Err(ChainError::assert(
                "Insufficient balance in the credit offer thus unable to borrow",
            ));
        }
        if !(offer.min_deal_amount <= op.borrow_amount.amount.get()) {
            return Err(ChainError::assert(
                "Borrowing amount should not be less than minimum deal amount",
            ));
        }
        if !(offer.fee_rate <= op.max_fee_rate) {
            return Err(ChainError::assert(
                "The maximum accceptable fee rate is lower than offered",
            ));
        }
        if !(offer.max_duration_seconds >= op.min_duration_seconds) {
            return Err(ChainError::assert(
                "The minimum accceptable duration is longer than offered",
            ));
        }
        let collateral_price = offer
            .acceptable_collateral
            .get(&op.collateral.asset_id)
            .copied()
            .ok_or_else(|| {
                ChainError::assert("Collateral asset type is not acceptable by the credit offer")
            })?;

        let debt_asset_obj = db.get::<AssetObject>(offer.asset_type.to_object_id())?.clone();
        let collateral_asset_obj =
            db.get::<AssetObject>(op.collateral.asset_id.to_object_id())?.clone();
        let borrower = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, borrower, &debt_asset_obj) {
            return Err(ChainError::assert(
                "The borrower is unauthorized by the borrowing asset",
            ));
        }
        if !is_authorized_asset(db, borrower, &collateral_asset_obj) {
            return Err(ChainError::assert(
                "The borrower is unauthorized by the collateral asset",
            ));
        }
        let offer_owner = db.get::<AccountObject>(offer.owner_account.to_object_id())?;
        if !is_authorized_asset(db, offer_owner, &debt_asset_obj) {
            return Err(ChainError::assert(
                "The owner of the credit offer is unauthorized by the borrowing asset",
            ));
        }
        if !is_authorized_asset(db, offer_owner, &collateral_asset_obj) {
            return Err(ChainError::assert(
                "The owner of the credit offer is unauthorized by the collateral asset",
            ));
        }

        let required_collateral = op
            .borrow_amount
            .multiply_and_round_up(&collateral_price)
            .map_err(ChainError::Exception)?;
        if !(required_collateral.amount.get() <= op.collateral.amount.get()) {
            return Err(ChainError::assert(format!(
                "Insufficient collateral provided, requires {}, provided {}",
                required_collateral.amount.get(),
                op.collateral.amount.get()
            )));
        }

        let max_allowed = if !offer.acceptable_borrowers.is_empty() {
            Some(
                *offer
                    .acceptable_borrowers
                    .get(&op.borrower)
                    .ok_or_else(|| ChainError::assert("Account is not in acceptable borrowers"))?,
            )
        } else {
            None
        };

        let summary_id = {
            let index = db.get_index_type::<CreditDealSummaryIndex>()?;
            index
                .indices()
                .by_offer_borrower
                .find(&(op.offer_id, op.borrower))
                .copied()
        };
        let already_borrowed = match summary_id {
            Some(id) => db.get::<CreditDealSummaryObject>(id)?.total_debt_amount,
            None => 0,
        };
        if let Some(max_allowed) = max_allowed {
            if !(already_borrowed + op.borrow_amount.amount.get() <= max_allowed) {
                return Err(ChainError::assert(format!(
                    "Unable to borrow {}, already borrowed {}, maximum allowed {}",
                    op.borrow_amount.amount.get(),
                    already_borrowed,
                    max_allowed
                )));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.borrower,
            op.collateral.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.adjust_balance(op.borrower, op.borrow_amount)?;
        db.modify::<CreditOfferObject, _>(offer_id, |object| {
            object.current_balance -= op.borrow_amount.amount.get();
        })?;

        let repay_time = if seconds_between(
            TimePointSec::new(u32::MAX),
            block_time,
        ) >= i64::from(offer.max_duration_seconds)
        {
            add_seconds(block_time, offer.max_duration_seconds)
        } else {
            TimePointSec::new(u32::MAX)
        };

        let borrower = op.borrower;
        let offer_op_id = op.offer_id;
        let offer_owner = offer.owner_account;
        let debt_asset = offer.asset_type;
        let debt_amount = op.borrow_amount.amount.get();
        let collateral_asset = op.collateral.asset_id;
        let collateral_amount = op.collateral.amount.get();
        let fee_rate = offer.fee_rate;
        let auto_repay = op.extensions.value.auto_repay.unwrap_or(0);
        let deal_id = db.create::<CreditDealObject, _>(|object| {
            object.borrower = borrower;
            object.offer_id = offer_op_id;
            object.offer_owner = offer_owner;
            object.debt_asset = debt_asset;
            object.debt_amount = debt_amount;
            object.collateral_asset = collateral_asset;
            object.collateral_amount = collateral_amount;
            object.fee_rate = fee_rate;
            object.latest_repay_time = repay_time;
            object.auto_repay = auto_repay;
        })?;

        if let Some(id) = summary_id {
            db.modify::<CreditDealSummaryObject, _>(id, |object| {
                object.total_debt_amount += op.borrow_amount.amount.get();
            })?;
        } else {
            db.create::<CreditDealSummaryObject, _>(|object| {
                object.borrower = borrower;
                object.offer_id = offer_op_id;
                object.offer_owner = offer_owner;
                object.debt_asset = debt_asset;
                object.total_debt_amount = op.borrow_amount.amount.get();
            })?;
        }

        // Defensive checks
        {
            let offer = db.get::<CreditOfferObject>(offer_id)?;
            if !(offer.total_balance > 0) {
                return Err(ChainError::assert(
                    "Total balance in the credit offer should be positive",
                ));
            }
            if !(offer.current_balance >= 0) {
                return Err(ChainError::assert(
                    "Current balance in the credit offer should not be negative",
                ));
            }
            if !(offer.total_balance >= offer.current_balance) {
                return Err(ChainError::assert(
                    "Total balance in the credit offer should not be less than current balance",
                ));
            }
            let deal = db.get::<CreditDealObject>(deal_id)?;
            if !(deal.latest_repay_time > block_time) {
                return Err(ChainError::assert(
                    "Latest repayment time should be in the future",
                ));
            }
            if !(seconds_between(deal.latest_repay_time, block_time) <= max_credit_deal_secs()) {
                return Err(ChainError::assert(
                    "Latest repayment time should not be too late in the future",
                ));
            }
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;

        let mut result = ExtendableOperationResult::default();
        let mut new_objects = ObjectIdSet::new();
        new_objects.insert(deal_id);
        result.value.new_objects = Some(new_objects);
        let mut impacted = FlatSet::new();
        impacted.insert(offer.owner_account);
        result.value.impacted_accounts = Some(impacted);
        Ok(OperationResult::Extendable(result))
    }
}

/// The `OperationEvaluator` of `credit_deal_repay_evaluator`.
pub struct CreditDealRepayEvaluator;

impl OperationEvaluator for CreditDealRepayEvaluator {
    fn operation_type(&self) -> u64 {
        73 // credit_deal_repay
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditDealRepay(op) = op else {
            return Err(ChainError::Chain(
                "credit_deal_repay evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let deal_id = op.deal_id.to_object_id();
        let deal = db.get::<CreditDealObject>(deal_id)?.clone();
        if deal.borrower != op.account {
            return Err(ChainError::assert(
                "A credit deal can only be repaid by the borrower",
            ));
        }
        if deal.debt_asset != op.repay_amount.asset_id {
            return Err(ChainError::assert("Asset type mismatch"));
        }
        if !(deal.debt_amount >= op.repay_amount.amount.get()) {
            return Err(ChainError::assert(
                "Repay amount should not be greater than unpaid amount",
            ));
        }
        let required_fee = ((op.repay_amount.amount.get() as u128)
            .wrapping_mul(u128::from(deal.fee_rate))
            .wrapping_add(u128::from(FEE_RATE_DENOM))
            - 1)
            / u128::from(FEE_RATE_DENOM);
        if !((op.credit_fee.amount.get() as u128) >= required_fee) {
            return Err(ChainError::assert(format!(
                "Insuffient credit fee, requires {required_fee}, offered {}",
                op.credit_fee.amount.get()
            )));
        }
        let debt_asset_obj = db.get::<AssetObject>(deal.debt_asset.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &debt_asset_obj) {
            return Err(ChainError::assert(
                "The account is unauthorized by the repaying asset",
            ));
        }
        let owner = db.get::<AccountObject>(deal.offer_owner.to_object_id())?;
        if !is_authorized_asset(db, owner, &debt_asset_obj) {
            return Err(ChainError::assert(
                "The owner of the credit offer is unauthorized by the repaying asset",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let total_amount = op.repay_amount.amount.get() + op.credit_fee.amount.get();
        db.adjust_balance(
            op.account,
            Asset::new(total_amount, op.repay_amount.asset_id)
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;

        // Update offer
        let offer_id = deal.offer_id.to_object_id();
        db.modify::<CreditOfferObject, _>(offer_id, |object| {
            object.total_balance += op.credit_fee.amount.get();
            object.current_balance += total_amount;
        })?;
        // Defensive check
        {
            let offer = db.get::<CreditOfferObject>(offer_id)?;
            if !(offer.total_balance >= offer.current_balance) {
                return Err(ChainError::assert(
                    "Total balance in the credit offer should not be less than current balance",
                ));
            }
        }

        let mut result = ExtendableOperationResult::default();
        let mut impacted = FlatSet::new();
        impacted.insert(db.get::<CreditOfferObject>(offer_id)?.owner_account);
        result.value.impacted_accounts = Some(impacted);
        let mut updated = ObjectIdSet::new();
        updated.insert(offer_id);
        result.value.updated_objects = Some(updated);

        // Process deal summary
        let summary_id = {
            let index = db.get_index_type::<CreditDealSummaryIndex>()?;
            index
                .indices()
                .by_offer_borrower
                .find(&(deal.offer_id, op.account))
                .copied()
                .ok_or_else(|| ChainError::assert("Internal error"))?
        };
        let summary_total = db.get::<CreditDealSummaryObject>(summary_id)?.total_debt_amount;
        if summary_total == op.repay_amount.amount.get() {
            db.remove(summary_id)?;
        } else {
            db.modify::<CreditDealSummaryObject, _>(summary_id, |object| {
                object.total_debt_amount -= op.repay_amount.amount.get();
            })?;
        }

        // Process deal
        let mut collateral_released =
            Asset::new(deal.collateral_amount, deal.collateral_asset);
        if deal.debt_amount == op.repay_amount.amount.get() {
            // to fully repay
            let mut removed = ObjectIdSet::new();
            removed.insert(deal_id);
            result.value.removed_objects = Some(removed);
            db.remove(deal_id)?;
        } else {
            // to partially repay
            let amount_to_release = (op.repay_amount.amount.get() as u128)
                .wrapping_mul(deal.collateral_amount as u128)
                / (deal.debt_amount as u128);
            if !(amount_to_release < deal.collateral_amount as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            collateral_released.amount = fc_base::safe::Safe::new(amount_to_release as i64);
            db.modify::<CreditDealObject, _>(deal_id, |object| {
                object.debt_amount -= op.repay_amount.amount.get();
                object.collateral_amount -= collateral_released.amount.get();
            })?;
            if let Some(updated) = result.value.updated_objects.as_mut() {
                updated.insert(deal_id);
            }
        }

        db.adjust_balance(op.account, collateral_released)?;
        result.value.received = Some(vec![collateral_released]);

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Extendable(result))
    }
}

/// The `OperationEvaluator` of `credit_deal_update_evaluator`.
pub struct CreditDealUpdateEvaluator;

impl OperationEvaluator for CreditDealUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        76 // credit_deal_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CreditDealUpdate(op) = op else {
            return Err(ChainError::Chain(
                "credit_deal_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2595_time() {
            return Err(ChainError::assert(
                "Not allowed until the core-2595 hardfork",
            ));
        }
        let deal_id = op.deal_id.to_object_id();
        let deal = db.get::<CreditDealObject>(deal_id)?.clone();
        if deal.borrower != op.account {
            return Err(ChainError::assert(
                "A credit deal can only be updated by the borrower",
            ));
        }
        if deal.auto_repay == op.auto_repay {
            return Err(ChainError::assert(
                "The automatic repayment type does not change",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let auto_repay = op.auto_repay;
        db.modify::<CreditDealObject, _>(deal_id, |object| {
            object.auto_repay = auto_repay;
        })?;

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
    use protocol::ops::credit::{BorrowersMap, CollateralMap};
    use protocol::types::ids::{AccountId, AssetId, CreditOfferId};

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
    fn create_accept_and_repay() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        db.adjust_balance(bob, Asset::new(20, AssetId::default()))
            .unwrap();

        let mut collateral = CollateralMap::new();
        collateral.insert(
            AssetId::default(),
            protocol::asset::asset::Price::unit_price(AssetId::default()),
        );
        let create = CreditOfferCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            owner_account: alice,
            asset_type: AssetId::default(),
            balance: 100.into(),
            fee_rate: 0,
            max_duration_seconds: 1_000,
            min_deal_amount: 0.into(),
            enabled: true,
            auto_disable_time: TimePointSec::new(1_700_144_200),
            acceptable_collateral: collateral,
            acceptable_borrowers: BorrowersMap::new(),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(offer_id) = CreditOfferCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CreditOfferCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };

        let accept = CreditOfferAcceptOperation {
            fee: Asset::new(0, AssetId::default()),
            borrower: bob,
            offer_id: CreditOfferId::from_object_id(offer_id).unwrap(),
            borrow_amount: Asset::new(10, AssetId::default()),
            collateral: Asset::new(20, AssetId::default()),
            max_fee_rate: 0,
            min_duration_seconds: 0,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::Extendable(result) = CreditOfferAcceptEvaluator
            .evaluate(&mut db, &mut state, &Operation::CreditOfferAccept(accept), true)
            .unwrap()
        else {
            panic!("expected an extendable result");
        };
        let deal_id = result.value.new_objects.as_ref().unwrap().as_slice()[0];
        assert_eq!(db.get::<CreditOfferObject>(offer_id).unwrap().current_balance, 90);

        let repay = CreditDealRepayOperation {
            fee: Asset::new(0, AssetId::default()),
            account: bob,
            deal_id: protocol::types::ids::CreditDealId::from_object_id(deal_id).unwrap(),
            repay_amount: Asset::new(10, AssetId::default()),
            credit_fee: Asset::new(0, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        CreditDealRepayEvaluator
            .evaluate(&mut db, &mut state, &Operation::CreditDealRepay(repay), true)
            .unwrap();
        // Fully repaid: the deal is gone and the collateral is back.
        assert!(db.find_object(deal_id).is_none());
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(20, AssetId::default())
        );
    }

    #[test]
    fn accept_requires_enough_collateral() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        db.adjust_balance(bob, Asset::new(1, AssetId::default()))
            .unwrap();
        let mut collateral = CollateralMap::new();
        collateral.insert(
            AssetId::default(),
            protocol::asset::asset::Price::unit_price(AssetId::default()),
        );
        let create = CreditOfferCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            owner_account: alice,
            asset_type: AssetId::default(),
            balance: 100.into(),
            enabled: false,
            acceptable_collateral: collateral,
            ..Default::default()
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(offer_id) = CreditOfferCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CreditOfferCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let accept = CreditOfferAcceptOperation {
            fee: Asset::new(0, AssetId::default()),
            borrower: bob,
            offer_id: CreditOfferId::from_object_id(offer_id).unwrap(),
            borrow_amount: Asset::new(10, AssetId::default()),
            collateral: Asset::new(5, AssetId::default()),
            max_fee_rate: 0,
            min_duration_seconds: 0,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(CreditOfferAcceptEvaluator
            .evaluate(&mut db, &mut state, &Operation::CreditOfferAccept(accept), true)
            .is_err());
    }
}
