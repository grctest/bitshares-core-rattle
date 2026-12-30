//! The test genesis: `database_fixture_base::init_genesis` over the
//! production `database::init_genesis`.
//!
//! ## The default test genesis
//!
//! [`default_test_genesis`] is the C++ fixture's genesis state, field for
//! field:
//!
//! - `initial_timestamp` is `GRAPHENE_TESTING_GENESIS_TIMESTAMP`
//!   (1,431,700,000, or the environment override);
//! - 10 active witnesses (`initial_active_witnesses`), or 20 for
//!   `hf_1270_test`; `min_witness_count` and `min_committee_member_count` are
//!   9;
//! - the accounts `init0` .. `init9`, each with the fixture's
//!   `init_account_pub_key`, a lifetime member, a witness candidate and a
//!   committee candidate;
//! - every fee zeroed;
//! - one initial bitasset, `INITMPA`, issued by `committee-account` with
//!   precision 4.
//!
//! ## Applying a genesis state
//!
//! [`apply_genesis`] re-exports the production
//! [`chain_genesis::db_genesis::init_genesis`], the full port of
//! `database::init_genesis` (`libraries/chain/db_genesis.cpp`). It keeps the
//! C++ creation order so the fixed object ids (`1.2.0` committee account,
//! `1.3.0` core asset, `2.0.0` global property, ...) come out the same.
//!
//! ## The chain id
//!
//! The C++ fixture writes the genesis state to `genesis.json` and the
//! application hashes the file text: `genesis.initial_chain_id =
//! sha256(genesis_str)` (`libraries/app/application.cpp`). [`genesis_chain_id`]
//! reproduces that from the pretty-printed JSON of the state, so a fixture
//! built here gets the same chain id as the C++ one.

use std::collections::BTreeMap;

use fc_base::safe::Safe;
use fc_base::time::TimePointSec as FcTimePointSec;
use fc_io::json;

use chain_core::account::{
    AccountBalanceObject, AccountObject, AccountStatisticsObject, AccountIndex,
};
use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetObject, AssetIndex};
use chain_core::balance::BalanceObject;
use chain_core::database::{ChainError, Database};
use chain_core::db_init::TransactionEvaluationState;
use chain_core::fba::FbaAccumulatorObject;
use chain_core::global::{ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject};
use chain_core::governance::{WitnessObject, WitnessScheduleObject};
use chain_core::history::BlockSummaryObject;
use chain_core::market::CallOrderObject;
use chain_core::prelude::{Index, ObjectIdType};
use chain_core::vesting::LinearVestingPolicy;
use chain_core::helpers::Uint128;

use chain_genesis::genesis_state::{
    GenesisState, InitialAccount, InitialAsset, InitialCommitteeMember, InitialWitness,
};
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
use protocol::ops::governance::{CommitteeMemberCreateOperation, WitnessCreateOperation};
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

// The production genesis application and its small helpers.
pub use chain_genesis::db_genesis::{
    account_by_name, asset_by_symbol, init_genesis as apply_genesis, key_authority, maximum_time,
    time, AppliedGenesis,
};

fn share(value: i64) -> ShareType {
    Safe::new(value)
}

/// The fixture's genesis state for a test (`database_fixture_base::init_genesis`).
///
/// `hf_1270_test` starts with 20 active witnesses and leaves the immutable
/// parameters at their defaults; every other test starts with 10 active
/// witnesses and `min_witness_count`/`min_committee_member_count` 9.
pub fn default_test_genesis_for(test_name: &str, init_account_pub_key: PublicKey) -> GenesisState {
    if test_name == "hf_1270_test" {
        test_genesis(init_account_pub_key, 20, false)
    } else {
        test_genesis(init_account_pub_key, 10, true)
    }
}

/// The normal fixture genesis: 10 active witnesses and min counts 9.
pub fn default_test_genesis(init_account_pub_key: PublicKey) -> GenesisState {
    test_genesis(init_account_pub_key, 10, true)
}

/// Build the fixture's genesis state.
///
/// `init_account_pub_key` is the fixture's `init_account_pub_key`,
/// `active_witnesses` is 10 normally and 20 for `hf_1270_test`, and
/// `set_min_counts` applies the C++ `min_*_count = 9` lines.
pub fn test_genesis(
    init_account_pub_key: PublicKey,
    active_witnesses: u32,
    set_min_counts: bool,
) -> GenesisState {
    let mut state = GenesisState::default();
    let genesis_key = crate::keys::to_genesis_key(init_account_pub_key);
    state.initial_timestamp = time(crate::options::testing_genesis_timestamp());
    state.initial_active_witnesses = u64::from(active_witnesses);
    if set_min_counts {
        state.immutable_parameters.min_committee_member_count = 9;
        state.immutable_parameters.min_witness_count = 9;
    }

    for i in 0..active_witnesses {
        let name = format!("init{i}");
        state.initial_accounts.push(InitialAccount::new(
            name.clone(),
            genesis_key,
            genesis_key,
            true,
        ));
        state
            .initial_committee_candidates
            .push(InitialCommitteeMember {
                owner_name: name.clone(),
            });
        state.initial_witness_candidates.push(InitialWitness {
            owner_name: name,
            block_signing_key: genesis_key,
        });
    }
    state.initial_parameters.get_mutable_fees().zero_all_fees();

    state.initial_assets.push(InitialAsset {
        symbol: "INITMPA".to_string(),
        issuer_name: "committee-account".to_string(),
        description: "Initial MPA".to_string(),
        precision: 4,
        max_supply: share(MAX_SHARE_SUPPLY),
        accumulated_fees: share(0),
        is_bitasset: true,
        collateral_records: Vec::new(),
    });
    state
}

/// `create_genesis_file(directory)`: write `genesis.json` and return its
/// path.
///
/// The C++ function takes a `fc::temp_directory` and builds the state with
/// `graphene::app::detail::create_example_genesis()`; the port takes the state
/// explicitly so it also accepts a caller's genesis, while
/// `app_core::application::create_example_genesis` provides the default.
/// `fc::json::save_to_file` pretty-prints, so the bytes match the C++ file
/// (and therefore the chain id, which hashes them).
pub fn create_genesis_file(
    directory: &std::path::Path,
    state: &GenesisState,
) -> Result<std::path::PathBuf, ChainError> {
    use fc_base::variant::ToVariant;
    let path = directory.join("genesis.json");
    let variant = state
        .to_variant(20)
        .map_err(|error| ChainError::Chain(format!("cannot convert the genesis state: {error:?}")))?;
    json::save_to_file(&variant, &path)
        .map_err(|error| ChainError::Chain(format!("cannot write {}: {error}", path.display())))?;
    Ok(path)
}

/// The chain id the C++ application derives from a genesis state: the SHA-256
/// of the genesis JSON file text.
///
/// `fc::json::save_to_file` pretty-prints by default and the C++ hashes the
/// bytes it wrote, so this hashes [`fc_io::json::to_pretty_string`] of the
/// state's variant form.
pub fn genesis_chain_id(state: &GenesisState) -> protocol::types::hash_types::ChainIdType {
    use fc_base::variant::ToVariant;
    let variant = state
        .to_variant(20)
        .expect("a genesis state converts to a variant");
    let text = json::to_pretty_string(&variant).expect("a genesis variant writes as JSON");
    protocol::types::hash_types::ChainIdType::hash(text.as_bytes())
}


#[cfg(test)]
mod tests {
    use super::*;
    use chain_core::governance::{CommitteeMemberIndex, WitnessIndex};
    use crate::keys;

    fn database() -> Database {
        Database::new()
    }

    fn apply_default(db: &mut Database) -> AppliedGenesis {
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis(key);
        apply_genesis(db, &state).unwrap()
    }

    #[test]
    fn default_genesis_matches_the_cpp_fixture() {
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis(key);
        assert_eq!(state.initial_timestamp, time(1_431_700_000));
        assert_eq!(state.initial_active_witnesses, 10);
        assert_eq!(state.initial_accounts.len(), 10);
        assert_eq!(state.initial_accounts[0].name, "init0");
        assert_eq!(state.initial_accounts[9].name, "init9");
        assert_eq!(state.initial_witness_candidates.len(), 10);
        assert_eq!(state.initial_committee_candidates.len(), 10);
        assert_eq!(state.immutable_parameters.min_witness_count, 9);
        assert_eq!(state.immutable_parameters.min_committee_member_count, 9);
        assert_eq!(state.initial_assets.len(), 1);
        assert_eq!(state.initial_assets[0].symbol, "INITMPA");
        assert_eq!(state.initial_assets[0].issuer_name, "committee-account");
        assert_eq!(state.initial_assets[0].precision, 4);
        assert!(state.initial_assets[0].is_bitasset);
        assert_eq!(
            state.initial_assets[0].max_supply,
            share(MAX_SHARE_SUPPLY)
        );
        assert!(state.initial_accounts.iter().all(|account| account.is_lifetime_member));
        state.validate().unwrap();
    }

    #[test]
    fn genesis_creates_the_fixed_objects() {
        let mut db = database();
        let applied = apply_default(&mut db);

        assert_eq!(applied.committee_account.to_string(), "1.2.0");
        assert_eq!(applied.witness_account.to_string(), "1.2.1");
        assert_eq!(applied.core_asset.to_string(), "1.3.0");
        assert_eq!(applied.initial_accounts.len(), 10);
        assert_eq!(applied.initial_accounts[0].to_string(), "1.2.6");
        assert_eq!(applied.initial_witnesses.len(), 10);
        assert_eq!(applied.initial_committee_members.len(), 10);
        assert_eq!(applied.active_witnesses.len(), 10);
        assert_eq!(applied.active_witnesses[0].to_string(), "1.6.1");

        // The fixed singletons, in their documented places.
        assert_eq!(db.get_global_properties().base.id.to_string(), "2.0.0");
        assert_eq!(
            db.get_dynamic_global_properties().base.id.to_string(),
            "2.1.0"
        );
        assert_eq!(db.get_core_asset().symbol, "BTS");
        assert_eq!(db.get_chain_properties().base.id.to_string(), "2.11.0");
        assert_eq!(
            db.get_witness_schedule_object().base.id.to_string(),
            "2.12.0"
        );
        assert_eq!(db.get_witness_schedule_object().current_shuffled_witnesses.len(), 10);

        // The special accounts have their fixed names and ids.
        assert_eq!(db.get::<AccountObject>(COMMITTEE_ACCOUNT.to_object_id()).unwrap().name, "committee-account");
        assert_eq!(db.get::<AccountObject>(WITNESS_ACCOUNT.to_object_id()).unwrap().name, "witness-account");
        assert_eq!(db.get::<AccountObject>(RELAXED_COMMITTEE_ACCOUNT.to_object_id()).unwrap().name, "relaxed-committee-account");
        assert_eq!(db.get::<AccountObject>(NULL_ACCOUNT.to_object_id()).unwrap().name, "null-account");
        assert_eq!(db.get::<AccountObject>(TEMP_ACCOUNT.to_object_id()).unwrap().name, "temp-account");
        assert_eq!(db.get::<AccountObject>(PROXY_TO_SELF_ACCOUNT.to_object_id()).unwrap().name, "proxy-to-self");

        // The fixture's checks from database_fixture_init.
        let mpa = asset_by_symbol(&db, "INITMPA").unwrap();
        assert!(db.get::<AssetObject>(mpa.to_object_id()).unwrap().is_market_issued());
        assert_eq!(
            db.get::<AccountObject>(AccountId::default().to_object_id()).unwrap().creation_block_num,
            0
        );
        assert_eq!(
            db.get::<AccountObject>(AccountId::default().to_object_id()).unwrap().creation_time,
            time(1_431_700_000)
        );
        assert_eq!(db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().creation_block_num, 0);
        assert_eq!(db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().creation_time, time(1_431_700_000));
        assert_eq!(db.get::<AssetObject>(mpa.to_object_id()).unwrap().creation_block_num, 0);
        assert_eq!(db.get::<AssetObject>(mpa.to_object_id()).unwrap().creation_time, time(1_431_700_000));

        // The committee account holds the whole core supply.
        assert_eq!(
            db.get_balance(COMMITTEE_ACCOUNT, AssetId::default()).unwrap(),
            Asset::new(MAX_SHARE_SUPPLY, AssetId::default())
        );
        assert_eq!(
            db.get_core_dynamic_data().current_supply,
            MAX_SHARE_SUPPLY
        );

        // Witness and committee indices hold one object per candidate.
        assert_eq!(
            db.get_index_type::<WitnessIndex>().unwrap().indices().by_id.len(),
            10
        );
        assert_eq!(
            db.get_index_type::<CommitteeMemberIndex>().unwrap().indices().by_id.len(),
            10
        );
        // The global properties know the active witnesses.
        assert_eq!(db.get_global_properties().active_witnesses.len(), 10);
        // The witness schedule is shuffled from them.
        assert_eq!(
            db.get_global_properties().active_witnesses.iter().next().unwrap().to_string(),
            "1.6.1"
        );
        // Fees are the (zeroed) genesis fees.
        assert_eq!(
            db.get_global_properties().parameters.get_current_fees().scale,
            0
        );
    }

    #[test]
    fn genesis_chain_id_hashes_the_pretty_json() {
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis(key);
        let variant = {
            use fc_base::variant::ToVariant;
            state.to_variant(20).unwrap()
        };
        let text = json::to_pretty_string(&variant).unwrap();
        assert_eq!(
            genesis_chain_id(&state),
            protocol::types::hash_types::ChainIdType::hash(text.as_bytes())
        );
        // The chain property stores it (the application hashes the genesis
        // file into initial_chain_id before init_genesis).
        let mut db = database();
        let mut applied = state.clone();
        applied.initial_chain_id = genesis_chain_id(&state);
        apply_genesis(&mut db, &applied).unwrap();
        assert_eq!(*db.get_chain_id(), genesis_chain_id(&state));
    }

    #[test]
    fn a_genesis_without_timestamp_is_rejected() {
        let key = keys::public_key_of(&keys::null_private_key());
        let mut state = default_test_genesis(key);
        state.initial_timestamp = TimePointSec::default();
        let mut db = database();
        assert!(apply_genesis(&mut db, &state).is_err());
        // The undo database is enabled again after the failure.
        assert!(db.undo_db.enabled());
    }

    #[test]
    fn active_witnesses_can_be_twenty() {
        // hf_1270_test uses 20 active witnesses.
        let key = keys::public_key_of(&keys::null_private_key());
        let state = test_genesis(key, 20, false);
        assert_eq!(state.initial_active_witnesses, 20);
        let mut db = database();
        let applied = apply_genesis(&mut db, &state).unwrap();
        assert_eq!(applied.active_witnesses.len(), 20);
        assert_eq!(applied.initial_witnesses.len(), 20);
        assert_eq!(
            db.get_index_type::<WitnessIndex>().unwrap().indices().by_id.len(),
            20
        );
    }

    #[test]
    fn hf_1270_genesis_leaves_the_immutable_defaults() {
        use chain_types::immutable_chain_parameters::ImmutableChainParameters;
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis_for("hf_1270_test", key);
        assert_eq!(state.initial_active_witnesses, 20);
        assert_eq!(state.immutable_parameters, ImmutableChainParameters::default());

        let state = default_test_genesis_for("some_other_test", key);
        assert_eq!(state.initial_active_witnesses, 10);
        assert_eq!(state.immutable_parameters.min_witness_count, 9);
        assert_eq!(state.immutable_parameters.min_committee_member_count, 9);
    }

    #[test]
    fn initial_balances_and_vesting_balances_are_created() {
        use chain_genesis::genesis_state::{InitialBalance, InitialVestingBalance};
        use chain_core::balance::BalanceIndex;
        use protocol::types::address::Address;

        let key = keys::public_key_of(&keys::null_private_key());
        let mut state = default_test_genesis(key);
        let address = Address::from_hash([0x5a; 20]);
        state.initial_balances.push(InitialBalance {
            owner: address,
            asset_symbol: "BTS".to_string(),
            amount: share(1234),
        });
        state.initial_vesting_balances.push(InitialVestingBalance {
            owner: address,
            asset_symbol: "BTS".to_string(),
            amount: share(500),
            begin_timestamp: time(1_431_700_100),
            vesting_duration_seconds: 60,
            begin_balance: share(500),
        });

        let mut db = database();
        apply_genesis(&mut db, &state).unwrap();
        let index = db.get_index_type::<BalanceIndex>().unwrap();
        assert_eq!(index.indices().by_id.len(), 2);
        // With initial balances the committee's genesis supply is removed,
        // and the tallied supply is what remains.
        assert_eq!(
            db.get_balance(COMMITTEE_ACCOUNT, AssetId::default()).unwrap(),
            Asset::new(0, AssetId::default())
        );
        assert_eq!(
            db.get_core_dynamic_data().current_supply,
            1234 + 500
        );
        let vesting: Vec<bool> = index.indices().by_id.iter().map(|(_, id)| {
            db.get::<BalanceObject>(*id).unwrap().is_vesting_balance()
        }).collect();
        assert_eq!(vesting.iter().filter(|v| **v).count(), 1);
    }

    #[test]
    fn genesis_refuses_a_non_empty_database() {
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis(key);
        let mut db = database();
        apply_genesis(&mut db, &state).unwrap();
        assert!(apply_genesis(&mut db, &state).is_err());
    }

    #[test]
    fn genesis_file_is_pretty_json() {
        use fc_base::variant::{FromVariant, ToVariant};
        let dir = crate::util::scratch_dir("genesis-file");
        let key = keys::public_key_of(&keys::null_private_key());
        let state = default_test_genesis(key);
        let path = create_genesis_file(&dir, &state).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let variant = state.to_variant(20).unwrap();
        assert_eq!(text, json::to_pretty_string(&variant).unwrap());
        let restored = GenesisState::from_variant(&json::from_string(&text).unwrap(), 20).unwrap();
        assert_eq!(restored, state);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
