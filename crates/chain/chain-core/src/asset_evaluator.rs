//! Asset evaluators, port of `libraries/chain/asset_evaluator.cpp`.
//!
//! The C++ evaluators keep pointers to the asset, its bitasset data and its
//! dynamic data between evaluation and application; this port keeps their
//! object ids and looks the objects up again, since the object database may
//! reallocate.

use protocol::asset::asset::Asset;
use protocol::asset::asset_ops::{
    AssetClaimFeesOperation, AssetClaimPoolOperation, AssetCreateOperation, AssetFundFeePoolOperation,
    AssetGlobalSettleOperation, AssetPublishFeedOperation,
    AssetReserveOperation, AssetSettleOperation, AssetUpdateBitassetOperation,
    AssetUpdateFeedProducersOperation, AssetUpdateIssuerOperation, AssetUpdateOperation,
};
use protocol::core::operations::{AssetIssueOperation, AssetIssueFeeParams};
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::types::config::HUNDRED_PERCENT;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::{
    IssuerPermissions, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
    NON_UIA_ONLY_ISSUER_PERMISSION_MASK, UIA_ASSET_ISSUER_PERMISSION_MASK, UIA_VALID_FLAGS_MASK,
    VALID_FLAGS_MASK,
};

use crate::account::AccountObject;
use crate::asset::{AssetBitassetDataIndex, AssetBitassetDataObject, AssetDynamicDataObject, AssetIndex, AssetObject};
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::db_market::is_authorized_asset;
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::*;
use crate::helpers::{ShareType, TimePointSec};
use crate::market::{CallOrderObject, CollateralBidIndex, ForceSettlementIndex};
use crate::prelude::*;
use crate::vesting::{add_seconds, seconds_between};

impl ChainOperationFee for AssetCreateOperation {
    type Params = protocol::asset::asset_ops::AssetCreateFeeParams;
    const OPERATION_TAG: u64 = 10;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params, None).map(|fee| fee.get())
    }

    fn calculate_with_schedule(
        &self,
        schedule: &protocol::asset::fee_schedule::FeeSchedule,
    ) -> Result<ShareType, fc_base::exception::Exception> {
        use protocol::asset::asset_ops::AssetCreateFeeParams;
        use protocol::auth::account::AccountTransferFeeParams;
        use protocol::ops::misc::TicketCreateFeeParams;
        let params = schedule
            .get::<AssetCreateFeeParams>()
            .cloned()
            .unwrap_or_default();
        // The sub-asset creation fee is the account transfer fee, but only
        // when both the account transfer and ticket create parameters exist.
        let sub_asset_creation_fee = if schedule.exists::<AccountTransferFeeParams>()
            && schedule.exists::<TicketCreateFeeParams>()
        {
            schedule
                .get::<AccountTransferFeeParams>()
                .map(|params| params.fee)
        } else {
            None
        };
        self.calculate_fee(&params, sub_asset_creation_fee)
            .map(|fee| fee.get())
    }
}
crate::chain_op_fee_safe!(AssetIssueOperation, 14, AssetIssueFeeParams);
crate::chain_op_fee_safe!(AssetReserveOperation, 15, protocol::asset::asset_ops::AssetReserveFeeParams);
crate::chain_op_fee_safe!(AssetFundFeePoolOperation, 16, protocol::asset::asset_ops::AssetFundFeePoolFeeParams);
crate::chain_op_fee_safe!(AssetUpdateOperation, 11, protocol::asset::asset_ops::AssetUpdateFeeParams);
crate::chain_op_fee_safe!(AssetUpdateBitassetOperation, 12, protocol::asset::asset_ops::AssetUpdateBitassetFeeParams);
crate::chain_op_fee_safe!(AssetUpdateFeedProducersOperation, 13, protocol::asset::asset_ops::AssetUpdateFeedProducersFeeParams);
crate::chain_op_fee_safe!(AssetGlobalSettleOperation, 18, protocol::asset::asset_ops::AssetGlobalSettleFeeParams);
crate::chain_op_fee_safe!(AssetSettleOperation, 17, protocol::asset::asset_ops::AssetSettleFeeParams);
crate::chain_op_fee_safe!(AssetPublishFeedOperation, 19, protocol::asset::asset_ops::AssetPublishFeedFeeParams);
crate::chain_op_fee_safe!(AssetClaimFeesOperation, 43, protocol::asset::asset_ops::AssetClaimFeesFeeParams);
crate::chain_op_fee_safe!(AssetUpdateIssuerOperation, 48, protocol::asset::asset_ops::AssetUpdateIssuerFeeParams);
crate::chain_op_fee_safe!(AssetClaimPoolOperation, 47, protocol::asset::asset_ops::AssetClaimPoolFeeParams);

/// `GRAPHENE_MAX_SHARE_SUPPLY` as a share type.
fn max_share_supply() -> ShareType {
    protocol::types::config::MAX_SHARE_SUPPLY
}

// The hardfork-gated option checks, `detail::check_*`. They are also used by
// the proposal hardfork visitor.

pub(crate) fn check_asset_options_hf_1774(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::AssetOptions,
) -> Result<(), ChainError> {
    if block_time < hardfork_core_1774_time() {
        if let Some(reward) = options.extensions.value.reward_percent {
            if !(i64::from(reward) < HUNDRED_PERCENT) {
                return Err(ChainError::assert(
                    "Asset extension reward percent must be less than 100% till HARDFORK_1774_TIME!",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn check_bitasset_options_hf_bsip74(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::BitassetOptions,
) -> Result<(), ChainError> {
    if !(block_time >= hardfork_core_bsip74_time()
        || options.extensions.value.margin_call_fee_ratio.is_none())
    {
        return Err(ChainError::assert(
            "A BitAsset's MCFR cannot be set before Hardfork BSIP74",
        ));
    }
    Ok(())
}

pub(crate) fn check_asset_options_hf_bsip81(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::AssetOptions,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_81_time() && options.extensions.value.taker_fee_percent.is_some()
    {
        return Err(ChainError::assert(
            "Taker fee percent should not be defined before HARDFORK_BSIP_81_TIME",
        ));
    }
    Ok(())
}

pub(crate) fn check_asset_options_hf_bsip_48_75(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::AssetOptions,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_48_75_time()
        && 0 != (options.issuer_permissions & !ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK)
    {
        return Err(ChainError::assert(
            "New asset issuer permission bits should not be set before HARDFORK_BSIP_48_75_TIME",
        ));
    }
    Ok(())
}

pub(crate) fn check_bitasset_options_hf_bsip_48_75(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::BitassetOptions,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_48_75_time() {
        if options.extensions.value.maintenance_collateral_ratio.is_some() {
            return Err(ChainError::assert(
                "Maintenance collateral ratio should not be defined by asset owner before HARDFORK_BSIP_48_75_TIME",
            ));
        }
        if options.extensions.value.maximum_short_squeeze_ratio.is_some() {
            return Err(ChainError::assert(
                "Maximum short squeeze ratio should not be defined by asset owner before HARDFORK_BSIP_48_75_TIME",
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_asset_update_extensions_hf_bsip_48_75(
    block_time: TimePointSec,
    extensions: &protocol::asset::asset_ops::AssetUpdateExt,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_48_75_time() {
        if extensions.new_precision.is_some() {
            return Err(ChainError::assert(
                "new_precision should not be set before HARDFORK_BSIP_48_75_TIME",
            ));
        }
        if extensions.skip_core_exchange_rate.is_some() {
            return Err(ChainError::assert(
                "skip_core_exchange_rate should not be set before HARDFORK_BSIP_48_75_TIME",
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_asset_publish_feed_extensions_hf_bsip77(
    block_time: TimePointSec,
    extensions: &protocol::asset::asset_ops::AssetPublishFeedExt,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_77_time()
        && extensions.initial_collateral_ratio.is_some()
    {
        return Err(ChainError::assert(
            "Initial collateral ratio should not be defined before HARDFORK_BSIP_77_TIME",
        ));
    }
    Ok(())
}

pub(crate) fn check_bitasset_options_hf_bsip77(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::BitassetOptions,
) -> Result<(), ChainError> {
    if block_time < hardfork_bsip_77_time()
        && options.extensions.value.initial_collateral_ratio.is_some()
    {
        return Err(ChainError::assert(
            "Initial collateral ratio should not be defined before HARDFORK_BSIP_77_TIME",
        ));
    }
    Ok(())
}

pub(crate) fn check_bitasset_options_hf_bsip87(
    block_time: TimePointSec,
    options: &protocol::asset::asset_ops::BitassetOptions,
) -> Result<(), ChainError> {
    if options.extensions.value.force_settle_fee_percent.is_some()
        && block_time < hardfork_core_bsip87_time()
    {
        return Err(ChainError::assert(
            "A BitAsset's FSFP cannot be set before Hardfork BSIP87",
        ));
    }
    Ok(())
}

pub(crate) fn check_asset_claim_fees_hardfork_87_74_collatfee(
    block_time: TimePointSec,
    op: &AssetClaimFeesOperation,
) -> Result<(), ChainError> {
    if op.extensions.value.claim_from_asset_id.is_some()
        && block_time < hardfork_core_bsip_87_74_collatfee_time()
    {
        return Err(ChainError::assert(
            "Collateral-denominated fees are not yet active and therefore cannot be claimed.",
        ));
    }
    Ok(())
}

pub(crate) fn check_asset_options_hf_core2281(
    next_maint_time: TimePointSec,
    options: &protocol::asset::asset_ops::AssetOptions,
) -> Result<(), ChainError> {
    if !(next_maint_time > hardfork_core_2281_time())
        && 0 != (options.issuer_permissions & IssuerPermissions::DISABLE_COLLATERAL_BIDDING)
    {
        return Err(ChainError::assert(
            "New asset issuer permission bit 'disable_collateral_bidding' should not be set before Hardfork core-2281",
        ));
    }
    Ok(())
}

pub(crate) fn check_asset_options_hf_core2467(
    next_maint_time: TimePointSec,
    options: &protocol::asset::asset_ops::AssetOptions,
) -> Result<(), ChainError> {
    if !(next_maint_time > hardfork_core_2467_time())
        && 0 != (options.issuer_permissions & IssuerPermissions::DISABLE_BSRM_UPDATE)
    {
        return Err(ChainError::assert(
            "New asset issuer permission bit 'disable_bsrm_update' should not be set before Hardfork core-2467",
        ));
    }
    Ok(())
}

pub(crate) fn check_bitasset_opts_hf_core2467(
    next_maint_time: TimePointSec,
    options: &protocol::asset::asset_ops::BitassetOptions,
) -> Result<(), ChainError> {
    if !(next_maint_time > hardfork_core_2467_time())
        && options.extensions.value.black_swan_response_method.is_some()
    {
        return Err(ChainError::assert(
            "A BitAsset's black swan response method cannot be set before Hardfork core-2467",
        ));
    }
    Ok(())
}

/// The `OperationEvaluator` of `asset_create_evaluator`.
pub struct AssetCreateEvaluator;

impl OperationEvaluator for AssetCreateEvaluator {
    fn operation_type(&self) -> u64 {
        10 // asset_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetCreate(op) = op else {
            return Err(ChainError::Chain(
                "asset_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        check_asset_options_hf_1774(now, &op.common_options)?;
        check_asset_options_hf_bsip_48_75(now, &op.common_options)?;
        check_asset_options_hf_bsip81(now, &op.common_options)?;
        check_asset_options_hf_core2281(next_maint_time, &op.common_options)?;
        check_asset_options_hf_core2467(next_maint_time, &op.common_options)?;
        if let Some(bitasset_opts) = &op.bitasset_opts {
            check_bitasset_options_hf_bsip_48_75(now, bitasset_opts)?;
            check_bitasset_options_hf_bsip74(now, bitasset_opts)?;
            check_bitasset_options_hf_bsip77(now, bitasset_opts)?;
            check_bitasset_options_hf_bsip87(now, bitasset_opts)?;
            check_bitasset_opts_hf_core2467(next_maint_time, bitasset_opts)?;
        }

        if next_maint_time > hardfork_core_2281_time() {
            op.common_options
                .validate_flags(op.bitasset_opts.is_some(), true)
                .map_err(ChainError::Exception)?;
        } else if now >= hardfork_bsip_48_75_time() {
            op.common_options
                .validate_flags(op.bitasset_opts.is_some(), false)
                .map_err(ChainError::Exception)?;
        }

        let chain_parameters = &db.get_global_properties().parameters;
        if !(op.common_options.whitelist_authorities.len() as u8
            <= chain_parameters.maximum_asset_whitelist_authorities)
        {
            return Err(ChainError::assert("too many whitelist authorities"));
        }
        if !(op.common_options.blacklist_authorities.len() as u8
            <= chain_parameters.maximum_asset_whitelist_authorities)
        {
            return Err(ChainError::assert("too many blacklist authorities"));
        }
        for id in op.common_options.whitelist_authorities.iter() {
            db.get::<AccountObject>(id.to_object_id())?;
        }
        for id in op.common_options.blacklist_authorities.iter() {
            db.get::<AccountObject>(id.to_object_id())?;
        }

        {
            let index = db.get_index_type::<AssetIndex>()?;
            if index.indices().by_symbol.find(&op.symbol).is_some() {
                return Err(ChainError::assert("asset symbol already exists"));
            }
            if now > hardfork_385_time() {
                if let Some(dotpos) = op.symbol.rfind('.') {
                    let prefix = &op.symbol[..dotpos];
                    let prefix_id = index.indices().by_symbol.find(&prefix.to_string()).copied().ok_or_else(|| {
                        ChainError::assert(format!(
                            "Asset {} may only be created by issuer of asset {}, but asset {} has not been created",
                            op.symbol, prefix, prefix
                        ))
                    })?;
                    let prefix_asset = index.indices().get(prefix_id).ok_or_else(|| {
                        ChainError::Chain(format!("asset {prefix_id} is indexed"))
                    })?;
                    if prefix_asset.issuer != op.issuer {
                        return Err(ChainError::assert(format!(
                            "Asset {} may only be created by issuer of {}",
                            op.symbol, prefix
                        )));
                    }
                }
            }
        }

        if let Some(bitasset_opts) = &op.bitasset_opts {
            let backing = db.get::<AssetObject>(bitasset_opts.short_backing_asset.to_object_id())?.clone();
            if backing.is_market_issued() {
                let backing_bitasset_data = backing
                    .bitasset_data(db)
                    .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?
                    .clone();
                let backing_backing = db.get::<AssetObject>(
                    backing_bitasset_data.options.short_backing_asset.to_object_id(),
                )?.clone();
                if backing_backing.is_market_issued() {
                    return Err(ChainError::assert(
                        "May not create a bitasset backed by a bitasset backed by a bitasset.",
                    ));
                }
                if op.issuer == protocol::types::config::COMMITTEE_ACCOUNT
                    && backing_backing.get_id() != AssetId::default()
                {
                    return Err(ChainError::assert(
                        "May not create a blockchain-controlled market asset which is not backed by CORE.",
                    ));
                }
            } else if op.issuer == protocol::types::config::COMMITTEE_ACCOUNT
                && backing.get_id() != AssetId::default()
            {
                return Err(ChainError::assert(
                    "May not create a blockchain-controlled market asset which is not backed by CORE.",
                ));
            }
            if !(bitasset_opts.feed_lifetime_sec > u32::from(chain_parameters.block_interval)
                && bitasset_opts.force_settlement_delay_sec
                    > u32::from(chain_parameters.block_interval))
            {
                return Err(ChainError::assert(
                    "feed lifetime and force settlement delay must exceed the block interval",
                ));
            }
        }

        if op.is_prediction_market {
            let bitasset_opts = op.bitasset_opts.as_ref().ok_or_else(|| {
                ChainError::assert("prediction market requires bitasset options")
            })?;
            let backing =
                db.get::<AssetObject>(bitasset_opts.short_backing_asset.to_object_id())?;
            if !(op.precision == backing.precision) {
                return Err(ChainError::assert(
                    "prediction market precision must equal the backing asset's",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        // convert_fee()
        let mut fee_from_account = fee_state.fee_from_account;
        let mut core_fee_paid = fee_state.core_fee_paid;
        if fee_state.fee_asset_id != AssetId::default() {
            db.modify::<AssetDynamicDataObject, _>(
                fee_state.fee_asset_dynamic_id,
                |dynamic| {
                    dynamic.accumulated_fees += fee_from_account.amount.get();
                    dynamic.fee_pool -= core_fee_paid;
                },
            )?;
        }
        // asset_create_evaluator::pay_fee: half the fee is paid normally, the
        // other half is left to the new asset's fee pool.
        let fee_is_odd = (core_fee_paid % 2) != 0;
        core_fee_paid -= core_fee_paid / 2;
        pay_fee(db, fee_state.fee_paying_account, core_fee_paid)?;

        // do_apply
        let hf_429 = fee_is_odd && db.head_block_time() > hardfork_core_429_time();
        let pool_fee = core_fee_paid - if hf_429 { 1 } else { 0 };
        let dyn_asset = db.create::<AssetDynamicDataObject, _>(|dynamic| {
            dynamic.current_supply = 0;
            dynamic.fee_pool = pool_fee;
        })?;
        if fee_is_odd && !hf_429 {
            let core_dynamic = db.get_core_dynamic_data().base.id;
            db.modify::<AssetDynamicDataObject, _>(core_dynamic, |dynamic| {
                dynamic.current_supply += 1;
            })?;
        }

        let next_asset_id = db.get_index_type::<AssetIndex>()?.get_next_id();
        let bit_asset_id = match &op.bitasset_opts {
            Some(bitasset_opts) => {
                let options = bitasset_opts.clone();
                let is_prediction_market = op.is_prediction_market;
                Some(db.create::<AssetBitassetDataObject, _>(|data| {
                    data.options = options;
                    data.is_prediction_market = is_prediction_market;
                    data.asset_id = AssetId::from_object_id(next_asset_id)
                        .expect("an asset id fits");
                })?)
            }
            None => None,
        };

        let issuer = op.issuer;
        let symbol = op.symbol.clone();
        let precision = op.precision;
        let mut options = op.common_options.clone();
        if options.core_exchange_rate.base.asset_id.instance == 0 {
            options.core_exchange_rate.quote.asset_id =
                AssetId::from_object_id(next_asset_id).expect("an asset id fits");
        } else {
            options.core_exchange_rate.base.asset_id =
                AssetId::from_object_id(next_asset_id).expect("an asset id fits");
        }
        let dynamic_id = dyn_asset;
        let bitasset_id = bit_asset_id
            .map(|id| chain_types::impl_ids::AssetBitassetDataId::from_object_id(id).expect("a bitasset id fits"));
        let creation_block_num = db.current_block_num;
        let creation_time = db.current_block_time;
        let new_asset = db.create::<AssetObject, _>(|asset| {
            asset.issuer = issuer;
            asset.symbol = symbol;
            asset.precision = precision;
            asset.options = options;
            asset.dynamic_asset_data_id =
                chain_types::impl_ids::AssetDynamicDataId::from_object_id(dynamic_id)
                    .expect("a dynamic data id fits");
            asset.bitasset_data_id = bitasset_id;
            asset.creation_block_num = creation_block_num;
            asset.creation_time = creation_time;
        })?;
        if new_asset != next_asset_id {
            return Err(ChainError::assert(
                "Unexpected object database error, object id mismatch",
            ));
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(new_asset))
    }
}

/// The `OperationEvaluator` of `asset_issue_evaluator`.
pub struct AssetIssueEvaluator;

impl OperationEvaluator for AssetIssueEvaluator {
    fn operation_type(&self) -> u64 {
        14 // asset_issue
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetIssue(op) = op else {
            return Err(ChainError::Chain(
                "asset_issue evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset = db.get::<AssetObject>(op.asset_to_issue.asset_id.to_object_id())?.clone();
        if op.issuer != asset.issuer {
            return Err(ChainError::assert("issuer mismatch"));
        }
        if asset.is_market_issued() {
            return Err(ChainError::assert("Cannot manually issue a market-issued asset."));
        }
        if asset.is_liquidity_pool_share_asset() {
            return Err(ChainError::assert(
                "Cannot manually issue a liquidity pool share asset.",
            ));
        }
        if !asset.can_create_new_supply() {
            return Err(ChainError::assert("Can not create new supply"));
        }
        let to_account = db.get::<AccountObject>(op.issue_to_account.to_object_id())?.clone();
        if !is_authorized_asset(db, &to_account, &asset) {
            return Err(ChainError::assert("The account is unauthorized by the asset"));
        }
        let dynamic_id = asset.dynamic_asset_data_id.to_object_id();
        {
            let dynamic = db.get::<AssetDynamicDataObject>(dynamic_id)?;
            if !(dynamic
                .current_supply
                .checked_add(op.asset_to_issue.amount.get())
                .map(|supply| supply <= asset.options.max_supply.get())
                .unwrap_or(false))
            {
                return Err(ChainError::assert("max supply exceeded"));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(op.issue_to_account, op.asset_to_issue)?;
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.current_supply += op.asset_to_issue.amount.get();
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_reserve_evaluator`.
pub struct AssetReserveEvaluator;

impl OperationEvaluator for AssetReserveEvaluator {
    fn operation_type(&self) -> u64 {
        15 // asset_reserve
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetReserve(op) = op else {
            return Err(ChainError::Chain(
                "asset_reserve evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset = db.get::<AssetObject>(op.amount_to_reserve.asset_id.to_object_id())?.clone();
        if asset.is_market_issued() {
            return Err(crate::database::graphene_error(
                chain_types::exceptions::ASSET_RESERVE_INVALID_ON_MIA,
                format!("Cannot reserve {} because it is a market-issued asset", asset.symbol),
            ));
        }
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !is_authorized_asset(db, payer, &asset) {
            return Err(ChainError::assert("The account is unauthorized by the asset"));
        }
        let dynamic_id = asset.dynamic_asset_data_id.to_object_id();
        {
            let dynamic = db.get::<AssetDynamicDataObject>(dynamic_id)?;
            if !asset.is_liquidity_pool_share_asset() {
                if !(dynamic.current_supply >= op.amount_to_reserve.amount.get()) {
                    return Err(ChainError::assert(
                        "Can not reserve an amount that is more than the current supply",
                    ));
                }
            } else if !(dynamic.current_supply > op.amount_to_reserve.amount.get()) {
                return Err(ChainError::assert(
                    "The asset is a liquidity pool share asset thus can only reserve an amount that is less than the current supply",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.payer,
            op.amount_to_reserve.checked_neg().map_err(ChainError::Exception)?,
        )?;
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.current_supply -= op.amount_to_reserve.amount.get();
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_fund_fee_pool_evaluator`.
pub struct AssetFundFeePoolEvaluator;

impl OperationEvaluator for AssetFundFeePoolEvaluator {
    fn operation_type(&self) -> u64 {
        16 // asset_fund_fee_pool
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetFundFeePool(op) = op else {
            return Err(ChainError::Chain(
                "asset_fund_fee_pool evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset = db.get::<AssetObject>(op.asset_id.to_object_id())?;
        let dynamic_id = asset.dynamic_asset_data_id.to_object_id();

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.adjust_balance(
            op.from_account,
            Asset::new(op.amount.get(), AssetId::default())
                .checked_neg()
                .map_err(ChainError::Exception)?,
        )?;
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.fee_pool += op.amount.get();
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// `validate_new_issuer(d, a, new_issuer)`.
fn validate_new_issuer(
    db: &Database,
    asset: &AssetObject,
    new_issuer: AccountId,
) -> Result<(), ChainError> {
    if db.find_object(new_issuer.to_object_id()).is_none() {
        return Err(ChainError::assert("New issuer account does not exist"));
    }
    if asset.is_market_issued() && new_issuer == protocol::types::config::COMMITTEE_ACCOUNT {
        let bitasset = asset
            .bitasset_data(db)
            .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?;
        let backing = db.get::<AssetObject>(bitasset.options.short_backing_asset.to_object_id())?;
        if backing.is_market_issued() {
            let backing_bitasset = backing
                .bitasset_data(db)
                .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?;
            let backing_backing =
                db.get::<AssetObject>(backing_bitasset.options.short_backing_asset.to_object_id())?;
            if backing_backing.get_id() != AssetId::default() {
                return Err(ChainError::assert(
                    "May not create a blockchain-controlled market asset which is not backed by CORE.",
                ));
            }
        } else if backing.get_id() != AssetId::default() {
            return Err(ChainError::assert(
                "May not create a blockchain-controlled market asset which is not backed by CORE.",
            ));
        }
    }
    Ok(())
}

/// The `OperationEvaluator` of `asset_update_evaluator`.
pub struct AssetUpdateEvaluator;

impl OperationEvaluator for AssetUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        11 // asset_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetUpdate(op) = op else {
            return Err(ChainError::Chain(
                "asset_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        check_asset_options_hf_1774(now, &op.new_options)?;
        check_asset_options_hf_bsip_48_75(now, &op.new_options)?;
        check_asset_options_hf_bsip81(now, &op.new_options)?;
        check_asset_options_hf_core2281(next_maint_time, &op.new_options)?;
        check_asset_options_hf_core2467(next_maint_time, &op.new_options)?;
        check_asset_update_extensions_hf_bsip_48_75(now, &op.extensions.value)?;

        let hf_bsip_48_75_passed = now >= hardfork_bsip_48_75_time();
        let hf_core_2281_passed = next_maint_time > hardfork_core_2281_time();
        let hf_core_2467_passed = next_maint_time > hardfork_core_2467_time();

        let asset_id = op.asset_to_update.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        {
            let mut copy = asset.clone();
            copy.options = op.new_options.clone();
            copy.validate()
                .map_err(|message| ChainError::assert(message))?;
        }

        if let Some(new_issuer) = op.new_issuer {
            if !(now < hardfork_core_199_time()) {
                return Err(ChainError::assert(
                    "Since Hardfork #199, updating issuer requires the use of asset_update_issuer_operation.",
                ));
            }
            validate_new_issuer(db, &asset, new_issuer)?;
        }

        let bitasset_id = if asset.is_market_issued() {
            asset.bitasset_data_id.map(|id| id.to_object_id())
        } else {
            None
        };

        if hf_core_2467_passed {
            if !asset.is_market_issued() {
                if 0 != (op.new_options.issuer_permissions & NON_UIA_ONLY_ISSUER_PERMISSION_MASK) {
                    return Err(ChainError::assert(
                        "Unable to set non-UIA issuer permission bits on UIA",
                    ));
                }
            } else {
                let bitasset = db.get::<AssetBitassetDataObject>(
                    bitasset_id.expect("a market-issued asset has bitasset data"),
                )?;
                if bitasset.is_prediction_market
                    && 0 != (op.new_options.issuer_permissions
                        & IssuerPermissions::DISABLE_BSRM_UPDATE)
                {
                    return Err(ChainError::assert(
                        "Unable to set disable_bsrm_update issuer permission bit on PM",
                    ));
                }
            }
        }

        let mut enabled_issuer_permissions_mask =
            asset.options.get_enabled_issuer_permissions_mask();
        if hf_bsip_48_75_passed && asset.is_market_issued() {
            let bitasset = db.get::<AssetBitassetDataObject>(
                bitasset_id.expect("a market-issued asset has bitasset data"),
            )?;
            if bitasset.is_prediction_market {
                let mut copy = asset.clone();
                copy.options = op.new_options.clone();
                if !copy.can_global_settle() {
                    return Err(ChainError::assert(
                        "The global_settle permission should be enabled for prediction markets",
                    ));
                }
                enabled_issuer_permissions_mask |= IssuerPermissions::GLOBAL_SETTLE;
            }
        }

        let dynamic_id = asset.dynamic_asset_data_id.to_object_id();
        let current_supply = db.get::<AssetDynamicDataObject>(dynamic_id)?.current_supply;
        if current_supply != 0 {
            let new_enabled = op.new_options.get_enabled_issuer_permissions_mask();
            let reinstated = new_enabled & !enabled_issuer_permissions_mask;
            if hf_core_2467_passed && !asset.is_market_issued() {
                if 0 != (reinstated & UIA_ASSET_ISSUER_PERMISSION_MASK) {
                    return Err(ChainError::assert(
                        "Cannot reinstate previously revoked issuer permissions on a UIA if current supply is non-zero, unless to unset non-UIA issuer permission bits.",
                    ));
                }
            } else if hf_core_2467_passed
                && db
                    .get::<AssetBitassetDataObject>(
                        bitasset_id.expect("a market-issued asset has bitasset data"),
                    )?
                    .is_prediction_market
            {
                if 0 != (reinstated
                    & !IssuerPermissions::DISABLE_BSRM_UPDATE)
                {
                    return Err(ChainError::assert(
                        "Cannot reinstate previously revoked issuer permissions on a PM if current supply is non-zero, unless to unset the disable_bsrm_update issuer permission bit.",
                    ));
                }
            } else if 0 != reinstated {
                return Err(ChainError::assert(
                    "Cannot reinstate previously revoked issuer permissions on an asset if current supply is non-zero.",
                ));
            }
            if op.extensions.value.new_precision.is_some() {
                return Err(ChainError::assert(
                    "Cannot update precision if current supply is non-zero",
                ));
            }
            if hf_bsip_48_75_passed
                && !(current_supply <= op.new_options.max_supply.get())
            {
                return Err(ChainError::assert(
                    "Max supply should not be smaller than current supply",
                ));
            }
        }

        if hf_core_2281_passed {
            op.new_options
                .validate_flags(asset.is_market_issued(), true)
                .map_err(ChainError::Exception)?;
        } else if hf_bsip_48_75_passed {
            op.new_options
                .validate_flags(asset.is_market_issued(), false)
                .map_err(ChainError::Exception)?;
        }

        if hf_bsip_48_75_passed {
            let valid_flags_mask = if hf_core_2281_passed {
                VALID_FLAGS_MASK
            } else {
                VALID_FLAGS_MASK & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING
            };
            let check_bits = if asset.is_market_issued() {
                valid_flags_mask
            } else {
                UIA_VALID_FLAGS_MASK
            };
            if 0 != ((op.new_options.flags ^ asset.options.flags)
                & check_bits
                & !enabled_issuer_permissions_mask)
            {
                return Err(ChainError::assert(
                    "Flag change is forbidden by issuer permissions",
                ));
            }
        } else if 0 != ((op.new_options.flags ^ asset.options.flags)
            & !asset.options.issuer_permissions)
        {
            return Err(ChainError::assert(
                "Flag change is forbidden by issuer permissions",
            ));
        }

        if op.issuer != asset.issuer {
            return Err(ChainError::assert(format!(
                "Incorrect issuer for asset! ({} != {})",
                op.issuer, asset.issuer
            )));
        }
        if !(asset.can_update_max_supply()
            || asset.options.max_supply.get() == op.new_options.max_supply.get())
        {
            return Err(ChainError::assert("Can not update max supply"));
        }

        if let Some(new_precision) = op.extensions.value.new_precision {
            if new_precision == asset.precision {
                return Err(ChainError::assert(
                    "Specified a new precision but it does not change",
                ));
            }
            if asset.is_market_issued() {
                let bitasset = db.get::<AssetBitassetDataObject>(
                    bitasset_id.expect("a market-issued asset has bitasset data"),
                )?;
                if bitasset.is_prediction_market {
                    return Err(ChainError::assert(
                        "Can not update precision of a prediction market",
                    ));
                }
            }
            // If any other asset is backed by this asset, this asset's
            // precision can't be updated.
            let backing_another_asset = {
                let index = db.get_index_type::<AssetBitassetDataIndex>()?;
                let itr = index
                    .indices()
                    .by_short_backing_asset
                    .range(op.asset_to_update..);
                itr.into_iter()
                    .next()
                    .map(|(backing, _)| *backing == op.asset_to_update)
                    .unwrap_or(false)
            };
            if backing_another_asset {
                return Err(ChainError::assert(
                    "Asset is backed by this asset, can not update precision",
                ));
            }
        }

        let chain_parameters = &db.get_global_properties().parameters;
        if !(op.new_options.whitelist_authorities.len() as u8
            <= chain_parameters.maximum_asset_whitelist_authorities)
        {
            return Err(ChainError::assert("too many whitelist authorities"));
        }
        for id in op.new_options.whitelist_authorities.iter() {
            db.get::<AccountObject>(id.to_object_id())?;
        }
        if !(op.new_options.blacklist_authorities.len() as u8
            <= chain_parameters.maximum_asset_whitelist_authorities)
        {
            return Err(ChainError::assert("too many blacklist authorities"));
        }
        for id in op.new_options.blacklist_authorities.iter() {
            db.get::<AccountObject>(id.to_object_id())?;
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        // If we are now disabling force settlements, cancel all open force
        // settlement orders.
        if (op.new_options.flags & IssuerPermissions::DISABLE_FORCE_SETTLE) != 0
            && asset.can_force_settle()
        {
            let settle_ids: Vec<ObjectIdType> = {
                let index = db.get_index_type::<ForceSettlementIndex>()?;
                index
                    .indices()
                    .by_expiration
                    .range((
                        op.asset_to_update,
                        TimePointSec::default(),
                        ObjectIdType::default(),
                    )..)
                    .take_while(|((asset, _, _), _)| *asset == op.asset_to_update)
                    .map(|((_, _, id), _)| *id)
                    .collect()
            };
            for id in settle_ids {
                db.cancel_settle_order(id)?;
            }
        }

        // If we are now disabling collateral bidding, cancel all open
        // collateral bids.
        if (op.new_options.flags & IssuerPermissions::DISABLE_COLLATERAL_BIDDING) != 0
            && asset.can_bid_collateral()
        {
            let bid_ids: Vec<ObjectIdType> = {
                let index = db.get_index_type::<CollateralBidIndex>()?;
                index
                    .indices()
                    .by_price
                    .iter()
                    .filter(|((asset, _), _)| *asset == op.asset_to_update)
                    .map(|((_, (_, id)), _)| *id)
                    .collect()
            };
            for id in bid_ids {
                db.cancel_bid(id, false)?;
            }
        }

        // For market-issued assets, if the core exchange rate changed, update
        // the flag in bitasset data.
        if op.extensions.value.skip_core_exchange_rate.is_none()
            && asset.is_market_issued()
            && asset.options.core_exchange_rate != op.new_options.core_exchange_rate
        {
            let bitasset_id = bitasset_id
                .or_else(|| asset.bitasset_data_id.map(|id| id.to_object_id()))
                .expect("a market-issued asset has bitasset data");
            if !db.get::<AssetBitassetDataObject>(bitasset_id)?.asset_cer_updated {
                db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
                    data.asset_cer_updated = true;
                })?;
            }
        }

        db.modify::<AssetObject, _>(asset_id, |asset| {
            if let Some(new_issuer) = op.new_issuer {
                asset.issuer = new_issuer;
            }
            if let Some(new_precision) = op.extensions.value.new_precision {
                asset.precision = new_precision;
            }
            if op.extensions.value.skip_core_exchange_rate.is_some() {
                let old_cer = asset.options.core_exchange_rate;
                asset.options = op.new_options.clone();
                asset.options.core_exchange_rate = old_cer;
            } else {
                asset.options = op.new_options.clone();
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_update_issuer_evaluator`.
pub struct AssetUpdateIssuerEvaluator;

impl OperationEvaluator for AssetUpdateIssuerEvaluator {
    fn operation_type(&self) -> u64 {
        48 // asset_update_issuer
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetUpdateIssuer(op) = op else {
            return Err(ChainError::Chain(
                "asset_update_issuer evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset_id = op.asset_to_update.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        validate_new_issuer(db, &asset, op.new_issuer)?;
        if op.issuer != asset.issuer {
            return Err(ChainError::assert(format!(
                "Incorrect issuer for asset! ({} != {})",
                op.issuer, asset.issuer
            )));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let new_issuer = op.new_issuer;
        db.modify::<AssetObject, _>(asset_id, |asset| {
            asset.issuer = new_issuer;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// `check_children_of_bitasset(d, op, new_backing_asset)`.
fn check_children_of_bitasset(
    db: &Database,
    op: &AssetUpdateBitassetOperation,
    new_backing_asset: &AssetObject,
) -> Result<(), ChainError> {
    if new_backing_asset.get_id() == AssetId::default() {
        return Ok(());
    }
    let index = db.get_index_type::<AssetBitassetDataIndex>()?;
    let children: Vec<ObjectIdType> = index
        .indices()
        .by_short_backing_asset
        .range(op.asset_to_update..)
        .take_while(|(backing, _)| **backing == op.asset_to_update)
        .flat_map(|(_, ids)| ids.iter().copied())
        .collect();
    for child_id in children {
        let bitasset_data = index.indices().get(child_id).ok_or_else(|| {
            ChainError::Chain(format!("bitasset data {child_id} is indexed"))
        })?;
        let child = db.get::<AssetObject>(bitasset_data.asset_id.to_object_id())?;
        if child.get_id() == op.new_options.short_backing_asset {
            return Err(ChainError::assert(
                "A BitAsset would be invalidated by changing this backing asset ('A' backed by 'B' backed by 'A').",
            ));
        }
        if child.issuer == protocol::types::config::COMMITTEE_ACCOUNT {
            return Err(ChainError::assert(
                "A blockchain-controlled market asset would be invalidated by changing this backing asset.",
            ));
        }
        if new_backing_asset.is_market_issued() {
            return Err(ChainError::assert(
                "A non-blockchain controlled BitAsset would be invalidated by changing this backing asset.",
            ));
        }
    }
    Ok(())
}

/// The `OperationEvaluator` of `asset_update_bitasset_evaluator`.
pub struct AssetUpdateBitassetEvaluator;

impl OperationEvaluator for AssetUpdateBitassetEvaluator {
    fn operation_type(&self) -> u64 {
        12 // asset_update_bitasset
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetUpdateBitasset(op) = op else {
            return Err(ChainError::Chain(
                "asset_update_bitasset evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        check_bitasset_options_hf_bsip_48_75(now, &op.new_options)?;
        check_bitasset_options_hf_bsip74(now, &op.new_options)?;
        check_bitasset_options_hf_bsip77(now, &op.new_options)?;
        check_bitasset_options_hf_bsip87(now, &op.new_options)?;
        check_bitasset_opts_hf_core2467(next_maint_time, &op.new_options)?;

        let asset_id = op.asset_to_update.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        if !asset.is_market_issued() {
            return Err(ChainError::assert(
                "Cannot update BitAsset-specific settings on a non-BitAsset.",
            ));
        }
        if op.issuer != asset.issuer {
            return Err(ChainError::assert(
                "Only asset issuer can update bitasset_data of the asset.",
            ));
        }
        let bitasset_id = asset
            .bitasset_data_id
            .expect("a market-issued asset has bitasset data")
            .to_object_id();
        let current_bitasset_data = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if !(next_maint_time > hardfork_core_2282_time())
            && current_bitasset_data.is_globally_settled()
        {
            return Err(ChainError::assert(
                "Cannot update a bitasset after a global settlement has executed",
            ));
        }
        if current_bitasset_data.is_prediction_market
            && op.new_options.extensions.value.black_swan_response_method.is_some()
        {
            return Err(ChainError::assert(
                "Can not set black_swan_response_method for Prediction Markets",
            ));
        }

        if !asset.can_owner_update_mcr()
            && current_bitasset_data.options.extensions.value.maintenance_collateral_ratio
                != op.new_options.extensions.value.maintenance_collateral_ratio
        {
            return Err(ChainError::assert("No permission to update MCR"));
        }
        if !asset.can_owner_update_icr()
            && current_bitasset_data.options.extensions.value.initial_collateral_ratio
                != op.new_options.extensions.value.initial_collateral_ratio
        {
            return Err(ChainError::assert("No permission to update ICR"));
        }
        if !asset.can_owner_update_mssr()
            && current_bitasset_data.options.extensions.value.maximum_short_squeeze_ratio
                != op.new_options.extensions.value.maximum_short_squeeze_ratio
        {
            return Err(ChainError::assert("No permission to update MSSR"));
        }
        let old_bsrm = current_bitasset_data.get_black_swan_response_method();
        let new_bsrm = op.new_options.get_black_swan_response_method();
        let mut update_feeds_due_to_bsrm_change = false;
        if old_bsrm != new_bsrm {
            if !asset.can_owner_update_bsrm() {
                return Err(ChainError::assert("No permission to update BSRM"));
            }
            if current_bitasset_data.is_globally_settled() {
                return Err(ChainError::assert(
                    "Unable to update BSRM when the asset has been globally settled",
                ));
            }
            use protocol::asset::asset_ops::BlackSwanResponseType;
            if old_bsrm == BlackSwanResponseType::IndividualSettlementToFund.as_u8() {
                if current_bitasset_data.is_individually_settled_to_fund() {
                    return Err(ChainError::assert(
                        "Unable to update BSRM when the individual settlement pool (for force-settlements) is not empty",
                    ));
                }
            } else if old_bsrm == BlackSwanResponseType::IndividualSettlementToOrder.as_u8() {
                if db.find_settled_debt_order(op.asset_to_update)?.is_some() {
                    return Err(ChainError::assert(
                        "Unable to update BSRM when there exists an individual settlement order",
                    ));
                }
            }
            if old_bsrm == BlackSwanResponseType::NoSettlement.as_u8()
                || new_bsrm == BlackSwanResponseType::NoSettlement.as_u8()
            {
                update_feeds_due_to_bsrm_change = true;
            }
        }

        let after_hf_core_922_931 = next_maint_time > hardfork_core_922_931_time();
        if op.new_options.short_backing_asset != current_bitasset_data.options.short_backing_asset
        {
            if current_bitasset_data.is_globally_settled() {
                return Err(ChainError::assert(
                    "Cannot change backing asset after a global settlement has executed",
                ));
            }
            let dynamic_id = asset.dynamic_asset_data_id.to_object_id();
            {
                let dynamic = db.get::<AssetDynamicDataObject>(dynamic_id)?;
                if dynamic.current_supply != 0 {
                    return Err(ChainError::assert(
                        "Cannot change backing asset if there is already a current supply.",
                    ));
                }
                if dynamic.accumulated_collateral_fees != 0 {
                    return Err(ChainError::assert(
                        "Must claim collateral-denominated fees before changing backing asset.",
                    ));
                }
            }
            let new_backing_asset =
                db.get::<AssetObject>(op.new_options.short_backing_asset.to_object_id())?.clone();
            if after_hf_core_922_931 {
                if op.new_options.short_backing_asset == asset.get_id() {
                    return Err(ChainError::assert("Cannot update an asset to be backed by itself."));
                }
                if current_bitasset_data.is_prediction_market
                    && !(asset.precision == new_backing_asset.precision)
                {
                    return Err(ChainError::assert(
                        "The precision of the asset and backing asset must be equal.",
                    ));
                }
                if asset.issuer == protocol::types::config::COMMITTEE_ACCOUNT {
                    if new_backing_asset.is_market_issued() {
                        let backing_bitasset = new_backing_asset
                            .bitasset_data(db)
                            .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?;
                        if backing_bitasset.options.short_backing_asset != AssetId::default() {
                            return Err(ChainError::assert(
                                "May not modify a blockchain-controlled market asset to be backed by an asset which is not backed by CORE.",
                            ));
                        }
                        check_children_of_bitasset(db, op, &new_backing_asset)?;
                    } else if new_backing_asset.get_id() != AssetId::default() {
                        return Err(ChainError::assert(
                            "May not modify a blockchain-controlled market asset to be backed by an asset which is not market issued asset nor CORE.",
                        ));
                    }
                } else if new_backing_asset.get_id() != AssetId::default() {
                    check_children_of_bitasset(db, op, &new_backing_asset)?;
                }
                if new_backing_asset.is_market_issued() {
                    let backing_bitasset = new_backing_asset
                        .bitasset_data(db)
                        .ok_or_else(|| ChainError::Chain("not market issued".to_string()))?;
                    let backing_backing_asset_id = backing_bitasset.options.short_backing_asset;
                    if !(backing_backing_asset_id == AssetId::default()
                        || !db
                            .get::<AssetObject>(backing_backing_asset_id.to_object_id())?
                            .is_market_issued())
                    {
                        return Err(ChainError::assert(
                            "A BitAsset cannot be backed by a BitAsset that itself is backed by a BitAsset.",
                        ));
                    }
                }
            }
        }

        let chain_parameters = &db.get_global_properties().parameters;
        if after_hf_core_922_931 {
            if !(op.new_options.feed_lifetime_sec > u32::from(chain_parameters.block_interval)) {
                return Err(ChainError::assert("Feed lifetime must exceed block interval."));
            }
            if !(op.new_options.force_settlement_delay_sec
                > u32::from(chain_parameters.block_interval))
            {
                return Err(ChainError::assert(
                    "Force settlement delay must exceed block interval.",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply: `update_bitasset_object_options`
        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        let after_hf_core_868_890 = next_maint_time > hardfork_core_868_890_time();
        let head_time = db.head_block_time();
        let after_core_hardfork_2582 = head_time >= hardfork_core_2582_time();

        let mut should_update_feeds = false;
        if op.new_options.minimum_feeds != current_bitasset_data.options.minimum_feeds {
            should_update_feeds = true;
        }
        if after_hf_core_868_890
            && op.new_options.feed_lifetime_sec != current_bitasset_data.options.feed_lifetime_sec
        {
            should_update_feeds = true;
        }
        let mut backing_asset_changed = false;
        let mut is_witness_or_committee_fed = false;
        if after_hf_core_868_890
            && op.new_options.short_backing_asset != current_bitasset_data.options.short_backing_asset
        {
            backing_asset_changed = true;
            should_update_feeds = true;
            if (asset.options.flags
                & (IssuerPermissions::WITNESS_FED_ASSET | IssuerPermissions::COMMITTEE_FED_ASSET))
                != 0
            {
                is_witness_or_committee_fed = true;
            }
        }
        if !should_update_feeds
            && current_bitasset_data.options.extensions.value.initial_collateral_ratio
                != op.new_options.extensions.value.initial_collateral_ratio
        {
            should_update_feeds = true;
        }
        if !should_update_feeds
            && current_bitasset_data.options.extensions.value.maintenance_collateral_ratio
                != op.new_options.extensions.value.maintenance_collateral_ratio
        {
            should_update_feeds = true;
        }
        if !should_update_feeds
            && current_bitasset_data.options.extensions.value.maximum_short_squeeze_ratio
                != op.new_options.extensions.value.maximum_short_squeeze_ratio
        {
            should_update_feeds = true;
        }
        let mcfr_changed = current_bitasset_data.options.extensions.value.margin_call_fee_ratio
            != op.new_options.extensions.value.margin_call_fee_ratio;

        let old_feed = current_bitasset_data.current_feed.clone();
        let old_median_feed = current_bitasset_data.median_feed.clone();
        let new_options = op.new_options.clone();
        db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.options = new_options;
            if backing_asset_changed {
                if is_witness_or_committee_fed {
                    data.feeds.clear();
                } else {
                    let publishers: Vec<AccountId> = data.feeds.keys().copied().collect();
                    for publisher in publishers {
                        if let Some((_, feed)) = data.feeds.get_mut(&publisher) {
                            feed.settlement_price = protocol::asset::asset::Price::default();
                        }
                    }
                }
            }
        })?;

        let mut feed_actually_changed = false;
        if should_update_feeds || update_feeds_due_to_bsrm_change {
            db.update_bitasset_current_feed_inner(bitasset_id, !should_update_feeds)?;
            let data = db.get::<AssetBitassetDataObject>(bitasset_id)?;
            feed_actually_changed = after_hf_core_868_890
                && !old_feed.as_price_feed().margin_call_params_equal(&data.current_feed.as_price_feed());
            if !feed_actually_changed
                && after_core_hardfork_2582
                && !old_median_feed.as_price_feed().margin_call_params_equal(&data.median_feed.as_price_feed())
            {
                feed_actually_changed = true;
            }
        }
        let to_check_call_orders = feed_actually_changed || mcfr_changed;
        if to_check_call_orders {
            let debt_asset = db.get::<AssetObject>(asset_id)?.clone();
            db.check_call_orders_full(
                debt_asset.get_id(),
                true,
                false,
                Some(bitasset_id),
                false,
                false,
            )?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_update_feed_producers_evaluator`.
pub struct AssetUpdateFeedProducersEvaluator;

impl OperationEvaluator for AssetUpdateFeedProducersEvaluator {
    fn operation_type(&self) -> u64 {
        13 // asset_update_feed_producers
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetUpdateFeedProducers(op) = op else {
            return Err(ChainError::Chain(
                "asset_update_feed_producers evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        if !((op.new_feed_producers.len() as u8)
            <= db
                .get_global_properties()
                .parameters
                .maximum_asset_feed_publishers)
        {
            return Err(ChainError::assert(
                "Cannot specify more feed producers than maximum allowed",
            ));
        }
        let asset_id = op.asset_to_update.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        if !asset.is_market_issued() {
            return Err(ChainError::assert(
                "Cannot update feed producers on a non-BitAsset.",
            ));
        }
        if (asset.options.flags & IssuerPermissions::COMMITTEE_FED_ASSET) != 0 {
            return Err(ChainError::assert(
                "Cannot set feed producers on a committee-fed asset.",
            ));
        }
        if (asset.options.flags & IssuerPermissions::WITNESS_FED_ASSET) != 0 {
            return Err(ChainError::assert(
                "Cannot set feed producers on a witness-fed asset.",
            ));
        }
        if asset.issuer != op.issuer {
            return Err(ChainError::assert(
                "Only asset issuer can update feed producers of an asset",
            ));
        }
        for id in op.new_feed_producers.iter() {
            db.get::<AccountObject>(id.to_object_id())?;
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let bitasset_id = asset
            .bitasset_data_id
            .expect("a market-issued asset has bitasset data")
            .to_object_id();
        let producers: Vec<AccountId> = op.new_feed_producers.iter().copied().collect();
        db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            // Remove old publishers, then add the new ones.
            let old: Vec<AccountId> = data.feeds.keys().copied().collect();
            for account in old {
                if !producers.contains(&account) {
                    data.feeds.remove(&account);
                }
            }
            for account in producers {
                if !data.feeds.contains_key(&account) {
                    data.feeds.insert(
                        account,
                        (
                            TimePointSec::default(),
                            crate::asset::PriceFeedWithIcr::new(),
                        ),
                    );
                }
            }
        })?;
        db.update_bitasset_current_feed(bitasset_id)?;
        db.check_call_orders_full(
            asset.get_id(),
            true,
            false,
            Some(bitasset_id),
            false,
            false,
        )?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_global_settle_evaluator`.
pub struct AssetGlobalSettleEvaluator;

impl OperationEvaluator for AssetGlobalSettleEvaluator {
    fn operation_type(&self) -> u64 {
        18 // asset_global_settle
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetGlobalSettle(op) = op else {
            return Err(ChainError::Chain(
                "asset_global_settle evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset_id = op.asset_to_settle.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        if !asset.is_market_issued() {
            return Err(ChainError::assert(
                "Can only globally settle market-issued assets",
            ));
        }
        if !asset.can_global_settle() {
            return Err(ChainError::assert(
                "The global_settle permission of this asset is disabled",
            ));
        }
        if asset.issuer != op.issuer {
            return Err(ChainError::assert("Only asset issuer can globally settle an asset"));
        }
        {
            let dynamic = db.get::<AssetDynamicDataObject>(asset.dynamic_asset_data_id.to_object_id())?;
            if !(dynamic.current_supply > 0) {
                return Err(ChainError::assert(
                    "Can not globally settle an asset with zero supply",
                ));
            }
        }
        let bitasset_id = asset
            .bitasset_data_id
            .expect("a market-issued asset has bitasset data")
            .to_object_id();
        let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if bitasset.is_globally_settled() {
            return Err(ChainError::assert(
                "This asset has been globally settled, cannot globally settle again",
            ));
        }

        if let Some(short) = db.find_least_collateralized_short(&bitasset, true)? {
            let debt = short.get_debt();
            let collateral = short.get_collateral();
            let owed = debt
                .multiply_and_round_up(&op.settle_price)
                .map_err(ChainError::Exception)?;
            if !owed
                .checked_le(&collateral)
                .map_err(ChainError::Exception)?
            {
                return Err(ChainError::assert(
                    "Cannot globally settle at supplied price: least collateralized short lacks sufficient collateral to settle.",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.globally_settle_asset(asset.get_id(), op.settle_price, false)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_settle_evaluator`.
pub struct AssetSettleEvaluator;

impl OperationEvaluator for AssetSettleEvaluator {
    fn operation_type(&self) -> u64 {
        17 // asset_settle
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetSettle(op) = op else {
            return Err(ChainError::Chain(
                "asset_settle evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset_id = op.amount.asset_id.to_object_id();
        let asset = db.get::<AssetObject>(asset_id)?.clone();
        if !asset.is_market_issued() {
            return Err(ChainError::assert(
                "Can only force settle a predition market or a market issued asset",
            ));
        }
        let bitasset_id = asset
            .bitasset_data_id
            .expect("a market-issued asset has bitasset data")
            .to_object_id();
        let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if !(asset.can_force_settle()
            || bitasset.is_globally_settled()
            || bitasset.is_individually_settled_to_fund())
        {
            return Err(ChainError::assert(
                "Either the asset need to have the force_settle flag enabled, or it need to be globally settled, or the individual settlement pool (for force-settlements) is not empty",
            ));
        }
        if bitasset.is_prediction_market {
            if !bitasset.is_globally_settled() {
                return Err(ChainError::assert(
                    "Global settlement must occur before force settling a prediction market",
                ));
            }
        } else if bitasset.current_feed.settlement_price.is_null() {
            if db.head_block_time() <= hardfork_core_216_time() {
                return Err(ChainError::Chain(
                    "Before the core-216 hard fork, unable to force settle when there is no sufficient price feeds, no matter if the asset has been globally settled".to_string(),
                ));
            }
            if !bitasset.is_globally_settled() && !bitasset.is_individually_settled_to_fund() {
                return Err(ChainError::Chain(
                    "Cannot force settle with no price feed if the asset is not globally settled and the individual settlement pool (for force-settlements) is not empty".to_string(),
                ));
            }
        }
        {
            let balance = db.get_balance(op.account, op.amount.asset_id)?;
            if !balance
                .checked_ge(&op.amount)
                .map_err(ChainError::Exception)?
            {
                return Err(ChainError::assert("Insufficient balance"));
            }
        }
        if db.head_block_time() >= hardfork_core_973_time() {
            let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
            if !is_authorized_asset(db, payer, &asset) {
                return Err(ChainError::assert(
                    "The account is not allowed to settle the asset",
                ));
            }
            let backing = db.get::<AssetObject>(
                bitasset.options.short_backing_asset.to_object_id(),
            )?;
            if !is_authorized_asset(db, payer, backing) {
                return Err(ChainError::assert(
                    "The account is not allowed to receive the backing asset",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        let result = pay_settle(db, op, fee_state.fee_paying_account, &asset, &bitasset)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(result)
    }
}

/// `pay_collateral_fees(d, pays, settled_amount, asset_to_settle, bitasset)`.
fn pay_collateral_fees(
    db: &mut Database,
    pays: &Asset,
    settled_amount: &Asset,
    asset_to_settle_id: AssetId,
    bitasset_id: ObjectIdType,
) -> Result<Option<Asset>, ChainError> {
    let head_time = db.head_block_time();
    let after_core_hardfork_2591 = head_time >= hardfork_core_2591_time();
    let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
    if after_core_hardfork_2591
        && !bitasset.is_prediction_market
        && !bitasset.current_feed.settlement_price.is_null()
    {
        let fill_price = bitasset.get_margin_call_order_price().map_err(ChainError::Exception)?;
        let settled_amount_by_mcop = pays.multiply_and_round_up(&fill_price);
        if let Ok(settled_amount_by_mcop) = settled_amount_by_mcop {
            if settled_amount_by_mcop
                .checked_lt(settled_amount)
                .map_err(ChainError::Exception)?
            {
                let collateral_fees = settled_amount
                    .checked_sub(&settled_amount_by_mcop)
                    .map_err(ChainError::Exception)?;
                db.accumulate_fee(asset_to_settle_id, &collateral_fees)?;
                return Ok(Some(collateral_fees));
            }
        }
    }
    Ok(None)
}

/// The settlement half of `asset_settle_evaluator::do_apply`.
fn pay_settle(
    db: &mut Database,
    op: &AssetSettleOperation,
    fee_paying_account: AccountId,
    asset_to_settle: &AssetObject,
    bitasset: &AssetBitassetDataObject,
) -> Result<OperationResult, ChainError> {
    let asset_to_settle_id = asset_to_settle.get_id();
    let bitasset_id = bitasset.base.id;
    let dynamic_id = asset_to_settle.dynamic_asset_data_id.to_object_id();
    let head_time = db.head_block_time();
    let maint_time = db.get_dynamic_global_properties().next_maintenance_time;

    if bitasset.is_globally_settled() {
        // Process global settlement fund.
        let mia_dyn = db.get::<AssetDynamicDataObject>(dynamic_id)?.clone();
        let settled_amount = if op.amount.amount.get() == mia_dyn.current_supply {
            Asset::new(bitasset.settlement_fund, bitasset.options.short_backing_asset)
        } else {
            crate::db_market::multiply_assets(&op.amount, &bitasset.settlement_price)?
        };
        if op.amount.amount.get() != mia_dyn.current_supply
            && !settled_amount
                .checked_le(&Asset::new(
                    bitasset.settlement_fund,
                    bitasset.options.short_backing_asset,
                ))
                .map_err(ChainError::Exception)?
        {
            return Err(ChainError::assert(
                "Internal error: amount in the global settlement fund is not sufficient to pay the settlement",
            ));
        }
        if settled_amount.amount.get() == 0
            && !bitasset.is_prediction_market
            && maint_time > hardfork_core_184_time()
        {
            return Err(ChainError::Chain(
                "Settle amount is too small to receive anything due to rounding".to_string(),
            ));
        }

        let mut pays = op.amount;
        if op.amount.amount.get() != mia_dyn.current_supply
            && settled_amount.amount.get() != 0
            && maint_time > hardfork_core_342_time()
        {
            pays = settled_amount
                .multiply_and_round_up(&bitasset.settlement_price)
                .map_err(ChainError::Exception)?;
        }

        db.adjust_balance(
            op.account,
            pays.checked_neg().map_err(ChainError::Exception)?,
        )?;

        let mut issuer_fees = Asset::new(0, bitasset.options.short_backing_asset);
        let mut settled_amount = settled_amount;
        let collateral_fees = if settled_amount.amount.get() > 0 {
            db.modify::<AssetBitassetDataObject, _>(bitasset_id, |object| {
                object.settlement_fund -= settled_amount.amount.get();
            })?;
            let collateral_fees = pay_collateral_fees(
                db,
                &pays,
                &settled_amount,
                asset_to_settle_id,
                bitasset_id,
            )?;
            if let Some(fees) = &collateral_fees {
                settled_amount = settled_amount
                    .checked_sub(fees)
                    .map_err(ChainError::Exception)?;
            }
            if head_time >= hardfork_core_1780_time() {
                let settled_asset = db.get::<AssetObject>(settled_amount.asset_id.to_object_id())?.clone();
                let payer = db.get::<AccountObject>(fee_paying_account.to_object_id())?.clone();
                issuer_fees = db.pay_market_fees(
                    Some(&payer),
                    &settled_asset,
                    settled_amount,
                    false,
                    None,
                )?;
                settled_amount = settled_amount
                    .checked_sub(&issuer_fees)
                    .map_err(ChainError::Exception)?;
            }
            if settled_amount.amount.get() > 0 {
                db.adjust_balance(op.account, settled_amount)?;
            }
            collateral_fees
        } else {
            None
        };

        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |object| {
            object.current_supply -= pays.amount.get();
        })?;

        let mut result = protocol::core::base::ExtendableOperationResult::default();
        result.value.paid = Some(vec![pays]);
        result.value.received = Some(vec![settled_amount]);
        result.value.fees = Some(match collateral_fees {
            Some(fees) => vec![fees, issuer_fees],
            None => vec![issuer_fees],
        });
        return Ok(OperationResult::Extendable(result));
    }

    // Process individual settlement pool.
    let mut result = protocol::core::base::ExtendableOperationResult::default();
    let mut to_settle = op.amount;
    if bitasset.is_individually_settled_to_fund() {
        let mut pays = Asset::new(bitasset.individual_settlement_debt, bitasset.asset_id);
        let mut settled_amount = Asset::new(
            bitasset.individual_settlement_fund,
            bitasset.options.short_backing_asset,
        );
        if op.amount.amount.get() < bitasset.individual_settlement_debt {
            let settlement_price = bitasset
                .get_individual_settlement_price()
                .map_err(ChainError::Exception)?;
            settled_amount = crate::db_market::multiply_assets(&op.amount, &settlement_price)?;
            if !(settled_amount.amount.get() > 0) {
                return Err(ChainError::assert(
                    "Settle amount is too small to receive anything due to rounding",
                ));
            }
            pays = settled_amount
                .multiply_and_round_up(&settlement_price)
                .map_err(ChainError::Exception)?;
        }
        db.adjust_balance(
            op.account,
            pays.checked_neg().map_err(ChainError::Exception)?,
        )?;
        let bitasset_clone = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        let pays_amount = pays.amount.get();
        let settled_amount_value = settled_amount.amount.get();
        db.modify::<AssetBitassetDataObject, _>(bitasset_id, |object| {
            object.individual_settlement_debt -= pays_amount;
            object.individual_settlement_fund -= settled_amount_value;
        })?;
        let _ = bitasset_clone;
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |object| {
            object.current_supply -= pays.amount.get();
        })?;
        let collateral_fees = pay_collateral_fees(
            db,
            &pays,
            &settled_amount,
            asset_to_settle_id,
            bitasset_id,
        )?;
        if let Some(fees) = &collateral_fees {
            settled_amount = settled_amount
                .checked_sub(fees)
                .map_err(ChainError::Exception)?;
        }
        let settled_asset = db.get::<AssetObject>(settled_amount.asset_id.to_object_id())?.clone();
        let payer = db.get::<AccountObject>(fee_paying_account.to_object_id())?.clone();
        let issuer_fees = db.pay_market_fees(
            Some(&payer),
            &settled_asset,
            settled_amount,
            false,
            None,
        )?;
        settled_amount = settled_amount
            .checked_sub(&issuer_fees)
            .map_err(ChainError::Exception)?;
        if settled_amount.amount.get() > 0 {
            db.adjust_balance(op.account, settled_amount)?;
        }

        // Update current_feed since the fund price changed.
        let old_feed_price = db
            .get::<AssetBitassetDataObject>(bitasset_id)?
            .current_feed
            .settlement_price;
        db.update_bitasset_current_feed(bitasset_id)?;
        let new_feed_price = db
            .get::<AssetBitassetDataObject>(bitasset_id)?
            .current_feed
            .settlement_price;
        if db
            .get::<AssetBitassetDataObject>(bitasset_id)?
            .individual_settlement_debt
            == 0
            && old_feed_price != new_feed_price
        {
            db.check_call_orders_full(
                asset_to_settle_id,
                true,
                false,
                Some(bitasset_id),
                false,
                false,
            )?;
        }

        let paid_amount = pays;
        result.value.paid = Some(vec![pays]);
        result.value.received = Some(vec![settled_amount]);
        result.value.fees = Some(match collateral_fees {
            Some(fees) => vec![fees, issuer_fees],
            None => vec![issuer_fees],
        });

        // If the amount to settle is too small, or force settlement is
        // disabled, we return.
        let bitasset_now = db.get::<AssetBitassetDataObject>(bitasset_id)?;
        if bitasset_now.is_individually_settled_to_fund() || !asset_to_settle.can_force_settle() {
            return Ok(OperationResult::Extendable(result));
        }
        to_settle = to_settle
            .checked_sub(&paid_amount)
            .map_err(ChainError::Exception)?;
    }

    // Process the rest.
    let after_core_hardfork_2582 = head_time >= hardfork_core_2582_time();
    if after_core_hardfork_2582 && to_settle.amount.get() == 0 {
        return Ok(OperationResult::Extendable(result));
    }
    let after_core_hardfork_2587 = head_time >= hardfork_core_2587_time();
    if after_core_hardfork_2587 && bitasset.current_feed.settlement_price.is_null() {
        return Ok(OperationResult::Extendable(result));
    }

    db.adjust_balance(
        op.account,
        to_settle.checked_neg().map_err(ChainError::Exception)?,
    )?;
    let delay = bitasset.options.force_settlement_delay_sec;
    let settle = db.create::<crate::market::ForceSettlementObject, _>(|settlement| {
        settlement.owner = op.account;
        settlement.balance = to_settle;
        settlement.settlement_date = add_seconds(head_time, delay);
    })?;
    result.value.new_objects = {
        let mut set = protocol::core::base::ObjectIdSet::new();
        set.insert(settle);
        Some(set)
    };
    if maint_time > hardfork_core_2481_time() {
        db.apply_force_settlement(settle, bitasset_id, asset_to_settle_id.to_object_id())?;
    }
    Ok(OperationResult::Extendable(result))
}

/// The `OperationEvaluator` of `asset_publish_feed_evaluator`.
pub struct AssetPublishFeedEvaluator;

impl OperationEvaluator for AssetPublishFeedEvaluator {
    fn operation_type(&self) -> u64 {
        19 // asset_publish_feed
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetPublishFeed(op) = op else {
            return Err(ChainError::Chain(
                "asset_publish_feed evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        check_asset_publish_feed_extensions_hf_bsip77(now, &op.extensions.value)?;
        let base_id = op.asset_id.to_object_id();
        let base = db.get::<AssetObject>(base_id)?.clone();
        if !base.is_market_issued() {
            return Err(ChainError::assert(
                "Can only publish price feeds for market-issued assets",
            ));
        }
        let bitasset_id = base
            .bitasset_data_id
            .expect("a market-issued asset has bitasset data")
            .to_object_id();
        let bitasset = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        if (bitasset.is_prediction_market || now <= hardfork_core_216_time())
            && bitasset.is_globally_settled()
        {
            return Err(ChainError::assert(
                "No further feeds may be published after a settlement event",
            ));
        }
        if op.feed.settlement_price.quote.asset_id != bitasset.options.short_backing_asset {
            return Err(ChainError::assert(
                "Quote asset type in settlement price should be same as backing asset of this asset",
            ));
        }
        if now > hardfork_480_time() {
            if !op.feed.core_exchange_rate.is_null()
                && op.feed.core_exchange_rate.quote.asset_id != AssetId::default()
            {
                return Err(ChainError::assert(
                    "Quote asset in core exchange rate should be CORE asset",
                ));
            }
        } else if !op.feed.settlement_price.is_null()
            && !op.feed.core_exchange_rate.is_null()
            && op.feed.settlement_price.quote.asset_id
                != op.feed.core_exchange_rate.quote.asset_id
        {
            return Err(ChainError::assert("Bad feed"));
        }

        if (base.options.flags & IssuerPermissions::WITNESS_FED_ASSET) != 0 {
            let witness = db.get::<AccountObject>(
                protocol::types::config::WITNESS_ACCOUNT.to_object_id(),
            )?;
            if !witness.active.account_auths.contains_key(&op.publisher) {
                return Err(ChainError::assert(
                    "Only active witnesses are allowed to publish price feeds for this asset",
                ));
            }
        } else if (base.options.flags & IssuerPermissions::COMMITTEE_FED_ASSET) != 0 {
            let committee = db.get::<AccountObject>(
                protocol::types::config::COMMITTEE_ACCOUNT.to_object_id(),
            )?;
            if !committee.active.account_auths.contains_key(&op.publisher) {
                return Err(ChainError::assert(
                    "Only active committee members are allowed to publish price feeds for this asset",
                ));
            }
        } else if !bitasset.feeds.contains_key(&op.publisher) {
            return Err(ChainError::assert(
                "The account is not in the set of allowed price feed producers of this asset",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let head_time = db.head_block_time();
        let next_maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        let publisher = op.publisher;
        let old_feed = bitasset.current_feed.clone();
        let old_median_feed = bitasset.median_feed.clone();
        let feed = crate::asset::PriceFeedWithIcr::from_price_feed(
            &op.feed,
            op.extensions.value.initial_collateral_ratio,
        );
        db.modify::<AssetBitassetDataObject, _>(bitasset_id, |data| {
            data.feeds.set(publisher, (head_time, feed));
        })?;
        db.update_bitasset_current_feed(bitasset_id)?;

        let bad = db.get::<AssetBitassetDataObject>(bitasset_id)?.clone();
        let after_core_hardfork_2582 = head_time >= hardfork_core_2582_time();
        if !after_core_hardfork_2582
            && old_feed
                .as_price_feed()
                .margin_call_params_equal(&bad.current_feed.as_price_feed())
        {
            debit_fee(db, op.fee_payer(), &fee_state)?;
            return Ok(OperationResult::Void(VoidResult));
        }
        if after_core_hardfork_2582
            && old_median_feed
                .as_price_feed()
                .margin_call_params_equal(&bad.median_feed.as_price_feed())
        {
            debit_fee(db, op.fee_payer(), &fee_state)?;
            return Ok(OperationResult::Void(VoidResult));
        }

        // Feed changed, check whether need to revive the asset and proceed if needed.
        if bad.is_globally_settled() && !bad.current_feed.settlement_price.is_null() {
            let mut should_revive = false;
            let mia_dyn_id = base.dynamic_asset_data_id.to_object_id();
            let mia_dyn = db.get::<AssetDynamicDataObject>(mia_dyn_id)?.clone();
            if mia_dyn.current_supply == 0 {
                should_revive = true;
            } else if next_maint_time <= hardfork_core_1270_time() {
                let fund_call_price = protocol::asset::asset::Price::call_price(
                    &Asset::new(mia_dyn.current_supply, op.asset_id),
                    &Asset::new(bad.settlement_fund, bad.options.short_backing_asset),
                    bad.current_feed.maintenance_collateral_ratio,
                )
                .invert();
                should_revive = fund_call_price < bad.current_feed.settlement_price;
            } else {
                let fund_collateralization = protocol::asset::asset::Price::new(
                    Asset::new(bad.settlement_fund, bad.options.short_backing_asset),
                    Asset::new(mia_dyn.current_supply, op.asset_id),
                );
                should_revive = if next_maint_time > hardfork_core_2290_time() {
                    bad.current_initial_collateralization.lt(&fund_collateralization)
                } else {
                    bad.current_maintenance_collateralization.lt(&fund_collateralization)
                };
            }
            if should_revive {
                db.revive_bitasset(base.get_id(), bitasset_id)?;
            }
        }

        // Process margin calls, allow black swan, not for a new limit order.
        db.check_call_orders_full(
            base.get_id(),
            true,
            false,
            Some(bitasset_id),
            false,
            false,
        )?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_claim_fees_evaluator`.
pub struct AssetClaimFeesEvaluator;

impl OperationEvaluator for AssetClaimFeesEvaluator {
    fn operation_type(&self) -> u64 {
        43 // asset_claim_fees
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetClaimFees(op) = op else {
            return Err(ChainError::Chain(
                "asset_claim_fees evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        check_asset_claim_fees_hardfork_87_74_collatfee(db.head_block_time(), op)?;
        let container_asset_id = op
            .extensions
            .value
            .claim_from_asset_id
            .unwrap_or(op.amount_to_claim.asset_id);
        {
            let container = db.get::<AssetObject>(container_asset_id.to_object_id())?;
            if container.issuer != op.issuer {
                return Err(ChainError::assert(
                    "Asset fees may only be claimed by the issuer",
                ));
            }
            if !container.can_accumulate_fee(db, &op.amount_to_claim) {
                return Err(ChainError::assert(
                    "Asset is not backed by the claimed asset and does not hold it as fees.",
                ));
            }
        }
        let container_id = container_asset_id.to_object_id();
        let container_dynamic_id = db
            .get::<AssetObject>(container_id)?
            .dynamic_asset_data_id
            .to_object_id();
        {
            let dynamic = db.get::<AssetDynamicDataObject>(container_dynamic_id)?;
            if container_asset_id == op.amount_to_claim.asset_id {
                if !(op.amount_to_claim.amount.get() <= dynamic.accumulated_fees) {
                    return Err(ChainError::assert(
                        "Attempt to claim more fees than have accumulated",
                    ));
                }
            } else if !(op.amount_to_claim.amount.get() <= dynamic.accumulated_collateral_fees)
            {
                return Err(ChainError::assert(
                    "Attempt to claim more backing-asset fees than have accumulated",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let claimed = op.amount_to_claim.amount.get();
        if container_asset_id == op.amount_to_claim.asset_id {
            db.modify::<AssetDynamicDataObject, _>(container_dynamic_id, |dynamic| {
                dynamic.accumulated_fees -= claimed;
            })?;
        } else {
            db.modify::<AssetDynamicDataObject, _>(container_dynamic_id, |dynamic| {
                dynamic.accumulated_collateral_fees -= claimed;
            })?;
        }
        db.adjust_balance(op.issuer, op.amount_to_claim)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `asset_claim_pool_evaluator`.
pub struct AssetClaimPoolEvaluator;

impl OperationEvaluator for AssetClaimPoolEvaluator {
    fn operation_type(&self) -> u64 {
        47 // asset_claim_pool
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AssetClaimPool(op) = op else {
            return Err(ChainError::Chain(
                "asset_claim_pool evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        if db.get::<AssetObject>(op.asset_id.to_object_id())?.issuer != op.issuer {
            return Err(ChainError::assert(
                "Asset fee pool may only be claimed by the issuer",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let dynamic_id = db
            .get::<AssetObject>(op.asset_id.to_object_id())?
            .dynamic_asset_data_id
            .to_object_id();
        {
            let dynamic = db.get::<AssetDynamicDataObject>(dynamic_id)?;
            if !(op.amount_to_claim.amount.get() <= dynamic.fee_pool) {
                return Err(ChainError::assert(
                    "Attempt to claim more fees than is available",
                ));
            }
        }
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.fee_pool -= op.amount_to_claim.amount.get();
        })?;
        db.adjust_balance(op.issuer, op.amount_to_claim)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::account::AccountStatisticsObject;
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::asset::asset_ops::AssetOptions;

    struct Fixture {
        db: Database,
        alice: AccountId,
    }

    fn fixture() -> Fixture {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_700_143_200);
            dynamic.next_maintenance_time = TimePointSec::new(1_700_143_200);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<AccountObject, _>(|object| object.name = "alice".to_string())
            .unwrap();
        let alice = AccountId::from_object_id(account).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = alice;
            statistics.name = "alice".to_string();
        })
        .unwrap();
        let stats_id = chain_types::impl_ids::AccountStatisticsId::new(alice.instance).unwrap();
        db.modify::<AccountObject, _>(account, |object| {
            object.statistics = stats_id;
        })
        .unwrap();
        Fixture { db, alice }
    }

    fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    fn create_op(alice: AccountId, symbol: &str) -> AssetCreateOperation {
        AssetCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            issuer: alice,
            symbol: symbol.to_string(),
            precision: 2,
            common_options: AssetOptions::default(),
            bitasset_opts: None,
            is_prediction_market: false,
            extensions: Default::default(),
        }
    }

    #[test]
    fn create_issue_and_reserve() {
        let Fixture { mut db, alice } = fixture();
        let mut state = eval_state();
        let result = AssetCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::AssetCreate(create_op(alice, "TEST")),
                true,
            )
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let asset_id = AssetId::from_object_id(id).unwrap();
        assert_eq!(asset_id.instance, 1, "the core asset is 1.3.0");

        let issue = AssetIssueOperation {
            fee: Asset::new(0, AssetId::default()),
            issuer: alice,
            asset_to_issue: Asset::new(100, asset_id),
            issue_to_account: alice,
            memo: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        AssetIssueEvaluator
            .evaluate(&mut db, &mut state, &Operation::AssetIssue(issue), true)
            .unwrap();
        let asset = db.get::<AssetObject>(id).unwrap().clone();
        assert_eq!(
            db.get::<AssetDynamicDataObject>(asset.dynamic_asset_data_id.to_object_id())
                .unwrap()
                .current_supply,
            100
        );

        let reserve = AssetReserveOperation {
            fee: Asset::new(0, AssetId::default()),
            payer: alice,
            amount_to_reserve: Asset::new(40, asset_id),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        AssetReserveEvaluator
            .evaluate(&mut db, &mut state, &Operation::AssetReserve(reserve), true)
            .unwrap();
        assert_eq!(
            db.get::<AssetDynamicDataObject>(asset.dynamic_asset_data_id.to_object_id())
                .unwrap()
                .current_supply,
            60
        );
        assert_eq!(
            db.get_balance(alice, asset_id).unwrap(),
            Asset::new(60, asset_id)
        );
    }

    #[test]
    fn create_rejects_a_duplicate_symbol() {
        let Fixture { mut db, alice } = fixture();
        let mut state = eval_state();
        AssetCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::AssetCreate(create_op(alice, "CORE")),
                true,
            )
            .err()
            .expect("the core asset already has the symbol");
    }

    #[test]
    fn issue_requires_the_issuer() {
        let Fixture { mut db, alice } = fixture();
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = AssetCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::AssetCreate(create_op(alice, "TEST")),
                true,
            )
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let issue = AssetIssueOperation {
            fee: Asset::new(0, AssetId::default()),
            issuer: AccountId::new(9).unwrap(),
            asset_to_issue: Asset::new(100, AssetId::from_object_id(id).unwrap()),
            issue_to_account: alice,
            memo: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(AssetIssueEvaluator
            .evaluate(&mut db, &mut state, &Operation::AssetIssue(issue), true)
            .is_err());
    }

    #[test]
    fn claim_fees_moves_the_accumulated_amount() {
        let Fixture { mut db, alice } = fixture();
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = AssetCreateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::AssetCreate(create_op(alice, "TEST")),
                true,
            )
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let asset_id = AssetId::from_object_id(id).unwrap();
        let dynamic_id = db
            .get::<AssetObject>(id)
            .unwrap()
            .dynamic_asset_data_id
            .to_object_id();
        db.modify::<AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.accumulated_fees = 30;
        })
        .unwrap();

        let claim = AssetClaimFeesOperation {
            fee: Asset::new(0, AssetId::default()),
            issuer: alice,
            amount_to_claim: Asset::new(20, asset_id),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        AssetClaimFeesEvaluator
            .evaluate(&mut db, &mut state, &Operation::AssetClaimFees(claim), true)
            .unwrap();
        assert_eq!(
            db.get::<AssetDynamicDataObject>(dynamic_id)
                .unwrap()
                .accumulated_fees,
            10
        );
        assert_eq!(
            db.get_balance(alice, asset_id).unwrap(),
            Asset::new(20, asset_id)
        );
    }
}
