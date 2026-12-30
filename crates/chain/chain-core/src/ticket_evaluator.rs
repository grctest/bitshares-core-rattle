//! Ticket evaluators, port of `libraries/chain/ticket_evaluator.cpp`.
//!
//! The C++ evaluator keeps a pointer to the ticket between `do_evaluate` and
//! `do_apply`; the object database may reallocate, so this port keeps the
//! ticket's object id and looks it up again.

use protocol::core::base::{GenericOperationResult, OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::misc::{TicketCreateOperation, TicketUpdateOperation};
use protocol::types::object_id::ObjectIdType;

use crate::account::AccountStatisticsObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::{
    hardfork_core_2103_time, hardfork_core_2262_time,
};
use crate::ticket::{TicketObject, TicketType, TicketVersion};

// `fee_helper<ticket_create_operation>::cget` and its update counterpart
// ignore the schedule and always return a default parameter, so these are
// written out instead of using `chain_op_fee_safe`.
impl ChainOperationFee for TicketCreateOperation {
    type Params = protocol::ops::misc::TicketCreateFeeParams;
    const OPERATION_TAG: u64 = 57;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params).map(|fee| fee.get())
    }

    fn cget(_schedule: &protocol::asset::fee_schedule::FeeSchedule) -> Self::Params {
        Self::Params::default()
    }
}

impl ChainOperationFee for TicketUpdateOperation {
    type Params = protocol::ops::misc::TicketUpdateFeeParams;
    const OPERATION_TAG: u64 = 58;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params).map(|fee| fee.get())
    }

    fn cget(_schedule: &protocol::asset::fee_schedule::FeeSchedule) -> Self::Params {
        Self::Params::default()
    }
}

/// The `OperationEvaluator` of `ticket_create_evaluator`.
pub struct TicketCreateEvaluator;

impl OperationEvaluator for TicketCreateEvaluator {
    fn operation_type(&self) -> u64 {
        57 // ticket_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::TicketCreate(op) = op else {
            return Err(ChainError::Chain(
                "ticket_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let block_time = db.head_block_time();
        if block_time < hardfork_core_2103_time() {
            return Err(ChainError::assert("Not allowed until hardfork 2103"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        let version = if maint_time > hardfork_core_2262_time() {
            TicketVersion::V2
        } else {
            TicketVersion::V1
        };

        db.adjust_balance(
            op.account,
            op.amount.checked_neg().map_err(ChainError::Exception)?,
        )?;

        let account = op.account;
        let target_type = TicketType::from_u8(op.target_type.0 as u8)
            .ok_or_else(|| ChainError::assert("invalid ticket type"))?;
        let amount = op.amount;
        let id = db.create::<TicketObject, _>(|ticket| {
            ticket.init_new(block_time, account, target_type, &amount, version);
        })?;
        let value = db.get::<TicketObject>(id)?.value;

        let stats_id = db.get_account_stats_by_owner(op.account).base.id;
        let amount = op.amount.amount.get();
        db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
            statistics.total_core_pol += amount;
            statistics.total_pol_value += value;
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `ticket_update_evaluator`.
pub struct TicketUpdateEvaluator;

impl OperationEvaluator for TicketUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        58 // ticket_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::TicketUpdate(op) = op else {
            return Err(ChainError::Chain(
                "ticket_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let ticket_id = op.ticket.to_object_id();
        let ticket = db.get::<TicketObject>(ticket_id)?.clone();
        if ticket.account != op.account {
            return Err(ChainError::assert("Ticket is not owned by the account"));
        }
        if ticket.current_type == TicketType::LockForever {
            return Err(ChainError::assert(
                "Can not to update a ticket that is locked forever",
            ));
        }
        let target_type = TicketType::from_u8(op.target_type.0 as u8)
            .ok_or_else(|| ChainError::assert("invalid ticket type"))?;
        if ticket.target_type.as_u8() as u64 == op.target_type.0 {
            return Err(ChainError::assert("Target type does not change"));
        }
        if let Some(amount) = &op.amount_for_new_target {
            if !(amount
                .checked_le(&ticket.amount)
                .map_err(ChainError::Exception)?)
            {
                return Err(ChainError::assert(
                    "Insufficient amount in ticket to be updated",
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let block_time = db.head_block_time();
        let maint_time = db.get_dynamic_global_properties().next_maintenance_time;
        let version = if maint_time > hardfork_core_2262_time() {
            TicketVersion::V2
        } else {
            TicketVersion::V1
        };

        let mut result = GenericOperationResult::default();

        let old_value = db.get::<TicketObject>(ticket_id)?.value;
        let delta_value: crate::helpers::ShareType;

        let ticket = db.get::<TicketObject>(ticket_id)?.clone();
        if let Some(amount) = &op.amount_for_new_target {
            if !(amount
                .checked_le(&ticket.amount)
                .map_err(ChainError::Exception)?)
            {
                return Err(ChainError::assert(
                    "Insufficient amount in ticket to be updated",
                ));
            }
        }
        let split = match &op.amount_for_new_target {
            Some(amount) => amount
                .checked_lt(&ticket.amount)
                .map_err(ChainError::Exception)?,
            None => false,
        };
        if split {
            // To partially update the ticket, aka splitting.
            let amount = op.amount_for_new_target.expect("split has an amount");
            let new_id = db.create::<TicketObject, _>(|object| {
                object.init_split(block_time, &ticket, target_type, &amount, version);
            })?;
            result.new_objects.insert(new_id);
            db.modify::<TicketObject, _>(ticket_id, |object| {
                object.adjust_amount(
                    &amount.checked_neg().map_err(ChainError::Exception).unwrap(),
                    version,
                );
            })?;
            let new_value = db.get::<TicketObject>(new_id)?.value;
            let old_ticket_value = db.get::<TicketObject>(ticket_id)?.value;
            delta_value = new_value + old_ticket_value - old_value;
        } else {
            // To update the whole ticket.
            db.modify::<TicketObject, _>(ticket_id, |object| {
                object.update_target_type(block_time, target_type, version);
            })?;
            delta_value = db.get::<TicketObject>(ticket_id)?.value - old_value;
        }
        result.updated_objects.insert(ticket_id);

        if delta_value != 0 {
            let stats_id = db.get_account_stats_by_owner(op.account).base.id;
            db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
                statistics.total_pol_value += delta_value;
            })?;
        }

        // Do auto-update now.
        let process_result = db.process_tickets()?;
        for id in process_result.removed_objects.iter() {
            result.removed_objects.insert(*id);
        }
        for id in process_result.updated_objects.iter() {
            result.updated_objects.insert(*id);
        }
        for id in result.new_objects.as_slice().to_vec() {
            result.updated_objects.remove(&id);
        }
        for id in result.removed_objects.as_slice().to_vec() {
            result.updated_objects.remove(&id);
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Generic(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::helpers::TimePointSec;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId, TicketId};

    fn fixture() -> (Database, AccountId) {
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
    fn create_and_update_a_ticket() {
        let (mut db, alice) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = TicketCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            account: alice,
            target_type: fc_io::varint::UnsignedInt(1),
            amount: Asset::new(50, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = TicketCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::TicketCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let ticket = db.get::<TicketObject>(id).unwrap();
        assert_eq!(ticket.target_type, TicketType::Lock180Days);
        // After the core-2262 hardfork the liquid multiplier is zero.
        assert_eq!(ticket.value, 0);

        let update = TicketUpdateOperation {
            fee: Asset::new(0, AssetId::default()),
            ticket: TicketId::from_object_id(id).unwrap(),
            account: alice,
            target_type: fc_io::varint::UnsignedInt(2),
            amount_for_new_target: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        TicketUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::TicketUpdate(update), true)
            .unwrap();
        assert_eq!(
            db.get::<TicketObject>(id).unwrap().target_type,
            TicketType::Lock360Days
        );
    }

    #[test]
    fn update_requires_the_owner_and_a_changed_target() {
        let (mut db, alice) = fixture();
        db.adjust_balance(alice, Asset::new(100, AssetId::default()))
            .unwrap();
        let create = TicketCreateOperation {
            fee: Asset::new(0, AssetId::default()),
            account: alice,
            target_type: fc_io::varint::UnsignedInt(1),
            amount: Asset::new(50, AssetId::default()),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = TicketCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::TicketCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        // Same target type: rejected.
        let update = TicketUpdateOperation {
            fee: Asset::new(0, AssetId::default()),
            ticket: TicketId::from_object_id(id).unwrap(),
            account: alice,
            target_type: fc_io::varint::UnsignedInt(1),
            amount_for_new_target: None,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(TicketUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::TicketUpdate(update), true)
            .is_err());
    }
}
