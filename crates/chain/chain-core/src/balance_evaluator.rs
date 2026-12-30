//! Balance claim evaluator, port of `libraries/chain/balance_evaluator.cpp`.

use protocol::asset::asset::Asset;
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::ops::misc::BalanceClaimOperation;
use protocol::types::address::Address;
use protocol::types::pts_address::PtsAddress;

use crate::balance::BalanceObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::helpers::TimePointSec;
use crate::vesting::seconds_between;
use crate::vesting::VestingPolicyContext;

impl ChainOperationFee for BalanceClaimOperation {
    type Params = protocol::ops::misc::BalanceClaimFeeParams;

    const OPERATION_TAG: u64 = 37;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        self.calculate_fee(params).map(|fee| fee.get())
    }
}

/// The addresses a public key can be under: the plain address, and the PTS
/// addresses of versions 56 and 0 (the compressed and uncompressed forms share
/// a hash here, as in `core/transaction.rs`).
fn key_addresses(key: &protocol::auth::compat::PublicKey) -> Vec<Address> {
    use platform_crypto::ripemd160::Ripemd160;
    use platform_crypto::sha256::Sha256;
    use platform_crypto::sha512::Sha512;

    let mut result = Vec::with_capacity(3);
    result.push(Address::from_hash(Ripemd160::digest(&Sha512::digest(
        &key.key_data,
    ))));
    let hash = Ripemd160::digest(&Sha256::digest(&key.key_data));
    for version in [56u8, 0u8] {
        let pts = PtsAddress::from_hash(version, &hash);
        result.push(Address::from_hash(Ripemd160::digest(&pts.addr)));
    }
    result
}

/// The `OperationEvaluator` of `balance_claim_evaluator`.
pub struct BalanceClaimEvaluator;

impl OperationEvaluator for BalanceClaimEvaluator {
    fn operation_type(&self) -> u64 {
        37 // balance_claim
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::BalanceClaim(op) = op else {
            return Err(ChainError::Chain(
                "balance_claim evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), op.fee)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let balance_id = op.balance_to_claim.to_object_id();
        let balance = db.get::<BalanceObject>(balance_id)?.clone();
        let is_balance_owner = key_addresses(&op.balance_owner_key).contains(&balance.owner);
        if !is_balance_owner {
            return Err(ChainError::Graphene(
                chain_types::exceptions::GrapheneException::new(
                    chain_types::exceptions::BALANCE_CLAIM_OWNER_MISMATCH,
                    format!(
                        "Balance owner key was specified as '{}' but balance's actual owner is '{}'",
                        op.balance_owner_key, balance.owner
                    ),
                ),
            ));
        }
        if op.total_claimed.asset_id != balance.asset_type() {
            return Err(ChainError::assert("claimed asset type mismatch"));
        }
        let head_time = db.head_block_time();
        if balance.is_vesting_balance() {
            let policy = balance
                .vesting_policy
                .as_ref()
                .expect("a vesting balance has a policy");
            if !policy.is_withdraw_allowed(&VestingPolicyContext::new(
                balance.balance,
                head_time,
                op.total_claimed,
            )) {
                return Err(ChainError::Graphene(
                    chain_types::exceptions::GrapheneException::new(
                        chain_types::exceptions::BALANCE_CLAIM_INVALID_CLAIM_AMOUNT,
                        format!(
                            "Attempted to claim {} from a vesting balance with {} available",
                            op.total_claimed.amount.get(),
                            balance.available(head_time).amount.get()
                        ),
                    ),
                ));
            }
            if seconds_between(head_time, balance.last_claim_date) < 86_400 {
                return Err(ChainError::Graphene(
                    chain_types::exceptions::GrapheneException::new(
                        chain_types::exceptions::BALANCE_CLAIM_CLAIMED_TOO_OFTEN,
                        "Genesis vesting balances may not be claimed more than once per day.",
                    ),
                ));
            }
        } else if op.total_claimed != balance.balance {
            return Err(ChainError::assert("claimed amount differs from the balance"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let total_claimed = op.total_claimed;
        if balance.is_vesting_balance() && total_claimed.amount.get() < balance.balance.amount.get()
        {
            db.modify::<BalanceObject, _>(balance_id, |object| {
                let policy = object
                    .vesting_policy
                    .as_mut()
                    .expect("a vesting balance has a policy");
                policy.on_withdraw(&VestingPolicyContext::new(
                    object.balance,
                    head_time,
                    total_claimed,
                ));
                object.balance.amount = fc_base::safe::Safe::new(
                    object.balance.amount.get() - total_claimed.amount.get(),
                );
                object.last_claim_date = head_time;
            })?;
        } else {
            db.remove(balance_id)?;
        }
        db.adjust_balance(op.deposit_to_account, total_claimed)?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The time helper used by the claim interval, kept public for tests.
pub fn one_day() -> TimePointSec {
    TimePointSec::new(86_400)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::vesting::LinearVestingPolicy;
    use protocol::types::ids::{AccountId, AssetId};

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_000_000);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<crate::account::AccountObject, _>(|object| {
                object.name = "alice".to_string()
            })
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
    fn a_plain_balance_is_claimed() {
        let (mut db, alice) = fixture();
        let key = protocol::auth::compat::PublicKey::zero();
        let owner = key_addresses(&key)[0];
        let id = db
            .create::<BalanceObject, _>(|balance| {
                balance.owner = owner;
                balance.balance = Asset::new(100, AssetId::default());
            })
            .unwrap();
        let op = BalanceClaimOperation {
            fee: Asset::new(0, AssetId::default()),
            deposit_to_account: alice,
            balance_to_claim: protocol::types::ids::BalanceId::from_object_id(id).unwrap(),
            balance_owner_key: key,
            total_claimed: Asset::new(100, AssetId::default()),
        };
        let mut state = eval_state();
        BalanceClaimEvaluator
            .evaluate(&mut db, &mut state, &Operation::BalanceClaim(op), true)
            .unwrap();
        assert!(db.find_object(id).is_none());
        assert_eq!(
            db.get_balance(alice, AssetId::default()).unwrap(),
            Asset::new(100, AssetId::default())
        );
    }

    #[test]
    fn a_wrong_owner_key_is_rejected() {
        let (mut db, alice) = fixture();
        let id = db
            .create::<BalanceObject, _>(|balance| {
                balance.owner = Address::from_hash([7; 20]);
                balance.balance = Asset::new(100, AssetId::default());
            })
            .unwrap();
        let op = BalanceClaimOperation {
            fee: Asset::new(0, AssetId::default()),
            deposit_to_account: alice,
            balance_to_claim: protocol::types::ids::BalanceId::from_object_id(id).unwrap(),
            balance_owner_key: protocol::auth::compat::PublicKey::zero(),
            total_claimed: Asset::new(100, AssetId::default()),
        };
        let mut state = eval_state();
        assert!(BalanceClaimEvaluator
            .evaluate(&mut db, &mut state, &Operation::BalanceClaim(op), true)
            .is_err());
    }

    #[test]
    fn a_vesting_balance_keeps_the_unclaimed_part() {
        let (mut db, alice) = fixture();
        let key = protocol::auth::compat::PublicKey::zero();
        let owner = key_addresses(&key)[0];
        let id = db
            .create::<BalanceObject, _>(|balance| {
                balance.owner = owner;
                balance.balance = Asset::new(100, AssetId::default());
                balance.vesting_policy = Some(LinearVestingPolicy {
                    begin_timestamp: TimePointSec::new(0),
                    vesting_cliff_seconds: 0,
                    vesting_duration_seconds: 100,
                    begin_balance: 100,
                });
            })
            .unwrap();
        let op = BalanceClaimOperation {
            fee: Asset::new(0, AssetId::default()),
            deposit_to_account: alice,
            balance_to_claim: protocol::types::ids::BalanceId::from_object_id(id).unwrap(),
            balance_owner_key: key,
            total_claimed: Asset::new(50, AssetId::default()),
        };
        let mut state = eval_state();
        BalanceClaimEvaluator
            .evaluate(&mut db, &mut state, &Operation::BalanceClaim(op), true)
            .unwrap();
        let remaining = db.get::<BalanceObject>(id).unwrap();
        assert_eq!(remaining.balance, Asset::new(50, AssetId::default()));
    }
}
