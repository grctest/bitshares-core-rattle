//! Market operation evaluators, port of `libraries/chain/market_evaluator.cpp`.
//!
//! The evaluators here are `limit_order_create`, `limit_order_update`,
//! `limit_order_cancel`, `call_order_update` and `bid_collateral`. They plug
//! into the [`OperationEvaluator`] registry of [`crate::db_init`].
//!
//! The C++ `generic_evaluator` / `evaluator<T>` fee machinery
//! (`evaluator.cpp` / `evaluator.hpp`) is not a separate module in this wave,
//! so the parts the market evaluators use are ported here as free functions
//! ([`prepare_fee`], [`convert_fee`], [`pay_fee`]). The `is_authorized_asset`
//! check is the one in [`crate::db_market`] until the evaluator wave gives it
//! its own module.
//!
//! Deliberate differences: exceptions become [`ChainError`] values; the C++
//! evaluator object keeps `_order`, `call_ptr` and the fee fields between
//! `do_evaluate` and `do_apply`, while here the state is returned from the
//! evaluate helper and passed to the apply helper.

use protocol::asset::asset::{Asset, Price};

use crate::prelude::*;
use protocol::asset::market::{
    BidCollateralOperation, CallOrderUpdateOperation, LimitOrderAutoAction,
    LimitOrderCancelOperation, LimitOrderCreateOperation, LimitOrderUpdateOperation,
};
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

use crate::account::{AccountObject, AccountStatisticsObject};
use crate::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::hardfork::{
    hardfork_445_time, hardfork_core_1270_time, hardfork_core_1604_time, hardfork_core_1692_time,
    hardfork_core_216_time, hardfork_core_2467_time,
    hardfork_core_2481_time, hardfork_core_2535_time, hardfork_core_604_time,
    hardfork_core_606_time, hardfork_core_625_time, hardfork_core_973_time,
};
use crate::helpers::ShareType;
use crate::market::{
    CallOrderIndex, CallOrderObject, CollateralBidIndex, CollateralBidObject, LimitOrderObject,
};

/// The state of `generic_evaluator` that the C++ keeps between `evaluate` and
/// `apply`.
struct FeeState {
    /// `fee_from_account`.
    fee_from_account: Asset,
    /// `core_fee_paid`.
    core_fee_paid: ShareType,
    /// `fee_paying_account`.
    fee_paying_account: AccountId,
    /// `fee_asset`.
    fee_asset_id: AssetId,
    /// `fee_asset_dyn_data`.
    fee_asset_dynamic_id: ObjectIdType,
}

/// `generic_evaluator::prepare_fee(account_id, fee)`.
fn prepare_fee(
    db: &Database,
    account_id: AccountId,
    fee: Asset,
) -> Result<FeeState, ChainError> {
    if fee.amount.get() < 0 {
        return Err(ChainError::assert("fee must not be negative"));
    }
    let fee_paying_account = db.get::<AccountObject>(account_id.to_object_id())?.clone();
    let fee_asset = db.get::<AssetObject>(fee.asset_id.to_object_id())?.clone();
    let fee_asset_dynamic_id = fee_asset.dynamic_asset_data_id.to_object_id();
    let fee_asset_dynamic = db.get::<AssetDynamicDataObject>(fee_asset_dynamic_id)?.clone();

    if !is_authorized_asset(db, &fee_paying_account, &fee_asset) {
        return Err(ChainError::Chain(format!(
            "Account {account_id} '{}' attempted to pay fee by using asset {} '{}', \
             which is unauthorized due to whitelist / blacklist",
            fee_paying_account.name, fee_asset.get_id(), fee_asset.symbol
        )));
    }

    let core_fee_paid = if fee.asset_id == AssetId::default() {
        fee.amount.get()
    } else {
        let fee_from_pool = crate::db_market::multiply_assets(&fee, &fee_asset.options.core_exchange_rate)?;
        if fee_from_pool.asset_id != AssetId::default() {
            return Err(ChainError::assert(
                "fee asset core exchange rate does not convert to CORE",
            ));
        }
        if fee_from_pool.amount.get() > fee_asset_dynamic.fee_pool {
            return Err(ChainError::Chain(format!(
                "Fee pool balance of '{}' is less than the {} required to convert {}",
                fee_asset.symbol, fee_from_pool.amount.get(), fee.amount.get()
            )));
        }
        fee_from_pool.amount.get()
    };

    Ok(FeeState {
        fee_from_account: fee,
        core_fee_paid,
        fee_paying_account: account_id,
        fee_asset_id: fee.asset_id,
        fee_asset_dynamic_id,
    })
}

/// `generic_evaluator::convert_fee()`.
fn convert_fee(db: &mut Database, state: &FeeState) -> Result<(), ChainError> {
    if state.fee_asset_id != AssetId::default() {
        let fee = state.fee_from_account;
        let core = state.core_fee_paid;
        db.modify::<AssetDynamicDataObject, _>(state.fee_asset_dynamic_id, |dynamic| {
            dynamic.accumulated_fees += fee.amount.get();
            dynamic.fee_pool -= core;
        })?;
    }
    Ok(())
}

/// `generic_evaluator::pay_fee()`: route the fee to the payer's statistics.
fn pay_fee_for(
    db: &mut Database,
    fee_paying_account: AccountId,
    core_fee_paid: ShareType,
) -> Result<(), ChainError> {
    let stats_id = db.get_account_stats_by_owner(fee_paying_account).base.id;
    let threshold = db
        .get_global_properties()
        .parameters
        .cashback_vesting_threshold
        .get();
    db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
        statistics.pay_fee(core_fee_paid, threshold);
    })?;
    Ok(())
}

/// The `OperationEvaluator` of `limit_order_create_evaluator`.
pub struct LimitOrderCreateEvaluator;

impl LimitOrderCreateEvaluator {
    fn do_evaluate(
        &self,
        db: &Database,
        op: &LimitOrderCreateOperation,
    ) -> Result<(), ChainError> {
        let head_time = db.head_block_time();

        if let Some(on_fill) = &op.extensions.value.on_fill {
            if head_time < hardfork_core_2535_time() {
                return Err(ChainError::assert(
                    "The on_fill extension is not allowed until the core-2535 hardfork",
                ));
            }
            if on_fill.len() != 1 {
                return Err(ChainError::assert(
                    "The on_fill action list must contain only one action until expanded in a future hardfork",
                ));
            }
            let take_profit_action = match &on_fill[0] {
                LimitOrderAutoAction::CreateTakeProfitOrder(action) => action,
            };
            if db
                .find_object(take_profit_action.fee_asset_id.to_object_id())
                .is_none()
            {
                return Err(ChainError::assert("Fee asset does not exist"));
            }
        }

        if op.expiration.sec_since_epoch() < head_time.sec_since_epoch() {
            return Err(ChainError::assert("order expiration is in the past"));
        }

        let seller = db.get::<AccountObject>(op.seller.to_object_id())?.clone();
        let sell_asset = db.get::<AssetObject>(op.amount_to_sell.asset_id.to_object_id())?.clone();
        let receive_asset = db.get::<AssetObject>(op.min_to_receive.asset_id.to_object_id())?.clone();

        if !sell_asset.options.whitelist_markets.is_empty() {
            if !sell_asset
                .options
                .whitelist_markets
                .contains(&receive_asset.get_id())
            {
                return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                    chain_types::exceptions::LIMIT_ORDER_CREATE_MARKET_NOT_WHITELISTED,
                    "This market has not been whitelisted by the selling asset",
                )));
            }
        }
        if !sell_asset.options.blacklist_markets.is_empty() {
            if sell_asset
                .options
                .blacklist_markets
                .contains(&receive_asset.get_id())
            {
                return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                    chain_types::exceptions::LIMIT_ORDER_CREATE_MARKET_BLACKLISTED,
                    "This market has been blacklisted by the selling asset",
                )));
            }
        }

        if !is_authorized_asset(db, &seller, &sell_asset) {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_CREATE_SELLING_ASSET_UNAUTHORIZED,
                "The account is not allowed to transact the selling asset",
            )));
        }
        if !is_authorized_asset(db, &seller, &receive_asset) {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_CREATE_RECEIVING_ASSET_UNAUTHORIZED,
                "The account is not allowed to transact the receiving asset",
            )));
        }

        let balance = db.get_balance(op.seller, op.amount_to_sell.asset_id)?;
        if !balance
            .checked_ge(&op.amount_to_sell)
            .map_err(ChainError::Exception)?
        {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_CREATE_INSUFFICIENT_BALANCE,
                "insufficient balance",
            )));
        }
        Ok(())
    }

    /// `limit_order_create_evaluator::do_apply`.
    fn do_apply(
        &self,
        db: &mut Database,
        op: &LimitOrderCreateOperation,
        deferred_fee: ShareType,
        deferred_paid_fee: Asset,
    ) -> Result<OperationResult, ChainError> {
        if op.amount_to_sell.asset_id == AssetId::default() {
            let stats_id = db.get_account_stats_by_owner(op.seller).base.id;
            let amount = op.amount_to_sell.amount.get();
            db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.total_core_in_orders += amount;
            })?;
        }

        db.adjust_balance(op.seller, op.amount_to_sell.checked_neg().map_err(ChainError::Exception)?)?;

        let price = op.get_price().map_err(ChainError::Exception)?;
        let order_id = db.create::<LimitOrderObject, _>(|order| {
            order.seller = op.seller;
            order.for_sale = op.amount_to_sell.amount.get();
            order.sell_price = price;
            order.expiration = op.expiration.into();
            order.deferred_fee = deferred_fee;
            order.deferred_paid_fee = deferred_paid_fee;
            if let Some(on_fill) = &op.extensions.value.on_fill {
                order.on_fill = on_fill.clone();
            }
        })?;

        let next_maintenance_time =
            db.get_dynamic_global_properties().next_maintenance_time;
        let filled = if next_maintenance_time <= hardfork_core_625_time() {
            db.apply_order_before_hardfork_625(order_id)?
        } else {
            db.apply_order(order_id)?
        };

        if op.fill_or_kill && !filled {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_CREATE_KILL_UNFILLED,
                "Killing limit order due to unable to fill",
            )));
        }

        Ok(OperationResult::ObjectId(order_id))
    }
}

impl OperationEvaluator for LimitOrderCreateEvaluator {
    fn operation_type(&self) -> u64 {
        1 // limit_order_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LimitOrderCreate(op) = op else {
            return Err(ChainError::Chain(
                "limit_order_create evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.seller, op.fee)?;
        crate::evaluator::check_fee(eval_state, fee_state.core_fee_paid, || {
            db.current_fee_schedule()
                .calculate_fee(op)
                .map(|asset| asset.amount.get())
                .map_err(ChainError::Exception)
        })?;

        self.do_evaluate(db, op)?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        // convert_fee()
        if db.head_block_time() <= hardfork_core_604_time() {
            convert_fee(db, &fee_state)?;
        } else if fee_state.fee_asset_id != AssetId::default() {
            let core = fee_state.core_fee_paid;
            db.modify::<AssetDynamicDataObject, _>(
                fee_state.fee_asset_dynamic_id,
                |dynamic| dynamic.fee_pool -= core,
            )?;
        }

        // pay_fee()
        let mut deferred_fee = 0;
        let mut deferred_paid_fee = Asset::default();
        if db.head_block_time() <= hardfork_445_time() {
            pay_fee_for(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;
        } else {
            deferred_fee = fee_state.core_fee_paid;
            if db.head_block_time() > hardfork_core_604_time()
                && fee_state.fee_asset_id != AssetId::default()
            {
                deferred_paid_fee = fee_state.fee_from_account;
            }
        }

        let result = self.do_apply(db, op, deferred_fee, deferred_paid_fee)?;

        db.adjust_balance(
            op.seller,
            fee_state
                .fee_from_account
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;

        Ok(result)
    }
}

/// The `OperationEvaluator` of `limit_order_cancel_evaluator`.
pub struct LimitOrderCancelEvaluator;

impl OperationEvaluator for LimitOrderCancelEvaluator {
    fn operation_type(&self) -> u64 {
        2 // limit_order_cancel
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LimitOrderCancel(op) = op else {
            return Err(ChainError::Chain(
                "limit_order_cancel evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.fee_paying_account, op.fee)?;
        crate::evaluator::check_fee(eval_state, fee_state.core_fee_paid, || {
            db.current_fee_schedule()
                .calculate_fee(op)
                .map(|asset| asset.amount.get())
                .map_err(ChainError::Exception)
        })?;

        let order = db
            .find::<LimitOrderObject>(op.order.to_object_id())?
            .cloned()
            .ok_or_else(|| {
                ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                    chain_types::exceptions::LIMIT_ORDER_CANCEL_NONEXIST_ORDER,
                    format!("Limit order {} does not exist", op.order),
                ))
            })?;
        if order.seller != op.fee_paying_account {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_CANCEL_OWNER_MISMATCH,
                format!("Limit order {} is owned by someone else", op.order),
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee_for(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        let base_asset = order.sell_price.base.asset_id;
        let quote_asset = order.sell_price.quote.asset_id;
        let refunded = order.amount_for_sale();

        crate::db_market::cancel_limit_order(db, order.base.id, false, false)?;

        if db.get_dynamic_global_properties().next_maintenance_time
            <= hardfork_core_606_time()
        {
            db.check_call_orders(base_asset)?;
            db.check_call_orders(quote_asset)?;
        }

        db.adjust_balance(
            op.fee_paying_account,
            fee_state
                .fee_from_account
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;

        Ok(OperationResult::Asset(refunded))
    }
}

/// The state that `call_order_update_evaluator::do_evaluate` computes for
/// `do_apply`.
struct CallUpdateState {
    /// `_closing_order`.
    closing_order: bool,
    /// `call_ptr`, when an existing order was found.
    call_id: Option<ObjectIdType>,
    /// `new_collateral`.
    new_collateral: ShareType,
    /// `new_debt`.
    new_debt: ShareType,
    /// The existing order's collateralization before the update.
    old_collateralization: Option<Price>,
    /// The existing order's debt before the update.
    old_debt: Option<ShareType>,
}

/// The `OperationEvaluator` of `call_order_update_evaluator`.
pub struct CallOrderUpdateEvaluator;

impl CallOrderUpdateEvaluator {
    fn do_evaluate(
        &self,
        db: &Database,
        op: &CallOrderUpdateOperation,
    ) -> Result<CallUpdateState, ChainError> {
        let next_maintenance_time =
            db.get_dynamic_global_properties().next_maintenance_time;

        let debt_asset = db.get::<AssetObject>(op.delta_debt.asset_id.to_object_id())?.clone();
        if !debt_asset.is_market_issued() {
            return Err(ChainError::Chain(format!(
                "Unable to cover {} as it is not a collateralized asset.",
                debt_asset.symbol
            )));
        }

        if op.delta_debt.amount.get() > 0 && !debt_asset.can_create_new_supply() {
            return Err(ChainError::Chain("Can not create new supply".to_string()));
        }

        let dynamic_id = debt_asset.dynamic_asset_data_id.to_object_id();
        let dynamic = db.get::<AssetDynamicDataObject>(dynamic_id)?.clone();

        // There are instances of assets exceeding max_supply before hf 1465.
        if next_maintenance_time > crate::hardfork::hardfork_core_1465_time() {
            let projected = dynamic
                .current_supply
                .checked_add(op.delta_debt.amount.get())
                .ok_or_else(|| ChainError::assert("Borrowing this quantity would exceed MAX_SUPPLY"))?;
            if projected > debt_asset.options.max_supply.get() {
                return Err(ChainError::assert(
                    "Borrowing this quantity would exceed MAX_SUPPLY",
                ));
            }
        }

        if dynamic
            .current_supply
            .checked_add(op.delta_debt.amount.get())
            .map(|value| value < 0)
            .unwrap_or(true)
        {
            return Err(ChainError::assert(
                "This transaction would bring current supply below zero.",
            ));
        }

        let bitasset = db
            .get::<AssetBitassetDataObject>(
                debt_asset
                    .bitasset_data_id
                    .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                    .to_object_id(),
            )?
            .clone();

        // If there is a settlement for this asset, no further margin positions
        // may be taken.
        if bitasset.is_globally_settled() {
            return Err(ChainError::Chain(
                "Cannot update debt position when the asset has been globally settled".to_string(),
            ));
        }

        if op.delta_collateral.asset_id != bitasset.options.short_backing_asset {
            return Err(ChainError::Chain(
                "Collateral asset type should be same as backing asset of debt asset".to_string(),
            ));
        }

        let existing_id = {
            let index = db.get_index_type::<CallOrderIndex>()?;
            index
                .indices()
                .by_account
                .find(&(op.funding_account, op.delta_debt.asset_id))
                .copied()
        };

        let mut closing_order = false;
        let mut call_id = None;
        let mut new_collateral: ShareType = 0;
        let mut new_debt: ShareType = 0;
        let mut old_collateralization = None;
        let mut old_debt = None;
        if let Some(id) = existing_id {
            // updating or closing debt position
            let call = db.get::<CallOrderObject>(id)?.clone();
            old_collateralization = Some(call.collateralization());
            old_debt = Some(call.debt);
            call_id = Some(id);
            new_collateral = call.collateral + op.delta_collateral.amount.get();
            new_debt = call.debt + op.delta_debt.amount.get();
            if new_debt == 0 {
                if new_collateral != 0 {
                    return Err(ChainError::assert(
                        "Should claim all collateral when closing debt position",
                    ));
                }
                closing_order = true;
            } else if new_collateral <= 0 || new_debt <= 0 {
                return Err(ChainError::assert(
                    "Both collateral and debt should be positive after updated a debt position if not to close it",
                ));
            }
        } else {
            // creating new debt position
            if op.delta_collateral.amount.get() <= 0 {
                return Err(ChainError::assert(
                    "Delta collateral amount of new debt position should be positive",
                ));
            }
            if op.delta_debt.amount.get() <= 0 {
                return Err(ChainError::assert(
                    "Delta debt amount of new debt position should be positive",
                ));
            }
            new_collateral = op.delta_collateral.amount.get();
            new_debt = op.delta_debt.amount.get();
        }

        if bitasset.is_prediction_market {
            if op.delta_collateral.amount.get() != op.delta_debt.amount.get() {
                return Err(ChainError::Chain(
                    "Debt amount and collateral amount should be same when updating debt position in a prediction market".to_string(),
                ));
            }
        } else if bitasset.current_feed.settlement_price.is_null()
            && !(next_maintenance_time > hardfork_core_2467_time() && closing_order)
        {
            return Err(ChainError::Chain(
                "Cannot borrow asset with no price feed.".to_string(),
            ));
        }

        // Since hard fork core-973, check asset authorization limitations.
        if db.head_block_time() >= hardfork_core_973_time() {
            let payer = db.get::<AccountObject>(op.funding_account.to_object_id())?.clone();
            if !is_authorized_asset(db, &payer, &debt_asset) {
                return Err(ChainError::Chain(
                    "The account is not allowed to transact the debt asset".to_string(),
                ));
            }
            let backing = db.get::<AssetObject>(
                bitasset.options.short_backing_asset.to_object_id(),
            )?.clone();
            if !is_authorized_asset(db, &payer, &backing) {
                return Err(ChainError::Chain(
                    "The account is not allowed to transact the collateral asset".to_string(),
                ));
            }
        }

        Ok(CallUpdateState {
            closing_order,
            call_id,
            new_collateral,
            new_debt,
            old_collateralization,
            old_debt,
        })
    }

    /// `call_order_update_evaluator::do_apply`.
    fn do_apply(
        &self,
        db: &mut Database,
        op: &CallOrderUpdateOperation,
        state: &CallUpdateState,
    ) -> Result<OperationResult, ChainError> {
        if op.delta_debt.amount.get() != 0 {
            db.adjust_balance(op.funding_account, op.delta_debt)?;
            let debt_asset_id = op.delta_debt.asset_id;
            let dynamic_id = db
                .get::<AssetObject>(debt_asset_id.to_object_id())?
                .dynamic_asset_data_id
                .to_object_id();
            let delta = op.delta_debt.amount.get();
            db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
                dynamic.current_supply += delta;
            })?;
        }

        if op.delta_collateral.amount.get() != 0 {
            db.adjust_balance(
                op.funding_account,
                op.delta_collateral.checked_neg().map_err(ChainError::Exception)?,
            )?;
            if op.delta_collateral.asset_id == AssetId::default() {
                let stats_id = db.get_account_stats_by_owner(op.funding_account).base.id;
                let delta = op.delta_collateral.amount.get();
                db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                    statistics.total_core_in_orders += delta;
                })?;
            }
        }

        let debt_asset = db.get::<AssetObject>(op.delta_debt.asset_id.to_object_id())?.clone();
        let bitasset_id = debt_asset
            .bitasset_data_id
            .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
            .to_object_id();

        if state.closing_order {
            // closing the debt position
            let call_id = state.call_id.expect("closing implies an order");
            db.remove(call_id)?;

            // Update current_feed if needed
            let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let bsrm = bitasset.get_black_swan_response_method();
            if bsrm == protocol::asset::asset_ops::BlackSwanResponseType::NoSettlement.as_u8() {
                let old_feed_price = bitasset.current_feed.settlement_price;
                db.update_bitasset_current_feed_inner(bitasset_id, true)?;
                let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                if !bitasset.current_feed.settlement_price.is_null()
                    && bitasset.current_feed.settlement_price != old_feed_price
                {
                    db.check_call_orders_full(
                        debt_asset.get_id(),
                        true,
                        false,
                        Some(bitasset_id),
                        false,
                        false,
                    )?;
                }
            }
            return Ok(OperationResult::ObjectId(call_id));
        }

        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_1270 = next_maint_time <= hardfork_core_1270_time();

        let call_id;
        if state.call_id.is_none() {
            // creating a new debt position
            let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let call_price = if before_core_hardfork_1270 {
                Price::call_price(
                    &op.delta_debt,
                    &op.delta_collateral,
                    bitasset.current_feed.maintenance_collateral_ratio,
                )
            } else {
                Price::new(
                    Asset::new(1, op.delta_collateral.asset_id),
                    Asset::new(1, op.delta_debt.asset_id),
                )
            };
            let borrower = op.funding_account;
            let collateral = op.delta_collateral.amount.get();
            let debt = op.delta_debt.amount.get();
            let target = op.extensions.value.target_collateral_ratio;
            call_id = db.create::<CallOrderObject, _>(|call| {
                call.borrower = borrower;
                call.collateral = collateral;
                call.debt = debt;
                call.call_price = call_price;
                call.target_collateral_ratio = target;
            })?;
        } else {
            // updating an existing debt position
            let id = state.call_id.unwrap();
            let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let new_collateral = state.new_collateral;
            let new_debt = state.new_debt;
            let target = op.extensions.value.target_collateral_ratio;
            let call_price = if before_core_hardfork_1270 {
                Some(Price::call_price(
                    &Asset::new(new_debt, op.delta_debt.asset_id),
                    &Asset::new(new_collateral, op.delta_collateral.asset_id),
                    bitasset.current_feed.maintenance_collateral_ratio,
                ))
            } else {
                None
            };
            db.modify::<CallOrderObject, _>(id, |call| {
                call.collateral = new_collateral;
                call.debt = new_debt;
                if let Some(price) = call_price {
                    call.call_price = price;
                }
                call.target_collateral_ratio = target;
            })?;
            call_id = id;
        }

        let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_prediction_market {
            return Ok(OperationResult::ObjectId(call_id));
        }

        // then we must check for margin calls and other issues

        let call = db.get::<CallOrderObject>(call_id)?.clone();
        let call_collateralization = call.collateralization();
        let increasing_cr = match (state.old_collateralization, state.old_debt) {
            (Some(old_collateralization), Some(old_debt)) => {
                call.debt <= old_debt && call_collateralization > old_collateralization
            }
            _ => false,
        };

        if next_maint_time > hardfork_core_2481_time() {
            if !(increasing_cr
                || call_collateralization
                    >= bitasset
                        .median_feed
                        .as_price_feed()
                        .max_short_squeeze_price()
                        .map_err(ChainError::Exception)?
                        .invert())
            {
                return Err(ChainError::Chain(
                    "Could not create a debt position which would trigger a blackswan event instantly, \
                     unless it is to increase collateral ratio of an existing debt position and \
                     is not increasing its debt amount"
                        .to_string(),
                ));
            }
        }

        // Update current_feed if needed
        let bsrm = bitasset.get_black_swan_response_method();
        if bsrm == protocol::asset::asset_ops::BlackSwanResponseType::NoSettlement.as_u8() {
            db.update_bitasset_current_feed_inner(bitasset_id, true)?;
        }

        // check to see if the order needs to be margin called now, but don't
        // allow black swans and require there to be limit orders available.
        let called_some = db.check_call_orders_full(
            debt_asset.get_id(),
            false,
            false,
            Some(bitasset_id),
            false,
            false,
        )?;
        let remaining = db.find::<CallOrderObject>(call_id)?.cloned();
        if called_some {
            if !(next_maint_time > hardfork_core_2467_time()) {
                if remaining.is_some() {
                    return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                        chain_types::exceptions::CALL_ORDER_UPDATE_UNFILLED_MARGIN_CALL,
                        "Updating call order would trigger a margin call that cannot be fully filled",
                    )));
                }
            } else if let Some(remaining) = &remaining {
                if !(increasing_cr
                    || remaining.collateralization()
                        > bitasset.current_initial_collateralization)
                {
                    return Err(ChainError::Chain(
                        "Could not create a debt position which would trigger a margin call instantly, \
                         unless the debt position is fully filled, or it is to increase collateral ratio of \
                         an existing debt position and is not increasing its debt amount, \
                         or the remaining debt position's collateral ratio is above required \
                         initial collateral ratio (ICR)"
                            .to_string(),
                    ));
                }
            }
        } else {
            // no black swan event has occurred
            let remaining = remaining.ok_or_else(|| {
                ChainError::assert("no margin call was executed and yet the call object was deleted")
            })?;
            if db.head_block_time() <= crate::hardfork::hardfork_core_583_time() {
                if !(remaining.call_price.invert()
                    < bitasset.current_feed.settlement_price)
                {
                    return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                        chain_types::exceptions::CALL_ORDER_UPDATE_UNFILLED_MARGIN_CALL,
                        "Updating call order would trigger a margin call that cannot be fully filled",
                    )));
                }
            } else {
                let mut ok = increasing_cr;
                if !ok {
                    ok = if before_core_hardfork_1270 {
                        remaining.call_price.invert() < bitasset.current_feed.settlement_price
                    } else {
                        call_collateralization > bitasset.current_initial_collateralization
                    };
                }
                if !ok {
                    return Err(ChainError::Chain(
                        "Can only increase collateral ratio without increasing debt when the debt \
                         position's collateral ratio is lower than or equal to required initial \
                         collateral ratio (ICR), if not to trigger a margin call immediately"
                            .to_string(),
                    ));
                }
            }
        }

        Ok(OperationResult::ObjectId(call_id))
    }
}

impl OperationEvaluator for CallOrderUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        3 // call_order_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CallOrderUpdate(op) = op else {
            return Err(ChainError::Chain(
                "call_order_update evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.funding_account, op.fee)?;
        crate::evaluator::check_fee(eval_state, fee_state.core_fee_paid, || {
            db.current_fee_schedule()
                .calculate_fee(op)
                .map(|asset| asset.amount.get())
                .map_err(ChainError::Exception)
        })?;

        let state = self.do_evaluate(db, op)?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee_for(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        let result = self.do_apply(db, op, &state)?;

        db.adjust_balance(
            op.funding_account,
            fee_state
                .fee_from_account
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;
        Ok(result)
    }
}

/// The `OperationEvaluator` of `bid_collateral_evaluator`.
pub struct BidCollateralEvaluator;

impl BidCollateralEvaluator {
    fn do_evaluate(
        &self,
        db: &Database,
        op: &BidCollateralOperation,
    ) -> Result<Option<ObjectIdType>, ChainError> {
        let head_time = db.head_block_time();
        if head_time <= hardfork_core_216_time() {
            return Err(ChainError::assert("Not yet!"));
        }

        let debt_asset = db.get::<AssetObject>(op.debt_covered.asset_id.to_object_id())?.clone();
        if !debt_asset.is_market_issued() {
            return Err(ChainError::Chain(format!(
                "Unable to cover {} as it is not a collateralized asset.",
                debt_asset.symbol
            )));
        }

        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        if next_maint_time > crate::hardfork::hardfork_core_2281_time()
            && !debt_asset.can_bid_collateral()
        {
            return Err(ChainError::Chain(
                "Collateral bidding is disabled for this asset".to_string(),
            ));
        }

        let bitasset = db
            .get::<AssetBitassetDataObject>(
                debt_asset
                    .bitasset_data_id
                    .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                    .to_object_id(),
            )?
            .clone();

        if !bitasset.is_globally_settled() {
            return Err(ChainError::Chain(
                "Cannot bid since the asset is not globally settled".to_string(),
            ));
        }
        if op.additional_collateral.asset_id != bitasset.options.short_backing_asset {
            return Err(ChainError::Chain(
                "Bid collateral asset mismatch".to_string(),
            ));
        }
        if bitasset.is_prediction_market {
            return Err(ChainError::Chain("Cannot bid on a prediction market!".to_string()));
        }

        let existing_id = {
            let index = db.get_index_type::<CollateralBidIndex>()?;
            index
                .indices()
                .by_account
                .find(&(op.debt_covered.asset_id, op.bidder))
                .copied()
        };
        if existing_id.is_none() && op.debt_covered.amount.get() <= 0 {
            return Err(ChainError::assert("Can't find bid to cancel?!"));
        }

        if op.additional_collateral.amount.get() > 0 {
            let collateral_balance =
                db.get_balance(op.bidder, bitasset.options.short_backing_asset)?;
            let mut check = op.additional_collateral;
            if let Some(bid_id) = existing_id {
                if head_time >= hardfork_core_1692_time() {
                    let bid = db.get::<CollateralBidObject>(bid_id)?.clone();
                    check = op
                        .additional_collateral
                        .checked_sub(&bid.get_additional_collateral())
                        .map_err(ChainError::Exception)?;
                }
            }
            if !collateral_balance
                .checked_ge(&check)
                .map_err(ChainError::Exception)?
            {
                return Err(ChainError::Chain(format!(
                    "Cannot bid {} collateral when payer only has {}",
                    op.additional_collateral.amount.get(),
                    collateral_balance.amount.get()
                )));
            }
        }

        if head_time >= hardfork_core_973_time() {
            let payer = db.get::<AccountObject>(op.bidder.to_object_id())?.clone();
            if !is_authorized_asset(db, &payer, &debt_asset) {
                return Err(ChainError::Chain(
                    "The account is not allowed to transact the debt asset".to_string(),
                ));
            }
            let backing =
                db.get::<AssetObject>(bitasset.options.short_backing_asset.to_object_id())?.clone();
            if !is_authorized_asset(db, &payer, &backing) {
                return Err(ChainError::Chain(
                    "The account is not allowed to transact the collateral asset".to_string(),
                ));
            }
        }

        Ok(existing_id)
    }

    fn do_apply(
        &self,
        db: &mut Database,
        op: &BidCollateralOperation,
        existing_id: Option<ObjectIdType>,
    ) -> Result<(), ChainError> {
        if let Some(bid_id) = existing_id {
            db.cancel_bid(bid_id, false)?;
        }

        if op.debt_covered.amount.get() == 0 {
            return Ok(());
        }

        db.adjust_balance(
            op.bidder,
            op.additional_collateral.checked_neg().map_err(ChainError::Exception)?,
        )?;

        let inv_swan_price = crate::db_market::divide_assets(
            &op.additional_collateral,
            &op.debt_covered,
        )?;
        let bidder = op.bidder;
        db.create::<CollateralBidObject, _>(|bid| {
            bid.bidder = bidder;
            bid.inv_swan_price = inv_swan_price;
        })?;
        Ok(())
    }
}

impl OperationEvaluator for BidCollateralEvaluator {
    fn operation_type(&self) -> u64 {
        45 // bid_collateral
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::BidCollateral(op) = op else {
            return Err(ChainError::Chain(
                "bid_collateral evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.bidder, op.fee)?;
        crate::evaluator::check_fee(eval_state, fee_state.core_fee_paid, || {
            db.current_fee_schedule()
                .calculate_fee(op)
                .map(|asset| asset.amount.get())
                .map_err(ChainError::Exception)
        })?;

        let existing_id = self.do_evaluate(db, op)?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee_for(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        self.do_apply(db, op, existing_id)?;

        db.adjust_balance(
            op.bidder,
            fee_state
                .fee_from_account
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `limit_order_update_evaluator`.
pub struct LimitOrderUpdateEvaluator;

impl LimitOrderUpdateEvaluator {
    fn do_evaluate(
        &self,
        db: &Database,
        op: &LimitOrderUpdateOperation,
    ) -> Result<ObjectIdType, ChainError> {
        let head_time = db.head_block_time();
        if head_time < hardfork_core_1604_time() {
            return Err(ChainError::Chain(
                "Operation has not activated yet".to_string(),
            ));
        }

        if let Some(on_fill) = &op.on_fill {
            // Assumes that HF core-1604 and HF core-2535 take place together.
            if on_fill.len() > 1 {
                return Err(ChainError::assert(
                    "The on_fill action list must contain zero or one action until expanded in a future hardfork",
                ));
            }
            if let Some(action) = on_fill.first() {
                let LimitOrderAutoAction::CreateTakeProfitOrder(take_profit_action) = action;
                if db
                    .find_object(take_profit_action.fee_asset_id.to_object_id())
                    .is_none()
                {
                    return Err(ChainError::assert("Fee asset does not exist"));
                }
            }
        }

        let order_id = op.order.to_object_id();
        let order = db
            .find::<LimitOrderObject>(order_id)?
            .cloned()
            .ok_or_else(|| {
                ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                    chain_types::exceptions::LIMIT_ORDER_UPDATE_NONEXIST_ORDER,
                    format!("Limit order {} does not exist, cannot update", op.order),
                ))
            })?;

        if op.seller != order.seller {
            return Err(ChainError::Graphene(chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::LIMIT_ORDER_UPDATE_OWNER_MISMATCH,
                format!("Limit order {} is owned by someone else, cannot update", op.order),
            )));
        }

        // Check new price is compatible and appropriate.
        if let Some(new_price) = &op.new_price {
            if new_price.base.asset_id != order.sell_price.base.asset_id
                || new_price.quote.asset_id != order.sell_price.quote.asset_id
            {
                return Err(ChainError::assert(
                    "Cannot update limit order with incompatible price",
                ));
            }
            let mut max_amount_for_sale = std::cmp::max(order.for_sale, order.sell_price.base.amount.get());
            if let Some(delta) = &op.delta_amount_to_sell {
                max_amount_for_sale += delta.amount.get();
            }
            if new_price.base.amount.get() > max_amount_for_sale {
                return Err(ChainError::assert(
                    "The base amount in the new price cannot be greater than the estimated maximum amount for sale",
                ));
            }
        }

        // Check delta asset is compatible.
        if let Some(delta) = &op.delta_amount_to_sell {
            if delta.asset_id != order.sell_price.base.asset_id {
                return Err(ChainError::assert(
                    "Cannot update limit order with incompatible asset",
                ));
            }
            if delta.amount.get() < 0 && order.for_sale <= -delta.amount.get() {
                return Err(ChainError::assert(
                    "Cannot deduct all or more from order than order contains",
                ));
            }
        }

        // Check dust.
        if op.new_price.is_some()
            || op
                .delta_amount_to_sell
                .as_ref()
                .map(|delta| delta.amount.get() < 0)
                .unwrap_or(false)
        {
            let new_price = op.new_price.unwrap_or(order.sell_price);
            let mut new_amount = order.amount_for_sale();
            if let Some(delta) = &op.delta_amount_to_sell {
                new_amount = new_amount
                    .checked_add(delta)
                    .map_err(ChainError::Exception)?;
            }
            let new_amount_to_receive = crate::db_market::multiply_assets(&new_amount, &new_price)?;
            if new_amount_to_receive.amount.get() <= 0 {
                return Err(ChainError::assert(
                    "Cannot update limit order: order becomes too small; cancel order instead",
                ));
            }
        }

        // Check expiration is in the future.
        if let Some(new_expiration) = op.new_expiration {
            if new_expiration.sec_since_epoch() < head_time.sec_since_epoch() {
                return Err(ChainError::assert(
                    "Cannot update limit order to expire in the past",
                ));
            }
        }

        // Check asset authorization.
        let sell_asset = db.get::<AssetObject>(order.sell_asset_id().to_object_id())?.clone();
        let receive_asset = db.get::<AssetObject>(order.receive_asset_id().to_object_id())?.clone();
        let seller = db.get::<AccountObject>(op.seller.to_object_id())?.clone();

        if !sell_asset.options.whitelist_markets.is_empty()
            && !sell_asset
                .options
                .whitelist_markets
                .contains(&order.receive_asset_id())
        {
            return Err(ChainError::assert(
                "This market has not been whitelisted by the selling asset",
            ));
        }
        if !sell_asset.options.blacklist_markets.is_empty()
            && sell_asset
                .options
                .blacklist_markets
                .contains(&order.receive_asset_id())
        {
            return Err(ChainError::assert(
                "This market has been blacklisted by the selling asset",
            ));
        }
        if !is_authorized_asset(db, &seller, &sell_asset) {
            return Err(ChainError::Chain(
                "The account is not allowed to transact the selling asset".to_string(),
            ));
        }
        if !is_authorized_asset(db, &seller, &receive_asset) {
            return Err(ChainError::Chain(
                "The account is not allowed to transact the receiving asset".to_string(),
            ));
        }

        Ok(order_id)
    }

    /// `limit_order_update_evaluator::process_deferred_fee`.
    fn process_deferred_fee(
        &self,
        db: &mut Database,
        order_id: ObjectIdType,
    ) -> Result<(), ChainError> {
        let order = db.get::<LimitOrderObject>(order_id)?.clone();
        if order.deferred_fee <= 0 {
            return Ok(());
        }

        let mut deferred_fee = order.deferred_fee;
        let mut deferred_paid_fee = order.deferred_paid_fee;
        let mut deferred_fee_asset_dynamic_id = None;
        let current_fees = db.current_fee_schedule().clone();
        let mut core_cancel_fee = current_fees
            .calculate_fee(&LimitOrderCancelOperation::default())
            .map_err(ChainError::Exception)?;
        if core_cancel_fee.amount.get() > 0 {
            // maybe-discounted cancel_fee calculation
            let core_create_fee = current_fees
                .calculate_fee(&LimitOrderCreateOperation::default())
                .map_err(ChainError::Exception)?;
            let mut fee128 = core_cancel_fee.amount.get() as u128;
            if core_create_fee.amount.get() > 0 {
                let core_update_fee = current_fees
                    .calculate_fee(&LimitOrderUpdateOperation::default())
                    .map_err(ChainError::Exception)?;
                fee128 = fee128.wrapping_mul(core_update_fee.amount.get() as u128);
                fee128 /= core_create_fee.amount.get() as u128;
            }
            // cap the fee
            if fee128 > deferred_fee as u128 {
                fee128 = deferred_fee as u128;
            }
            core_cancel_fee.amount = fc_base::safe::Safe::new(fee128 as i64);
        }

        // if there is any CORE fee to deduct, redirect it to the referral program
        if core_cancel_fee.amount.get() > 0 {
            let stats_id = db.get_account_stats_by_owner(order.seller).base.id;
            let threshold = db
                .get_global_properties()
                .parameters
                .cashback_vesting_threshold
                .get();
            let cancel_fee = core_cancel_fee.amount.get();
            db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.pay_fee(cancel_fee, threshold);
            })?;
            deferred_fee -= core_cancel_fee.amount.get();
            if deferred_paid_fee.amount.get() > 0 {
                let mut fee128 = (deferred_paid_fee.amount.get() as u128)
                    .wrapping_mul(core_cancel_fee.amount.get() as u128);
                // round up
                fee128 = fee128
                    .wrapping_add(order.deferred_fee as u128)
                    .wrapping_sub(1)
                    / order.deferred_fee as u128;
                let cancel_fee_amount = fee128 as i64;
                let fee_asset_dynamic_id = db
                    .get::<AssetObject>(deferred_paid_fee.asset_id.to_object_id())?
                    .dynamic_asset_data_id
                    .to_object_id();
                deferred_fee_asset_dynamic_id = Some(fee_asset_dynamic_id);
                db.modify::<AssetDynamicDataObject, _>(fee_asset_dynamic_id, |dynamic| {
                    dynamic.accumulated_fees += cancel_fee_amount;
                })?;
                deferred_paid_fee.amount = fc_base::safe::Safe::new(
                    deferred_paid_fee.amount.get() - cancel_fee_amount,
                );
            }
        }

        // refund fee
        if order.deferred_paid_fee.amount.get() == 0 {
            db.adjust_balance(order.seller, Asset::new(deferred_fee, AssetId::default()))?;
        } else {
            db.adjust_balance(order.seller, deferred_paid_fee)?;
            let dynamic_id = match deferred_fee_asset_dynamic_id {
                Some(id) => id,
                None => db
                    .get::<AssetObject>(deferred_paid_fee.asset_id.to_object_id())?
                    .dynamic_asset_data_id
                    .to_object_id(),
            };
            db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
                dynamic.fee_pool += deferred_fee;
            })?;
        }
        Ok(())
    }

    /// `limit_order_update_evaluator::is_linked_tp_order_compatible`.
    fn is_linked_tp_order_compatible(
        &self,
        db: &Database,
        order: &LimitOrderObject,
        op: &LimitOrderUpdateOperation,
    ) -> Result<bool, ChainError> {
        let Some(on_fill) = &op.on_fill else {
            return Ok(true);
        };
        let mut is_compatible = true;
        if on_fill.is_empty() {
            if !order.on_fill.is_empty() {
                is_compatible = false;
            }
        } else if order.on_fill.is_empty() {
            is_compatible = false;
        } else {
            let old_take_profit_action = order.get_take_profit_action();
            let LimitOrderAutoAction::CreateTakeProfitOrder(new_take_profit_action) =
                &on_fill[0];
            if old_take_profit_action.spread_percent != new_take_profit_action.spread_percent
                || old_take_profit_action.repeat != new_take_profit_action.repeat
            {
                is_compatible = false;
            }
        }
        let _ = db;
        Ok(is_compatible)
    }

    fn do_apply(
        &self,
        db: &mut Database,
        op: &LimitOrderUpdateOperation,
        order_id: ObjectIdType,
        deferred_fee: ShareType,
        deferred_paid_fee: Asset,
        skip_price_check: bool,
    ) -> Result<(), ChainError> {
        // Adjust account balance.
        if let Some(delta) = &op.delta_amount_to_sell {
            db.adjust_balance(
                op.seller,
                delta.checked_neg().map_err(ChainError::Exception)?,
            )?;
            if delta.asset_id == AssetId::default() {
                let stats_id = db.get_account_stats_by_owner(op.seller).base.id;
                let amount = delta.amount.get();
                db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                    statistics.total_core_in_orders += amount;
                })?;
            }
        }

        // Process deferred fee in the order.
        self.process_deferred_fee(db, order_id)?;

        // Process the linked take profit order.
        let order = db.get::<LimitOrderObject>(order_id)?.clone();
        let mut unlink = false;
        if let Some(take_profit_id) = order.take_profit_order_id {
            if !skip_price_check
                && op.new_price.is_some()
                && op.new_price != Some(order.sell_price)
            {
                unlink = true;
            } else {
                unlink = !self.is_linked_tp_order_compatible(db, &order, op)?;
            }
            if unlink {
                db.modify::<LimitOrderObject, _>(take_profit_id.to_object_id(), |linked| {
                    linked.take_profit_order_id = None;
                })?;
            }
        }

        // Update order.
        db.modify::<LimitOrderObject, _>(order_id, |order| {
            if let Some(new_price) = op.new_price {
                order.sell_price = new_price;
            }
            if let Some(delta) = &op.delta_amount_to_sell {
                order.for_sale += delta.amount.get();
            }
            if let Some(new_expiration) = op.new_expiration {
                order.expiration = new_expiration.into();
            }
            order.deferred_fee = deferred_fee;
            order.deferred_paid_fee = deferred_paid_fee;
            if let Some(on_fill) = &op.on_fill {
                order.on_fill = on_fill.clone();
            }
            if unlink {
                order.take_profit_order_id = None;
            }
        })?;

        // Perform order matching if necessary.
        db.apply_order(order_id)?;
        Ok(())
    }
}

impl OperationEvaluator for LimitOrderUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        77 // limit_order_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::LimitOrderUpdate(op) = op else {
            return Err(ChainError::Chain(
                "limit_order_update evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.seller, op.fee)?;
        crate::evaluator::check_fee(eval_state, fee_state.core_fee_paid, || {
            db.current_fee_schedule()
                .calculate_fee(op)
                .map(|asset| asset.amount.get())
                .map_err(ChainError::Exception)
        })?;

        let order_id = self.do_evaluate(db, op)?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        // convert_fee()
        if fee_state.fee_asset_id != AssetId::default() {
            let core = fee_state.core_fee_paid;
            db.modify::<AssetDynamicDataObject, _>(
                fee_state.fee_asset_dynamic_id,
                |dynamic| dynamic.fee_pool -= core,
            )?;
        }
        // pay_fee()
        let deferred_fee = fee_state.core_fee_paid;
        let deferred_paid_fee = if fee_state.fee_asset_id != AssetId::default() {
            fee_state.fee_from_account
        } else {
            Asset::default()
        };

        self.do_apply(
            db,
            op,
            order_id,
            deferred_fee,
            deferred_paid_fee,
            eval_state.skip_limit_order_price_check,
        )?;

        db.adjust_balance(
            op.seller,
            fee_state
                .fee_from_account
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_types::impl_ids::{AccountStatisticsId, AssetBitassetDataId, AssetDynamicDataId};
    use protocol::asset::asset_ops::BitassetOptions;
    use protocol::core::base::OperationResult;
    use protocol::core::operations::Operation;
    use protocol::types::ids::LimitOrderId;

    use crate::helpers::TimePointSec;

    struct Fixture {
        db: Database,
        core: AssetId,
        usd: AssetId,
        bitasset_id: ObjectIdType,
        alice: AccountId,
        bob: AccountId,
    }

    fn account(db: &mut Database, name: &str) -> AccountId {
        let id = db
            .create::<AccountObject, _>(|object| object.name = name.to_string())
            .unwrap();
        let account_id = AccountId::from_object_id(id).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
            statistics.name = name.to_string();
        })
        .unwrap();
        let statistics_id = AccountStatisticsId::new(account_id.instance).unwrap();
        db.modify::<AccountObject, _>(id, |object| {
            object.statistics = statistics_id;
        })
        .unwrap();
        account_id
    }

    pub(super) fn fixture() -> Fixture {
        let mut db = Database::new();
        db.create::<crate::global::GlobalPropertyObject, _>(|_| {})
            .unwrap();
        db.create::<crate::global::DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_641_909_730);
            dynamic.next_maintenance_time = TimePointSec::new(1_641_909_721);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();

        let dynamic = db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let usd = db
            .create::<AssetObject, _>(|asset| {
                asset.symbol = "USD".to_string();
                asset.dynamic_asset_data_id =
                    AssetDynamicDataId::from_object_id(dynamic).unwrap();
            })
            .unwrap();
        let bitasset = db
            .create::<AssetBitassetDataObject, _>(|data| {
                data.asset_id = AssetId::from_object_id(usd).unwrap();
                data.options = BitassetOptions {
                    short_backing_asset: AssetId::default(),
                    ..BitassetOptions::default()
                };
                data.current_feed.settlement_price =
                    Price::new(Asset::new(1, AssetId::from_object_id(usd).unwrap()), Asset::new(1, AssetId::default()));
                data.median_feed = data.current_feed.clone();
            })
            .unwrap();
        let bitasset_id = AssetBitassetDataId::from_object_id(bitasset).unwrap().to_object_id();
        db.modify::<AssetObject, _>(usd, |asset| {
            asset.bitasset_data_id = Some(AssetBitassetDataId::from_object_id(bitasset_id).unwrap());
        })
        .unwrap();

        let alice = account(&mut db, "alice");
        let bob = account(&mut db, "bob");
        Fixture {
            db,
            core: AssetId::default(),
            usd: AssetId::from_object_id(usd).unwrap(),
            bitasset_id,
            alice,
            bob,
        }
    }

    fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    #[test]
    fn limit_order_create_places_the_order() {
        let mut f = fixture();
        f.db.adjust_balance(f.alice, Asset::new(100, f.core)).unwrap();
        let op = LimitOrderCreateOperation {
            fee: Asset::new(0, f.core),
            seller: f.alice,
            amount_to_sell: Asset::new(100, f.core),
            min_to_receive: Asset::new(50, f.usd),
            expiration: fc_base::time::TimePointSec::maximum(),
            fill_or_kill: false,
            ..Default::default()
        };
        let mut state = eval_state();
        let result = LimitOrderCreateEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::LimitOrderCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id result");
        };
        let order = f.db.get::<LimitOrderObject>(id).unwrap();
        assert_eq!(order.for_sale, 100);
        assert_eq!(order.seller, f.alice);
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(0, f.core));
    }

    #[test]
    fn limit_order_cancel_refunds_the_balance() {
        let mut f = fixture();
        let order = f
            .db
            .create::<LimitOrderObject, _>(|order| {
                order.seller = f.alice;
                order.for_sale = 40;
                order.sell_price =
                    Price::new(Asset::new(40, f.core), Asset::new(10, f.usd));
                order.expiration = TimePointSec::new(u32::MAX);
            })
            .unwrap();
        let op = LimitOrderCancelOperation {
            fee: Asset::new(0, f.core),
            order: LimitOrderId::from_object_id(order).unwrap(),
            fee_paying_account: f.alice,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let result = LimitOrderCancelEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::LimitOrderCancel(op), true)
            .unwrap();
        assert_eq!(result, OperationResult::Asset(Asset::new(40, f.core)));
        assert!(f.db.find_object(order).is_none());
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(40, f.core));
    }

    #[test]
    fn call_order_update_creates_and_closes_a_position() {
        let mut f = fixture();
        f.db.adjust_balance(f.alice, Asset::new(1000, f.core)).unwrap();

        // Borrow 500 USD with 1000 CORE.
        let create = CallOrderUpdateOperation {
            fee: Asset::new(0, f.core),
            funding_account: f.alice,
            delta_collateral: Asset::new(1000, f.core),
            delta_debt: Asset::new(500, f.usd),
            ..Default::default()
        };
        let mut state = eval_state();
        let result = CallOrderUpdateEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::CallOrderUpdate(create), true)
            .unwrap();
        let OperationResult::ObjectId(call_id) = result else {
            panic!("expected an object id result");
        };
        let call = f.db.get::<CallOrderObject>(call_id).unwrap();
        assert_eq!(call.collateral, 1000);
        assert_eq!(call.debt, 500);
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(0, f.core));
        assert_eq!(f.db.get_balance(f.alice, f.usd).unwrap(), Asset::new(500, f.usd));

        // Close it: all collateral back, all debt repaid.
        let close = CallOrderUpdateOperation {
            fee: Asset::new(0, f.core),
            funding_account: f.alice,
            delta_collateral: Asset::new(-1000, f.core),
            delta_debt: Asset::new(-500, f.usd),
            ..Default::default()
        };
        let mut state = eval_state();
        let result = CallOrderUpdateEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::CallOrderUpdate(close), true)
            .unwrap();
        assert_eq!(result, OperationResult::ObjectId(call_id));
        assert!(f.db.find_object(call_id).is_none());
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(1000, f.core));
        assert_eq!(f.db.get_balance(f.alice, f.usd).unwrap(), Asset::new(0, f.usd));
    }

    #[test]
    fn bid_collateral_creates_and_cancels_a_bid() {
        let mut f = fixture();
        // The asset must be globally settled.
        f.db.modify::<AssetBitassetDataObject, _>(f.bitasset_id, |data| {
            data.settlement_price =
                Price::new(Asset::new(1, f.usd), Asset::new(1, f.core));
        })
        .unwrap();
        f.db.adjust_balance(f.alice, Asset::new(100, f.core)).unwrap();

        let bid = BidCollateralOperation {
            fee: Asset::new(0, f.core),
            bidder: f.alice,
            additional_collateral: Asset::new(100, f.core),
            debt_covered: Asset::new(50, f.usd),
            ..Default::default()
        };
        let mut state = eval_state();
        BidCollateralEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::BidCollateral(bid), true)
            .unwrap();
        let bids: Vec<ObjectIdType> = f
            .db
            .get_index_type::<CollateralBidIndex>()
            .unwrap()
            .indices()
            .primary_ids_in_order();
        assert_eq!(bids.len(), 1);
        let stored = f.db.get::<CollateralBidObject>(bids[0]).unwrap();
        assert_eq!(stored.get_additional_collateral(), Asset::new(100, f.core));
        assert_eq!(stored.get_debt_covered(), Asset::new(50, f.usd));
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(0, f.core));

        // A zero bid cancels it and returns the collateral.
        let cancel = BidCollateralOperation {
            fee: Asset::new(0, f.core),
            bidder: f.alice,
            additional_collateral: Asset::new(0, f.core),
            debt_covered: Asset::new(0, f.usd),
            ..Default::default()
        };
        let mut state = eval_state();
        BidCollateralEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::BidCollateral(cancel), true)
            .unwrap();
        assert!(f.db.find_object(bids[0]).is_none());
        assert_eq!(f.db.get_balance(f.alice, f.core).unwrap(), Asset::new(100, f.core));
    }

    #[test]
    fn market_evaluator_rejections_carry_specific_codes() {
        let mut f = fixture();
        let mut state = eval_state();
        let op = LimitOrderCreateOperation {
            fee: Asset::new(0, f.core),
            seller: f.alice,
            amount_to_sell: Asset::new(100, f.core),
            min_to_receive: Asset::new(50, f.usd),
            expiration: fc_base::time::TimePointSec::maximum(),
            fill_or_kill: false,
            ..Default::default()
        };
        let err = LimitOrderCreateEvaluator
            .evaluate(&mut f.db, &mut state, &Operation::LimitOrderCreate(op.clone()), true)
            .unwrap_err();
        assert_eq!(err.code(), chain_types::exceptions::LIMIT_ORDER_CREATE_INSUFFICIENT_BALANCE);

        // With balance, `fill_or_kill` rejects an unfilled order with its own code.
        f.db.adjust_balance(f.alice, Asset::new(100, f.core)).unwrap();
        let err = LimitOrderCreateEvaluator
            .evaluate(
                &mut f.db,
                &mut state,
                &Operation::LimitOrderCreate(LimitOrderCreateOperation { fill_or_kill: true, ..op }),
                true,
            )
            .unwrap_err();
        assert_eq!(err.code(), chain_types::exceptions::LIMIT_ORDER_CREATE_KILL_UNFILLED);

        let err = LimitOrderCancelEvaluator
            .evaluate(
                &mut f.db,
                &mut state,
                &Operation::LimitOrderCancel(LimitOrderCancelOperation {
                    fee_paying_account: f.alice,
                    order: LimitOrderId::new(42).unwrap(),
                    ..Default::default()
                }),
                true,
            )
            .unwrap_err();
        assert_eq!(err.code(), chain_types::exceptions::LIMIT_ORDER_CANCEL_NONEXIST_ORDER);
    }
}
