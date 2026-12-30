//! Port of `tests/performance/genesis_allocation.cpp`.
//!
//! Two cases: `operation_sanity_check` (ported, it only moves an
//! `account_create_operation` through an `operation`) and
//! `genesis_and_persistence_bench` (a benchmark, `#[ignore]`d).

use protocol::auth::account::AccountCreateOperation;
use protocol::core::operations::Operation;
use protocol::types::ids::AccountId;

/// `genesis_allocation/operation_sanity_check`: moving an operation keeps
/// its alternative.
#[test]
fn operation_sanity_check() {
    // operation op = account_create_operation();
    let mut op = Operation::AccountCreate(AccountCreateOperation::default());
    // op.get<account_create_operation>().active.add_authority(account_id_type(), 123);
    // The C++ `authority::add_authority` dispatches on the member type; an
    // account id adds an account authority with the given weight.
    let null_account = AccountId::new(0).unwrap();
    match &mut op {
        Operation::AccountCreate(create) => {
            create.active.add_account_authority(null_account, 123);
        }
        other => panic!("expected an account_create_operation, got {other:?}"),
    }
    // operation tmp = std::move(op); wdump((tmp.which()));
    let tmp = op;
    assert_eq!(tmp.which(), 5); // account_create_operation's alternative
    match &tmp {
        Operation::AccountCreate(create) => {
            assert_eq!(create.active.account_auths.get(&null_account), Some(&123));
        }
        other => panic!("expected an account_create_operation, got {other:?}"),
    }
}

/// `genesis_allocation/genesis_and_persistence_bench`: build a genesis with
/// 10 witnesses and 2,000,000 accounts (30,000 in a debug build), open the
/// database, push 1,000,000 one-op blocks (1,000 in debug), close, reopen and
/// replay, then check every funded account's balance.
///
/// Not ported: it is a benchmark of database open/close/replay, sized for a
/// release build (millions of accounts and blocks), and it logs timings
/// rather than asserting them.
#[test]
#[ignore = "benchmark: 2M genesis accounts and 1M blocks in release mode (30k/1k in debug); it measures open, replay and close time"]
fn genesis_and_persistence_bench() {
    // The ported fixture the benchmark would build on: a database opened on a
    // genesis state, one block generated.
    let fixture = parity_vectors::database_fixture::DatabaseFixture::new();
    assert_eq!(fixture.db.head_block_num(), 1);
    // The C++ sets the genesis timestamp from GRAPHENE_TESTING_GENESIS_TIMESTAMP,
    // zeroes all fees, adds init0..init9 as witnesses/committee, and then:
    //
    //   const int account_count = 2000000;      // NDEBUG
    //   const int blocks_to_produce = 1000000;  // NDEBUG
    //   // debug: 30000 / 1000
    //
    // After opening the database it checks every account is empty:
    //
    //   for( int i = 11; i < account_count + 11; ++i)
    //      BOOST_CHECK(db.get_balance(account_id_type(i), asset_id_type()).amount == 0);
    //
    // It then pushes one transfer per block (skipping validation) and checks:
    //
    //   for( int i = 0; i < blocks_to_produce; ++i)
    //      BOOST_CHECK_EQUAL( 1, db.get_balance(account_id_type(i + 11), asset_id_type()).amount.value );
    //
    // Finally it replays the database from disk with all skip flags and checks:
    //
    //   for( int i = 0; i < blocks_to_produce; ++i)
    //      BOOST_CHECK( db.get_balance(account_id_type(i + 11), asset_id_type()).amount == 1 );
    //
    // The three timings (open, push, replay) are only logged.
}
