//! Committee member evaluators, port of
//! `libraries/chain/committee_member_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::governance::{
    CommitteeMemberCreateOperation, CommitteeMemberUpdateGlobalParametersOperation,
    CommitteeMemberUpdateOperation,
};
use protocol::auth::vote::{VoteIdType, VoteType};

use crate::account::AccountObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    to_chain_parameters, ChainOperationFee,
};
use crate::global::GlobalPropertyObject;
use crate::governance::CommitteeMemberObject;
use crate::prelude::ObjectIdType;

crate::chain_op_fee_safe!(CommitteeMemberCreateOperation, 29, protocol::ops::governance::CommitteeMemberCreateFeeParams);

crate::chain_op_fee_safe!(CommitteeMemberUpdateOperation, 30, protocol::ops::governance::CommitteeMemberUpdateFeeParams);

crate::chain_op_fee_safe!(CommitteeMemberUpdateGlobalParametersOperation, 31, protocol::ops::governance::CommitteeMemberUpdateGlobalParametersFeeParams);

/// The `OperationEvaluator` of `committee_member_create_evaluator`.
pub struct CommitteeMemberCreateEvaluator;

impl OperationEvaluator for CommitteeMemberCreateEvaluator {
    fn operation_type(&self) -> u64 {
        29 // committee_member_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CommitteeMemberCreate(op) = op else {
            return Err(ChainError::Chain(
                "committee_member_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let member = db.get::<AccountObject>(op.committee_member_account.to_object_id())?;
        if !member.is_lifetime_member() {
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
            vote_id = VoteIdType::with_type(VoteType::Committee, global.next_available_vote_id);
            global.next_available_vote_id += 1;
        })?;
        let account = op.committee_member_account;
        let url = op.url.clone();
        let id = db.create::<CommitteeMemberObject, _>(|object| {
            object.committee_member_account = account;
            object.vote_id = vote_id;
            object.url = url;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `committee_member_update_evaluator`.
pub struct CommitteeMemberUpdateEvaluator;

impl OperationEvaluator for CommitteeMemberUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        30 // committee_member_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CommitteeMemberUpdate(op) = op else {
            return Err(ChainError::Chain(
                "committee_member_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let id = op.committee_member.to_object_id();
        if db.get::<CommitteeMemberObject>(id)?.committee_member_account
            != op.committee_member_account
        {
            return Err(ChainError::assert("committee member account mismatch"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        if let Some(new_url) = &op.new_url {
            let new_url = new_url.clone();
            db.modify::<CommitteeMemberObject, _>(id, |object| {
                object.url = new_url;
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of
/// `committee_member_update_global_parameters_evaluator`.
pub struct CommitteeMemberUpdateGlobalParametersEvaluator;

impl OperationEvaluator for CommitteeMemberUpdateGlobalParametersEvaluator {
    fn operation_type(&self) -> u64 {
        31 // committee_member_update_global_parameters
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CommitteeMemberUpdateGlobalParameters(op) = op else {
            return Err(ChainError::Chain(
                "committee_member_update_global_parameters evaluator got another operation"
                    .to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        if !eval_state.is_proposed_trx {
            return Err(ChainError::assert(
                "a global parameters update must be in a proposal",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let parameters = to_chain_parameters(&op.new_parameters);
        let global_id = GlobalPropertyObject::default().base.id;
        db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            global.pending_parameters = Some(parameters);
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
                object.name = "alice".to_string();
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
    fn create_registers_a_committee_member_with_a_new_vote_id() {
        let (mut db, alice) = fixture();
        let op = CommitteeMemberCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            committee_member_account: alice,
            url: "https://example.org".to_string(),
        };
        let mut state = eval_state();
        let result = CommitteeMemberCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CommitteeMemberCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let member = db.get::<CommitteeMemberObject>(id).unwrap();
        assert_eq!(member.committee_member_account, alice);
        assert_eq!(member.vote_id, VoteIdType::with_type(VoteType::Committee, 0));
        assert_eq!(db.get_global_properties().next_available_vote_id, 1);
    }

    #[test]
    fn create_requires_a_lifetime_member() {
        let (mut db, alice) = fixture();
        db.modify::<AccountObject, _>(alice.to_object_id(), |account| {
            account.membership_expiration_date = TimePointSec::new(0);
        })
        .unwrap();
        let op = CommitteeMemberCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            committee_member_account: alice,
            url: String::new(),
        };
        let mut state = eval_state();
        assert!(matches!(
            CommitteeMemberCreateEvaluator.evaluate(
                &mut db,
                &mut state,
                &Operation::CommitteeMemberCreate(op),
                true
            ),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn update_changes_the_url_and_checks_the_account() {
        let (mut db, alice) = fixture();
        let id = db
            .create::<CommitteeMemberObject, _>(|object| {
                object.committee_member_account = alice;
                object.url = "old".to_string();
            })
            .unwrap();
        let member_id = protocol::types::ids::CommitteeMemberId::from_object_id(id).unwrap();
        let op = CommitteeMemberUpdateOperation {
            fee: Asset::new(0, AssetId::default()),
            committee_member: member_id,
            committee_member_account: alice,
            new_url: Some("new".to_string()),
        };
        let mut state = eval_state();
        CommitteeMemberUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CommitteeMemberUpdate(op.clone()), true)
            .unwrap();
        assert_eq!(db.get::<CommitteeMemberObject>(id).unwrap().url, "new");

        // A different account is rejected.
        let mut other = op;
        other.committee_member_account = AccountId::new(9).unwrap();
        assert!(CommitteeMemberUpdateEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::CommitteeMemberUpdate(other),
                true
            )
            .is_err());
    }

    #[test]
    fn global_parameters_update_requires_a_proposal() {
        let (mut db, alice) = fixture();
        let op = CommitteeMemberUpdateGlobalParametersOperation {
            fee: Asset::new(0, AssetId::default()),
            new_parameters: Default::default(),
        };
        let mut state = eval_state();
        assert!(matches!(
            CommitteeMemberUpdateGlobalParametersEvaluator.evaluate(
                &mut db,
                &mut state,
                &Operation::CommitteeMemberUpdateGlobalParameters(op.clone()),
                true
            ),
            Err(ChainError::Chain(_))
        ));

        let mut proposed = eval_state();
        proposed.is_proposed_trx = true;
        CommitteeMemberUpdateGlobalParametersEvaluator
            .evaluate(
                &mut db,
                &mut proposed,
                &Operation::CommitteeMemberUpdateGlobalParameters(op),
                true,
            )
            .unwrap();
        assert!(db.get_global_properties().pending_parameters.is_some());
    }
}
