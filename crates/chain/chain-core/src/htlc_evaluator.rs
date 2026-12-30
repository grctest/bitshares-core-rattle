//! HTLC evaluators, port of `libraries/chain/htlc_evaluator.cpp`.
//!
//! The C++ evaluator keeps a pointer to the HTLC object between evaluation and
//! application; this port keeps its id and looks it up again.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::htlc::{
    HtlcCreateOperation, HtlcExtendOperation, HtlcHash, HtlcRedeemOperation,
    HtlcRedeemedOperation,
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
use crate::hardfork::hardfork_core_bsip64_time;
use crate::helpers::TimePointSec;
use crate::htlc::HtlcObject;
use crate::vesting::add_seconds;

impl ChainOperationFee for HtlcCreateOperation {
    type Params = protocol::ops::htlc::HtlcCreateFeeParams;

    const OPERATION_TAG: u64 = 49;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        let fee_per_kb = protocol::ops::transfer::TransferFeeParams::default().price_per_kbyte;
        self.calculate_fee(params, fee_per_kb)
            .map(|fee| fee.get())
    }

    fn calculate_with_schedule(
        &self,
        schedule: &protocol::asset::fee_schedule::FeeSchedule,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        // The C++ reads `fee_per_kb` from the transfer operation's fee
        // parameter, or its default when the parameter is missing.
        let params = schedule
            .get::<protocol::ops::htlc::HtlcCreateFeeParams>()
            .cloned()
            .unwrap_or_default();
        let transfer = schedule
            .get::<protocol::ops::transfer::TransferFeeParams>()
            .cloned()
            .unwrap_or_default();
        self.calculate_fee(&params, transfer.price_per_kbyte)
            .map(|fee| fee.get())
    }
}

impl ChainOperationFee for HtlcRedeemOperation {
    type Params = protocol::ops::htlc::HtlcRedeemFeeParams;

    const OPERATION_TAG: u64 = 50;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params).map(|fee| fee.get())
    }
}

impl ChainOperationFee for HtlcExtendOperation {
    type Params = protocol::ops::htlc::HtlcExtendFeeParams;

    const OPERATION_TAG: u64 = 52;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params).map(|fee| fee.get())
    }
}

/// `get_committee_htlc_options(db)`.
fn committee_htlc_options(
    db: &Database,
) -> Option<protocol::chain_params::chain_parameters::HtlcOptions> {
    db.get_global_properties()
        .parameters
        .extensions
        .value
        .updatable_htlc_options
}

/// `detail::check_htlc_create_hf_bsip64`.
fn check_htlc_create_hf_bsip64(
    block_time: TimePointSec,
    op: &HtlcCreateOperation,
    asset_to_transfer: &AssetObject,
) -> Result<(), ChainError> {
    if block_time < hardfork_core_bsip64_time() {
        if op.extensions.value.memo.is_some() {
            return Err(ChainError::assert(
                "Memo unavailable until after HARDFORK BSIP64",
            ));
        }
        if matches!(op.preimage_hash, HtlcHash::Hash160(_)) {
            return Err(ChainError::assert(
                "HASH160 unavailable until after HARDFORK BSIP64",
            ));
        }
    } else if asset_to_transfer.is_transfer_restricted()
        && !(op.from == asset_to_transfer.issuer || op.to == asset_to_transfer.issuer)
    {
        return Err(ChainError::Chain(format!(
            "Asset {} cannot be transfered.",
            asset_to_transfer.base.id
        )));
    }
    Ok(())
}

/// `detail::check_htlc_redeem_hf_bsip64`.
fn check_htlc_redeem_hf_bsip64(
    block_time: TimePointSec,
    op: &HtlcRedeemOperation,
    htlc: &HtlcObject,
) -> Result<(), ChainError> {
    let preimage_size = htlc.conditions.hash_lock.preimage_size;
    if preimage_size > 0 || block_time < hardfork_core_bsip64_time() {
        if op.preimage.len() != usize::from(preimage_size) {
            return Err(ChainError::assert("Preimage size mismatch."));
        }
    }
    Ok(())
}

/// The `htlc_redeem_visitor`: does the preimage hash to the stored value?
fn preimage_matches(preimage_hash: &HtlcHash, preimage: &[u8]) -> bool {
    match preimage_hash {
        HtlcHash::Ripemd160(hash) => {
            platform_crypto::ripemd160::Ripemd160::digest(preimage) == hash.0
        }
        HtlcHash::Sha1(hash) => platform_crypto::sha1::Sha1::digest(preimage) == hash.0,
        HtlcHash::Sha256(hash) => platform_crypto::sha256::Sha256::digest(preimage) == hash.0,
        HtlcHash::Hash160(hash) => platform_crypto::hash160::hash160(preimage) == hash.0,
    }
}

/// The `OperationEvaluator` of `htlc_create_evaluator`.
pub struct HtlcCreateEvaluator;

impl OperationEvaluator for HtlcCreateEvaluator {
    fn operation_type(&self) -> u64 {
        49 // htlc_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::HtlcCreate(op) = op else {
            return Err(ChainError::Chain(
                "htlc_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let options = committee_htlc_options(db)
            .ok_or_else(|| ChainError::assert("HTLC Committee options are not set."))?;
        if op.claim_period_seconds > options.max_timeout_secs {
            return Err(ChainError::assert("HTLC Timeout exceeds allowed length"));
        }
        if u32::from(op.preimage_size) > options.max_preimage_size {
            return Err(ChainError::assert(
                "HTLC preimage length exceeds allowed length",
            ));
        }
        let balance = db.get_balance(op.from, op.amount.asset_id)?;
        if !(balance
            .checked_ge(&op.amount)
            .map_err(ChainError::Exception)?)
        {
            return Err(ChainError::assert("Insufficient funds"));
        }
        let asset_to_transfer =
            db.get::<AssetObject>(op.amount.asset_id.to_object_id())?.clone();
        let from_account = db.get::<AccountObject>(op.from.to_object_id())?.clone();
        let to_account = db.get::<AccountObject>(op.to.to_object_id())?.clone();
        check_htlc_create_hf_bsip64(db.head_block_time(), op, &asset_to_transfer)?;
        if !is_authorized_asset(db, &from_account, &asset_to_transfer) {
            return Err(ChainError::Chain(format!(
                "Asset {} is not authorized for account {}.",
                asset_to_transfer.base.id, from_account.base.id
            )));
        }
        if !is_authorized_asset(db, &to_account, &asset_to_transfer) {
            return Err(ChainError::Chain(format!(
                "Asset {} is not authorized for account {}.",
                asset_to_transfer.base.id, to_account.base.id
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

        let from = op.from;
        let to = op.to;
        let amount = op.amount;
        let preimage_hash = op.preimage_hash.clone();
        let preimage_size = op.preimage_size;
        let memo = op.extensions.value.memo.clone();
        let claim_period_seconds = op.claim_period_seconds;
        let now = db.head_block_time();
        let id = db.create::<HtlcObject, _>(|esc| {
            esc.transfer.from = from;
            esc.transfer.to = to;
            esc.transfer.amount = amount.amount.get();
            esc.transfer.asset_id = amount.asset_id;
            esc.conditions.hash_lock.preimage_hash = preimage_hash;
            esc.conditions.hash_lock.preimage_size = preimage_size;
            if let Some(memo) = memo {
                esc.memo = Some(memo);
            }
            esc.conditions.time_lock.expiration = add_seconds(now, claim_period_seconds);
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `htlc_redeem_evaluator`.
pub struct HtlcRedeemEvaluator;

impl OperationEvaluator for HtlcRedeemEvaluator {
    fn operation_type(&self) -> u64 {
        50 // htlc_redeem
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::HtlcRedeem(op) = op else {
            return Err(ChainError::Chain(
                "htlc_redeem evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let htlc_id = op.htlc_id.to_object_id();
        let htlc = db.get::<HtlcObject>(htlc_id)?.clone();
        check_htlc_redeem_hf_bsip64(db.head_block_time(), op, &htlc)?;
        if !preimage_matches(&htlc.conditions.hash_lock.preimage_hash, op.preimage.as_slice())
        {
            return Err(ChainError::assert(
                "Provided preimage does not generate correct hash.",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let amount = protocol::asset::asset::Asset::new(
            htlc.transfer.amount,
            htlc.transfer.asset_id,
        );
        db.adjust_balance(htlc.transfer.to, amount)?;
        // notify related parties
        let virt_op = HtlcRedeemedOperation {
            htlc_id: op.htlc_id,
            from: htlc.transfer.from,
            to: htlc.transfer.to,
            redeemer: op.redeemer,
            amount,
            htlc_preimage_hash: htlc.conditions.hash_lock.preimage_hash.clone(),
            htlc_preimage_size: htlc.conditions.hash_lock.preimage_size,
            preimage: op.preimage.clone(),
            ..HtlcRedeemedOperation::default()
        };
        db.push_applied_operation(&Operation::HtlcRedeemed(virt_op), true);
        db.remove(htlc_id)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `htlc_extend_evaluator`.
pub struct HtlcExtendEvaluator;

impl OperationEvaluator for HtlcExtendEvaluator {
    fn operation_type(&self) -> u64 {
        52 // htlc_extend
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::HtlcExtend(op) = op else {
            return Err(ChainError::Chain(
                "htlc_extend evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let htlc_id = op.htlc_id.to_object_id();
        let htlc = db.get::<HtlcObject>(htlc_id)?.clone();
        if op.update_issuer != htlc.transfer.from {
            return Err(ChainError::assert(
                "HTLC may only be extended by its creator.",
            ));
        }
        let options = committee_htlc_options(db)
            .ok_or_else(|| ChainError::assert("HTLC Committee options are not set."))?;
        let expiration = htlc.conditions.time_lock.expiration.sec_since_epoch() as u64;
        if !(expiration + u64::from(op.seconds_to_add) < u64::from(u32::MAX)) {
            return Err(ChainError::assert("Extension would cause an invalid date"));
        }
        let extended = TimePointSec::new((expiration + u64::from(op.seconds_to_add)) as u32);
        let limit = add_seconds(db.head_block_time(), options.max_timeout_secs);
        if !(extended <= limit) {
            return Err(ChainError::assert(
                "Extension pushes contract too far into the future",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.modify::<HtlcObject, _>(htlc_id, |object| {
            object.conditions.time_lock.expiration = extended;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::AssetDynamicDataObject;
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::asset::asset::Asset;
    use protocol::ops::common::CharVector;
    use protocol::types::ids::{AccountId, AssetId, HtlcId};

    fn fixture() -> (Database, AccountId, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|global| {
            global.parameters.extensions.value.updatable_htlc_options = Some(
                protocol::chain_params::chain_parameters::HtlcOptions {
                    max_timeout_secs: 1_000,
                    max_preimage_size: 100,
                },
            );
        })
        .unwrap();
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
    fn create_redeem_round_trip() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let preimage = b"secret";
        let hash = HtlcHash::Sha256(protocol::ops::htlc::Sha256Value(
            platform_crypto::sha256::Sha256::digest(preimage),
        ));
        let create = HtlcCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            from: alice,
            to: bob,
            amount: Asset::new(100, AssetId::default()),
            preimage_hash: hash,
            preimage_size: preimage.len() as u16,
            claim_period_seconds: 60,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = HtlcCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        assert_eq!(
            db.get_balance(alice, AssetId::default()).unwrap(),
            Asset::new(0, AssetId::default())
        );

        let redeem = HtlcRedeemOperation {
            fee: Asset::new(0, AssetId::default()),
            htlc_id: HtlcId::from_object_id(id).unwrap(),
            redeemer: bob,
            preimage: CharVector::from_bytes(preimage.to_vec()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        HtlcRedeemEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcRedeem(redeem), true)
            .unwrap();
        assert_eq!(
            db.get_balance(bob, AssetId::default()).unwrap(),
            Asset::new(100, AssetId::default())
        );
        assert!(db.find_object(id).is_none());
    }

    #[test]
    fn redeem_rejects_a_wrong_preimage() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = HtlcCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            from: alice,
            to: bob,
            amount: Asset::new(100, AssetId::default()),
            preimage_hash: HtlcHash::Hash160(protocol::ops::htlc::Hash160Value([0; 20])),
            preimage_size: 0,
            claim_period_seconds: 60,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = HtlcCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let redeem = HtlcRedeemOperation {
            fee: Asset::new(0, AssetId::default()),
            htlc_id: HtlcId::from_object_id(id).unwrap(),
            redeemer: bob,
            preimage: CharVector::from_bytes(b"wrong".to_vec()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(HtlcRedeemEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcRedeem(redeem), true)
            .is_err());
    }

    #[test]
    fn extend_requires_the_creator() {
        let (mut db, alice, bob) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = HtlcCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            from: alice,
            to: bob,
            amount: Asset::new(100, AssetId::default()),
            preimage_hash: HtlcHash::Sha256(protocol::ops::htlc::Sha256Value([0; 32])),
            preimage_size: 0,
            claim_period_seconds: 60,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = HtlcCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let extend = HtlcExtendOperation {
            fee: Asset::new(0, AssetId::default()),
            htlc_id: HtlcId::from_object_id(id).unwrap(),
            update_issuer: bob,
            seconds_to_add: 10,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(HtlcExtendEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcExtend(extend.clone()), true)
            .is_err());

        // The creator may extend it.
        let good = HtlcExtendOperation {
            update_issuer: alice,
            seconds_to_add: 10,
            ..extend
        };
        let before = db
            .get::<HtlcObject>(id)
            .unwrap()
            .conditions
            .time_lock
            .expiration;
        let mut state = eval_state();
        HtlcExtendEvaluator
            .evaluate(&mut db, &mut state, &Operation::HtlcExtend(good), true)
            .unwrap();
        let after = db
            .get::<HtlcObject>(id)
            .unwrap()
            .conditions
            .time_lock
            .expiration;
        assert_eq!(after.sec_since_epoch(), before.sec_since_epoch() + 10);
    }
}
