//! `assert` operation evaluator, port of `libraries/chain/assert_evaluator.cpp`.
//!
//! The operation changes no state; it checks that its predicates hold. A
//! predicate's opcode must be below the chain's `max_predicate_opcode`, and
//! each predicate compares a database object field with a literal:
//!
//! - `account_name_eq_lit`: the account's name,
//! - `asset_symbol_eq_lit`: the asset's symbol,
//! - `block_id`: the id of the block summary at the block number's low bits.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::misc::{AssertOperation, Predicate};
use protocol::types::hash_types::BlockIdType;

use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, debit_fee, pay_fee, prepare_fee, ChainOperationFee,
};
use crate::history::BlockSummaryObject;

crate::chain_op_fee_safe!(AssertOperation, 36, protocol::ops::misc::AssertFeeParams);

/// The C++ `predicate_evaluator` visitor.
fn evaluate_predicate(db: &Database, predicate: &Predicate) -> Result<(), ChainError> {
    match predicate {
        Predicate::AccountNameEqLit(p) => {
            let account = db.get::<crate::account::AccountObject>(p.account_id.to_object_id())?;
            if account.name != p.name {
                return Err(ChainError::assert(format!(
                    "account name mismatch: {} != {}",
                    account.name, p.name
                )));
            }
        }
        Predicate::AssetSymbolEqLit(p) => {
            let asset = db.get::<crate::asset::AssetObject>(p.asset_id.to_object_id())?;
            if asset.symbol != p.symbol {
                return Err(ChainError::assert(format!(
                    "asset symbol mismatch: {} != {}",
                    asset.symbol, p.symbol
                )));
            }
        }
        Predicate::BlockId(p) => {
            let id = BlockIdType::from_bytes(*p.id.data());
            let block_num = protocol::core::block::num_from_id(&id) & 0xffff;
            let summary_id = chain_types::impl_ids::BlockSummaryId::new(u64::from(block_num))
                .expect("a 16-bit block number fits an object id")
                .to_object_id();
            let summary = db.get::<BlockSummaryObject>(summary_id)?;
            if summary.block_id != id {
                return Err(ChainError::assert("block id mismatch"));
            }
        }
    }
    Ok(())
}

/// The `OperationEvaluator` of `assert_evaluator`.
pub struct AssertEvaluator;

impl OperationEvaluator for AssertEvaluator {
    fn operation_type(&self) -> u64 {
        36 // assert
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::Assert(op) = op else {
            return Err(ChainError::Chain(
                "assert evaluator got another operation".to_string(),
            ));
        };

        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let skip = db.get_node_properties().skip_flags;
        if skip & Database::SKIP_ASSERT_EVALUATION == 0 {
            let max_predicate_opcode =
                db.get_global_properties().parameters.max_predicate_opcode;
            for predicate in &op.predicates {
                if predicate.which() >= u64::from(max_predicate_opcode) {
                    return Err(ChainError::assert(format!(
                        "predicate opcode {} is not below the maximum {}",
                        predicate.which(),
                        max_predicate_opcode
                    )));
                }
                evaluate_predicate(db, predicate)?;
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        // convert_fee(), pay_fee(), do_apply() (a no-op), then the fee debit.
        let fee = fee_state.fee_from_account;
        let core = fee_state.core_fee_paid;
        let payer = fee_state.fee_paying_account;
        if fee_state.fee_asset_id != protocol::types::ids::AssetId::default() {
            db.modify::<crate::asset::AssetDynamicDataObject, _>(
                fee_state.fee_asset_dynamic_id,
                |dynamic| {
                    dynamic.accumulated_fees += fee.amount.get();
                    dynamic.fee_pool -= core;
                },
            )?;
        }
        pay_fee(db, payer, core)?;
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
            .create::<crate::account::AccountObject, _>(|object| object.name = "alice".to_string())
            .unwrap();
        let account_id = AccountId::from_object_id(account).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
        })
        .unwrap();
        let stats_id =
            chain_types::impl_ids::AccountStatisticsId::new(account_id.instance).unwrap();
        db.modify::<crate::account::AccountObject, _>(account, |object| {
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
    fn a_matching_account_predicate_passes() {
        let (mut db, alice) = fixture();
        let op = AssertOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            predicates: vec![Predicate::AccountNameEqLit(
                protocol::ops::misc::AccountNameEqLitPredicate {
                    account_id: alice,
                    name: "alice".to_string(),
                },
            )],
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(AssertEvaluator
            .evaluate(&mut db, &mut state, &Operation::Assert(op), true)
            .is_ok());
    }

    #[test]
    fn a_mismatching_account_predicate_is_rejected() {
        let (mut db, alice) = fixture();
        let op = AssertOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            predicates: vec![Predicate::AccountNameEqLit(
                protocol::ops::misc::AccountNameEqLitPredicate {
                    account_id: alice,
                    name: "bob".to_string(),
                },
            )],
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(matches!(
            AssertEvaluator.evaluate(&mut db, &mut state, &Operation::Assert(op), true),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn a_predicate_opcode_above_the_maximum_is_rejected() {
        let (mut db, alice) = fixture();
        db.modify::<GlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 0, 0).unwrap(),
            |global| global.parameters.max_predicate_opcode = 2,
        )
        .unwrap();
        let op = AssertOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            predicates: vec![Predicate::BlockId(Default::default())],
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(matches!(
            AssertEvaluator.evaluate(&mut db, &mut state, &Operation::Assert(op), true),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn the_skip_flag_skips_the_predicates() {
        let (mut db, alice) = fixture();
        db.node_properties().skip_flags = Database::SKIP_ASSERT_EVALUATION;
        let op = AssertOperation {
            fee: Asset::new(0, AssetId::default()),
            fee_paying_account: alice,
            predicates: vec![Predicate::AccountNameEqLit(
                protocol::ops::misc::AccountNameEqLitPredicate {
                    account_id: alice,
                    name: "bob".to_string(),
                },
            )],
            ..Default::default()
        };
        let mut state = eval_state();
        assert!(AssertEvaluator
            .evaluate(&mut db, &mut state, &Operation::Assert(op), true)
            .is_ok());
    }
}
