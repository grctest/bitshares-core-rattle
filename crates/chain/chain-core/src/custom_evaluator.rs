//! The `custom` operation evaluator, port of
//! `libraries/chain/include/graphene/chain/custom_evaluator.hpp`.
//!
//! It only runs the generic fee machinery: the operation's payload is for
//! external consumers of the chain, and the evaluator changes no state.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::transfer::CustomOperation;

use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};

crate::chain_op_fee_safe!(CustomOperation, 35, protocol::ops::transfer::CustomFeeParams);

/// The `OperationEvaluator` of `custom_evaluator`.
pub struct CustomEvaluator;

impl OperationEvaluator for CustomEvaluator {
    fn operation_type(&self) -> u64 {
        35 // custom
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::Custom(op) = op else {
            return Err(ChainError::Chain(
                "custom evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;
        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}
