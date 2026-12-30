//! Port of `tests/tests/network_broadcast_api_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( network_broadcast_api_tests, database_fixture )`.
//! `graphene::app::network_broadcast_api( app )` is
//! [`app_core::api::NetworkBroadcastApi`], whose `on_applied_block` is called by
//! the embedder here (the C++ connects it to the application's signal).
//!
//! The C++ fixture's application runs a P2P node; [`AppFixture`] starts none,
//! so the cases that broadcast install one with
//! [`Application::reset_p2p_node`](app_core::application::Application::reset_p2p_node).
//! `on_applied_block` takes the place of the C++ `applied_block` signal: a
//! block is produced by the fixture and then delivered to the API, which runs
//! the confirmations synchronously (`fc::async` delivery is synchronous in the
//! port).
//!
//! `broadcast_transaction_synchronous_test` is active: it polls the async
//! form once to register the callback, produces the block, and polls again to
//! take the confirmation; the synchronous form drives
//! `Application::drive_one_step` until confirmation or expiry.

use std::cell::Cell;
use std::rc::Rc;

use app_core::api::NetworkBroadcastApi;
use fc_base::variant::{FromVariant, Variant};
use parity_vectors::database_fixture::DatabaseFixture;
use parity_vectors::keys;
use parity_vectors::{check, check_eq, require_eq, require_throw};
use protocol::asset::asset::Asset;
use protocol::core::base::TimePointSec;
use protocol::core::operations::Operation;
use protocol::core::transaction::{PrecomputableTransaction, ProcessedTransaction, SignedTransaction};
use protocol::ops::transfer::TransferOperation;
use protocol::types::hash_types::TransactionIdType;
use protocol::types::ids::{AccountId, AssetId};

use crate::helpers::AppFixture;

/// The C++ `cid` account and `cid_key`, with the fixture's default funding.
fn funded_cid(fixture: &mut DatabaseFixture) -> (AccountId, platform_crypto::ecc::PrivateKey) {
    let cid_key = keys::generate_private_key("key");
    let cid_id = fixture
        .create_account("cid", keys::public_key_of(&cid_key))
        .unwrap();
    fixture
        .fund(cid_id, Asset::new(500000, AssetId::default()))
        .unwrap();
    (cid_id, cid_key)
}

/// A signed transfer of one core asset from `cid` to the null account, as the
/// C++ builds it in `trx` and signs it.
fn signed_transfer(
    fixture: &mut DatabaseFixture,
    cid_id: AccountId,
    cid_key: &platform_crypto::ecc::PrivateKey,
) -> PrecomputableTransaction {
    fixture.trx_clear();
    fixture.set_expiration();
    fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
        from: cid_id,
        to: AccountId::default(),
        amount: Asset::new(1, AssetId::default()),
        ..TransferOperation::default()
    })];
    fixture.sign(cid_key);
    PrecomputableTransaction::new(SignedTransaction::new(
        fixture.trx.clone(),
        fixture.trx_signatures.clone(),
    ))
}

/// `network_broadcast_api_tests/broadcast_transaction_disabled_p2p_test`: with
/// no P2P node, broadcasting a transaction throws and no callback runs.
#[test]
fn broadcast_transaction_disabled_p2p_test() {
    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_disabled_p2p_test",
        "network_broadcast_api_tests",
    );
    let fixture = &mut app_fixture.fixture;

    let called = Rc::new(Cell::new(0u32));
    let callback_called = called.clone();
    let callback: Rc<dyn Fn(&Variant)> = Rc::new(move |_value: &Variant| {
        callback_called.set(callback_called.get() + 1);
    });

    let cid_key = parity_vectors::keys::generate_private_key("key");
    let cid_id = fixture
        .create_account("cid", parity_vectors::keys::public_key_of(&cid_key))
        .unwrap();
    fixture
        .fund(cid_id, protocol::asset::asset::Asset::new(500000, protocol::types::ids::AssetId::default()))
        .unwrap();

    fixture.set_expiration();
    fixture.trx.operations = vec![protocol::core::operations::Operation::Transfer(
        TransferOperation {
            from: cid_id,
            to: protocol::types::ids::AccountId::default(),
            amount: protocol::asset::asset::Asset::new(
                1,
                protocol::types::ids::AssetId::default(),
            ),
            ..TransferOperation::default()
        },
    )];
    fixture.sign(&cid_key);
    let signed = SignedTransaction::new(fixture.trx.clone(), fixture.trx_signatures.clone());
    let trx = PrecomputableTransaction::new(signed);

    app_fixture.with_app(|app| {
        let nb_api = NetworkBroadcastApi::new(app);
        require_throw!(nb_api.broadcast_transaction(&trx));
        require_throw!(nb_api.broadcast_transaction_with_callback(Some(callback.clone()), &trx));
        check_eq!(called.get(), 0u32);
    });
}

/// `network_broadcast_api_tests/broadcast_transaction_with_callback_test`: the
/// callback gets the confirmation of the included transaction exactly once.
///
/// The C++ case checks that the confirmation's transaction has as many
/// operation results as operations. The C++ block generator clears them to
/// save space (which the test was written to reproduce); the port keeps them.
#[test]
fn broadcast_transaction_with_callback_test() {
    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_with_callback_test",
        "network_broadcast_api_tests",
    );
    app_fixture.app.reset_p2p_node("chain-tests");

    let called = Rc::new(Cell::new(0u32));
    let seen_id = Rc::new(Cell::new(TransactionIdType::default()));
    let callback_called = called.clone();
    let callback_seen = seen_id.clone();
    let callback: Rc<dyn Fn(&Variant)> = Rc::new(move |value: &Variant| {
        callback_called.set(callback_called.get() + 1);
        let object = value.get_object().expect("a transaction confirmation");
        let id = TransactionIdType::from_variant(object.get("id").unwrap(), 200).unwrap();
        callback_seen.set(id);
        let trx = ProcessedTransaction::from_variant(object.get("trx").unwrap(), 200).unwrap();
        check_eq!(
            trx.precomputable.signed.transaction.operations.len(),
            trx.operation_results.len()
        );
    });

    let trx = {
        let fixture = &mut app_fixture.fixture;
        let (cid_id, cid_key) = funded_cid(fixture);
        signed_transfer(fixture, cid_id, &cid_key)
    };
    let nb_api = NetworkBroadcastApi::new(&app_fixture.app);

    check_eq!(nb_api.pending_callback_count(), 0usize);
    app_fixture
        .with_app(|_app| nb_api.broadcast_transaction_with_callback(Some(callback), &trx))
        .unwrap();
    check_eq!(nb_api.pending_callback_count(), 1usize);

    let broadcast_id = trx.id().unwrap();
    {
        let fixture = &mut app_fixture.fixture;
        fixture.trx_clear();

        let block = fixture.generate_block();
        nb_api.on_applied_block(&block).unwrap();

        check_eq!(called.get(), 1u32);
        check!(seen_id.get() == broadcast_id);
        check_eq!(nb_api.pending_callback_count(), 0usize);

        // A later block must not deliver the same confirmation again.
        let block = fixture.generate_block();
        nb_api.on_applied_block(&block).unwrap();
        check_eq!(called.get(), 1u32);
    }
}

/// `network_broadcast_api_tests/broadcast_transaction_synchronous_test`:
/// the synchronous call waits for the block that includes the transaction.
///
/// The C++ runs the call on a fiber and produces the block on the main thread
/// while it waits. Here the call is an async task that is polled once to
/// register its callback, then the block is produced, and the task is polled
/// again to take the confirmation.
#[test]
fn broadcast_transaction_synchronous_test() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_synchronous_test",
        "network_broadcast_api_tests",
    );
    app_fixture.app.reset_p2p_node("chain-tests");

    let trx = {
        let fixture = &mut app_fixture.fixture;
        let (cid_id, cid_key) = funded_cid(fixture);
        signed_transfer(fixture, cid_id, &cid_key)
    };
    let nb_api = NetworkBroadcastApi::new(&app_fixture.app);
    let broadcast_id = trx.id().unwrap();

    let mut future = Box::pin(nb_api.broadcast_transaction_synchronous_async(&trx));
    let mut context = Context::from_waker(Waker::noop());

    // The first poll pushes the transaction and registers the wait.
    let pending = app_fixture.with_app(|_app| future.as_mut().poll(&mut context).is_pending());
    assert!(pending);
    check_eq!(nb_api.pending_callback_count(), 1usize);

    // Produce the block on the fixture, then deliver it to the API.
    app_fixture.fixture.trx_clear();
    let block = app_fixture.fixture.generate_block();
    nb_api.on_applied_block(&block).unwrap();

    let confirmation = match future.as_mut().poll(&mut context) {
        Poll::Ready(result) => result.unwrap(),
        Poll::Pending => panic!("the confirmation did not arrive"),
    };
    let object = confirmation.get_object().unwrap();
    let id = TransactionIdType::from_variant(object.get("id").unwrap(), 200).unwrap();
    check!(id == broadcast_id);
    let trx = ProcessedTransaction::from_variant(object.get("trx").unwrap(), 200).unwrap();
    check_eq!(
        trx.precomputable.signed.transaction.operations.len(),
        trx.operation_results.len()
    );
    check_eq!(trx.operation_results.len(), 1usize);
    check_eq!(nb_api.pending_callback_count(), 0usize);
}

/// `network_broadcast_api_tests/broadcast_transaction_duplicate_callback_test`:
/// a second registration for the same transaction throws, and both waiters
/// receive the confirmation.
#[test]
fn broadcast_transaction_duplicate_callback_test() {
    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_duplicate_callback_test",
        "network_broadcast_api_tests",
    );
    app_fixture.app.reset_p2p_node("chain-tests");

    let called_first = Rc::new(Cell::new(0u32));
    let called_second = Rc::new(Cell::new(0u32));
    let first_count = called_first.clone();
    let first: Rc<dyn Fn(&Variant)> = Rc::new(move |value: &Variant| {
        first_count.set(first_count.get() + 1);
        let _ = value.get_object().expect("a transaction confirmation");
    });
    let second_count = called_second.clone();
    let second: Rc<dyn Fn(&Variant)> = Rc::new(move |value: &Variant| {
        second_count.set(second_count.get() + 1);
        let _ = value.get_object().expect("a transaction confirmation");
    });

    let trx = {
        let fixture = &mut app_fixture.fixture;
        let (cid_id, cid_key) = funded_cid(fixture);
        signed_transfer(fixture, cid_id, &cid_key)
    };
    let nb_api = NetworkBroadcastApi::new(&app_fixture.app);

    app_fixture
        .with_app(|_app| nb_api.broadcast_transaction_with_callback(Some(first), &trx))
        .unwrap();
    // Already accepted into pending. The second call throws, and both waiters
    // stay registered.
    app_fixture.with_app(|_app| {
        require_throw!(nb_api.broadcast_transaction_with_callback(Some(second), &trx));
    });
    check_eq!(nb_api.pending_callback_count(), 2usize);

    {
        let fixture = &mut app_fixture.fixture;
        let block = fixture.generate_block();
        nb_api.on_applied_block(&block).unwrap();

        check_eq!(called_first.get(), 1u32);
        check_eq!(called_second.get(), 1u32);
        check_eq!(nb_api.pending_callback_count(), 0usize);

        let block = fixture.generate_block();
        nb_api.on_applied_block(&block).unwrap();
        check_eq!(called_first.get(), 1u32);
        check_eq!(called_second.get(), 1u32);
    }
}

/// `network_broadcast_api_tests/broadcast_transaction_expired_callback_test`:
/// a registered callback is not called when its transaction never gets into a
/// block, is released when it expires, and a rejected push leaves no waiter.
///
/// The final section polls `broadcast_transaction_synchronous_async` once to
/// register its waiter, produces blocks past expiration, and polls again to
/// receive the expiry error, mirroring the C++ future and worker-free block
/// production.
#[test]
fn broadcast_transaction_expired_callback_test() {
    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_expired_callback_test",
        "network_broadcast_api_tests",
    );
    app_fixture.app.reset_p2p_node("chain-tests");

    let called = Rc::new(Cell::new(0u32));
    let callback_count = called.clone();
    let callback: Rc<dyn Fn(&Variant)> = Rc::new(move |_value: &Variant| {
        callback_count.set(callback_count.get() + 1);
    });

    let nb_api = NetworkBroadcastApi::new(&app_fixture.app);

    let (cid_id, cid_key, lifetime, expiration, trx) = {
        let fixture = &mut app_fixture.fixture;
        let (cid_id, cid_key) = funded_cid(fixture);
        // Commit the account before clear_pending() drops only the broadcast.
        fixture.generate_block();

        // Long enough that one block, including a maintenance skip, cannot
        // pass it.
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let skip_slots = u32::from(parameters.maintenance_skip_slots);
        let lifetime = u32::from(parameters.block_interval) * (skip_slots + 2);
        fixture.trx_clear();
        fixture.set_expiration();
        fixture.trx.expiration =
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + lifetime);
        fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
            from: cid_id,
            to: AccountId::default(),
            amount: Asset::new(1, AssetId::default()),
            ..TransferOperation::default()
        })];
        fixture.sign(&cid_key);
        let expiration = fixture.trx.expiration;
        let trx = PrecomputableTransaction::new(SignedTransaction::new(
            fixture.trx.clone(),
            fixture.trx_signatures.clone(),
        ));
        (cid_id, cid_key, lifetime, expiration, trx)
    };

    app_fixture
        .with_app(|_app| nb_api.broadcast_transaction_with_callback(Some(callback.clone()), &trx))
        .unwrap();
    check_eq!(nb_api.pending_callback_count(), 1usize);

    {
        let fixture = &mut app_fixture.fixture;
        // Drop it from pending so block production does not include it before
        // it expires.
        fixture.db.clear_pending().unwrap();

        let block = fixture.generate_block();
        nb_api.on_applied_block(&block).unwrap();
        check!(fixture.head_block_time() <= expiration);
        check_eq!(called.get(), 0u32);
        check_eq!(nb_api.pending_callback_count(), 1usize);

        let mut blocks = 0;
        while blocks < 20 && fixture.head_block_time() <= expiration {
            let block = fixture.generate_block();
            nb_api.on_applied_block(&block).unwrap();
            blocks += 1;
        }
        check!(fixture.head_block_time() > expiration);
        check_eq!(called.get(), 0u32);
        check_eq!(nb_api.pending_callback_count(), 0usize);
    }

    // A rejected push must not leave a waiter behind.
    let expired_trx = {
        let fixture = &mut app_fixture.fixture;
        fixture.trx.expiration =
            TimePointSec::new(fixture.head_block_time().sec_since_epoch().wrapping_sub(1));
        fixture.sign(&cid_key);
        PrecomputableTransaction::new(SignedTransaction::new(
            fixture.trx.clone(),
            fixture.trx_signatures.clone(),
        ))
    };
    app_fixture.with_app(|_app| {
        require_throw!(nb_api.broadcast_transaction_with_callback(Some(callback.clone()), &expired_trx));
    });
    check_eq!(called.get(), 0u32);
    check_eq!(nb_api.pending_callback_count(), 0usize);

    // Synchronous waiters are released with tx_expired.
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let sync_trx = {
        let fixture = &mut app_fixture.fixture;
        fixture.trx_clear();
        fixture.set_expiration();
        fixture.trx.expiration =
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + lifetime);
        fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
            from: cid_id,
            to: AccountId::default(),
            amount: Asset::new(1, AssetId::default()),
            ..TransferOperation::default()
        })];
        fixture.sign(&cid_key);
        PrecomputableTransaction::new(SignedTransaction::new(
            fixture.trx.clone(),
            fixture.trx_signatures.clone(),
        ))
    };
    let sync_expiration = sync_trx.signed.transaction.expiration;
    let mut future = Box::pin(nb_api.broadcast_transaction_synchronous_async(&sync_trx));
    let mut context = Context::from_waker(Waker::noop());
    let pending = app_fixture.with_app(|_app| future.as_mut().poll(&mut context).is_pending());
    assert!(pending);
    check_eq!(nb_api.pending_callback_count(), 1usize);

    {
        let fixture = &mut app_fixture.fixture;
        fixture.db.clear_pending().unwrap();
        let mut blocks = 0;
        while blocks < 20 && fixture.head_block_time() <= sync_expiration {
            let block = fixture.generate_block();
            nb_api.on_applied_block(&block).unwrap();
            blocks += 1;
        }
        check!(fixture.head_block_time() > sync_expiration);
        check_eq!(nb_api.pending_callback_count(), 0usize);
    }
    match future.as_mut().poll(&mut context) {
        Poll::Ready(Err(error)) => {
            assert!(error.to_string().contains("expired"), "{error}");
        }
        other => panic!("expected the expiry error, got {other:?}"),
    }
}

/// `network_broadcast_api_tests/broadcast_transaction_too_large`: after
/// hardfork 1573 a transaction over the maximum size is rejected.
#[test]
fn broadcast_transaction_too_large() {
    let mut app_fixture = AppFixture::for_test(
        "broadcast_transaction_too_large",
        "network_broadcast_api_tests",
    );
    app_fixture.app.reset_p2p_node("chain-tests");
    let fixture = &mut app_fixture.fixture;

    let (cid_id, cid_key) = funded_cid(fixture);
    let nb_api = NetworkBroadcastApi::new(&app_fixture.app);

    fixture
        .generate_blocks_until(
            chain_core::hardfork::hardfork_core_1573_time(),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();

    fixture.trx_clear();
    fixture.set_expiration();
    let transfer = TransferOperation {
        from: cid_id,
        to: AccountId::default(),
        amount: Asset::new(1, AssetId::default()),
        ..TransferOperation::default()
    };
    for _ in 0..250 {
        fixture.trx.operations.push(Operation::Transfer(transfer.clone()));
    }
    fixture.sign(&cid_key);
    let trx = PrecomputableTransaction::new(SignedTransaction::new(
        fixture.trx.clone(),
        fixture.trx_signatures.clone(),
    ));

    app_fixture.with_app(|_app| {
        require_throw!(nb_api.broadcast_transaction(&trx));
    });
}
