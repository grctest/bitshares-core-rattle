//! Proposal evaluators, port of `libraries/chain/proposal_evaluator.cpp`.
//!
//! The C++ evaluators keep pointers to the proposal between evaluation and
//! application; this port keeps its object id and looks it up again.

use protocol::asset::asset::Asset;
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::{operation_get_required_authorities, Operation, OpWrapper};
use protocol::core::proposal::{
    ProposalCreateOperation, ProposalDeleteOperation, ProposalUpdateOperation,
};
use protocol::core::transaction::Transaction;
use protocol::auth::authority::Authority;
use protocol::types::config::{COMMITTEE_ACCOUNT, MAX_SHARE_SUPPLY, NULL_ACCOUNT, RELAXED_COMMITTEE_ACCOUNT};
use protocol::types::ids::AccountId;
use protocol::types::config::HUNDRED_PERCENT;

use crate::account::AccountObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::*;
use crate::helpers::TimePointSec;
use crate::prelude::*;
use crate::proposal::ProposalObject;
use crate::vesting::seconds_between;

crate::chain_op_fee_safe!(ProposalCreateOperation, 22, protocol::core::proposal::ProposalCreateFeeParams);
crate::chain_op_fee_safe!(ProposalUpdateOperation, 23, protocol::core::proposal::ProposalUpdateFeeParams);
crate::chain_op_fee_default!(ProposalDeleteOperation, 24, protocol::core::proposal::ProposalDeleteFeeParams);

use crate::asset_evaluator::{
    check_asset_claim_fees_hardfork_87_74_collatfee, check_asset_options_hf_1774,
    check_asset_options_hf_bsip81, check_asset_options_hf_bsip_48_75,
    check_asset_options_hf_core2281, check_asset_options_hf_core2467,
    check_asset_publish_feed_extensions_hf_bsip77, check_asset_update_extensions_hf_bsip_48_75,
    check_bitasset_opts_hf_core2467, check_bitasset_options_hf_bsip74,
    check_bitasset_options_hf_bsip77, check_bitasset_options_hf_bsip87,
    check_bitasset_options_hf_bsip_48_75,
};

/// `proposal_operation_hardfork_visitor`: validate one operation nested in a
/// proposal (recursively for nested proposals).
fn check_proposal_operation(
    db: &Database,
    block_time: TimePointSec,
    next_maintenance_time: TimePointSec,
    op: &Operation,
) -> Result<(), ChainError> {
    match op {
        Operation::LimitOrderUpdate(_) => {
            if !(block_time >= hardfork_core_1604_time()) {
                return Err(ChainError::assert("Operation is not enabled yet"));
            }
        }
        Operation::LimitOrderCreate(op) => {
            if block_time < hardfork_core_2535_time()
                && op.extensions.value.on_fill.is_some()
            {
                return Err(ChainError::assert(
                    "The on_fill extension is not allowed until the core-2535 hardfork",
                ));
            }
        }
        Operation::AssetCreate(op) => {
            check_asset_options_hf_1774(block_time, &op.common_options)?;
            check_asset_options_hf_bsip_48_75(block_time, &op.common_options)?;
            check_asset_options_hf_bsip81(block_time, &op.common_options)?;
            check_asset_options_hf_core2281(next_maintenance_time, &op.common_options)?;
            check_asset_options_hf_core2467(next_maintenance_time, &op.common_options)?;
            if let Some(bitasset_opts) = &op.bitasset_opts {
                check_bitasset_options_hf_bsip_48_75(block_time, bitasset_opts)?;
                check_bitasset_options_hf_bsip74(block_time, bitasset_opts)?;
                check_bitasset_options_hf_bsip77(block_time, bitasset_opts)?;
                check_bitasset_options_hf_bsip87(block_time, bitasset_opts)?;
                check_bitasset_opts_hf_core2467(next_maintenance_time, bitasset_opts)?;
            }
            if next_maintenance_time > hardfork_core_2281_time() {
                op.common_options
                    .validate_flags(op.bitasset_opts.is_some(), true)
                    .map_err(ChainError::Exception)?;
            } else if block_time >= hardfork_bsip_48_75_time() {
                op.common_options
                    .validate_flags(op.bitasset_opts.is_some(), false)
                    .map_err(ChainError::Exception)?;
            }
        }
        Operation::AssetUpdate(op) => {
            check_asset_options_hf_1774(block_time, &op.new_options)?;
            check_asset_options_hf_bsip_48_75(block_time, &op.new_options)?;
            check_asset_options_hf_bsip81(block_time, &op.new_options)?;
            check_asset_options_hf_core2281(next_maintenance_time, &op.new_options)?;
            check_asset_options_hf_core2467(next_maintenance_time, &op.new_options)?;
            check_asset_update_extensions_hf_bsip_48_75(block_time, &op.extensions.value)?;
            if next_maintenance_time > hardfork_core_2281_time() {
                op.new_options
                    .validate_flags(true, true)
                    .map_err(ChainError::Exception)?;
            } else if block_time >= hardfork_bsip_48_75_time() {
                op.new_options
                    .validate_flags(true, false)
                    .map_err(ChainError::Exception)?;
            }
        }
        Operation::AssetUpdateBitasset(op) => {
            check_bitasset_options_hf_bsip_48_75(block_time, &op.new_options)?;
            check_bitasset_options_hf_bsip74(block_time, &op.new_options)?;
            check_bitasset_options_hf_bsip77(block_time, &op.new_options)?;
            check_bitasset_options_hf_bsip87(block_time, &op.new_options)?;
            check_bitasset_opts_hf_core2467(next_maintenance_time, &op.new_options)?;
        }
        Operation::AssetClaimFees(op) => {
            check_asset_claim_fees_hardfork_87_74_collatfee(block_time, op)?;
        }
        Operation::AssetPublishFeed(op) => {
            check_asset_publish_feed_extensions_hf_bsip77(block_time, &op.extensions.value)?;
        }
        Operation::CommitteeMemberUpdateGlobalParameters(op) => {
            let parameters = &op.new_parameters;
            let fees = parameters.current_fees.as_ref();
            if block_time < hardfork_core_1468_time() {
                if parameters.extensions.value.updatable_htlc_options.is_some() {
                    return Err(ChainError::assert(
                        "Unable to set HTLC options before hardfork 1468",
                    ));
                }
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::htlc::HtlcCreateFeeParams>()
                        || fees.exists::<protocol::ops::htlc::HtlcRedeemFeeParams>()
                        || fees.exists::<protocol::ops::htlc::HtlcExtendFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for HTLC operations prior to hardfork 1468",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_core_1604_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::asset::market::LimitOrderUpdateFeeParams>() {
                        return Err(ChainError::assert(
                            "Cannot set fees for limit_order_update_operation before its hardfork time",
                        ));
                    }
                }
            }
            if block_time < hardfork_bsip_40_time() {
                if parameters.extensions.value.custom_authority_options.is_some() {
                    return Err(ChainError::assert(
                        "Unable to set Custom Authority Options before hardfork BSIP 40",
                    ));
                }
                if let Some(fees) = fees {
                    if fees.exists::<protocol::auth::custom_authority::CustomAuthorityFeeParams>()
                        || fees.exists::<protocol::auth::custom_authority::CustomAuthorityUpdateFeeParams>()
                        || fees.exists::<protocol::auth::custom_authority::CustomAuthorityDeleteFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for custom authority operations prior to hardfork BSIP 40",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_bsip_85_time())
                && parameters.extensions.value.maker_fee_discount_percent.is_some()
            {
                return Err(ChainError::assert(
                    "Unable to set maker_fee_discount_percent before hardfork BSIP 85",
                ));
            }
            if !(block_time >= hardfork_bsip_86_time())
                && parameters.extensions.value.market_fee_network_percent.is_some()
            {
                return Err(ChainError::assert(
                    "Unable to set market_fee_network_percent before hardfork BSIP 86",
                ));
            }
            if !(block_time >= hardfork_core_2103_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::misc::TicketCreateFeeParams>()
                        || fees.exists::<protocol::ops::misc::TicketUpdateFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for ticket operations prior to hardfork 2103",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_liquidity_pool_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolCreateFeeParams>()
                        || fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolDeleteFeeParams>()
                        || fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolDepositFeeParams>()
                        || fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolWithdrawFeeParams>()
                        || fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolExchangeFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for liquidity pool operations prior to the LP hardfork",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_core_2351_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::samet_fund::SametFundCreateFeeParams>()
                        || fees.exists::<protocol::ops::samet_fund::SametFundDeleteFeeParams>()
                        || fees.exists::<protocol::ops::samet_fund::SametFundUpdateFeeParams>()
                        || fees.exists::<protocol::ops::samet_fund::SametFundBorrowFeeParams>()
                        || fees.exists::<protocol::ops::samet_fund::SametFundRepayFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for samet fund operations prior to the core-2351 hardfork",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_core_2362_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::credit::CreditOfferCreateFeeParams>()
                        || fees.exists::<protocol::ops::credit::CreditOfferDeleteFeeParams>()
                        || fees.exists::<protocol::ops::credit::CreditOfferUpdateFeeParams>()
                        || fees.exists::<protocol::ops::credit::CreditOfferAcceptFeeParams>()
                        || fees.exists::<protocol::ops::credit::CreditDealRepayFeeParams>()
                        || fees.exists::<protocol::ops::credit::CreditDealExpiredFeeParams>()
                    {
                        return Err(ChainError::assert(
                            "Unable to define fees for credit offer operations prior to the core-2362 hardfork",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_core_2595_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::credit::CreditDealUpdateFeeParams>() {
                        return Err(ChainError::assert(
                            "Unable to define fees for credit deal update operation prior to the core-2595 hardfork",
                        ));
                    }
                }
            }
            if !(block_time >= hardfork_core_2604_time()) {
                if let Some(fees) = fees {
                    if fees.exists::<protocol::ops::liquidity_pool::LiquidityPoolUpdateFeeParams>() {
                        return Err(ChainError::assert(
                            "Unable to define fees for liquidity pool update operation prior to the core-2604 hardfork",
                        ));
                    }
                }
            }
        }
        Operation::HtlcCreate(op) => {
            if !(block_time >= hardfork_core_1468_time()) {
                return Err(ChainError::assert("Not allowed until hardfork 1468"));
            }
            if block_time < hardfork_core_bsip64_time() {
                if op.extensions.value.memo.is_some() {
                    return Err(ChainError::assert(
                        "Memo unavailable until after HARDFORK BSIP64",
                    ));
                }
                if matches!(op.preimage_hash, protocol::ops::htlc::HtlcHash::Hash160(_)) {
                    return Err(ChainError::assert(
                        "HASH160 unavailable until after HARDFORK BSIP64",
                    ));
                }
            }
        }
        Operation::HtlcRedeem(_) | Operation::HtlcExtend(_) => {
            if !(block_time >= hardfork_core_1468_time()) {
                return Err(ChainError::assert("Not allowed until hardfork 1468"));
            }
        }
        Operation::CustomAuthorityCreate(_)
        | Operation::CustomAuthorityUpdate(_)
        | Operation::CustomAuthorityDelete(_) => {
            if !(block_time >= hardfork_bsip_40_time()) {
                return Err(ChainError::assert("Not allowed until hardfork BSIP 40"));
            }
        }
        Operation::TicketCreate(_) | Operation::TicketUpdate(_) => {
            if !(block_time >= hardfork_core_2103_time()) {
                return Err(ChainError::assert("Not allowed until hardfork 2103"));
            }
        }
        Operation::LiquidityPoolCreate(_)
        | Operation::LiquidityPoolDelete(_)
        | Operation::LiquidityPoolDeposit(_)
        | Operation::LiquidityPoolWithdraw(_)
        | Operation::LiquidityPoolExchange(_) => {
            if !(block_time >= hardfork_liquidity_pool_time()) {
                return Err(ChainError::assert("Not allowed until the LP hardfork"));
            }
        }
        Operation::LiquidityPoolUpdate(_) => {
            if !(block_time >= hardfork_core_2604_time()) {
                return Err(ChainError::assert(
                    "Not allowed until the core-2604 hardfork",
                ));
            }
        }
        Operation::SametFundCreate(_)
        | Operation::SametFundDelete(_)
        | Operation::SametFundUpdate(_)
        | Operation::SametFundBorrow(_)
        | Operation::SametFundRepay(_) => {
            if !(block_time >= hardfork_core_2351_time()) {
                return Err(ChainError::assert(
                    "Not allowed until the core-2351 hardfork",
                ));
            }
        }
        Operation::CreditOfferCreate(_)
        | Operation::CreditOfferDelete(_)
        | Operation::CreditOfferUpdate(_)
        | Operation::CreditOfferAccept(_)
        | Operation::CreditDealRepay(_)
        | Operation::CreditDealExpired(_) => {
            if !(block_time >= hardfork_core_2362_time()) {
                return Err(ChainError::assert(
                    "Not allowed until the core-2362 hardfork",
                ));
            }
            if let Operation::CreditOfferAccept(op) = op {
                if block_time < hardfork_core_2595_time()
                    && op.extensions.value.auto_repay.is_some()
                {
                    return Err(ChainError::assert(
                        "auto_repay unavailable until the core-2595 hardfork",
                    ));
                }
            }
        }
        Operation::CreditDealUpdate(_) => {
            if !(block_time >= hardfork_core_2595_time()) {
                return Err(ChainError::assert(
                    "Not allowed until the core-2595 hardfork",
                ));
            }
        }
        Operation::ProposalCreate(op) => {
            let mut already_contains_proposal_update = false;
            for wrapper in &op.proposed_ops {
                check_proposal_operation(db, block_time, next_maintenance_time, &wrapper.op)?;
                if matches!(wrapper.op, Operation::ProposalUpdate(_)) {
                    if already_contains_proposal_update {
                        return Err(ChainError::assert(
                            "At most one proposal update can be nested in a proposal!",
                        ));
                    }
                    already_contains_proposal_update = true;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// `hardfork_visitor_214`: before hardfork 214 a proposal update could not be
/// proposed.
///
/// The C++ visitor is non-recursive: `op.op.visit(hf214)` only has an
/// overload for `proposal_update_operation`, and the generic overload does
/// nothing, so a `proposal_create` nested in a proposal is not inspected.
fn check_hardfork_214(op: &Operation) -> Result<(), ChainError> {
    match op {
        Operation::ProposalUpdate(_) => Err(ChainError::assert("Not allowed until hardfork 214")),
        _ => Ok(()),
    }
}

/// `hardfork_visitor_1479`: the greatest proposal instance that a nested
/// update or delete names.
#[derive(Default)]
struct HardforkVisitor1479 {
    nested_update_count: usize,
    max_update_instance: u64,
}

impl HardforkVisitor1479 {
    fn visit(&mut self, op: &Operation) {
        match op {
            Operation::ProposalUpdate(op) => {
                let instance = op.proposal.instance;
                if self.nested_update_count == 0 || instance > self.max_update_instance {
                    self.max_update_instance = instance;
                }
                self.nested_update_count += 1;
            }
            Operation::ProposalDelete(op) => {
                let instance = op.proposal.instance;
                if self.nested_update_count == 0 || instance > self.max_update_instance {
                    self.max_update_instance = instance;
                }
                self.nested_update_count += 1;
            }
            Operation::ProposalCreate(op) => {
                for wrapper in &op.proposed_ops {
                    self.visit(&wrapper.op);
                }
            }
            _ => {}
        }
    }
}

/// The `OperationEvaluator` of `proposal_create_evaluator`.
pub struct ProposalCreateEvaluator;

impl OperationEvaluator for ProposalCreateEvaluator {
    fn operation_type(&self) -> u64 {
        22 // proposal_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::ProposalCreate(op) = op else {
            return Err(ChainError::Chain(
                "proposal_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        let next_maintenance_time = db.get_dynamic_global_properties().next_maintenance_time;
        for wrapper in &op.proposed_ops {
            check_proposal_operation(db, block_time, next_maintenance_time, &wrapper.op)?;
        }
        if block_time < hardfork_core_214_time() {
            for wrapper in &op.proposed_ops {
                check_hardfork_214(&wrapper.op)?;
            }
        }
        let mut visitor = HardforkVisitor1479::default();
        visitor.visit(&Operation::ProposalCreate(op.clone()));

        let global_parameters = db.get_global_properties().parameters.clone();
        if !(op.expiration_time > block_time) {
            return Err(ChainError::assert(
                "Proposal has already expired on creation.",
            ));
        }
        if !(op.expiration_time.sec_since_epoch()
            <= block_time
                .sec_since_epoch()
                .wrapping_add(global_parameters.maximum_proposal_lifetime))
        {
            return Err(ChainError::assert(
                "Proposal expiration time is too far in the future.",
            ));
        }
        if let Some(review) = op.review_period_seconds {
            if !(i64::from(review) < seconds_between(op.expiration_time, block_time)) {
                return Err(ChainError::assert(
                    "Proposal review period must be less than its overall lifetime.",
                ));
            }
        }

        // Find all authorities required by the proposed operations.
        let mut tmp_required_active_auths = FlatSet::new();
        let mut required_owner_auths = FlatSet::new();
        let mut other: Vec<Authority> = Vec::new();
        let ignore_custom = must_ignore_custom_op_reqd_auths(block_time);
        for wrapper in &op.proposed_ops {
            operation_get_required_authorities(
                &wrapper.op,
                &mut tmp_required_active_auths,
                &mut required_owner_auths,
                &mut other,
                ignore_custom,
            );
        }
        // All accounts which must provide both owner and active authority
        // should be omitted from the active authority set.
        let mut required_active_auths = FlatSet::new();
        for account in tmp_required_active_auths.iter() {
            if !required_owner_auths.contains(account) {
                required_active_auths.insert(*account);
            }
        }
        if !other.is_empty() {
            return Err(ChainError::assert(
                "Proposals containing operations requiring non-account authorities are not yet implemented.",
            ));
        }

        if required_active_auths.contains(&COMMITTEE_ACCOUNT)
            || required_owner_auths.contains(&COMMITTEE_ACCOUNT)
        {
            let review = op.review_period_seconds.ok_or_else(|| {
                crate::database::graphene_error(
                    chain_types::exceptions::PROPOSAL_CREATE_REVIEW_PERIOD_REQUIRED,
                    "Review period not given, but at least the committee review period required",
                )
            })?;
            if !(review >= global_parameters.committee_proposal_review_period) {
                return Err(crate::database::graphene_error(
                    chain_types::exceptions::PROPOSAL_CREATE_REVIEW_PERIOD_INSUFFICIENT,
                    format!(
                        "Review period of {review} specified, but at least {} required",
                        global_parameters.committee_proposal_review_period
                    ),
                ));
            }
        }

        let mut proposed_trx = Transaction::default();
        for wrapper in &op.proposed_ops {
            proposed_trx.operations.push(wrapper.op.clone());
        }
        proposed_trx.validate().map_err(ChainError::Exception)?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let chain_time = db.head_block_time();
        let expiration_time = op.expiration_time;
        let proposer = op.fee_paying_account;
        let review_period_time = op.review_period_seconds.map(|seconds| {
            TimePointSec::new(expiration_time.sec_since_epoch().wrapping_sub(seconds))
        });
        let required_active = required_active_auths.clone();
        let required_owner = required_owner_auths.clone();
        let id = db.create::<ProposalObject, _>(|proposal| {
            proposed_trx.expiration = expiration_time;
            proposal.proposed_transaction = proposed_trx.clone();
            proposal.expiration_time = expiration_time;
            proposal.proposer = proposer;
            if let Some(review) = review_period_time {
                proposal.review_period_time = Some(review);
            }
            for account in required_owner.iter() {
                proposal.required_owner_approvals.insert(*account);
            }
            for account in required_active.iter() {
                proposal.required_active_approvals.insert(*account);
            }
        })?;

        if chain_time > hardfork_core_1479_time() {
            if visitor.nested_update_count != 0 && visitor.max_update_instance >= id.instance()
            {
                return Err(ChainError::assert(
                    "Cannot update/delete a proposal with a future id!",
                ));
            }
        } else if visitor.nested_update_count > 0 && visitor.max_update_instance >= id.instance()
        {
            // Note: This happened on mainnet, proposal 1.10.17503; prevent
            // approval.
            let top = protocol::ops::transfer::TransferOperation {
                from: NULL_ACCOUNT,
                to: RELAXED_COMMITTEE_ACCOUNT,
                amount: Asset::new(MAX_SHARE_SUPPLY, protocol::types::ids::AssetId::default()),
                ..Default::default()
            };
            db.modify::<ProposalObject, _>(id, |proposal| {
                proposal
                    .proposed_transaction
                    .operations
                    .push(Operation::Transfer(top));
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `proposal_update_evaluator`.
pub struct ProposalUpdateEvaluator;

impl OperationEvaluator for ProposalUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        23 // proposal_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::ProposalUpdate(op) = op else {
            return Err(ChainError::Chain(
                "proposal_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let proposal_id = op.proposal.to_object_id();
        let proposal = db.get::<ProposalObject>(proposal_id)?.clone();
        if let Some(review_time) = proposal.review_period_time {
            if db.head_block_time() >= review_time
                && !(op.active_approvals_to_add.is_empty()
                    && op.owner_approvals_to_add.is_empty())
            {
                return Err(ChainError::assert(
                    "This proposal is in its review period. No new approvals may be added.",
                ));
            }
        }
        for id in op.active_approvals_to_remove.iter() {
            if !proposal.available_active_approvals.contains(id) {
                return Err(ChainError::assert(format!(
                    "active approval {id} is not available"
                )));
            }
        }
        for id in op.owner_approvals_to_remove.iter() {
            if !proposal.available_owner_approvals.contains(id) {
                return Err(ChainError::assert(format!(
                    "owner approval {id} is not available"
                )));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.modify::<ProposalObject, _>(proposal_id, |proposal| {
            for id in op.active_approvals_to_add.iter() {
                proposal.available_active_approvals.insert(*id);
            }
            for id in op.owner_approvals_to_add.iter() {
                proposal.available_owner_approvals.insert(*id);
            }
            for id in op.active_approvals_to_remove.iter() {
                proposal.available_active_approvals.remove(id);
            }
            for id in op.owner_approvals_to_remove.iter() {
                proposal.available_owner_approvals.remove(id);
            }
            for id in op.key_approvals_to_add.iter() {
                proposal.available_key_approvals.insert(*id);
            }
            for id in op.key_approvals_to_remove.iter() {
                proposal.available_key_approvals.remove(id);
            }
        })?;

        // Proposals with a review period may never execute except at their
        // expiration.
        let proposal = db.get::<ProposalObject>(proposal_id)?.clone();
        if proposal.review_period_time.is_some() {
            debit_fee(db, op.fee_payer(), &fee_state)?;
            return Ok(OperationResult::Void(VoidResult));
        }
        if db.is_authorized_to_execute(&proposal) {
            // All required approvals are satisfied; execute.
            if let Err(_error) = db.push_proposal(&proposal) {
                // The C++ records the failure reason on the proposal and
                // logs; the proposal stays for a later try.
                let reason = _error.to_string();
                db.modify::<ProposalObject, _>(proposal_id, |proposal| {
                    proposal.fail_reason = reason;
                })?;
            }
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `proposal_delete_evaluator`.
pub struct ProposalDeleteEvaluator;

impl OperationEvaluator for ProposalDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        24 // proposal_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::ProposalDelete(op) = op else {
            return Err(ChainError::Chain(
                "proposal_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let proposal_id = op.proposal.to_object_id();
        let proposal = db.get::<ProposalObject>(proposal_id)?.clone();
        let required = if op.using_owner_authority {
            &proposal.required_owner_approvals
        } else {
            &proposal.required_active_approvals
        };
        if !required.contains(&op.fee_paying_account) {
            return Err(ChainError::assert(
                "Provided authority is not authoritative for this proposal.",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.remove(proposal_id)?;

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
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{AssetId, ProposalId};

    fn fixture() -> (Database, AccountId, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|global| {
            // The undo nesting limit is twice the active witness count.
            global
                .active_witnesses
                .insert(protocol::types::ids::WitnessId::new(0).unwrap());
        })
        .unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_700_143_200);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        // Occupy 1.2.0 (the committee account) so the test accounts are not
        // the committee.
        db.create::<AccountObject, _>(|object| object.name = "committee".to_string())
            .unwrap();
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
    fn create_then_approve_executes_the_proposal() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(3_000_000, AssetId::default()))
            .unwrap();
        let transfer = TransferOperation {
            fee: Asset::new(
                protocol::ops::transfer::TransferFeeParams::default().fee as i64,
                AssetId::default(),
            ),
            from: alice,
            to: bob,
            amount: Asset::new(10, AssetId::default()),
            ..Default::default()
        };
        let create = ProposalCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            expiration_time: TimePointSec::new(1_700_143_300),
            proposed_ops: vec![OpWrapper {
                op: Operation::Transfer(transfer),
            }],
            review_period_seconds: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = ProposalCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::ProposalCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let proposal = db.get::<ProposalObject>(id).unwrap();
        assert!(proposal.required_active_approvals.contains(&alice));

        let update = ProposalUpdateOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            proposal: ProposalId::from_object_id(id).unwrap(),
            active_approvals_to_add: {
                let mut set = FlatSet::new();
                set.insert(alice);
                set
            },
            ..Default::default()
        };
        let mut state = eval_state();
        ProposalUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::ProposalUpdate(update), true)
            .unwrap();
        // The proposal was authorized and executed, so it is gone and the
        // transfer happened.
        if let Ok(proposal) = db.get::<ProposalObject>(id) {
            panic!("proposal not executed: {}", proposal.fail_reason);
        }
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(10, AssetId::default())
        );
    }

    #[test]
    fn create_rejects_a_past_expiration() {
        let (mut db, alice, _) = fixture();
        let create = ProposalCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            expiration_time: TimePointSec::new(1),
            proposed_ops: vec![],
            review_period_seconds: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(ProposalCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::ProposalCreate(create), true)
            .is_err());
    }

    #[test]
    fn delete_requires_authority() {
        let (mut db, alice, _) = fixture();
        let create = ProposalCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            expiration_time: TimePointSec::new(1_700_143_300),
            proposed_ops: vec![OpWrapper {
                op: Operation::Transfer(TransferOperation {
                    fee: Asset::new(0, AssetId::default()),
                    from: alice,
                    to: AccountId::new(2).unwrap(),
                    amount: Asset::new(1, AssetId::default()),
                    ..Default::default()
                }),
            }],
            review_period_seconds: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = ProposalCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::ProposalCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let delete = ProposalDeleteOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: AccountId::new(9).unwrap(),
            using_owner_authority: false,
            proposal: ProposalId::from_object_id(id).unwrap(),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(ProposalDeleteEvaluator
            .evaluate(&mut db, &mut state, &Operation::ProposalDelete(delete), true)
            .is_err());
    }
}
