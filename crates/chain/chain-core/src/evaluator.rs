//! The generic evaluator machinery, port of `libraries/chain/evaluator.cpp`
//! and `libraries/chain/include/graphene/chain/evaluator.hpp`.
//!
//! The C++ `generic_evaluator` keeps the fee state of one operation between
//! `evaluate` (validation) and `apply`. Here that state is [`FeeState`], a
//! value that the evaluator's `evaluate` builds and passes along; the
//! functions below are the C++ member functions, one per method.
//!
//! The `evaluator<T>` template adds the fixed sequence around a concrete
//! evaluator, which each operation evaluator spells out in its own
//! `OperationEvaluator::evaluate`:
//!
//! 1. `prepare_fee(op.fee_payer(), op.fee)`,
//! 2. unless `skip_fee_schedule_check`, compare `core_fee_paid` with the fee
//!    schedule's price of the operation,
//! 3. `do_evaluate(op)`,
//! 4. on apply: `convert_fee()`, `pay_fee()`, `do_apply(op)`, then debit
//!    `fee_from_account` from the fee payer.
//!
//! Deliberate differences: exceptions become [`ChainError`] values; the C++
//! caches raw pointers to objects, while this port stores object ids and
//! looks the objects up again (the object database may reallocate).

use protocol::asset::asset::Asset;
use protocol::asset::fee_schedule::FeeSchedule;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

use crate::account::{AccountObject, AccountStatisticsObject};
use crate::asset::{AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::db_init::TransactionEvaluationState;
use crate::db_market::is_authorized_asset;
use crate::fba::{FbaAccumulatorObject, FbaAccumulatorSlot};
use crate::helpers::ShareType;

/// The members of `generic_evaluator` that live between `evaluate` and
/// `apply`.
#[derive(Clone, Debug)]
pub struct FeeState {
    /// `fee_from_account`.
    pub fee_from_account: Asset,
    /// `core_fee_paid`.
    pub core_fee_paid: ShareType,
    /// `fee_paying_account`.
    pub fee_paying_account: AccountId,
    /// `fee_asset`.
    pub fee_asset_id: AssetId,
    /// `fee_asset_dyn_data`.
    pub fee_asset_dynamic_id: ObjectIdType,
}

/// `generic_evaluator::prepare_fee(account_id, fee)`.
///
/// It checks that the fee is not negative, that the payer may transact the fee
/// asset, and, for a non-CORE fee, that the fee pool of the asset can cover
/// the CORE value of the fee.
pub fn prepare_fee(
    db: &Database,
    account_id: AccountId,
    fee: Asset,
) -> Result<FeeState, ChainError> {
    if fee.amount.get() < 0 {
        return Err(ChainError::assert("fee must not be negative"));
    }
    let fee_paying_account = db.get::<AccountObject>(account_id.to_object_id())?.clone();
    let fee_asset = db.get::<AssetObject>(fee.asset_id.to_object_id())?.clone();
    let fee_asset_dynamic_id = fee_asset.dynamic_asset_data_id.to_object_id();
    let fee_asset_dynamic = db.get::<AssetDynamicDataObject>(fee_asset_dynamic_id)?.clone();

    if !is_authorized_asset(db, &fee_paying_account, &fee_asset) {
        return Err(ChainError::Chain(format!(
            "Account {account_id} '{}' attempted to pay fee by using asset {} '{}', \
             which is unauthorized due to whitelist / blacklist",
            fee_paying_account.name,
            fee_asset.base.id,
            fee_asset.symbol
        )));
    }

    let core_fee_paid = if fee.asset_id == AssetId::default() {
        fee.amount.get()
    } else {
        let fee_from_pool = crate::db_market::multiply_assets(&fee, &fee_asset.options.core_exchange_rate)?;
        if fee_from_pool.asset_id != AssetId::default() {
            return Err(ChainError::assert(
                "fee asset core exchange rate does not convert to CORE",
            ));
        }
        if fee_from_pool.amount.get() > fee_asset_dynamic.fee_pool {
            return Err(ChainError::Chain(format!(
                "Fee pool balance of '{}' is less than the {} required to convert {}",
                fee_asset.symbol, fee_from_pool.amount.get(), fee.amount.get()
            )));
        }
        fee_from_pool.amount.get()
    };

    Ok(FeeState {
        fee_from_account: fee,
        core_fee_paid,
        fee_paying_account: account_id,
        fee_asset_id: fee.asset_id,
        fee_asset_dynamic_id,
    })
}

/// The `evaluator<T>::evaluate` fee check: compare the paid CORE fee with the
/// fee schedule's price of `op`, unless the evaluation state skips it.
///
/// `required` is only called when the check runs, as the C++ only calls
/// `calculate_fee_for_operation` then.
pub fn check_fee(
    eval_state: &TransactionEvaluationState<'_>,
    core_fee_paid: ShareType,
    required: impl FnOnce() -> Result<ShareType, ChainError>,
) -> Result<(), ChainError> {
    if eval_state.skip_fee_schedule_check {
        return Ok(());
    }
    let required = required()?;
    if core_fee_paid < required {
        return Err(ChainError::Graphene(
            chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::INSUFFICIENT_FEE,
                format!("Insufficient Fee Paid: {core_fee_paid} < {required}"),
            ),
        ));
    }
    Ok(())
}

/// The fee parameters of an operation whose type is not an `OperationFee`.
///
/// `OperationFee` lives in the protocol crate and is implemented for the whole
/// operation union there; since chain-core may not add impls to a foreign
/// trait for foreign types, this local trait names the same data for the
/// operations that chain-core evaluates.
pub trait ChainOperationFee {
    /// The operation's `fee_params_t`, one alternative of the protocol fee
    /// parameter union.
    type Params: protocol::asset::fee_schedule::FeeParam;

    /// `operation::tag<Operation>::value`.
    const OPERATION_TAG: u64;

    /// The operation's own `calculate_fee(params)`, returning the plain value.
    fn calculate(&self, params: &Self::Params)
        -> Result<ShareType, fc_base::exception::Exception>;

    /// The C++ `fee_helper<Operation>::cget(parameters)`: the fee parameter
    /// that [`Self::calculate`] uses.
    ///
    /// The default is the schedule's alternative of this operation, or the
    /// default parameter when the schedule lacks it (the C++
    /// `fee_helper` usually asserts instead, but an operation that the
    /// schedule does not mention never reaches a real chain). `fee_helper`
    /// specializations override this, as `ticket_create` and `ticket_update`
    /// do: their C++ `cget` ignores the schedule.
    fn cget(schedule: &FeeSchedule) -> Self::Params {
        schedule.get::<Self::Params>().cloned().unwrap_or_default()
    }

    /// The C++ `calc_fee_visitor` for this operation: the fee computed from
    /// the schedule, including the special cases that read more than one
    /// alternative (`asset_create` and `htlc_create`).
    fn calculate_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, fc_base::exception::Exception> {
        let params = Self::cget(schedule);
        self.calculate(&params)
    }
}

/// `generic_evaluator::calculate_fee_for_operation(op)` for a
/// [`ChainOperationFee`] operation.
///
/// It repeats `FeeSchedule::calculate_fee`'s scaling.
pub fn calculate_fee_for_operation<Op: ChainOperationFee>(
    db: &Database,
    op: &Op,
) -> Result<ShareType, ChainError> {
    use protocol::types::config::{HUNDRED_PERCENT, MAX_SHARE_SUPPLY};

    let schedule = db.current_fee_schedule();
    let fee = op
        .calculate_with_schedule(schedule)
        .map_err(ChainError::Exception)?;
    let mut required_fee =
        u64::try_from(fee).map_err(|_| ChainError::assert("required fee is negative"))?;
    if schedule.scale != HUNDRED_PERCENT as u32 {
        let scaled = (required_fee as u128) * schedule.scale as u128 / HUNDRED_PERCENT as u128;
        if scaled > MAX_SHARE_SUPPLY as u128 {
            return Err(ChainError::assert(
                "Required fee after scaling would exceed maximum possible supply",
            ));
        }
        required_fee = scaled as u64;
    }
    Ok(required_fee as ShareType)
}

/// Shift `account_create_operation`'s `basic_fee` in the fee schedule.
///
/// The C++ scales the registration fee in two places:
///
/// - `account_create_evaluator::do_apply` shifts it left by
///   `account_fee_scale_bitshifts` whenever `accounts_registered_this_interval`
///   reaches a multiple of `accounts_per_fee_scale`;
/// - `perform_chain_maintenance` shifts it back right by
///   `(bitshifts * (registered / per_scale)) & 63`.
///
/// A left shift whose count is 64 or more is undefined in C++ (the maintenance
/// masks to 63, the evaluator does not); `wrapping_shl` reproduces the x86
/// result deterministically, and the right shift is only ever called with a
/// masked count.
pub fn shift_account_create_basic_fee(schedule: &mut FeeSchedule, shift: u32, left: bool) {
    use protocol::asset::fee_schedule::FeeParameters;

    let mut parameters = std::collections::BTreeSet::new();
    for parameter in schedule.parameters.iter().cloned() {
        let parameter = match parameter {
            FeeParameters::AccountCreate(mut params) => {
                params.basic_fee = if left {
                    params.basic_fee.wrapping_shl(shift)
                } else {
                    params.basic_fee >> (shift & 63)
                };
                FeeParameters::AccountCreate(params)
            }
            other => other,
        };
        parameters.insert(parameter);
    }
    schedule.parameters = parameters;
}

/// `generic_evaluator::convert_fee()`: move the fee out of the asset's fee
/// pool into its accumulated fees.
pub fn convert_fee(db: &mut Database, state: &FeeState) -> Result<(), ChainError> {
    if state.fee_asset_id != AssetId::default() {
        let fee = state.fee_from_account;
        let core = state.core_fee_paid;
        db.modify::<AssetDynamicDataObject, _>(state.fee_asset_dynamic_id, |dynamic| {
            dynamic.accumulated_fees += fee.amount.get();
            dynamic.fee_pool -= core;
        })?;
    }
    Ok(())
}

/// `generic_evaluator::pay_fee()`: route the fee to the payer's statistics.
pub fn pay_fee(
    db: &mut Database,
    fee_paying_account: AccountId,
    core_fee_paid: ShareType,
) -> Result<(), ChainError> {
    let stats_id = db.get_account_stats_by_owner(fee_paying_account).base.id;
    let threshold = db
        .get_global_properties()
        .parameters
        .cashback_vesting_threshold
        .get();
    db.modify::<AccountStatisticsObject, _>(stats_id, |statistics| {
        statistics.pay_fee(core_fee_paid, threshold);
    })?;
    Ok(())
}

/// `generic_evaluator::pay_fba_fee(fba_id)`: route the fee to the FBA
/// accumulator when it is configured, else pay it normally.
pub fn pay_fba_fee(
    db: &mut Database,
    state: &FeeState,
    slot: FbaAccumulatorSlot,
) -> Result<(), ChainError> {
    let fba_id = chain_types::impl_ids::FbaAccumulatorId::new(slot as u64)
        .expect("an FBA slot fits an object id")
        .to_object_id();
    let fba = db.get::<FbaAccumulatorObject>(fba_id)?.clone();
    if !fba.is_configured(db) {
        return pay_fee(db, state.fee_paying_account, state.core_fee_paid);
    }
    let core_fee_paid = state.core_fee_paid;
    db.modify::<FbaAccumulatorObject, _>(fba_id, |accumulator| {
        accumulator.accumulated_fba_fees += core_fee_paid;
    })?;
    Ok(())
}

/// Convert the compatibility `Asset` of the auth operations to the protocol
/// one. They are separate ports of the same C++ struct, so the wire form
/// round-trips.
pub fn convert_asset(
    asset: &protocol::auth::compat::Asset,
) -> Result<Asset, ChainError> {
    let bytes = fc_io::raw::pack(asset)?;
    Ok(fc_io::raw::unpack(&bytes)?)
}

/// `generic_evaluator::db_adjust_balance(fee_payer, fee_from_account)`.
pub fn db_adjust_balance(
    db: &mut Database,
    fee_payer: AccountId,
    fee_from_account: Asset,
) -> Result<(), ChainError> {
    db.adjust_balance(fee_payer, fee_from_account)
}

/// Convert the operation's `chain_parameters` (the temporary port in
/// `protocol::ops::chain_parameters`) to the one the database stores
/// (`protocol::chain_params::chain_parameters`).
///
/// The two are separate ports of the same C++ struct with the same fields;
/// this copies them one by one. `current_fees` is an `Option` in the
/// operation's port (the C++ `shared_ptr`) and owned in the database's.
pub fn to_chain_parameters(
    parameters: &protocol::ops::chain_parameters::ChainParameters,
) -> protocol::chain_params::chain_parameters::ChainParameters {
    use protocol::chain_params::chain_parameters as target;

    let ext = &parameters.extensions.value;
    let extensions = protocol::asset::ext::Extension {
        value: target::ChainParametersExt {
            updatable_htlc_options: ext.updatable_htlc_options.map(|options| target::HtlcOptions {
                max_timeout_secs: options.max_timeout_secs,
                max_preimage_size: options.max_preimage_size,
            }),
            custom_authority_options: ext.custom_authority_options.map(|options| {
                target::CustomAuthorityOptions {
                    max_custom_authority_lifetime_seconds:
                        options.max_custom_authority_lifetime_seconds,
                    max_custom_authorities_per_account:
                        options.max_custom_authorities_per_account,
                    max_custom_authorities_per_account_op:
                        options.max_custom_authorities_per_account_op,
                    max_custom_authority_restrictions:
                        options.max_custom_authority_restrictions,
                }
            }),
            market_fee_network_percent: ext.market_fee_network_percent,
            maker_fee_discount_percent: ext.maker_fee_discount_percent,
        },
    };

    target::ChainParameters {
        current_fees: parameters.current_fees.clone().unwrap_or_default(),
        block_interval: parameters.block_interval,
        maintenance_interval: parameters.maintenance_interval,
        maintenance_skip_slots: parameters.maintenance_skip_slots,
        committee_proposal_review_period: parameters.committee_proposal_review_period,
        maximum_transaction_size: parameters.maximum_transaction_size,
        maximum_block_size: parameters.maximum_block_size,
        maximum_time_until_expiration: parameters.maximum_time_until_expiration,
        maximum_proposal_lifetime: parameters.maximum_proposal_lifetime,
        maximum_asset_whitelist_authorities: parameters.maximum_asset_whitelist_authorities,
        maximum_asset_feed_publishers: parameters.maximum_asset_feed_publishers,
        maximum_witness_count: parameters.maximum_witness_count,
        maximum_committee_count: parameters.maximum_committee_count,
        maximum_authority_membership: parameters.maximum_authority_membership,
        reserve_percent_of_fee: parameters.reserve_percent_of_fee,
        network_percent_of_fee: parameters.network_percent_of_fee,
        lifetime_referrer_percent_of_fee: parameters.lifetime_referrer_percent_of_fee,
        cashback_vesting_period_seconds: parameters.cashback_vesting_period_seconds,
        cashback_vesting_threshold: parameters.cashback_vesting_threshold.get().into(),
        count_non_member_votes: parameters.count_non_member_votes,
        allow_non_member_whitelists: parameters.allow_non_member_whitelists,
        witness_pay_per_block: parameters.witness_pay_per_block.get().into(),
        witness_pay_vesting_seconds: parameters.witness_pay_vesting_seconds,
        worker_budget_per_day: parameters.worker_budget_per_day.get().into(),
        max_predicate_opcode: parameters.max_predicate_opcode,
        fee_liquidation_threshold: parameters.fee_liquidation_threshold.get().into(),
        accounts_per_fee_scale: parameters.accounts_per_fee_scale,
        account_fee_scale_bitshifts: parameters.account_fee_scale_bitshifts,
        max_authority_depth: parameters.max_authority_depth,
        extensions,
    }
}

/// `evaluator<T>::apply`'s last step: debit the fee from the payer.
pub fn debit_fee(
    db: &mut Database,
    fee_payer: AccountId,
    state: &FeeState,
) -> Result<(), ChainError> {
    db_adjust_balance(
        db,
        fee_payer,
        state
            .fee_from_account
            .checked_neg()
            .map_err(ChainError::Exception)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::asset::AssetDynamicDataObject;
    use crate::helpers::TimePointSec;

    fn account(db: &mut Database, name: &str) -> AccountId {
        let id = db
            .create::<AccountObject, _>(|object| object.name = name.to_string())
            .unwrap();
        let account_id = AccountId::from_object_id(id).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
            statistics.name = name.to_string();
        })
        .unwrap();
        let statistics_id = chain_types::impl_ids::AccountStatisticsId::new(account_id.instance)
            .unwrap();
        db.modify::<AccountObject, _>(id, |object| {
            object.statistics = statistics_id;
        })
        .unwrap();
        account_id
    }

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<crate::global::GlobalPropertyObject, _>(|_| {})
            .unwrap();
        db.create::<crate::global::DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(100);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let alice = account(&mut db, "alice");
        (db, alice)
    }

    #[test]
    fn a_core_fee_is_paid_in_full() {
        let (mut db, alice) = fixture();
        let state = prepare_fee(&db, alice, Asset::new(50, AssetId::default())).unwrap();
        assert_eq!(state.core_fee_paid, 50);
        pay_fee(&mut db, alice, state.core_fee_paid).unwrap();
        let stats = db.get_account_stats_by_owner(alice);
        assert_eq!(stats.pending_vested_fees, 50);
    }

    #[test]
    fn a_negative_fee_is_rejected() {
        let (db, alice) = fixture();
        assert!(matches!(
            prepare_fee(&db, alice, Asset::new(-1, AssetId::default())),
            Err(ChainError::Chain(message)) if message.contains("fee must not be negative")
        ));
    }

    #[test]
    fn the_fee_schedule_parameter_is_used() {
        use protocol::asset::fee_schedule::FeeParameters;
        use protocol::ops::transfer::{TransferFeeParams, TransferOperation};

        let (mut db, _alice) = fixture();
        db.modify::<crate::global::GlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 0, 0).unwrap(),
            |global| {
                global.parameters.current_fees.parameters.insert(
                    FeeParameters::Transfer(TransferFeeParams {
                        fee: 123,
                        price_per_kbyte: 0,
                    }),
                );
            },
        )
        .unwrap();
        // The operation's default parameter would charge 20 BTS; the
        // schedule's parameter is what the C++ uses.
        assert_eq!(
            calculate_fee_for_operation(&db, &TransferOperation::default()).unwrap(),
            123
        );

        // The schedule's scale applies on top: 123 * 50% = 61.5, truncated.
        db.modify::<crate::global::GlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 0, 0).unwrap(),
            |global| global.parameters.current_fees.scale = 5_000,
        )
        .unwrap();
        assert_eq!(
            calculate_fee_for_operation(&db, &TransferOperation::default()).unwrap(),
            61
        );
    }

    #[test]
    fn a_non_core_fee_is_converted_through_the_pool() {
        let (mut db, alice) = fixture();
        let dynamic = db.create::<AssetDynamicDataObject, _>(|data| {
            data.fee_pool = 1_000;
        }).unwrap();
        let usd = db.create::<AssetObject, _>(|asset| {
            asset.symbol = "USD".to_string();
            asset.dynamic_asset_data_id =
                chain_types::impl_ids::AssetDynamicDataId::from_object_id(dynamic).unwrap();
        }).unwrap();
        let usd_id = AssetId::from_object_id(usd).unwrap();
        db.modify::<AssetObject, _>(usd, |asset| {
            asset.options.core_exchange_rate = protocol::asset::asset::Price::new(
                Asset::new(2, AssetId::default()),
                Asset::new(1, usd_id),
            );
        }).unwrap();

        let stored = db.get::<AssetObject>(usd).unwrap();
        assert_eq!(stored.options.core_exchange_rate, protocol::asset::asset::Price::new(
            Asset::new(2, AssetId::default()),
            Asset::new(1, usd_id),
        ));
        let state = prepare_fee(&db, alice, Asset::new(10, usd_id)).unwrap();
        assert_eq!(state.core_fee_paid, 20);
        convert_fee(&mut db, &state).unwrap();
        assert_eq!(db.get::<AssetDynamicDataObject>(dynamic).unwrap().accumulated_fees, 10);
        assert_eq!(db.get::<AssetDynamicDataObject>(dynamic).unwrap().fee_pool, 980);
    }

    #[test]
    fn an_unconfigured_fba_pays_the_fee_normally() {
        let (mut db, alice) = fixture();
        db.create::<FbaAccumulatorObject, _>(|_| {}).unwrap();
        let state = prepare_fee(&db, alice, Asset::new(30, AssetId::default())).unwrap();
        pay_fba_fee(&mut db, &state, FbaAccumulatorSlot::TransferToBlind).unwrap();
        assert_eq!(db.get_account_stats_by_owner(alice).pending_vested_fees, 30);
    }
}
