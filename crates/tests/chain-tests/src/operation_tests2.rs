//! Port of `tests/tests/operation_tests2.cpp`.

use parity_vectors::database_fixture::DatabaseFixture;
use protocol::core::operations::Operation;

/// `operation_tests2/assert_op_test`: the assert operation's predicates.
#[test]
fn assert_op_test() {
    use protocol::ops::misc::{AccountNameEqLitPredicate, AssertOperation, Predicate};

    let mut fixture = DatabaseFixture::for_test("assert_op_test", "operation_tests2");
    let key = parity_vectors::keys::generate_private_key("nathan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&key))
        .unwrap();

    // Nathan checks that his name equals the given value.
    let mut op = AssertOperation {
        fee_paying_account: nathan,
        predicates: vec![Predicate::AccountNameEqLit(AccountNameEqLitPredicate {
            account_id: nathan,
            name: "nathan".to_string(),
        })],
        ..AssertOperation::default()
    };
    fixture.trx.operations = vec![Operation::Assert(op.clone())];
    fixture.sign(&key);
    fixture.push_transaction().unwrap();

    // ... and that it does not equal "dan" (fails).
    fixture.trx_clear();
    op.predicates.push(Predicate::AccountNameEqLit(AccountNameEqLitPredicate {
        account_id: nathan,
        name: "dan".to_string(),
    }));
    fixture.trx.operations = vec![Operation::Assert(op)];
    fixture.sign(&key);
    // The fixture's push skips everything by default, including the assert
    // evaluation, which this case is about.
    let skip = parity_vectors::database_fixture::SKIP_ALL
        & !chain_core::database::Database::SKIP_ASSERT_EVALUATION;
    assert!(fixture.push_transaction_with(skip).is_err());
}

/// `operation_tests2/transfer_with_memo`.
#[test]
fn transfer_with_memo() {
    use protocol::asset::asset::Asset;
    use protocol::ops::memo::MemoData;
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("transfer_with_memo", "operation_tests2");
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    let bob_key = parity_vectors::keys::generate_private_key("bob");
    let alice = fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    let bob = fixture
        .create_account("bob", parity_vectors::keys::public_key_of(&bob_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice, Asset::new(1000, AssetId::default()))
        .unwrap();
    assert_eq!(fixture.db.get_balance(alice, AssetId::default()).unwrap().amount.get(), 1000);

    let message = "Dear Bob,\n\nMoney!\n\nLove, Alice";
    let bob_public = parity_vectors::keys::public_key_of(&bob_key);
    let mut memo = MemoData::default();
    memo.set_message(&alice_key, &bob_public, message, 0);
    let op = TransferOperation {
        from: alice,
        to: bob,
        amount: Asset::new(500, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    fixture.trx.operations = vec![Operation::Transfer(op)];
    fixture.set_expiration();
    fixture.sign(&alice_key);
    // Full checks: the skipped ones also skip recording the transaction, and
    // the case reads it back from the history.
    fixture
        .push_transaction_with(chain_core::database::Database::SKIP_NOTHING)
        .unwrap();

    assert_eq!(fixture.db.get_balance(alice, AssetId::default()).unwrap().amount.get(), 500);
    assert_eq!(fixture.db.get_balance(bob, AssetId::default()).unwrap().amount.get(), 500);

    let trx_id = fixture.trx.id().unwrap();
    let stored = fixture.db.get_recent_transaction(&trx_id).unwrap();
    let memo = match &stored.transaction.operations[0] {
        Operation::Transfer(op) => op.memo.clone(),
        other => panic!("expected a transfer, got {other:?}"),
    }
    .unwrap();
    let alice_public = parity_vectors::keys::public_key_of(&alice_key);
    assert_eq!(memo.get_message(&bob_key, &alice_public).unwrap(), message);
}

/// `operation_tests2/withdraw_permission_create`.
#[test]
fn withdraw_permission_create() {
    use chain_core::helpers::TimePointSec;
    use parity_vectors::{
        require_op_validation_failure, require_throw_with_value,
    };
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::WithdrawPermissionCreateOperation;
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture =
        DatabaseFixture::for_test("withdraw_permission_create", "operation_tests2");
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();

    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let block_interval = fixture.db.get_global_properties().parameters.block_interval;
    let mut op = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: 3600,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + u32::from(block_interval) * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    fixture
        .trx
        .operations
        .push(Operation::WithdrawPermissionCreate(op.clone()));

    require_op_validation_failure!(op, withdrawal_limit, Asset::default());
    require_op_validation_failure!(op, periods_until_expiration, 0);
    require_op_validation_failure!(op, withdraw_from_account, dan);
    require_op_validation_failure!(op, withdrawal_period_sec, 0);
    require_throw_with_value!(
        fixture, op, withdrawal_limit, Asset::new(10, AssetId::new(10).unwrap()),
        Operation::WithdrawPermissionCreate
    );
    require_throw_with_value!(
        fixture, op, authorized_account, AccountId::new(1000).unwrap(),
        Operation::WithdrawPermissionCreate
    );
    require_throw_with_value!(
        fixture, op, period_start_time, TimePointSec::new(10000),
        Operation::WithdrawPermissionCreate
    );
    require_throw_with_value!(
        fixture, op, withdrawal_period_sec, 1,
        Operation::WithdrawPermissionCreate
    );

    *fixture.trx.operations.last_mut().unwrap() = Operation::WithdrawPermissionCreate(op);
    fixture.sign(&nathan_key);
    fixture.push_transaction().unwrap();
}

/// `operation_tests2/withdraw_permission_nominal_case`: five periods of a
/// permission, each claiming the full periodic limit.
#[test]
fn withdraw_permission_nominal_case() {
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset::Asset;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::{
        WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    };
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    let mut fixture =
        DatabaseFixture::for_test("withdraw_permission_nominal_case", "operation_tests2");
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();

    let block_interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let create = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: 3600,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + block_interval * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    let permit = match fixture
        .push_operation(Operation::WithdrawPermissionCreate(create))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    let permit_id = WithdrawPermissionId::from_object_id(permit).unwrap();

    let first_start = fixture
        .db
        .get::<WithdrawPermissionObject>(permit)
        .unwrap()
        .period_start_time;
    // Wait until the permission period starts.
    fixture
        .generate_blocks_until(first_start, false, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    for _ in 0..5 {
        let claim = WithdrawPermissionClaimOperation {
            withdraw_permission: permit_id,
            withdraw_from_account: nathan,
            withdraw_to_account: dan,
            amount_to_withdraw: Asset::new(5, AssetId::default()),
            ..WithdrawPermissionClaimOperation::default()
        };
        fixture.trx.operations = vec![Operation::WithdrawPermissionClaim(claim)];
        fixture.set_expiration();
        fixture.push_transaction().unwrap();
        let permit_object = fixture
            .db
            .get::<WithdrawPermissionObject>(permit)
            .unwrap()
            .clone();
        assert_eq!(permit_object.claimed_this_period, 5);
        assert_eq!(
            permit_object
                .available_this_period(fixture.db.head_block_time())
                .amount
                .get(),
            0
        );
        fixture.trx_clear();
        let next = TimePointSec::new(
            permit_object.period_start_time.sec_since_epoch()
                + permit_object.withdrawal_period_sec,
        );
        fixture
            .generate_blocks_until(next, true, parity_vectors::database_fixture::SKIP_ALL)
            .unwrap();
    }

    assert_eq!(fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(), 975);
    assert_eq!(fixture.db.get_balance(dan, AssetId::default()).unwrap().amount.get(), 25);
}

/// `operation_tests2/withdraw_permission_test`: the claims, limits and
/// expiry of a withdrawal permission.
#[test]
fn withdraw_permission_test() {
    use chain_core::helpers::TimePointSec;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::{
        WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    };
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    let mut fixture =
        DatabaseFixture::for_test("withdraw_permission_test", "operation_tests2");
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();

    let block_interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let create = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: 3600,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + block_interval * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    let permit = match fixture
        .push_operation(Operation::WithdrawPermissionCreate(create))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    let permit_id = WithdrawPermissionId::from_object_id(permit).unwrap();

    let first_start_time = fixture
        .db
        .get::<WithdrawPermissionObject>(permit)
        .unwrap()
        .period_start_time;
    {
        let permit_object = fixture
            .db
            .get::<WithdrawPermissionObject>(permit)
            .unwrap()
            .clone();
        assert_eq!(permit_object.authorized_account, dan);
        assert_eq!(permit_object.withdraw_from_account, nathan);
        assert!(permit_object.period_start_time > fixture.db.head_block_time());
        assert_eq!(permit_object.withdrawal_limit, Asset::new(5, AssetId::default()));
        assert_eq!(permit_object.withdrawal_period_sec, 3600);
        assert_eq!(
            permit_object.expiration,
            TimePointSec::new(
                first_start_time.sec_since_epoch() + permit_object.withdrawal_period_sec * 5
            )
        );
    }

    let try_claim = |fixture: &mut DatabaseFixture,
                     permit: WithdrawPermissionId,
                     from: AccountId,
                     to: AccountId,
                     amount: i64|
     -> Result<(), chain_core::database::ChainError> {
        fixture.set_expiration();
        fixture.trx.operations = vec![Operation::WithdrawPermissionClaim(
            WithdrawPermissionClaimOperation {
                withdraw_permission: permit,
                withdraw_from_account: from,
                withdraw_to_account: to,
                amount_to_withdraw: Asset::new(amount, AssetId::default()),
                ..WithdrawPermissionClaimOperation::default()
            },
        )];
        fixture.push_transaction().map(|_| ())
    };

    // Before the first period, the claim throws.
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 1).is_err());

    // Wait for the actual withdrawal period, flushing blocks.
    fixture
        .generate_blocks_until(first_start_time, false, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();

    // The bad claims.
    assert!(try_claim(&mut fixture, WithdrawPermissionId::new(5).unwrap(), nathan, dan, 1).is_err());
    assert!(try_claim(&mut fixture, permit_id, dan, dan, 1).is_err());
    assert!(try_claim(&mut fixture, permit_id, AccountId::default(), dan, 1).is_err());
    assert!(try_claim(&mut fixture, permit_id, nathan, nathan, 1).is_err());
    assert!(try_claim(&mut fixture, permit_id, nathan, AccountId::default(), 1).is_err());
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 10).is_err());
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 6).is_err());

    // Claim #1.
    try_claim(&mut fixture, permit_id, nathan, dan, 1).unwrap();
    // Legal on its own, but the periodic limit is nearly reached.
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 5).is_err());
    // Claim #2 in the same period.
    try_claim(&mut fixture, permit_id, nathan, dan, 1).unwrap();

    assert_eq!(fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(), 998);
    assert_eq!(fixture.db.get_balance(dan, AssetId::default()).unwrap().amount.get(), 2);

    {
        let permit_object = fixture
            .db
            .get::<WithdrawPermissionObject>(permit)
            .unwrap()
            .clone();
        assert_eq!(permit_object.claimed_this_period, 2);
        assert_eq!(permit_object.period_start_time, first_start_time);
    }
    let next_period = TimePointSec::new(
        first_start_time.sec_since_epoch()
            + fixture
                .db
                .get::<WithdrawPermissionObject>(permit)
                .unwrap()
                .withdrawal_period_sec,
    );
    fixture
        .generate_blocks_until(next_period, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    // Lazy update: the period start is not updated until a new transaction.
    assert_eq!(
        fixture
            .db
            .get::<WithdrawPermissionObject>(permit)
            .unwrap()
            .period_start_time,
        first_start_time
    );

    // Leave Nathan with one unit.
    fixture
        .transfer(nathan, dan, Asset::new(997, AssetId::default()))
        .unwrap();
    // A withdrawal for more than available fails.
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 5).is_err());
    // A smaller one succeeds.
    try_claim(&mut fixture, permit_id, nathan, dan, 1).unwrap();

    assert_eq!(fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(), 0);
    assert_eq!(fixture.db.get_balance(dan, AssetId::default()).unwrap().amount.get(), 1000);
    fixture
        .transfer(dan, nathan, Asset::new(1000, AssetId::default()))
        .unwrap();

    let expiration = fixture
        .db
        .get::<WithdrawPermissionObject>(permit)
        .unwrap()
        .expiration;
    fixture
        .generate_blocks_until(expiration, true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    // Garbage collected.
    assert!(fixture
        .db
        .find::<WithdrawPermissionObject>(permit)
        .unwrap()
        .is_none());
    // The expired permission cannot be claimed.
    assert!(try_claim(&mut fixture, permit_id, nathan, dan, 5).is_err());
}

/// `operation_tests2/withdraw_permission_update` followed by
/// `withdraw_permission_delete` (combined: the delete needs the update's
/// state, and each C++ case only INVOKEs the previous one).
#[test]
fn withdraw_permission_update_and_delete() {
    use chain_core::helpers::TimePointSec;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::{
        WithdrawPermissionCreateOperation, WithdrawPermissionDeleteOperation,
        WithdrawPermissionUpdateOperation,
    };
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    let mut fixture = DatabaseFixture::for_test(
        "withdraw_permission_update_and_delete",
        "operation_tests2",
    );
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();

    let block_interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let create = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: 3600,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + block_interval * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    let permit = match fixture
        .push_operation(Operation::WithdrawPermissionCreate(create))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    let permit_id = WithdrawPermissionId::from_object_id(permit).unwrap();

    let mut update = WithdrawPermissionUpdateOperation {
        permission_to_update: permit_id,
        authorized_account: dan,
        withdraw_from_account: nathan,
        periods_until_expiration: 2,
        period_start_time: TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10),
        withdrawal_period_sec: 10,
        withdrawal_limit: Asset::new(12, AssetId::default()),
        ..WithdrawPermissionUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::WithdrawPermissionUpdate(update.clone()));

    require_throw_with_value!(fixture, update, periods_until_expiration, 0, Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, update, withdrawal_period_sec, 0, Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, update, withdrawal_limit, Asset::new(1, AssetId::new(12).unwrap()), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, update, withdrawal_limit, Asset::new(0, AssetId::default()), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, update, withdraw_from_account, AccountId::default(), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, update, authorized_account, AccountId::default(), Operation::WithdrawPermissionUpdate);
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 50);
    require_throw_with_value!(fixture, update, period_start_time, past, Operation::WithdrawPermissionUpdate);

    *fixture.trx.operations.last_mut().unwrap() = Operation::WithdrawPermissionUpdate(update);
    fixture.sign(&nathan_key);
    fixture.push_transaction().unwrap();

    let permit_object = fixture
        .db
        .get::<WithdrawPermissionObject>(permit)
        .unwrap()
        .clone();
    assert_eq!(permit_object.authorized_account, dan);
    assert_eq!(permit_object.withdraw_from_account, nathan);
    assert_eq!(permit_object.withdrawal_limit, Asset::new(12, AssetId::default()));
    assert_eq!(permit_object.withdrawal_period_sec, 10);

    // The delete operation.
    let delete = WithdrawPermissionDeleteOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        ..WithdrawPermissionDeleteOperation::default()
    };
    fixture.trx.operations = vec![Operation::WithdrawPermissionDelete(delete)];
    fixture.trx_signatures.clear();
    fixture.set_expiration();
    fixture.sign(&nathan_key);
    fixture.push_transaction().unwrap();
    assert!(fixture
        .db
        .find::<WithdrawPermissionObject>(permit)
        .unwrap()
        .is_none());
}

/// `operation_tests2/worker_create_test`.
#[test]
fn worker_create_test() {
    use chain_core::governance::{VestingBalanceWorkerType, WorkerIndex, WorkerObject, WorkerType};
    use chain_core::helpers::TimePointSec;
    use chain_core::vesting::{VestingBalanceObject, VestingPolicy};
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        VestingBalanceWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("worker_create_test", "operation_tests2");
    let key = parity_vectors::keys::generate_private_key("nathan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&key))
        .unwrap();
    crate::helpers::upgrade_to_lifetime_member(&mut fixture, nathan);
    fixture.generate_block();

    let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
    let op = WorkerCreateOperation {
        owner: nathan,
        daily_pay: fc_base::safe::Safe::new(1000),
        initializer: WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
            pay_vesting_period_days: 1,
        }),
        work_begin_date: begin,
        work_end_date: TimePointSec::new(begin.sec_since_epoch() + 2 * 86400),
        ..WorkerCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::WorkerCreate(op.clone()));

    require_throw_with_value!(fixture, op, daily_pay, fc_base::safe::Safe::new(-1), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, daily_pay, fc_base::safe::Safe::new(0), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, owner, AccountId::new(1000).unwrap(), Operation::WorkerCreate);
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 10);
    require_throw_with_value!(fixture, op, work_begin_date, past, Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, work_end_date, begin, Operation::WorkerCreate);

    *fixture.trx.operations.last_mut().unwrap() = Operation::WorkerCreate(op);
    fixture.set_expiration();
    fixture.push_transaction().unwrap();

    let worker_id = *fixture
        .db
        .get_index_type::<WorkerIndex>()
        .unwrap()
        .indices()
        .by_id
        .iter()
        .next()
        .unwrap()
        .1;
    let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
    assert_eq!(worker.worker_account, nathan);
    assert_eq!(worker.daily_pay, 1000);
    assert_eq!(worker.work_begin_date, begin);
    assert_eq!(worker.work_end_date, TimePointSec::new(begin.sec_since_epoch() + 2 * 86400));
    assert_ne!(worker.vote_for, worker.vote_against);

    let WorkerType::VestingBalance(VestingBalanceWorkerType { balance }) = worker.worker else {
        panic!("expected a vesting balance worker");
    };
    let balance = fixture
        .db
        .get::<VestingBalanceObject>(balance.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(balance.owner, nathan);
    assert_eq!(balance.balance, Asset::default());
    match balance.policy {
        VestingPolicy::Cdd(policy) => assert_eq!(policy.vesting_seconds, 86400),
        other => panic!("expected a CDD policy, got {other:?}"),
    }
}

/// `operation_tests2/mia_feeds`: witness-fed is cleared, the feed producers
/// are set, and the current feed is the median of the producers.
#[test]
fn mia_feeds() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetUpdateFeedProducersOperation, AssetUpdateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::publish_feed;

    let mut fixture = DatabaseFixture::for_test("mia_feeds", "operation_tests2");
    actors!(fixture, nathan, dan, ben, vikram);
    let bit_usd = crate::helpers::create_bitasset_cpp_defaults(&mut fixture, "USDBIT");
    let usd_object = fixture
        .db
        .get::<AssetObject>(bit_usd.to_object_id())
        .unwrap()
        .clone();

    let mut options = usd_object.options.clone();
    options.flags &= !IssuerPermissions::WITNESS_FED_ASSET;
    fixture
        .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
            issuer: usd_object.issuer,
            asset_to_update: bit_usd,
            new_issuer: Some(nathan.id),
            new_options: options,
            ..AssetUpdateOperation::default()
        }))
        .unwrap();
    fixture.generate_block();

    let mut producers = protocol::asset::asset_ops::IdSet::new();
    for who in [dan.id, ben.id, vikram.id] {
        producers.insert(who);
    }
    fixture
        .push_operation_void(Operation::AssetUpdateFeedProducers(
            AssetUpdateFeedProducersOperation {
                issuer: nathan.id,
                asset_to_update: bit_usd,
                new_feed_producers: producers,
                ..AssetUpdateFeedProducersOperation::default()
            },
        ))
        .unwrap();
    fixture.generate_block();

    let bitasset_id = fixture
        .db
        .get::<AssetObject>(bit_usd.to_object_id())
        .unwrap()
        .bitasset_data_id
        .unwrap();
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    for who in [dan.id, ben.id, vikram.id] {
        assert!(bitasset.feeds.get(&who).is_some(), "{who:?}");
    }
    assert!(bitasset
        .current_feed
        .as_price_feed()
        .margin_call_params_equal(&PriceFeed::default()));

    let core = |amount: i64| Asset::new(amount, AssetId::default());
    let usd = |amount: i64| Asset::new(amount, bit_usd);
    let precision = protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(core(precision), usd(30)).invert();
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, bit_usd, vikram.id, &feed, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert!((bitasset.current_feed.settlement_price.to_real() - 30.0 / precision as f64).abs() < f64::EPSILON);
    assert_eq!(
        bitasset.current_feed.maintenance_collateral_ratio,
        protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
    );

    // A second, lower feed: the upper median keeps 30.
    feed.settlement_price = Price::new(core(precision), usd(25)).invert();
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, bit_usd, ben.id, &feed, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(
        bitasset.current_feed.settlement_price.to_real(),
        30.0 / precision as f64
    );

    // A third feed with invalid ratios is ignored.
    feed.settlement_price = Price::new(core(precision), usd(40)).invert();
    feed.core_exchange_rate = feed.settlement_price;
    feed.maximum_short_squeeze_ratio = 1001;
    feed.maintenance_collateral_ratio = 1001;
    publish_feed(&mut fixture, bit_usd, dan.id, &feed, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(
        bitasset.current_feed.settlement_price.to_real(),
        30.0 / precision as f64
    );

    // Nathan is not a feed producer.
    fixture.trx.operations = vec![Operation::AssetPublishFeed(
        protocol::asset::asset_ops::AssetPublishFeedOperation {
            publisher: nathan.id,
            asset_id: bit_usd,
            feed,
            ..protocol::asset::asset_ops::AssetPublishFeedOperation::default()
        },
    )];
    fixture.set_expiration();
    fixture.set_fees();
    assert!(fixture.push_transaction().is_err());
}

/// `operation_tests2/feed_limit_test`: with fewer feeds than `minimum_feeds`
/// there is no current feed.
///
/// The C++ `INVOKE(mia_feeds)` is repeated here with the same setup.
#[test]
fn feed_limit_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{
        AssetUpdateBitassetOperation, AssetUpdateFeedProducersOperation, AssetUpdateOperation,
    };
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::publish_feed;

    let mut fixture = DatabaseFixture::for_test("feed_limit_test", "operation_tests2");
    actors!(fixture, nathan, dan, ben, vikram);
    let bit_usd = crate::helpers::create_bitasset_cpp_defaults(&mut fixture, "USDBIT");
    let usd_object = fixture.db.get::<AssetObject>(bit_usd.to_object_id()).unwrap().clone();
    let mut options = usd_object.options.clone();
    options.flags &= !IssuerPermissions::WITNESS_FED_ASSET;
    fixture.push_operation_void(Operation::AssetUpdate(AssetUpdateOperation { issuer: usd_object.issuer, asset_to_update: bit_usd, new_issuer: Some(nathan.id), new_options: options, ..AssetUpdateOperation::default() })).unwrap();
    fixture.generate_block();
    let mut producers = protocol::asset::asset_ops::IdSet::new();
    for who in [dan.id, ben.id, vikram.id] { producers.insert(who); }
    fixture.push_operation_void(Operation::AssetUpdateFeedProducers(AssetUpdateFeedProducersOperation { issuer: nathan.id, asset_to_update: bit_usd, new_feed_producers: producers, ..AssetUpdateFeedProducersOperation::default() })).unwrap();
    fixture.generate_block();

    let core = |amount: i64| Asset::new(amount, AssetId::default());
    let usd = |amount: i64| Asset::new(amount, bit_usd);
    let precision = protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    for (who, amount) in [(vikram.id, 30), (ben.id, 25), (dan.id, 40)] {
        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(core(precision), usd(amount)).invert();
        feed.core_exchange_rate = feed.settlement_price;
        publish_feed(&mut fixture, bit_usd, who, &feed, None);
    }

    let bitasset_id = fixture.db.get::<AssetObject>(bit_usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(!bitasset.current_feed.settlement_price.is_null());

    // minimum feeds to 4: the current feed is gone.
    let mut options = bitasset.options.clone();
    options.minimum_feeds = 4;
    fixture.push_operation_void(Operation::AssetUpdateBitasset(AssetUpdateBitassetOperation { issuer: nathan.id, asset_to_update: bit_usd, new_options: options, ..AssetUpdateBitassetOperation::default() })).unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset.current_feed.settlement_price.is_null());

    // back to 3: it is there again.
    let mut options = bitasset.options.clone();
    options.minimum_feeds = 3;
    fixture.push_operation_void(Operation::AssetUpdateBitasset(AssetUpdateBitassetOperation { issuer: nathan.id, asset_to_update: bit_usd, new_options: options, ..AssetUpdateBitassetOperation::default() })).unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(!bitasset.current_feed.settlement_price.is_null());
}

/// `operation_tests2/refund_worker_test`: a refund worker burns the budget it
/// is paid and stops being active after its term.
#[test]
fn refund_worker_test() {
    use chain_core::account::AccountObject;
    use chain_core::governance::{WorkerIndex, WorkerObject, WorkerType};
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::Asset;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        RefundWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("refund_worker_test", "operation_tests2");
    let key = parity_vectors::keys::generate_private_key("nathan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&key))
        .unwrap();
    crate::helpers::upgrade_to_lifetime_member(&mut fixture, nathan);
    fixture.generate_block();
    let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
    let end = TimePointSec::new(begin.sec_since_epoch() + 2 * 86400);
    let op = WorkerCreateOperation {
        owner: nathan,
        daily_pay: Safe::new(1000),
        initializer: WorkerInitializer::Refund(RefundWorkerInitializer {}),
        work_begin_date: begin,
        work_end_date: end,
        ..WorkerCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::WorkerCreate(op.clone()));

    require_throw_with_value!(fixture, op, daily_pay, Safe::new(-1), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, daily_pay, Safe::new(0), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, owner, AccountId::new(1000).unwrap(), Operation::WorkerCreate);
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 10);
    require_throw_with_value!(fixture, op, work_begin_date, past, Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, work_end_date, begin, Operation::WorkerCreate);

    *fixture.trx.operations.last_mut().unwrap() = Operation::WorkerCreate(op);
    fixture.set_expiration();
    fixture.sign(&key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    let worker_id = *fixture
        .db
        .get_index_type::<WorkerIndex>()
        .unwrap()
        .indices()
        .by_id
        .iter()
        .next()
        .unwrap()
        .1;
    let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
    assert_eq!(worker.worker_account, nathan);
    assert_eq!(worker.daily_pay, 1000);
    assert_eq!(worker.work_begin_date, begin);
    assert_eq!(worker.work_end_date, end);

    fixture
        .transfer(AccountId::default(), nathan, Asset::new(100000, AssetId::default()))
        .unwrap();

    // Vote for the worker.
    let account = fixture.db.get::<AccountObject>(nathan.to_object_id()).unwrap().clone();
    let mut options = account.options.clone();
    options.votes.insert(worker.vote_for);
    fixture
        .push_operation_void(Operation::AccountUpdate(AccountUpdateOperation {
            account: nathan,
            new_options: Some(options),
            ..AccountUpdateOperation::default()
        }))
        .unwrap();

    // Burn half of the max supply from the reserve.
    fixture
        .push_operation_void(Operation::AssetReserve(protocol::asset::asset_ops::AssetReserveOperation {
            payer: AccountId::default(),
            amount_to_reserve: Asset::new(MAX_SHARE_SUPPLY / 2, AssetId::default()),
            ..protocol::asset::asset_ops::AssetReserveOperation::default()
        }))
        .unwrap();
    fixture.verify_asset_supplies().unwrap();

    for expected in [1000, 2000] {
        let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
        fixture.verify_asset_supplies().unwrap();
        let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
        match worker.worker {
            WorkerType::Refund(refund) => assert_eq!(refund.total_burned, expected),
            other => panic!("expected a refund worker, got {other:?}"),
        }
    }
    let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
    let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
    assert!(!worker.is_active(fixture.db.head_block_time()));
    match worker.worker {
        WorkerType::Refund(refund) => assert_eq!(refund.total_burned, 2000),
        other => panic!("expected a refund worker, got {other:?}"),
    }
}

/// `operation_tests2/burn_worker_test`: a refund worker burns the budget it
/// is paid and stops being active after its term.
#[test]
fn burn_worker_test() {
    use chain_core::account::AccountObject;
    use chain_core::governance::{WorkerIndex, WorkerObject, WorkerType};
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::Asset;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        BurnWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("burn_worker_test", "operation_tests2");
    let key = parity_vectors::keys::generate_private_key("nathan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&key))
        .unwrap();
    crate::helpers::upgrade_to_lifetime_member(&mut fixture, nathan);
    fixture.generate_block();
    let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
    let end = TimePointSec::new(begin.sec_since_epoch() + 2 * 86400);
    let op = WorkerCreateOperation {
        owner: nathan,
        daily_pay: Safe::new(1000),
        initializer: WorkerInitializer::Burn(BurnWorkerInitializer {}),
        work_begin_date: begin,
        work_end_date: end,
        ..WorkerCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::WorkerCreate(op.clone()));

    require_throw_with_value!(fixture, op, daily_pay, Safe::new(-1), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, daily_pay, Safe::new(0), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, owner, AccountId::new(1000).unwrap(), Operation::WorkerCreate);
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 10);
    require_throw_with_value!(fixture, op, work_begin_date, past, Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, work_end_date, begin, Operation::WorkerCreate);

    *fixture.trx.operations.last_mut().unwrap() = Operation::WorkerCreate(op);
    fixture.set_expiration();
    fixture.sign(&key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    let worker_id = *fixture
        .db
        .get_index_type::<WorkerIndex>()
        .unwrap()
        .indices()
        .by_id
        .iter()
        .next()
        .unwrap()
        .1;
    let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
    assert_eq!(worker.worker_account, nathan);
    assert_eq!(worker.daily_pay, 1000);
    assert_eq!(worker.work_begin_date, begin);
    assert_eq!(worker.work_end_date, end);

    fixture
        .transfer(AccountId::default(), nathan, Asset::new(100000, AssetId::default()))
        .unwrap();

    // Vote for the worker.
    let account = fixture.db.get::<AccountObject>(nathan.to_object_id()).unwrap().clone();
    let mut options = account.options.clone();
    options.votes.insert(worker.vote_for);
    fixture
        .push_operation_void(Operation::AccountUpdate(AccountUpdateOperation {
            account: nathan,
            new_options: Some(options),
            ..AccountUpdateOperation::default()
        }))
        .unwrap();

    // Burn half of the max supply from the reserve.
    fixture
        .push_operation_void(Operation::AssetReserve(protocol::asset::asset_ops::AssetReserveOperation {
            payer: AccountId::default(),
            amount_to_reserve: Asset::new(MAX_SHARE_SUPPLY / 2, AssetId::default()),
            ..protocol::asset::asset_ops::AssetReserveOperation::default()
        }))
        .unwrap();
    fixture.verify_asset_supplies().unwrap();
    let null_balance = |fixture: &DatabaseFixture| {
        fixture.db.get_balance(protocol::types::config::NULL_ACCOUNT, AssetId::default()).unwrap().amount.get()
    };
    assert_eq!(null_balance(&fixture), 0);

    for expected in [1000, 2000] {
        let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
        fixture.verify_asset_supplies().unwrap();
        let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
        match worker.worker {
            WorkerType::Burn(burn) => assert_eq!(burn.total_burned, expected),
            other => panic!("expected a burn worker, got {other:?}"),
        }
        assert_eq!(null_balance(&fixture), expected);
    }
    let maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(maintenance, true, SKIP_ALL).unwrap();
    let worker = fixture.db.get::<WorkerObject>(worker_id).unwrap().clone();
    assert!(!worker.is_active(fixture.db.head_block_time()));
    match worker.worker {
        WorkerType::Burn(burn) => assert_eq!(burn.total_burned, 2000),
        other => panic!("expected a burn worker, got {other:?}"),
    }
    assert_eq!(null_balance(&fixture), 2000);
}


/// `operation_tests2/vbo_withdraw_different`: a withdrawal of the wrong
/// asset is rejected, the right one succeeds.
#[test]
fn vbo_withdraw_different() {
    use chain_core::helpers::TimePointSec;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        LinearVestingPolicyInitializer, VestingBalanceCreateOperation, VestingBalanceWithdrawOperation,
        VestingPolicyInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_uia;

    let mut fixture = DatabaseFixture::for_test("vbo_withdraw_different", "operation_tests2");
    actors!(fixture, alice, izzy);
    let stuff = create_uia(&mut fixture, "STUFF", izzy.id, 0).unwrap();
    fixture.issue_uia(alice.id, Asset::new(1000, stuff)).unwrap();

    // Deposit STUFF with a linear vesting policy.
    let create = VestingBalanceCreateOperation {
        creator: alice.id,
        owner: alice.id,
        amount: Asset::new(100, stuff),
        policy: VestingPolicyInitializer::Linear(LinearVestingPolicyInitializer {
            begin_timestamp: fixture.db.head_block_time(),
            vesting_cliff_seconds: 30,
            vesting_duration_seconds: 30,
        }),
        ..VestingBalanceCreateOperation::default()
    };
    let result = fixture
        .push_operation(Operation::VestingBalanceCreate(create))
        .unwrap();
    let vbo = match result {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };

    // Wait for the balance to mature.
    fixture.generate_blocks(30);
    assert_eq!(
        fixture
            .db
            .get::<chain_core::vesting::VestingBalanceObject>(vbo)
            .unwrap()
            .get_allowed_withdraw(fixture.db.head_block_time()),
        Asset::new(100, stuff)
    );

    let withdraw = |fixture: &mut DatabaseFixture, amount: Asset| -> Result<(), chain_core::database::ChainError> {
        fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(
            VestingBalanceWithdrawOperation {
                vesting_balance: protocol::types::ids::VestingBalanceId::from_object_id(vbo).unwrap(),
                amount,
                owner: alice.id,
                ..VestingBalanceWithdrawOperation::default()
            },
        )];
        fixture.set_expiration();
        fixture.push_transaction().map(|_| ())
    };

    // A wrong asset is rejected (it used to abort the process).
    assert!(withdraw(&mut fixture, Asset::new(100, AssetId::default())).is_err());
    // The right one succeeds.
    withdraw(&mut fixture, Asset::new(100, stuff)).unwrap();
    let _ = TimePointSec::default();
    let _ = AccountId::default();
}

/// `operation_tests2/withdraw_permission_incremental_case`: partial claims
/// within each withdrawal period, with the period descriptor checked before
/// and after every claim.
#[test]
fn withdraw_permission_incremental_case() {
    use chain_core::helpers::TimePointSec;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use parity_vectors::database_fixture::SKIP_ALL;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::{
        WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    };
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    /// `current_period(permit, current_time)` of the C++ test file: the start
    /// and end of the period containing `current_time`, with the available and
    /// claimed amounts.
    fn current_period(
        permit: &WithdrawPermissionObject,
        current_time: TimePointSec,
    ) -> (TimePointSec, TimePointSec, Asset, Asset) {
        let available = permit.available_this_period(current_time);
        let claimed = Asset::new(
            permit.withdrawal_limit.amount.get() - available.amount.get(),
            permit.withdrawal_limit.asset_id,
        );
        let periods = (current_time.sec_since_epoch()
            - permit.period_start_time.sec_since_epoch())
            / permit.withdrawal_period_sec;
        let start = TimePointSec::new(
            permit.period_start_time.sec_since_epoch() + periods * permit.withdrawal_period_sec,
        );
        let end = TimePointSec::new(start.sec_since_epoch() + permit.withdrawal_period_sec);
        (start, end, available, claimed)
    }

    let mut fixture =
        DatabaseFixture::for_test("withdraw_permission_incremental_case", "operation_tests2");
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    // The permission the C++ `INVOKE(withdraw_permission_create)` leaves.
    let block_interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let period_duration = 3600u32;
    let create = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: period_duration,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + block_interval * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    let expected_first_start = create.period_start_time;
    let permit = match fixture
        .push_operation(Operation::WithdrawPermissionCreate(create))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    let permit_id = WithdrawPermissionId::from_object_id(permit).unwrap();

    // Wait until the permission period starts.
    {
        let before = fixture
            .db
            .get::<WithdrawPermissionObject>(permit)
            .unwrap()
            .clone();
        assert_eq!(before.period_start_time.sec_since_epoch(), expected_first_start.sec_since_epoch());
        fixture.generate_blocks_until(before.period_start_time, true, SKIP_ALL).unwrap();
    }

    // Before withdrawing, check the period description.
    {
        let object = fixture.db.get::<WithdrawPermissionObject>(permit).unwrap().clone();
        let (start, end, available, _) = current_period(&object, fixture.db.head_block_time());
        assert_eq!(start.sec_since_epoch(), expected_first_start.sec_since_epoch());
        assert_eq!(
            end.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration
        );
        assert_eq!(available.amount.get(), 5);
    }

    // One period: check the descriptor, claim `amount`, check it again, then
    // advance to the next period.
    let mut claim_and_check = |fixture: &mut DatabaseFixture, amount: i64, offset: u32| {
        let object = fixture.db.get::<WithdrawPermissionObject>(permit).unwrap().clone();
        assert!(fixture.db.find::<WithdrawPermissionObject>(permit).unwrap().is_some());
        let (start, end, available, _) = current_period(&object, fixture.db.head_block_time());
        assert_eq!(available.amount.get(), 5);
        assert_eq!(
            start.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * offset
        );
        assert_eq!(
            end.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * (offset + 1)
        );

        let claim = WithdrawPermissionClaimOperation {
            withdraw_permission: permit_id,
            withdraw_from_account: nathan,
            withdraw_to_account: dan,
            amount_to_withdraw: Asset::new(amount, AssetId::default()),
            ..WithdrawPermissionClaimOperation::default()
        };
        fixture.trx.operations = vec![Operation::WithdrawPermissionClaim(claim)];
        fixture.set_expiration();
        fixture.sign(&dan_key);
        fixture.push_transaction().unwrap();

        let object = fixture.db.get::<WithdrawPermissionObject>(permit).unwrap().clone();
        assert!(fixture.db.find::<WithdrawPermissionObject>(permit).unwrap().is_some());
        assert_eq!(object.claimed_this_period, amount);
        let (start, end, available, _) = current_period(&object, fixture.db.head_block_time());
        assert_eq!(available.amount.get(), 5 - amount);
        assert_eq!(
            start.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * offset
        );
        assert_eq!(
            end.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * (offset + 1)
        );
        fixture.trx_clear();
        let next = TimePointSec::new(
            object.period_start_time.sec_since_epoch() + object.withdrawal_period_sec,
        );
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    };
    claim_and_check(&mut fixture, 4, 0);
    claim_and_check(&mut fixture, 1, 1);

    // The third period passes without a claim.
    {
        let object = fixture.db.get::<WithdrawPermissionObject>(permit).unwrap().clone();
        assert!(fixture.db.find::<WithdrawPermissionObject>(permit).unwrap().is_some());
        let (start, end, available, _) = current_period(&object, fixture.db.head_block_time());
        assert_eq!(available.amount.get(), 5);
        assert_eq!(
            start.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * 2
        );
        assert_eq!(
            end.sec_since_epoch(),
            expected_first_start.sec_since_epoch() + period_duration * 3
        );
        // Advance to the end of the period.
        fixture.generate_blocks_until(end, true, SKIP_ALL).unwrap();
    }

    claim_and_check(&mut fixture, 5, 3);
    claim_and_check(&mut fixture, 3, 4);

    // All the periods are completed: the permission is gone.
    assert!(fixture.db.find::<WithdrawPermissionObject>(permit).unwrap().is_none());
    assert_eq!(fixture.get_balance(nathan, AssetId::default()), 987);
    assert_eq!(fixture.get_balance(dan, AssetId::default()), 13);
}

/// The accounts and one permission that the C++
/// `INVOKE(withdraw_permission_create)` leaves in the fixture.
struct WithdrawPermissionSetup {
    nathan: protocol::types::ids::AccountId,
    dan: protocol::types::ids::AccountId,
    nathan_key: platform_crypto::ecc::PrivateKey,
    dan_key: platform_crypto::ecc::PrivateKey,
    permit: protocol::types::object_id::ObjectIdType,
    permit_id: protocol::types::ids::WithdrawPermissionId,
}

fn setup_withdraw_permission(name: &str) -> (DatabaseFixture, WithdrawPermissionSetup) {
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::WithdrawPermissionCreateOperation;
    use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

    let mut fixture = DatabaseFixture::for_test(name, "operation_tests2");
    let nathan_key = parity_vectors::keys::generate_private_key("nathan");
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let nathan = fixture
        .create_account("nathan", parity_vectors::keys::public_key_of(&nathan_key))
        .unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(1000, AssetId::default()))
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let block_interval = u32::from(fixture.db.get_global_properties().parameters.block_interval);
    let create = WithdrawPermissionCreateOperation {
        authorized_account: dan,
        withdraw_from_account: nathan,
        withdrawal_limit: Asset::new(5, AssetId::default()),
        withdrawal_period_sec: 3600,
        periods_until_expiration: 5,
        period_start_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + block_interval * 5,
        ),
        ..WithdrawPermissionCreateOperation::default()
    };
    let permit = match fixture
        .push_operation(Operation::WithdrawPermissionCreate(create))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    let permit_id = WithdrawPermissionId::from_object_id(permit).unwrap();
    (
        fixture,
        WithdrawPermissionSetup { nathan, dan, nathan_key, dan_key, permit, permit_id },
    )
}

/// The body of `operation_tests2/withdraw_permission_update`, shared by the
/// update and delete cases as the C++ `INVOKE`.
fn apply_withdraw_permission_update(
    mut fixture: &mut DatabaseFixture,
    setup: &WithdrawPermissionSetup,
) {
    use chain_core::helpers::TimePointSec;
    use chain_core::withdraw_permission::WithdrawPermissionObject;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::WithdrawPermissionUpdateOperation;
    use protocol::types::ids::{AccountId, AssetId};

    fixture.set_expiration();
    let head = fixture.db.head_block_time();
    let mut op = WithdrawPermissionUpdateOperation {
        permission_to_update: setup.permit_id,
        authorized_account: setup.dan,
        withdraw_from_account: setup.nathan,
        periods_until_expiration: 2,
        period_start_time: TimePointSec::new(head.sec_since_epoch() + 10),
        withdrawal_period_sec: 10,
        withdrawal_limit: Asset::new(12, AssetId::default()),
        ..WithdrawPermissionUpdateOperation::default()
    };
    fixture.trx.operations = vec![Operation::WithdrawPermissionUpdate(op.clone())];
    require_throw_with_value!(fixture, op, periods_until_expiration, 0, Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, withdrawal_period_sec, 0, Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, withdrawal_limit, Asset::new(1, AssetId::new(12).unwrap()), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, withdrawal_limit, Asset::new(0, AssetId::default()), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, withdraw_from_account, AccountId::new(0).unwrap(), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, authorized_account, AccountId::new(0).unwrap(), Operation::WithdrawPermissionUpdate);
    require_throw_with_value!(fixture, op, period_start_time, TimePointSec::new(head.sec_since_epoch() - 50), Operation::WithdrawPermissionUpdate);
    *fixture.trx.operations.last_mut().unwrap() = Operation::WithdrawPermissionUpdate(op);
    fixture.sign(&setup.nathan_key);
    fixture.push_transaction().unwrap();

    let object = fixture.db.get::<WithdrawPermissionObject>(setup.permit).unwrap();
    assert_eq!(object.authorized_account, setup.dan);
    assert_eq!(object.withdraw_from_account, setup.nathan);
    assert_eq!(object.period_start_time, TimePointSec::new(head.sec_since_epoch() + 10));
    assert_eq!(object.withdrawal_limit, Asset::new(12, AssetId::default()));
    assert_eq!(object.withdrawal_period_sec, 10);
}

/// `operation_tests2/withdraw_permission_update`.
#[test]
fn withdraw_permission_update() {
    let (mut fixture, setup) = setup_withdraw_permission("withdraw_permission_update");
    apply_withdraw_permission_update(&mut fixture, &setup);
}

/// `operation_tests2/withdraw_permission_delete`.
#[test]
fn withdraw_permission_delete() {
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::WithdrawPermissionDeleteOperation;

    let (mut fixture, setup) = setup_withdraw_permission("withdraw_permission_delete");
    apply_withdraw_permission_update(&mut fixture, &setup);

    let op = WithdrawPermissionDeleteOperation {
        authorized_account: setup.dan,
        withdraw_from_account: setup.nathan,
        withdrawal_permission: setup.permit_id,
        ..WithdrawPermissionDeleteOperation::default()
    };
    fixture.set_expiration();
    fixture.trx.operations = vec![Operation::WithdrawPermissionDelete(op)];
    fixture.sign(&setup.nathan_key);
    fixture.push_transaction().unwrap();
    assert!(fixture
        .db
        .find::<chain_core::withdraw_permission::WithdrawPermissionObject>(setup.permit)
        .unwrap()
        .is_none());
}

/// `operation_tests2/withdraw_permission_whitelist_asset_test`: a claim on a
/// whitelisted asset is rejected, repeated twice with the state undone by
/// `pop_block`.
#[test]
fn withdraw_permission_whitelist_asset_test() {
    use chain_core::database::Database;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::Asset;
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::core::operations::Operation;
    use protocol::ops::withdraw_permission::{
        WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    };
    use protocol::types::ids::{AssetId, WithdrawPermissionId};

    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;

    let mut fixture = DatabaseFixture::for_test("withdraw_permission_whitelist_asset_test", "operation_tests2");
    let key = keys::null_private_key();
    fixture.generate_block_with(skip, &key, 0);

    for _ in 0..2 {
        let mut blocks = 0;
        fixture.set_expiration();
        actors!(fixture, nathan, dan, izzy);
        let uia = fixture
            .create_user_issued_asset_with(
                "ADVANCED",
                izzy.id,
                protocol::types::permissions::IssuerPermissions::WHITE_LIST,
                protocol::asset::asset::Price::new(
                    Asset::new(1, AssetId::new(1).unwrap()),
                    Asset::new(1, AssetId::default()),
                ),
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap();
        fixture.issue_uia(nathan.id, Asset::new(1000, uia)).unwrap();

        // Make a whitelist authority.
        let update = AssetUpdateOperation {
            issuer: izzy.id,
            asset_to_update: uia,
            new_options: {
                let mut options = fixture.db.get::<chain_core::asset::AssetObject>(uia.to_object_id()).unwrap().options.clone();
                options.whitelist_authorities.insert(izzy.id);
                options
            },
            ..AssetUpdateOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdate(update)).unwrap();

        // Add dan to the whitelist.
        crate::helpers::upgrade_to_lifetime_member(&mut fixture, izzy.id);
        let whitelist = AccountWhitelistOperation {
            authorizing_account: izzy.id,
            account_to_list: dan.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        };
        fixture.push_operation_void(Operation::AccountWhitelist(whitelist)).unwrap();

        // Create the withdrawal permission.
        let create = WithdrawPermissionCreateOperation {
            authorized_account: dan.id,
            withdraw_from_account: nathan.id,
            withdrawal_limit: Asset::new(5, uia),
            withdrawal_period_sec: 3600,
            periods_until_expiration: 5,
            period_start_time: TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1),
            ..WithdrawPermissionCreateOperation::default()
        };
        fixture.push_operation(Operation::WithdrawPermissionCreate(create)).unwrap();

        // Get to the time point when withdrawal is possible.
        fixture.generate_block_with(skip, &key, 0);
        blocks += 1;
        fixture.set_expiration();

        // The claim throws because the asset is whitelisted.
        let claim = WithdrawPermissionClaimOperation {
            withdraw_permission: WithdrawPermissionId::default(),
            withdraw_from_account: nathan.id,
            withdraw_to_account: dan.id,
            amount_to_withdraw: Asset::new(5, uia),
            ..WithdrawPermissionClaimOperation::default()
        };
        fixture.trx.operations = vec![Operation::WithdrawPermissionClaim(claim)];
        assert!(fixture.push_transaction().is_err());
        fixture.trx_clear();

        // Undo the transactions and reset.
        fixture.generate_block_with(skip, &key, 0);
        blocks += 1;
        while blocks > 0 {
            fixture.pop_block().unwrap();
            blocks -= 1;
        }
    }
}

/// `operation_tests2/global_settle_test`: a globally settled market, once
/// before and once after the BSIP35 rounding hardfork, with `pop_block`
/// undoing each pass.
#[test]
fn global_settle_test() {
    use chain_core::database::Database;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::AssetGlobalSettleOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        borrow, create_sell_order, force_settle, publish_feed, update_feed_producers,
    };

    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;
    let key = keys::null_private_key();

    let mut fixture = DatabaseFixture::for_test("global_settle_test", "operation_tests2");
    fixture.generate_block_with(skip, &key, 0);

    for i in 0..2 {
        if i == 1 {
            let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
            let hardfork = chain_core::hardfork::hardfork_core_342_time();
            fixture
                .generate_blocks_until(
                    TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)),
                    true,
                    skip,
                )
                .unwrap();
            let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
            fixture.generate_blocks_until(next, true, skip).unwrap();
            if fixture.db.head_block_time() <= hardfork {
                fixture.generate_block_with(skip, &key, 0);
            }
        }
        fixture.set_expiration();

        actors!(fixture, nathan, ben, valentine, dan);
        let bit_usd = fixture
            .create_bitasset(
                "USDBIT",
                nathan.id,
                100,
                IssuerPermissions::GLOBAL_SETTLE | IssuerPermissions::CHARGE_MARKET_FEE,
                2,
                AssetId::default(),
                fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
                None,
                None,
            )
            .unwrap();

        update_feed_producers(&mut fixture, bit_usd, &[nathan.id]);
        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(Asset::new(1000, bit_usd), Asset::new(500, AssetId::default()));
        feed.core_exchange_rate = feed.settlement_price;
        feed.maintenance_collateral_ratio = 1750;
        feed.maximum_short_squeeze_ratio = 1500;
        publish_feed(&mut fixture, bit_usd, nathan.id, &feed, None);

        for who in [ben.id, valentine.id, dan.id] {
            fixture
                .transfer(AccountId::default(), who, Asset::new(10_000, AssetId::default()))
                .unwrap();
        }
        borrow(&mut fixture, ben.id, Asset::new(1000, bit_usd), Asset::new(1000, AssetId::default()));
        assert_eq!(fixture.get_balance(ben.id, bit_usd), 1000);
        assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 9000);

        let sell = |fixture: &mut DatabaseFixture, who, sell: Asset, receive: Asset| {
            create_sell_order(fixture, who, sell, receive, maximum_time(), Price::unit_price(AssetId::default()))
        };
        sell(&mut fixture, ben.id, Asset::new(1000, bit_usd), Asset::new(1000, AssetId::default()));
        assert_eq!(fixture.get_balance(ben.id, bit_usd), 0);
        assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 9000);

        sell(&mut fixture, valentine.id, Asset::new(1000, AssetId::default()), Asset::new(1000, bit_usd));
        assert_eq!(fixture.get_balance(ben.id, bit_usd), 0);
        assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 10_000);
        assert_eq!(fixture.get_balance(valentine.id, bit_usd), 990);
        assert_eq!(fixture.get_balance(valentine.id, AssetId::default()), 9000);

        borrow(&mut fixture, valentine.id, Asset::new(500, bit_usd), Asset::new(600, AssetId::default()));
        assert_eq!(fixture.get_balance(valentine.id, bit_usd), 1490);
        assert_eq!(fixture.get_balance(valentine.id, AssetId::default()), 8400);

        sell(&mut fixture, valentine.id, Asset::new(500, bit_usd), Asset::new(600, AssetId::default()));
        assert_eq!(fixture.get_balance(valentine.id, bit_usd), 990);
        assert_eq!(fixture.get_balance(valentine.id, AssetId::default()), 8400);

        sell(&mut fixture, dan.id, Asset::new(600, AssetId::default()), Asset::new(500, bit_usd));
        assert_eq!(fixture.get_balance(valentine.id, bit_usd), 990);
        assert_eq!(fixture.get_balance(valentine.id, AssetId::default()), 9000);
        assert_eq!(fixture.get_balance(ben.id, bit_usd), 0);
        assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 10_000);
        assert_eq!(fixture.get_balance(dan.id, bit_usd), 495);
        assert_eq!(fixture.get_balance(dan.id, AssetId::default()), 9400);

        // Add some collateral.
        borrow(&mut fixture, ben.id, Asset::new(0, bit_usd), Asset::new(1000, AssetId::default()));
        assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 9000);

        // Global settlement.
        let mut op = AssetGlobalSettleOperation {
            asset_to_settle: bit_usd,
            issuer: nathan.id,
            settle_price: Price::new(Asset::new(11, bit_usd), Asset::new(10, AssetId::default())),
            ..AssetGlobalSettleOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetGlobalSettle(op.clone())];
        parity_vectors::require_throw_with_value!(
            fixture, op, settle_price,
            Price::new(Asset::new(1000, bit_usd), Asset::new(2001, AssetId::default())),
            Operation::AssetGlobalSettle
        );
        parity_vectors::require_throw_with_value!(
            fixture, op, asset_to_settle, AssetId::default(), Operation::AssetGlobalSettle
        );
        parity_vectors::require_throw_with_value!(
            fixture, op, asset_to_settle, AssetId::new(100).unwrap(), Operation::AssetGlobalSettle
        );
        parity_vectors::require_throw_with_value!(
            fixture, op, issuer, AccountId::new(2).unwrap(), Operation::AssetGlobalSettle
        );
        *fixture.trx.operations.last_mut().unwrap() = Operation::AssetGlobalSettle(op);
        fixture.sign(&nathan.private_key);
        fixture.push_transaction().unwrap();

        force_settle(&mut fixture, valentine.id, Asset::new(990, bit_usd)).unwrap();
        force_settle(&mut fixture, dan.id, Asset::new(495, bit_usd)).unwrap();

        assert_eq!(fixture.get_balance(valentine.id, bit_usd), 0);
        assert_eq!(fixture.get_balance(valentine.id, AssetId::default()), 10_045);
        assert_eq!(fixture.get_balance(ben.id, bit_usd), 0);
        if i == 1 {
            // BSIP35: better rounding.
            assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 10_090);
            assert_eq!(fixture.get_balance(dan.id, AssetId::default()), 9850);
        } else {
            assert_eq!(fixture.get_balance(ben.id, AssetId::default()), 10_091);
            assert_eq!(fixture.get_balance(dan.id, AssetId::default()), 9849);
        }
        assert_eq!(fixture.get_balance(dan.id, bit_usd), 0);

        // Undo the transactions and reset.
        fixture.generate_block_with(skip, &key, 0);
        fixture.pop_block().unwrap();
    }
}

/// `operation_tests2/force_settle_test`: force settlement of a bitasset, once
/// before and once after the BSIP35 rounding hardfork, undoing each pass with
/// `pop_block`.
#[test]
fn force_settle_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::database::Database;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::{CallOrderIndex, ForceSettlementIndex, ForceSettlementObject};
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetUpdateBitassetOperation, AssetUpdateOperation};
    use protocol::core::base::OperationResult;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId, CallOrderId, ForceSettlementId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, force_settle, publish_feed, update_feed_producers};

    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;
    let key = keys::null_private_key();
    let core = AssetId::default();

    let mut fixture = DatabaseFixture::for_test("force_settle_test", "operation_tests2");
    fixture.generate_block_with(skip, &key, 0);

    for i in 0..2 {
        if i == 1 {
            let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
            let hardfork = chain_core::hardfork::hardfork_core_342_time();
            fixture
                .generate_blocks_until(
                    TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)),
                    true,
                    skip,
                )
                .unwrap();
            let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
            fixture.generate_blocks_until(next, true, skip).unwrap();
            if fixture.db.head_block_time() <= hardfork {
                fixture.generate_block_with(skip, &key, 0);
            }
        }
        fixture.set_expiration();

        let mut blocks: u32 = 0;
        actors!(fixture, nathan, shorter1, shorter2, shorter3, shorter4, shorter5);

        let initial_balance: i64 = 100_000_000;
        for who in [shorter1.id, shorter2.id, shorter3.id, shorter4.id, shorter5.id] {
            fixture
                .transfer(AccountId::default(), who, Asset::new(initial_balance, core))
                .unwrap();
        }

        let bitusd = fixture
            .create_bitasset(
                "USDBIT",
                nathan.id,
                100,
                IssuerPermissions::DISABLE_FORCE_SETTLE,
                2,
                core,
                fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
                None,
                None,
            )
            .unwrap();

        let update_bitasset_options = |fixture: &mut DatabaseFixture,
                                       change: &dyn Fn(&mut protocol::asset::asset_ops::BitassetOptions)| {
            let object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
            let bitasset = fixture
                .db
                .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
                .unwrap()
                .clone();
            let mut options = bitasset.options.clone();
            change(&mut options);
            let op = AssetUpdateBitassetOperation {
                issuer: object.issuer,
                asset_to_update: bitusd,
                new_options: options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
        };
        let update_asset_options = |fixture: &mut DatabaseFixture,
                                    change: &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions)| {
            let object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
            let mut options = object.options.clone();
            change(&mut options);
            let op = AssetUpdateOperation {
                issuer: object.issuer,
                asset_to_update: bitusd,
                new_options: options,
                ..AssetUpdateOperation::default()
            };
            fixture.push_operation_void(Operation::AssetUpdate(op)).unwrap();
        };

        assert!(fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().is_market_issued());
        update_bitasset_options(&mut fixture, &|options| {
            options.maximum_force_settlement_volume = 9000;
        });

        update_feed_producers(&mut fixture, bitusd, &[nathan.id]);
        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(1, core));
        feed.core_exchange_rate = feed.settlement_price;
        publish_feed(&mut fixture, bitusd, nathan.id, &feed, None);

        // First short batch.
        let mut call_ids = Vec::new();
        for (shorter, debt, collateral) in [
            (shorter1.id, 1000, 2000),
            (shorter2.id, 2000, 2 * 1999),
            (shorter3.id, 3000, 2 * 2890),
            (shorter4.id, 4000, 2 * 3950),
            (shorter5.id, 5000, 2 * 4900),
        ] {
            let call = borrow(&mut fixture, shorter, Asset::new(debt, bitusd), Asset::new(collateral, core)).unwrap();
            call_ids.push(CallOrderId::from_object_id(call.base.id).unwrap());
        }
        let (call1, call2, call3, call4, call5) = (call_ids[0], call_ids[1], call_ids[2], call_ids[3], call_ids[4]);

        for (shorter, debt) in [
            (shorter1.id, 1000),
            (shorter2.id, 2000),
            (shorter3.id, 3000),
            (shorter4.id, 4000),
            (shorter5.id, 5000),
        ] {
            fixture.transfer(shorter, nathan.id, Asset::new(debt, bitusd)).unwrap();
        }

        assert_eq!(fixture.get_balance(nathan.id, bitusd), 15_000);
        assert_eq!(fixture.get_balance(nathan.id, core), 0);
        for (who, collateral) in [
            (shorter1.id, 2000),
            (shorter2.id, 3998),
            (shorter3.id, 5780),
            (shorter4.id, 7900),
            (shorter5.id, 9800),
        ] {
            assert_eq!(fixture.get_balance(who, core), initial_balance - collateral);
        }

        update_bitasset_options(&mut fixture, &|options| {
            options.force_settlement_delay_sec = 100;
            options.force_settlement_offset_percent = 100; // GRAPHENE_1_PERCENT
        });

        // Force settlement is disabled.
        assert!(force_settle(&mut fixture, nathan.id, Asset::new(50, bitusd)).is_err());

        update_asset_options(&mut fixture, &|options| {
            options.flags &= !IssuerPermissions::DISABLE_FORCE_SETTLE;
        });

        // Cannot settle more than owned.
        assert!(force_settle(&mut fixture, nathan.id, Asset::new(999_999, bitusd)).is_err());

        // The least collateralized order is call3.
        let first_collateral = |fixture: &DatabaseFixture| {
            let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
            index.indices().by_collateral.keys().next().unwrap().1
        };
        assert_eq!(first_collateral(&fixture), call3.to_object_id());
        let call3_object = |fixture: &DatabaseFixture| {
            fixture.db.get::<chain_core::market::CallOrderObject>(call3.to_object_id()).unwrap().clone()
        };
        assert_eq!(call3_object(&fixture).debt, 3000);

        // Settle 50: the call is not settled immediately.
        let settled_id = |result: OperationResult| -> ForceSettlementId {
            match result {
                OperationResult::Extendable(ext) => {
                    let id = *ext
                        .value
                        .new_objects
                        .as_ref()
                        .expect("the operation created objects")
                        .iter()
                        .next()
                        .expect("one object");
                    ForceSettlementId::from_object_id(id).unwrap()
                }
                other => panic!("expected an extendable result, got {other:?}"),
            }
        };
        let settle = |fixture: &DatabaseFixture, id: ForceSettlementId| {
            fixture
                .db
                .get::<ForceSettlementObject>(id.to_object_id())
                .unwrap()
                .clone()
        };
        let mut settle_id = settled_id(force_settle(&mut fixture, nathan.id, Asset::new(50, bitusd)).unwrap());
        assert_eq!(fixture.get_balance(nathan.id, bitusd), 14_950);
        assert_eq!(settle(&fixture, settle_id).balance.amount.get(), 50);
        assert_eq!(call3_object(&fixture).debt, 3000);
        assert_eq!(call3_object(&fixture).collateral, 5780);
        assert_eq!(settle(&fixture, settle_id).owner, nathan.id);

        // Wait for the settlement to take effect.
        let settlement_date = settle(&fixture, settle_id).settlement_date;
        fixture.generate_blocks_until(settlement_date, true, skip).unwrap();
        blocks += 2;

        assert!(fixture.db.find::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().is_none());
        assert_eq!(
            fixture
                .db
                .get::<AssetBitassetDataObject>(
                    fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap().to_object_id(),
                )
                .unwrap()
                .force_settled_volume,
            50
        );
        assert_eq!(fixture.get_balance(nathan.id, bitusd), 14_950);
        assert_eq!(fixture.get_balance(nathan.id, core), 49);
        assert_eq!(call3_object(&fixture).debt, 2950);
        assert_eq!(call3_object(&fixture).collateral, 5731);
        assert_eq!(first_collateral(&fixture), call3.to_object_id());

        // A pending settlement is cancelled when force settle is disabled.
        settle_id = settled_id(force_settle(&mut fixture, nathan.id, Asset::new(50, bitusd)).unwrap());
        let force_settlements_empty = |fixture: &DatabaseFixture| {
            fixture.db.get_index_type::<ForceSettlementIndex>().unwrap().indices().is_empty()
        };
        assert!(!force_settlements_empty(&fixture));
        update_asset_options(&mut fixture, &|options| {
            options.flags |= IssuerPermissions::DISABLE_FORCE_SETTLE;
        });
        assert!(force_settlements_empty(&fixture));
        update_asset_options(&mut fixture, &|options| {
            options.flags &= !IssuerPermissions::DISABLE_FORCE_SETTLE;
        });

        // Iterative settlement.
        settle_id = settled_id(force_settle(&mut fixture, nathan.id, Asset::new(12_500, bitusd)).unwrap());
        // c3 2950 : 5731 fully settled, c5 5000 : 9800 fully settled,
        // c4 4000 : 7900 fully settled, c2 2000 : 3998 partly (550),
        // c1 1000 : 2000 untouched.
        let settlement_date = settle(&fixture, settle_id).settlement_date;
        fixture.generate_blocks_until(settlement_date, true, skip).unwrap();
        blocks += 2;

        let call1_payout: i64 = 0;
        let call2_payout: i64 = 550 * 99 / 100;
        let mut call3_payout: i64 = 49 + 2950 * 99 / 100;
        let mut call4_payout: i64 = 4000 * 99 / 100;
        let mut call5_payout: i64 = 5000 * 99 / 100;
        if i == 1 {
            // BSIP35: better rounding.
            call3_payout = 49 + (2950 * 99 + 100 - 1) / 100;
            call4_payout = (4000 * 99 + 100 - 1) / 100;
            call5_payout = (5000 * 99 + 100 - 1) / 100;
        }
        assert_eq!(fixture.get_balance(shorter1.id, core), initial_balance - 2 * 1000);
        assert_eq!(fixture.get_balance(shorter2.id, core), initial_balance - 2 * 1999);
        assert_eq!(fixture.get_balance(shorter3.id, core), initial_balance - call3_payout);
        assert_eq!(fixture.get_balance(shorter4.id, core), initial_balance - call4_payout);
        assert_eq!(fixture.get_balance(shorter5.id, core), initial_balance - call5_payout);
        assert_eq!(
            fixture.get_balance(nathan.id, core),
            call1_payout + call2_payout + call3_payout + call4_payout + call5_payout
        );
        for call in [call3, call4, call5] {
            assert!(fixture.db.find::<chain_core::market::CallOrderObject>(call.to_object_id()).unwrap().is_none());
        }
        for call in [call1, call2] {
            assert!(fixture.db.find::<chain_core::market::CallOrderObject>(call.to_object_id()).unwrap().is_some());
        }
        let call_object = |fixture: &DatabaseFixture, id: CallOrderId| {
            fixture.db.get::<chain_core::market::CallOrderObject>(id.to_object_id()).unwrap().clone()
        };
        assert_eq!(call_object(&fixture, call1).debt, 1000);
        assert_eq!(call_object(&fixture, call1).collateral, 2000);
        assert_eq!(call_object(&fixture, call2).debt, 2000 - 550);
        assert_eq!(call_object(&fixture, call2).collateral, 3998 - call2_payout);

        // Undo the transactions and reset.
        fixture.generate_block_with(skip, &key, 0);
        blocks += 1;
        while blocks > 0 {
            fixture.pop_block().unwrap();
            blocks -= 1;
        }
    }
}

/// `operation_tests2/zero_second_vbo`: a CDD vesting balance with zero
/// vesting seconds is withdrawable one block after creation, both directly
/// and through a vesting-balance worker.
#[test]
fn zero_second_vbo() {
    use chain_core::database::Database;
    use chain_core::governance::{WorkerIndex, WorkerObject, WorkerType};
    use chain_core::helpers::TimePointSec;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::SKIP_ALL;
    use protocol::asset::asset::Asset;
    use protocol::asset::asset_ops::AssetReserveOperation;
    use protocol::core::base::OperationResult;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        VestingBalanceWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, VestingBalanceCreateOperation,
        VestingBalanceWithdrawOperation, VestingPolicyInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId, VestingBalanceId, WorkerId};

    use crate::helpers::upgrade_to_lifetime_member;

    let mut fixture = DatabaseFixture::for_test("zero_second_vbo", "operation_tests2");
    actors!(fixture, alice);
    let alice_key = alice.private_key.clone();

    // Don't pay witnesses so that there is some worker budget.
    fixture
        .transfer(
            AccountId::default(),
            alice.id,
            Asset::new(100_000 * 1100 * 1000 * 1000, AssetId::default()),
        )
        .unwrap();
    {
        let op = AssetReserveOperation {
            payer: alice.id,
            amount_to_reserve: Asset::new(100_000 * 1000 * 1000 * 1000, AssetId::default()),
            ..AssetReserveOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetReserve(op)];
        fixture.set_expiration();
        fixture
            .push_transaction_with(Database::SKIP_TAPOS_CHECK | Database::SKIP_TRANSACTION_SIGNATURES)
            .unwrap();
        fixture.trx_clear();
    }
    fixture.enable_fees().unwrap();
    upgrade_to_lifetime_member(&mut fixture, alice.id);
    fixture.generate_block();

    // Wait for a maintenance interval for a full day's budget.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();

    // Alice cannot draw right now, but one block later she can withdraw it
    // all.
    let check_vesting_1b = |fixture: &mut DatabaseFixture, vbid: VestingBalanceId| {
        let mut withdraw = VestingBalanceWithdrawOperation {
            vesting_balance: vbid,
            owner: alice.id,
            amount: Asset::new(1, AssetId::default()),
            ..VestingBalanceWithdrawOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(withdraw.clone())];
        fixture.set_expiration();
        fixture.sign(&alice_key);
        assert!(fixture.push_transaction_with(0).is_err());
        fixture.trx_clear();

        fixture.generate_block();
        withdraw.amount = Asset::new(500, AssetId::default());
        fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(withdraw)];
        fixture.set_expiration();
        fixture.sign(&alice_key);
        fixture.push_transaction_with(0).unwrap();
        fixture.trx_clear();
    };

    // A zero-second VBO through vesting_balance_create.
    {
        let create = VestingBalanceCreateOperation {
            creator: alice.id,
            owner: alice.id,
            amount: Asset::new(500, AssetId::default()),
            policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
                start_claim: TimePointSec::new(0),
                vesting_seconds: 0,
            }),
            ..VestingBalanceCreateOperation::default()
        };
        fixture.trx.operations = vec![Operation::VestingBalanceCreate(create)];
        fixture.set_expiration();
        fixture.sign(&alice_key);
        let processed = fixture.push_transaction_with(0).unwrap();
        fixture.trx_clear();
        let vbid = match processed.operation_results[0] {
            OperationResult::ObjectId(id) => VestingBalanceId::from_object_id(id).unwrap(),
            ref other => panic!("expected an object id, got {other:?}"),
        };
        check_vesting_1b(&mut fixture, vbid);
    }

    // A zero-second VBO through worker_create.
    {
        let create = WorkerCreateOperation {
            owner: alice.id,
            work_begin_date: fixture.db.head_block_time(),
            work_end_date: TimePointSec::new(
                fixture.db.head_block_time().sec_since_epoch() + 1000 * 24 * 3600,
            ),
            daily_pay: fc_base::safe::Safe::new(10_000),
            name: "alice".to_string(),
            url: String::new(),
            initializer: WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
                pay_vesting_period_days: 0,
            }),
            ..WorkerCreateOperation::default()
        };
        fixture.trx.operations = vec![Operation::WorkerCreate(create)];
        fixture.set_expiration();
        fixture.sign(&alice_key);
        let processed = fixture.push_transaction_with(0).unwrap();
        fixture.trx_clear();
        let wid = match processed.operation_results[0] {
            OperationResult::ObjectId(id) => WorkerId::from_object_id(id).unwrap(),
            ref other => panic!("expected an object id, got {other:?}"),
        };

        // Vote it in.
        let worker = fixture.db.get::<WorkerObject>(wid.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<chain_core::account::AccountObject>(alice.id.to_object_id())
            .unwrap()
            .options
            .clone();
        options.votes.insert(worker.vote_for);
        let vote = protocol::auth::account::AccountUpdateOperation {
            account: alice.id,
            new_options: Some(options),
            ..protocol::auth::account::AccountUpdateOperation::default()
        };
        fixture.trx.operations = vec![Operation::AccountUpdate(vote)];
        fixture.set_expiration();
        fixture.sign(&alice_key);
        fixture.push_transaction_with(0).unwrap();
        fixture.trx_clear();

        // One maintenance for the vote, one for the payment.
        let WorkerType::VestingBalance(vesting_worker) = &worker.worker else {
            panic!("expected a vesting balance worker, got {:?}", worker.worker);
        };
        let vbid = vesting_worker.balance;
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        let allowed = fixture
            .db
            .get::<chain_core::vesting::VestingBalanceObject>(vbid.to_object_id())
            .unwrap()
            .get_allowed_withdraw(fixture.db.head_block_time());
        assert_eq!(allowed, Asset::new(0, AssetId::default()));
        fixture.generate_block();
        let allowed = fixture
            .db
            .get::<chain_core::vesting::VestingBalanceObject>(vbid.to_object_id())
            .unwrap()
            .get_allowed_withdraw(fixture.db.head_block_time());
        assert_eq!(allowed, Asset::new(10_000, AssetId::default()));
    }
}

/// `operation_tests2/balance_object_test`: claiming genesis balances, both
/// plain and vesting, on a database opened with a custom genesis.
#[test]
fn balance_object_test() {
    use chain_core::balance::{BalanceIndex, BalanceObject};
    use chain_core::database::Database;
    use chain_core::helpers::TimePointSec;
    use chain_genesis::genesis_state::{InitialBalance, InitialVestingBalance};
    use parity_vectors::database_fixture::set_expiration;
    use protocol::asset::asset::Asset;
    use parity_vectors::{genesis, keys};
    use protocol::core::base::SignatureType;
    use protocol::core::transaction::{
        PrecomputableTransaction, PrivateKey as ProtocolPrivateKey, SignedTransaction,
        Transaction,
    };
    use protocol::ops::misc::BalanceClaimOperation;
    use protocol::types::address::Address;
    use protocol::types::ids::{AssetId, BalanceId};
    use protocol::core::operations::Operation;

    // `address(public_key_type)`: ripemd160(sha512(compressed key)).
    let address_of = |key: &protocol::auth::compat::PublicKey| {
        let sha = platform_crypto::sha512::Sha512::digest(&key.key_data);
        Address::from_hash(platform_crypto::ripemd160::Ripemd160::digest(&sha))
    };
    // `_sign(trx, key)`.
    let sign = |db: &Database,
                trx: &Transaction,
                signatures: &mut Vec<SignatureType>,
                key: &platform_crypto::ecc::PrivateKey| {
        let chain_id = *db.get_chain_id();
        let digest = trx.sig_digest(&chain_id).unwrap();
        let signature = key.sign_compact(digest.as_bytes(), true);
        signatures.push(SignatureType::new(signature.to_bytes()));
    };

    let n_key = keys::generate_private_key("n");
    let x_key = keys::generate_private_key("x");
    let v1_key = keys::generate_private_key("v1");
    let v2_key = keys::generate_private_key("v2");
    let init_key = keys::null_private_key();
    let n_public = keys::public_key_of(&n_key);

    // A genesis with two address balances, two vesting balances and one
    // additional account.
    let mut genesis_state = genesis::default_test_genesis(keys::public_key_of(&init_key));
    let starting_time = TimePointSec::new(genesis_state.initial_timestamp.sec_since_epoch() + 3000);
    for key in [&n_key, &x_key] {
        genesis_state.initial_balances.push(InitialBalance {
            owner: address_of(&keys::public_key_of(key)),
            asset_symbol: "BTS".to_string(),
            amount: fc_base::safe::Safe::new(1),
        });
    }
    let mut vest = InitialVestingBalance {
        owner: address_of(&keys::public_key_of(&v1_key)),
        asset_symbol: "BTS".to_string(),
        amount: fc_base::safe::Safe::new(500),
        begin_timestamp: starting_time,
        vesting_duration_seconds: 60,
        begin_balance: fc_base::safe::Safe::new(500),
    };
    genesis_state.initial_vesting_balances.push(vest.clone());
    vest.owner = address_of(&keys::public_key_of(&v2_key));
    vest.begin_timestamp = TimePointSec::new(starting_time.sec_since_epoch() - 30);
    vest.amount = fc_base::safe::Safe::new(400);
    genesis_state.initial_vesting_balances.push(vest);
    genesis_state.initial_accounts.push(
        chain_genesis::genesis_state::InitialAccount::new(
            "n".to_string(),
            keys::to_genesis_key(n_public),
            protocol::types::public_key::PublicKeyType::default(),
            false,
        ),
    );

    // `database db; db.open(td.path(), ..., "TEST");`
    let data_dir = parity_vectors::util::scratch_dir("balance_object_test");
    let mut db = Database::new();
    let mut applied_state = genesis_state.clone();
    applied_state.initial_chain_id = genesis::genesis_chain_id(&genesis_state);
    db.open(
        &data_dir,
        |db| {
            genesis::apply_genesis(db, &applied_state)?;
            Ok(())
        },
        chain_types::config::CURRENT_DB_VERSION,
    )
    .unwrap();

    let balance = db.get::<BalanceObject>(BalanceId::default().to_object_id()).unwrap();
    assert_eq!(balance.balance.amount.get(), 1);
    let balance1 = db.get::<BalanceObject>(BalanceId::new(1).unwrap().to_object_id()).unwrap();
    assert_eq!(balance1.balance.amount.get(), 1);

    let n_account = genesis::account_by_name(&db, "n").unwrap();
    let mut op = BalanceClaimOperation {
        deposit_to_account: n_account,
        total_claimed: Asset::new(1, AssetId::default()),
        balance_to_claim: BalanceId::new(1).unwrap(),
        balance_owner_key: keys::public_key_of(&x_key),
        ..BalanceClaimOperation::default()
    };
    let mut trx = Transaction::default();
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    set_expiration(&db, &mut trx);
    let push = |db: &mut Database, trx: &Transaction, signatures: &Vec<SignatureType>, skip: u32| {
        let signed = SignedTransaction::new(trx.clone(), signatures.clone());
        db.push_transaction(&PrecomputableTransaction::new(signed), skip)
    };

    // Fails because the claimed address has not signed.
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    let error = push(&mut db, &trx, &signatures, 0).unwrap_err();
    assert_eq!(
        error.code(),
        protocol::ops::exceptions::ProtocolExceptionKind::TxMissingOtherAuth.code()
    );

    // The plain balance is claimed by its owner key.
    op.balance_to_claim = BalanceId::default();
    op.balance_owner_key = n_public;
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    push(&mut db, &trx, &signatures, 0).unwrap();

    assert_eq!(db.get_balance(n_account, AssetId::default()).unwrap().amount.get(), 1);
    assert!(db.find::<BalanceObject>(BalanceId::default().to_object_id()).unwrap().is_none());
    assert!(db.find::<BalanceObject>(BalanceId::new(1).unwrap().to_object_id()).unwrap().is_some());

    // Generate the block at the vesting start time.
    let slot = db.get_slot_at_time(starting_time).unwrap();
    let witness = db.get_scheduled_witness(slot).unwrap();
    let when = db.get_slot_time(slot).unwrap();
    let signing_key = ProtocolPrivateKey(init_key.get_secret());
    db.generate_block(when, witness, &signing_key, Database::SKIP_UNDO_HISTORY_CHECK)
        .unwrap();
    set_expiration(&db, &mut trx);

    let vesting_1 = db.get::<BalanceObject>(BalanceId::new(2).unwrap().to_object_id()).unwrap().clone();
    let vesting_2 = db.get::<BalanceObject>(BalanceId::new(3).unwrap().to_object_id()).unwrap().clone();
    assert!(vesting_1.is_vesting_balance());
    assert_eq!(vesting_1.balance.amount.get(), 500);
    assert_eq!(vesting_1.available(db.head_block_time()).amount.get(), 0);
    assert!(vesting_2.is_vesting_balance());
    assert_eq!(vesting_2.balance.amount.get(), 400);
    assert_eq!(vesting_2.available(db.head_block_time()).amount.get(), 150);

    // Claiming 1 from a balance with 0 available.
    op.balance_to_claim = BalanceId::new(2).unwrap();
    op.total_claimed = Asset::new(1, AssetId::default());
    op.balance_owner_key = keys::public_key_of(&v1_key);
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v1_key);
    let error = push(&mut db, &trx, &signatures, 0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::BALANCE_CLAIM_INVALID_CLAIM_AMOUNT);

    // Claiming 151 from a balance with 150 available.
    op.balance_to_claim = BalanceId::new(3).unwrap();
    op.total_claimed = Asset::new(151, AssetId::default());
    op.balance_owner_key = keys::public_key_of(&v2_key);
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v2_key);
    let error = push(&mut db, &trx, &signatures, 0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::BALANCE_CLAIM_INVALID_CLAIM_AMOUNT);

    // Claiming 100 works.
    op.total_claimed = Asset::new(100, AssetId::default());
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v2_key);
    push(&mut db, &trx, &signatures, 0).unwrap();
    assert_eq!(db.get_balance(n_account, AssetId::default()).unwrap().amount.get(), 101);
    let vesting_2 = db.get::<BalanceObject>(BalanceId::new(3).unwrap().to_object_id()).unwrap().clone();
    assert_eq!(vesting_2.balance.amount.get(), 300);

    // Claiming twice within a day is rejected.
    op.total_claimed = Asset::new(10, AssetId::default());
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v2_key);
    let error = push(&mut db, &trx, &signatures, 0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::BALANCE_CLAIM_CLAIMED_TOO_OFTEN);

    // A block now, and one at the end of the vesting period.
    let witness = db.get_scheduled_witness(1).unwrap();
    let when = db.get_slot_time(1).unwrap();
    let signing_key = ProtocolPrivateKey(init_key.get_secret());
    db.generate_block(when, witness, &signing_key, Database::SKIP_UNDO_HISTORY_CHECK)
        .unwrap();
    let begin_timestamp = match &vesting_1.vesting_policy {
        Some(policy) => policy.begin_timestamp,
        other => panic!("expected a linear policy, got {other:?}"),
    };
    let slot = db
        .get_slot_at_time(TimePointSec::new(begin_timestamp.sec_since_epoch() + 60))
        .unwrap();
    let witness = db.get_scheduled_witness(slot).unwrap();
    let when = db.get_slot_time(slot).unwrap();
    db.generate_block(when, witness, &signing_key, Database::SKIP_UNDO_HISTORY_CHECK)
        .unwrap();
    set_expiration(&db, &mut trx);

    // The whole first vesting balance is claimed.
    op.balance_to_claim = BalanceId::new(2).unwrap();
    op.total_claimed = Asset::new(500, AssetId::default());
    op.balance_owner_key = keys::public_key_of(&v1_key);
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v1_key);
    push(&mut db, &trx, &signatures, 0).unwrap();
    assert!(db.find::<BalanceObject>(op.balance_to_claim.to_object_id()).unwrap().is_none());
    assert_eq!(db.get_balance(n_account, AssetId::default()).unwrap().amount.get(), 601);

    // The second one was claimed less than a day ago.
    op.balance_to_claim = BalanceId::new(3).unwrap();
    op.balance_owner_key = keys::public_key_of(&v2_key);
    op.total_claimed = Asset::new(10, AssetId::default());
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v2_key);
    let error = push(&mut db, &trx, &signatures, 0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::BALANCE_CLAIM_CLAIMED_TOO_OFTEN);

    // A day later the rest is claimed.
    let witness = db.get_scheduled_witness(1).unwrap();
    let when = db.get_slot_time(1).unwrap();
    db.generate_block(when, witness, &signing_key, Database::SKIP_UNDO_HISTORY_CHECK)
        .unwrap();
    let tomorrow = TimePointSec::new(db.head_block_time().sec_since_epoch() + 86_400);
    let slot = db.get_slot_at_time(tomorrow).unwrap();
    let witness = db.get_scheduled_witness(slot).unwrap();
    let when = db.get_slot_time(slot).unwrap();
    db.generate_block(when, witness, &signing_key, Database::SKIP_UNDO_HISTORY_CHECK)
        .unwrap();
    set_expiration(&db, &mut trx);

    let remaining = db.get::<BalanceObject>(BalanceId::new(3).unwrap().to_object_id()).unwrap().balance;
    op.total_claimed = remaining;
    trx.operations = vec![Operation::BalanceClaim(op.clone())];
    let mut signatures = Vec::new();
    sign(&db, &trx, &mut signatures, &n_key);
    sign(&db, &trx, &mut signatures, &v2_key);
    push(&mut db, &trx, &signatures, 0).unwrap();
    assert!(db.find::<BalanceObject>(op.balance_to_claim.to_object_id()).unwrap().is_none());
    assert_eq!(db.get_balance(n_account, AssetId::default()).unwrap().amount.get(), 901);
}

/// `operation_tests2/top_n_special`: a top-holders special authority is
/// recalculated at each maintenance interval from the asset's holder
/// balances, with tiebreaking and clamping.
#[test]
fn top_n_special() {
    use chain_core::account::AccountObject;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::special_authority::{SpecialAuthority, TopHoldersSpecialAuthority};
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("top_n_special", "operation_tests2");
    actors!(fixture, alice, bob, chloe, dan, izzy, stan);
    let stan_key = stan.private_key.clone();

    let topn = fixture
        .create_user_issued_asset_with(
            "TOPN",
            izzy.id,
            0,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, AssetId::default()),
            ),
            2,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    let stan_owner_auth = fixture.db.get::<AccountObject>(stan.id.to_object_id()).unwrap().owner.clone();
    let stan_active_auth = fixture.db.get::<AccountObject>(stan.id.to_object_id()).unwrap().active.clone();

    // Set the special authority and wait for a maintenance interval.
    {
        let update = AccountUpdateOperation {
            account: stan.id,
            extensions: {
                let mut ext = protocol::auth::compat::Extension::<protocol::auth::account::AccountUpdateExt>::default();
                ext.value.owner_special_authority = Some(SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
                    asset: topn,
                    num_top_holders: 2,
                }));
                ext.value.active_special_authority = Some(SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
                    asset: topn,
                    num_top_holders: 3,
                }));
                ext
            },
            ..AccountUpdateOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AccountUpdate(update)];
        fixture.set_expiration();
        fixture.sign(&stan_key);
        fixture.push_transaction_with(0).unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, parity_vectors::database_fixture::SKIP_ALL).unwrap();
    }

    let owner = |fixture: &DatabaseFixture| fixture.db.get::<AccountObject>(stan.id.to_object_id()).unwrap().owner.clone();
    let active = |fixture: &DatabaseFixture| fixture.db.get::<AccountObject>(stan.id.to_object_id()).unwrap().active.clone();
    let authority = |threshold: u32, accounts: &[(AccountId, u16)]| {
        let mut auth = Authority::default();
        auth.weight_threshold = threshold;
        for (account, weight) in accounts {
            auth.account_auths.insert(*account, *weight);
        }
        auth
    };
    let maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, parity_vectors::database_fixture::SKIP_ALL).unwrap();
    };

    // No distribution yet: the authorities are unchanged.
    assert_eq!(owner(&fixture), stan_owner_auth);
    assert_eq!(active(&fixture), stan_active_auth);

    // Issue to Alice; still unchanged until the maintenance interval.
    fixture.set_expiration();
    fixture.issue_uia(alice.id, Asset::new(1000, topn)).unwrap();
    assert_eq!(owner(&fixture), stan_owner_auth);
    assert_eq!(active(&fixture), stan_active_auth);

    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(501, &[(alice.id, 1000)]));
    assert_eq!(active(&fixture), authority(501, &[(alice.id, 1000)]));

    // Giving the asset to Stan does not change the owner at all.
    fixture.set_expiration();
    fixture.transfer(alice.id, stan.id, Asset::new(1000, topn)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(501, &[(alice.id, 1000)]));
    assert_eq!(active(&fixture), authority(501, &[(alice.id, 1000)]));

    // Chloe gets 131,000: the authority changes at the next maintenance.
    fixture.set_expiration();
    fixture.issue_uia(chloe.id, Asset::new(131_000, topn)).unwrap();
    assert_eq!(owner(&fixture), authority(501, &[(alice.id, 1000)]));
    assert_eq!(active(&fixture), authority(501, &[(alice.id, 1000)]));
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(32_751, &[(chloe.id, 65_500)]));
    assert_eq!(active(&fixture), authority(32_751, &[(chloe.id, 65_500)]));

    // Alice's stake is back in play.
    fixture.set_expiration();
    fixture.transfer(stan.id, alice.id, Asset::new(1000, topn)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(33_001, &[(alice.id, 500), (chloe.id, 65_500)]));
    assert_eq!(active(&fixture), authority(33_001, &[(alice.id, 500), (chloe.id, 65_500)]));

    // Another bitshift with Dan's 200,000.
    fixture.set_expiration();
    fixture.issue_uia(dan.id, Asset::new(200_000, topn)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(41_376, &[(chloe.id, 32_750), (dan.id, 50_000)]));
    assert_eq!(active(&fixture), authority(41_501, &[(alice.id, 250), (chloe.id, 32_750), (dan.id, 50_000)]));

    // Alice sends all but 1 back to Stan: she is clamped at one vote.
    fixture.set_expiration();
    fixture.transfer(alice.id, stan.id, Asset::new(999, topn)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(41_376, &[(chloe.id, 32_750), (dan.id, 50_000)]));
    assert_eq!(active(&fixture), authority(41_376, &[(alice.id, 1), (chloe.id, 32_750), (dan.id, 50_000)]));

    // Bob ties Chloe and displaces her in the top two.
    fixture.set_expiration();
    fixture.issue_uia(bob.id, Asset::new(131_000, topn)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(owner(&fixture), authority(41_376, &[(bob.id, 32_750), (dan.id, 50_000)]));
    assert_eq!(active(&fixture), authority(57_751, &[(bob.id, 32_750), (chloe.id, 32_750), (dan.id, 50_000)]));
}

/// `operation_tests2/buyback`: a buyback account buys its asset from the
/// market with the core funded to it, at each maintenance interval.
#[test]
fn buyback() {
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use parity_vectors::database_fixture::SKIP_ALL;
    use protocol::asset::asset::{Asset, Price};
    use protocol::auth::account::BuybackAccountOptions;
    use protocol::auth::authority::Authority;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{create_sell_order, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("buyback", "operation_tests2");
    actors!(fixture, alice, bob, chloe, dan, izzy, philbin);
    let _ = (bob, chloe, dan);
    upgrade_to_lifetime_member(&mut fixture, philbin.id);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_555_time(), true, SKIP_ALL)
        .unwrap();

    let core = AssetId::default();
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, core),
    );
    let mut uia = |fixture: &mut DatabaseFixture, name: &str| {
        fixture
            .create_user_issued_asset_with(
                name,
                izzy.id,
                0,
                cer,
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let nono = uia(&mut fixture, "NONO");
    let buyme = uia(&mut fixture, "BUYME");

    // Create the buyback account `rex`: the asset's issuer must sign.
    let rex_key = keys::generate_private_key("rex");
    let mut create_op = fixture.make_account("rex", keys::public_key_of(&rex_key));
    create_op.registrar = philbin.id;
    create_op.extensions.value.buyback_options = Some(BuybackAccountOptions {
        asset_to_buy: buyme,
        asset_to_buy_issuer: izzy.id,
        markets: [core].into_iter().collect(),
        ..BuybackAccountOptions::default()
    });
    create_op.owner = Authority::null_authority();
    create_op.active = Authority::null_authority();

    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::AccountCreate(create_op)];
    fixture.set_expiration();

    // Break the issuer: the wrong issuer is rejected.
    if let Operation::AccountCreate(op) = &mut fixture.trx.operations[0] {
        op.extensions.value.buyback_options.as_mut().unwrap().asset_to_buy_issuer = alice.id;
    }
    fixture.trx_signatures.clear();
    fixture.sign(&alice.private_key);
    fixture.sign(&philbin.private_key);
    let error = fixture.push_transaction_with(0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::ACCOUNT_CREATE_BUYBACK_INCORRECT_ISSUER);

    // Only Philbin signed: the issuer's active authority is missing.
    if let Operation::AccountCreate(op) = &mut fixture.trx.operations[0] {
        op.extensions.value.buyback_options.as_mut().unwrap().asset_to_buy_issuer = izzy.id;
    }
    fixture.trx_signatures.clear();
    fixture.sign(&philbin.private_key);
    let error = fixture.push_transaction_with(0).unwrap_err();
    assert_eq!(
        error.code(),
        protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
    );

    // With Izzy's signature it works.
    fixture.sign(&izzy.private_key);
    let processed = fixture.push_transaction_with(0).unwrap();
    let rex = match processed.operation_results.last().unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AccountId::from_object_id(*id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };

    // A second buyback account for the same asset is rejected.
    if let Operation::AccountCreate(op) = &mut fixture.trx.operations[0] {
        op.name = "rex2".to_string();
    }
    fixture.trx_signatures.clear();
    fixture.sign(&izzy.private_key);
    fixture.sign(&philbin.private_key);
    let error = fixture.push_transaction_with(0).unwrap_err();
    assert_eq!(error.code(), chain_types::exceptions::ACCOUNT_CREATE_BUYBACK_ALREADY_EXISTS);

    // Issue BUYME and NONO to Alice.
    fixture.set_expiration();
    fixture.issue_uia(alice.id, Asset::new(1000, buyme)).unwrap();
    fixture.issue_uia(alice.id, Asset::new(1000, nono)).unwrap();

    // Alice sells 100 BUYME for 1000 CORE.
    let mid = create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(100, buyme),
        Asset::new(1000, core),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();
    let for_sale = |fixture: &DatabaseFixture, id| {
        fixture.db.get::<LimitOrderObject>(id).unwrap().for_sale
    };
    let maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.generate_block();
    };

    maintenance(&mut fixture);
    // The buyback account has nothing to buy with.
    assert_eq!(for_sale(&fixture, mid), 100);

    // It receives some CORE, but nothing happens until the maintenance.
    fixture.fund(rex, Asset::new(100, core)).unwrap();
    assert_eq!(for_sale(&fixture, mid), 100);
    maintenance(&mut fixture);
    // Partial fill: 10 BUYME bought.
    assert_eq!(for_sale(&fixture, mid), 90);

    fixture.set_expiration();
    // Selling 10 BUYME for 50 CORE, a low price.
    let low = create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(10, buyme),
        Asset::new(50, core),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();
    // Selling 10 BUYME for 150 CORE, a high price.
    let high = create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(10, buyme),
        Asset::new(150, core),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();

    fixture.fund(rex, Asset::new(250, core)).unwrap();
    maintenance(&mut fixture);

    // 50 CORE goes to the low order, 200 CORE to the mid order.
    assert!(fixture.db.find::<LimitOrderObject>(low).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(mid).unwrap().is_some());
    assert!(fixture.db.find::<LimitOrderObject>(high).unwrap().is_some());
    assert_eq!(for_sale(&fixture, mid), 70);
    assert_eq!(for_sale(&fixture, high), 10);
    assert_eq!(fixture.get_balance(rex, core), 0);

    // Clearing the books: 700 left on the mid order and 150 on the high one,
    // so 2000 CORE leaves 1150.
    fixture.fund(rex, Asset::new(2000, core)).unwrap();
    maintenance(&mut fixture);
    assert_eq!(fixture.get_balance(rex, core), 1150);

    // A non-market asset cannot be sent to the buyback account.
    assert!(fixture.transfer(alice.id, rex, Asset::new(1, nono)).is_err());
}

/// `operation_tests2/worker_pay_test` (after the `worker_create_test` setup):
/// a vesting-balance worker is paid its prorated daily pay at each
/// maintenance, and the pay is withdrawn subject to the CDD vesting.
#[test]
fn worker_pay_test() {
    use chain_core::account::AccountObject;
    use chain_core::governance::{WorkerIndex, WorkerObject, WorkerType};
    use chain_core::helpers::TimePointSec;
    use chain_core::vesting::{VestingBalanceObject, VestingPolicy};
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::{actors, require_throw_with_value};
    use protocol::asset::asset::Asset;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::asset::asset_ops::AssetReserveOperation;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        VestingBalanceWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::ops::vesting::VestingBalanceWithdrawOperation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::upgrade_to_lifetime_member;

    let core = AssetId::default();
    let mut fixture = DatabaseFixture::for_test("worker_pay_test", "operation_tests2");
    actors!(fixture, nathan);
    upgrade_to_lifetime_member(&mut fixture, nathan.id);
    fixture.generate_block();
    let nathan_key = nathan.private_key.clone();

    // `worker_create_test`: a vesting-balance worker paying into a one-day CDD
    // balance.
    let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
    let op = WorkerCreateOperation {
        owner: nathan.id,
        daily_pay: fc_base::safe::Safe::new(1000),
        initializer: WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
            pay_vesting_period_days: 1,
        }),
        work_begin_date: begin,
        work_end_date: TimePointSec::new(begin.sec_since_epoch() + 2 * 86_400),
        name: "nathan".to_string(),
        url: String::new(),
        ..WorkerCreateOperation::default()
    };
    fixture.trx.operations = vec![Operation::WorkerCreate(op.clone())];
    require_throw_with_value!(fixture, op, daily_pay, fc_base::safe::Safe::new(-1), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, daily_pay, fc_base::safe::Safe::new(0), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, owner, AccountId::new(1000).unwrap(), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, work_begin_date, TimePointSec::new(begin.sec_since_epoch() - 20), Operation::WorkerCreate);
    require_throw_with_value!(fixture, op, work_end_date, op.work_begin_date, Operation::WorkerCreate);
    *fixture.trx.operations.last_mut().unwrap() = Operation::WorkerCreate(op);
    fixture.sign(&nathan_key);
    fixture.push_transaction_with(0).unwrap();

    let worker = {
        let index = fixture.db.get_index_type::<WorkerIndex>().unwrap();
        let worker_id = *index.indices().by_id.iter().next().map(|(_, id)| id).unwrap();
        fixture.db.get::<WorkerObject>(worker_id).unwrap().clone()
    };
    assert_eq!(worker.worker_account, nathan.id);
    assert_eq!(worker.daily_pay, 1000);
    assert_eq!(worker.work_begin_date, begin);
    assert_eq!(worker.work_end_date, TimePointSec::new(begin.sec_since_epoch() + 2 * 86_400));
    assert_eq!(worker.vote_for.type_(), protocol::auth::vote::VoteType::Worker.value());
    assert_eq!(worker.vote_against.type_(), protocol::auth::vote::VoteType::Worker.value());
    let WorkerType::VestingBalance(vesting_worker) = &worker.worker else {
        panic!("expected a vesting balance worker, got {:?}", worker.worker);
    };
    let worker_balance_id = vesting_worker.balance;
    let vesting = |fixture: &DatabaseFixture| {
        fixture
            .db
            .get::<VestingBalanceObject>(worker_balance_id.to_object_id())
            .unwrap()
            .clone()
    };
    let balance = vesting(&fixture);
    assert_eq!(balance.owner, nathan.id);
    assert_eq!(balance.balance, Asset::new(0, core));
    match &balance.policy {
        VestingPolicy::Cdd(policy) => assert_eq!(policy.vesting_seconds, 86_400),
        other => panic!("expected a CDD policy, got {other:?}"),
    }

    // One maintenance before the worker is voted in.
    let maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    };
    maintenance(&mut fixture);

    fixture.transfer(AccountId::default(), nathan.id, Asset::new(100_000, core)).unwrap();
    // Vote for the worker.
    {
        let mut options = fixture
            .db
            .get::<AccountObject>(nathan.id.to_object_id())
            .unwrap()
            .options
            .clone();
        options.votes.insert(worker.vote_for);
        fixture.trx.operations = vec![Operation::AccountUpdate(AccountUpdateOperation {
            account: nathan.id,
            new_options: Some(options),
            ..AccountUpdateOperation::default()
        })];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    // Give the budget something to pay with.
    {
        let reserve = AssetReserveOperation {
            payer: AccountId::default(),
            amount_to_reserve: Asset::new(MAX_SHARE_SUPPLY / 2, core),
            ..AssetReserveOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetReserve(reserve)];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    assert_eq!(vesting(&fixture).balance.amount.get(), 0);
    maintenance(&mut fixture);
    assert_eq!(vesting(&fixture).balance.amount.get(), 1000);

    // Half a day later, half of the next pay is available.
    let half_day = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 12 * 3600);
    fixture.generate_blocks_until(half_day, true, SKIP_ALL).unwrap();

    let mut withdraw = VestingBalanceWithdrawOperation {
        vesting_balance: worker_balance_id,
        amount: Asset::new(500, core),
        owner: nathan.id,
        ..VestingBalanceWithdrawOperation::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(withdraw.clone())];
    fixture.set_expiration();
    fixture.sign(&nathan_key);
    fixture.push_transaction_with(0).unwrap();
    fixture.trx_signatures.clear();
    // After the withdrawal nothing is available.
    require_throw_with_value!(fixture, withdraw, amount, Asset::new(1, core), Operation::VestingBalanceWithdraw);
    fixture.trx_clear();

    assert_eq!(fixture.get_balance(nathan.id, core), 100_500);
    assert_eq!(vesting(&fixture).balance.amount.get(), 500);

    // Remove the vote: no more pay.
    {
        let mut options = fixture
            .db
            .get::<AccountObject>(nathan.id.to_object_id())
            .unwrap()
            .options
            .clone();
        options.votes.remove(&worker.vote_for);
        fixture.trx.operations = vec![Operation::AccountUpdate(AccountUpdateOperation {
            account: nathan.id,
            new_options: Some(options),
            ..AccountUpdateOperation::default()
        })];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    let half_day = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 12 * 3600);
    fixture.generate_blocks_until(half_day, true, SKIP_ALL).unwrap();
    assert_eq!(vesting(&fixture).balance.amount.get(), 500);

    // Withdrawing the rest: 500 is not available yet, 501 is more than the
    // balance, and after another half day 500 works.
    let mut withdraw = VestingBalanceWithdrawOperation {
        vesting_balance: worker_balance_id,
        amount: Asset::new(500, core),
        owner: nathan.id,
        ..VestingBalanceWithdrawOperation::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(withdraw.clone())];
    require_throw_with_value!(fixture, withdraw, amount, Asset::new(500, core), Operation::VestingBalanceWithdraw);
    let half_day = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 12 * 3600);
    fixture.generate_blocks_until(half_day, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    require_throw_with_value!(fixture, withdraw, amount, Asset::new(501, core), Operation::VestingBalanceWithdraw);
    *fixture.trx.operations.last_mut().unwrap() = Operation::VestingBalanceWithdraw(withdraw);
    fixture.sign(&nathan_key);
    fixture.push_transaction_with(0).unwrap();
    fixture.trx_signatures.clear();
    fixture.trx_clear();

    assert_eq!(fixture.get_balance(nathan.id, core), 101_000);
    assert_eq!(vesting(&fixture).balance.amount.get(), 0);
}

/// `operation_tests2/witness_create`: the witness plugin's signing-key cache
/// is refreshed on applied blocks and follows a popped then re-applied block.
#[test]
fn witness_create() {
    use app_core::application::Application;
    use app_core::config_util::OptionsMap;
    use app_core::plugin::AbstractPlugin;
    use chain_core::database::Database;
    use chain_core::governance::WitnessObject;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::{actors, keys};
    use plugin_witness::witness::WitnessPlugin;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId, WitnessId};
    use util_misc::program_options::{parse_command_line, OptionsDescription};

    use crate::helpers::upgrade_to_lifetime_member;

    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;
    let null_key = keys::null_private_key();

    let mut fixture = DatabaseFixture::for_test("witness_create", "operation_tests2");
    fixture.generate_block_with(skip, &null_key, 0);

    let app = Application::new();
    let mut plugin = WitnessPlugin::new(app_core::plugin::ApplicationHandle::new(&app));

    // Configure every witness id up to and including the first missing one.
    let mut caching_witnesses = Vec::new();
    for instance in 1u64.. {
        let wid = WitnessId::new(instance).unwrap();
        caching_witnesses.push(wid);
        if fixture.db.find::<WitnessObject>(wid.to_object_id()).unwrap().is_none() {
            break;
        }
    }
    let witness_ids = format!(
        "[{}]",
        caching_witnesses.iter().map(|wid| format!("\"{wid}\"")).collect::<Vec<_>>().join(", ")
    );
    let mut cli = OptionsDescription::new("witness plugin");
    let mut cfg = OptionsDescription::default();
    plugin.plugin_set_program_options(&mut cli, &mut cfg);
    let argv = vec!["prog".to_string(), "--witness-id".to_string(), witness_ids];
    let map = parse_command_line(&argv, &cli).unwrap();
    plugin.plugin_initialize(&OptionsMap::with_command_line(map)).unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    plugin.plugin_startup().unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");

    actors!(fixture, nathan);
    let nathan_key = nathan.private_key.clone();
    upgrade_to_lifetime_member(&mut fixture, nathan.id);
    fixture.trx_clear();
    let nathan_witness = fixture.create_witness_with(nathan.id, &nathan_key, skip).unwrap();

    // The new witness is in the configured range, with no key yet.
    assert!(caching_witnesses.contains(&nathan_witness));
    let cached = |plugin: &WitnessPlugin| plugin.get_witness_key_cache().get(&nathan_witness).cloned();
    assert_eq!(cached(&plugin), Some(None));

    // Once its creation block is applied the key is cached.
    fixture
        .transfer(AccountId::default(), nathan.id, Asset::new(10_000_000, AssetId::default()))
        .unwrap();
    fixture.generate_block_with(skip, &null_key, 0);
    plugin.drain_notifications(&mut fixture.db);
    assert!(fixture.db.find::<WitnessObject>(nathan_witness.to_object_id()).unwrap().is_some());
    let nathan_public = keys::to_genesis_key(keys::public_key_of(&nathan_key));
    assert_eq!(cached(&plugin), Some(Some(nathan_public.clone())));

    // Popping the block does not refresh the cache.
    fixture.pop_block().unwrap();
    assert!(fixture.db.find::<WitnessObject>(nathan_witness.to_object_id()).unwrap().is_none());
    assert_eq!(cached(&plugin), Some(Some(nathan_public.clone())));

    // Copy the popped transactions, then generate a block: the restorer
    // drains the queue and the witness is still gone, so the cache goes
    // invalid.
    let popped: Vec<_> = fixture.db.popped_transactions().iter().cloned().collect();
    assert!(!popped.is_empty(), "the popped block had transactions");
    fixture.generate_block_with(skip, &null_key, 0);
    plugin.drain_notifications(&mut fixture.db);
    assert!(fixture.db.find::<WitnessObject>(nathan_witness.to_object_id()).unwrap().is_none());
    assert_eq!(cached(&plugin), Some(None));

    // Re-apply the popped transactions: the witness and its key are back.
    for transaction in &popped {
        fixture.db.push_transaction(transaction, skip).unwrap();
    }
    fixture.generate_block_with(skip, &null_key, 0);
    plugin.drain_notifications(&mut fixture.db);
    fixture.set_expiration();
    assert!(fixture.db.find::<WitnessObject>(nathan_witness.to_object_id()).unwrap().is_some());
    assert_eq!(cached(&plugin), Some(Some(nathan_public.clone())));

    // Vote for the witness and wait for a maintenance interval.
    {
        let witness = fixture.db.get::<WitnessObject>(nathan_witness.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<chain_core::account::AccountObject>(nathan.id.to_object_id())
            .unwrap()
            .options
            .clone();
        options.votes.insert(witness.vote_id);
        options.num_witness = options
            .votes
            .iter()
            .filter(|vote| vote.type_() == protocol::auth::vote::VoteType::Witness.value())
            .count() as u16;
        options.num_committee = options
            .votes
            .iter()
            .filter(|vote| vote.type_() == protocol::auth::vote::VoteType::Committee.value())
            .count() as u16;
        fixture
            .push_operation_void(Operation::AccountUpdate(
                protocol::auth::account::AccountUpdateOperation {
                    account: nathan.id,
                    new_options: Some(options),
                    ..protocol::auth::account::AccountUpdateOperation::default()
                },
            ))
            .unwrap();
    }
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    let witnesses = fixture.db.get_global_properties().active_witnesses.clone();
    assert!(witnesses.iter().any(|witness| *witness == nathan_witness));

    // Align the slot so that the next block is produced by Nathan, then
    // produce two rounds of blocks and count his.
    while (fixture.db.get_dynamic_global_properties().current_aslot + 1) % witnesses.len() as u64 != 0 {
        fixture.generate_block();
    }
    let mut produced = 0;
    for _ in 0..witnesses.len() * 2 {
        let block = fixture.generate_block();
        if block.header.header.witness == nathan_witness {
            produced += 1;
        }
    }
    assert!(produced >= 1);
    plugin.plugin_shutdown();
}
