//! Witness evaluators, port of `libraries/chain/witness_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::governance::{WitnessCreateOperation, WitnessUpdateOperation};
use protocol::auth::vote::{VoteIdType, VoteType};

use crate::account::AccountObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::global::GlobalPropertyObject;
use crate::governance::WitnessObject;

crate::chain_op_fee_safe!(WitnessCreateOperation, 20, protocol::ops::governance::WitnessCreateFeeParams);

crate::chain_op_fee_safe!(WitnessUpdateOperation, 21, protocol::ops::governance::WitnessUpdateFeeParams);

/// The `OperationEvaluator` of `witness_create_evaluator`.
pub struct WitnessCreateEvaluator;

impl OperationEvaluator for WitnessCreateEvaluator {
    fn operation_type(&self) -> u64 {
        20 // witness_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WitnessCreate(op) = op else {
            return Err(ChainError::Chain(
                "witness_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let witness = db.get::<AccountObject>(op.witness_account.to_object_id())?;
        if !witness.is_lifetime_member() {
            return Err(ChainError::assert("not a lifetime member"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let global_id = GlobalPropertyObject::default().base.id;
        let mut vote_id = VoteIdType::default();
        db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            vote_id = VoteIdType::with_type(VoteType::Witness, global.next_available_vote_id);
            global.next_available_vote_id += 1;
        })?;
        let account = op.witness_account;
        let signing_key = op.block_signing_key;
        let url = op.url.clone();
        let id = db.create::<WitnessObject, _>(|object| {
            object.witness_account = account;
            object.signing_key = signing_key;
            object.vote_id = vote_id;
            object.url = url;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `witness_update_evaluator`.
pub struct WitnessUpdateEvaluator;

impl OperationEvaluator for WitnessUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        21 // witness_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::WitnessUpdate(op) = op else {
            return Err(ChainError::Chain(
                "witness_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let id = op.witness.to_object_id();
        if db.get::<WitnessObject>(id)?.witness_account != op.witness_account {
            return Err(ChainError::assert("witness account mismatch"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let new_url = op.new_url.clone();
        let new_signing_key = op.new_signing_key;
        db.modify::<WitnessObject, _>(id, |witness| {
            if let Some(url) = new_url {
                witness.url = url;
            }
            if let Some(key) = new_signing_key {
                witness.signing_key = key;
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::DynamicGlobalPropertyObject;
    use crate::helpers::TimePointSec;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId};

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(10);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<AccountObject, _>(|object| {
                object.name = "wit".to_string();
                object.membership_expiration_date = TimePointSec::new(u32::MAX);
            })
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

    #[test]
    fn create_registers_a_witness_with_a_vote_id() {
        let (mut db, alice) = fixture();
        let op = WitnessCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            witness_account: alice,
            url: "https://example.org".to_string(),
            block_signing_key: Default::default(),
        };
        let mut state = eval_state();
        let result = WitnessCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::WitnessCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        assert_eq!(db.get::<WitnessObject>(id).unwrap().witness_account, alice);
        assert_eq!(db.get_global_properties().next_available_vote_id, 1);
    }

    #[test]
    fn create_requires_a_lifetime_member() {
        let (mut db, alice) = fixture();
        db.modify::<AccountObject, _>(alice.to_object_id(), |account| {
            account.membership_expiration_date = TimePointSec::new(0);
        })
        .unwrap();
        let op = WitnessCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            witness_account: alice,
            url: String::new(),
            block_signing_key: Default::default(),
        };
        let mut state = eval_state();
        assert!(matches!(
            WitnessCreateEvaluator.evaluate(
                &mut db,
                &mut state,
                &Operation::WitnessCreate(op),
                true
            ),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn update_changes_url_and_signing_key() {
        let (mut db, alice) = fixture();
        let id = db
            .create::<WitnessObject, _>(|object| {
                object.witness_account = alice;
                object.url = "old".to_string();
            })
            .unwrap();
        let witness_id = protocol::types::ids::WitnessId::from_object_id(id).unwrap();
        let new_key = protocol::auth::compat::PublicKey::default();
        let op = WitnessUpdateOperation {
            fee: Asset::new(0, AssetId::default()),
            witness: witness_id,
            witness_account: alice,
            new_url: Some("new".to_string()),
            new_signing_key: Some(new_key),
        };
        let mut state = eval_state();
        WitnessUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::WitnessUpdate(op), true)
            .unwrap();
        let witness = db.get::<WitnessObject>(id).unwrap();
        assert_eq!(witness.url, "new");
        assert_eq!(witness.signing_key, new_key);
    }
}
