//! Liquidity pool evaluators, port of
//! `libraries/chain/liquidity_pool_evaluator.cpp`.
//!
//! The C++ evaluators keep pointers to the pool and the share asset's dynamic
//! data between evaluation and application; this port keeps their object ids
//! and looks them up again.

use protocol::asset::asset::Asset;
use protocol::core::base::{
    GenericExchangeOperationResult, GenericOperationResult, OperationResult, VoidResult,
};
use protocol::core::operations::Operation;
use protocol::ops::liquidity_pool::{
    LiquidityPoolCreateOperation, LiquidityPoolDeleteOperation, LiquidityPoolDepositOperation,
    LiquidityPoolExchangeOperation, LiquidityPoolUpdateOperation, LiquidityPoolWithdrawOperation,
};

use crate::account::AccountObject;
use crate::asset::{AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::defi::LiquidityPoolObject;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::{
    hardfork_core_2350_time, hardfork_core_2604_time, hardfork_liquidity_pool_time,
};

crate::chain_op_fee_safe!(LiquidityPoolCreateOperation, 59, protocol::ops::liquidity_pool::LiquidityPoolCreateFeeParams);
crate::chain_op_fee_default!(LiquidityPoolDeleteOperation, 60, protocol::ops::liquidity_pool::LiquidityPoolDeleteFeeParams);
crate::chain_op_fee_safe!(LiquidityPoolUpdateOperation, 75, protocol::ops::liquidity_pool::LiquidityPoolUpdateFeeParams);
crate::chain_op_fee_safe!(LiquidityPoolDepositOperation, 61, protocol::ops::liquidity_pool::LiquidityPoolDepositFeeParams);
crate::chain_op_fee_safe!(LiquidityPoolWithdrawOperation, 62, protocol::ops::liquidity_pool::LiquidityPoolWithdrawFeeParams);
crate::chain_op_fee_safe!(LiquidityPoolExchangeOperation, 63, protocol::ops::liquidity_pool::LiquidityPoolExchangeFeeParams);

/// The `OperationEvaluator` of `liquidity_pool_create_evaluator`.
pub struct LiquidityPoolCreateEvaluator;

impl OperationEvaluator for LiquidityPoolCreateEvaluator {
    fn operation_type(&self) -> u64 {
        59 // liquidity_pool_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolCreate(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_liquidity_pool_time() {
            return Err(ChainError::assert("Not allowed until the LP hardfork"));
        }
        db.get::<AssetObject>(op.asset_a.to_object_id())?;
        db.get::<AssetObject>(op.asset_b.to_object_id())?;
        let share_asset_id = op.share_asset.to_object_id();
        let share_asset = db.get::<AssetObject>(share_asset_id)?.clone();
        if share_asset.issuer != op.account {
            return Err(ChainError::assert(
                "Only the asset owner can set an asset as the share asset of a liquidity pool",
            ));
        }
        if share_asset.is_market_issued() {
            return Err(ChainError::assert(
                "Can not specify a market-issued asset as the share asset of a liquidity pool",
            ));
        }
        if share_asset.is_liquidity_pool_share_asset() {
            return Err(ChainError::assert(
                "The share asset is already bound to another liquidity pool",
            ));
        }
        let share_dynamic_id = share_asset.dynamic_asset_data_id.to_object_id();
        if db.get::<AssetDynamicDataObject>(share_dynamic_id)?.current_supply != 0 {
            return Err(ChainError::assert(
                "Current supply of the share asset needs to be zero",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let mut result = GenericOperationResult::default();
        let asset_a = op.asset_a;
        let asset_b = op.asset_b;
        let share_asset = op.share_asset;
        let taker_fee_percent = op.taker_fee_percent;
        let withdrawal_fee_percent = op.withdrawal_fee_percent;
        let pool = db.create::<LiquidityPoolObject, _>(|object| {
            object.asset_a = asset_a;
            object.asset_b = asset_b;
            object.share_asset = share_asset;
            object.taker_fee_percent = taker_fee_percent;
            object.withdrawal_fee_percent = withdrawal_fee_percent;
        })?;
        result.new_objects.insert(pool);

        result.updated_objects.insert(share_asset_id);
        db.modify::<AssetObject, _>(share_asset_id, |asset| {
            asset.for_liquidity_pool =
                Some(protocol::types::ids::LiquidityPoolId::from_object_id(pool).unwrap());
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Generic(result))
    }
}

/// The `OperationEvaluator` of `liquidity_pool_delete_evaluator`.
pub struct LiquidityPoolDeleteEvaluator;

impl OperationEvaluator for LiquidityPoolDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        60 // liquidity_pool_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolDelete(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let pool_id = op.pool.to_object_id();
        let pool = db.get::<LiquidityPoolObject>(pool_id)?.clone();
        if !(pool.balance_a == 0 && pool.balance_b == 0) {
            return Err(ChainError::assert("Can not delete a non-empty pool"));
        }
        let share_asset = db.get::<AssetObject>(pool.share_asset.to_object_id())?.clone();
        if share_asset.issuer != op.account {
            return Err(ChainError::assert(
                "The account is not the owner of the liquidity pool",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let mut result = GenericOperationResult::default();
        result.updated_objects.insert(share_asset.base.id);
        db.modify::<AssetObject, _>(share_asset.base.id, |asset| {
            asset.for_liquidity_pool = None;
        })?;
        result.removed_objects.insert(pool_id);
        db.remove(pool_id)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Generic(result))
    }
}

/// The `OperationEvaluator` of `liquidity_pool_update_evaluator`.
pub struct LiquidityPoolUpdateEvaluator;

impl OperationEvaluator for LiquidityPoolUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        75 // liquidity_pool_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolUpdate(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2604_time() {
            return Err(ChainError::assert(
                "Not allowed until the core-2604 hardfork",
            ));
        }
        let pool_id = op.pool.to_object_id();
        let pool = db.get::<LiquidityPoolObject>(pool_id)?.clone();
        let share_asset = db.get::<AssetObject>(pool.share_asset.to_object_id())?.clone();
        if share_asset.issuer != op.account {
            return Err(ChainError::assert(
                "The account is not the owner of the liquidity pool",
            ));
        }
        if op.taker_fee_percent.is_some()
            && !(pool.withdrawal_fee_percent == 0
                || (op.withdrawal_fee_percent.is_some() && op.withdrawal_fee_percent == Some(0)))
        {
            return Err(ChainError::assert(
                "Taker fee percent can only be updated if withdrawal fee percent is zero or \
                 withdrawal fee percent is to be updated to zero at the same time",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.modify::<LiquidityPoolObject, _>(pool_id, |object| {
            if let Some(taker) = op.taker_fee_percent {
                object.taker_fee_percent = taker;
            }
            if let Some(withdrawal) = op.withdrawal_fee_percent {
                object.withdrawal_fee_percent = withdrawal;
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `liquidity_pool_deposit_evaluator`.
pub struct LiquidityPoolDepositEvaluator;

impl OperationEvaluator for LiquidityPoolDepositEvaluator {
    fn operation_type(&self) -> u64 {
        61 // liquidity_pool_deposit
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolDeposit(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_deposit evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let pool_id = op.pool.to_object_id();
        let pool = db.get::<LiquidityPoolObject>(pool_id)?.clone();
        if op.amount_a.asset_id != pool.asset_a {
            return Err(ChainError::assert("Asset type A mismatch"));
        }
        if op.amount_b.asset_id != pool.asset_b {
            return Err(ChainError::assert("Asset type B mismatch"));
        }
        if !((pool.balance_a == 0) == (pool.balance_b == 0)) {
            return Err(ChainError::assert("Internal error"));
        }
        let share_asset = db.get::<AssetObject>(pool.share_asset.to_object_id())?.clone();
        if !share_asset.can_create_new_supply() {
            return Err(ChainError::assert(
                "Can not create new supply for the share asset",
            ));
        }
        if pool.balance_a == 0 && share_asset.issuer != op.account {
            return Err(ChainError::assert(
                "The initial deposit can only be done by the pool owner",
            ));
        }
        let share_dynamic_id = share_asset.dynamic_asset_data_id.to_object_id();
        let share_dynamic = db.get::<AssetDynamicDataObject>(share_dynamic_id)?.clone();
        if !((pool.balance_a == 0) == (share_dynamic.current_supply == 0)) {
            return Err(ChainError::assert("Internal error"));
        }
        if !(share_dynamic.current_supply < share_asset.options.max_supply.get()) {
            return Err(ChainError::assert(
                "Can not create new supply for the share asset",
            ));
        }
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &share_asset) {
            return Err(ChainError::assert(
                "The account is unauthorized by the share asset",
            ));
        }
        let asset_a = db.get::<AssetObject>(pool.asset_a.to_object_id())?.clone();
        if !is_authorized_asset(db, payer, &asset_a) {
            return Err(ChainError::assert("The account is unauthorized by asset A"));
        }
        let asset_b = db.get::<AssetObject>(pool.asset_b.to_object_id())?.clone();
        if !is_authorized_asset(db, payer, &asset_b) {
            return Err(ChainError::assert("The account is unauthorized by asset B"));
        }

        let pool_receives_a;
        let pool_receives_b;
        let account_receives;
        if pool.balance_a == 0 {
            let share_amount = std::cmp::max(op.amount_a.amount.get(), op.amount_b.amount.get());
            if !(share_amount <= share_asset.options.max_supply.get()) {
                return Err(ChainError::assert(
                    "For initial deposit, each amount of the two assets in the pool should not be \
                     greater than the maximum supply of the share asset",
                ));
            }
            pool_receives_a = op.amount_a;
            pool_receives_b = op.amount_b;
            account_receives = Asset::new(share_amount, pool.share_asset);
        } else {
            let max_new_supply =
                share_asset.options.max_supply.get() - share_dynamic.current_supply;
            let supply128 = share_dynamic.current_supply as u128;
            let new_supply_if_a = supply128
                .wrapping_mul(op.amount_a.amount.get() as u128)
                / (pool.balance_a as u128);
            let new_supply_if_b = supply128
                .wrapping_mul(op.amount_b.amount.get() as u128)
                / (pool.balance_b as u128);
            let new_supply = std::cmp::min(
                std::cmp::min(new_supply_if_a, new_supply_if_b),
                max_new_supply as u128,
            );
            if !(new_supply > 0) {
                return Err(ChainError::assert("Aborting due to zero outcome"));
            }
            let a128 = new_supply
                .wrapping_mul(pool.balance_a as u128)
                .wrapping_add(supply128)
                .wrapping_sub(1)
                / supply128;
            if !(a128 <= op.amount_a.amount.get() as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            pool_receives_a = Asset::new(a128 as i64, pool.asset_a);
            let b128 = new_supply
                .wrapping_mul(pool.balance_b as u128)
                .wrapping_add(supply128)
                .wrapping_sub(1)
                / supply128;
            if !(b128 <= op.amount_b.amount.get() as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            pool_receives_b = Asset::new(b128 as i64, pool.asset_b);
            account_receives = Asset::new(new_supply as i64, pool.share_asset);
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(op.account, pool_receives_a.checked_neg().map_err(ChainError::Exception)?)?;
        db.adjust_balance(op.account, pool_receives_b.checked_neg().map_err(ChainError::Exception)?)?;
        db.adjust_balance(op.account, account_receives)?;

        db.modify::<LiquidityPoolObject, _>(pool_id, |object| {
            object.balance_a += pool_receives_a.amount.get();
            object.balance_b += pool_receives_b.amount.get();
            object.update_virtual_value();
        })?;
        db.modify::<AssetDynamicDataObject, _>(share_dynamic_id, |data| {
            data.current_supply += account_receives.amount.get();
        })?;

        {
            let pool = db.get::<LiquidityPoolObject>(pool_id)?;
            if !(pool.balance_a > 0 && pool.balance_b > 0) {
                return Err(ChainError::assert("Internal error"));
            }
            let dynamic = db.get::<AssetDynamicDataObject>(share_dynamic_id)?;
            if !(dynamic.current_supply > 0) {
                return Err(ChainError::assert("Internal error"));
            }
        }

        let mut result = GenericExchangeOperationResult::default();
        result.paid.push(pool_receives_a);
        result.paid.push(pool_receives_b);
        result.received.push(account_receives);

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::GenericExchange(result))
    }
}

/// The `OperationEvaluator` of `liquidity_pool_withdraw_evaluator`.
pub struct LiquidityPoolWithdrawEvaluator;

impl OperationEvaluator for LiquidityPoolWithdrawEvaluator {
    fn operation_type(&self) -> u64 {
        62 // liquidity_pool_withdraw
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolWithdraw(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_withdraw evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let pool_id = op.pool.to_object_id();
        let pool = db.get::<LiquidityPoolObject>(pool_id)?.clone();
        if op.share_amount.asset_id != pool.share_asset {
            return Err(ChainError::assert("Share asset type mismatch"));
        }
        if !(pool.balance_a > 0 && pool.balance_b > 0) {
            return Err(ChainError::assert("The pool has not been initialized"));
        }
        let share_asset = db.get::<AssetObject>(pool.share_asset.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &share_asset) {
            return Err(ChainError::assert(
                "The account is unauthorized by the share asset",
            ));
        }
        let asset_a = db.get::<AssetObject>(pool.asset_a.to_object_id())?.clone();
        if !is_authorized_asset(db, payer, &asset_a) {
            return Err(ChainError::assert("The account is unauthorized by asset A"));
        }
        let asset_b = db.get::<AssetObject>(pool.asset_b.to_object_id())?.clone();
        if !is_authorized_asset(db, payer, &asset_b) {
            return Err(ChainError::assert("The account is unauthorized by asset B"));
        }
        let share_dynamic_id = share_asset.dynamic_asset_data_id.to_object_id();
        let share_dynamic = db.get::<AssetDynamicDataObject>(share_dynamic_id)?.clone();
        if !(share_dynamic.current_supply >= op.share_amount.amount.get()) {
            return Err(ChainError::assert(
                "Can not withdraw an amount that is more than the current supply",
            ));
        }

        let pool_pays_a;
        let pool_pays_b;
        let fee_a;
        let fee_b;
        if share_dynamic.current_supply == op.share_amount.amount.get() {
            pool_pays_a = Asset::new(pool.balance_a, pool.asset_a);
            pool_pays_b = Asset::new(pool.balance_b, pool.asset_b);
            fee_a = Asset::new(0, pool.asset_a);
            fee_b = Asset::new(0, pool.asset_b);
        } else {
            let share128 = op.share_amount.amount.get() as u128;
            let supply128 = share_dynamic.current_supply as u128;
            let mut a128 = share128.wrapping_mul(pool.balance_a as u128) / supply128;
            if !(a128 < pool.balance_a as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            let fee_a128 = a128
                .wrapping_mul(u128::from(pool.withdrawal_fee_percent))
                / protocol::types::config::HUNDRED_PERCENT as u128;
            if !(fee_a128 <= a128) {
                return Err(ChainError::assert(
                    "Withdrawal fee percent of the pool is too high",
                ));
            }
            a128 -= fee_a128;
            let mut b128 = share128.wrapping_mul(pool.balance_b as u128) / supply128;
            if !(b128 < pool.balance_b as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            let fee_b128 = b128
                .wrapping_mul(u128::from(pool.withdrawal_fee_percent))
                / protocol::types::config::HUNDRED_PERCENT as u128;
            if !(fee_b128 <= b128) {
                return Err(ChainError::assert(
                    "Withdrawal fee percent of the pool is too high",
                ));
            }
            b128 -= fee_b128;
            if !(a128 > 0 || b128 > 0) {
                return Err(ChainError::assert("Aborting due to zero outcome"));
            }
            pool_pays_a = Asset::new(a128 as i64, pool.asset_a);
            pool_pays_b = Asset::new(b128 as i64, pool.asset_b);
            fee_a = Asset::new(fee_a128 as i64, pool.asset_a);
            fee_b = Asset::new(fee_b128 as i64, pool.asset_b);
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let share_amount = op.share_amount;
        db.adjust_balance(
            op.account,
            share_amount.checked_neg().map_err(ChainError::Exception)?,
        )?;
        if pool_pays_a.amount.get() > 0 {
            db.adjust_balance(op.account, pool_pays_a)?;
        }
        if pool_pays_b.amount.get() > 0 {
            db.adjust_balance(op.account, pool_pays_b)?;
        }
        db.modify::<AssetDynamicDataObject, _>(share_dynamic_id, |data| {
            data.current_supply -= share_amount.amount.get();
        })?;
        db.modify::<LiquidityPoolObject, _>(pool_id, |object| {
            object.balance_a -= pool_pays_a.amount.get();
            object.balance_b -= pool_pays_b.amount.get();
            object.update_virtual_value();
        })?;
        {
            let pool = db.get::<LiquidityPoolObject>(pool_id)?;
            if !((pool.balance_a == 0) == (pool.balance_b == 0)) {
                return Err(ChainError::assert("Internal error"));
            }
            let dynamic = db.get::<AssetDynamicDataObject>(share_dynamic_id)?;
            if !((pool.balance_a == 0) == (dynamic.current_supply == 0)) {
                return Err(ChainError::assert("Internal error"));
            }
        }

        let mut result = GenericExchangeOperationResult::default();
        result.paid.push(share_amount);
        result.received.push(pool_pays_a);
        result.received.push(pool_pays_b);
        result.fees.push(fee_a);
        result.fees.push(fee_b);

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::GenericExchange(result))
    }
}

/// The `OperationEvaluator` of `liquidity_pool_exchange_evaluator`.
pub struct LiquidityPoolExchangeEvaluator;

impl OperationEvaluator for LiquidityPoolExchangeEvaluator {
    fn operation_type(&self) -> u64 {
        63 // liquidity_pool_exchange
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LiquidityPoolExchange(op) = op else {
            return Err(ChainError::Chain(
                "liquidity_pool_exchange evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let pool_id = op.pool.to_object_id();
        let pool = db.get::<LiquidityPoolObject>(pool_id)?.clone();
        if !(pool.balance_a > 0 && pool.balance_b > 0) {
            return Err(ChainError::assert("The pool has not been initialized"));
        }
        let sell_is_a = op.amount_to_sell.asset_id == pool.asset_a;
        if !((sell_is_a && op.min_to_receive.asset_id == pool.asset_b)
            || (op.amount_to_sell.asset_id == pool.asset_b
                && op.min_to_receive.asset_id == pool.asset_a))
        {
            return Err(ChainError::assert("Asset type mismatch"));
        }

        let asset_obj_a = db.get::<AssetObject>(pool.asset_a.to_object_id())?.clone();
        let asset_obj_b = db.get::<AssetObject>(pool.asset_b.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &asset_obj_a) {
            return Err(ChainError::assert("The account is unauthorized by asset A"));
        }
        if !is_authorized_asset(db, payer, &asset_obj_b) {
            return Err(ChainError::assert("The account is unauthorized by asset B"));
        }

        if db.head_block_time() >= hardfork_core_2350_time() {
            if !asset_obj_a.options.whitelist_markets.is_empty()
                && !asset_obj_a.options.whitelist_markets.contains(&pool.asset_b)
            {
                return Err(ChainError::assert(format!(
                    "The {}:{} market has not been whitelisted by asset {}",
                    asset_obj_a.symbol, asset_obj_b.symbol, asset_obj_a.symbol
                )));
            }
            if !asset_obj_a.options.blacklist_markets.is_empty()
                && asset_obj_a.options.blacklist_markets.contains(&pool.asset_b)
            {
                return Err(ChainError::assert(format!(
                    "The {}:{} market has been blacklisted by asset {}",
                    asset_obj_a.symbol, asset_obj_b.symbol, asset_obj_a.symbol
                )));
            }
            if !asset_obj_b.options.whitelist_markets.is_empty()
                && !asset_obj_b.options.whitelist_markets.contains(&pool.asset_a)
            {
                return Err(ChainError::assert(format!(
                    "The {}:{} market has not been whitelisted by asset {}",
                    asset_obj_a.symbol, asset_obj_b.symbol, asset_obj_b.symbol
                )));
            }
            if !asset_obj_b.options.blacklist_markets.is_empty()
                && asset_obj_b.options.blacklist_markets.contains(&pool.asset_a)
            {
                return Err(ChainError::assert(format!(
                    "The {}:{} market has been blacklisted by asset {}",
                    asset_obj_a.symbol, asset_obj_b.symbol, asset_obj_b.symbol
                )));
            }
        }

        let pool_receives_asset = if sell_is_a { &asset_obj_a } else { &asset_obj_b };
        let pool_pays_asset = if sell_is_a { &asset_obj_b } else { &asset_obj_a };

        let maker_market_fee = db.calculate_market_fee(
            pool_receives_asset,
            &op.amount_to_sell,
            true,
        )?;
        if !maker_market_fee
            .checked_lt(&op.amount_to_sell)
            .map_err(ChainError::Exception)?
        {
            return Err(ChainError::assert(
                "Aborting since the maker market fee of the selling asset is too high",
            ));
        }
        let pool_receives = op
            .amount_to_sell
            .checked_sub(&maker_market_fee)
            .map_err(ChainError::Exception)?;

        let delta: u128;
        if sell_is_a {
            let new_balance_a = pool.balance_a + pool_receives.amount.get();
            let new_balance_b = (pool.virtual_value.0 + new_balance_a as u128 - 1)
                / new_balance_a as u128;
            if !(new_balance_b <= pool.balance_b as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            delta = pool.balance_b as u128 - new_balance_b;
        } else {
            let new_balance_b = pool.balance_b + pool_receives.amount.get();
            let new_balance_a = (pool.virtual_value.0 + new_balance_b as u128 - 1)
                / new_balance_b as u128;
            if !(new_balance_a <= pool.balance_a as u128) {
                return Err(ChainError::assert("Internal error"));
            }
            delta = pool.balance_a as u128 - new_balance_a;
        }

        let pool_taker_fee = delta
            .wrapping_mul(u128::from(pool.taker_fee_percent))
            / protocol::types::config::HUNDRED_PERCENT as u128;
        if !(pool_taker_fee <= delta) {
            return Err(ChainError::assert("Taker fee percent of the pool is too high"));
        }
        let pool_pays = Asset::new(
            (delta - pool_taker_fee) as i64,
            op.min_to_receive.asset_id,
        );
        let taker_market_fee = db.calculate_market_fee(pool_pays_asset, &pool_pays, false)?;
        if !taker_market_fee
            .checked_le(&pool_pays)
            .map_err(ChainError::Exception)?
        {
            return Err(ChainError::assert(
                "Market fee should not be greater than the amount to receive",
            ));
        }
        let account_receives = pool_pays
            .checked_sub(&taker_market_fee)
            .map_err(ChainError::Exception)?;
        if !(account_receives.amount.get() >= op.min_to_receive.amount.get()) {
            return Err(crate::database::graphene_error(
                chain_types::exceptions::LIQUIDITY_POOL_EXCHANGE_UNFILLABLE_PRICE,
                "Unable to exchange at expected price",
            ));
        }
        let pool_taker_fee = Asset::new(pool_taker_fee as i64, op.min_to_receive.asset_id);

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.account,
            op.amount_to_sell.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.adjust_balance(op.account, account_receives)?;

        let share_issuer = {
            let share_asset = db.get::<AssetObject>(pool.share_asset.to_object_id())?.clone();
            db.get::<AccountObject>(share_asset.issuer.to_object_id())?.clone()
        };
        let fee_payer = db
            .get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?
            .clone();
        let receives_asset = pool_receives_asset.clone();
        let pays_asset = pool_pays_asset.clone();
        db.pay_market_fees(
            Some(&share_issuer),
            &receives_asset,
            op.amount_to_sell,
            true,
            Some(&maker_market_fee),
        )?;
        db.pay_market_fees(
            Some(&fee_payer),
            &pays_asset,
            pool_pays,
            false,
            Some(&taker_market_fee),
        )?;

        let old_virtual_value = pool.virtual_value.0;
        if sell_is_a {
            let receives = pool_receives.amount.get();
            let pays = pool_pays.amount.get();
            db.modify::<LiquidityPoolObject, _>(pool_id, |object| {
                object.balance_a += receives;
                object.balance_b -= pays;
                object.update_virtual_value();
            })?;
        } else {
            let receives = pool_receives.amount.get();
            let pays = pool_pays.amount.get();
            db.modify::<LiquidityPoolObject, _>(pool_id, |object| {
                object.balance_b += receives;
                object.balance_a -= pays;
                object.update_virtual_value();
            })?;
        }

        {
            let pool = db.get::<LiquidityPoolObject>(pool_id)?;
            if !(pool.balance_a > 0 && pool.balance_b > 0) {
                return Err(ChainError::assert("Internal error"));
            }
            if !(pool.virtual_value.0 >= old_virtual_value) {
                return Err(ChainError::assert("Internal error"));
            }
        }

        let mut result = GenericExchangeOperationResult::default();
        result.paid.push(op.amount_to_sell);
        result.received.push(account_receives);
        result.fees.push(maker_market_fee);
        result.fees.push(taker_market_fee);
        result.fees.push(pool_taker_fee);

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::GenericExchange(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::helpers::TimePointSec;
    use protocol::types::ids::{AccountId, AssetId, LiquidityPoolId};

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_700_143_200);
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

    fn share_asset(db: &mut Database, owner: AccountId, symbol: &str) -> AssetId {
        let dynamic = db
            .create::<AssetDynamicDataObject, _>(|_| {})
            .unwrap();
        let asset = db
            .create::<AssetObject, _>(|asset| {
                asset.symbol = symbol.to_string();
                asset.issuer = owner;
                asset.dynamic_asset_data_id =
                    chain_types::impl_ids::AssetDynamicDataId::from_object_id(dynamic).unwrap();
            })
            .unwrap();
        AssetId::from_object_id(asset).unwrap()
    }

    #[test]
    fn create_binds_the_share_asset() {
        let (mut db, alice) = fixture();
        let share = share_asset(&mut db, alice, "SHARE");
        let op = LiquidityPoolCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            account: alice,
            asset_a: AssetId::default(),
            asset_b: AssetId::default(),
            share_asset: share,
            taker_fee_percent: 10,
            withdrawal_fee_percent: 20,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let result = LiquidityPoolCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::LiquidityPoolCreate(op), true)
            .unwrap();
        let OperationResult::Generic(result) = result else {
            panic!("expected a generic result");
        };
        let pool_id = result.new_objects.as_slice()[0];
        let pool = db.get::<LiquidityPoolObject>(pool_id).unwrap();
        assert_eq!(pool.taker_fee_percent, 10);
        assert_eq!(
            db.get::<AssetObject>(share.to_object_id()).unwrap().for_liquidity_pool,
            Some(protocol::types::ids::LiquidityPoolId::from_object_id(pool_id).unwrap())
        );
        assert_eq!(pool.base.id, pool_id);
        let _ = LiquidityPoolId::from_object_id(pool_id).unwrap();
    }

    #[test]
    fn deposit_then_withdraw_the_whole_pool() {
        let (mut db, alice) = fixture();
        let core = AssetId::default();
        let usd = share_asset(&mut db, alice, "USD");
        let share = share_asset(&mut db, alice, "SHARE");
        db.adjust_balance(alice, Asset::new(100, core)).unwrap();
        db.adjust_balance(alice, Asset::new(50, usd)).unwrap();
        let pool_id = db
            .create::<LiquidityPoolObject, _>(|pool| {
                pool.asset_a = core;
                pool.asset_b = usd;
                pool.share_asset = share;
            })
            .unwrap();
        let pool = LiquidityPoolId::from_object_id(pool_id).unwrap();

        let deposit = LiquidityPoolDepositOperation {
            fee: Asset::new(0, core),
            account: alice,
            pool,
            amount_a: Asset::new(100, core),
            amount_b: Asset::new(50, usd),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        LiquidityPoolDepositEvaluator
            .evaluate(&mut db, &mut state, &Operation::LiquidityPoolDeposit(deposit), true)
            .unwrap();
        let pool_object = db.get::<LiquidityPoolObject>(pool_id).unwrap();
        assert_eq!(pool_object.balance_a, 100);
        assert_eq!(pool_object.balance_b, 50);
        let share_dynamic_id = db
            .get::<AssetObject>(share.to_object_id())
            .unwrap()
            .dynamic_asset_data_id
            .to_object_id();
        assert_eq!(
            db.get::<AssetDynamicDataObject>(share_dynamic_id)
                .unwrap()
                .current_supply,
            100
        );

        let withdraw = LiquidityPoolWithdrawOperation {
            fee: Asset::new(0, core),
            account: alice,
            pool,
            share_amount: Asset::new(100, share),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        LiquidityPoolWithdrawEvaluator
            .evaluate(&mut db, &mut state, &Operation::LiquidityPoolWithdraw(withdraw), true)
            .unwrap();
        let pool_object = db.get::<LiquidityPoolObject>(pool_id).unwrap();
        assert_eq!(pool_object.balance_a, 0);
        assert_eq!(pool_object.balance_b, 0);
        assert_eq!(
            db.get::<AssetDynamicDataObject>(share_dynamic_id)
                .unwrap()
                .current_supply,
            0
        );
        assert_eq!(db.get_balance(alice, core).unwrap(), Asset::new(100, core));
        assert_eq!(db.get_balance(alice, usd).unwrap(), Asset::new(50, usd));
    }

    #[test]
    fn create_rejects_a_market_issued_share_asset() {
        let (mut db, alice) = fixture();
        let dynamic = db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let bitasset = db.create::<crate::asset::AssetBitassetDataObject, _>(|_| {}).unwrap();
        let share = db
            .create::<AssetObject, _>(|asset| {
                asset.issuer = alice;
                asset.dynamic_asset_data_id =
                    chain_types::impl_ids::AssetDynamicDataId::from_object_id(dynamic).unwrap();
                asset.bitasset_data_id =
                    Some(chain_types::impl_ids::AssetBitassetDataId::from_object_id(bitasset).unwrap());
            })
            .unwrap();
        let op = LiquidityPoolCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            account: alice,
            asset_a: AssetId::default(),
            asset_b: AssetId::default(),
            share_asset: AssetId::from_object_id(share).unwrap(),
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(LiquidityPoolCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::LiquidityPoolCreate(op), true)
            .is_err());
    }
}
