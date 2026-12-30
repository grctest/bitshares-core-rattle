//! Port of `tests/tests/block_tests.cpp`.
//!
//! The C++ file mixes `BOOST_AUTO_TEST_CASE`s that build their own bare
//! `database` with `BOOST_FIXTURE_TEST_CASE`s that use `database_fixture`. The
//! port does the same: the bare cases open a [`Database`] in a scratch
//! directory with [`open_database`], and the fixture cases build a
//! [`DatabaseFixture`] with `fixture_for`.
//!
//! | C++ | Here |
//! |---|---|
//! | `make_genesis()` | [`make_genesis`]: the fixture genesis without initial assets |
//! | `fc::temp_directory` | [`parity_vectors::util::scratch_dir`] |
//! | `clearable_block::clear()` | nothing: [`SignedBlock`] computes its id on demand |
//! | `db._popped_tx.clear()` | [`Database::clear_popped_transactions`] (added to chain-core) |
//!
//! `double_sign_check` catches `tx_duplicate_sig` as an `assert_exception`
//! whose message is the C++ class name: the protocol's `get_signature_keys`
//! reports a repeated signee that way instead of throwing the typed
//! `tx_duplicate_sig` exception. `tx_irrelevant_sig` is the typed protocol
//! exception, as in the C++.
//!
//! The C++ names `fork_db_tests`, `out_of_order_blocks` and
//! `witness_order_mc_test` are commented-out code or helpers in the C++ file,
//! not active test cases, so they have no same-named port.

use std::collections::BTreeMap;
use std::path::Path;

use chain_core::block_database::BlockDatabase;
use chain_core::database::Database;
use chain_core::global::GlobalPropertyObject;
use chain_core::governance::CommitteeMemberObject;
use chain_core::market::LimitOrderIndex;
use chain_genesis::genesis_state::GenesisState;
use db_core::index::Index;
use parity_vectors::database_fixture::{self, DatabaseFixture, SKIP_ALL};
use parity_vectors::keys;
use parity_vectors::{check, check_eq, check_gt, require_throw};
use platform_crypto::ecc::PrivateKey;
use protocol::asset::asset::Asset;
use protocol::asset::market::LimitOrderCreateOperation;
use protocol::auth::account::AccountUpdateOperation;
use protocol::auth::compat::PublicKey;
use protocol::core::base::{OperationResult, SignatureType, TimePointSec};
use protocol::core::block::SignedBlock;
use protocol::core::transaction::{
    PrivateKey as ProtocolPrivateKey, SignedTransaction, Transaction,
};
use protocol::types::ids::{AccountId, AssetId, WitnessId};

use crate::test_setup::fixture_for;

/// The core asset, `asset(amount)`.
fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `fc::ecc::private_key::regenerate(fc::sha256::hash(string("null_key")))`,
/// the fixture's `init_account_priv_key`.
fn null_key() -> PrivateKey {
    keys::null_private_key()
}

/// The protocol's opaque 32-byte key, from a platform key.
fn protocol_key(key: &PrivateKey) -> ProtocolPrivateKey {
    ProtocolPrivateKey(key.get_secret())
}

/// `make_genesis()` of `block_tests.cpp`: the fixture genesis (10 active
/// witnesses, min counts 9, zero fees) without initial assets.
fn make_genesis() -> GenesisState {
    let mut state =
        parity_vectors::genesis::test_genesis(keys::public_key_of(&null_key()), 10, true);
    // Unlike database_fixture's init_genesis, block_tests.cpp adds no assets.
    state.initial_assets.clear();
    state
}

/// `database db; db.open(data_dir.path(), genesis_loader, "TEST")`.
///
/// With `None` the database must already exist; the C++ passes an empty
/// genesis loader that is never called, which panics here.
fn open_database(data_dir: &Path, genesis: Option<&GenesisState>) -> Database {
    let prepared = genesis.map(|state| {
        let mut applied = state.clone();
        applied.initial_chain_id = parity_vectors::genesis::genesis_chain_id(state);
        applied
    });
    let mut db = Database::new();
    db.open(
        data_dir,
        |db| {
            let state = prepared
                .as_ref()
                .expect("the database is already initialized");
            parity_vectors::genesis::apply_genesis(db, state).map(|_| ())
        },
        "TEST",
    )
    .unwrap_or_else(|error| panic!("cannot open the database: {error}"));
    db
}

/// `sign(tx, key)` for a local transaction: append one compact signature.
fn sign_local(
    db: &Database,
    tx: &Transaction,
    signatures: &mut Vec<SignatureType>,
    key: &PrivateKey,
) {
    let chain_id = *db.get_chain_id();
    let digest = tx
        .sig_digest(&chain_id)
        .unwrap_or_else(|error| panic!("cannot digest the transaction: {error}"));
    let signature = key.sign_compact(digest.as_bytes(), true);
    signatures.push(SignatureType::new(signature.to_bytes()));
}

/// The signed form of a local transaction.
fn signed(tx: &Transaction, signatures: &[SignatureType]) -> SignedTransaction {
    SignedTransaction::new(tx.clone(), signatures.to_vec())
}

/// `db.generate_block(db.get_slot_time(1), db.get_scheduled_witness(1),
/// init_key, skip)` on a bare database.
fn generate_block(db: &mut Database, skip: u32) -> SignedBlock {
    let when = db.get_slot_time(1).unwrap();
    let witness = db.get_scheduled_witness(1).unwrap();
    db.generate_block(when, witness, &protocol_key(&null_key()), skip)
        .unwrap_or_else(|error| panic!("cannot generate a block: {error}"))
}

/// `BOOST_AUTO_TEST_CASE( block_database_test )`: storing and fetching blocks
/// by number and id, across a close and reopen.
#[test]
fn block_database_test() {
    let data_dir = parity_vectors::util::scratch_dir("block-database-test");

    let mut bdb = BlockDatabase::new();
    bdb.open(&data_dir).unwrap();
    check!(bdb.is_open());
    bdb.close();
    check!(!bdb.is_open());
    bdb.open(&data_dir).unwrap();

    // The C++ clearable_block caches its id; here the id is computed each
    // time, so clear() has no port.
    let mut b = SignedBlock::default();
    for i in 0..5u32 {
        if i > 0 {
            b.header.header.previous = b.header.id().unwrap();
        }
        b.header.header.witness = WitnessId::new(u64::from(i) + 1).unwrap();
        let id = b.header.id().unwrap();
        bdb.store(&id, &b).unwrap();

        let fetch = bdb.fetch_by_number(b.header.block_num());
        check!(fetch.is_some());
        check_eq!(
            fetch.unwrap().header.header.witness,
            b.header.header.witness
        );
        let fetch = bdb.fetch_by_number(i + 1);
        check!(fetch.is_some());
        check_eq!(
            fetch.unwrap().header.header.witness,
            b.header.header.witness
        );
        let fetch = bdb.fetch_optional(&id);
        check!(fetch.is_some());
        check_eq!(
            fetch.unwrap().header.header.witness,
            b.header.header.witness
        );
    }

    for i in 1..5u32 {
        let blk = bdb.fetch_by_number(i);
        check!(blk.is_some());
        let blk = blk.unwrap();
        check_eq!(
            blk.header.header.witness,
            WitnessId::new(u64::from(blk.header.block_num())).unwrap()
        );
    }

    let last = bdb.last();
    check!(last.is_some());
    check_eq!(last.unwrap().header.id().unwrap(), b.header.id().unwrap());

    bdb.close();
    bdb.open(&data_dir).unwrap();
    let last = bdb.last();
    check!(last.is_some());
    check_eq!(last.unwrap().header.id().unwrap(), b.header.id().unwrap());

    for i in 0..5u32 {
        let blk = bdb.fetch_by_number(i + 1);
        check!(blk.is_some());
        let blk = blk.unwrap();
        check_eq!(
            blk.header.header.witness,
            WitnessId::new(u64::from(blk.header.block_num())).unwrap()
        );
    }

    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( generate_empty_blocks )`: generating past the undo
/// history, reopening, popping back and generating 200 more.
#[test]
fn generate_empty_blocks() {
    let data_dir = parity_vectors::util::scratch_dir("generate-empty-blocks");
    let init_key = null_key();

    let mut b;
    let cutoff_block;
    let last_block;
    {
        let mut db = open_database(&data_dir, Some(&make_genesis()));
        b = db
            .generate_block(
                db.get_slot_time(1).unwrap(),
                db.get_scheduled_witness(1).unwrap(),
                &protocol_key(&init_key),
                Database::SKIP_NOTHING,
            )
            .unwrap();

        // n.b. we generate GRAPHENE_MIN_UNDO_HISTORY+1 extra blocks which
        // will be discarded on save.
        loop {
            check_eq!(db.head_block_id(), b.header.id().unwrap());
            let cur_witness = db.get_scheduled_witness(1).unwrap();
            b = db
                .generate_block(
                    db.get_slot_time(1).unwrap(),
                    cur_witness,
                    &protocol_key(&init_key),
                    Database::SKIP_NOTHING,
                )
                .unwrap();
            check_eq!(b.header.header.witness, cur_witness);
            let cutoff_height = db
                .get_dynamic_global_properties()
                .last_irreversible_block_num;
            if cutoff_height >= 200 {
                cutoff_block = db.fetch_block_by_number(cutoff_height).unwrap();
                last_block = db.head_block_num();
                break;
            }
        }
        db.close(true).unwrap();
    }
    {
        let mut db = open_database(&data_dir, None);
        check_eq!(db.head_block_num(), last_block);
        while db.head_block_num() > cutoff_block.header.block_num() {
            db.pop_block().unwrap();
        }
        b = cutoff_block;
        let cutoff_block_num = b.header.block_num();
        for _ in 0..200 {
            check_eq!(db.head_block_id(), b.header.id().unwrap());
            let cur_witness = db.get_scheduled_witness(1).unwrap();
            b = db
                .generate_block(
                    db.get_slot_time(1).unwrap(),
                    cur_witness,
                    &protocol_key(&init_key),
                    Database::SKIP_NOTHING,
                )
                .unwrap();
        }
        check_eq!(db.head_block_num(), cutoff_block_num + 200);
        db.close(false).unwrap();
    }
    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( undo_block )`: popping blocks restores the head
/// number and time.
#[test]
fn undo_block() {
    let data_dir = parity_vectors::util::scratch_dir("undo-block");
    let mut db = open_database(&data_dir, Some(&make_genesis()));
    let init_key = null_key();
    let mut time_stack: Vec<TimePointSec> = Vec::new();
    let mut now = TimePointSec::default();

    for _ in 0..5u32 {
        now = db.get_slot_time(1).unwrap();
        time_stack.push(now);
        db.generate_block(
            now,
            db.get_scheduled_witness(1).unwrap(),
            &protocol_key(&init_key),
            Database::SKIP_NOTHING,
        )
        .unwrap();
    }
    check_eq!(db.head_block_num(), 5);
    check_eq!(db.head_block_time(), now);
    for expected in [4u32, 3, 2] {
        db.pop_block().unwrap();
        time_stack.pop();
        now = *time_stack.last().unwrap();
        check_eq!(db.head_block_num(), expected);
        check_eq!(db.head_block_time(), now);
    }
    for _ in 0..5u32 {
        now = db.get_slot_time(1).unwrap();
        time_stack.push(now);
        db.generate_block(
            now,
            db.get_scheduled_witness(1).unwrap(),
            &protocol_key(&init_key),
            Database::SKIP_NOTHING,
        )
        .unwrap();
    }
    check_eq!(db.head_block_num(), 7);
    db.close(false).unwrap();
    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( optional_tapos, database_fixture )`: a transaction
/// with a zero reference block is accepted, a wrong one is not.
#[test]
fn optional_tapos() {
    let mut fixture = fixture_for("optional_tapos", "block_tests");
    parity_vectors::actors!(fixture, alice, bob);

    fixture.generate_block();

    fixture
        .transfer(AccountId::default(), alice.id, core(1_000_000))
        .unwrap();
    let alice_key = alice.private_key.clone();

    let mut tx = Transaction {
        operations: vec![protocol::core::operations::Operation::Transfer(
            protocol::ops::transfer::TransferOperation {
                from: alice.id,
                to: bob.id,
                amount: core(1000),
                ..protocol::ops::transfer::TransferOperation::default()
            },
        )],
        ..Transaction::default()
    };
    let mut signatures = Vec::new();
    database_fixture::set_expiration(&fixture.db, &mut tx);

    // ref_block_num=0, ref_block_prefix=0
    tx.ref_block_num = 0;
    tx.ref_block_prefix = 0;
    signatures.clear();
    sign_local(&fixture.db, &tx, &mut signatures, &alice_key);
    database_fixture::push_transaction(&mut fixture.db, &signed(&tx, &signatures), 0).unwrap();

    // proper ref_block_num, ref_block_prefix
    database_fixture::set_expiration(&fixture.db, &mut tx);
    signatures.clear();
    sign_local(&fixture.db, &tx, &mut signatures, &alice_key);
    database_fixture::push_transaction(&mut fixture.db, &signed(&tx, &signatures), 0).unwrap();

    // ref_block_num=0, ref_block_prefix=12345678
    tx.ref_block_num = 0;
    tx.ref_block_prefix = 0x1234_5678;
    signatures.clear();
    sign_local(&fixture.db, &tx, &mut signatures, &alice_key);
    require_throw!(database_fixture::push_transaction(
        &mut fixture.db,
        &signed(&tx, &signatures),
        0
    ));

    // ref_block_num=1, ref_block_prefix=12345678
    tx.ref_block_num = 1;
    tx.ref_block_prefix = 0x1234_5678;
    signatures.clear();
    sign_local(&fixture.db, &tx, &mut signatures, &alice_key);
    require_throw!(database_fixture::push_transaction(
        &mut fixture.db,
        &signed(&tx, &signatures),
        0
    ));

    // ref_block_num=9999, ref_block_prefix=12345678
    tx.ref_block_num = 9999;
    tx.ref_block_prefix = 0x1234_5678;
    signatures.clear();
    sign_local(&fixture.db, &tx, &mut signatures, &alice_key);
    require_throw!(database_fixture::push_transaction(
        &mut fixture.db,
        &signed(&tx, &signatures),
        0
    ));
}

/// `BOOST_FIXTURE_TEST_CASE( double_sign_check, database_fixture )`: a
/// transaction must be signed once, by a relevant key.
#[test]
fn double_sign_check() {
    let mut fixture = fixture_for("double_sign_check", "block_tests");
    fixture.generate_block();
    let alice = AccountId::default();
    parity_vectors::actor!(fixture, bob);
    let amount = core(1000);

    fixture.set_expiration();
    fixture.trx.operations = vec![protocol::core::operations::Operation::Transfer(
        protocol::ops::transfer::TransferOperation {
            from: alice,
            to: bob.id,
            amount,
            ..protocol::ops::transfer::TransferOperation::default()
        },
    )];
    fixture.set_fees();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();

    fixture.trx.operations.clear();
    fixture.trx.operations = vec![protocol::core::operations::Operation::Transfer(
        protocol::ops::transfer::TransferOperation {
            from: bob.id,
            to: alice,
            amount,
            ..protocol::ops::transfer::TransferOperation::default()
        },
    )];
    fixture.set_fees();
    fixture.validate().unwrap();

    // Not signing causes an exception.
    require_throw!(fixture.push_transaction_with(0));

    // Double-signing causes an exception.
    let bob_key = bob.private_key.clone();
    fixture.sign(&bob_key);
    fixture.sign(&bob_key);
    require_throw!(
        fixture.push_transaction_with(0),
        chain_core::database::ChainError::Exception(error)
            if error.code() == fc_base::exception::ExceptionKind::Assert.code()
                && error.what() == "tx_duplicate_sig"
    );

    // Signing with an extra, unused key fails.
    fixture.trx_signatures.pop();
    let bogus = keys::generate_private_key("bogus");
    fixture.sign(&bogus);
    require_throw!(
        fixture.push_transaction_with(0),
        chain_core::database::ChainError::Exception(error)
            if error.code() == protocol::ops::exceptions::TX_IRRELEVANT_SIG_CODE
    );

    // Signing once with the proper key passes.
    fixture.trx_signatures.pop();
    fixture.push_transaction_with(0).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( pop_block_twice, database_fixture )`: two pops
/// after a few blocks leave a consistent database.
#[test]
fn pop_block_twice() {
    let mut fixture = fixture_for("pop_block_twice", "block_tests");
    let skip_flags = Database::SKIP_WITNESS_SIGNATURE | Database::SKIP_TRANSACTION_SIGNATURES;
    let init_key = fixture.init_account_priv_key.clone();

    // Sam is the creator of accounts.
    let sam_key = keys::generate_private_key("sam");
    let sam = fixture
        .create_account("sam", keys::public_key_of(&sam_key))
        .unwrap();

    // Get a sane head block time.
    fixture.generate_block_with(skip_flags, &init_key, 0);

    let global_id = fixture.db.get_global_properties().base.id;
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |p| {
            p.parameters.committee_proposal_review_period = 3600;
        })
        .unwrap();

    // Transfer from the committee account to Sam.
    fixture
        .transfer(AccountId::default(), sam, core(100_000))
        .unwrap();

    fixture.generate_block_with(skip_flags, &init_key, 0);

    fixture
        .create_account("alice", protocol::auth::compat::PublicKey::default())
        .unwrap();
    fixture.generate_block_with(skip_flags, &init_key, 0);
    fixture
        .create_account("bob", protocol::auth::compat::PublicKey::default())
        .unwrap();
    fixture.generate_block_with(skip_flags, &init_key, 0);

    fixture.pop_block().unwrap();
    fixture.pop_block().unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( rsf_missed_blocks, database_fixture )`: the
/// recent-slots window and the witness participation rate after missed
/// blocks.
#[test]
fn rsf_missed_blocks() {
    let mut fixture = fixture_for("rsf_missed_blocks", "block_tests");
    fixture.generate_block();
    let init_key = fixture.init_account_priv_key.clone();

    let rsf = |fixture: &DatabaseFixture| -> String {
        let mut value = fixture
            .db
            .get_dynamic_global_properties()
            .recent_slots_filled
            .value();
        let mut result = String::new();
        result.reserve(128);
        for _ in 0..128 {
            result.push(if value & 1 != 0 { '1' } else { '0' });
            value >>= 1;
        }
        result
    };
    let pct = |x: u32| -> u32 { 10_000u64.wrapping_mul(u64::from(x)) as u32 / 128 };

    check_eq!(
        rsf(&fixture),
        "1111111111111111111111111111111111111111111111111111111111111111\
         1111111111111111111111111111111111111111111111111111111111111111"
    );
    check_eq!(fixture.db.witness_participation_rate().unwrap(), 10_000);

    for (missed, expected, rate) in [
        (
            1u32,
            "0111111111111111111111111111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            127u32,
        ),
        (
            1,
            "0101111111111111111111111111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            126,
        ),
        (
            2,
            "0010101111111111111111111111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            124,
        ),
        (
            3,
            "0001001010111111111111111111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            121,
        ),
        (
            5,
            "0000010001001010111111111111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            116,
        ),
        (
            8,
            "0000000010000010001001010111111111111111111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            108,
        ),
        (
            13,
            "0000000000000100000000100000100010010101111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            95,
        ),
    ] {
        fixture.generate_block_with(SKIP_ALL, &init_key, missed);
        check_eq!(rsf(&fixture), expected.to_string());
        check_eq!(fixture.db.witness_participation_rate().unwrap(), pct(rate));
    }

    for (expected, rate) in [
        (
            "1000000000000010000000010000010001001010111111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            95,
        ),
        (
            "1100000000000001000000001000001000100101011111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            95,
        ),
        (
            "1110000000000000100000000100000100010010101111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            95,
        ),
        (
            "1111000000000000010000000010000010001001010111111111111111111111\
             1111111111111111111111111111111111111111111111111111111111111111",
            95,
        ),
    ] {
        fixture.generate_block();
        check_eq!(rsf(&fixture), expected.to_string());
        check_eq!(fixture.db.witness_participation_rate().unwrap(), pct(rate));
    }

    fixture.generate_block_with(SKIP_ALL, &init_key, 64);
    check_eq!(
        rsf(&fixture),
        "0000000000000000000000000000000000000000000000000000000000000000\
         1111100000000000001000000001000001000100101011111111111111111111"
            .to_string()
    );
    check_eq!(fixture.db.witness_participation_rate().unwrap(), pct(31));

    fixture.generate_block_with(SKIP_ALL, &init_key, 32);
    check_eq!(
        rsf(&fixture),
        "0000000000000000000000000000000010000000000000000000000000000000\
         0000000000000000000000000000000001111100000000000001000000001000"
            .to_string()
    );
    check_eq!(fixture.db.witness_participation_rate().unwrap(), pct(8));
}

/// `BOOST_AUTO_TEST_CASE( undo_pending )`: clear_pending undoes the pending
/// transfers but keeps the committed block.
#[test]
fn undo_pending() {
    let data_dir = parity_vectors::util::scratch_dir("undo-pending");
    let mut db = open_database(&data_dir, Some(&make_genesis()));
    let init_key = null_key();
    let init_pub = keys::public_key_of(&init_key);

    let nathan_id = AccountId::from_object_id(
        db.get_index_type::<chain_core::account::AccountIndex>()
            .unwrap()
            .get_next_id(),
    )
    .unwrap();

    let mut t = protocol::ops::transfer::TransferOperation {
        to: AccountId::new(1).unwrap(),
        amount: core(10_000_000),
        ..protocol::ops::transfer::TransferOperation::default()
    };
    {
        let mut trx = Transaction::default();
        database_fixture::set_expiration(&db, &mut trx);
        trx.operations
            .push(protocol::core::operations::Operation::Transfer(t.clone()));
        database_fixture::push_transaction(&mut db, &signed(&trx, &[]), SKIP_ALL).unwrap();
        generate_block(&mut db, SKIP_ALL);
    }

    let mut trx = Transaction::default();
    database_fixture::set_expiration(&db, &mut trx);
    let cop = protocol::auth::account::AccountCreateOperation {
        registrar: protocol::types::config::TEMP_ACCOUNT,
        name: "nathan".to_string(),
        owner: parity_vectors::genesis::key_authority(1, init_pub.clone(), 1),
        ..protocol::auth::account::AccountCreateOperation::default()
    };
    let cop = protocol::auth::account::AccountCreateOperation {
        active: cop.owner.clone(),
        ..cop
    };
    trx.operations
        .push(protocol::core::operations::Operation::AccountCreate(cop));
    database_fixture::push_transaction(&mut db, &signed(&trx, &[]), SKIP_ALL).unwrap();

    generate_block(&mut db, Database::SKIP_NOTHING);

    check_eq!(
        db.get::<chain_core::account::AccountObject>(nathan_id.to_object_id())
            .unwrap()
            .name,
        "nathan"
    );

    trx.operations.clear();
    database_fixture::set_expiration(&db, &mut trx);
    t.fee = core(1);
    t.from = AccountId::new(1).unwrap();
    t.to = nathan_id;
    t.amount = core(5000);
    trx.operations
        .push(protocol::core::operations::Operation::Transfer(t.clone()));
    database_fixture::push_transaction(&mut db, &signed(&trx, &[]), SKIP_ALL).unwrap();
    trx.operations.clear();
    database_fixture::set_expiration(&db, &mut trx);
    trx.operations
        .push(protocol::core::operations::Operation::Transfer(t));
    database_fixture::push_transaction(&mut db, &signed(&trx, &[]), SKIP_ALL).unwrap();

    check_eq!(
        db.get_balance(nathan_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        10_000
    );
    db.clear_pending().unwrap();
    check_eq!(
        db.get_balance(nathan_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        0
    );
    db.close(false).unwrap();
    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( switch_forks_undo_create )`: a fork switch undoes a
/// pending account creation, and pushing it to the other fork commits it.
#[test]
fn switch_forks_undo_create() {
    let dir1 = parity_vectors::util::scratch_dir("switch-forks-undo-1");
    let dir2 = parity_vectors::util::scratch_dir("switch-forks-undo-2");
    let mut db1 = open_database(&dir1, Some(&make_genesis()));
    let mut db2 = open_database(&dir2, Some(&make_genesis()));
    check_eq!(db1.get_chain_id(), db2.get_chain_id());

    let init_key = null_key();
    let init_pub = keys::public_key_of(&init_key);
    let nathan_id = AccountId::from_object_id(
        db1.get_index_type::<chain_core::account::AccountIndex>()
            .unwrap()
            .get_next_id(),
    )
    .unwrap();

    let mut trx = Transaction::default();
    database_fixture::set_expiration(&db1, &mut trx);
    let cop = protocol::auth::account::AccountCreateOperation {
        registrar: protocol::types::config::TEMP_ACCOUNT,
        name: "nathan".to_string(),
        owner: parity_vectors::genesis::key_authority(1, init_pub, 1),
        ..protocol::auth::account::AccountCreateOperation::default()
    };
    let cop = protocol::auth::account::AccountCreateOperation {
        active: cop.owner.clone(),
        ..cop
    };
    trx.operations
        .push(protocol::core::operations::Operation::AccountCreate(cop));
    database_fixture::push_transaction(&mut db1, &signed(&trx, &[]), SKIP_ALL).unwrap();

    // generate blocks
    // db1 : A
    // db2 : B C D
    let _aw = db1.get_global_properties().active_witnesses.clone();
    generate_block(&mut db1, Database::SKIP_NOTHING);

    check_eq!(
        db1.get::<chain_core::account::AccountObject>(nathan_id.to_object_id())
            .unwrap()
            .name,
        "nathan"
    );

    let b = generate_block(&mut db2, Database::SKIP_NOTHING);
    db1.push_block(&b, 0).unwrap();
    let _aw = db2.get_global_properties().active_witnesses.clone();
    let b = generate_block(&mut db2, Database::SKIP_NOTHING);
    db1.push_block(&b, 0).unwrap();
    require_throw!(db2.get::<chain_core::account::AccountObject>(nathan_id.to_object_id()));
    // It is still in db1's pending state.
    db1.get::<chain_core::account::AccountObject>(nathan_id.to_object_id())
        .unwrap();
    // Clear it so that we can verify it was properly removed from pending.
    db1.clear_pending().unwrap();
    require_throw!(db1.get::<chain_core::account::AccountObject>(nathan_id.to_object_id()));

    database_fixture::push_transaction(&mut db2, &signed(&trx, &[]), SKIP_ALL).unwrap();

    let _aw = db2.get_global_properties().active_witnesses.clone();
    let b = generate_block(&mut db2, Database::SKIP_NOTHING);
    db1.push_block(&b, 0).unwrap();

    check_eq!(
        db1.get::<chain_core::account::AccountObject>(nathan_id.to_object_id())
            .unwrap()
            .name,
        "nathan"
    );
    check_eq!(
        db2.get::<chain_core::account::AccountObject>(nathan_id.to_object_id())
            .unwrap()
            .name,
        "nathan"
    );
    db1.close(false).unwrap();
    db2.close(false).unwrap();
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( duplicate_transactions )`: the same signed
/// transaction is rejected twice.
#[test]
fn duplicate_transactions() {
    let dir1 = parity_vectors::util::scratch_dir("duplicate-transactions-1");
    let dir2 = parity_vectors::util::scratch_dir("duplicate-transactions-2");
    let mut db1 = open_database(&dir1, Some(&make_genesis()));
    let mut db2 = open_database(&dir2, Some(&make_genesis()));
    check_eq!(db1.get_chain_id(), db2.get_chain_id());

    let skip_sigs = Database::SKIP_TRANSACTION_SIGNATURES;
    let init_key = null_key();
    let init_pub = keys::public_key_of(&init_key);

    let nathan_id = AccountId::from_object_id(
        db1.get_index_type::<chain_core::account::AccountIndex>()
            .unwrap()
            .get_next_id(),
    )
    .unwrap();

    let mut trx = Transaction::default();
    let mut signatures = Vec::new();
    database_fixture::set_expiration(&db1, &mut trx);
    let cop = protocol::auth::account::AccountCreateOperation {
        name: "nathan".to_string(),
        owner: parity_vectors::genesis::key_authority(1, init_pub, 1),
        ..protocol::auth::account::AccountCreateOperation::default()
    };
    let cop = protocol::auth::account::AccountCreateOperation {
        active: cop.owner.clone(),
        ..cop
    };
    trx.operations
        .push(protocol::core::operations::Operation::AccountCreate(cop));
    sign_local(&db1, &trx, &mut signatures, &init_key);
    database_fixture::push_transaction(&mut db1, &signed(&trx, &signatures), skip_sigs).unwrap();

    trx = Transaction::default();
    signatures.clear();
    database_fixture::set_expiration(&db1, &mut trx);
    trx.operations
        .push(protocol::core::operations::Operation::Transfer(
            protocol::ops::transfer::TransferOperation {
                to: nathan_id,
                amount: core(500),
                ..protocol::ops::transfer::TransferOperation::default()
            },
        ));
    sign_local(&db1, &trx, &mut signatures, &init_key);
    database_fixture::push_transaction(&mut db1, &signed(&trx, &signatures), skip_sigs).unwrap();

    require_throw!(database_fixture::push_transaction(
        &mut db1,
        &signed(&trx, &signatures),
        skip_sigs
    ));

    let b = generate_block(&mut db1, skip_sigs);
    database_fixture::push_block(&mut db2, &b, skip_sigs).unwrap();

    require_throw!(database_fixture::push_transaction(
        &mut db1,
        &signed(&trx, &signatures),
        skip_sigs
    ));
    require_throw!(database_fixture::push_transaction(
        &mut db2,
        &signed(&trx, &signatures),
        skip_sigs
    ));
    check_eq!(
        db1.get_balance(nathan_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    check_eq!(
        db2.get_balance(nathan_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    db1.close(false).unwrap();
    db2.close(false).unwrap();
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( tapos )`: a transaction expires one block after its
/// reference block.
#[test]
fn tapos() {
    let dir = parity_vectors::util::scratch_dir("tapos");
    let mut db = open_database(&dir, Some(&make_genesis()));
    let init_key = null_key();
    let init_pub = keys::public_key_of(&init_key);
    let init1 = parity_vectors::genesis::account_by_name(&db, "init1").unwrap();

    generate_block(&mut db, Database::SKIP_NOTHING);

    let mut trx = Transaction::default();
    // This transaction must be in the next block after its reference, or it
    // is invalid.
    trx.set_expiration(db.head_block_time());
    trx.set_reference_block(&db.head_block_id());

    let nathan_id = AccountId::from_object_id(
        db.get_index_type::<chain_core::account::AccountIndex>()
            .unwrap()
            .get_next_id(),
    )
    .unwrap();
    let cop = protocol::auth::account::AccountCreateOperation {
        registrar: init1,
        name: "nathan".to_string(),
        owner: parity_vectors::genesis::key_authority(1, init_pub, 1),
        ..protocol::auth::account::AccountCreateOperation::default()
    };
    let cop = protocol::auth::account::AccountCreateOperation {
        active: cop.owner.clone(),
        ..cop
    };
    trx.operations
        .push(protocol::core::operations::Operation::AccountCreate(cop));
    let mut signatures = Vec::new();
    sign_local(&db, &trx, &mut signatures, &init_key);
    database_fixture::push_transaction(&mut db, &signed(&trx, &signatures), 0).unwrap();
    generate_block(&mut db, Database::SKIP_NOTHING);

    trx.operations.clear();
    signatures.clear();
    trx.operations
        .push(protocol::core::operations::Operation::Transfer(
            protocol::ops::transfer::TransferOperation {
                to: nathan_id,
                amount: core(50),
                ..protocol::ops::transfer::TransferOperation::default()
            },
        ));
    sign_local(&db, &trx, &mut signatures, &init_key);
    // relative_expiration is 1, but the ref block is 2 blocks old, so this
    // should fail.
    require_throw!(database_fixture::push_transaction(
        &mut db,
        &signed(&trx, &signatures),
        Database::SKIP_TRANSACTION_SIGNATURES
    ));
    database_fixture::set_expiration(&db, &mut trx);
    signatures.clear();
    sign_local(&db, &trx, &mut signatures, &init_key);
    database_fixture::push_transaction(
        &mut db,
        &signed(&trx, &signatures),
        Database::SKIP_TRANSACTION_SIGNATURES,
    )
    .unwrap();
    db.close(false).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( maintenance_interval, database_fixture )`: the
/// parameters and the elected sets only change at the maintenance block.
#[test]
fn maintenance_interval() {
    let mut fixture = fixture_for("maintenance_interval", "block_tests");
    fixture.generate_block();
    check_eq!(fixture.db.head_block_num(), 2);

    let maintenance_time = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    check_gt!(
        maintenance_time.sec_since_epoch(),
        fixture.db.head_block_time().sec_since_epoch()
    );
    let initial_properties = fixture.db.get_global_properties().clone();
    let nathan = fixture
        .create_account("nathan", PublicKey::default())
        .unwrap();
    fixture.upgrade_to_lifetime_member(nathan).unwrap();
    let nathans_committee_member = fixture.create_committee_member(nathan).unwrap();
    let committee_vote_id = fixture
        .db
        .get::<CommitteeMemberObject>(nathans_committee_member.to_object_id())
        .unwrap()
        .vote_id;
    {
        let mut op = AccountUpdateOperation {
            account: nathan,
            new_options: Some(fixture.account(nathan).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options
            .as_mut()
            .unwrap()
            .votes
            .insert(committee_vote_id);
        fixture.trx.operations = vec![protocol::core::operations::Operation::AccountUpdate(op)];
        fixture.push_transaction().unwrap();
        fixture.trx.operations.clear();
    }
    fixture
        .transfer(AccountId::default(), nathan, core(5000))
        .unwrap();

    let jump = maintenance_time.sec_since_epoch()
        - u32::from(initial_properties.parameters.block_interval);
    fixture
        .generate_blocks_until(TimePointSec::new(jump), true, SKIP_ALL)
        .unwrap();
    check_eq!(
        fixture
            .db
            .get_global_properties()
            .parameters
            .maximum_transaction_size,
        initial_properties.parameters.maximum_transaction_size
    );
    check_eq!(
        fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            .sec_since_epoch(),
        fixture.db.head_block_time().sec_since_epoch()
            + u32::from(fixture.db.get_global_properties().parameters.block_interval)
    );
    check!(
        fixture.db.get_global_properties().active_witnesses == initial_properties.active_witnesses
    );
    check!(
        fixture.db.get_global_properties().active_committee_members
            == initial_properties.active_committee_members
    );

    fixture.generate_block();

    let new_properties = fixture.db.get_global_properties().clone();
    check!(new_properties.active_committee_members != initial_properties.active_committee_members);
    check!(
        new_properties
            .active_committee_members
            .iter()
            .any(|id| *id == nathans_committee_member)
    );
    check_eq!(
        fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            .sec_since_epoch(),
        maintenance_time.sec_since_epoch() + new_properties.parameters.maintenance_interval
    );
    let maintenance_time = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    check_gt!(
        maintenance_time.sec_since_epoch(),
        fixture.db.head_block_time().sec_since_epoch()
    );
    fixture.db.close(false).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( limit_order_expiration, database_fixture )`: an
/// expired limit order returns its funds.
#[test]
fn limit_order_expiration() {
    let mut fixture = fixture_for("limit_order_expiration", "block_tests");
    // Get a sane head block time.
    fixture.generate_block();

    let test = crate::helpers::create_bitasset_cpp_defaults(&mut fixture, "MIATEST");
    let core_id = AssetId::default();
    let nathan = fixture
        .create_account("nathan", PublicKey::default())
        .unwrap();
    let committee = AccountId::default();

    fixture.transfer(committee, nathan, core(50_000)).unwrap();

    check_eq!(fixture.get_balance(nathan, core_id), 50_000);

    let op = LimitOrderCreateOperation {
        seller: nathan,
        amount_to_sell: core(500),
        min_to_receive: fixture.asset(test).unwrap().amount(500),
        expiration: fc_base::time::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 10,
        ),
        ..LimitOrderCreateOperation::default()
    };
    let expiration = op.expiration;
    fixture.set_expiration();
    fixture.trx.operations = vec![protocol::core::operations::Operation::LimitOrderCreate(op)];
    let ptrx = fixture.push_transaction().unwrap();

    check_eq!(fixture.get_balance(nathan, core_id), 49_500);

    let ptrx_id = match ptrx.operation_results.last() {
        Some(OperationResult::ObjectId(id)) => *id,
        other => panic!("unexpected operation result {other:?}"),
    };
    let limit_index = fixture.db.get_index_type::<LimitOrderIndex>().unwrap();
    let limit_id = {
        let mut iter = limit_index.indices().by_id.iter();
        let first = iter.next();
        check!(first.is_some());
        *first.unwrap().0
    };
    check_eq!(limit_id, ptrx_id);
    check!(fixture.db.find_object(limit_id).is_some());
    check_eq!(fixture.get_balance(nathan, core_id), 49_500);

    fixture
        .generate_blocks_until(TimePointSec::from(expiration), false, SKIP_ALL)
        .unwrap();
    // The objects are re-read, as the C++ takes fresh references.
    let _test = fixture.get_asset("MIATEST").unwrap();
    let _core = AssetId::default();
    let _nathan = fixture.get_account("nathan").unwrap();
    let _committee = AccountId::default();

    check!(fixture.db.find_object(limit_id).is_none());
    check_eq!(fixture.get_balance(nathan, core_id), 50_000);
}

/// `BOOST_AUTO_TEST_CASE( fork_blocks )`: two databases on different forks,
/// with the longest fork winning and the losing blocks staying on disk.
#[test]
fn fork_blocks() {
    let dir1 = parity_vectors::util::scratch_dir("fork-blocks-1");
    let dir2 = parity_vectors::util::scratch_dir("fork-blocks-2");
    let mut db1 = open_database(&dir1, Some(&make_genesis()));
    let mut db2 = open_database(&dir2, Some(&make_genesis()));
    check_eq!(db1.get_chain_id(), db2.get_chain_id());

    let init_key = null_key();

    {
        let now = TimePointSec::new(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as u32,
        );
        let first_slot = db1.get_slot_at_time(now).unwrap();
        let b = db1
            .generate_block(
                db1.get_slot_time(first_slot).unwrap(),
                db1.get_scheduled_witness(first_slot).unwrap(),
                &protocol_key(&init_key),
                Database::SKIP_NOTHING,
            )
            .unwrap();
        database_fixture::push_block(&mut db2, &b, 0).unwrap();
    }

    // Adding blocks 2 through 11.
    for _ in 1..=10u32 {
        let b = generate_block(&mut db1, Database::SKIP_NOTHING);
        database_fixture::push_block(&mut db2, &b, 0).unwrap();
    }

    for j in [0u32, 4] {
        // Add blocks 12 through 14 to db1 only.
        for _ in 12 + j..=14 + j {
            generate_block(&mut db1, Database::SKIP_NOTHING);
        }
        let db1_tip = db1.head_block_id();

        // Add 3 different blocks to db2 only.
        let mut next_slot = 3u32;
        for _ in 12 + j..=14 + j {
            let b = db2
                .generate_block(
                    db2.get_slot_time(next_slot).unwrap(),
                    db2.get_scheduled_witness(next_slot).unwrap(),
                    &protocol_key(&init_key),
                    Database::SKIP_NOTHING,
                )
                .unwrap();
            next_slot = 1;
            // Notify both databases of the new block: only db2 should switch
            // to the new fork, db1 should not.
            database_fixture::push_block(&mut db1, &b, 0).unwrap();
            check_eq!(db1.head_block_id(), db1_tip);
            check_eq!(db2.head_block_id(), b.header.id().unwrap());
        }

        // The two databases are on distinct forks now, at the same height.
        check_eq!(db1.head_block_num(), 14 + j);
        check_eq!(db2.head_block_num(), 14 + j);
        check!(db1.head_block_id() != db2.head_block_id());

        // Make a block on db2, make it invalid, then pass it to db1 and assert
        // that db1 doesn't switch to the new fork.
        let good_block;
        {
            let mut b = generate_block(&mut db2, Database::SKIP_NOTHING);
            good_block = b.clone();
            b.transactions
                .push(protocol::core::transaction::ProcessedTransaction::new(
                    SignedTransaction::new(
                        Transaction {
                            operations: vec![protocol::core::operations::Operation::Transfer(
                                protocol::ops::transfer::TransferOperation::default(),
                            )],
                            ..Transaction::default()
                        },
                        Vec::new(),
                    ),
                ));
            let digest = b.header.digest().unwrap();
            let signature = init_key.sign_compact(digest.as_bytes(), true);
            b.header.witness_signature = SignatureType::new(signature.to_bytes());
            check_eq!(b.header.block_num(), 15 + j);
            require_throw!(database_fixture::push_block(&mut db1, &b, 0));

            // At this point, fetch_block_by_number fetches the block from
            // fork_db, so it cannot reproduce the issue fixed in PR #938.
            let mut previous_block = db1.fetch_block_by_number(1);
            check!(previous_block.is_some());
            let db1_blocks = db1.head_block_num();
            for curr_block_num in 2..=db1_blocks {
                let curr_block = db1.fetch_block_by_number(curr_block_num);
                check!(curr_block.is_some());
                let curr_block = curr_block.unwrap();
                check_eq!(
                    curr_block.header.header.previous,
                    previous_block.as_ref().unwrap().header.id().unwrap()
                );
                previous_block = Some(curr_block);
            }
        }
        check_eq!(db1.head_block_num(), 14 + j);
        check_eq!(db1.head_block_id(), db1_tip);

        if j == 0 {
            // db1 switches to the new fork with the good block.
            check_eq!(db2.head_block_num(), 15 + j);
            database_fixture::push_block(&mut db1, &good_block, 0).unwrap();
            check_eq!(db1.head_block_id(), db2.head_block_id());
        }
    }

    // Generate more blocks to push the forked blocks out of fork_db.
    for _ in 1..=50u32 {
        generate_block(&mut db1, Database::SKIP_NOTHING);
    }

    // PR #938: make sure the database is in a good state.
    {
        let mut previous_block = db1.fetch_block_by_number(1);
        check!(previous_block.is_some());
        let db1_blocks = db1.head_block_num();
        for curr_block_num in 2..=db1_blocks {
            let curr_block = db1.fetch_block_by_number(curr_block_num);
            check!(curr_block.is_some());
            let curr_block = curr_block.unwrap();
            check_eq!(
                curr_block.header.header.previous,
                previous_block.as_ref().unwrap().header.id().unwrap()
            );
            previous_block = Some(curr_block);
        }
    }
    db1.close(false).unwrap();
    db2.close(false).unwrap();
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

/// `BOOST_AUTO_TEST_CASE( genesis_reserve_ids )`: the genesis reserves the
/// special accounts and assets, so the first real ones get the configured ids.
#[test]
fn genesis_reserve_ids() {
    let data_dir = parity_vectors::util::scratch_dir("genesis-reserve-ids");
    let num_special_accounts = 100u32;
    let num_special_assets = 30u32;

    let mut genesis = make_genesis();
    genesis.immutable_parameters.num_special_accounts = num_special_accounts;
    genesis.immutable_parameters.num_special_assets = num_special_assets;
    let usd = chain_genesis::genesis_state::InitialAsset {
        symbol: "USD".to_string(),
        issuer_name: "init0".to_string(),
        description: "federally floated".to_string(),
        precision: 4,
        max_supply: fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
        accumulated_fees: fc_base::safe::Safe::new(0),
        is_bitasset: true,
        collateral_records: Vec::new(),
    };
    genesis.initial_assets.push(usd);

    let mut db = open_database(&data_dir, Some(&genesis));

    let account_idx = db
        .get_index_type::<chain_core::account::AccountIndex>()
        .unwrap();
    let acct_itr = account_idx.indices().by_name.find(&"init0".to_string());
    check!(acct_itr.is_some());
    check_eq!(
        AccountId::from_object_id(*acct_itr.unwrap()).unwrap(),
        AccountId::new(u64::from(num_special_accounts)).unwrap()
    );

    let asset_idx = db
        .get_index_type::<chain_core::asset::AssetIndex>()
        .unwrap();
    let asset_itr = asset_idx.indices().by_symbol.find(&"USD".to_string());
    check!(asset_itr.is_some());
    check_eq!(
        AssetId::from_object_id(*asset_itr.unwrap()).unwrap(),
        AssetId::new(u64::from(num_special_assets)).unwrap()
    );
    db.close(false).unwrap();
    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( miss_many_blocks, database_fixture )`: skipping
/// many slots at once charges no witness (the C++ caps the loop at the
/// schedule size).
#[test]
fn miss_many_blocks() {
    let mut fixture = fixture_for("miss_many_blocks", "block_tests");

    // Witnesses scheduled incorrectly in genesis block - reschedule.
    let schedule_len = fixture
        .db
        .get_witness_schedule_object()
        .current_shuffled_witnesses
        .len() as u32;
    fixture.generate_blocks(schedule_len);
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    let get_misses = |fixture: &DatabaseFixture| -> BTreeMap<WitnessId, i64> {
        let mut misses = BTreeMap::new();
        for witness_id in fixture
            .db
            .get_witness_schedule_object()
            .current_shuffled_witnesses
            .clone()
        {
            misses.insert(
                witness_id,
                fixture
                    .db
                    .get::<chain_core::governance::WitnessObject>(witness_id.to_object_id())
                    .unwrap()
                    .total_missed,
            );
        }
        misses
    };
    fixture.generate_block();
    fixture.generate_block();
    fixture.generate_block();
    let missed_before = get_misses(&fixture);
    // Miss 9 maintenance intervals.
    let target = TimePointSec::new(
        fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            .sec_since_epoch()
            + fixture
                .db
                .get_global_properties()
                .parameters
                .maintenance_interval
                .wrapping_mul(9),
    );
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.generate_block();
    fixture.generate_block();
    let missed_after = get_misses(&fixture);
    check_eq!(missed_before.len(), missed_after.len());
    for (witness, missed) in &missed_before {
        let after = missed_after.get(witness);
        check!(after.is_some());
        check_eq!(*missed, *after.unwrap());
    }
}

/// `BOOST_FIXTURE_TEST_CASE( temp_account_balance, database_fixture )`: the
/// temp account's balance after an order is placed through it.
#[test]
fn temp_account_balance() {
    let mut fixture = fixture_for("temp_account_balance", "block_tests");
    parity_vectors::actor!(fixture, alice);
    fixture.fund(alice.id, core(500_000)).unwrap();
    fixture.create_user_issued_asset("UIA").unwrap();

    fixture.generate_block();
    fixture.set_expiration();

    let top = protocol::ops::transfer::TransferOperation {
        amount: core(1000),
        from: alice.id,
        to: protocol::types::config::TEMP_ACCOUNT,
        ..protocol::ops::transfer::TransferOperation::default()
    };
    fixture
        .trx
        .operations
        .push(protocol::core::operations::Operation::Transfer(top.clone()));

    let loc = LimitOrderCreateOperation {
        amount_to_sell: top.amount,
        expiration: fc_base::time::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1,
        ),
        seller: protocol::types::config::TEMP_ACCOUNT,
        min_to_receive: Asset::new(1000, AssetId::new(1).unwrap()),
        ..LimitOrderCreateOperation::default()
    };
    fixture
        .trx
        .operations
        .push(protocol::core::operations::Operation::LimitOrderCreate(loc));
    let alice_key = alice.private_key.clone();
    fixture.sign(&alice_key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    fixture.generate_block();
    fixture.generate_block();
    fixture.generate_block();

    let top = protocol::ops::transfer::TransferOperation {
        to: protocol::types::config::COMMITTEE_ACCOUNT,
        ..top
    };
    fixture
        .trx
        .operations
        .push(protocol::core::operations::Operation::Transfer(top));
    fixture.set_expiration();
    fixture.trx_signatures.clear();
    fixture.sign(&alice_key);
    fixture.push_transaction().unwrap();

    check!(fixture.get_balance(protocol::types::config::TEMP_ACCOUNT, AssetId::default()) > 0);
}

/// `BOOST_FIXTURE_TEST_CASE( miss_some_blocks, database_fixture )`: missed
/// slots are charged to the scheduled witnesses.
#[test]
fn miss_some_blocks() {
    let mut fixture = fixture_for("miss_some_blocks", "block_tests");

    // Witnesses scheduled incorrectly in genesis block - reschedule.
    let schedule_len = fixture
        .db
        .get_witness_schedule_object()
        .current_shuffled_witnesses
        .len() as u32;
    fixture.generate_blocks(schedule_len);
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    let witnesses = fixture
        .db
        .get_witness_schedule_object()
        .current_shuffled_witnesses
        .clone();
    // INITIAL_WITNESS_COUNT of database_fixture.hpp.
    const INITIAL_WITNESS_COUNT: usize = 9;
    check_eq!(INITIAL_WITNESS_COUNT, witnesses.len());
    // The fixture constructor calls generate_block once, signed by
    // witnesses[0].
    fixture.generate_block(); // witnesses[1]
    fixture.generate_block(); // witnesses[2]
    for id in &witnesses {
        check_eq!(
            fixture
                .db
                .get::<chain_core::governance::WitnessObject>(id.to_object_id())
                .unwrap()
                .total_missed,
            0
        );
    }
    // generate_blocks generates another block *now* (witnesses[3]) and one at
    // now+9 blocks (witnesses[12%9]).
    let interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let target = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + interval * 9);
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    // i. e. 7 blocks are missed in between by witness[4..11%9].
    for (i, id) in witnesses.iter().enumerate() {
        let expected = if (i + 6) % 9 < 2 { 0 } else { 1 };
        check_eq!(
            fixture
                .db
                .get::<chain_core::governance::WitnessObject>(id.to_object_id())
                .unwrap()
                .total_missed,
            expected
        );
    }
}

/// `BOOST_FIXTURE_TEST_CASE( tapos_rollover, database_fixture )`: a reference
/// block stays usable across the 16-bit reference-number rollover.
#[test]
fn tapos_rollover() {
    let mut fixture = fixture_for("tapos_rollover", "block_tests");
    parity_vectors::actors!(fixture, alice, bob);

    let committee = fixture.committee_account;
    fixture.transfer(committee, alice.id, core(10_000)).unwrap();
    fixture.generate_block();

    // Generate up to block 0xFF00.
    fixture.generate_blocks(0xFF00);

    // Transfer money at/about 0xFF00.
    let interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let mut xfer_tx = Transaction {
        operations: vec![protocol::core::operations::Operation::Transfer(
            protocol::ops::transfer::TransferOperation {
                from: alice.id,
                to: bob.id,
                amount: core(1000),
                ..protocol::ops::transfer::TransferOperation::default()
            },
        )],
        ..Transaction::default()
    };
    let alice_key = alice.private_key.clone();
    xfer_tx.set_expiration(TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 0x1000 * interval,
    ));
    xfer_tx.set_reference_block(&fixture.db.head_block_id());

    let mut signatures = Vec::new();
    sign_local(&fixture.db, &xfer_tx, &mut signatures, &alice_key);
    database_fixture::push_transaction(&mut fixture.db, &signed(&xfer_tx, &signatures), 0).unwrap();
    fixture.generate_block();

    // Sign new tx's.
    xfer_tx.set_expiration(TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 0x1000 * interval,
    ));
    xfer_tx.set_reference_block(&fixture.db.head_block_id());
    signatures.clear();
    sign_local(&fixture.db, &xfer_tx, &mut signatures, &alice_key);

    // Generate up to block 0x10010.
    fixture.generate_blocks(0x110);

    // Transfer at/about block 0x10010 using a reference block at/about 0xFF00.
    database_fixture::push_transaction(&mut fixture.db, &signed(&xfer_tx, &signatures), 0).unwrap();
    fixture.generate_block();
}

/// `BOOST_FIXTURE_TEST_CASE( block_size_test, database_fixture )`: a block
/// larger than the maximum block size is rejected, and a normal block still
/// generates.
#[test]
fn block_size_test() {
    let mut fixture = fixture_for("block_size_test", "block_tests");
    parity_vectors::actors!(fixture, alice, bob);

    let key = keys::generate_private_key("null_key");
    let committee = fixture.committee_account;
    fixture
        .transfer(committee, alice.id, core(10_000_000))
        .unwrap();
    fixture.generate_block();

    let default_block_header_size =
        fc_io::raw::pack_size(&protocol::core::block::SignedBlockHeader::default()).unwrap()
            as usize;
    let block_interval = fixture.db.get_global_properties().parameters.block_interval;
    let gpo_id = fixture.db.get_global_properties().base.id;

    let mut large_block_count = 0u32;
    let mut i = 90u64;
    while i <= 230 {
        if i > 120 && i < 200 {
            // Skip some.
            i = 200;
        }

        // Temporarily disable the undo database and change the max block size.
        fixture.db.undo_db.disable();
        fixture
            .db
            .modify::<GlobalPropertyObject, _>(gpo_id, |p| {
                p.parameters.maximum_block_size = (default_block_header_size + i as usize) as u32;
            })
            .unwrap();
        fixture.db.undo_db.enable();
        let maximum_block_size = fixture
            .db
            .get_global_properties()
            .parameters
            .maximum_block_size;

        // Push a transaction.
        let mut xfer_tx = Transaction {
            operations: vec![protocol::core::operations::Operation::Transfer(
                protocol::ops::transfer::TransferOperation {
                    from: alice.id,
                    to: bob.id,
                    amount: core(i as i64),
                    ..protocol::ops::transfer::TransferOperation::default()
                },
            )],
            ..Transaction::default()
        };
        xfer_tx.set_expiration(TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 0x1000 * u32::from(block_interval),
        ));
        xfer_tx.set_reference_block(&fixture.db.head_block_id());
        let alice_key = alice.private_key.clone();
        let mut signatures = Vec::new();
        sign_local(&fixture.db, &xfer_tx, &mut signatures, &alice_key);
        let signed_tx = signed(&xfer_tx, &signatures);
        let processed_tx =
            database_fixture::push_transaction(&mut fixture.db, &signed_tx, Database::SKIP_NOTHING)
                .unwrap();

        // Sign a temporary block.
        let mut maybe_large_block = SignedBlock::default();
        maybe_large_block.transactions.push(processed_tx);
        maybe_large_block.header.header.previous = fixture.db.head_block_id();
        maybe_large_block.header.header.timestamp = fixture.db.get_slot_time(1).unwrap();
        maybe_large_block.header.header.transaction_merkle_root =
            maybe_large_block.calculate_merkle_root().unwrap();
        maybe_large_block.header.header.witness = fixture.db.get_scheduled_witness(1).unwrap();
        {
            let digest = maybe_large_block.header.digest().unwrap();
            let signature = key.sign_compact(digest.as_bytes(), true);
            maybe_large_block.header.witness_signature = SignatureType::new(signature.to_bytes());
        }
        let maybe_large_block_size = fc_io::raw::pack_size(&maybe_large_block).unwrap();

        // Pushing it should fail if it is too large.
        if maybe_large_block_size > maximum_block_size as usize {
            large_block_count += 1;
            parity_vectors::check_throw!(fixture.db.push_block(&maybe_large_block, 0));
        }

        // Generate a block normally.
        let _good_block = fixture.generate_block_with(Database::SKIP_NOTHING, &key, 0);
        i += 1;
    }
    // Make sure we tested pushing a large block at least once.
    check_gt!(large_block_count, 0u32);
}

/// `db.generate_block(slot 1, witness 1, key, skip)` for a bare database.
fn generate_block_with_key(db: &mut Database, key: &PrivateKey, skip: u32) -> SignedBlock {
    let when = db.get_slot_time(1).unwrap();
    let witness = db.get_scheduled_witness(1).unwrap();
    db.generate_block(when, witness, &protocol_key(key), skip)
        .unwrap_or_else(|error| panic!("cannot generate a block: {error}"))
}

/// `BOOST_AUTO_TEST_CASE( change_signing_key_test )`: witness signing-key
/// updates apply in the same block they are generated in, survive a pop and a
/// reopen, and can be changed again.
#[test]
fn change_signing_key_test() {
    let data_dir = parity_vectors::util::scratch_dir("change-signing-key");
    let init_key = null_key();
    let init_pub = keys::public_key_of(&init_key);
    let new_key = keys::generate_private_key("new_key");
    let new_pub = keys::public_key_of(&new_key);

    let mut key_map: BTreeMap<PublicKey, PrivateKey> = BTreeMap::new();
    key_map.insert(init_pub, init_key.clone());
    key_map.insert(new_pub.clone(), new_key.clone());

    let change_signing_key = |db: &mut Database, wit: WitnessId, new_signing_key: PublicKey| {
        let witness_account = db
            .get::<chain_core::governance::WitnessObject>(wit.to_object_id())
            .unwrap()
            .witness_account;
        let wuop = protocol::ops::governance::WitnessUpdateOperation {
            witness_account,
            witness: wit,
            new_signing_key: Some(new_signing_key),
            ..protocol::ops::governance::WitnessUpdateOperation::default()
        };
        let mut tx = Transaction::default();
        tx.set_reference_block(&db.head_block_id());
        tx.set_expiration(TimePointSec::new(
            db.head_block_time().sec_since_epoch()
                + 0x1000 * u32::from(db.get_global_properties().parameters.block_interval),
        ));
        tx.operations
            .push(protocol::core::operations::Operation::WitnessUpdate(wuop));
        let mut signatures = Vec::new();
        sign_local(db, &tx, &mut signatures, &init_key);
        database_fixture::push_transaction(db, &signed(&tx, &signatures), 0).unwrap();
    };

    {
        let mut db = open_database(&data_dir, Some(&make_genesis()));

        // Generate some empty blocks with init keys.
        for _ in 0..30u32 {
            generate_block(&mut db, Database::SKIP_NOTHING);
        }

        // Generate some blocks and change keys in the same block.
        for _ in 0..9u32 {
            let next_witness = db.get_scheduled_witness(1).unwrap();
            let current_key = db
                .get::<chain_core::governance::WitnessObject>(next_witness.to_object_id())
                .unwrap()
                .signing_key
                .clone();
            change_signing_key(&mut db, next_witness, new_pub.clone());
            let signing_key = key_map
                .get(&current_key)
                .expect("the witness key is known")
                .clone();
            generate_block_with_key(&mut db, &signing_key, Database::SKIP_NOTHING);
        }

        // Pop a few blocks and clear pending; some signing keys should be
        // changed back.
        for _ in 0..4u32 {
            db.pop_block().unwrap();
        }
        db.clear_popped_transactions();
        db.clear_pending().unwrap();

        // Generate a few blocks and change keys in the same block.
        for _ in 0..2u32 {
            let next_witness = db.get_scheduled_witness(1).unwrap();
            let current_key = db
                .get::<chain_core::governance::WitnessObject>(next_witness.to_object_id())
                .unwrap()
                .signing_key
                .clone();
            change_signing_key(&mut db, next_witness, new_pub.clone());
            let signing_key = key_map
                .get(&current_key)
                .expect("the witness key is known")
                .clone();
            generate_block_with_key(&mut db, &signing_key, Database::SKIP_NOTHING);
        }

        // Generate some blocks but don't change a key.
        for _ in 0..25u32 {
            let next_witness = db.get_scheduled_witness(1).unwrap();
            let current_key = db
                .get::<chain_core::governance::WitnessObject>(next_witness.to_object_id())
                .unwrap()
                .signing_key
                .clone();
            let signing_key = key_map
                .get(&current_key)
                .expect("the witness key is known")
                .clone();
            generate_block_with_key(&mut db, &signing_key, Database::SKIP_NOTHING);
        }

        // Close the database, flushing all data to disk.
        db.close(false).unwrap();
    }
    {
        // Reopen the database; all data should be unchanged.
        let mut db = open_database(&data_dir, None);
        for _ in 0..25u32 {
            let next_witness = db.get_scheduled_witness(1).unwrap();
            let current_key = db
                .get::<chain_core::governance::WitnessObject>(next_witness.to_object_id())
                .unwrap()
                .signing_key
                .clone();
            change_signing_key(&mut db, next_witness, new_pub.clone());
            let signing_key = key_map
                .get(&current_key)
                .expect("the witness key is known")
                .clone();
            generate_block_with_key(&mut db, &signing_key, Database::SKIP_NOTHING);
        }
        db.close(false).unwrap();
    }
    std::fs::remove_dir_all(&data_dir).unwrap();
}

/// `proposal_object::is_authorized_to_execute(db)`, which chain-core defers to
/// the database wave: the C++ body of `proposal_object.cpp` over the ported
/// authority verifier.
fn proposal_is_authorized_to_execute(
    db: &Database,
    proposal: &chain_core::proposal::ProposalObject,
) -> bool {
    let allow_non_immediate_owner =
        db.head_block_time() >= chain_core::hardfork::hardfork_core_584_time();
    let get_active = |id: AccountId| {
        db.get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.active.clone())
    };
    let get_owner = |id: AccountId| {
        db.get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.owner.clone())
    };
    let get_custom = |id: AccountId, op: &protocol::core::operations::Operation| {
        db.get_viable_custom_authorities(id, op, None)
            .unwrap_or_default()
    };
    protocol::core::transaction::verify_authority(
        &proposal.proposed_transaction.operations,
        &proposal.available_key_approvals,
        &get_active,
        &get_owner,
        &get_custom,
        allow_non_immediate_owner,
        chain_core::hardfork::must_ignore_custom_op_reqd_auths(db.head_block_time()),
        u32::from(db.get_global_properties().parameters.max_authority_depth),
        true, // allow committee
        &proposal.available_active_approvals,
        &proposal.available_owner_approvals,
    )
    .is_ok()
}

/// `BOOST_FIXTURE_TEST_CASE( change_block_interval, database_fixture )`: a
/// committee proposal changes the block interval at the next maintenance.
#[test]
fn change_block_interval() {
    let mut fixture = fixture_for("change_block_interval", "block_tests");
    fixture.generate_block();

    let global_id = fixture.db.get_global_properties().base.id;
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |p| {
            p.parameters.committee_proposal_review_period = 3600;
        })
        .unwrap();

    // Creating a proposal to change the block_interval to 1 second.
    {
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let head_time = fixture.db.head_block_time();
        let mut cop = protocol::core::proposal::ProposalCreateOperation::committee_proposal(
            &parameters,
            head_time,
        );
        cop.fee_paying_account = protocol::types::config::TEMP_ACCOUNT;
        cop.expiration_time = TimePointSec::new(
            head_time.sec_since_epoch() + cop.review_period_seconds.unwrap() + 10,
        );
        let mut uop =
            protocol::ops::governance::CommitteeMemberUpdateGlobalParametersOperation::default();
        uop.new_parameters.block_interval = 1;
        cop.proposed_ops
            .push(protocol::core::operations::OpWrapper {
                op: protocol::core::operations::Operation::CommitteeMemberUpdateGlobalParameters(
                    uop,
                ),
            });
        fixture
            .trx
            .operations
            .push(protocol::core::operations::Operation::ProposalCreate(cop));
        fixture.push_transaction_with(0).unwrap();
    }
    // Updating the proposal by signing with the committee member private key.
    {
        let mut uop = protocol::core::proposal::ProposalUpdateOperation {
            fee_paying_account: protocol::types::config::TEMP_ACCOUNT,
            ..protocol::core::proposal::ProposalUpdateOperation::default()
        };
        for name in [
            "init0", "init1", "init2", "init3", "init4", "init5", "init6", "init7",
        ] {
            uop.active_approvals_to_add
                .insert(fixture.get_account(name).unwrap());
        }
        fixture
            .trx
            .operations
            .push(protocol::core::operations::Operation::ProposalUpdate(uop));
        let init_key = fixture.init_account_priv_key.clone();
        fixture.sign(&init_key);
        fixture.push_transaction_with(0).unwrap();
        let proposal = fixture
            .db
            .get::<chain_core::proposal::ProposalObject>(
                protocol::types::ids::ProposalId::default().to_object_id(),
            )
            .unwrap();
        check!(proposal_is_authorized_to_execute(&fixture.db, proposal));
    }
    // Verifying that the interval didn't change immediately.
    check_eq!(
        fixture.db.get_global_properties().parameters.block_interval,
        5u8
    );
    let past_time = fixture.db.head_block_time().sec_since_epoch();
    fixture.generate_block();
    check_eq!(
        fixture.db.head_block_time().sec_since_epoch() - past_time,
        5u32
    );
    fixture.generate_block();
    check_eq!(
        fixture.db.head_block_time().sec_since_epoch() - past_time,
        10u32
    );

    // Generating blocks until the proposal expires.
    let expiration = fixture
        .db
        .get::<chain_core::proposal::ProposalObject>(
            protocol::types::ids::ProposalId::default().to_object_id(),
        )
        .unwrap()
        .expiration_time;
    fixture
        .generate_blocks_until(
            TimePointSec::new(expiration.sec_since_epoch() + 5),
            true,
            SKIP_ALL,
        )
        .unwrap();
    // Verify that the block interval is still 5 seconds.
    check_eq!(
        fixture.db.get_global_properties().parameters.block_interval,
        5u8
    );

    // Generating blocks until the next maintenance interval.
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block(); // get the maintenance skip slots out of the way

    // Verify that the new block interval is 1 second.
    check_eq!(
        fixture.db.get_global_properties().parameters.block_interval,
        1u8
    );
    let past_time = fixture.db.head_block_time().sec_since_epoch();
    fixture.generate_block();
    check_eq!(
        fixture.db.head_block_time().sec_since_epoch() - past_time,
        1u32
    );
    fixture.generate_block();
    check_eq!(
        fixture.db.head_block_time().sec_since_epoch() - past_time,
        2u32
    );
}

/// `BOOST_FIXTURE_TEST_CASE( transaction_invalidated_in_cache,
/// database_fixture )`: a transaction cached in the pending state is
/// invalidated when the chain switches forks, and is not applied twice.
#[test]
fn transaction_invalidated_in_cache() {
    let mut fixture = fixture_for("transaction_invalidated_in_cache", "block_tests");
    parity_vectors::actors!(fixture, alice, bob);
    let init_key = fixture.init_account_priv_key.clone();
    let alice_id = alice.id;
    let bob_id = bob.id;
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    let generate_block = |d: &mut Database, skip: u32| -> SignedBlock {
        let when = d.get_slot_time(1).unwrap();
        let witness = d.get_scheduled_witness(1).unwrap();
        d.generate_block(when, witness, &protocol_key(&init_key), skip)
            .unwrap_or_else(|error| panic!("cannot generate a block: {error}"))
    };

    // tx's created by ACTORS() have bogus authority, so we need to
    // skip_transaction_signatures in the block where they're included.
    let _b1 = generate_block(&mut fixture.db, Database::SKIP_TRANSACTION_SIGNATURES);

    let data_dir2 = parity_vectors::util::scratch_dir("transaction-invalidated-cache");
    let genesis = fixture.genesis_state.clone();
    let mut db2 = open_database(&data_dir2, Some(&genesis));
    check_eq!(fixture.db.get_chain_id(), db2.get_chain_id());

    while db2.head_block_num() < fixture.db.head_block_num() {
        let b = fixture
            .db
            .fetch_block_by_number(db2.head_block_num() + 1)
            .unwrap();
        db2.push_block(
            &b,
            Database::SKIP_WITNESS_SIGNATURE | Database::SKIP_TRANSACTION_SIGNATURES,
        )
        .unwrap();
    }
    check_eq!(
        db2.get::<chain_core::account::AccountObject>(alice_id.to_object_id())
            .unwrap()
            .name,
        "alice"
    );
    check_eq!(
        db2.get::<chain_core::account::AccountObject>(bob_id.to_object_id())
            .unwrap()
            .name,
        "bob"
    );

    let b = generate_block(&mut fixture.db, Database::SKIP_NOTHING);
    db2.push_block(&b, 0).unwrap();
    fixture
        .transfer(AccountId::default(), alice_id, core(1000))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob_id, core(1000))
        .unwrap();
    let b = generate_block(&mut fixture.db, Database::SKIP_TRANSACTION_SIGNATURES);
    db2.push_block(&b, Database::SKIP_TRANSACTION_SIGNATURES)
        .unwrap();

    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );
    check_eq!(
        db2.get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );
    check_eq!(
        db2.get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );

    let generate_and_send = |db: &mut Database, db2: &mut Database, n: u32| {
        for _ in 0..n {
            let b = generate_block(db2, Database::SKIP_NOTHING);
            database_fixture::push_block(db, &b, 0).unwrap();
        }
    };

    let generate_xfer_tx = |db: &Database,
                            from: AccountId,
                            to: AccountId,
                            amount: i64,
                            blocks_to_expire: u32|
     -> SignedTransaction {
        let mut tx = Transaction {
            operations: vec![protocol::core::operations::Operation::Transfer(
                protocol::ops::transfer::TransferOperation {
                    from,
                    to,
                    amount: Asset::new(amount, AssetId::default()),
                    fee: Asset::new(0, AssetId::default()),
                    ..protocol::ops::transfer::TransferOperation::default()
                },
            )],
            ..Transaction::default()
        };
        tx.set_expiration(TimePointSec::new(
            db.head_block_time().sec_since_epoch()
                + blocks_to_expire
                    * u32::from(db.get_global_properties().parameters.block_interval),
        ));
        let mut signatures = Vec::new();
        if from == alice_id {
            sign_local(db, &tx, &mut signatures, &alice_key);
        } else {
            sign_local(db, &tx, &mut signatures, &bob_key);
        }
        signed(&tx, &signatures)
    };

    let mut tx = generate_xfer_tx(&fixture.db, alice_id, bob_id, 1000, 2);
    tx.transaction.set_expiration(TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch()
            + 2 * u32::from(fixture.db.get_global_properties().parameters.block_interval),
    ));
    tx.signatures.clear();
    sign_local(&fixture.db, &tx.transaction, &mut tx.signatures, &alice_key);
    // Put the tx in db's tx cache.
    database_fixture::push_transaction(&mut fixture.db, &tx, 0).unwrap();

    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        0
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        2000
    );

    // Generate some blocks with db2, making the tx expire in db's cache.
    generate_and_send(&mut fixture.db, &mut db2, 3);

    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );

    // Generate a block with db and ensure we don't somehow apply it.
    let b = generate_block(&mut fixture.db, Database::SKIP_NOTHING);
    database_fixture::push_block(&mut db2, &b, 0).unwrap();
    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1000
    );

    // Now the tricky part...
    // (A) Bob sends 1000 to Alice
    // (B) Alice sends 2000 to Bob
    // (C) Alice sends 500 to Bob
    //
    // We push AB, then receive a block containing C. We need to apply the
    // block, then invalidate B in the cache. AB results in Alice having 0,
    // Bob 2000. C results in Alice having 500, Bob 1500. This needs to occur
    // while switching to a fork.
    let tx_a = generate_xfer_tx(&fixture.db, bob_id, alice_id, 1000, 2);
    let tx_b = generate_xfer_tx(&fixture.db, alice_id, bob_id, 2000, 10);
    let tx_c = generate_xfer_tx(&fixture.db, alice_id, bob_id, 500, 10);

    let _b = generate_block(&mut fixture.db, Database::SKIP_NOTHING);

    database_fixture::push_transaction(&mut fixture.db, &tx_a, 0).unwrap();
    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        2000
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        0
    );

    database_fixture::push_transaction(&mut fixture.db, &tx_b, 0).unwrap();
    database_fixture::push_transaction(&mut db2, &tx_c, 0).unwrap();

    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        0
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        2000
    );

    check_eq!(
        db2.get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    check_eq!(
        db2.get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1500
    );

    // Generate enough blocks on db2 to cause db to switch forks.
    generate_and_send(&mut fixture.db, &mut db2, 2);

    // db should invalidate B, but still be applying A, so the states don't
    // agree.
    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1500
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );

    check_eq!(
        db2.get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    check_eq!(
        db2.get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1500
    );

    // This will cause A to expire in db.
    generate_and_send(&mut fixture.db, &mut db2, 1);

    check_eq!(
        fixture
            .db
            .get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    check_eq!(
        fixture
            .db
            .get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1500
    );

    check_eq!(
        db2.get_balance(alice_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        500
    );
    check_eq!(
        db2.get_balance(bob_id, AssetId::default())
            .unwrap()
            .amount
            .get(),
        1500
    );

    // Make sure we can generate and accept a plain old empty block on top of
    // all this.
    generate_and_send(&mut fixture.db, &mut db2, 1);
    fixture.db.close(false).unwrap();
    db2.close(false).unwrap();
    std::fs::remove_dir_all(&data_dir2).unwrap();
}

/// `BOOST_FIXTURE_TEST_CASE( update_account_keys, database_fixture )`: every
/// combination of owner and active key sets can be updated when enough owner
/// keys sign, and not before.
#[test]
fn update_account_keys() {
    let mut fixture = fixture_for("update_account_keys", "block_tests");
    let skip_flags = Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES;
    let init_key = fixture.init_account_priv_key.clone();

    let sam_key = keys::generate_private_key("sam");
    let sam = fixture
        .create_account("sam", keys::public_key_of(&sam_key))
        .unwrap();
    fixture.upgrade_to_lifetime_member(sam).unwrap();

    // Get a sane head block time.
    fixture.generate_block_with(skip_flags, &init_key, 0);
    let global_id = fixture.db.get_global_properties().base.id;
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |p| {
            p.parameters.committee_proposal_review_period = 3600;
        })
        .unwrap();

    let committee = fixture.committee_account;
    fixture.transfer(committee, sam, core(100_000)).unwrap();

    const NUM_KEYS: usize = 5;
    let mut numbered_private_keys: Vec<PrivateKey> = Vec::new();
    let mut numbered_key_id: Vec<Vec<PublicKey>> = vec![Vec::new(), Vec::new()];
    for i in 0..NUM_KEYS {
        let privkey = keys::generate_private_key(&format!("key_{i}"));
        numbered_key_id[0].push(keys::public_key_of(&privkey));
        numbered_private_keys.push(privkey);
    }

    // Each element of possible_key_sched is a list of exactly NUM_KEYS
    // indices into numbered_key_id[use_address].
    let mut possible_key_sched: Vec<Vec<usize>> = Vec::new();
    let num_key_sched = (1 << NUM_KEYS) - 1;
    for s in 1..=num_key_sched {
        let mut v = Vec::new();
        let mut i = 0;
        while v.len() < NUM_KEYS {
            if s & (1 << i) != 0 {
                v.push(i);
            }
            i += 1;
            if i >= NUM_KEYS {
                i = 0;
            }
        }
        possible_key_sched.push(v);
    }

    // We can only undo in blocks.
    fixture.generate_block_with(skip_flags, &init_key, 0);

    let key_ids = numbered_key_id[0].clone();
    for num_owner_keys in 1..=2usize {
        for num_active_keys in 1..=2usize {
            for key_sched_before in &possible_key_sched {
                let mut it = key_sched_before.iter();
                let mut owner_privkey: Vec<PrivateKey> = Vec::new();
                let mut owner_keyid: Vec<PublicKey> = Vec::new();

                fixture.trx_clear();
                let mut create_op = protocol::auth::account::AccountCreateOperation {
                    name: "alice".to_string(),
                    ..protocol::auth::account::AccountCreateOperation::default()
                };

                for _ in 0..num_owner_keys {
                    let i = *it.next().unwrap();
                    create_op.owner.key_auths.set(key_ids[i].clone(), 1);
                    owner_privkey.push(numbered_private_keys[i].clone());
                    owner_keyid.push(key_ids[i].clone());
                }
                // size() < num_owner_keys is possible when keys are duplicated.
                create_op.owner.weight_threshold = create_op.owner.key_auths.len() as u32;

                for _ in 0..num_active_keys {
                    let i = *it.next().unwrap();
                    create_op.active.key_auths.set(key_ids[i].clone(), 1);
                }
                create_op.active.weight_threshold = create_op.active.key_auths.len() as u32;

                create_op.options.memo_key = key_ids[*it.next().unwrap()].clone();
                create_op.registrar = sam;
                fixture
                    .trx
                    .operations
                    .push(protocol::core::operations::Operation::AccountCreate(
                        create_op.clone(),
                    ));

                let ptx_create = fixture
                    .push_transaction_with(
                        Database::SKIP_TRANSACTION_DUPE_CHECK
                            | Database::SKIP_TRANSACTION_SIGNATURES,
                    )
                    .unwrap();
                let alice_account_id = match ptx_create.operation_results.first() {
                    Some(OperationResult::ObjectId(id)) => AccountId::from_object_id(*id).unwrap(),
                    other => panic!("unexpected create result {other:?}"),
                };

                fixture.generate_block_with(skip_flags, &init_key, 0);
                for key_sched_after in &possible_key_sched {
                    let mut it = key_sched_after.iter();

                    fixture.trx_clear();
                    let mut update_op = AccountUpdateOperation {
                        account: alice_account_id,
                        owner: Some(protocol::auth::authority::Authority::default()),
                        active: Some(protocol::auth::authority::Authority::default()),
                        new_options: Some(create_op.options.clone()),
                        ..AccountUpdateOperation::default()
                    };

                    for _ in 0..num_owner_keys {
                        let i = *it.next().unwrap();
                        update_op
                            .owner
                            .as_mut()
                            .unwrap()
                            .key_auths
                            .set(key_ids[i].clone(), 1);
                    }
                    // size() < num_owner_keys is possible when keys are duplicated.
                    update_op.owner.as_mut().unwrap().weight_threshold =
                        update_op.owner.as_ref().unwrap().key_auths.len() as u32;
                    for _ in 0..num_active_keys {
                        let i = *it.next().unwrap();
                        update_op
                            .active
                            .as_mut()
                            .unwrap()
                            .key_auths
                            .set(key_ids[i].clone(), 1);
                    }
                    update_op.active.as_mut().unwrap().weight_threshold =
                        update_op.active.as_ref().unwrap().key_auths.len() as u32;
                    check!(update_op.new_options.is_some());
                    update_op.new_options.as_mut().unwrap().memo_key =
                        key_ids[*it.next().unwrap()].clone();

                    fixture.trx.operations.push(
                        protocol::core::operations::Operation::AccountUpdate(update_op),
                    );
                    let threshold = create_op.owner.weight_threshold as usize;
                    for i in 0..threshold {
                        fixture.sign(&owner_privkey[i].clone());
                        if i < threshold - 1 {
                            require_throw!(fixture.push_transaction_with(0));
                        } else {
                            fixture
                                .push_transaction_with(
                                    Database::SKIP_TRANSACTION_DUPE_CHECK
                                        | Database::SKIP_TRANSACTION_SIGNATURES,
                                )
                                .unwrap();
                        }
                    }
                    fixture.generate_block_with(skip_flags, &init_key, 0);

                    fixture.pop_block().unwrap();
                }
                fixture.pop_block().unwrap();
            }
        }
    }
}
