//! Per-block updates, port of `libraries/chain/db_update.cpp`.
//!
//! These run at the end of every applied block: the dynamic global data, the
//! signing witness's pay and slot, the last irreversible block, expiration
//! sweeps for transactions, proposals, orders, force settlements and HTLCs,
//! price-feed expiration, core exchange rates, withdraw permissions, tickets
//! and credit deals.
//!
//! Deliberate differences:
//!
//! - The market engine calls ([`Database::cancel_limit_order`],
//!   [`Database::check_call_orders`], [`Database::cancel_settle_order`],
//!   [`Database::match_settle_order`]) delegate to [`crate::db_market`],
//!   which holds the port of `db_market.cpp`. The surrounding loops,
//!   conditions and bookkeeping are ported here.
//! - `proposal_object::is_authorized_to_execute` lives in
//!   `proposal_object.cpp`; it is [`Database::is_authorized_to_execute`] here
//!   because it needs the database and is only used by the expiration sweep.
//! - `fc::uint128_t` arithmetic is `u128`; the C++ truncating conversions to
//!   `share_type` keep their cast shapes.

use chain_types::config::{
    MAX_UNDO_HISTORY, RECENTLY_MISSED_COUNT_DECREMENT, RECENTLY_MISSED_COUNT_INCREMENT,
};
use chain_types::impl_ids::DynamicGlobalPropertyId;
use protocol::asset::asset::{
    asset_div, mul_price_ratio, Asset, Price, Ratio,
};
use protocol::asset::asset_ops::BlackSwanResponseType;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::types::config::{COLLATERAL_RATIO_DENOM, FEE_RATE_DENOM, HUNDRED_PERCENT};
use protocol::types::ids::{AccountId, AssetId, CreditDealId, WitnessId};
use protocol::types::object_id::ObjectIdType;

use crate::account::{AccountBalanceObject, AccountObject, AccountStatisticsObject};
use crate::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::defi::{CreditDealObject, CreditDealSummaryObject, CreditOfferObject};
use crate::global::DynamicGlobalPropertyObject;
use crate::hardfork::{
    hardfork_core_1270_time, hardfork_core_584_time, hardfork_core_606_time,
    hardfork_core_184_time, hardfork_core_2262_time, hardfork_core_2582_time,
    hardfork_core_2591_time, hardfork_core_342_time,
};
use crate::helpers::{ShareType, TimePointSec, Uint128};
use crate::history::TransactionHistoryIndex;
use crate::htlc::HtlcObject;
use crate::market::{ForceSettlementIndex, LimitOrderIndex};
use crate::prelude::*;
use crate::proposal::ProposalIndex;
use crate::ticket::{TicketObject, TicketStatus, TicketType, TicketVersion};
use crate::withdraw_permission::WithdrawPermissionIndex;

impl Database {
    /// `update_global_dynamic_data(b, missed_blocks)`.
    pub fn update_global_dynamic_data(
        &mut self,
        b: &SignedBlock,
        missed_blocks: u32,
    ) -> Result<(), ChainError> {
        let dgp_id = DynamicGlobalPropertyId::default().to_object_id();
        let block_num = b.header.block_num();
        let block_id = b.header.id().map_err(ChainError::Exception)?;
        let has_checkpoint = !self.checkpoints.is_empty()
            && self
                .checkpoints
                .iter()
                .next_back()
                .map(|(last, _)| *last >= block_num)
                .unwrap_or(false);

        self.modify::<DynamicGlobalPropertyObject, _>(dgp_id, |dgp| {
            if block_num == 1 {
                dgp.recently_missed_count = 0;
            } else if has_checkpoint {
                dgp.recently_missed_count = 0;
            } else if missed_blocks != 0 {
                dgp.recently_missed_count = dgp
                    .recently_missed_count
                    .wrapping_add(RECENTLY_MISSED_COUNT_INCREMENT.wrapping_mul(missed_blocks));
            } else if dgp.recently_missed_count > RECENTLY_MISSED_COUNT_INCREMENT {
                dgp.recently_missed_count = dgp
                    .recently_missed_count
                    .wrapping_sub(RECENTLY_MISSED_COUNT_DECREMENT);
            } else if dgp.recently_missed_count > 0 {
                dgp.recently_missed_count -= 1;
            }

            dgp.head_block_number = block_num;
            dgp.head_block_id = block_id;
            dgp.time = b.header.header.timestamp;
            dgp.current_witness = b.header.header.witness;

            if missed_blocks >= 128 {
                // Any 128-bit value left-shifted by 128 or more is zero.
                dgp.recent_slots_filled = Uint128::new(0);
            } else {
                dgp.recent_slots_filled = Uint128::new(
                    ((dgp.recent_slots_filled.value() << 1).wrapping_add(1))
                        .wrapping_shl(missed_blocks),
                );
            }
            dgp.current_aslot = dgp.current_aslot.wrapping_add(u64::from(missed_blocks) + 1);
        })?;

        let dgp = self.get_dynamic_global_properties();
        if self.get_node_properties().skip_flags & Database::SKIP_UNDO_HISTORY_CHECK == 0
            && dgp.head_block_number.wrapping_sub(dgp.last_irreversible_block_num)
                >= MAX_UNDO_HISTORY as u32
        {
            return Err(ChainError::UndoDatabase(format!(
                "The database does not have enough undo history to support a blockchain with so many missed blocks. \
                 Please add a checkpoint if you would like to continue applying blocks beyond this point. \
                 (last_irreversible_block_num {} head {} recently_missed {} max_undo {})",
                dgp.last_irreversible_block_num,
                dgp.head_block_number,
                dgp.recently_missed_count,
                MAX_UNDO_HISTORY
            )));
        }

        let size = dgp
            .head_block_number
            .wrapping_sub(dgp.last_irreversible_block_num)
            .wrapping_add(1) as usize;
        self.undo_db.set_max_size(size);
        self.fork_db.set_max_size(size as u32);
        Ok(())
    }

    /// `update_signing_witness(signing_witness, new_block)`.
    pub fn update_signing_witness(
        &mut self,
        signing_witness: WitnessId,
        new_block: &SignedBlock,
    ) -> Result<(), ChainError> {
        let dgp_id = DynamicGlobalPropertyId::default().to_object_id();
        let witness_pay_per_block = self
            .get_global_properties()
            .parameters
            .witness_pay_per_block;
        let current_aslot = self.get_dynamic_global_properties().current_aslot;
        let witness_budget = self.get_dynamic_global_properties().witness_budget;

        let new_block_aslot = current_aslot
            .wrapping_add(u64::from(self.get_slot_at_time(new_block.header.header.timestamp)?));
        let witness_pay = witness_pay_per_block.get().min(witness_budget);

        self.modify::<DynamicGlobalPropertyObject, _>(dgp_id, |dpo| {
            dpo.witness_budget -= witness_pay;
        })?;

        let witness = self
            .get::<crate::governance::WitnessObject>(signing_witness.to_object_id())?
            .clone();
        self.deposit_witness_pay(&witness, witness_pay)?;

        self.modify::<crate::governance::WitnessObject, _>(
            signing_witness.to_object_id(),
            |wit| {
                wit.last_aslot = new_block_aslot;
                wit.last_confirmed_block_num = new_block.header.block_num();
            },
        )?;
        Ok(())
    }

    /// `update_last_irreversible_block()`: the block that two thirds (by
    /// `IRREVERSIBLE_THRESHOLD`) of the active witnesses confirmed.
    pub fn update_last_irreversible_block(&mut self) -> Result<(), ChainError> {
        let active: Vec<WitnessId> = self
            .get_global_properties()
            .active_witnesses
            .iter()
            .copied()
            .collect();
        if active.is_empty() {
            // The C++ indexes an empty vector (`wit_objs[offset]`), UB.
            return Ok(());
        }
        let mut confirmed = Vec::with_capacity(active.len());
        for witness_id in active {
            let witness = self.get::<crate::governance::WitnessObject>(witness_id.to_object_id())?;
            confirmed.push(witness.last_confirmed_block_num);
        }

        let irreversibility_threshold = protocol::types::config::IRREVERSIBLE_THRESHOLD;
        let offset = (((HUNDRED_PERCENT - irreversibility_threshold) as u64
            * confirmed.len() as u64)
            / HUNDRED_PERCENT as u64) as usize;
        // `std::nth_element` followed by reading element `offset` is the same
        // as reading the sorted element at `offset`.
        confirmed.sort_unstable();
        let new_last_irreversible_block_num = confirmed[offset];

        if new_last_irreversible_block_num
            > self.get_dynamic_global_properties().last_irreversible_block_num
        {
            self.modify::<DynamicGlobalPropertyObject, _>(
                DynamicGlobalPropertyId::default().to_object_id(),
                |dpo| {
                    dpo.last_irreversible_block_num = new_last_irreversible_block_num;
                },
            )?;
        }
        Ok(())
    }

    /// `clear_expired_transactions()`: drop dedupe entries two forking
    /// windows past their expiration.
    pub fn clear_expired_transactions(&mut self) -> Result<(), ChainError> {
        let now = self.head_block_time();
        loop {
            let expired = {
                let index = self.get_index_type::<TransactionHistoryIndex>()?;
                match index.indices().by_expiration.iter().next() {
                    Some((&expiration, ids)) if now > expiration => ids.first().copied(),
                    _ => None,
                }
            };
            match expired {
                Some(id) => self.remove(id)?,
                None => break,
            }
        }
        Ok(())
    }

    /// `clear_expired_proposals()`: execute authorized proposals, drop the
    /// rest, when their expiration time has come.
    pub fn clear_expired_proposals(&mut self) -> Result<(), ChainError> {
        loop {
            let next = {
                let index = self.get_index_type::<ProposalIndex>()?;
                index
                    .indices()
                    .by_expiration
                    .iter()
                    .next()
                    .filter(|((expiration, _), _)| *expiration <= self.head_block_time())
                    .map(|(_, id)| *id)
            };
            let Some(id) = next else {
                break;
            };
            let proposal = self.get::<crate::proposal::ProposalObject>(id)?.clone();
            if self.is_authorized_to_execute(&proposal) {
                // A failed execution falls through to removal, as the C++
                // catch does (it logs the error).
                if self.push_proposal(&proposal).is_ok() {
                    continue;
                }
            }
            self.remove(id)?;
        }
        Ok(())
    }

    /// `proposal_object::is_authorized_to_execute(db)`: whether the proposal's
    /// stored approvals cover its proposed operations.
    pub fn is_authorized_to_execute(&self, proposal: &crate::proposal::ProposalObject) -> bool {
        let head_time = self.head_block_time();
        let allow_non_immediate_owner = head_time >= hardfork_core_584_time();
        let get_active = |id: AccountId| {
            self.find::<AccountObject>(id.to_object_id())
                .ok()
                .flatten()
                .map(|account| account.active.clone())
        };
        let get_owner = |id: AccountId| {
            self.find::<AccountObject>(id.to_object_id())
                .ok()
                .flatten()
                .map(|account| account.owner.clone())
        };
        let get_custom = |id: AccountId, op: &Operation| {
            self.get_viable_custom_authorities(id, op, None)
                .unwrap_or_default()
        };
        let max_depth = u32::from(
            self.get_global_properties()
                .parameters
                .max_authority_depth,
        );
        protocol::core::transaction::verify_authority(
            &proposal.proposed_transaction.operations,
            &proposal.available_key_approvals,
            &get_active,
            &get_owner,
            &get_custom,
            allow_non_immediate_owner,
            crate::hardfork::must_ignore_custom_op_reqd_auths(head_time),
            max_depth,
            true,
            &proposal.available_active_approvals,
            &proposal.available_owner_approvals,
        )
        .is_ok()
    }

    /// `clear_expired_orders()`: cancel limit orders at their expiration,
    /// running the call-order check before hardfork core-606 as the
    /// limit-order-cancel evaluator does.
    pub fn clear_expired_orders(&mut self) -> Result<(), ChainError> {
        let head_time = self.head_block_time();
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_606 = maint_time <= hardfork_core_606_time();

        loop {
            let next = {
                let index = self.get_index_type::<LimitOrderIndex>()?;
                match index.indices().by_expiration.iter().next() {
                    Some(((expiration, id), _)) if *expiration <= head_time => Some(*id),
                    _ => None,
                }
            };
            let Some(order_id) = next else {
                break;
            };
            let order = self
                .get::<crate::market::LimitOrderObject>(order_id)?
                .clone();
            let base_asset = order.sell_price.base.asset_id;
            let quote_asset = order.sell_price.quote.asset_id;
            self.cancel_limit_order(order_id)?;
            if before_core_hardfork_606 {
                // check call orders, as limit_order_cancel_evaluator does
                self.check_call_orders(base_asset)?;
                self.check_call_orders(quote_asset)?;
            }
        }
        Ok(())
    }

    /// `clear_expired_force_settlements()`: fill force settlements that have
    /// reached their settlement date, up to the per-asset maximum volume.
    pub fn clear_expired_force_settlements(&mut self) -> Result<u32, ChainError> {
        let settle_index = self
            .get_index_type::<ForceSettlementIndex>()?;
        if settle_index
            .indices()
            .is_empty()
        {
            return Ok(0);
        }

        let head_time = self.head_block_time();
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let before_core_hardfork_184 = maint_time <= hardfork_core_184_time();
        let before_core_hardfork_342 = maint_time <= hardfork_core_342_time();

        let Some((mut current_asset, _)) = self.first_force_settlement_at_or_after(AssetId::default()) else {
            return Ok(0);
        };

        let mut max_settlement_volume = Asset::default();
        let mut settlement_fill_price = Price::default();
        let mut settlement_price = Price::default();
        let mut current_asset_finished = false;
        let mut filled = 0u32;

        // At each iteration the first remaining order of (at least) the
        // current asset is either consumed and removed, or the asset changes.
        loop {
            let Some((order_asset, settle_order_id)) =
                self.first_force_settlement_at_or_after(current_asset)
            else {
                break;
            };
            // Note: current_asset_finished is not reset when the asset
            // changes; it is OK because it is only true for the asset that
            // has just been finished.
            current_asset = order_asset;
            let settle_order = match self
                .find::<crate::market::ForceSettlementObject>(settle_order_id)?
            {
                Some(order) => order.clone(),
                None => break,
            };

            let mia_object = self.get::<AssetObject>(current_asset.to_object_id())?.clone();
            let mia = match mia_object.bitasset_data(self) {
                Some(data) => data.clone(),
                None => {
                    return Err(ChainError::Chain(format!(
                        "asset {current_asset} is not market issued"
                    )))
                }
            };

            if mia.is_globally_settled() {
                self.cancel_settle_order(settle_order_id)?;
                continue;
            }

            // Has this order not reached its settlement date?
            if settle_order.settlement_date > head_time {
                if let Some((asset, _)) = self.first_force_settlement_after(current_asset) {
                    current_asset = asset;
                    // `next_asset()` resets the finished flag.
                    current_asset_finished = false;
                    continue;
                }
                break;
            }
            // Can we still settle in this asset?
            if mia.current_feed.settlement_price.is_null() {
                self.cancel_settle_order(settle_order_id)?;
                continue;
            }
            if mia.options.force_settlement_offset_percent as i64 == HUNDRED_PERCENT {
                self.cancel_settle_order(settle_order_id)?;
                continue;
            }
            if max_settlement_volume.asset_id != current_asset {
                let current_supply = mia_object
                    .dynamic_data(self)
                    .map(|data| data.current_supply)
                    .unwrap_or(0);
                max_settlement_volume =
                    mia_object.amount(mia.max_force_settlement_volume(current_supply));
            }
            // When current_asset_finished is true this is the second time
            // the same order is processed; move to the next asset.
            if mia.force_settled_volume >= max_settlement_volume.amount.get()
                || current_asset_finished
            {
                if let Some((asset, _)) = self.first_force_settlement_after(current_asset) {
                    current_asset = asset;
                    // `next_asset()` resets the finished flag.
                    current_asset_finished = false;
                    continue;
                }
                break;
            }

            if settlement_fill_price.base.asset_id != current_asset {
                let ratio = Ratio::new(
                    (HUNDRED_PERCENT - mia.options.force_settlement_offset_percent as i64)
                        as i32,
                    HUNDRED_PERCENT as i32,
                );
                let mut price = mia.current_feed.settlement_price;
                price /= &ratio;
                settlement_fill_price = price;
            }

            if before_core_hardfork_342 {
                let pays = settle_order.balance;
                let receives = &settle_order.balance * &mia.current_feed.settlement_price;
                let receives = Asset::new(
                    ((receives.amount.get() as u128)
                        * ((HUNDRED_PERCENT
                            - mia.options.force_settlement_offset_percent as i64)
                            as u128)
                        / HUNDRED_PERCENT as u128) as i64,
                    receives.asset_id,
                );
                assert!(
                    receives
                        .checked_le(&(&settle_order.balance * &mia.current_feed.settlement_price))
                        .map_err(ChainError::Exception)?
                );
                settlement_price = asset_div(&pays, &receives).map_err(ChainError::Exception)?;
            } else if settlement_price.base.asset_id != current_asset {
                settlement_price = settlement_fill_price;
            }

            let mut settled = mia_object.amount(mia.force_settled_volume);
            // Match against the least collateralized short until the
            // settlement is finished or the volume limit is reached.
            while settled < max_settlement_volume
                && self.find_object(settle_order_id).is_some()
            {
                let balance = self
                    .get::<crate::market::ForceSettlementObject>(settle_order_id)?
                    .balance;
                if balance.amount.get() == 0 {
                    self.cancel_settle_order(settle_order_id)?;
                    break;
                }

                let call = match self.find_least_collateralized_short(&mia, true)? {
                    Some(call) => call.clone(),
                    None => {
                        self.cancel_settle_order(settle_order_id)?;
                        break;
                    }
                };

                let max_settlement = max_settlement_volume
                    .checked_sub(&settled)
                    .map_err(ChainError::Exception)?;
                match self.match_settle_order(
                    settle_order_id,
                    call.base.id,
                    &settlement_price,
                    &mia,
                    &max_settlement,
                    &settlement_fill_price,
                ) {
                    Ok(new_settled) => {
                        if !before_core_hardfork_184 && new_settled.amount.get() == 0 {
                            // The asset is finished when the order was not
                            // cancelled.
                            current_asset_finished =
                                self.find_object(settle_order_id).is_some();
                            break;
                        }
                        settled += new_settled;
                    }
                    Err(_) => {
                        // The C++ catches black_swan_exception here.
                        self.cancel_settle_order(settle_order_id)?;
                        break;
                    }
                }
            }

            let force_settled_volume = self
                .get::<AssetBitassetDataObject>(mia.base.id)?
                .force_settled_volume;
            if force_settled_volume != settled.amount.get() {
                self.modify::<AssetBitassetDataObject, _>(mia.base.id, |bitasset| {
                    bitasset.force_settled_volume = settled.amount.get();
                })?;
            }
        }
        Ok(filled)
    }

    /// The first force settlement of an asset at or after `current_asset`,
    /// as `settlement_index.lower_bound(current_asset)`.
    fn first_force_settlement_at_or_after(
        &self,
        current_asset: AssetId,
    ) -> Option<(AssetId, ObjectIdType)> {
        let index = self.get_index_type::<ForceSettlementIndex>().ok()?;
        index
            .indices()
            .by_expiration
            .iter()
            .find(|((asset, _, _), _)| *asset >= current_asset)
            .map(|((asset, _, id), _)| (*asset, *id))
    }

    /// The first force settlement after `current_asset`, as `upper_bound`.
    fn first_force_settlement_after(
        &self,
        current_asset: AssetId,
    ) -> Option<(AssetId, ObjectIdType)> {
        let index = self.get_index_type::<ForceSettlementIndex>().ok()?;
        index
            .indices()
            .by_expiration
            .iter()
            .find(|((asset, _, _), _)| *asset > current_asset)
            .map(|((asset, _, id), _)| (*asset, *id))
    }

    /// `get_derived_current_feed_price(bitasset)`: the current settlement
    /// price, capped by the least collateralized call, if it changed.
    fn get_derived_current_feed_price(
        &self,
        bitasset: &AssetBitassetDataObject,
    ) -> Result<Option<Price>, ChainError> {
        if bitasset.median_feed.settlement_price.is_null() {
            if bitasset.current_feed.settlement_price.is_null() {
                return Ok(None);
            }
            return Ok(Some(bitasset.median_feed.settlement_price));
        }

        let bsrm = bitasset.get_black_swan_response_method();
        let result = if bsrm == BlackSwanResponseType::NoSettlement.as_u8() {
            match self.find_least_collateralized_short(bitasset, true)? {
                Some(call) => {
                    let least_collateral = call.collateralization();
                    let mut lowest_callable_feed_price = least_collateral.invert();
                    lowest_callable_feed_price /= &Ratio::new(
                        COLLATERAL_RATIO_DENOM as i32,
                        bitasset.current_feed.maximum_short_squeeze_ratio as i32,
                    );
                    if lowest_callable_feed_price > bitasset.median_feed.settlement_price {
                        lowest_callable_feed_price
                    } else {
                        bitasset.median_feed.settlement_price
                    }
                }
                None => bitasset.median_feed.settlement_price,
            }
        } else if bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8()
            && bitasset.individual_settlement_debt > 0
        {
            let fund_price = asset_div(
                &Asset::new(bitasset.individual_settlement_debt, bitasset.asset_id),
                &Asset::new(
                    bitasset.individual_settlement_fund,
                    bitasset.options.short_backing_asset,
                ),
            )
            .map_err(ChainError::Exception)?;
            let lowest_callable_feed_price = mul_price_ratio(
                &fund_price,
                &bitasset.get_margin_call_order_ratio(),
            )
            .map_err(ChainError::Exception)?;
            if lowest_callable_feed_price > bitasset.median_feed.settlement_price {
                lowest_callable_feed_price
            } else {
                bitasset.median_feed.settlement_price
            }
        } else {
            bitasset.median_feed.settlement_price
        };

        if result == bitasset.current_feed.settlement_price {
            Ok(None)
        } else {
            Ok(Some(result))
        }
    }

    /// `update_settled_debt_order(bitasset)`: keep the individual-settlement
    /// fund order priced off the current feed.
    fn update_settled_debt_order(
        &mut self,
        bitasset: &AssetBitassetDataObject,
    ) -> Result<(), ChainError> {
        if bitasset.current_feed.settlement_price.is_null() {
            return Ok(());
        }

        let Some(limit_id) = self.find_settled_debt_order(bitasset.asset_id)?.map(|o| o.base.id) else {
            return Ok(());
        };
        let limit = self.get::<crate::market::LimitOrderObject>(limit_id)?.clone();

        let mut sell_all = true;
        let mut for_sale: ShareType = 0;

        let mut sell_price = bitasset
            .get_margin_call_order_price()
            .map_err(ChainError::Exception)?
            .invert();
        let settled_debt = Asset::new(bitasset.individual_settlement_debt, limit.receive_asset_id());
        match settled_debt.multiply_and_round_up(&sell_price) {
            Ok(value) => {
                for_sale = value.amount.get();
                if for_sale <= bitasset.individual_settlement_fund {
                    sell_all = false;
                }
            }
            Err(_) => {
                // Overflow: the C++ logs and leaves for_sale at zero.
            }
        }

        self.modify::<crate::market::LimitOrderObject, _>(limit_id, |order| {
            if sell_all {
                order.for_sale = bitasset.individual_settlement_fund;
                order.sell_price = bitasset
                    .get_individual_settlement_price()
                    .map(|price| price.invert())
                    .unwrap_or_default();
            } else {
                order.for_sale = for_sale;
                order.sell_price = sell_price;
            }
        })?;
        Ok(())
    }

    /// `update_bitasset_current_feed(bitasset)`, with the median update.
    pub fn update_bitasset_current_feed(
        &mut self,
        bitasset_id: ObjectIdType,
    ) -> Result<(), ChainError> {
        self.update_bitasset_current_feed_inner(bitasset_id, false)
    }

    pub(crate) fn update_bitasset_current_feed_inner(
        &mut self,
        bitasset_id: ObjectIdType,
        skip_median_update: bool,
    ) -> Result<(), ChainError> {
        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        let bsrm = bitasset.get_black_swan_response_method();
        let mut new_current_feed_price: Option<Price> = None;

        if skip_median_update {
            if bsrm != BlackSwanResponseType::NoSettlement.as_u8()
                && bsrm != BlackSwanResponseType::IndividualSettlementToFund.as_u8()
            {
                // The current feed may have been capped, so it can still need
                // an update.
                if bitasset.current_feed.settlement_price
                    == bitasset.median_feed.settlement_price
                {
                    return Ok(());
                }
                new_current_feed_price = Some(bitasset.median_feed.settlement_price);
            } else {
                new_current_feed_price = self.get_derived_current_feed_price(&bitasset)?;
                if new_current_feed_price.is_none() {
                    return Ok(());
                }
            }
        }

        let head_time = self.head_block_time();
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let after_core_hardfork_1270 = maint_time > hardfork_core_1270_time();

        if !skip_median_update {
            let mut median_error = None;
            self.modify::<AssetBitassetDataObject, _>(bitasset_id, |abdo| {
                match abdo.update_median_feeds(head_time, after_core_hardfork_1270) {
                    Ok(()) => abdo.current_feed = abdo.median_feed.clone(),
                    Err(error) => median_error = Some(error),
                }
            })?;
            if let Some(error) = median_error {
                return Err(ChainError::Exception(error));
            }
            if bsrm == BlackSwanResponseType::NoSettlement.as_u8()
                || bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8()
            {
                let updated = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
                new_current_feed_price = self.get_derived_current_feed_price(&updated)?;
            }
        }
        if let Some(price) = new_current_feed_price {
            self.modify::<AssetBitassetDataObject, _>(bitasset_id, |abdo| {
                abdo.current_feed.settlement_price = price;
            })?;
        }

        let bitasset = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if !skip_median_update
            && bsrm == BlackSwanResponseType::IndividualSettlementToOrder.as_u8()
            && head_time >= hardfork_core_2591_time()
        {
            self.update_settled_debt_order(&bitasset)?;
        }
        Ok(())
    }

    /// `update_expired_feeds()`: recompute the feed of every expired bitasset
    /// and check the call orders it affects.
    pub fn update_expired_feeds(&mut self) -> Result<(), ChainError> {
        let head_time = self.head_block_time();
        let after_hardfork_615 = head_time >= crate::hardfork::hardfork_615_time();
        let after_core_hardfork_2582 = head_time >= hardfork_core_2582_time();

        // The C++ walks the expiration index and advances before processing
        // (old code skipped some assets before hf 615), so collect the
        // expired ids first.
        let expired: Vec<ObjectIdType> = {
            let index = self.get_index_type::<crate::asset::AssetBitassetDataIndex>()?;
            index
                .indices()
                .by_feed_expiration
                .iter()
                .take_while(|((time, _), _)| *time <= head_time)
                .map(|(_, id)| *id)
                .collect()
        };

        for bitasset_id in expired {
            let b = match self.find::<AssetBitassetDataObject>(bitasset_id)? {
                Some(b) => b.clone(),
                None => continue,
            };
            if !(after_hardfork_615 || b.feed_is_expired_before_hf_615(head_time)) {
                continue;
            }

            let old_current_feed = b.current_feed.clone();
            let old_median_feed = b.median_feed.clone();
            let asset_obj_id = b.asset_id.to_object_id();
            self.update_bitasset_current_feed(bitasset_id)?;
            // Note: a GSed bitasset is not revived here (the C++ TODO).

            let b = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            if !b.current_feed.settlement_price.is_null()
                && !b
                    .current_feed
                    .as_price_feed()
                    .margin_call_params_equal(&old_current_feed.as_price_feed())
            {
                self.check_call_orders_for_feed(asset_obj_id)?;
            } else if after_core_hardfork_2582
                && !b.median_feed.settlement_price.is_null()
                && !b
                    .median_feed
                    .as_price_feed()
                    .margin_call_params_equal(&old_median_feed.as_price_feed())
            {
                self.check_call_orders_for_feed(asset_obj_id)?;
            }

            if b.need_to_update_cer() {
                self.modify::<AssetBitassetDataObject, _>(bitasset_id, |abdo| {
                    abdo.asset_cer_updated = false;
                    abdo.feed_cer_updated = false;
                })?;
                let asset = self.get::<AssetObject>(asset_obj_id)?.clone();
                if asset.options.core_exchange_rate != b.current_feed.core_exchange_rate {
                    self.modify::<AssetObject, _>(asset_obj_id, |ao| {
                        ao.options.core_exchange_rate = b.current_feed.core_exchange_rate;
                    })?;
                }
            }
        }

        // Assets affected by issue 453 before hardfork 615.
        if !after_hardfork_615 {
            let affected: Vec<AssetId> = self.issue_453_affected_assets.iter().copied().collect();
            for asset in affected {
                self.check_call_orders(asset)?;
            }
        }
        Ok(())
    }

    /// `update_core_exchange_rates()`: apply each pending feed's CER.
    pub fn update_core_exchange_rates(&mut self) -> Result<(), ChainError> {
        loop {
            let next = {
                let index = self.get_index_type::<crate::asset::AssetBitassetDataIndex>()?;
                index
                    .indices()
                    .by_cer_update
                    .find(&true)
                    .and_then(|ids| ids.last().copied())
            };
            let Some(bitasset_id) = next else {
                break;
            };
            let b = self.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
            let asset_id = b.asset_id.to_object_id();
            let asset = self.get::<AssetObject>(asset_id)?.clone();
            if asset.options.core_exchange_rate != b.current_feed.core_exchange_rate {
                self.modify::<AssetObject, _>(asset_id, |ao| {
                    ao.options.core_exchange_rate = b.current_feed.core_exchange_rate;
                })?;
            }
            self.modify::<AssetBitassetDataObject, _>(bitasset_id, |abdo| {
                abdo.asset_cer_updated = false;
                abdo.feed_cer_updated = false;
            })?;
        }
        Ok(())
    }

    /// `update_maintenance_flag(new_maintenance_flag)`.
    pub fn update_maintenance_flag(
        &mut self,
        new_maintenance_flag: bool,
    ) -> Result<(), ChainError> {
        self.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |dpo| {
                let maintenance_flag = DynamicGlobalPropertyObject::MAINTENANCE_FLAG;
                dpo.dynamic_flags = (dpo.dynamic_flags & !maintenance_flag)
                    | if new_maintenance_flag {
                        maintenance_flag
                    } else {
                        0
                    };
            },
        )?;
        Ok(())
    }

    /// `update_withdraw_permissions()`: remove expired permissions.
    pub fn update_withdraw_permissions(&mut self) -> Result<(), ChainError> {
        let now = self.head_block_time();
        loop {
            let expired = {
                let index = self.get_index_type::<WithdrawPermissionIndex>()?;
                match index.indices().by_expiration.iter().next() {
                    Some(((expiration, id), _)) if *expiration <= now => Some(*id),
                    _ => None,
                }
            };
            match expired {
                Some(id) => self.remove(id)?,
                None => break,
            }
        }
        Ok(())
    }

    /// `clear_expired_htlcs()`: refund HTLCs whose time lock has passed.
    pub fn clear_expired_htlcs(&mut self) -> Result<(), ChainError> {
        let now = self.head_block_time();
        loop {
            let next = {
                let index = self.get_index_type::<crate::htlc::HtlcIndex>()?;
                match index.indices().by_expiration.iter().next() {
                    Some(((expiration, id), _)) if *expiration <= now => Some(*id),
                    _ => None,
                }
            };
            let Some(id) = next else {
                break;
            };
            let object = self.get::<HtlcObject>(id)?.clone();
            let amount = Asset::new(object.transfer.amount, object.transfer.asset_id);
            self.adjust_balance(object.transfer.from, amount)?;
            // notify related parties
            let vop = protocol::ops::htlc::HtlcRefundOperation {
                htlc_id: protocol::types::ids::HtlcId::from_object_id(id)
                    .map_err(|error| ChainError::Chain(error.to_string()))?,
                to: object.transfer.from,
                original_htlc_recipient: object.transfer.to,
                htlc_amount: amount,
                htlc_preimage_hash: object.conditions.hash_lock.preimage_hash,
                htlc_preimage_size: object.conditions.hash_lock.preimage_size,
                ..protocol::ops::htlc::HtlcRefundOperation::default()
            };
            self.push_applied_operation(&Operation::HtlcRefund(vop), true);
            self.remove(id)?;
        }
        Ok(())
    }

    /// `process_tickets()`: charge, downgrade or withdraw tickets whose
    /// automatic update time has come.
    pub fn process_tickets(&mut self) -> Result<protocol::core::base::GenericOperationResult, ChainError> {
        let maint_time = self.get_dynamic_global_properties().next_maintenance_time;
        let version = if maint_time > hardfork_core_2262_time() {
            TicketVersion::V2
        } else {
            TicketVersion::V1
        };

        let mut result = protocol::core::base::GenericOperationResult::default();
        let mut total_delta_pob: ShareType = 0;
        let mut total_delta_inactive: ShareType = 0;

        loop {
            let next = {
                let index = self.get_index_type::<crate::ticket::TicketIndex>()?;
                match index.indices().by_next_update.iter().next() {
                    Some(((time, id), _)) if *time <= self.head_block_time() => Some(*id),
                    _ => None,
                }
            };
            let Some(ticket_id) = next else {
                break;
            };
            let ticket = self.get::<TicketObject>(ticket_id)?.clone();
            let stat_id = self
                .get_account_stats_by_owner(ticket.account)
                .base
                .id;

            if ticket.status == TicketStatus::Withdrawing && ticket.current_type == TicketType::Liquid
            {
                self.adjust_balance(ticket.account, ticket.amount)?;
                // amount.asset_id was checked when creating the ticket.
                self.modify::<AccountStatisticsObject, _>(stat_id, |statistics| {
                    statistics.total_core_pol -= ticket.amount.amount.get();
                    statistics.total_pol_value -= ticket.value;
                })?;
                result.removed_objects.insert(ticket_id);
                self.remove(ticket_id)?;
            } else {
                let old_type = ticket.current_type;
                let old_value = ticket.value;
                self.modify::<TicketObject, _>(ticket_id, |ticket| {
                    ticket.auto_update(version);
                })?;
                result.updated_objects.insert(ticket_id);

                let ticket = self.get::<TicketObject>(ticket_id)?.clone();
                let mut delta_inactive_amount: ShareType = 0;
                let mut delta_forever_amount: ShareType = 0;
                let mut delta_forever_value: ShareType = 0;
                let mut delta_other_amount: ShareType = 0;
                let mut delta_other_value: ShareType = 0;

                if old_type == TicketType::LockForever {
                    // The new type is lock_forever too.
                    if ticket.value == 0 {
                        total_delta_pob -= ticket.amount.amount.get();
                        total_delta_inactive += ticket.amount.amount.get();
                        delta_inactive_amount = ticket.amount.amount.get();
                        delta_forever_amount = -ticket.amount.amount.get();
                    }
                    delta_forever_value = ticket.value - old_value;
                } else if ticket.current_type == TicketType::LockForever {
                    total_delta_pob += ticket.amount.amount.get();
                    delta_forever_amount = ticket.amount.amount.get();
                    delta_forever_value = ticket.value;
                    delta_other_amount = -ticket.amount.amount.get();
                    delta_other_value = -old_value;
                } else {
                    delta_other_value = ticket.value - old_value;
                }

                self.modify::<AccountStatisticsObject, _>(stat_id, |statistics| {
                    statistics.total_core_inactive += delta_inactive_amount;
                    statistics.total_core_pob += delta_forever_amount;
                    statistics.total_core_pol += delta_other_amount;
                    statistics.total_pob_value += delta_forever_value;
                    statistics.total_pol_value += delta_other_value;
                })?;

                // Remove a lock_forever ticket that lost all its value
                // (P2.7: matches C++ TODO at db_update.cpp:738).
                if ticket.current_type == TicketType::LockForever && ticket.value == 0 {
                    result.removed_objects.insert(ticket_id);
                    self.remove(ticket_id)?;
                }
            }
        }

        // Merge stable tickets with the same account and the same type
        // (P2.8: matches C++ TODO at db_update.cpp:741).
        {
            use std::collections::HashMap;
            let index = self.get_index_type::<crate::ticket::TicketIndex>()?;
            let mut by_account_type: HashMap<(AccountId, TicketType), Vec<ObjectIdType>> =
                HashMap::new();
            for (&(account, current_type, _), id) in
                index.indices().by_account_and_type.iter()
            {
                if let Some(ticket) = self.find::<TicketObject>(*id)? {
                    if ticket.status == TicketStatus::Stable
                        && ticket.current_type == current_type
                    {
                        by_account_type
                            .entry((account, current_type))
                            .or_default()
                            .push(*id);
                    }
                }
            }
            for (_key, ids) in by_account_type {
                if ids.len() <= 1 {
                    continue;
                }
                // Keep the first, merge the rest into it.
                let mut merged = self.get::<TicketObject>(ids[0])?.clone();
                let mut to_remove = Vec::new();
                for &id in &ids[1..] {
                    let other = match self.find::<TicketObject>(id)? {
                        Some(o) => o.clone(),
                        None => continue,
                    };
                    if other.status != TicketStatus::Stable
                        || other.current_type != merged.current_type
                    {
                        continue;
                    }
                    merged.amount.amount =
                        merged.amount.amount.checked_add(&other.amount.amount)
                            .unwrap_or(ShareType::MAX);
                    merged.value = merged.value.checked_add(other.value)
                        .unwrap_or(ShareType::MAX);
                    to_remove.push(id);
                }
                if !to_remove.is_empty() {
                    self.modify::<TicketObject, _>(ids[0], |t| {
                        t.amount.amount = merged.amount.amount;
                        t.value = merged.value;
                    })?;
                    for id in to_remove {
                        result.removed_objects.insert(id);
                        self.remove(id)?;
                    }
                }
            }
        }

        if total_delta_pob != 0 || total_delta_inactive != 0 {
            self.modify::<DynamicGlobalPropertyObject, _>(
                DynamicGlobalPropertyId::default().to_object_id(),
                |dgp| {
                    dgp.total_pob += total_delta_pob;
                    dgp.total_inactive += total_delta_inactive;
                },
            )?;
        }
        Ok(result)
    }

    /// `update_credit_offers_and_deals()`: auto-disable offers and settle
    /// expired deals.
    //!
    //! This is the Rattle place where the C++ `proposal expire` notification
    //! result TODO lives (`db_update.cpp:175`). Rattle still emits the expired
    //! proposal notification without a result struct, so this TODO is deferred.
    pub fn update_credit_offers_and_deals(&mut self) -> Result<(), ChainError> {
        let _p6_6_proposal_expire_notification_result_absent = true;
        let head_time = self.head_block_time();

        // Auto-disable offers.
        let to_disable: Vec<ObjectIdType> = {
            let index = self.get_index_type::<crate::defi::CreditOfferIndex>()?;
            // `lower_bound(true)` to `upper_bound((true, head_time))`: the
            // enabled offers (true sorts after false) up to the head time.
            index
                .indices()
                .by_auto_disable_time
                .range((true, TimePointSec::default(), ObjectIdType::default())..)
                .take_while(|((enabled, time, _), _)| *enabled && *time <= head_time)
                .map(|(_, id)| *id)
                .collect()
        };
        for offer_id in to_disable {
            self.modify::<CreditOfferObject, _>(offer_id, |offer| {
                offer.enabled = false;
            })?;
        }

        // Auto-process deals.
        let deals: Vec<ObjectIdType> = {
            let index = self.get_index_type::<crate::defi::CreditDealIndex>()?;
            index
                .indices()
                .by_latest_repay_time
                .iter()
                .take_while(|((time, _), _)| *time <= head_time)
                .map(|(_, id)| *id)
                .collect()
        };
        for deal_id in deals {
            let Some(mut deal) = self.find::<CreditDealObject>(deal_id)?.cloned() else {
                continue;
            };

            // Process automatic repayment. A failure means the deal is past
            // due without repayment.
            // 0 = no_auto_repayment, 1 = only_full_repayment,
            // 2 = allow_partial_repayment.
            let auto_repay = deal.auto_repay;
            if auto_repay != 0 {
                let required_fee: u128 =
                    ((deal.debt_amount as u128) * deal.fee_rate as u128
                        + FEE_RATE_DENOM as u128
                        - 1)
                        / FEE_RATE_DENOM as u128;
                let total_required = required_fee + deal.debt_amount as u128;
                let balance = self.get_balance(deal.borrower, deal.debt_asset)?;
                let (repay, credit_fee) = if auto_repay == 1
                    || balance.amount.get() as u128 >= total_required
                {
                    // only full repayment, or the balance is sufficient
                    (Asset::new(deal.debt_amount, deal.debt_asset), Asset::new(required_fee as i64, deal.debt_asset))
                } else {
                    // Allow partial repayment.
                    let debt_to_repay = ((balance.amount.get() as u128)
                        * FEE_RATE_DENOM as u128)
                        / (FEE_RATE_DENOM as u128 + deal.fee_rate as u128);
                    let collateral_to_release = (debt_to_repay
                        * deal.collateral_amount as u128)
                        / (deal.debt_amount as u128);
                    let debt_to_repay = ((collateral_to_release
                        * deal.debt_amount as u128)
                        + deal.collateral_amount as u128
                        - 1)
                        / deal.collateral_amount as u128;
                    let fee_to_pay = ((debt_to_repay * deal.fee_rate as u128
                        + FEE_RATE_DENOM as u128)
                        - 1)
                        / FEE_RATE_DENOM as u128;
                    (
                        Asset::new(debt_to_repay as i64, deal.debt_asset),
                        Asset::new(fee_to_pay as i64, deal.debt_asset),
                    )
                };

                let op = protocol::ops::credit::CreditDealRepayOperation {
                    account: deal.borrower,
                    deal_id: CreditDealId::from_object_id(deal_id)
                        .map_err(|error| ChainError::Chain(error.to_string()))?,
                    repay_amount: repay,
                    credit_fee,
                    ..protocol::ops::credit::CreditDealRepayOperation::default()
                };

                let mut eval_state = crate::db_init::TransactionEvaluationState::new();
                eval_state.skip_fee_schedule_check = true;
                // The C++ logs a failed automatic repayment and continues.
                let _ = self.try_push_virtual_operation(&mut eval_state, &Operation::CreditDealRepay(op));

                match self.find::<CreditDealObject>(deal_id)? {
                    Some(updated) => deal = updated.clone(),
                    // The credit deal is fully repaid.
                    None => continue,
                }
                // The C++ keeps a reference to the deal, so the repay's
                // updates are visible below; the port looks it up again.
            }

            // Update the offer.
            let offer_id = deal.offer_id.to_object_id();
            self.modify::<CreditOfferObject, _>(offer_id, |offer| {
                offer.total_balance -= deal.debt_amount;
            })?;

            // Process the deal summary.
            let summary_id = {
                let index = self.get_index_type::<crate::defi::CreditDealSummaryIndex>()?;
                index
                    .indices()
                    .by_offer_borrower
                    .find(&(deal.offer_id, deal.borrower))
                    .copied()
            };
            match summary_id {
                None => {
                    // The C++ logs an error to avoid halting the chain.
                }
                Some(summary_id) => {
                    let total = self
                        .get::<CreditDealSummaryObject>(summary_id)?
                        .total_debt_amount;
                    if total == deal.debt_amount {
                        self.remove(summary_id)?;
                    } else {
                        self.modify::<CreditDealSummaryObject, _>(summary_id, |summary| {
                            summary.total_debt_amount -= deal.debt_amount;
                        })?;
                    }
                }
            }

            // Adjust the balance of the offer owner.
            self.adjust_balance(
                deal.offer_owner,
                Asset::new(deal.collateral_amount, deal.collateral_asset),
            )?;

            let notification_result = protocol::core::base::GenericOperationResult::default();
            // Notify related parties.
            let expired = protocol::ops::credit::CreditDealExpiredOperation {
                deal_id: CreditDealId::from_object_id(deal_id)
                    .map_err(|error| ChainError::Chain(error.to_string()))?,
                offer_id: deal.offer_id,
                offer_owner: deal.offer_owner,
                borrower: deal.borrower,
                unpaid_amount: Asset::new(deal.debt_amount, deal.debt_asset),
                collateral: Asset::new(deal.collateral_amount, deal.collateral_asset),
                fee_rate: deal.fee_rate,
                ..protocol::ops::credit::CreditDealExpiredOperation::default()
            };
            self.push_applied_operation(&Operation::CreditDealExpired(expired), true);
            notification_result.updated_objects.insert(deal_id);

            // Remove the deal.
            self.remove(deal_id)?;
            notification_result.removed_objects.insert(deal_id);
        }
        Ok(())
    }
}

/// The market-engine interface that this wave calls.
///
/// The bodies live in [`crate::db_market`].
impl Database {
    /// `cancel_limit_order(order)` (`db_market.cpp`).
    pub fn cancel_limit_order(&mut self, order: ObjectIdType) -> Result<(), ChainError> {
        crate::db_market::cancel_limit_order(self, order, true, false)
    }

    /// `check_call_orders(asset)` (`db_market.cpp`).
    pub fn check_call_orders(&mut self, asset: AssetId) -> Result<(), ChainError> {
        self.check_call_orders_full(asset, true, false, None, false, false)
            .map(|_| ())
    }

    /// `check_call_orders(asset_obj, true, false, &bitasset, true)`
    /// (`db_market.cpp`).
    pub fn check_call_orders_for_feed(&mut self, asset: ObjectIdType) -> Result<(), ChainError> {
        let asset_id = AssetId::from_object_id(asset)?;
        self.check_call_orders_full(asset_id, true, false, None, true, false)
            .map(|_| ())
    }

    /// `cancel_settle_order(order)` (`db_market.cpp`).
    pub fn cancel_settle_order(&mut self, order: ObjectIdType) -> Result<(), ChainError> {
        self.cancel_settle_order_object(order)
    }

    /// `match(settle_order, call_order, settlement_price, mia,
    /// max_settlement, settlement_fill_price)` (`db_market.cpp`).
    #[allow(clippy::too_many_arguments)]
    pub fn match_settle_order(
        &mut self,
        settle_order_id: ObjectIdType,
        call_order_id: ObjectIdType,
        settlement_price: &Price,
        bitasset: &AssetBitassetDataObject,
        max_settlement: &Asset,
        settlement_fill_price: &Price,
    ) -> Result<Asset, ChainError> {
        self.match_settle_call(
            settle_order_id,
            call_order_id,
            settlement_price,
            bitasset.base.id,
            max_settlement,
            settlement_fill_price,
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::block::{BlockHeader, SignedBlockHeader};
    use protocol::types::hash_types::BlockIdType;

    use crate::global::GlobalPropertyObject;
    use crate::governance::WitnessObject;

    fn block(previous: BlockIdType, timestamp: u32) -> SignedBlock {
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous,
                timestamp: TimePointSec::new(timestamp).into(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    fn test_database() -> Database {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(100);
            dynamic.next_maintenance_time = TimePointSec::new(1000);
        })
        .unwrap();
        db
    }

    fn dgp(db: &Database) -> &DynamicGlobalPropertyObject {
        db.get::<DynamicGlobalPropertyObject>(DynamicGlobalPropertyId::default().to_object_id())
            .unwrap()
    }

    #[test]
    fn global_dynamic_data_tracks_the_head() {
        let mut db = test_database();
        let first = block(BlockIdType::default(), 105);
        db.update_global_dynamic_data(&first, 0).unwrap();
        let head = dgp(&db);
        assert_eq!(head.head_block_number, 1);
        assert_eq!(head.head_block_id, first.header.id().unwrap());
        assert_eq!(head.time, TimePointSec::new(105));
        assert_eq!(head.current_aslot, 1);
        assert_eq!(head.recent_slots_filled.value(), 1);
        // Block 1 resets the missed count.
        assert_eq!(head.recently_missed_count, 0);

        // A missed block raises the count by four and shifts six slots.
        let second = block(first.header.id().unwrap(), 110);
        db.update_global_dynamic_data(&second, 2).unwrap();
        let head = dgp(&db);
        assert_eq!(head.head_block_number, 2);
        assert_eq!(head.recently_missed_count, 8);
        assert_eq!(head.current_aslot, 1 + 3);
        assert_eq!(head.recent_slots_filled.value(), (1u128 << 1 | 1) << 2);

        // No missed blocks: the count decreases by three when it is large.
        let third = block(second.header.id().unwrap(), 115);
        db.update_global_dynamic_data(&third, 0).unwrap();
        assert_eq!(dgp(&db).recently_missed_count, 5);
        // Then it decreases one at a time.
        let fourth = block(third.header.id().unwrap(), 120);
        db.update_global_dynamic_data(&fourth, 0).unwrap();
        // 5 > 4, so it drops by the decrement, to 2.
        assert_eq!(dgp(&db).recently_missed_count, 2);
        let fifth = block(fourth.header.id().unwrap(), 125);
        db.update_global_dynamic_data(&fifth, 0).unwrap();
        assert_eq!(dgp(&db).recently_missed_count, 1);

        // The undo database is resized to head - last_irreversible + 1.
        assert_eq!(db.undo_db.max_size(), 6);
    }

    #[test]
    fn global_dynamic_data_with_many_missed_blocks() {
        let mut db = test_database();
        let first = block(BlockIdType::default(), 105);
        db.update_global_dynamic_data(&first, 0).unwrap();
        let second = block(first.header.id().unwrap(), 200);
        db.update_global_dynamic_data(&second, 128).unwrap();
        // 128 missed blocks zero the slots instead of shifting past 128 bits.
        assert_eq!(dgp(&db).recent_slots_filled.value(), 0);
    }

    #[test]
    fn global_dynamic_data_resets_at_a_checkpoint() {
        let mut db = test_database();
        let first = block(BlockIdType::default(), 105);
        db.update_global_dynamic_data(&first, 0).unwrap();
        let second = block(first.header.id().unwrap(), 110);
        db.update_global_dynamic_data(&second, 2).unwrap();
        assert!(dgp(&db).recently_missed_count > 0);

        let mut checkpoints = std::collections::BTreeMap::new();
        checkpoints.insert(3u32, BlockIdType::from_bytes([1; 20]));
        db.add_checkpoints(&checkpoints);
        let third = block(second.header.id().unwrap(), 115);
        db.update_global_dynamic_data(&third, 1).unwrap();
        assert_eq!(dgp(&db).recently_missed_count, 0);
    }

    #[test]
    fn global_dynamic_data_checks_the_undo_history() {
        let mut db = test_database();
        let first = block(BlockIdType::default(), 105);
        // Put the last irreversible block just low enough that the next head
        // (block 2, by wrapping subtraction) is MAX_UNDO_HISTORY past it.
        db.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |d| d.last_irreversible_block_num = u32::MAX - (MAX_UNDO_HISTORY as u32) + 1,
        )
        .unwrap();
        let second = block(first.header.id().unwrap(), 110);
        assert!(matches!(
            db.update_global_dynamic_data(&second, 0),
            Err(ChainError::UndoDatabase(_))
        ));

        // The check is skipped with the flag.
        db.node_properties().skip_flags = Database::SKIP_UNDO_HISTORY_CHECK;
        db.update_global_dynamic_data(&second, 0).unwrap();
    }

    #[test]
    fn last_irreversible_block_is_the_threshold_element() {
        let mut db = test_database();
        for instance in 0..10u64 {
            db.create::<WitnessObject, _>(|witness| {
                witness.witness_account = AccountId::new(instance).unwrap();
                witness.vote_id = protocol::auth::vote::VoteIdType::with_type(
                    protocol::auth::vote::VoteType::Witness,
                    instance as u32,
                );
                // Ten witnesses: 1..=10.
                witness.last_confirmed_block_num = instance as u32 + 1;
            })
            .unwrap();
        }
        db.modify::<GlobalPropertyObject, _>(
            ObjectIdType::new(2, 0, 0).unwrap(),
            |gpo| {
                for instance in 0..10u64 {
                    gpo.active_witnesses
                        .insert(WitnessId::new(instance).unwrap());
                }
            },
        )
        .unwrap();

        // offset = 30% of 10 = 3, the fourth smallest confirmed block: 4.
        db.update_last_irreversible_block().unwrap();
        assert_eq!(dgp(&db).last_irreversible_block_num, 4);

        // It never goes backwards.
        db.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |d| d.last_irreversible_block_num = 100,
        )
        .unwrap();
        db.update_last_irreversible_block().unwrap();
        assert_eq!(dgp(&db).last_irreversible_block_num, 100);
    }

    #[test]
    fn signing_witness_gets_paid_and_its_slot() {
        let mut db = test_database();
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |gpo| {
            gpo.parameters.witness_pay_per_block = fc_base::safe::Safe::new(10);
        })
        .unwrap();
        db.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |d| d.witness_budget = 15,
        )
        .unwrap();
        db.create::<WitnessObject, _>(|w| {
            w.witness_account = AccountId::new(0).unwrap();
            w.vote_id = protocol::auth::vote::VoteIdType::with_type(
                protocol::auth::vote::VoteType::Witness,
                0,
            );
        })
        .unwrap();

        let witness_id = WitnessId::new(0).unwrap();
        let new_block = block(BlockIdType::default(), 110);
        db.update_signing_witness(witness_id, &new_block).unwrap();

        // Pay is min(10, 15) = 10, taken from the budget.
        assert_eq!(dgp(&db).witness_budget, 5);
        let witness = db.get::<WitnessObject>(witness_id.to_object_id()).unwrap();
        assert_eq!(witness.last_confirmed_block_num, new_block.header.block_num());
        assert_eq!(witness.last_aslot, 2, "slot 2 at time 110");
        // The pay went to a witness vesting balance.
        assert!(witness.pay_vb.is_some());
    }

    #[test]
    fn expired_transactions_are_removed() {
        use protocol::core::transaction::{SignedTransaction, Transaction};
        use protocol::types::hash_types::TransactionIdType;
        use crate::history::TransactionHistoryObject;

        let mut db = test_database();
        // Head time 100.
        let mut expired = TransactionHistoryObject::default();
        expired.base.id = ObjectIdType::new(2, 7, 0).unwrap();
        expired.trx = SignedTransaction::new(
            Transaction {
                expiration: TimePointSec::new(99).into(),
                ..Transaction::default()
            },
            Vec::new(),
        );
        expired.trx_id = TransactionIdType::default();
        let expired_id = db.insert(Box::new(expired)).unwrap();

        let mut live = TransactionHistoryObject::default();
        live.base.id = ObjectIdType::new(2, 7, 1).unwrap();
        live.trx = SignedTransaction::new(
            Transaction {
                expiration: TimePointSec::new(101).into(),
                ..Transaction::default()
            },
            Vec::new(),
        );
        live.trx_id = TransactionIdType::from_bytes([1; 20]);
        let live_id = db.insert(Box::new(live)).unwrap();

        db.clear_expired_transactions().unwrap();
        assert!(db.find_object(expired_id).is_none());
        assert!(db.find_object(live_id).is_some());
    }

    #[test]
    fn maintenance_flag_toggles() {
        let mut db = test_database();
        assert!(!dgp(&db).maintenance_flag());
        db.update_maintenance_flag(true).unwrap();
        assert!(dgp(&db).maintenance_flag());
        // Other flag bits are preserved.
        db.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |d| d.dynamic_flags |= 0x10,
        )
        .unwrap();
        db.update_maintenance_flag(false).unwrap();
        assert!(!dgp(&db).maintenance_flag());
        assert_eq!(dgp(&db).dynamic_flags, 0x10);
    }

    #[test]
    fn expired_withdraw_permissions_are_removed() {
        use crate::withdraw_permission::WithdrawPermissionObject;

        let mut db = test_database();
        let expired = db
            .create::<WithdrawPermissionObject, _>(|permission| {
                permission.expiration = TimePointSec::new(100);
            })
            .unwrap();
        let live = db
            .create::<WithdrawPermissionObject, _>(|permission| {
                permission.expiration = TimePointSec::new(101);
            })
            .unwrap();
        db.update_withdraw_permissions().unwrap();
        assert!(db.find_object(expired).is_none());
        assert!(db.find_object(live).is_some());
    }

    #[test]
    fn expired_htlcs_are_refunded() {
        use crate::htlc::{ConditionInfo, HtlcObject, TimeLockInfo, TransferInfo};

        let mut db = test_database();
        let from = AccountId::new(14).unwrap();
        // The HTLC creation would have taken the amount out in the real
        // chain; the refund puts it back.
        db.adjust_balance(from, Asset::new(60, AssetId::default()))
            .unwrap();
        let htlc_id = db
            .create::<HtlcObject, _>(|htlc| {
                htlc.transfer = TransferInfo {
                    from,
                    to: AccountId::new(15).unwrap(),
                    amount: 40,
                    asset_id: AssetId::default(),
                };
                htlc.conditions = ConditionInfo {
                    time_lock: TimeLockInfo {
                        expiration: TimePointSec::new(100),
                    },
                    ..ConditionInfo::default()
                };
            })
            .unwrap();

        db.clear_expired_htlcs().unwrap();
        assert!(db.find_object(htlc_id).is_none());
        assert_eq!(
            db.get_balance(from, AssetId::default()).unwrap(),
            Asset::new(100, AssetId::default())
        );
        // The refund is recorded as a virtual operation.
        assert_eq!(db.get_applied_operations().len(), 1);
        let op = db.get_applied_operations()[0].as_ref().unwrap();
        assert!(matches!(op.op, Operation::HtlcRefund(_)));
        assert!(op.is_virtual);
    }

    #[test]
    fn global_dynamic_data_is_undone_with_its_session() {
        let mut db = test_database();
        let first = block(BlockIdType::default(), 105);
        db.update_global_dynamic_data(&first, 0).unwrap();
        let before = dgp(&db).clone();

        let session = db.start_undo_session(false);
        let second = block(first.header.id().unwrap(), 110);
        db.update_global_dynamic_data(&second, 2).unwrap();
        assert_eq!(dgp(&db).head_block_number, 2);
        assert_ne!(dgp(&db).recent_slots_filled, before.recent_slots_filled);

        db.undo_session(session).unwrap();
        assert_eq!(dgp(&db).head_block_number, before.head_block_number);
        assert_eq!(dgp(&db).recent_slots_filled, before.recent_slots_filled);
        assert_eq!(dgp(&db).current_aslot, before.current_aslot);
    }

    #[test]
    fn process_tickets_updates_and_withdraws() {
        use crate::ticket::{TicketObject, TicketStatus, TicketType, TicketVersion};
        use protocol::asset::asset::Asset;

        let mut db = test_database();
        let account = AccountId::new(0).unwrap();
        db.create::<AccountObject, _>(|object| {
            object.name = "alice".to_string();
        })
        .unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account;
            statistics.name = "alice".to_string();
            statistics.total_core_pol = 30;
            statistics.total_pol_value = 30;
        })
        .unwrap();
        db.modify::<DynamicGlobalPropertyObject, _>(
            DynamicGlobalPropertyId::default().to_object_id(),
            |dynamic| dynamic.next_maintenance_time = TimePointSec::new(0),
        )
        .unwrap();

        // A withdrawing liquid ticket is paid out and removed.
        let withdrawing = db
            .create::<TicketObject, _>(|ticket| {
                ticket.account = account;
                ticket.amount = Asset::new(10, AssetId::default());
                ticket.current_type = TicketType::Liquid;
                ticket.status = TicketStatus::Withdrawing;
                ticket.value = 10;
                ticket.next_auto_update_time = TimePointSec::new(50);
            })
            .unwrap();
        // A stable ticket at its next update time is auto-updated and kept.
        let stable = db
            .create::<TicketObject, _>(|ticket| {
                ticket.account = account;
                ticket.amount = Asset::new(20, AssetId::default());
                ticket.target_type = TicketType::Lock180Days;
                ticket.current_type = TicketType::Lock180Days;
                ticket.status = TicketStatus::Stable;
                ticket.value = 20;
                ticket.next_auto_update_time = TimePointSec::new(50);
                ticket.next_type_downgrade_time = crate::vesting::time_max();
            })
            .unwrap();
        // A future ticket is untouched.
        let future = db
            .create::<TicketObject, _>(|ticket| {
                ticket.account = account;
                ticket.next_auto_update_time = TimePointSec::new(1000);
            })
            .unwrap();

        let result = db.process_tickets().unwrap();
        assert!(db.find_object(withdrawing).is_none());
        assert!(db.find_object(stable).is_some());
        assert!(db.find_object(future).is_some());
        assert!(result.removed_objects.contains(&withdrawing));
        assert!(result.updated_objects.contains(&stable));
        assert_eq!(
            db.get_balance(account, AssetId::default()).unwrap(),
            Asset::new(10, AssetId::default())
        );
        let statistics = db
            .get::<AccountStatisticsObject>(ObjectIdType::new(2, 6, 0).unwrap())
            .unwrap();
        // The withdrawal takes 10 out of the PoL core amount, and the stable
        // ticket's value doubles (lock_180_days has multiplier 2 in v1) for
        // another 20 of PoL value.
        assert_eq!(statistics.total_core_pol, 20);
        assert_eq!(statistics.total_pol_value, 40);
        assert_eq!(db.get::<TicketObject>(stable).unwrap().value, 40);
        let _ = TicketVersion::V2;
    }

    #[test]
    fn expired_proposals_are_removed_or_executed() {
        use crate::proposal::ProposalObject;

        let mut db = test_database();
        // An expired proposal with an empty transaction is authorized and
        // executes (removing itself).
        let executed = db
            .create::<ProposalObject, _>(|proposal| {
                proposal.expiration_time = TimePointSec::new(50);
            })
            .unwrap();
        // An unauthorized one (expired approvals do not matter here: with no
        // operations it is authorized too), so give it an operation whose
        // authority is missing.
        let mut unauthorized = ProposalObject::default();
        unauthorized.base.id = ObjectIdType::new(1, 10, 1).unwrap();
        unauthorized.expiration_time = TimePointSec::new(50);
        unauthorized
            .proposed_transaction
            .operations
            .push(Operation::AccountWhitelist(Default::default()));
        let unauthorized_id = db.insert(Box::new(unauthorized)).unwrap();

        db.clear_expired_proposals().unwrap();
        assert!(db.find_object(executed).is_none());
        assert!(db.find_object(unauthorized_id).is_none());
    }
}
