//! `database::init_genesis`, ported from `libraries/chain/db_genesis.cpp`.
//!
//! [`init_genesis`] applies a [`GenesisState`] to an empty [`Database`]: it
//! creates the fixed accounts and the core asset, reserves the special
//! account/asset/witness ids, installs the global properties, applies the
//! genesis operations (initial accounts, witnesses, committee members,
//! workers), tallies supplies and debts, and finally writes the witness
//! schedule and the FBA accumulators.
//!
//! The C++ is a member of `database`; here it is a free function over the
//! database, because `chain-genesis` sits above `chain-core` and the database
//! type lives there.
//!
//! # Deliberate differences
//!
//! - The undo database is re-enabled even when the state is rejected; the
//!   C++ leaves it disabled after an exception (`FC_CAPTURE_AND_RETHROW`).
//! - [`AppliedGenesis`] reports the created ids and counts, which the C++
//!   discards (it keeps pointers to a few singletons instead).
//! - The `debug_dump()` call at the end is a debug-only no-op in the C++ and
//!   is not ported.
//! - `fc::elog` of an imbalanced asset is folded into the returned
//!   [`ChainError`], which carries the same numbers.

use std::collections::BTreeMap;

use fc_base::safe::Safe;
use fc_base::time::TimePointSec as FcTimePointSec;

use chain_core::account::{
    AccountBalanceObject, AccountIndex, AccountObject, AccountStatisticsObject,
};
use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetIndex, AssetObject};
use chain_core::balance::BalanceObject;
use chain_core::database::{ChainError, Database};
use chain_core::db_init::TransactionEvaluationState;
use chain_core::fba::FbaAccumulatorObject;
use chain_core::global::{ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject};
use chain_core::governance::{WitnessObject, WitnessScheduleObject};
use chain_core::history::BlockSummaryObject;
use chain_core::market::CallOrderObject;
use chain_core::vesting::LinearVestingPolicy;
use chain_core::helpers::Uint128;
use chain_core::prelude::{Index, ObjectIdType};
use chain_types::impl_ids::{
    AccountStatisticsId, AssetBitassetDataId, AssetDynamicDataId, GlobalPropertyId,
    WitnessScheduleId,
};

use protocol::asset::asset::{Asset, Price};
use protocol::auth::account::{AccountCreateOperation, AccountUpgradeOperation};
use protocol::auth::authority::Authority;
use protocol::auth::compat::PublicKey;
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::Operation;
use protocol::ops::governance::{
    CommitteeMemberCreateOperation, VestingBalanceWorkerInitializer, WitnessCreateOperation,
    WorkerCreateOperation, WorkerInitializer,
};
use protocol::types::config::{
    COMMITTEE_ACCOUNT, DEFAULT_MAINTENANCE_COLLATERAL_RATIO, DEFAULT_MINIMUM_FEEDS,
    DEFAULT_NETWORK_PERCENT_OF_FEE, HUNDRED_PERCENT, MAX_SHARE_SUPPLY, NULL_ACCOUNT,
    PROXY_TO_SELF_ACCOUNT, RELAXED_COMMITTEE_ACCOUNT, TEMP_ACCOUNT, WITNESS_ACCOUNT,
};
use protocol::types::hash_types::ShareType;
use protocol::types::ids::{AccountId, AssetId, CommitteeMemberId, WitnessId};
use protocol::types::permissions::{
    IssuerPermissions, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
    DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
};

use crate::genesis_state::{GenesisState, InitialAccount};

/// The C++ `time_point_sec::maximum()`.
pub fn maximum_time() -> TimePointSec {
    TimePointSec::from(FcTimePointSec::maximum())
}

/// A `time_point_sec` from seconds.
pub fn time(seconds: u32) -> TimePointSec {
    TimePointSec::new(seconds)
}

fn share(value: i64) -> ShareType {
    Safe::new(value)
}

fn account_id(id: ObjectIdType) -> Result<AccountId, ChainError> {
    Ok(AccountId::from_object_id(id)?)
}

/// The object/authority key type for a genesis-state key.
fn to_compat_key(key: protocol::types::public_key::PublicKeyType) -> PublicKey {
    PublicKey::from_base58(&key.to_base58()).expect("a valid public key round-trips")
}

/// The C++ `authority(threshold, key, weight)`.
pub fn key_authority(threshold: u32, key: PublicKey, weight: u16) -> Authority {
    let mut authority = Authority::with_threshold(threshold);
    authority.add_key_authority(key, weight);
    authority
}

/// The ids and counts that [`init_genesis`] produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppliedGenesis {
    /// The `committee-account` id (`1.2.0`).
    pub committee_account: AccountId,
    /// The `witness-account` id (`1.2.1`).
    pub witness_account: AccountId,
    /// The core asset id (`1.3.0`).
    pub core_asset: AssetId,
    /// The accounts of `initial_accounts`, in order.
    pub initial_accounts: Vec<AccountId>,
    /// The assets of `initial_assets`, in order (the core asset is separate).
    pub initial_assets: Vec<AssetId>,
    /// The witnesses of `initial_witness_candidates`, in order.
    pub initial_witnesses: Vec<WitnessId>,
    /// The committee members of `initial_committee_candidates`, in order.
    pub initial_committee_members: Vec<CommitteeMemberId>,
    /// The active witness set, `1..=initial_active_witnesses`.
    pub active_witnesses: Vec<WitnessId>,
}

/// `database::init_genesis(genesis_state)`: apply a genesis state to an
/// empty database.
///
/// The database must be fresh: no object may have been created yet. The
/// function does not open a data directory; the fixture pushes blocks in
/// memory, and `Database::open` can be used around it when a data directory is
/// wanted.
///
/// The C++ disables the undo database for the duration; this does too, and
/// re-enables it even when the state is rejected.
pub fn init_genesis(
    db: &mut Database,
    state: &GenesisState,
) -> Result<AppliedGenesis, ChainError> {
    state.validate().map_err(ChainError::Exception)?;
    db.undo_db.disable();
    let result = init_genesis_inner(db, state);
    db.undo_db.enable();
    result
}

fn init_genesis_inner(
    db: &mut Database,
    state: &GenesisState,
) -> Result<AppliedGenesis, ChainError> {
    let creation_time = state.initial_timestamp;
    db.current_block_time = creation_time;
    db.current_block_num = 0;

    if db
        .find_object(GlobalPropertyId::default().to_object_id())
        .is_some()
    {
        return Err(ChainError::Chain(
            "genesis can only be applied to an empty database".to_string(),
        ));
    }

    let mut applied = AppliedGenesis::default();

    // Create blockchain accounts.
    db.create::<AccountBalanceObject, _>(|balance| {
        balance.balance = MAX_SHARE_SUPPLY;
    })?;
    applied.committee_account = create_genesis_account(
        db,
        "committee-account",
        1,
        1,
        COMMITTEE_ACCOUNT,
        DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
        (HUNDRED_PERCENT - DEFAULT_NETWORK_PERCENT_OF_FEE) as u16,
        MAX_SHARE_SUPPLY,
        creation_time,
    )?;
    assert_eq!(applied.committee_account, COMMITTEE_ACCOUNT);
    applied.witness_account = create_genesis_account(
        db,
        "witness-account",
        1,
        1,
        WITNESS_ACCOUNT,
        DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
        (HUNDRED_PERCENT - DEFAULT_NETWORK_PERCENT_OF_FEE) as u16,
        0,
        creation_time,
    )?;
    assert_eq!(applied.witness_account, WITNESS_ACCOUNT);
    create_genesis_account(
        db,
        "relaxed-committee-account",
        1,
        1,
        RELAXED_COMMITTEE_ACCOUNT,
        DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
        (HUNDRED_PERCENT - DEFAULT_NETWORK_PERCENT_OF_FEE) as u16,
        0,
        creation_time,
    )?;
    create_genesis_account(
        db,
        "null-account",
        1,
        1,
        NULL_ACCOUNT,
        0,
        HUNDRED_PERCENT as u16,
        0,
        creation_time,
    )?;
    create_genesis_account(
        db,
        "temp-account",
        0,
        0,
        TEMP_ACCOUNT,
        DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
        (HUNDRED_PERCENT - DEFAULT_NETWORK_PERCENT_OF_FEE) as u16,
        0,
        creation_time,
    )?;
    create_genesis_account(
        db,
        "proxy-to-self",
        1,
        1,
        NULL_ACCOUNT,
        0,
        HUNDRED_PERCENT as u16,
        0,
        creation_time,
    )?;

    // Create more special accounts and remove them, reserving the ids.
    loop {
        let next = db.get_index_type::<AccountIndex>()?.get_next_id().instance();
        if next >= u64::from(state.immutable_parameters.num_special_accounts) {
            break;
        }
        let id = account_id(
            ObjectIdType::new(1, 2, next)
                .expect("a special account id fits"),
        )?;
        let created = create_genesis_account(
            db,
            &format!("special-account-{next}"),
            1,
            1,
            id,
            DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
            (HUNDRED_PERCENT - DEFAULT_NETWORK_PERCENT_OF_FEE) as u16,
            0,
            creation_time,
        )?;
        assert_eq!(created, id);
        let statistics = db.get::<AccountObject>(created.to_object_id())?.statistics;
        db.remove(statistics.to_object_id())?;
        db.remove(created.to_object_id())?;
    }

    // Create the core asset.
    let core_dynamic_id = db.create::<AssetDynamicDataObject, _>(|dynamic| {
        dynamic.current_supply = MAX_SHARE_SUPPLY;
    })?;
    let core_asset_id = db.create::<AssetObject, _>(|asset| {
        asset.symbol = "BTS".to_string();
        asset.options.max_supply = state.max_core_supply;
        asset.precision = 5;
        asset.options.flags = 0;
        asset.options.issuer_permissions = 0;
        asset.issuer = NULL_ACCOUNT;
        asset.options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::default()),
            Asset::new(1, AssetId::default()),
        );
        asset.dynamic_asset_data_id =
            AssetDynamicDataId::from_object_id(core_dynamic_id).expect("a 2.3 id");
        asset.creation_block_num = 0;
        asset.creation_time = creation_time;
    })?;
    applied.core_asset = AssetId::from_object_id(core_asset_id)?;
    assert_eq!(applied.core_asset, AssetId::default());
    assert_eq!(core_dynamic_id, AssetDynamicDataId::default().to_object_id());
    if db.get_balance(COMMITTEE_ACCOUNT, AssetId::default())?
        != Asset::new(MAX_SHARE_SUPPLY, AssetId::default())
    {
        return Err(ChainError::assert(
            "the committee account does not hold the genesis core supply",
        ));
    }

    // Create more special assets and remove them, reserving the ids.
    loop {
        let next = db.get_index_type::<AssetIndex>()?.get_next_id().instance();
        if next >= u64::from(state.immutable_parameters.num_special_assets) {
            break;
        }
        let dynamic_id = db.create::<AssetDynamicDataObject, _>(|dynamic| {
            dynamic.current_supply = 0;
        })?;
        let id = AssetId::from_object_id(
            ObjectIdType::new(1, 3, next).expect("a special asset id fits"),
        )?;
        let asset_id = db.create::<AssetObject, _>(|asset| {
            asset.symbol = format!("SPECIAL{next}");
            asset.options.max_supply = share(0);
            asset.precision = 5;
            asset.options.flags = 0;
            asset.options.issuer_permissions = 0;
            asset.issuer = NULL_ACCOUNT;
            asset.options.core_exchange_rate = Price::new(
                Asset::new(1, AssetId::default()),
                Asset::new(1, AssetId::default()),
            );
            asset.dynamic_asset_data_id =
                AssetDynamicDataId::from_object_id(dynamic_id).expect("a 2.3 id");
            asset.creation_block_num = 0;
            asset.creation_time = creation_time;
        })?;
        assert_eq!(AssetId::from_object_id(asset_id)?, id);
        db.remove(dynamic_id)?;
        db.remove(asset_id)?;
    }

    let chain_id = state.compute_chain_id();

    // Create the global properties.
    db.create::<GlobalPropertyObject, _>(|global| {
        global.parameters = state.initial_parameters.clone();
        // Zero fees while initializing, so that the genesis operations need
        // not pay them. They are restored below.
        global.parameters.get_mutable_fees().zero_all_fees();
    })?;
    db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
        dynamic.time = state.initial_timestamp;
        dynamic.dynamic_flags = 0;
        dynamic.witness_budget = 0;
        dynamic.recent_slots_filled = Uint128::new(u128::MAX);
    })?;
    db.create::<ChainPropertyObject, _>(|property| {
        property.chain_id = chain_id;
        property.immutable_parameters = state.immutable_parameters;
    })?;

    // 65,537 block summaries: `i <= 0x10000`.
    for _ in 0..=0x1_0000u32 {
        db.create::<BlockSummaryObject, _>(|_| {})?;
    }

    let mut eval_state = TransactionEvaluationState::new();

    // Create the initial accounts.
    for initial in &state.initial_accounts {
        let op = initial_account_operation(initial);
        let result = db.apply_operation(&mut eval_state, &Operation::AccountCreate(op), false)?;
        let OperationResult::ObjectId(id) = result else {
            return Err(ChainError::Chain(
                "account_create did not return an object id".to_string(),
            ));
        };
        let id = account_id(id)?;
        applied.initial_accounts.push(id);
        if initial.is_lifetime_member {
            let op = AccountUpgradeOperation {
                account_to_upgrade: id,
                upgrade_to_lifetime_member: true,
                ..AccountUpgradeOperation::default()
            };
            db.apply_operation(&mut eval_state, &Operation::AccountUpgrade(op), false)?;
        }
    }

    // Supplies and debts tallied while creating the initial assets.
    let mut total_supplies: BTreeMap<AssetId, i64> = BTreeMap::new();
    let mut total_debts: BTreeMap<AssetId, i64> = BTreeMap::new();

    for initial in &state.initial_assets {
        let new_asset_id = AssetId::from_object_id(db.get_index_type::<AssetIndex>()?.get_next_id())?;
        total_supplies.insert(new_asset_id, 0);

        let mut bitasset_data_id = None;
        if initial.is_bitasset {
            total_debts.insert(new_asset_id, 0);
            let mut holder_number = 0;
            for collateral in &initial.collateral_records {
                let name = format!("{}-collateral-holder-{holder_number}", initial.symbol).to_lowercase();
                let mut op = AccountCreateOperation {
                    name,
                    registrar: TEMP_ACCOUNT,
                    ..AccountCreateOperation::default()
                };
                op.owner = Authority::with_threshold(1);
                op.owner.add_address_authority(collateral.owner, 1);
                op.active = op.owner.clone();
                let result =
                    db.apply_operation(&mut eval_state, &Operation::AccountCreate(op), false)?;
                let OperationResult::ObjectId(owner_id) = result else {
                    return Err(ChainError::Chain(
                        "collateral holder creation did not return an object id".to_string(),
                    ));
                };
                let owner_id = account_id(owner_id)?;
                let stats_id = db.get::<AccountObject>(owner_id.to_object_id())?.statistics;
                db.modify::<AccountStatisticsObject, _>(stats_id.to_object_id(), |statistics| {
                    statistics.total_core_in_orders = collateral.collateral.get();
                })?;
                db.create::<CallOrderObject, _>(|order| {
                    order.borrower = owner_id;
                    order.collateral = collateral.collateral.get();
                    order.debt = collateral.debt.get();
                    order.call_price = Price::call_price(
                        &Asset::new(collateral.debt.get(), new_asset_id),
                        &Asset::new(collateral.collateral.get(), AssetId::default()),
                        DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16,
                    );
                })?;
                *total_supplies.entry(AssetId::default()).or_insert(0) += collateral.collateral.get();
                *total_debts.entry(new_asset_id).or_insert(0) += collateral.debt.get();
                holder_number += 1;
            }

            bitasset_data_id = Some(AssetBitassetDataId::from_object_id(
                db.create::<AssetBitassetDataObject, _>(|data| {
                    data.options.short_backing_asset = AssetId::default();
                    data.options.minimum_feeds = DEFAULT_MINIMUM_FEEDS as u8;
                    data.asset_id = new_asset_id;
                })?,
            )?);
        }

        let dynamic_id = AssetDynamicDataId::from_object_id(
            db.create::<AssetDynamicDataObject, _>(|dynamic| {
                dynamic.accumulated_fees = initial.accumulated_fees.get();
            })?,
        )?;
        *total_supplies.entry(new_asset_id).or_insert(0) += initial.accumulated_fees.get();

        let issuer = account_by_name(db, &initial.issuer_name)?;
        let is_bitasset = initial.is_bitasset;
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = initial.symbol.clone();
            asset.options.description = initial.description.clone();
            asset.precision = initial.precision;
            asset.issuer = issuer;
            asset.options.max_supply = initial.max_supply;
            // Every initial asset is witness-fed, bitasset or not.
            asset.options.flags = IssuerPermissions::WITNESS_FED_ASSET;
            asset.options.issuer_permissions = if is_bitasset {
                ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK
            } else {
                DEFAULT_UIA_ASSET_ISSUER_PERMISSION
            };
            asset.dynamic_asset_data_id = dynamic_id;
            asset.bitasset_data_id = bitasset_data_id;
            asset.creation_block_num = 0;
            asset.creation_time = creation_time;
        })?;
        applied.initial_assets.push(new_asset_id);
    }

    // Create the initial balances.
    for handout in &state.initial_balances {
        let asset_id = asset_by_symbol(db, &handout.asset_symbol)?;
        db.create::<BalanceObject, _>(|balance| {
            balance.balance = Asset::new(handout.amount.get(), asset_id);
            balance.owner = handout.owner;
        })?;
        *total_supplies.entry(asset_id).or_insert(0) += handout.amount.get();
    }

    // Create the initial vesting balances.
    for vest in &state.initial_vesting_balances {
        let asset_id = asset_by_symbol(db, &vest.asset_symbol)?;
        db.create::<BalanceObject, _>(|balance| {
            balance.owner = vest.owner;
            balance.balance = Asset::new(vest.amount.get(), asset_id);
            balance.vesting_policy = Some(LinearVestingPolicy {
                begin_timestamp: vest.begin_timestamp,
                vesting_cliff_seconds: 0,
                vesting_duration_seconds: vest.vesting_duration_seconds,
                begin_balance: vest.begin_balance.get(),
            });
        })?;
        *total_supplies.entry(asset_id).or_insert(0) += vest.amount.get();
    }

    // Core supply fix-up, exactly like the C++.
    let core = AssetId::default();
    if total_supplies.get(&core).copied().unwrap_or(0) > 0 {
        let committee_balance = db.get_balance(COMMITTEE_ACCOUNT, core)?;
        db.adjust_balance(COMMITTEE_ACCOUNT, Asset::new(-committee_balance.amount.get(), core))?;
    } else {
        total_supplies.insert(core, MAX_SHARE_SUPPLY);
    }

    // Check that every bitasset's supply covers its debt.
    for (asset_id, debt) in &total_debts {
        let supply = total_supplies.get(asset_id).copied().unwrap_or(0);
        if supply != *debt {
            return Err(ChainError::assert(format!(
                "Genesis for asset {asset_id} is not balanced: debt {debt}, supply {supply}"
            )));
        }
    }

    // Save the tallied supplies.
    for (asset_id, supply) in &total_supplies {
        let dynamic_id = db
            .get::<AssetObject>(asset_id.to_object_id())?
            .dynamic_asset_data_id;
        db.modify::<AssetDynamicDataObject, _>(dynamic_id.to_object_id(), |dynamic| {
            dynamic.current_supply = *supply;
        })?;
    }

    // Reserve the null witness id.
    let null_witness = db.create::<WitnessObject, _>(|_| {})?;
    if WitnessId::from_object_id(null_witness)? != WitnessId::default() {
        return Err(ChainError::assert("the null witness is not 1.6.0"));
    }
    db.remove(null_witness)?;

    // Create the initial witnesses.
    for witness in &state.initial_witness_candidates {
        let op = WitnessCreateOperation {
            witness_account: account_by_name(db, &witness.owner_name)?,
            block_signing_key: to_compat_key(witness.block_signing_key),
            ..WitnessCreateOperation::default()
        };
        let result = db.apply_operation(&mut eval_state, &Operation::WitnessCreate(op), false)?;
        let OperationResult::ObjectId(id) = result else {
            return Err(ChainError::Chain(
                "witness_create did not return an object id".to_string(),
            ));
        };
        applied.initial_witnesses.push(WitnessId::from_object_id(id)?);
    }

    // Create the initial committee members.
    for member in &state.initial_committee_candidates {
        let op = CommitteeMemberCreateOperation {
            committee_member_account: account_by_name(db, &member.owner_name)?,
            ..CommitteeMemberCreateOperation::default()
        };
        let result =
            db.apply_operation(&mut eval_state, &Operation::CommitteeMemberCreate(op), false)?;
        let OperationResult::ObjectId(id) = result else {
            return Err(ChainError::Chain(
                "committee_member_create did not return an object id".to_string(),
            ));
        };
        applied
            .initial_committee_members
            .push(CommitteeMemberId::from_object_id(id)?);
    }

    // Create the initial workers.
    for worker in &state.initial_worker_candidates {
        let op = WorkerCreateOperation {
            owner: account_by_name(db, &worker.owner_name)?,
            work_begin_date: state.initial_timestamp,
            work_end_date: maximum_time(),
            daily_pay: worker.daily_pay,
            name: format!("Genesis-Worker-{}", worker.owner_name),
            initializer: WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
                pay_vesting_period_days: 0,
            }),
            ..WorkerCreateOperation::default()
        };
        db.apply_operation(&mut eval_state, &Operation::WorkerCreate(op), false)?;
    }

    // Set the active witnesses.
    let global_id = GlobalPropertyId::default().to_object_id();
    for i in 1..=state.initial_active_witnesses {
        let witness = WitnessId::new(i)?;
        applied.active_witnesses.push(witness);
        db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            global.active_witnesses.insert(witness);
        })?;
    }

    // Enable fees.
    let fees = state.initial_parameters.get_current_fees().clone();
    db.modify::<GlobalPropertyObject, _>(global_id, |global| {
        *global.parameters.get_mutable_fees() = fees.clone();
    })?;

    // Create the witness scheduler.
    let schedule_id = db.create::<WitnessScheduleObject, _>(|schedule| {
        schedule.current_shuffled_witnesses = applied.active_witnesses.clone();
    })?;
    assert_eq!(schedule_id, WitnessScheduleId::default().to_object_id());

    // Create the FBA counters, in id order. The C++ checks the next id after
    // each one; the ids are consecutive from 0, so the last one plus one is
    // the same check.
    let mut next_fba = 0;
    for slot in [
        chain_core::fba::FbaAccumulatorSlot::TransferToBlind,
        chain_core::fba::FbaAccumulatorSlot::BlindTransfer,
        chain_core::fba::FbaAccumulatorSlot::TransferFromBlind,
    ] {
        let id = db.create::<FbaAccumulatorObject, _>(|accumulator| {
            accumulator.accumulated_fba_fees = 0;
        })?;
        if id.instance() != u64::from(slot as u8) {
            return Err(ChainError::assert(format!(
                "FBA accumulator {slot:?} has id {id}, not its slot"
            )));
        }
        next_fba = id.instance() + 1;
    }
    if next_fba != u64::from(chain_core::fba::FbaAccumulatorSlot::Count as u8) {
        return Err(ChainError::assert("unexpected number of FBA accumulators"));
    }

    Ok(applied)
}

/// Create one of the fixed genesis accounts and its statistics object.
#[allow(clippy::too_many_arguments)]
fn create_genesis_account(
    db: &mut Database,
    name: &str,
    owner_threshold: u32,
    active_threshold: u32,
    registrar: AccountId,
    network_fee_percentage: u16,
    lifetime_referrer_fee_percentage: u16,
    core_in_balance: i64,
    creation_time: TimePointSec,
) -> Result<AccountId, ChainError> {
    let membership_expiration_date = maximum_time();
    let name_owned = name.to_string();
    let id = db.create::<AccountObject, _>(|account| {
        account.membership_expiration_date = membership_expiration_date;
        account.network_fee_percentage = network_fee_percentage;
        account.lifetime_referrer_fee_percentage = lifetime_referrer_fee_percentage;
        account.owner = Authority::with_threshold(owner_threshold);
        account.active = Authority::with_threshold(active_threshold);
        account.name = name_owned.clone();
        account.registrar = registrar;
        account.referrer = registrar;
        account.lifetime_referrer = registrar;
        account.creation_block_num = 0;
        account.creation_time = creation_time;
    })?;
    let typed = account_id(id)?;
    let stats = db.create::<AccountStatisticsObject, _>(|statistics| {
        statistics.owner = typed;
        statistics.name = name.to_string();
        statistics.core_in_balance = core_in_balance;
    })?;
    let stats = AccountStatisticsId::from_object_id(stats)?;
    db.modify::<AccountObject, _>(id, |account| {
        account.statistics = stats;
    })?;
    Ok(typed)
}

fn initial_account_operation(initial: &InitialAccount) -> AccountCreateOperation {
    let mut op = AccountCreateOperation {
        name: initial.name.clone(),
        registrar: TEMP_ACCOUNT,
        ..AccountCreateOperation::default()
    };
    let owner_key = to_compat_key(initial.owner_key);
    op.owner = key_authority(1, owner_key, 1);
    if initial.active_key == initial.owner_key {
        op.active = op.owner.clone();
        op.options.memo_key = owner_key;
    } else {
        let active_key = to_compat_key(initial.active_key);
        op.active = key_authority(1, active_key, 1);
        op.options.memo_key = active_key;
    }
    op.options.voting_account = PROXY_TO_SELF_ACCOUNT;
    op
}

/// Look an account up by name, with the C++ assertion message.
pub fn account_by_name(db: &Database, name: &str) -> Result<AccountId, ChainError> {
    let index = db.get_index_type::<AccountIndex>()?;
    match index.indices().by_name.find(&name.to_string()) {
        Some(id) => Ok(AccountId::from_object_id(*id)?),
        None => Err(ChainError::assert(format!(
            "Unable to find account '{name}'. Did you forget to add a record for it to initial_accounts?"
        ))),
    }
}

/// Look an asset up by symbol, with the C++ assertion message.
pub fn asset_by_symbol(db: &Database, symbol: &str) -> Result<AssetId, ChainError> {
    let index = db.get_index_type::<AssetIndex>()?;
    match index.indices().by_symbol.find(&symbol.to_string()) {
        Some(id) => Ok(AssetId::from_object_id(*id)?),
        None => Err(ChainError::assert(format!(
            "Unable to find asset '{symbol}'. Did you forget to add a record for it to initial_assets?"
        ))),
    }
}
