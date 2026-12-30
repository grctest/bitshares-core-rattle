//! Custom authority evaluators, port of
//! `libraries/chain/custom_authority_evaluator.cpp`.

use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::auth::custom_authority::{
    CustomAuthorityCreateOperation, CustomAuthorityDeleteOperation, CustomAuthorityUpdateOperation,
    Restriction,
};

use crate::account::AccountObject;
use crate::custom_authority::CustomAuthorityIndex;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::hardfork::{
    hardfork_bsip_40_time, hardfork_core_1604_time, hardfork_core_2103_time,
    hardfork_core_2351_time, hardfork_core_2362_time, hardfork_core_2595_time,
    hardfork_core_2604_time, hardfork_liquidity_pool_time,
};
use crate::helpers::TimePointSec;
use crate::vesting::seconds_between;
use crate::restriction_predicate::get_operation_predicate;

crate::chain_op_fee_result!(CustomAuthorityCreateOperation, 54, protocol::auth::custom_authority::CustomAuthorityFeeParams);

crate::chain_op_fee_result!(CustomAuthorityUpdateOperation, 55, protocol::auth::custom_authority::CustomAuthorityFeeParams);

crate::chain_op_fee_value!(CustomAuthorityDeleteOperation, 56, protocol::auth::custom_authority::CustomAuthorityDeleteFeeParams);

/// `hardfork_visitor(now).visit(tag)`: whether an operation type is enabled.
///
/// Operation types before `custom_authority_create` are always enabled; the
/// later ones wait for their hardfork (see `hardfork_visitor.hpp`).
pub fn is_operation_forked_in(now: TimePointSec, tag: u64) -> bool {
    const FIRST_UNFORKED: u64 = 54; // custom_authority_create
    if tag < FIRST_UNFORKED {
        return true;
    }
    match tag {
        54..=56 => now >= hardfork_bsip_40_time(),
        77 => now >= hardfork_core_1604_time(),
        57 | 58 => now >= hardfork_core_2103_time(),
        59..=63 => now >= hardfork_liquidity_pool_time(),
        64..=68 => now >= hardfork_core_2351_time(),
        69..=74 => now >= hardfork_core_2362_time(),
        76 => now >= hardfork_core_2595_time(),
        75 => now >= hardfork_core_2604_time(),
        _ => false,
    }
}

/// The `OperationEvaluator` of `custom_authority_create_evaluator`.
pub struct CustomAuthorityCreateEvaluator;

impl OperationEvaluator for CustomAuthorityCreateEvaluator {
    fn operation_type(&self) -> u64 {
        54 // custom_authority_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CustomAuthorityCreate(op) = op else {
            return Err(ChainError::Chain(
                "custom_authority_create evaluator got another operation".to_string(),
            ));
        };
        // `custom_authority_create_operation::validate()` ends with
        // `get_restriction_predicate(restrictions, operation_type)`. The
        // protocol crate cannot run it because the operation field tables are
        // in this crate, so it is done here, before anything is evaluated.
        let _ = crate::restriction_predicate::get_operation_predicate(
            crate::restriction_predicate::convert_restrictions(&op.restrictions)?,
            op.operation_type.0,
        )?;
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        if !(now >= hardfork_bsip_40_time()) {
            return Err(ChainError::assert(
                "Custom active authorities are not yet enabled",
            ));
        }
        db.get::<AccountObject>(op.account.to_object_id())?;
        let config = db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .custom_authority_options
            .ok_or_else(|| {
                ChainError::assert("Cannot use custom authorities yet: global configuration not set")
            })?;
        if !(op.valid_to > now) {
            return Err(ChainError::assert(
                "Custom authority expiration must be in the future",
            ));
        }
        if !((seconds_between(op.valid_to, now) as u64)
            <= u64::from(config.max_custom_authority_lifetime_seconds))
        {
            return Err(ChainError::assert(
                "Custom authority lifetime exceeds maximum limit",
            ));
        }
        if !is_operation_forked_in(now, op.operation_type.0) {
            return Err(ChainError::assert(
                "Cannot create custom authority for operation which is not valid yet",
            ));
        }
        let restriction_count = Restriction::restriction_count_of(&op.restrictions);
        if !(restriction_count <= config.max_custom_authority_restrictions as usize) {
            return Err(ChainError::assert(
                "Custom authority has more than the maximum number of restrictions",
            ));
        }
        for (account, _) in op.auth.account_auths.iter() {
            db.get::<AccountObject>(account.to_object_id())?;
        }

        let index = db.get_index_type::<CustomAuthorityIndex>()?;
        let for_account = index
            .indices()
            .by_account_custom
            .iter()
            .filter(|((account, _, _, _), _)| *account == op.account)
            .count();
        if !(for_account < config.max_custom_authorities_per_account as usize) {
            return Err(ChainError::assert(
                "Cannot create custom authority: account already has maximum number",
            ));
        }
        let for_account_op = index
            .indices()
            .by_account_custom
            .iter()
            .filter(|((account, tag, _, _), _)| {
                *account == op.account
                    && *tag == crate::helpers::UnsignedIntValue::new(op.operation_type.0)
            })
            .count();
        if !(for_account_op < config.max_custom_authorities_per_account_op as usize) {
            return Err(ChainError::assert(
                "Cannot create custom authority: account already has maximum number for this operation type",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let account = op.account;
        let enabled = op.enabled;
        let valid_from = op.valid_from;
        let valid_to = op.valid_to;
        let operation_type = crate::helpers::UnsignedIntValue::new(op.operation_type.0);
        let auth = op.auth.clone();
        let restrictions = op.restrictions.clone();
        let id = db.create::<crate::custom_authority::CustomAuthorityObject, _>(|object| {
            object.account = account;
            object.enabled = enabled;
            object.valid_from = valid_from;
            object.valid_to = valid_to;
            object.operation_type = operation_type;
            object.auth = auth;
            for restriction in restrictions {
                let counter = object.restriction_counter;
                object.restrictions.insert(counter, restriction);
                object.restriction_counter = counter.wrapping_add(1);
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(id))
    }
}

/// The `OperationEvaluator` of `custom_authority_update_evaluator`.
pub struct CustomAuthorityUpdateEvaluator;

impl OperationEvaluator for CustomAuthorityUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        55 // custom_authority_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CustomAuthorityUpdate(op) = op else {
            return Err(ChainError::Chain(
                "custom_authority_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let now = db.head_block_time();
        let authority_id = op.authority_to_update.to_object_id();
        let old_object = db
            .get::<crate::custom_authority::CustomAuthorityObject>(authority_id)?
            .clone();
        if old_object.account != op.account {
            return Err(ChainError::assert(
                "Cannot update a different account's custom authority",
            ));
        }
        if let Some(new_enabled) = op.new_enabled {
            if new_enabled == old_object.enabled {
                return Err(ChainError::assert(
                    "Custom authority update specifies an enabled flag, but flag is not changed",
                ));
            }
        }
        let config = db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .custom_authority_options
            .ok_or_else(|| {
                ChainError::assert("Cannot use custom authorities yet: global configuration not set")
            })?;
        let mut valid_from = old_object.valid_from;
        let mut valid_to = old_object.valid_to;
        if let Some(new_valid_from) = op.new_valid_from {
            if new_valid_from == old_object.valid_from {
                return Err(ChainError::assert(
                    "Custom authority update specifies a new valid from date, but date is not changed",
                ));
            }
            valid_from = new_valid_from;
        }
        if let Some(new_valid_to) = op.new_valid_to {
            if new_valid_to == old_object.valid_to {
                return Err(ChainError::assert(
                    "Custom authority update specifies a new valid to date, but date is not changed",
                ));
            }
            if !(new_valid_to > now) {
                return Err(ChainError::assert(
                    "Custom authority expiration must be in the future",
                ));
            }
            if !((seconds_between(new_valid_to, now) as u64)
                <= u64::from(config.max_custom_authority_lifetime_seconds))
            {
                return Err(ChainError::assert(
                    "Custom authority lifetime exceeds maximum limit",
                ));
            }
            valid_to = new_valid_to;
        }
        if !(valid_from < valid_to) {
            return Err(ChainError::assert(
                "Custom authority validity begin date must be before expiration date",
            ));
        }
        if let Some(new_auth) = &op.new_auth {
            if *new_auth == old_object.auth {
                return Err(ChainError::assert(
                    "Custom authority update specifies a new authentication authority, but authority is not changed",
                ));
            }
            for (account, _) in new_auth.account_auths.iter() {
                db.get::<AccountObject>(account.to_object_id())?;
            }
        }
        for id in op.restrictions_to_remove.iter() {
            if old_object.restrictions.get(id).is_none() {
                return Err(ChainError::assert(format!(
                    "Cannot remove restriction ID {id}: ID not found"
                )));
            }
        }
        if !op.restrictions_to_add.is_empty() {
            if let Some(last) = old_object.restrictions.keys().last() {
                if !(*last < old_object.restriction_counter) {
                    return Err(ChainError::assert(
                        "LOGIC ERROR: Restriction counter overlaps restrictions. Please report this error.",
                    ));
                }
            }
            if !(u64::from(old_object.restriction_counter)
                + op.restrictions_to_add.len() as u64
                > u64::from(old_object.restriction_counter))
            {
                return Err(ChainError::assert(
                    "Unable to add restrictions: causes wraparound of restriction IDs",
                ));
            }
        }

        // Add up the restriction counts for all old restrictions not being
        // removed, and all new ones.
        let mut restriction_count = 0usize;
        for (id, restriction) in old_object.restrictions.iter() {
            if !op.restrictions_to_remove.contains(id) {
                restriction_count =
                    restriction_count.wrapping_add(restriction.restriction_count());
            }
        }
        restriction_count = restriction_count.wrapping_add(Restriction::restriction_count_of(
            &op.restrictions_to_add,
        ));
        if !(restriction_count <= config.max_custom_authority_restrictions as usize) {
            return Err(ChainError::assert(
                "Cannot update custom authority: updated authority would exceed the maximum number of restrictions",
            ));
        }

        get_operation_predicate(
            crate::restriction_predicate::convert_restrictions(&op.restrictions_to_add)?,
            old_object.operation_type.0,
        )?;

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.modify::<crate::custom_authority::CustomAuthorityObject, _>(
            authority_id,
            |object| {
                if let Some(new_enabled) = op.new_enabled {
                    object.enabled = new_enabled;
                }
                if let Some(new_valid_from) = op.new_valid_from {
                    object.valid_from = new_valid_from;
                }
                if let Some(new_valid_to) = op.new_valid_to {
                    object.valid_to = new_valid_to;
                }
                if let Some(new_auth) = &op.new_auth {
                    object.auth = new_auth.clone();
                }
                for id in op.restrictions_to_remove.iter() {
                    object.restrictions.remove(id);
                }
                for restriction in op.restrictions_to_add.iter() {
                    let counter = object.restriction_counter;
                    object.restrictions.insert(counter, restriction.clone());
                    object.restriction_counter = counter.wrapping_add(1);
                }
                // The restrictions may have changed, so the cached predicate
                // no longer applies.
                object.get_predicate().clear();
            },
        )?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `custom_authority_delete_evaluator`.
pub struct CustomAuthorityDeleteEvaluator;

impl OperationEvaluator for CustomAuthorityDeleteEvaluator {
    fn operation_type(&self) -> u64 {
        56 // custom_authority_delete
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::CustomAuthorityDelete(op) = op else {
            return Err(ChainError::Chain(
                "custom_authority_delete evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let authority_id = op.authority_to_delete.to_object_id();
        let old_object =
            db.get::<crate::custom_authority::CustomAuthorityObject>(authority_id)?;
        if old_object.account != op.account {
            return Err(ChainError::assert(
                "Cannot delete a different account's custom authority",
            ));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        db.remove(authority_id)?;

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
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId};

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|global| {
            global.parameters.extensions.value.custom_authority_options = Some(
                protocol::chain_params::chain_parameters::CustomAuthorityOptions::default(),
            );
        })
        .unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            // After every hardfork of the evaluator wave.
            dynamic.time = TimePointSec::new(1_893_456_001);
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
    fn create_then_delete_a_custom_authority() {
        let (mut db, alice) = fixture();
        let create = CustomAuthorityCreateOperation {
            fee: Default::default(),
            account: alice,
            enabled: true,
            valid_from: TimePointSec::new(0),
            valid_to: TimePointSec::new(1_894_320_001),
            operation_type: fc_io::varint::UnsignedInt(0),
            auth: Default::default(),
            restrictions: vec![],
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = CustomAuthorityCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CustomAuthorityCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };
        let delete = CustomAuthorityDeleteOperation {
            fee: Default::default(),
            account: alice,
            authority_to_delete: protocol::types::ids::CustomAuthorityId::from_object_id(id)
                .unwrap(),
            extensions: Default::default(),
        };
        let mut state = eval_state();
        CustomAuthorityDeleteEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::CustomAuthorityDelete(delete),
                true,
            )
            .unwrap();
        assert!(db.find_object(id).is_none());
    }

    #[test]
    fn create_requires_the_bsip_40_hardfork() {
        let (mut db, alice) = fixture();
        db.modify::<DynamicGlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 1, 0).unwrap(),
            |dynamic| dynamic.time = TimePointSec::new(1),
        )
        .unwrap();
        let create = CustomAuthorityCreateOperation {
            fee: Default::default(),
            account: alice,
            enabled: true,
            valid_from: TimePointSec::new(0),
            valid_to: TimePointSec::new(1_894_320_001),
            operation_type: fc_io::varint::UnsignedInt(0),
            auth: Default::default(),
            restrictions: vec![],
            extensions: Default::default(),
        };
        let mut state = eval_state();
        assert!(CustomAuthorityCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CustomAuthorityCreate(create), true)
            .is_err());
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;
    use protocol::auth::custom_authority::{
        FunctionType, RestrictionArgument,
    };
    use crate::account::AccountObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::helpers::TimePointSec;
    use crate::prelude::FlatSet;
    use protocol::types::ids::AccountId;

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|global| {
            global.parameters.extensions.value.custom_authority_options = Some(
                protocol::chain_params::chain_parameters::CustomAuthorityOptions::default(),
            );
        })
        .unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_893_456_001);
        })
        .unwrap();
        db.create::<crate::asset::AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<crate::asset::AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<AccountObject, _>(|object| object.name = "alice".to_string())
            .unwrap();
        let account_id = AccountId::from_object_id(account).unwrap();
        db.create::<crate::account::AccountStatisticsObject, _>(|statistics| {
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
    fn update_adds_a_restriction_and_increments_the_counter() {
        let (mut db, alice) = fixture();
        let first = Restriction::new(
            fc_io::varint::UnsignedInt(1),
            FunctionType::Eq,
            RestrictionArgument::Account(alice),
        );
        let create = CustomAuthorityCreateOperation {
            fee: Default::default(),
            account: alice,
            enabled: true,
            valid_from: TimePointSec::new(0),
            valid_to: TimePointSec::new(1_894_320_001),
            operation_type: fc_io::varint::UnsignedInt(0),
            auth: Default::default(),
            restrictions: vec![first],
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let OperationResult::ObjectId(id) = CustomAuthorityCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CustomAuthorityCreate(create), true)
            .unwrap()
        else {
            panic!("expected an object id");
        };

        let second = Restriction::new(
            fc_io::varint::UnsignedInt(1),
            FunctionType::Ne,
            RestrictionArgument::Account(alice),
        );
        let update = CustomAuthorityUpdateOperation {
            fee: Default::default(),
            account: alice,
            authority_to_update: protocol::types::ids::CustomAuthorityId::from_object_id(id)
                .unwrap(),
            new_enabled: Some(false),
            new_valid_from: None,
            new_valid_to: None,
            new_auth: None,
            restrictions_to_remove: FlatSet::new(),
            restrictions_to_add: vec![second],
            extensions: Default::default(),
        };
        let mut state = eval_state();
        CustomAuthorityUpdateEvaluator
            .evaluate(&mut db, &mut state, &Operation::CustomAuthorityUpdate(update), true)
            .unwrap();
        let object = db.get::<crate::custom_authority::CustomAuthorityObject>(id).unwrap();
        assert!(!object.enabled);
        assert_eq!(object.restriction_counter, 2);
        assert_eq!(object.restrictions.as_slice().len(), 2);
    }
}
