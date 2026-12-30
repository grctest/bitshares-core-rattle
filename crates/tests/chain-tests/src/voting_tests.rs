//! Port of `tests/tests/voting_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(voting_tests, database_fixture)`.
//! `put_my_witnesses` and `put_my_committee_members` are test cases that other
//! cases run with `INVOKE`, which in Boost calls the case in the same fixture
//! instance. The port splits each into a body taking the fixture, which the
//! `#[test]` wrapper and the `INVOKE` callers share, so every case keeps one
//! chain.
//!
//! `track_votes_witnesses_disabled` and `track_votes_committee_disabled` call
//! `chain_database()->enable_standby_votes_tracking(false)` in the C++
//! `init_options`; the port calls
//! [`Database::enable_standby_votes_tracking`] on the fixture before the body.
//!
//! `INITIAL_WITNESS_COUNT` and `INITIAL_COMMITTEE_MEMBER_COUNT` are the C++
//! fixture's `9u` (see `database_fixture.hpp`); the genesis creates 10
//! candidates of each and activates 9.

use app_core::database_api::DatabaseApi;
use chain_core::database::Database;
use chain_core::governance::{CommitteeMemberObject, WitnessObject};
use chain_core::hardfork::{hardfork_533_time, hardfork_core_2103_time, hardfork_core_2262_time};
use chain_core::prelude::{AbstractObject, ObjectIdType};
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, check_gt, check_lt, get_actor, require_throw};
use protocol::auth::account::AccountUpdateOperation;
use protocol::core::operations::Operation;
use protocol::ops::misc::{TicketCreateOperation, TicketType};
use protocol::types::config::PROXY_TO_SELF_ACCOUNT;
use protocol::types::ids::{AccountId, CommitteeMemberId, WitnessId};

use crate::helpers::{AppFixture, vote_for_committee_and_witnesses};
use crate::test_setup::fixture_for;

/// The C++ `INITIAL_WITNESS_COUNT`.
const INITIAL_WITNESS_COUNT: usize = 9;
/// The C++ `INITIAL_COMMITTEE_MEMBER_COUNT`.
const INITIAL_COMMITTEE_MEMBER_COUNT: usize = 9;

fn witness(fixture: &DatabaseFixture, id: WitnessId) -> WitnessObject {
    fixture
        .db
        .get::<WitnessObject>(id.to_object_id())
        .unwrap()
        .clone()
}

fn committee_member(fixture: &DatabaseFixture, id: CommitteeMemberId) -> CommitteeMemberObject {
    fixture
        .db
        .get::<CommitteeMemberObject>(id.to_object_id())
        .unwrap()
        .clone()
}

/// The active witnesses, in id order (`active_witnesses` is a `flat_set`).
fn active_witnesses(fixture: &DatabaseFixture) -> Vec<WitnessId> {
    fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .copied()
        .collect()
}

/// `create_ticket(account, type, amount)` of the C++ fixture: push a ticket
/// create and return the new ticket's id.
pub fn create_ticket(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    ticket_type: TicketType,
    amount: i64,
) -> ObjectIdType {
    let op = TicketCreateOperation {
        account,
        target_type: fc_io::varint::UnsignedInt(ticket_type.value()),
        amount: protocol::asset::asset::Asset::new(amount, protocol::types::ids::AssetId::default()),
        ..TicketCreateOperation::default()
    };
    fixture
        .push_operation_object(Operation::TicketCreate(op))
        .unwrap()
}

/// The body of `put_my_witnesses`, which `INVOKE` shares with the cases that
/// call it.
fn put_my_witnesses_body(fixture: &mut DatabaseFixture) {
    actors!(
        *fixture, witness0, witness1, witness2, witness3, witness4, witness5, witness6, witness7,
        witness8, witness9, witness10, witness11, witness12, witness13
    );

    // Upgrade all accounts to LTM.
    let accounts = [
        witness0.id, witness1.id, witness2.id, witness3.id, witness4.id, witness5.id,
        witness6.id, witness7.id, witness8.id, witness9.id, witness10.id, witness11.id,
        witness12.id, witness13.id,
    ];
    for id in accounts {
        fixture.upgrade_to_lifetime_member(id).unwrap();
    }

    // Create all the witnesses.
    let keys = [
        witness0.private_key.clone(),
        witness1.private_key.clone(),
        witness2.private_key.clone(),
        witness3.private_key.clone(),
        witness4.private_key.clone(),
        witness5.private_key.clone(),
        witness6.private_key.clone(),
        witness7.private_key.clone(),
        witness8.private_key.clone(),
        witness9.private_key.clone(),
        witness10.private_key.clone(),
        witness11.private_key.clone(),
        witness12.private_key.clone(),
        witness13.private_key.clone(),
    ];
    let mut witness_map = Vec::new();
    for (c, (account, key)) in accounts.iter().zip(keys.iter()).enumerate() {
        let witness_id = fixture.create_witness(*account, key).unwrap();
        witness_map.push((*account, witness_id, c as i64));
    }

    // Check current default witnesses, default chain is configured with 9.
    let witnesses = active_witnesses(fixture);
    check_eq!(witnesses.len(), INITIAL_WITNESS_COUNT);
    for (i, witness) in witnesses.iter().take(9).enumerate() {
        check_eq!(witness.instance, (i + 1) as u64);
    }

    // Activate all witnesses. Each witness is voted with incremental stake so
    // the last witness created is the one with more votes.
    for (account, witness_id, c) in &witness_map {
        let stake = 100 + c + 10;
        fixture
            .transfer(AccountId::default(), *account, core(stake))
            .unwrap();
        let mut op = AccountUpdateOperation {
            account: *account,
            new_options: Some(fixture.account(*account).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options
            .as_mut()
            .unwrap()
            .votes
            .insert(witness(fixture, *witness_id).vote_id);
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&keys[*c as usize]);
        fixture
            .push_transaction_with(Database::SKIP_NOTHING)
            .unwrap();
        fixture.trx_clear();
    }

    // Trigger the new witnesses.
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    // Check my witnesses are now in control of the system.
    let witnesses = active_witnesses(fixture);
    check_eq!(witnesses.len(), INITIAL_WITNESS_COUNT);
    for (i, witness) in witnesses.iter().take(9).enumerate() {
        check_eq!(witness.instance, 16 + i as u64);
    }
}

fn core(amount: i64) -> protocol::asset::asset::Asset {
    protocol::asset::asset::Asset::new(amount, protocol::types::ids::AssetId::default())
}

fn push_account_update(fixture: &mut DatabaseFixture, op: AccountUpdateOperation, key: &platform_crypto::ecc::PrivateKey, skip: u32) {
    fixture.trx.operations.push(Operation::AccountUpdate(op));
    fixture.sign(key);
    fixture.push_transaction_with(skip).unwrap();
    fixture.trx_clear();
}

/// `voting_tests/committee_account_initialization_test`.
#[test]
fn committee_account_initialization_test() {
    let mut fixture = fixture_for("committee_account_initialization_test", "voting_tests");
    let committee_account = fixture.genesis.committee_account;

    // Check current default committee. By default chain is configured with
    // INITIAL_COMMITTEE_MEMBER_COUNT=9 members.
    let committee_members = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    check_eq!(committee_members.len(), INITIAL_COMMITTEE_MEMBER_COUNT);
    check_eq!(
        fixture.account(committee_account).unwrap().active.num_auths(),
        INITIAL_COMMITTEE_MEMBER_COUNT as u32
    );

    fixture
        .generate_blocks_until(hardfork_533_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    // Check that committee not changed after 533 hardfork: vote counting
    // method changed, but any votes are absent.
    let committee_members_after_hf533 = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    check_eq!(committee_members_after_hf533.len(), INITIAL_COMMITTEE_MEMBER_COUNT);
    check_eq!(
        fixture.account(committee_account).unwrap().active.num_auths(),
        INITIAL_COMMITTEE_MEMBER_COUNT as u32
    );

    // You can't use uninitialized committee after 533 hardfork when any user
    // with stake created (create_account automatically sets up votes for
    // committee), committee is incomplete and consists of random active
    // members.
    actors!(fixture, alice);
    fixture.fund(alice.id, core(500000)).unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    check_lt!(
        fixture.account(committee_account).unwrap().active.num_auths(),
        INITIAL_COMMITTEE_MEMBER_COUNT as u32
    );

    // Initialize committee by voting for each member and for desired count.
    vote_for_committee_and_witnesses(
        &mut fixture,
        INITIAL_COMMITTEE_MEMBER_COUNT as u16,
        INITIAL_WITNESS_COUNT as u16,
    );
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    let committee_members_after_hf533_and_init = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    check_eq!(committee_members_after_hf533_and_init.len(), INITIAL_COMMITTEE_MEMBER_COUNT);
    check_eq!(
        fixture.account(committee_account).unwrap().active.num_auths(),
        INITIAL_COMMITTEE_MEMBER_COUNT as u32
    );
}

/// `voting_tests/zero_votes_before_hardfork_533`: with no votes tallied, the
/// pre-HF-533 authority calculation must not call `find_msb(0)`.
#[test]
fn zero_votes_before_hardfork_533() {
    let mut fixture = fixture_for("zero_votes_before_hardfork_533", "voting_tests");
    fixture
        .generate_blocks_until(hardfork_533_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    let witness_account = protocol::types::config::WITNESS_ACCOUNT;
    let witness_auth = fixture.account(witness_account).unwrap().active.clone();
    let committee_auth = fixture
        .account(fixture.genesis.committee_account)
        .unwrap()
        .active
        .clone();

    check_gt!(witness_auth.num_auths(), 0u32);
    check_gt!(committee_auth.num_auths(), 0u32);
    check_gt!(witness_auth.weight_threshold, 0u32);
    check_gt!(committee_auth.weight_threshold, 0u32);
    // Legacy x86 behavior: with no votes, bits_to_drop becomes 48 and every
    // authority weight is clamped to 1.
    for (_, weight) in witness_auth.account_auths.iter() {
        check_eq!(*weight, 1u16);
    }
    for (_, weight) in committee_auth.account_auths.iter() {
        check_eq!(*weight, 1u16);
    }
}

/// `voting_tests/put_my_witnesses`.
#[test]
fn put_my_witnesses() {
    let mut fixture = fixture_for("put_my_witnesses", "voting_tests");
    put_my_witnesses_body(&mut fixture);
}

/// `voting_tests/track_votes_witnesses_enabled`.
#[test]
fn track_votes_witnesses_enabled() {
    let mut fixture = fixture_for("track_votes_witnesses_enabled", "voting_tests");
    put_my_witnesses_body(&mut fixture);
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let witness1_object = db_api.get_witness_by_account("witness1").unwrap().unwrap();
        check_eq!(witness1_object.total_votes, 111u64);
    });
}

/// `voting_tests/track_votes_witnesses_disabled`.
#[test]
fn track_votes_witnesses_disabled() {
    let mut fixture = fixture_for("track_votes_witnesses_disabled", "voting_tests");
    fixture.db.enable_standby_votes_tracking(false);
    put_my_witnesses_body(&mut fixture);
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let witness1_object = db_api.get_witness_by_account("witness1").unwrap().unwrap();
        check_eq!(witness1_object.total_votes, 0u64);
    });
}

/// The body of `put_my_committee_members`, shared as `INVOKE` shares it.
fn put_my_committee_members_body(fixture: &mut DatabaseFixture) {
    actors!(
        *fixture, committee0, committee1, committee2, committee3, committee4, committee5,
        committee6, committee7, committee8, committee9, committee10, committee11, committee12,
        committee13
    );

    let accounts = [
        committee0.id, committee1.id, committee2.id, committee3.id, committee4.id, committee5.id,
        committee6.id, committee7.id, committee8.id, committee9.id, committee10.id,
        committee11.id, committee12.id, committee13.id,
    ];
    let keys = [
        committee0.private_key.clone(),
        committee1.private_key.clone(),
        committee2.private_key.clone(),
        committee3.private_key.clone(),
        committee4.private_key.clone(),
        committee5.private_key.clone(),
        committee6.private_key.clone(),
        committee7.private_key.clone(),
        committee8.private_key.clone(),
        committee9.private_key.clone(),
        committee10.private_key.clone(),
        committee11.private_key.clone(),
        committee12.private_key.clone(),
        committee13.private_key.clone(),
    ];

    // Upgrade all accounts to LTM.
    for id in accounts {
        fixture.upgrade_to_lifetime_member(id).unwrap();
    }

    // Create all committee members.
    let mut committee_map = Vec::new();
    for (c, account) in accounts.iter().enumerate() {
        let member_id = fixture.create_committee_member(*account).unwrap();
        committee_map.push((*account, member_id, c as i64));
    }

    // Check current default committee.
    let committee_members = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    check_eq!(committee_members.len(), INITIAL_COMMITTEE_MEMBER_COUNT);
    for (i, member) in committee_members.iter().take(9).enumerate() {
        check_eq!(member.instance, i as u64);
    }

    // Activate all committee members. Each one is voted with incremental
    // stake so the last member created has more votes.
    for (account, member_id, c) in &committee_map {
        let stake = 100 + c + 10;
        fixture
            .transfer(AccountId::default(), *account, core(stake))
            .unwrap();
        let mut op = AccountUpdateOperation {
            account: *account,
            new_options: Some(fixture.account(*account).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        let options = op.new_options.as_mut().unwrap();
        options.votes.clear();
        options
            .votes
            .insert(committee_member(fixture, *member_id).vote_id);
        options.num_committee = 1;
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&keys[*c as usize]);
        fixture
            .push_transaction_with(Database::SKIP_NOTHING)
            .unwrap();
        fixture.trx_clear();
    }

    // Trigger the new committee.
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    // Check my committee members are now in control of the system.
    let mut committee_members = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    committee_members.sort();
    check_eq!(committee_members.len(), INITIAL_COMMITTEE_MEMBER_COUNT);
    for (i, member) in committee_members.iter().take(9).enumerate() {
        check_eq!(member.instance, 15 + i as u64);
    }
}

/// `voting_tests/put_my_committee_members`.
#[test]
fn put_my_committee_members() {
    let mut fixture = fixture_for("put_my_committee_members", "voting_tests");
    put_my_committee_members_body(&mut fixture);
}

/// `voting_tests/track_votes_committee_enabled`.
#[test]
fn track_votes_committee_enabled() {
    let mut fixture = fixture_for("track_votes_committee_enabled", "voting_tests");
    put_my_committee_members_body(&mut fixture);
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let committee1_object = db_api
            .get_committee_member_by_account("committee1")
            .unwrap()
            .unwrap();
        check_eq!(committee1_object.total_votes, 111u64);
    });
}

/// `voting_tests/track_votes_committee_disabled`.
#[test]
fn track_votes_committee_disabled() {
    let mut fixture = fixture_for("track_votes_committee_disabled", "voting_tests");
    fixture.db.enable_standby_votes_tracking(false);
    put_my_committee_members_body(&mut fixture);
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let committee1_object = db_api
            .get_committee_member_by_account("committee1")
            .unwrap()
            .unwrap();
        check_eq!(committee1_object.total_votes, 0u64);
    });
}

/// `voting_tests/invalid_voting_account`.
#[test]
fn invalid_voting_account() {
    let mut fixture = fixture_for("invalid_voting_account", "voting_tests");
    actors!(fixture, alice);

    let invalid_account_id = AccountId::from_object_id(ObjectIdType::new(1, 2, 999999).unwrap()).unwrap();
    check!(fixture
        .db
        .find::<chain_core::account::AccountObject>(invalid_account_id.to_object_id())
        .unwrap()
        .is_none());

    let mut op = AccountUpdateOperation {
        account: alice.id,
        new_options: Some(fixture.account(alice.id).unwrap().options.clone()),
        ..AccountUpdateOperation::default()
    };
    op.new_options.as_mut().unwrap().voting_account = invalid_account_id;
    fixture.trx.operations.push(Operation::AccountUpdate(op));
    fixture.sign(&alice.private_key);
    require_throw!(fixture.push_transaction_with(SKIP_ALL));
    fixture.trx_clear();
}

/// `voting_tests/last_voting_date`.
#[test]
fn last_voting_date() {
    let mut fixture = fixture_for("last_voting_date", "voting_tests");
    actors!(fixture, alice);

    fixture
        .transfer(AccountId::default(), alice.id, core(100))
        .unwrap();

    // We are going to vote for this witness.
    let witness1 = witness(&fixture, WitnessId::new(1).unwrap());

    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(alice.id)
            .last_vote_time
            .sec_since_epoch(),
        0u32
    );

    // Alice votes.
    let mut op = AccountUpdateOperation {
        account: alice.id,
        new_options: Some(fixture.account(alice.id).unwrap().options.clone()),
        ..AccountUpdateOperation::default()
    };
    op.new_options.as_mut().unwrap().votes.insert(witness1.vote_id);
    push_account_update(&mut fixture, op, &alice.private_key.clone(), SKIP_ALL);

    let now = fixture.db.head_block_time().sec_since_epoch();

    // last_vote_time is updated for Alice.
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(alice.id)
            .last_vote_time
            .sec_since_epoch(),
        now
    );
}

/// `voting_tests/last_voting_date_proxy`.
#[test]
fn last_voting_date_proxy() {
    let mut fixture = fixture_for("last_voting_date_proxy", "voting_tests");
    actors!(fixture, alice, proxy, bob);

    fixture
        .transfer(AccountId::default(), alice.id, core(100))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob.id, core(200))
        .unwrap();
    fixture
        .transfer(AccountId::default(), proxy.id, core(300))
        .unwrap();

    fixture.generate_block();

    // Witness to vote for.
    let witness1 = witness(&fixture, WitnessId::new(1).unwrap());

    // Round 1: Alice changes proxy, this is voting activity.
    {
        let mut op = AccountUpdateOperation {
            account: alice.id,
            new_options: Some(fixture.account(alice.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().voting_account = proxy.id;
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&alice.private_key.clone());
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }
    // Alice's last_vote_time is updated.
    let round1 = fixture.db.head_block_time().sec_since_epoch();
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(alice.id)
            .last_vote_time
            .sec_since_epoch(),
        round1
    );

    fixture.generate_block();

    // Round 2: Alice updates account but no proxy or voting changes are done.
    {
        let op = AccountUpdateOperation {
            account: alice.id,
            new_options: Some(fixture.account(alice.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&alice.private_key.clone());
        fixture.set_expiration();
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }
    // last_vote_time is not updated.
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(alice.id)
            .last_vote_time
            .sec_since_epoch(),
        round1
    );

    fixture.generate_block();

    // Round 3: Bob votes.
    {
        let mut op = AccountUpdateOperation {
            account: bob.id,
            new_options: Some(fixture.account(bob.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().votes.insert(witness1.vote_id);
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&bob.private_key.clone());
        fixture.set_expiration();
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }

    // last_vote_time for Bob is updated as he voted.
    let round3 = fixture.db.head_block_time().sec_since_epoch();
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(bob.id)
            .last_vote_time
            .sec_since_epoch(),
        round3
    );

    fixture.generate_block();

    // Round 4: proxy votes.
    {
        let mut op = AccountUpdateOperation {
            account: proxy.id,
            new_options: Some(fixture.account(proxy.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().votes.insert(witness1.vote_id);
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&proxy.private_key.clone());
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }

    // Proxy just voted so its last_vote_time is updated.
    let round4 = fixture.db.head_block_time().sec_since_epoch();
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(proxy.id)
            .last_vote_time
            .sec_since_epoch(),
        round4
    );

    // Alice has a proxy, the proxy votes but last_vote_time is not updated
    // for Alice.
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(alice.id)
            .last_vote_time
            .sec_since_epoch(),
        round1
    );

    // Bob has nothing to do with the proxy so his last_vote_time is not
    // updated.
    check_eq!(
        fixture
            .db
            .get_account_stats_by_owner(bob.id)
            .last_vote_time
            .sec_since_epoch(),
        round3
    );
}

/// `voting_tests/witness_votes_calculation`.
#[test]
fn witness_votes_calculation() {
    let mut fixture = fixture_for("witness_votes_calculation", "voting_tests");
    let original_wits = active_witnesses(&fixture);

    put_my_witnesses_body(&mut fixture);

    get_actor!(fixture, witness0);
    get_actor!(fixture, witness1);
    get_actor!(fixture, witness2);
    get_actor!(fixture, witness3);
    get_actor!(fixture, witness4);
    get_actor!(fixture, witness5);
    get_actor!(fixture, witness6);
    get_actor!(fixture, witness7);
    get_actor!(fixture, witness8);
    get_actor!(fixture, witness9);
    get_actor!(fixture, witness10);
    get_actor!(fixture, witness11);
    get_actor!(fixture, witness12);
    get_actor!(fixture, witness13);

    let wit_account_ids = [
        witness0.id, witness1.id, witness2.id, witness3.id, witness4.id, witness5.id,
        witness6.id, witness7.id, witness8.id, witness9.id, witness10.id, witness11.id,
        witness12.id, witness13.id,
    ];
    let total = wit_account_ids.len();
    let mut wit_ids = Vec::new();
    {
        let names: Vec<String> = wit_account_ids
            .iter()
            .map(|id| fixture.account(*id).unwrap().name.clone())
            .collect();
        let mut app_fixture = AppFixture::with_fixture(fixture);
        app_fixture.with_app(|app| {
            let db_api = DatabaseApi::new(app);
            for name in &names {
                let wit_object = db_api.get_witness_by_account(name).unwrap();
                check!(wit_object.is_some());
                wit_ids.push(wit_object.unwrap().get_id());
            }
        });
        fixture = app_fixture.fixture;
    }

    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                hardfork_core_2103_time().sec_since_epoch() - 750 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    // Refresh last_vote_time.
    for i in 0..total {
        let voter = wit_account_ids[total - i - 1];

        let mut op = AccountUpdateOperation {
            account: voter,
            new_options: Some(fixture.account(voter).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().voting_account = AccountId::default();

        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op.clone()));
        fixture.push_transaction_with(SKIP_ALL).unwrap();

        op.new_options.as_mut().unwrap().voting_account = PROXY_TO_SELF_ACCOUNT;
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.push_transaction_with(SKIP_ALL).unwrap();

        fixture.trx_clear();

        let target = protocol::core::base::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 45 * 86400,
        );
        fixture
            .generate_blocks_until(target, true, parity_vectors::database_fixture::SKIP_ALL)
            .unwrap();
        fixture.set_expiration();
    }

    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, 110u64 + i as u64);
    }

    fixture
        .generate_blocks_until(hardfork_core_2103_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let mut expected_votes = [0u64; 14];
    expected_votes[0] = 110; // 750 - 45 * 13 = 165 days
    expected_votes[1] = 111; // 210 days
    expected_votes[2] = 112; // 255 days
    expected_votes[3] = 113; // 300 days
    expected_votes[4] = 114; // 345 days
    expected_votes[5] = 115 - 115 / 8; // 390 days
    expected_votes[6] = 116 - 116 * 2 / 8; // 435 days
    expected_votes[7] = 117 - 117 * 3 / 8; // 480 days
    expected_votes[8] = 118 - 118 * 4 / 8; // 525 days
    expected_votes[9] = 119 - 119 * 5 / 8; // 570 days
    expected_votes[10] = 120 - 120 * 6 / 8; // 615 days
    expected_votes[11] = 121 - 121 * 7 / 8; // 660 days
    expected_votes[12] = 0; // 705 days
    expected_votes[13] = 0; // 750 days

    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }

    let mut expected_active_witnesses = vec![
        wit_ids[0], wit_ids[1], wit_ids[2], wit_ids[3], wit_ids[4], wit_ids[5], wit_ids[6],
        wit_ids[7], wit_ids[8],
    ];
    let mut expected_set: protocol::auth::compat::FlatSet<WitnessId> =
        protocol::auth::compat::FlatSet::new();
    for id in &expected_active_witnesses {
        expected_set.insert(*id);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // New vote.
    {
        let mut op = AccountUpdateOperation {
            account: wit_account_ids[12],
            new_options: Some(fixture.account(wit_account_ids[12]).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options
            .as_mut()
            .unwrap()
            .votes
            .insert(witness(&fixture, wit_ids[8]).vote_id);

        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }

    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    expected_votes[8] += 122;
    expected_votes[12] = 122;
    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }

    expected_active_witnesses = vec![
        wit_ids[0], wit_ids[1], wit_ids[2], wit_ids[3], wit_ids[4], wit_ids[5], wit_ids[6],
        wit_ids[8], wit_ids[12],
    ];
    let mut expected_set: protocol::auth::compat::FlatSet<WitnessId> =
        protocol::auth::compat::FlatSet::new();
    for id in &expected_active_witnesses {
        expected_set.insert(*id);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // Create some tickets.
    create_ticket(&mut fixture, wit_account_ids[4], TicketType::LockForever, 40);
    create_ticket(&mut fixture, wit_account_ids[7], TicketType::LockForever, 30);
    create_ticket(&mut fixture, wit_account_ids[7], TicketType::Lock720Days, 20);

    let tick_start_time = fixture.db.head_block_time();

    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // Votes don't change.
    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // Some days passed.
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                tick_start_time.sec_since_epoch() + 15 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // Check votes.
    expected_votes[0] = 110; // 180 days
    expected_votes[1] = 111; // 225 days
    expected_votes[2] = 112; // 270 days
    expected_votes[3] = 113; // 315 days
    expected_votes[4] = 114 + 40 - (114 + 40) / 8; // 360 days
    expected_votes[5] = 115 - 115 * 2 / 8; // 405 days
    expected_votes[6] = 116 - 116 * 3 / 8; // 450 days, 73
    expected_votes[7] = 117 + 50 - (117 + 50) * 4 / 8; // 495 days, 84
    expected_votes[8] = 118 - 118 * 5 / 8 + 122; // 540 days
    expected_votes[9] = 119 - 119 * 6 / 8; // 585 days
    expected_votes[10] = 120 - 120 * 7 / 8; // 630 days
    expected_votes[11] = 0; // 675 days
    expected_votes[12] = 122; // 15 days
    expected_votes[13] = 0; // 765 days

    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }

    expected_active_witnesses = vec![
        wit_ids[0], wit_ids[1], wit_ids[2], wit_ids[3], wit_ids[4], wit_ids[5], wit_ids[7],
        wit_ids[8], wit_ids[12],
    ];
    let mut expected_set: protocol::auth::compat::FlatSet<WitnessId> =
        protocol::auth::compat::FlatSet::new();
    for id in &expected_active_witnesses {
        expected_set.insert(*id);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // Some days passed.
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                tick_start_time.sec_since_epoch() + 30 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // Check votes.
    expected_votes[4] = 114 + 40 * 3 - (114 + 40 * 3) / 8; // 375 days
    expected_votes[7] = 117 + 50 * 3 - (117 + 50 * 3) * 4 / 8; // 510 days
    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // Some days passed.
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                tick_start_time.sec_since_epoch() + 45 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // Check votes.
    expected_votes[4] = 114 + 40 * 7 - (114 + 40 * 7) / 8; // 390 days
    expected_votes[7] = 117 + 50 * 7 - (117 + 50 * 7) * 4 / 8; // 525 days
    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_set);

    // Some days passed.
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                tick_start_time.sec_since_epoch() + 60 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // POB activated.
    let has_hf_2262 = fixture.db.get_dynamic_global_properties().next_maintenance_time
        >= hardfork_core_2262_time();
    expected_votes[0] = 0; // 225 days
    expected_votes[1] = 0; // 270 days
    expected_votes[2] = 0; // 315 days
    expected_votes[3] = 0; // 360 days
    let base4: i64 = 40 * 8 + (114 - 40) - 40;
    expected_votes[4] = if has_hf_2262 {
        0
    } else {
        (base4 - base4 * 2 / 8) as u64
    }; // 405 days
    expected_votes[5] = 0; // 450 days
    expected_votes[6] = 0; // 495 days
    let base7: i64 = 20 * 8 * 8
        + if has_hf_2262 {
            0
        } else {
            (30 - 20) * 8 + (117 - 30 - 20) - (30 - 20)
        };
    expected_votes[7] = (base7 - base7 * 5 / 8) as u64; // 540 days
    expected_votes[8] = 0; // 585 days
    expected_votes[9] = 0; // 630 days
    expected_votes[10] = 0; // 675 days
    expected_votes[11] = 0; // 720 days
    expected_votes[12] = 0; // 60 days
    expected_votes[13] = 0; // 810 days

    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }

    let mut expected_set = original_wits.iter().copied().collect::<Vec<_>>();
    expected_set.sort();
    // `erase(*rbegin())` removes the largest id.
    expected_set.pop();
    if !has_hf_2262 {
        expected_set.pop();
        expected_set.push(wit_ids[4]);
    }
    expected_set.push(wit_ids[7]);
    let mut expected_flat: protocol::auth::compat::FlatSet<WitnessId> =
        protocol::auth::compat::FlatSet::new();
    for id in &expected_set {
        expected_flat.insert(*id);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_flat);

    // Some days passed.
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                tick_start_time.sec_since_epoch() + 60 * 86400 + 180 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    let has_hf_2262 = fixture.db.get_dynamic_global_properties().next_maintenance_time
        >= hardfork_core_2262_time();
    // Check votes.
    let base4: i64 = 40 * 6 + (114 - 40) - 40;
    expected_votes[4] = if has_hf_2262 {
        0
    } else {
        (base4 - base4 * 6 / 8) as u64
    }; // 585 days
    let _base7: i64 = 20 * 8 * 6 + (30 - 20) * 6 + (117 - 30 - 20) - (30 - 20);
    expected_votes[7] = 0; // 720 days

    for i in 0..total {
        check_eq!(witness(&fixture, wit_ids[i]).total_votes, expected_votes[i]);
    }

    let mut expected_set = original_wits.iter().copied().collect::<Vec<_>>();
    if !has_hf_2262 {
        expected_set.sort();
        expected_set.pop();
        expected_set.push(wit_ids[4]);
    }
    let mut expected_flat: protocol::auth::compat::FlatSet<WitnessId> =
        protocol::auth::compat::FlatSet::new();
    for id in &expected_set {
        expected_flat.insert(*id);
    }
    check!(fixture.db.get_global_properties().active_witnesses == expected_flat);
}

/// `voting_tests/committee_votes_calculation`.
#[test]
fn committee_votes_calculation() {
    let mut fixture = fixture_for("committee_votes_calculation", "voting_tests");
    put_my_committee_members_body(&mut fixture);

    get_actor!(fixture, committee0);
    get_actor!(fixture, committee1);
    get_actor!(fixture, committee2);
    get_actor!(fixture, committee3);
    get_actor!(fixture, committee4);
    get_actor!(fixture, committee5);
    get_actor!(fixture, committee6);
    get_actor!(fixture, committee7);
    get_actor!(fixture, committee8);
    get_actor!(fixture, committee9);
    get_actor!(fixture, committee10);
    get_actor!(fixture, committee11);
    get_actor!(fixture, committee12);
    get_actor!(fixture, committee13);

    let com_account_ids = [
        committee0.id, committee1.id, committee2.id, committee3.id, committee4.id,
        committee5.id, committee6.id, committee7.id, committee8.id, committee9.id,
        committee10.id, committee11.id, committee12.id, committee13.id,
    ];
    let total = com_account_ids.len();
    let mut com_ids = Vec::new();
    {
        let names: Vec<String> = com_account_ids
            .iter()
            .map(|id| fixture.account(*id).unwrap().name.clone())
            .collect();
        let mut app_fixture = AppFixture::with_fixture(fixture);
        app_fixture.with_app(|app| {
            let db_api = DatabaseApi::new(app);
            for name in &names {
                let com_object = db_api.get_committee_member_by_account(name).unwrap();
                check!(com_object.is_some());
                com_ids.push(com_object.unwrap().get_id());
            }
        });
        fixture = app_fixture.fixture;
    }

    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                hardfork_core_2103_time().sec_since_epoch() - 750 * 86400,
            ),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    // Refresh last_vote_time.
    for i in 0..total {
        let voter = com_account_ids[total - i - 1];

        let mut op = AccountUpdateOperation {
            account: voter,
            new_options: Some(fixture.account(voter).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().voting_account = AccountId::default();

        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op.clone()));
        fixture.push_transaction_with(SKIP_ALL).unwrap();

        op.new_options.as_mut().unwrap().voting_account = PROXY_TO_SELF_ACCOUNT;
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.push_transaction_with(SKIP_ALL).unwrap();

        fixture.trx_clear();

        let target = protocol::core::base::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 45 * 86400,
        );
        fixture
            .generate_blocks_until(target, true, parity_vectors::database_fixture::SKIP_ALL)
            .unwrap();
        fixture.set_expiration();
    }

    for i in 0..total {
        check_eq!(committee_member(&fixture, com_ids[i]).total_votes, 110u64 + i as u64);
    }

    fixture
        .generate_blocks_until(hardfork_core_2103_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let mut expected_votes = [0u64; 14];
    expected_votes[0] = 110; // 750 - 45 * 13 = 165 days
    expected_votes[1] = 111; // 210 days
    expected_votes[2] = 112; // 255 days
    expected_votes[3] = 113; // 300 days
    expected_votes[4] = 114; // 345 days
    expected_votes[5] = 115 - 115 / 8; // 390 days
    expected_votes[6] = 116 - 116 * 2 / 8; // 435 days
    expected_votes[7] = 117 - 117 * 3 / 8; // 480 days
    expected_votes[8] = 118 - 118 * 4 / 8; // 525 days
    expected_votes[9] = 119 - 119 * 5 / 8; // 570 days
    expected_votes[10] = 120 - 120 * 6 / 8; // 615 days
    expected_votes[11] = 121 - 121 * 7 / 8; // 660 days
    expected_votes[12] = 0; // 705 days
    expected_votes[13] = 0; // 750 days

    for i in 0..total {
        check_eq!(committee_member(&fixture, com_ids[i]).total_votes, expected_votes[i]);
    }

    let expected_active_committee_members = vec![
        com_ids[0], com_ids[1], com_ids[2], com_ids[3], com_ids[4], com_ids[5], com_ids[6],
        com_ids[7], com_ids[8],
    ];
    let mut current_committee_members = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    current_committee_members.sort();
    check!(current_committee_members == expected_active_committee_members);

    // New vote.
    {
        let mut op = AccountUpdateOperation {
            account: com_account_ids[12],
            new_options: Some(fixture.account(com_account_ids[12]).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        let options = op.new_options.as_mut().unwrap();
        options.votes.insert(committee_member(&fixture, com_ids[11]).vote_id);
        options.votes.insert(committee_member(&fixture, com_ids[12]).vote_id);

        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.push_transaction_with(SKIP_ALL).unwrap();
    }

    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    expected_votes[11] += 122 / 2;
    expected_votes[12] = 122 / 2;
    for i in 0..total {
        check_eq!(committee_member(&fixture, com_ids[i]).total_votes, expected_votes[i]);
    }

    let expected_active_committee_members = vec![
        com_ids[0], com_ids[1], com_ids[2], com_ids[3], com_ids[4], com_ids[5], com_ids[6],
        com_ids[7], com_ids[11],
    ];
    let mut current_committee_members = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    current_committee_members.sort();
    check!(current_committee_members == expected_active_committee_members);
}
