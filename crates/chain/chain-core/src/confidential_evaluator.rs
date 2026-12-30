//! Confidential transfer evaluators, port of
//! `libraries/chain/confidential_evaluator.cpp`.
//!
//! The C++ keeps pointers to the blinded-balance index between evaluation and
//! application; this port looks entries up by commitment again, since the
//! object database may reallocate.

use protocol::asset::asset::Asset;
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::auth::confidential::{
    BlindTransferOperation, TransferFromBlindOperation, TransferToBlindOperation,
};
use protocol::types::permissions::IssuerPermissions;

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fba_fee, pay_fee,
    prepare_fee, ChainOperationFee,
};
use crate::fba::FbaAccumulatorSlot;
use crate::hardfork::hardfork_563_time;
use crate::misc::{BlindedBalanceIndex, BlindedBalanceObject};
use crate::prelude::AbstractObject;

crate::chain_op_fee_result!(TransferToBlindOperation, 39, protocol::auth::confidential::TransferToBlindFeeParams);

crate::chain_op_fee_default!(TransferFromBlindOperation, 41, protocol::auth::confidential::TransferFromBlindFeeParams);

crate::chain_op_fee_result!(BlindTransferOperation, 40, protocol::auth::confidential::BlindTransferFeeParams);

/// The `OperationEvaluator` of `transfer_to_blind_evaluator`.
pub struct TransferToBlindEvaluator;

impl OperationEvaluator for TransferToBlindEvaluator {
    fn operation_type(&self) -> u64 {
        39 // transfer_to_blind
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::TransferToBlind(op) = op else {
            return Err(ChainError::Chain(
                "transfer_to_blind evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let asset_type = db.get::<AssetObject>(op.amount.asset_id.to_object_id())?.clone();
        if !asset_type.allow_confidential() {
            return Err(ChainError::assert("asset does not allow confidential transfers"));
        }
        if asset_type.is_transfer_restricted() {
            return Err(ChainError::assert("asset is transfer restricted"));
        }
        if asset_type.options.flags & IssuerPermissions::WHITE_LIST != 0 {
            return Err(ChainError::assert("asset is white listed"));
        }
        for output in &op.outputs {
            for (account, _) in output.owner.account_auths.iter() {
                db.get::<AccountObject>(account.to_object_id())?;
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        if db.head_block_time() >= hardfork_563_time() {
            pay_fba_fee(db, &fee_state, FbaAccumulatorSlot::TransferToBlind)?;
        } else {
            pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;
        }

        // do_apply
        let amount_asset = crate::evaluator::convert_asset(&op.amount)?;
        db.adjust_balance(
            op.from,
            amount_asset.checked_neg().map_err(ChainError::Exception)?,
        )?;
        let dynamic_id = asset_type.dynamic_asset_data_id.to_object_id();
        let amount = op.amount.amount;
        db.modify::<crate::asset::AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.confidential_supply += amount;
            assert!(dynamic.confidential_supply >= 0);
        })?;
        for output in &op.outputs {
            let asset_id = op.amount.asset_id;
            let owner = output.owner.clone();
            let commitment = output.commitment;
            db.create::<BlindedBalanceObject, _>(|object| {
                object.asset_id = asset_id;
                object.owner = owner;
                object.commitment = commitment;
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `transfer_from_blind_evaluator`.
pub struct TransferFromBlindEvaluator;

impl OperationEvaluator for TransferFromBlindEvaluator {
    fn operation_type(&self) -> u64 {
        41 // transfer_from_blind
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::TransferFromBlind(op) = op else {
            return Err(ChainError::Chain(
                "transfer_from_blind evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        db.get::<AssetObject>(op.fee.asset_id.to_object_id())?;
        let index = db.get_index_type::<BlindedBalanceIndex>()?;
        for input in &op.inputs {
            let id = index
                .indices()
                .by_commitment
                .find(&input.commitment)
                .copied()
                .ok_or_else(|| ChainError::assert("blinded balance not found"))?;
            let object = index.indices().get(id).expect("the index entry exists");
            if object.asset_id != op.fee.asset_id {
                return Err(ChainError::assert("blinded balance asset mismatch"));
            }
            if object.owner != input.owner {
                return Err(ChainError::assert("blinded balance owner mismatch"));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        if db.head_block_time() >= hardfork_563_time() {
            pay_fba_fee(db, &fee_state, FbaAccumulatorSlot::TransferFromBlind)?;
        } else {
            pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;
        }

        // do_apply
        db.adjust_balance(op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        db.adjust_balance(op.to, crate::evaluator::convert_asset(&op.amount)?)?;
        let index = db.get_index_type::<BlindedBalanceIndex>()?;
        let mut to_remove = Vec::new();
        for input in &op.inputs {
            let id = index
                .indices()
                .by_commitment
                .find(&input.commitment)
                .copied()
                .ok_or_else(|| ChainError::assert("blinded balance not found"))?;
            to_remove.push(id);
        }
        for id in to_remove {
            db.remove(id)?;
        }
        let asset_type = db.get::<AssetObject>(op.amount.asset_id.to_object_id())?.clone();
        let dynamic_id = asset_type.dynamic_asset_data_id.to_object_id();
        let total = op.amount.amount + op.fee.amount;
        db.modify::<crate::asset::AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.confidential_supply -= total;
            assert!(dynamic.confidential_supply >= 0);
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `blind_transfer_evaluator`.
pub struct BlindTransferEvaluator;

impl OperationEvaluator for BlindTransferEvaluator {
    fn operation_type(&self) -> u64 {
        40 // blind_transfer
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::BlindTransfer(op) = op else {
            return Err(ChainError::Chain(
                "blind_transfer evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        db.get::<AssetObject>(op.fee.asset_id.to_object_id())?;
        let index = db.get_index_type::<BlindedBalanceIndex>()?;
        for output in &op.outputs {
            for (account, _) in output.owner.account_auths.iter() {
                db.get::<AccountObject>(account.to_object_id())?;
            }
        }
        for input in &op.inputs {
            let id = index
                .indices()
                .by_commitment
                .find(&input.commitment)
                .copied()
                .ok_or_else(|| crate::database::graphene_error(
                chain_types::exceptions::BLIND_TRANSFER_UNKNOWN_COMMITMENT,
                "unknown blinded commitment",
            ))?;
            let object = index.indices().get(id).expect("the index entry exists");
            if object.asset_id != op.fee.asset_id {
                return Err(ChainError::assert("blinded balance asset mismatch"));
            }
            if object.owner != input.owner {
                return Err(ChainError::assert("blinded balance owner mismatch"));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        if db.head_block_time() >= hardfork_563_time() {
            pay_fba_fee(db, &fee_state, FbaAccumulatorSlot::BlindTransfer)?;
        } else {
            pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;
        }

        // do_apply
        db.adjust_balance(op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        let index = db.get_index_type::<BlindedBalanceIndex>()?;
        let mut to_remove = Vec::new();
        for input in &op.inputs {
            let id = index
                .indices()
                .by_commitment
                .find(&input.commitment)
                .copied()
                .ok_or_else(|| crate::database::graphene_error(
                chain_types::exceptions::BLIND_TRANSFER_UNKNOWN_COMMITMENT,
                "unknown blinded commitment",
            ))?;
            to_remove.push(id);
        }
        for id in to_remove {
            db.remove(id)?;
        }
        for output in &op.outputs {
            let asset_id = op.fee.asset_id;
            let owner = output.owner.clone();
            let commitment = output.commitment;
            db.create::<BlindedBalanceObject, _>(|object| {
                object.asset_id = asset_id;
                object.owner = owner;
                object.commitment = commitment;
            })?;
        }
        let asset_type = db.get::<AssetObject>(op.fee.asset_id.to_object_id())?.clone();
        let dynamic_id = asset_type.dynamic_asset_data_id.to_object_id();
        let amount = op.fee.amount;
        db.modify::<crate::asset::AssetDynamicDataObject, _>(dynamic_id, |dynamic| {
            dynamic.confidential_supply -= amount;
            assert!(dynamic.confidential_supply >= 0);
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
    use crate::helpers::TimePointSec;
    use protocol::auth::confidential::{BlindInput, BlindOutput, Commitment};
    use protocol::auth::authority::Authority;
    use protocol::types::ids::{AccountId, AssetId};

    fn fixture() -> (Database, AccountId, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            // Before the FBA fee routing hardfork.
            dynamic.time = TimePointSec::new(1_000_000);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let mut accounts = Vec::new();
        // The confidential operations pay their fee through 1.2.4 (the temp
        // account), so the fixture creates every account up to it.
        for name in ["alice", "bob", "filler2", "filler3", "temp"] {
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
    fn move_balance_to_blind_and_back() {
        let (mut db, alice, bob) = fixture();
        let core = AssetId::default();
        db.adjust_balance(alice, Asset::new(100, core)).unwrap();
        let commitment = Commitment::new([7; 33]);
        let to_blind = TransferToBlindOperation {
            fee: protocol::auth::compat::Asset::new(0, core),
            amount: protocol::auth::compat::Asset::new(100, core),
            from: alice,
            blinding_factor: Default::default(),
            outputs: vec![BlindOutput {
                commitment,
                range_proof: Vec::new(),
                owner: Authority::default(),
                stealth_memo: None,
            }],
        };
        let mut state = eval_state();
        TransferToBlindEvaluator
            .evaluate(&mut db, &mut state, &Operation::TransferToBlind(to_blind), true)
            .unwrap();
        assert_eq!(db.get_balance(alice, core).unwrap(), Asset::new(0, core));
        let core_dynamic_id = db.get_core_dynamic_data().base.id;
        assert_eq!(
            db.get::<AssetDynamicDataObject>(core_dynamic_id)
                .unwrap()
                .confidential_supply,
            100
        );

        let from_blind = TransferFromBlindOperation {
            fee: protocol::auth::compat::Asset::new(0, core),
            amount: protocol::auth::compat::Asset::new(100, core),
            to: bob,
            blinding_factor: Default::default(),
            inputs: vec![BlindInput {
                commitment,
                owner: Authority::default(),
            }],
        };
        let mut state = eval_state();
        TransferFromBlindEvaluator
            .evaluate(&mut db, &mut state, &Operation::TransferFromBlind(from_blind), true)
            .unwrap();
        assert_eq!(db.get_balance(bob, core).unwrap(), Asset::new(100, core));
        assert_eq!(
            db.get::<AssetDynamicDataObject>(core_dynamic_id)
                .unwrap()
                .confidential_supply,
            0
        );
    }

    #[test]
    fn from_blind_rejects_an_unknown_commitment() {
        let (mut db, _, bob) = fixture();
        let core = AssetId::default();
        let from_blind = TransferFromBlindOperation {
            fee: protocol::auth::compat::Asset::new(0, core),
            amount: protocol::auth::compat::Asset::new(100, core),
            to: bob,
            blinding_factor: Default::default(),
            inputs: vec![BlindInput {
                commitment: Commitment::new([1; 33]),
                owner: Authority::default(),
            }],
        };
        let mut state = eval_state();
        assert!(TransferFromBlindEvaluator
            .evaluate(&mut db, &mut state, &Operation::TransferFromBlind(from_blind), true)
            .is_err());
    }
}
