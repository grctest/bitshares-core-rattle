//! Port of `tests/tests/operation_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( operation_tests, database_fixture )`
//! with 52 cases. They are ported here in file order; the module starts with
//! the cases that need no chain state.

use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::types::ids::AssetId;

/// `operation_tests/feed_limit_logic_test`.
#[test]
fn feed_limit_logic_test() {
    let usd = Asset::new(1000, AssetId::new(1).unwrap());
    let core = Asset::new(1000, AssetId::default());
    let mut feed = PriceFeed::default();
    feed.settlement_price = &usd / &core;

    // Require 3x min collateral.
    let swanp = &usd / &core;
    let callp = Price::call_price(&usd, &core, 1750).invert();
    // 1:1 collateral.
    assert!(callp.to_real() > swanp.to_real());
}

/// `operation_tests/create_committee_member`.
#[test]
fn create_committee_member() {
    use chain_core::governance::{CommitteeMemberIndex, CommitteeMemberObject};
    use chain_core::prelude::Index;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::require_throw_with_value;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::CommitteeMemberCreateOperation;

    let mut fixture =
        DatabaseFixture::for_test("create_committee_member", "operation_tests");

    let mut op = CommitteeMemberCreateOperation::default();
    op.committee_member_account = protocol::types::ids::AccountId::default();
    op.fee = Asset::default();
    fixture
        .trx
        .operations
        .push(Operation::CommitteeMemberCreate(op.clone()));

    require_throw_with_value!(
        fixture,
        op.clone(),
        committee_member_account,
        protocol::types::ids::AccountId::new(99_999_999).unwrap(),
        Operation::CommitteeMemberCreate
    );
    require_throw_with_value!(
        fixture,
        op.clone(),
        fee,
        Asset::new(-600, AssetId::default()),
        Operation::CommitteeMemberCreate
    );
    *fixture.trx.operations.last_mut().unwrap() = Operation::CommitteeMemberCreate(op);

    let committee_member_id = fixture
        .db
        .get_index_type::<CommitteeMemberIndex>()
        .unwrap()
        .get_next_id();
    fixture.push_transaction().unwrap();
    let member = fixture
        .db
        .get::<CommitteeMemberObject>(committee_member_id)
        .unwrap();
    assert_eq!(member.committee_member_account, protocol::types::ids::AccountId::default());
}

/// `operation_tests/limit_order_update_hardfork_time_test`.
#[test]
fn limit_order_update_hardfork_time_test() {
    use chain_core::hardfork::hardfork_core_2362_time;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::actors;
    use protocol::asset::market::LimitOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{create_sell_order, try_propose};

    let mut fixture =
        DatabaseFixture::for_test("limit_order_update_hardfork_time_test", "operation_tests");
    // Proceed to a recent hard fork.
    fixture
        .generate_blocks_until(hardfork_core_2362_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, nathan);
    let munee = fixture.create_user_issued_asset("MUNEE").unwrap();
    fixture
        .transfer(AccountId::default(), nathan.id, Asset::new(1500, AssetId::default()))
        .unwrap();

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let sell_price = Price::new(
        Asset::new(500, AssetId::default()),
        Asset::new(1000, munee),
    );
    let order_id = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(500, AssetId::default()),
        Asset::new(1000, munee),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let order = fixture.db.get::<LimitOrderObject>(order_id).unwrap();
    assert_eq!(order.for_sale, 500);
    assert_eq!(order.sell_price, sell_price);
    assert_eq!(order.expiration.sec_since_epoch(), expiration.sec_since_epoch());

    // Cannot update the order yet.
    let mut bad_price = sell_price;
    bad_price.base = Asset::new(499, AssetId::default());
    let typed_order = LimitOrderId::from_object_id(order_id).unwrap();
    assert!(fixture
        .update_limit_order(typed_order, Some(bad_price), None, None)
        .is_err());

    // Cannot propose it either.
    let update = LimitOrderUpdateOperation {
        seller: nathan.id,
        order: typed_order,
        new_price: Some(bad_price),
        ..LimitOrderUpdateOperation::default()
    };
    assert!(try_propose(&mut fixture, Operation::LimitOrderUpdate(update), nathan.id).is_err());
}

/// `operation_tests/create_mia`.
#[test]
fn create_mia() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;

    let mut fixture = DatabaseFixture::for_test("create_mia", "operation_tests");
    actors!(fixture, nathan);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", nathan.id);
    let bitusd = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap();
    assert!(bitusd.is_market_issued());
    assert_eq!(bitusd.issuer, nathan.id);
}

/// Part of `operation_tests/limit_order_update_test`: the rules the operation
/// itself enforces, before the chain is reached. The C++ exercises them
/// through `GRAPHENE_REQUIRE_THROW(update_limit_order(...))`.
#[test]
fn limit_order_update_operation_validation() {
    use protocol::asset::asset::{Asset, Price};
    use protocol::asset::market::LimitOrderUpdateOperation;
    use protocol::types::ids::AssetId;

    let mut op = LimitOrderUpdateOperation::default();
    // Nothing to update.
    assert!(op.validate().is_err());

    // A zero delta.
    op.delta_amount_to_sell = Some(Asset::new(0, AssetId::default()));
    assert!(op.validate().is_err());
    op.delta_amount_to_sell = Some(Asset::new(10, AssetId::default()));
    assert!(op.validate().is_ok());

    // A negative fee.
    op.fee = Asset::new(-1, AssetId::default());
    assert!(op.validate().is_err());
    op.fee = Asset::default();

    // A negative price. (An inverted price passes the operation's own
    // validation; the evaluator rejects it.)
    let bitusd = AssetId::new(1).unwrap();
    op.new_price = Some(Price::new(Asset::new(-1, AssetId::default()), Asset::new(2, bitusd)));
    assert!(op.validate().is_err());
    op.new_price = Some(Price::new(Asset::new(1, AssetId::default()), Asset::new(2, bitusd)));
    assert!(op.validate().is_ok());
}

/// `operation_tests/limit_order_update_dust_test`.
#[test]
fn limit_order_update_dust_test() {
    use chain_core::hardfork::hardfork_core_1604_time;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::{actors, require_exception_with_text};
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("limit_order_update_dust_test", "operation_tests");
    fixture
        .generate_blocks_until(hardfork_core_1604_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, nathan, dan);

    let munee = fixture.create_user_issued_asset("MUNEE").unwrap();
    fixture
        .transfer(
            AccountId::default(),
            nathan.id,
            Asset::new(10000, AssetId::default()),
        )
        .unwrap();
    fixture
        .issue_uia(dan.id, Asset::new(1000, munee))
        .unwrap();

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let order_id = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(1000, AssetId::default()),
        Asset::new(100, munee),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let typed = LimitOrderId::from_object_id(order_id).unwrap();

    require_exception_with_text!(
        fixture.update_limit_order(typed, None, Some(Asset::new(-995, AssetId::default())), None),
        "order becomes too small"
    );

    // Partially fill the first order so that we can test price changes.
    let order2 = create_sell_order(
        &mut fixture,
        dan.id,
        Asset::new(99, munee),
        Asset::new(990, AssetId::default()),
        expiration,
        Price::unit_price(AssetId::default()),
    );
    assert!(order2.is_none());

    let sell_price = Price::new(Asset::new(1000, AssetId::default()), Asset::new(100, munee));
    let order = fixture.db.get::<LimitOrderObject>(order_id).unwrap();
    assert_eq!(order.sell_price, sell_price);
    assert_eq!(order.for_sale, 10);

    require_exception_with_text!(
        fixture.update_limit_order(
            typed,
            Some(Price::new(Asset::new(1000, AssetId::default()), Asset::new(99, munee))),
            None,
            None
        ),
        "order becomes too small"
    );
    require_exception_with_text!(
        fixture.update_limit_order(
            typed,
            Some(Price::new(Asset::new(990, AssetId::default()), Asset::new(150, munee))),
            Some(Asset::new(-5, AssetId::default())),
            None
        ),
        "order becomes too small"
    );

    fixture.generate_block();
}

/// `operation_tests/limit_order_update_match_test`.
#[test]
fn limit_order_update_match_test() {
    use chain_core::hardfork::hardfork_core_1604_time;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("limit_order_update_match_test", "operation_tests");
    fixture
        .generate_blocks_until(hardfork_core_1604_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, nathan);

    let munee = fixture.create_user_issued_asset("MUNEE").unwrap();
    fixture
        .transfer(
            AccountId::default(),
            nathan.id,
            Asset::new(10000, AssetId::default()),
        )
        .unwrap();
    fixture
        .issue_uia(nathan.id, Asset::new(1000, munee))
        .unwrap();

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let order_id_1 = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(999, AssetId::default()),
        Asset::new(100, munee),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let order_id_2 = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(100, munee),
        Asset::new(1001, AssetId::default()),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();

    let typed = LimitOrderId::from_object_id(order_id_1).unwrap();
    fixture
        .update_limit_order(
            typed,
            Some(Price::new(
                Asset::new(1000, AssetId::default()),
                Asset::new(99, munee),
            )),
            Some(Asset::new(1, AssetId::default())),
            None,
        )
        .unwrap();

    assert!(fixture
        .db
        .find::<LimitOrderObject>(order_id_1)
        .unwrap()
        .is_none());
    assert_eq!(
        fixture
            .db
            .find::<LimitOrderObject>(order_id_2)
            .unwrap()
            .unwrap()
            .amount_for_sale()
            .amount
            .get(),
        1
    );

    fixture.generate_block();
}

/// `operation_tests/create_uia`.
#[test]
fn create_uia() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use fc_base::safe::Safe;
    use chain_core::prelude::Index;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_MARKET_FEE_PERCENT;
    use protocol::types::ids::AccountId;
    use protocol::types::permissions::{
        IssuerPermissions, DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    };

    let mut fixture = DatabaseFixture::for_test("create_uia", "operation_tests");
    let (test_asset_id, creator) = create_uiatest(&mut fixture);

    let test_asset = fixture.db.get::<AssetObject>(test_asset_id).unwrap().clone();
    assert_eq!(test_asset.symbol, "UIATEST");
    assert_eq!(
        &Asset::new(1, AssetId::from_object_id(test_asset_id).unwrap())
            * &test_asset.options.core_exchange_rate,
        Asset::new(2, AssetId::default())
    );
    assert_eq!(test_asset.options.flags & IssuerPermissions::WHITE_LIST, 0);
    assert_eq!(test_asset.options.max_supply.get(), 100_000_000);
    assert!(test_asset.bitasset_data_id.is_none());
    assert_eq!(
        test_asset.options.market_fee_percent,
        (MAX_MARKET_FEE_PERCENT / 100) as u16
    );

    // Pushing the same transaction again is a duplicate.
    assert!(fixture.push_transaction().is_err());

    let dynamic = fixture
        .db
        .get::<AssetDynamicDataObject>(test_asset.dynamic_asset_data_id.to_object_id())
        .unwrap();
    assert_eq!(dynamic.current_supply, 0);
    assert_eq!(dynamic.accumulated_fees, 0);
    assert_eq!(dynamic.fee_pool, 0);

    let mut op = creator;
    op.symbol = "TESTFAIL".to_string();
    require_throw_with_value!(
        fixture,
        op,
        issuer,
        AccountId::new(99_999_999).unwrap(),
        Operation::AssetCreate
    );
    require_throw_with_value!(fixture, op, common_options.max_supply, Safe::new(-1), Operation::AssetCreate);
    require_throw_with_value!(fixture, op, common_options.max_supply, Safe::new(0), Operation::AssetCreate);
    for symbol in ["A", "qqq", "11", ".AAA", "AAA.", "AB CD", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"] {
        require_throw_with_value!(fixture, op, symbol, symbol.to_string(), Operation::AssetCreate);
    }
    require_throw_with_value!(
        fixture,
        op,
        common_options.core_exchange_rate,
        Price::new(Asset::new(-100, AssetId::default()), Asset::new(1, AssetId::default())),
        Operation::AssetCreate
    );
    require_throw_with_value!(
        fixture,
        op,
        common_options.core_exchange_rate,
        Price::new(Asset::new(100, AssetId::default()), Asset::new(-1, AssetId::default())),
        Operation::AssetCreate
    );

    fixture.generate_block();
    let test_asset = fixture.db.get::<AssetObject>(test_asset_id).unwrap();
    assert_eq!(test_asset.creation_block_num, fixture.db.head_block_num());
    assert_eq!(test_asset.creation_time, fixture.db.head_block_time());
}

/// `operation_tests/issue_uia`.
///
/// The C++ `INVOKE(create_uia)` and `INVOKE(create_account_test)` become the
/// same asset creation and an actor here, since each ported case has its own
/// fixture.
#[test]
fn issue_uia() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("issue_uia", "operation_tests");
    actors!(fixture, nathan);

    // The create_uia setup.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture
        .trx
        .operations
        .push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    let test_asset_id = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        protocol::types::ids::AssetId::from_object_id(
            *index
                .indices()
                .by_symbol
                .find(&"UIATEST".to_string())
                .unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture
        .db
        .get::<AssetObject>(test_asset_id.to_object_id())
        .unwrap()
        .issuer;

    let mut op = AssetIssueOperation {
        issuer,
        asset_to_issue: Asset::new(5_000_000, test_asset_id),
        issue_to_account: nathan.id,
        ..AssetIssueOperation::default()
    };
    fixture
        .trx
        .operations
        .push(Operation::AssetIssue(op.clone()));

    require_throw_with_value!(
        fixture,
        op,
        asset_to_issue,
        Asset::new(200, AssetId::default()),
        Operation::AssetIssue
    );
    require_throw_with_value!(
        fixture,
        op,
        fee,
        Asset::new(-1, AssetId::default()),
        Operation::AssetIssue
    );
    require_throw_with_value!(
        fixture,
        op,
        issue_to_account,
        AccountId::new(999_999_999).unwrap(),
        Operation::AssetIssue
    );

    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetIssue(op);
    fixture.push_transaction().unwrap();

    let dynamic_id = fixture
        .db
        .get::<AssetObject>(test_asset_id.to_object_id())
        .unwrap()
        .dynamic_asset_data_id;
    assert_eq!(
        fixture
            .db
            .get_balance(nathan.id, test_asset_id)
            .unwrap()
            .amount
            .get(),
        5_000_000
    );
    {
        let dynamic = fixture
            .db
            .get::<AssetDynamicDataObject>(dynamic_id.to_object_id())
            .unwrap();
        assert_eq!(dynamic.current_supply, 5_000_000);
        assert_eq!(dynamic.accumulated_fees, 0);
        assert_eq!(dynamic.fee_pool, 0);
    }

    // The same transaction again issues another 5,000,000.
    fixture.push_transaction().unwrap();
    assert_eq!(
        fixture
            .db
            .get_balance(nathan.id, test_asset_id)
            .unwrap()
            .amount
            .get(),
        10_000_000
    );
    let dynamic = fixture
        .db
        .get::<AssetDynamicDataObject>(dynamic_id.to_object_id())
        .unwrap();
    assert_eq!(dynamic.current_supply, 10_000_000);
    assert_eq!(dynamic.accumulated_fees, 0);
    assert_eq!(dynamic.fee_pool, 0);
}

/// `operation_tests/limit_order_update_match_test_2`: updating the second
/// order matches both.
#[test]
fn limit_order_update_match_test_2() {
    use chain_core::hardfork::hardfork_core_1604_time;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("limit_order_update_match_test_2", "operation_tests");
    fixture
        .generate_blocks_until(hardfork_core_1604_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, nathan);

    let munee = fixture.create_user_issued_asset("MUNEE").unwrap();
    fixture
        .transfer(
            AccountId::default(),
            nathan.id,
            Asset::new(10000, AssetId::default()),
        )
        .unwrap();
    fixture
        .issue_uia(nathan.id, Asset::new(1000, munee))
        .unwrap();

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let order_id_1 = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(999, AssetId::default()),
        Asset::new(100, munee),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let order_id_2 = create_sell_order(
        &mut fixture,
        nathan.id,
        Asset::new(100, munee),
        Asset::new(1001, AssetId::default()),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();

    let typed = LimitOrderId::from_object_id(order_id_2).unwrap();
    fixture
        .update_limit_order(
            typed,
            Some(Price::new(Asset::new(100, munee), Asset::new(999, AssetId::default()))),
            None,
            None,
        )
        .unwrap();

    assert!(fixture
        .db
        .find::<LimitOrderObject>(order_id_1)
        .unwrap()
        .is_none());
    assert!(fixture
        .db
        .find::<LimitOrderObject>(order_id_2)
        .unwrap()
        .is_none());

    fixture.generate_block();
}

/// `operation_tests/transfer_uia`.
///
/// The C++ `INVOKE(issue_uia)` leaves `nathan` with 10,000,000 UIATEST; the
/// setup is repeated here because each ported case has its own fixture.
#[test]
fn transfer_uia() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("transfer_uia", "operation_tests");
    actors!(fixture, nathan);

    // The create_uia + issue_uia setup: 10,000,000 UIATEST to nathan.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let committee = AccountId::default();
    assert_eq!(
        fixture.db.get_balance(nathan.id, uia).unwrap().amount.get(),
        10_000_000
    );

    let top = TransferOperation {
        from: nathan.id,
        to: committee,
        amount: Asset::new(5000, uia),
        ..TransferOperation::default()
    };
    fixture.trx.operations = vec![Operation::Transfer(top)];
    fixture.push_transaction().unwrap();
    assert_eq!(
        fixture.db.get_balance(nathan.id, uia).unwrap().amount.get(),
        10_000_000 - 5000
    );
    assert_eq!(fixture.db.get_balance(committee, uia).unwrap().amount.get(), 5000);

    fixture.push_transaction().unwrap();
    assert_eq!(
        fixture.db.get_balance(nathan.id, uia).unwrap().amount.get(),
        10_000_000 - 10000
    );
    assert_eq!(fixture.db.get_balance(committee, uia).unwrap().amount.get(), 10000);
}


/// `operation_tests/update_mia`.
///
/// The C++ `INVOKE(create_mia)` is repeated here, and its later
/// `create_account("nathan")` is skipped: `nathan` already exists in this
/// fixture, so the issuer changes use the existing account.
#[test]
fn update_mia() {
    use chain_core::asset::AssetObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::asset::asset_ops::AssetPublishFeedOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("update_mia", "operation_tests");
    actors!(fixture, nathan);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", nathan.id);
    fixture.generate_block();

    let asset = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap()
        .clone();
    let mut op = AssetUpdateOperation {
        issuer: asset.issuer,
        asset_to_update: bitusd,
        new_options: asset.options.clone(),
        ..AssetUpdateOperation::default()
    };
    fixture
        .push_operation_void(Operation::AssetUpdate(op.clone()))
        .unwrap();
    std::mem::swap(
        &mut op.new_options.flags,
        &mut op.new_options.issuer_permissions,
    );
    op.new_issuer = Some(AccountId::default());
    fixture
        .push_operation_void(Operation::AssetUpdate(op.clone()))
        .unwrap();

    // The feed checks: nathan is an allowed feed producer.
    crate::helpers::update_feed_producers(&mut fixture, bitusd, &[nathan.id]);
    let publisher = nathan.id;
    let mut pop = AssetPublishFeedOperation {
        asset_id: bitusd,
        publisher,
        ..AssetPublishFeedOperation::default()
    };
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(asset.amount(5), asset.amount(5));
    feed.core_exchange_rate = feed.settlement_price;

    fixture.trx.operations = vec![Operation::AssetPublishFeed(pop.clone())];
    require_throw_with_value!(fixture, pop, feed, feed.clone(), Operation::AssetPublishFeed);

    feed.settlement_price = Price::new(asset.amount(5), Asset::new(5, AssetId::default())).invert();
    feed.core_exchange_rate = feed.settlement_price;
    fixture.trx.operations = vec![Operation::AssetPublishFeed(pop.clone())];
    require_throw_with_value!(fixture, pop, feed, feed.clone(), Operation::AssetPublishFeed);

    feed.settlement_price = Price::new(asset.amount(5), Asset::new(5, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    pop.feed = feed;
    require_throw_with_value!(
        fixture,
        pop,
        feed.maintenance_collateral_ratio,
        0,
        Operation::AssetPublishFeed
    );
    fixture.trx.operations = vec![Operation::AssetPublishFeed(pop)];
    fixture.push_transaction().unwrap();

    // Issuer changes.
    op.issuer = AccountId::default();
    op.new_issuer = Some(nathan.id);
    fixture
        .push_operation_void(Operation::AssetUpdate(op.clone()))
        .unwrap();
    assert_eq!(
        fixture
            .db
            .get::<AssetObject>(bitusd.to_object_id())
            .unwrap()
            .issuer,
        nathan.id
    );

    op.issuer = nathan.id;
    op.new_issuer = Some(AccountId::default());
    fixture
        .push_operation_void(Operation::AssetUpdate(op))
        .unwrap();
    assert_eq!(
        fixture
            .db
            .get::<AssetObject>(bitusd.to_object_id())
            .unwrap()
            .issuer,
        AccountId::default()
    );
}

/// `operation_tests/create_buy_exact_match_uia`.
#[test]
fn create_buy_exact_match_uia() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("create_buy_exact_match_uia", "operation_tests");
    actors!(fixture, nathan);

    // issue_uia's setup: 10,000,000 UIATEST to nathan.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    // As create_uia: a 1% market fee, charged.
    creator.common_options.market_fee_percent =
        (protocol::types::config::MAX_MARKET_FEE_PERCENT / 100) as u16;
    creator.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let uia_object = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();
    let bts_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let buyer = fixture
        .create_account("buyer", keys::public_key_of(&keys::generate_private_key("buyer")))
        .unwrap();
    let seller = fixture
        .create_account("seller", keys::public_key_of(&keys::generate_private_key("seller")))
        .unwrap();

    fixture
        .transfer(AccountId::default(), seller, Asset::new(10000, AssetId::default()))
        .unwrap();
    fixture
        .transfer(nathan.id, buyer, uia_object.amount(10000))
        .unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 10000);

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let unit = Price::unit_price(AssetId::default());
    let first = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(100), expiration, unit).unwrap();
    let second = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(200), expiration, unit).unwrap();
    let third = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(300), expiration, unit).unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 9700);

    let unmatched = create_sell_order(&mut fixture, seller, bts_object.amount(100), uia_object.amount(100), expiration, unit);
    assert!(fixture.db.find::<LimitOrderObject>(first).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(second).unwrap().is_some());
    assert!(fixture.db.find::<LimitOrderObject>(third).unwrap().is_some());
    assert!(unmatched.is_none());

    let observed = (
        fixture.db.get_balance(seller, uia).unwrap().amount.get(),
        fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(),
        fixture
            .db
            .get::<AssetDynamicDataObject>(uia_object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .accumulated_fees,
    );
    // The C++: seller UIA 99, buyer BTS 100, UIATEST fees 1.
    assert_eq!(observed, (99, 100, 1), "seller UIA, buyer BTS, fees");
}

/// `operation_tests/create_buy_uia_multiple_match_new`.
#[test]
fn create_buy_uia_multiple_match_new() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("create_buy_uia_multiple_match_new", "operation_tests");
    actors!(fixture, nathan);

    // issue_uia's setup, with a 1% market fee on UIATEST.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.market_fee_percent =
        (protocol::types::config::MAX_MARKET_FEE_PERCENT / 100) as u16;
    creator.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let uia_object = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();
    let bts_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let buyer = fixture
        .create_account("buyer", keys::public_key_of(&keys::generate_private_key("buyer")))
        .unwrap();
    let seller = fixture
        .create_account("seller", keys::public_key_of(&keys::generate_private_key("seller")))
        .unwrap();

    fixture
        .transfer(AccountId::default(), buyer, bts_object.amount(10000))
        .unwrap();
    fixture
        .transfer(nathan.id, seller, uia_object.amount(10000))
        .unwrap();
    assert_eq!(fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(), 10000);

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let unit = Price::unit_price(AssetId::default());
    let first = create_sell_order(&mut fixture, buyer, bts_object.amount(100), uia_object.amount(100), expiration, unit).unwrap();
    let second = create_sell_order(&mut fixture, buyer, bts_object.amount(100), uia_object.amount(200), expiration, unit).unwrap();
    let third = create_sell_order(&mut fixture, buyer, bts_object.amount(100), uia_object.amount(300), expiration, unit).unwrap();
    assert_eq!(fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(), 9700);

    let unmatched = create_sell_order(&mut fixture, seller, uia_object.amount(300), bts_object.amount(150), expiration, unit);
    assert!(fixture.db.find::<LimitOrderObject>(first).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(second).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(third).unwrap().is_some());
    assert!(unmatched.is_none());

    assert_eq!(fixture.db.get_balance(seller, AssetId::default()).unwrap().amount.get(), 200);
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 297);
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(uia_object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .accumulated_fees,
        3
    );
}

/// `operation_tests/create_buy_uia_multiple_match_new_reverse`.
#[test]
fn create_buy_uia_multiple_match_new_reverse() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("create_buy_uia_multiple_match_new_reverse", "operation_tests");
    actors!(fixture, nathan);

    // issue_uia's setup, with a 1% market fee on UIATEST.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.market_fee_percent =
        (protocol::types::config::MAX_MARKET_FEE_PERCENT / 100) as u16;
    creator.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let uia_object = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();
    let bts_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let buyer = fixture
        .create_account("buyer", keys::public_key_of(&keys::generate_private_key("buyer")))
        .unwrap();
    let seller = fixture
        .create_account("seller", keys::public_key_of(&keys::generate_private_key("seller")))
        .unwrap();

    fixture
        .transfer(AccountId::default(), seller, bts_object.amount(10000))
        .unwrap();
    fixture
        .transfer(nathan.id, buyer, uia_object.amount(10000))
        .unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 10000);

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let unit = Price::unit_price(AssetId::default());
    let first = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(100), expiration, unit).unwrap();
    let second = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(200), expiration, unit).unwrap();
    let third = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(300), expiration, unit).unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 9700);

    let unmatched = create_sell_order(&mut fixture, seller, bts_object.amount(300), uia_object.amount(150), expiration, unit);
    assert!(fixture.db.find::<LimitOrderObject>(first).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(second).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(third).unwrap().is_some());
    assert!(unmatched.is_none());

    assert_eq!(fixture.db.get_balance(seller, uia).unwrap().amount.get(), 198);
    assert_eq!(fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(), 300);
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(uia_object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .accumulated_fees,
        2
    );
}

/// `operation_tests/create_buy_uia_multiple_match_new_reverse_fract`.
#[test]
fn create_buy_uia_multiple_match_new_reverse_fract() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("create_buy_uia_multiple_match_new_reverse_fract", "operation_tests");
    actors!(fixture, nathan);

    // issue_uia's setup, with a 1% market fee on UIATEST.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.market_fee_percent =
        (protocol::types::config::MAX_MARKET_FEE_PERCENT / 100) as u16;
    creator.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let uia_object = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();
    let bts_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let buyer = fixture
        .create_account("buyer", keys::public_key_of(&keys::generate_private_key("buyer")))
        .unwrap();
    let seller = fixture
        .create_account("seller", keys::public_key_of(&keys::generate_private_key("seller")))
        .unwrap();

    fixture
        .transfer(AccountId::default(), seller, bts_object.amount(30))
        .unwrap();
    fixture
        .transfer(nathan.id, buyer, uia_object.amount(10000))
        .unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 10000);

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let unit = Price::unit_price(AssetId::default());
    let first = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(10), expiration, unit).unwrap();
    let second = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(20), expiration, unit).unwrap();
    let third = create_sell_order(&mut fixture, buyer, uia_object.amount(100), bts_object.amount(30), expiration, unit).unwrap();
    assert_eq!(fixture.db.get_balance(buyer, uia).unwrap().amount.get(), 9700);

    let unmatched = create_sell_order(&mut fixture, seller, bts_object.amount(30), uia_object.amount(150), expiration, unit);
    assert!(fixture.db.find::<LimitOrderObject>(first).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(second).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(third).unwrap().is_some());
    assert!(unmatched.is_none());

    assert_eq!(fixture.db.get_balance(seller, uia).unwrap().amount.get(), 198);
    assert_eq!(fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(), 30);
    assert_eq!(fixture.db.get_balance(seller, AssetId::default()).unwrap().amount.get(), 0);
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(uia_object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .accumulated_fees,
        2
    );
}

/// `operation_tests/cancel_limit_order_test`.
#[test]
fn cancel_limit_order_test() {
    use chain_core::asset::{AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::create_sell_order;

    let mut fixture = DatabaseFixture::for_test("cancel_limit_order_test", "operation_tests");
    actors!(fixture, nathan);

    // A UIATEST asset to trade against.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let uia_object = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();

    let buyer = fixture
        .create_account("buyer", keys::public_key_of(&keys::generate_private_key("buyer")))
        .unwrap();
    fixture
        .transfer(AccountId::default(), buyer, Asset::new(10000, AssetId::default()))
        .unwrap();
    assert_eq!(
        fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(),
        10000
    );

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let order_id = create_sell_order(
        &mut fixture,
        buyer,
        Asset::new(1000, AssetId::default()),
        uia_object.amount(550),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let order = fixture.db.get::<LimitOrderObject>(order_id).unwrap().clone();
    let refunded = fixture.cancel_limit_order(&order).unwrap();
    assert_eq!(refunded, Asset::new(1000, AssetId::default()));
    assert_eq!(
        fixture.db.get_balance(buyer, AssetId::default()).unwrap().amount.get(),
        10000
    );
}

/// `operation_tests/uia_fees`: the fee pool and accumulated fees of a UIA.
#[test]
fn uia_fees() {
    use chain_core::asset::{AssetDynamicDataObject, AssetIndex, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::fund_fee_pool;

    let mut fixture = DatabaseFixture::for_test("uia_fees", "operation_tests");
    actors!(fixture, nathan);

    // issue_uia's setup: 10,000,000 UIATEST to nathan.
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }
    fixture.trx_clear();

    fixture.enable_fees().unwrap();
    let test_asset = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().clone();
    let committee = AccountId::default();
    let nathan_account = nathan.id;
    let prec = Asset::scaled_precision(
        fixture
            .db
            .get::<AssetObject>(AssetId::default().to_object_id())
            .unwrap()
            .precision,
    )
    .unwrap()
    .get();

    fund_fee_pool(&mut fixture, committee, uia, 1000 * prec);
    let dynamic_id = test_asset.dynamic_asset_data_id.to_object_id();
    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id).unwrap().fee_pool,
        1000 * prec
    );

    let mut op = TransferOperation {
        from: nathan_account,
        to: committee,
        amount: test_asset.amount(100),
        ..TransferOperation::default()
    };
    op.fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_with_core_exchange_rate(&Operation::Transfer(op.clone()), &test_asset.options.core_exchange_rate)
        .unwrap();
    assert_eq!(op.fee.asset_id, uia);
    let old_balance = fixture.db.get_balance(nathan_account, uia).unwrap();
    let fee = op.fee;
    assert!(fee.amount.get() > 0);
    let core_fee = &fee * &test_asset.options.core_exchange_rate;
    fixture.trx.operations.push(Operation::Transfer(op));
    fixture.push_transaction().unwrap();

    assert_eq!(
        fixture.db.get_balance(nathan_account, uia).unwrap().amount.get(),
        (old_balance.amount - fee.amount - test_asset.amount(100).amount).get()
    );
    assert_eq!(fixture.db.get_balance(committee, uia).unwrap().amount.get(), 100);
    let dynamic = fixture.db.get::<AssetDynamicDataObject>(dynamic_id).unwrap().clone();
    assert_eq!(dynamic.accumulated_fees, fee.amount.get());
    assert_eq!(dynamic.fee_pool, 1000 * prec - core_fee.amount.get());

    // Do it again, for good measure.
    fixture.push_transaction().unwrap();
    assert_eq!(
        fixture.db.get_balance(nathan_account, uia).unwrap().amount.get(),
        (old_balance.amount - fee.amount - fee.amount - test_asset.amount(200).amount).get()
    );
    assert_eq!(fixture.db.get_balance(committee, uia).unwrap().amount.get(), 200);
    let dynamic = fixture.db.get::<AssetDynamicDataObject>(dynamic_id).unwrap().clone();
    assert_eq!(dynamic.accumulated_fees, fee.amount.get() * 2);
    assert_eq!(dynamic.fee_pool, 1000 * prec - core_fee.amount.get() * 2);

    // The same transfer, paid in the core asset.
    let mut op = match fixture.trx.operations.pop().unwrap() {
        Operation::Transfer(op) => op,
        other => panic!("expected a transfer, got {other:?}"),
    };
    fixture.trx_clear();
    op.amount = Asset::new(20, AssetId::default());

    assert_eq!(
        fixture.db.get_balance(nathan_account, AssetId::default()).unwrap().amount.get(),
        0
    );
    fixture
        .transfer(committee, nathan_account, Asset::new(20, AssetId::default()))
        .unwrap();
    assert_eq!(
        fixture.db.get_balance(nathan_account, AssetId::default()).unwrap().amount.get(),
        20
    );

    fixture.trx.operations.push(Operation::Transfer(op));
    fixture.push_transaction().unwrap();

    assert_eq!(
        fixture.db.get_balance(nathan_account, AssetId::default()).unwrap().amount.get(),
        0
    );
    assert_eq!(
        fixture.db.get_balance(nathan_account, uia).unwrap().amount.get(),
        (old_balance.amount - fee.amount - fee.amount - fee.amount - test_asset.amount(200).amount).get()
    );
    assert_eq!(fixture.db.get_balance(committee, uia).unwrap().amount.get(), 200);
    let dynamic = fixture.db.get::<AssetDynamicDataObject>(dynamic_id).unwrap().clone();
    assert_eq!(dynamic.accumulated_fees, fee.amount.get() * 3);
    assert_eq!(dynamic.fee_pool, 1000 * prec - core_fee.amount.get() * 3);
}

/// `operation_tests/witness_feeds`: the median of the witnesses' feeds.
#[test]
fn witness_feeds() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::governance::WitnessObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::{
        BLOCKCHAIN_PRECISION, DEFAULT_MAINTENANCE_COLLATERAL_RATIO,
    };
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::publish_feed;

    let mut fixture = DatabaseFixture::for_test("witness_feeds", "operation_tests");
    actors!(fixture, nathan);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", nathan.id);
    fixture.generate_block();

    // Move the asset to the committee account, as the C++ does.
    let asset = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let op = AssetUpdateOperation {
        issuer: asset.issuer,
        asset_to_update: bitusd,
        new_options: asset.options.clone(),
        new_issuer: Some(AccountId::default()),
        ..AssetUpdateOperation::default()
    };
    fixture.push_operation_void(Operation::AssetUpdate(op)).unwrap();
    fixture.generate_block();

    let active_witnesses: Vec<AccountId> = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .map(|id| {
            fixture
                .db
                .get::<WitnessObject>(id.to_object_id())
                .unwrap()
                .witness_account
        })
        .collect();
    // The fixture genesis has ten witnesses; the set is enough for the median.
    assert!(active_witnesses.len() >= 3, "{}", active_witnesses.len());

    // The three witnesses are the asset's feed producers.
    crate::helpers::update_feed_producers(
        &mut fixture,
        bitusd,
        &[active_witnesses[0], active_witnesses[1], active_witnesses[2]],
    );

    let usd = |amount: i64| Asset::new(amount, bitusd);
    let core = |amount: i64| Asset::new(amount, AssetId::default());
    let mut feed = PriceFeed::default();
    feed.settlement_price =
        Price::new(core(BLOCKCHAIN_PRECISION as i64), usd(30)).invert();

    publish_feed(&mut fixture, bitusd, active_witnesses[0], &feed, None);
    let bitasset_id = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap()
        .bitasset_data_id
        .unwrap();
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert!(
        (bitasset.current_feed.settlement_price.to_real()
            - 30.0 / BLOCKCHAIN_PRECISION as f64)
            .abs()
            < f64::EPSILON
    );
    assert_eq!(
        bitasset.current_feed.maintenance_collateral_ratio,
        DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
    );

    // A second, lower feed keeps the upper median.
    feed.settlement_price = Price::new(core(BLOCKCHAIN_PRECISION as i64), usd(25)).invert();
    publish_feed(&mut fixture, bitusd, active_witnesses[1], &feed, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(
        bitasset.current_feed.settlement_price.to_real(),
        30.0 / BLOCKCHAIN_PRECISION as f64
    );
    assert_eq!(
        bitasset.current_feed.maintenance_collateral_ratio,
        DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
    );

    // A third feed with an invalid collateral ratio is ignored.
    feed.settlement_price = Price::new(core(BLOCKCHAIN_PRECISION as i64), usd(40)).invert();
    feed.maintenance_collateral_ratio = 1001;
    publish_feed(&mut fixture, bitusd, active_witnesses[2], &feed, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(
        bitasset.current_feed.settlement_price.to_real(),
        30.0 / BLOCKCHAIN_PRECISION as f64
    );
    assert_eq!(
        bitasset.current_feed.maintenance_collateral_ratio,
        DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
    );
}

/// `operation_tests/limit_order_fill_or_kill`: an unfillable fill-or-kill
/// order throws; the same order without the flag rests.
#[test]
fn limit_order_fill_or_kill() {
    use chain_core::asset::{AssetIndex, AssetObject};
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::asset::market::LimitOrderCreateOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation};
    use protocol::types::ids::AssetId;

    let mut fixture =
        DatabaseFixture::for_test("limit_order_fill_or_kill", "operation_tests");
    actors!(fixture, nathan);
    let mut creator = AssetCreateOperation::default();
    creator.symbol = "UIATEST".to_string();
    creator.precision = 2;
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    let uia = {
        let index = fixture.db.get_index_type::<AssetIndex>().unwrap();
        AssetId::from_object_id(
            *index.indices().by_symbol.find(&"UIATEST".to_string()).unwrap(),
        )
        .unwrap()
    };
    let issuer = fixture.db.get::<AssetObject>(uia.to_object_id()).unwrap().issuer;
    for _ in 0..2 {
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: Asset::new(5_000_000, uia),
            issue_to_account: nathan.id,
            ..AssetIssueOperation::default()
        };
        fixture.trx.operations = vec![Operation::AssetIssue(op)];
        fixture.push_transaction().unwrap();
    }

    let mut op = LimitOrderCreateOperation {
        seller: nathan.id,
        amount_to_sell: Asset::new(500, uia),
        min_to_receive: Asset::new(500, AssetId::default()),
        expiration: TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000).0,
        fill_or_kill: true,
        ..LimitOrderCreateOperation::default()
    };
    fixture.trx.operations = vec![Operation::LimitOrderCreate(op.clone())];
    assert!(fixture.push_transaction().is_err());

    op.fill_or_kill = false;
    fixture.trx.operations = vec![Operation::LimitOrderCreate(op)];
    fixture.push_transaction().unwrap();
}

/// `operation_tests/fill_order`: the default virtual operation is invalid.
#[test]
fn fill_order() {
    use protocol::asset::market::FillOrderOperation;

    assert!(FillOrderOperation::default().validate().is_err());
}

/// `operation_tests/call_order_update_validation_test`.
#[test]
fn call_order_update_validation_test() {
    use protocol::asset::asset::Asset;
    use protocol::asset::market::CallOrderUpdateOperation;
    use protocol::types::ids::AssetId;

    let mut op = CallOrderUpdateOperation::default();

    // Throws on the default values.
    assert!(op.validate().is_err());

    // The minimum change that makes it valid: non-zero debt with another
    // asset than the collateral.
    op.delta_debt = Asset::new(1, AssetId::new(1).unwrap());
    op.validate().unwrap();

    // A negative fee.
    op.fee = Asset::new(-1, AssetId::default());
    assert!(op.validate().is_err());
    op.fee = Asset::default();

    // Identical debt and collateral asset ids.
    op.delta_collateral = Asset::new(0, AssetId::new(1).unwrap());
    assert!(op.validate().is_err());

    // Zero debt and collateral amount.
    op.delta_debt = Asset::new(0, AssetId::default());
    assert!(op.validate().is_err());
    op.delta_debt = Asset::new(-1, AssetId::default());
    op.validate().unwrap();

    // The target collateral ratio is valid at both ends of u16.
    op.extensions.value.target_collateral_ratio = Some(0);
    op.validate().unwrap();
    op.extensions.value.target_collateral_ratio = Some(65535);
    op.validate().unwrap();
}


/// `operation_tests/prediction_market_resolves_to_0`: a prediction market is
/// globally settled at the 0 outcome and the debt is force settled.
///
/// The C++ `globally_settle_asset` of an explicit settlement defaults to
/// `check_margin_calls = false`; the port passed `true`, which scaled the
/// price by the MSSR ratio and rejected the zero quote.
#[test]
fn prediction_market_resolves_to_0() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::ids::{AccountId, AssetId};

    use parity_vectors::database_fixture::SKIP_ALL;

    use crate::helpers::{
        borrow, force_global_settle, force_settle, publish_feed, update_feed_producers,
    };

    let mut fixture =
        DatabaseFixture::for_test("prediction_market_resolves_to_0", "operation_tests");
    actors!(fixture, judge, dan, nathan);

    let pmark = fixture
        .create_prediction_market("PMARK", judge.id, 0, 0, 5, AssetId::default())
        .unwrap();
    let pmark_dd_id = fixture
        .db
        .get::<AssetObject>(pmark.to_object_id())
        .unwrap()
        .dynamic_asset_data_id;

    let init_balance = 1_000_000;
    for account in [judge.id, dan.id, nathan.id] {
        fixture
            .transfer(
                AccountId::default(),
                account,
                Asset::new(init_balance, AssetId::default()),
            )
            .unwrap();
    }

    update_feed_producers(&mut fixture, pmark, &[judge.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, pmark), Asset::new(1, AssetId::default()));
    publish_feed(&mut fixture, pmark, judge.id, &feed, None);

    borrow(
        &mut fixture,
        dan.id,
        Asset::new(1000, pmark),
        Asset::new(1000, AssetId::default()),
    );

    // The 0 outcome.
    force_global_settle(
        &mut fixture,
        pmark,
        Price::new(Asset::new(100, pmark), Asset::new(0, AssetId::default())),
    );

    // Forced settlement succeeds after global settlement.
    force_settle(&mut fixture, dan.id, Asset::new(100, pmark)).unwrap();
    // Force settle the rest.
    force_settle(&mut fixture, dan.id, Asset::new(900, pmark)).unwrap();
    assert_eq!(
        fixture
            .db
            .get::<chain_core::asset::AssetDynamicDataObject>(pmark_dd_id.to_object_id())
            .unwrap()
            .current_supply,
        0
    );

    fixture.generate_block();
    let next_maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
}

/// `operation_tests/prediction_market_black_swan`: a prediction market no
/// longer black-swan-settles after hardfork 460.
#[test]
fn prediction_market_black_swan() {
    use chain_core::hardfork::{hardfork_core_1270_time, hardfork_core_460_time};
    use chain_core::helpers::TimePointSec;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::asset::market::CallOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{publish_feed, update_feed_producers};

    let mut fixture =
        DatabaseFixture::for_test("prediction_market_black_swan", "operation_tests");
    actors!(fixture, judge, dan, nathan);

    fixture
        .generate_blocks_until(hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let pmark = fixture
        .create_prediction_market("PMARK", judge.id, 0, 0, 5, AssetId::default())
        .unwrap();

    let init_balance = 1_000_000;
    for account in [judge.id, dan.id] {
        fixture
            .transfer(
                AccountId::default(),
                account,
                Asset::new(init_balance, AssetId::default()),
            )
            .unwrap();
    }

    update_feed_producers(&mut fixture, pmark, &[judge.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, pmark), Asset::new(1, AssetId::default()));
    publish_feed(&mut fixture, pmark, judge.id, &feed, None);

    let borrow_op = |asset: AssetId, debt: i64, collateral: i64| CallOrderUpdateOperation {
        funding_account: dan.id,
        delta_debt: Asset::new(debt, asset),
        delta_collateral: Asset::new(collateral, AssetId::default()),
        ..CallOrderUpdateOperation::default()
    };
    fixture.trx.operations = vec![Operation::CallOrderUpdate(borrow_op(pmark, 1000, 1000))];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    // A price that causes a black swan.
    feed.settlement_price = Price::new(Asset::new(1, pmark), Asset::new(1000, AssetId::default()));
    publish_feed(&mut fixture, pmark, judge.id, &feed, None);

    // The borrow now fails.
    fixture.trx.operations = vec![Operation::CallOrderUpdate(borrow_op(pmark, 1000, 1000))];
    fixture.set_expiration();
    fixture.set_fees();
    assert!(fixture.push_transaction().is_err());
    fixture.trx_clear();

    // Progress past the hardfork.
    let interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork_core_460_time().sec_since_epoch() + interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    // Another prediction market, after the hardfork.
    let pmark2 = fixture
        .create_prediction_market("PMARKII", judge.id, 0, 0, 5, AssetId::default())
        .unwrap();
    update_feed_producers(&mut fixture, pmark2, &[judge.id]);
    let mut feed2 = PriceFeed::default();
    feed2.settlement_price = Price::new(Asset::new(1, pmark2), Asset::new(1, AssetId::default()));
    publish_feed(&mut fixture, pmark2, judge.id, &feed2, None);

    fixture.trx.operations = vec![Operation::CallOrderUpdate(borrow_op(pmark2, 1000, 1000))];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    // A price that would have caused a black swan.
    feed2.settlement_price = Price::new(Asset::new(1, pmark2), Asset::new(1000, AssetId::default()));
    publish_feed(&mut fixture, pmark2, judge.id, &feed2, None);

    // The borrow succeeds.
    fixture.trx.operations = vec![Operation::CallOrderUpdate(borrow_op(pmark2, 1000, 1000))];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    fixture.generate_block();
    let next_maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
}

/// `operation_tests/create_account_test`.
#[test]
fn create_account_test() {
    use chain_core::account::{AccountIndex, AccountObject, AccountStatisticsObject};
    use chain_core::hardfork::hardfork_core_143_time;
    use chain_core::prelude::Index;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::require_throw_with_value;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::auth::vote::VoteIdType;
    use protocol::core::operations::Operation;
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("create_account_test", "operation_tests");
    fixture
        .generate_blocks_until(hardfork_core_143_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let key = fixture.committee_key.clone();
    let op = fixture.make_account("nathan", key.clone());
    fixture.trx.operations.push(Operation::AccountCreate(op.clone()));

    require_throw_with_value!(
        fixture, op, registrar, AccountId::new(9_999_999).unwrap(), Operation::AccountCreate
    );
    require_throw_with_value!(
        fixture, op, fee, protocol::auth::compat::Asset::new(-1, AssetId::default()), Operation::AccountCreate
    );
    for name in [
        "!", "Sam", "saM", "sAm", "6j", "j-", "-j",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "aaaa.", ".aaaa",
    ] {
        require_throw_with_value!(
            fixture, op, name, name.to_string(), Operation::AccountCreate
        );
    }
    require_throw_with_value!(
        fixture,
        op,
        options.voting_account,
        AccountId::new(999_999_999).unwrap(),
        Operation::AccountCreate
    );

    // Votes for non-existent entities are rejected.
    let save_num_committee = op.options.num_committee;
    let save_num_witness = op.options.num_witness;
    let mut votes = FlatSet::new();
    votes.insert(VoteIdType::parse("0:1").unwrap());
    require_throw_with_value!(fixture, op, options.votes, votes.clone(), Operation::AccountCreate);
    assert!(VoteIdType::parse("2:a").is_err());
    assert!(VoteIdType::parse("").is_err());

    let mut op = op;
    op.options.num_committee = save_num_committee;
    op.options.num_witness = save_num_witness;

    // An owner authority for a non-existent account.
    let auth_bak = op.owner.clone();
    op.owner.add_account_authority(AccountId::new(9_999_999_999).unwrap(), 10);
    fixture.trx.operations.last_mut().unwrap().clone_from(&Operation::AccountCreate(op.clone()));
    assert!(fixture.push_transaction().is_err());
    op.owner = auth_bak;

    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountCreate(op);
    let init_key = fixture.init_account_priv_key.clone();
    fixture.sign(&init_key);
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();

    let nathan_id = *fixture
        .db
        .get_index_type::<AccountIndex>()
        .unwrap()
        .indices()
        .by_name
        .find(&"nathan".to_string())
        .unwrap();
    let nathan = fixture.db.get::<AccountObject>(nathan_id).unwrap().clone();
    assert_eq!(nathan.base.id.space(), 1);
    assert_eq!(nathan.base.id.type_(), 2);
    assert_eq!(nathan.name, "nathan");
    assert_eq!(nathan.owner.num_auths(), 1);
    assert_eq!(nathan.owner.key_auths.get(&key), Some(&123));
    assert_eq!(nathan.active.num_auths(), 1);
    assert_eq!(nathan.active.key_auths.get(&key), Some(&321));
    assert_eq!(nathan.options.voting_account, protocol::types::config::PROXY_TO_SELF_ACCOUNT);
    assert_eq!(nathan.options.memo_key, key);

    let statistics = fixture
        .db
        .get::<AccountStatisticsObject>(nathan.statistics.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(statistics.base.id.space(), 2);

    fixture.generate_block();
    let nathan = fixture.db.get::<AccountObject>(nathan_id).unwrap();
    assert_eq!(nathan.creation_block_num, fixture.db.head_block_num());
    assert_eq!(nathan.creation_time, fixture.db.head_block_time());
}

/// `operation_tests/update_account`.
#[test]
fn update_account() {
    use chain_core::account::AccountObject;
    use chain_core::governance::CommitteeMemberObject;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::auth::account::{AccountUpdateOperation, AccountUpgradeOperation};
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;
    use protocol::types::ids::AccountId;

    let mut fixture = DatabaseFixture::for_test("update_account", "operation_tests");
    let init_key = fixture.init_account_pub_key.clone();
    let nathan = fixture.create_account("nathan", init_key.clone()).unwrap();
    let new_key = keys::public_key_of(&keys::generate_private_key("nathan_new"));
    let committee: Vec<_> = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();

    fixture
        .transfer(
            AccountId::default(),
            nathan,
            Asset::new(1_000_000_000, AssetId::default()),
        )
        .unwrap();

    let nathan_object = fixture.db.get::<AccountObject>(nathan.to_object_id()).unwrap().clone();
    let mut options = nathan_object.options.clone();
    let mut votes = FlatSet::new();
    for index in [0usize, 5] {
        let member = fixture
            .db
            .get::<CommitteeMemberObject>(committee[index].to_object_id())
            .unwrap();
        votes.insert(member.vote_id);
    }
    options.votes = votes;
    options.num_committee = 2;

    let mut authority = Authority::with_threshold(2);
    authority.add_key_authority(new_key.clone(), 1);
    authority.add_key_authority(init_key.clone(), 1);

    let op = AccountUpdateOperation {
        account: nathan,
        owner: Some(authority.clone()),
        active: Some(authority),
        new_options: Some(options),
        ..AccountUpdateOperation::default()
    };
    fixture.trx.operations = vec![Operation::AccountUpdate(op)];
    fixture.set_expiration();
    fixture.push_transaction().unwrap();

    let updated = fixture.db.get::<AccountObject>(nathan.to_object_id()).unwrap().clone();
    assert_eq!(updated.options.memo_key, init_key);
    for auth in [&updated.active, &updated.owner] {
        assert_eq!(auth.weight_threshold, 2);
        assert_eq!(auth.num_auths(), 2);
        assert_eq!(auth.key_auths.get(&new_key), Some(&1));
        assert_eq!(auth.key_auths.get(&init_key), Some(&1));
    }
    assert_eq!(updated.options.votes.len(), 2);

    fixture.enable_fees().unwrap();
    let mut op = AccountUpgradeOperation {
        account_to_upgrade: nathan,
        upgrade_to_lifetime_member: true,
        ..AccountUpgradeOperation::default()
    };
    let fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&Operation::AccountUpgrade(op.clone()))
        .unwrap();
    op.fee = protocol::auth::compat::Asset::new(fee.amount.get(), fee.asset_id);
    fixture.trx.operations = vec![Operation::AccountUpgrade(op)];
    fixture.set_expiration();
    fixture.push_transaction().unwrap();
    assert!(fixture
        .db
        .get::<AccountObject>(nathan.to_object_id())
        .unwrap()
        .is_lifetime_member());
}

/// `operation_tests/transfer_core_asset`.
///
/// The C++ `INVOKE(create_account_test)` is repeated as the account creation.
#[test]
fn transfer_core_asset() {
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::core::operations::Operation;
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("transfer_core_asset", "operation_tests");
    let key = fixture.init_account_pub_key.clone();
    let nathan = fixture.create_account("nathan", key).unwrap();

    let committee_balance = fixture
        .db
        .get_balance(AccountId::default(), AssetId::default())
        .unwrap();

    let top = TransferOperation {
        from: AccountId::default(),
        to: nathan,
        amount: Asset::new(10000, AssetId::default()),
        ..TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(top));
    fixture.set_fees();
    let fee = match fixture.trx.operations.first().unwrap() {
        Operation::Transfer(op) => op.fee,
        other => panic!("expected a transfer, got {other:?}"),
    };
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();

    assert_eq!(
        fixture
            .db
            .get_balance(AccountId::default(), AssetId::default())
            .unwrap()
            .amount
            .get(),
        committee_balance.amount.get() - 10000 - fee.amount.get()
    );
    let committee_balance = fixture
        .db
        .get_balance(AccountId::default(), AssetId::default())
        .unwrap();
    assert_eq!(
        fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(),
        10000
    );

    fixture.trx_clear();
    let top = TransferOperation {
        from: nathan,
        to: AccountId::default(),
        amount: Asset::new(2000, AssetId::default()),
        ..TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(top));
    fixture.set_fees();
    let fee = match fixture.trx.operations.first().unwrap() {
        Operation::Transfer(op) => op.fee,
        other => panic!("expected a transfer, got {other:?}"),
    };
    fixture.set_expiration();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();

    assert_eq!(
        fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(),
        8000 - fee.amount.get()
    );
    assert_eq!(
        fixture
            .db
            .get_balance(AccountId::default(), AssetId::default())
            .unwrap()
            .amount
            .get(),
        committee_balance.amount.get() + 2000
    );
}

/// `operation_tests/margin_call_limit_test`, in the pre-hardfork-436 branch
/// (the fixture is at the genesis time).
#[test]
fn margin_call_limit_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, create_sell_order, publish_feed, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("margin_call_limit_test", "operation_tests");
    actors!(fixture, buyer, seller, borrower, borrower2, feedproducer);
    let bitusd =
        crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1500;
    publish_feed(&mut fixture, bitusd, feedproducer.id, &feed, None);

    // Two-to-one collateral.
    borrow(&mut fixture, borrower.id, bitusd_object.amount(1000), core_object.amount(2000));
    borrow(&mut fixture, borrower2.id, bitusd_object.amount(1000), core_object.amount(4000));

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };
    assert_eq!(balance(&fixture, borrower.id, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 2000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 4000);

    // A margin call below the call limit but above the protection threshold.
    let order = create_sell_order(
        &mut fixture,
        borrower2.id,
        bitusd_object.amount(1000),
        core_object.amount(1400),
        maximum_time(),
        Price::unit_price(AssetId::default()),
    );
    // Before HARDFORK_436, the order is filled by the margin call.
    assert!(order.is_none());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 4000 + 1400);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 2000 + 600);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 1000);

    // A margin call protected by the max short squeeze price.
    borrow(&mut fixture, borrower.id, bitusd_object.amount(1000), core_object.amount(2000));
    borrow(&mut fixture, borrower2.id, bitusd_object.amount(1000), core_object.amount(4000));

    let order = create_sell_order(
        &mut fixture,
        borrower2.id,
        bitusd_object.amount(1000),
        core_object.amount(1800),
        maximum_time(),
        Price::unit_price(AssetId::default()),
    );
    assert!(order.is_some());
}

/// `operation_tests/more_call_order_update_test`.
#[test]
fn more_call_order_update_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, create_sell_order, publish_feed, try_borrow, try_cover,
        update_feed_producers,
    };

    let mut fixture =
        DatabaseFixture::for_test("more_call_order_update_test", "operation_tests");
    actors!(fixture, dan, sam, alice, bob);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();

    for who in [dan.id, sam.id, alice.id, bob.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 1.75x collateral at 1:1 is not enough.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // Alice borrows with 4x collateral.
    assert!(borrow(&mut fixture, alice.id, bitusd_object.amount(100000), core_object.amount(400000)).is_some());
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Alice sells USD at 1.05.
    let alice_sell = create_sell_order(
        &mut fixture,
        alice.id,
        bitusd_object.amount(1000),
        core_object.amount(1050),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Bob may not borrow too much.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // A smaller borrow at 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(100), core_object.amount(175)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105);

    // Bob borrows at 2x now that there is a valid order.
    let bob_call = borrow(&mut fixture, bob.id, bitusd_object.amount(100), Asset::new(200, core)).unwrap();
    let bob_call_id = bob_call.base.id;
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 200);

    // Too much more at 1.75x is not allowed.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000 - 100), core_object.amount(17500 - 200)).is_err());

    // Reducing the collateral to 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(0), Asset::new(175 - 200, core)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105 + 105);
    assert!(fixture
        .db
        .find::<chain_core::market::CallOrderObject>(bob_call_id)
        .unwrap()
        .is_none());

    // Alice cancels her order.
    let alice_order = fixture
        .db
        .get::<chain_core::market::LimitOrderObject>(alice_sell)
        .unwrap()
        .clone();
    fixture.cancel_limit_order(&alice_order).unwrap();

    // Dan borrows at 2x.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // The feed moves dan into margin-call territory.
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(180));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    for (debt, collateral) in [(2500, 5000), (2500, 5001), (2500, 4999)] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    for (debt, collateral) in [(2500, 5000), (2500, 4999), (2500, 5001)] {
        assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_err());
    assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_err());
}

/// `operation_tests/asset_settle_cancel_operation_test_after_hf588`: a
/// proposal may not contain a virtual operation, directly or nested.
#[test]
fn asset_settle_cancel_operation_test_after_hf588() {
    use chain_core::helpers::TimePointSec;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetSettleCancelOperation;
    use protocol::core::operations::{OpWrapper, Operation};
    use protocol::core::proposal::ProposalCreateOperation;
    use protocol::types::config::TEMP_ACCOUNT;

    let mut fixture = DatabaseFixture::for_test(
        "asset_settle_cancel_operation_test_after_hf588",
        "operation_tests",
    );
    fixture.set_expiration();

    let head = fixture.db.head_block_time();
    let parameters = fixture.db.get_global_properties().parameters.clone();
    let committee_proposal = || ProposalCreateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        expiration_time: TimePointSec::new(
            head.sec_since_epoch() + parameters.committee_proposal_review_period + 10,
        ),
        review_period_seconds: Some(parameters.committee_proposal_review_period),
        ..ProposalCreateOperation::default()
    };
    let virtual_op = || {
        OpWrapper {
            op: Operation::AssetSettleCancel(AssetSettleCancelOperation {
                amount: Asset::new(1, AssetId::default()),
                ..AssetSettleCancelOperation::default()
            }),
        }
    };

    // A proposal containing a virtual operation.
    let mut pcop = committee_proposal();
    pcop.proposed_ops.push(virtual_op());
    fixture.trx.operations.push(Operation::ProposalCreate(pcop));
    let error = fixture.push_transaction().unwrap_err();
    assert!(error.to_string().contains("Virtual operation"), "{error}");
    fixture.trx_clear();

    // A proposal containing a proposal containing a virtual operation.
    let mut inner = committee_proposal();
    inner.proposed_ops.push(virtual_op());
    let mut outer = committee_proposal();
    outer.proposed_ops.push(OpWrapper {
        op: Operation::ProposalCreate(inner),
    });
    fixture.trx.operations.push(Operation::ProposalCreate(outer));
    let error = fixture.push_transaction().unwrap_err();
    assert!(error.to_string().contains("Virtual operation"), "{error}");
}

/// `operation_tests/call_order_update_test`.
#[test]
fn call_order_update_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, publish_feed, try_borrow, try_cover, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("call_order_update_test", "operation_tests");
    actors!(fixture, dan, sam);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();
    for who in [dan.id, sam.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 2x collateral at 1:1.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Cover 2500 USD, free 5000 core.
    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 5000);

    // Covering the full amount without collateral fails.
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(0, core)).is_err());

    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 0);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000);

    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Just increasing collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Just decreasing debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 4000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Increasing debt without collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // A lot more debt without collateral: a black swan.
    assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(80000), Asset::new(0, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000 - 1, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000, core)).is_err());

    assert!(borrow(&mut fixture, sam.id, bitusd_object.amount(1000), Asset::new(10000, core)).is_some());
    fixture
        .transfer(sam.id, dan.id, bitusd_object.amount(1000))
        .unwrap();

    // More collateral than available.
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(4000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(collateral, core)).is_err());
    }
    // More debt than required.
    for collateral in [15000, 20000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 40000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }

    // Reduce collateral without paying debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1000, core));
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(0, core)).is_err());
}

/// The `create_uia` setup: create the `UIATEST` asset. Returns its id and the
/// create operation.
fn create_uiatest(
    fixture: &mut parity_vectors::database_fixture::DatabaseFixture,
) -> (
    chain_core::prelude::ObjectIdType,
    protocol::asset::asset_ops::AssetCreateOperation,
) {
    use chain_core::asset::AssetIndex;
    use chain_core::prelude::Index;
    use fc_base::safe::Safe;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_MARKET_FEE_PERCENT;
    use protocol::types::ids::AccountId;
    use protocol::types::permissions::{
        IssuerPermissions, DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    };

    let test_asset_id = fixture
        .db
        .get_index_type::<AssetIndex>()
        .unwrap()
        .get_next_id();

    let mut creator = AssetCreateOperation::default();
    creator.issuer = AccountId::default();
    creator.symbol = "UIATEST".to_string();
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.precision = 2;
    creator.common_options.market_fee_percent = (MAX_MARKET_FEE_PERCENT / 100) as u16; // 1%
    creator.common_options.issuer_permissions = DEFAULT_UIA_ASSET_ISSUER_PERMISSION;
    creator.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    fixture
        .trx
        .operations
        .push(Operation::AssetCreate(creator.clone()));
    fixture.push_transaction().unwrap();
    (test_asset_id, creator)
}


/// `operation_tests/update_uia`: the option and flag rules of a UIA update.
///
/// The C++ keeps `test` as a reference to the live asset object, so every
/// later `test.options` read sees the updates. This re-reads the object at
/// each such point.
#[test]
fn update_uia() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::require_throw_with_value;
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::{
        IssuerPermissions, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
        DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    };

    let mut fixture = DatabaseFixture::for_test("update_uia", "operation_tests");
    let (test_asset_id, _creator) = create_uiatest(&mut fixture);
    let key = fixture.committee_key.clone();
    let nathan = fixture.create_account("nathan", key).unwrap();
    let typed_id = AssetId::from_object_id(test_asset_id).unwrap();
    let live = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(test_asset_id).unwrap().clone()
    };

    let test = live(&fixture);
    let mut op = AssetUpdateOperation {
        issuer: test.issuer,
        asset_to_update: typed_id,
        new_options: test.options.clone(),
        ..AssetUpdateOperation::default()
    };

    // Changing the issuer to the same one is forbidden.
    fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
    require_throw_with_value!(fixture, op, new_issuer, Some(test.issuer), Operation::AssetUpdate);
    // Converting the UIA to an MIA is forbidden.
    require_throw_with_value!(
        fixture, op, new_options.issuer_permissions,
        ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK, Operation::AssetUpdate
    );
    require_throw_with_value!(
        fixture, op, new_options.core_exchange_rate,
        Price::new(Asset::new(5, AssetId::default()), Asset::new(5, AssetId::default())),
        Operation::AssetUpdate
    );

    // The core exchange rate can be updated.
    op.new_options.core_exchange_rate =
        Price::new(Asset::new(3, AssetId::default()), Asset::new(5, typed_id));
    fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
    fixture.push_transaction().unwrap();

    op.new_options.core_exchange_rate = live(&fixture).options.core_exchange_rate;
    op.new_issuer = Some(nathan);
    fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
    fixture.push_transaction().unwrap();

    // Setting flags.
    op.issuer = nathan;
    op.new_issuer = None;
    op.new_options.flags =
        IssuerPermissions::TRANSFER_RESTRICTED | IssuerPermissions::WHITE_LIST;
    fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
    fixture.push_transaction().unwrap();

    // Disabling the white_list permission.
    op.new_options.issuer_permissions =
        live(&fixture).options.issuer_permissions & !IssuerPermissions::WHITE_LIST;
    fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
    fixture.push_transaction().unwrap();

    // white_list cannot be toggled.
    let current = live(&fixture);
    require_throw_with_value!(
        fixture, op, new_options.flags,
        current.options.flags & !IssuerPermissions::WHITE_LIST, Operation::AssetUpdate
    );

    // transfer_restricted can be toggled.
    for _ in 0..2 {
        op.new_options.flags =
            live(&fixture).options.flags ^ IssuerPermissions::TRANSFER_RESTRICTED;
        fixture.trx.operations = vec![Operation::AssetUpdate(op.clone())];
        fixture.push_transaction().unwrap();
    }

    let _ = DEFAULT_UIA_ASSET_ISSUER_PERMISSION;
}

/// `operation_tests/prediction_market`.
#[test]
fn prediction_market() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, force_global_settle, force_settle, publish_feed, try_borrow,
        try_cover, try_force_global_settle, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("prediction_market", "operation_tests");
    actors!(fixture, judge, dan, nathan);
    let pmark = fixture
        .create_prediction_market("PMARK", judge.id, 0, 0, 5, AssetId::default())
        .unwrap();
    let pmark_object = fixture.db.get::<AssetObject>(pmark.to_object_id()).unwrap().clone();
    let pmark_dd_id = pmark_object.dynamic_asset_data_id;
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();

    let init_balance = 1_000_000;
    for account in [judge.id, dan.id, nathan.id] {
        fixture
            .transfer(
                AccountId::default(),
                account,
                Asset::new(init_balance, AssetId::default()),
            )
            .unwrap();
    }

    update_feed_producers(&mut fixture, pmark, &[judge.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, pmark), Asset::new(1, AssetId::default()));
    publish_feed(&mut fixture, pmark, judge.id, &feed, None);

    // Mismatched collateral amounts.
    assert!(try_borrow(&mut fixture, dan.id, pmark_object.amount(1000), core_object.amount(2000)).is_err());

    // Open a position with equal collateral.
    assert!(borrow(&mut fixture, dan.id, pmark_object.amount(1000), core_object.amount(1000)).is_some());

    // Covering with an unequal asset amount fails.
    assert!(try_cover(&mut fixture, dan.id, pmark_object.amount(500), core_object.amount(1000)).is_err());
    cover(&mut fixture, dan.id, pmark_object.amount(500), core_object.amount(500));

    // Forced settlement fails before global settlement.
    assert!(force_settle(&mut fixture, dan.id, pmark_object.amount(100)).is_err());

    // Not more than 1 collateral per debt.
    assert!(try_force_global_settle(
        &mut fixture,
        pmark,
        Price::new(pmark_object.amount(100), core_object.amount(105))
    )
    .is_err());

    force_global_settle(
        &mut fixture,
        pmark,
        Price::new(pmark_object.amount(100), core_object.amount(95)),
    );
    // Cannot globally settle again.
    assert!(try_force_global_settle(
        &mut fixture,
        pmark,
        Price::new(pmark_object.amount(100), core_object.amount(95))
    )
    .is_err());

    // Forced settlement succeeds after global settlement.
    force_settle(&mut fixture, dan.id, pmark_object.amount(100)).unwrap();
    force_settle(&mut fixture, dan.id, pmark_object.amount(400)).unwrap();
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(pmark_dd_id.to_object_id())
            .unwrap()
            .current_supply,
        0
    );

    fixture.generate_block();
    let next_maintenance = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next_maintenance, true, SKIP_ALL).unwrap();
    fixture.generate_block();
}

/// `operation_tests/reserve_asset_test`.
#[test]
fn reserve_asset_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::asset::asset_ops::AssetReserveOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("reserve_asset_test", "operation_tests");
    actors!(fixture, alice, bob, sam, judge);
    let basset = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", judge.id);
    let uasset = fixture.create_user_issued_asset("UIATEST").unwrap();
    let passet = fixture
        .create_prediction_market("PMARK", judge.id, 0, 0, 5, AssetId::default())
        .unwrap();
    let casset = AssetId::default();
    let core_object = fixture
        .db
        .get::<AssetObject>(casset.to_object_id())
        .unwrap()
        .clone();
    let basset_object = fixture.db.get::<AssetObject>(basset.to_object_id()).unwrap().clone();
    let uasset_object = fixture.db.get::<AssetObject>(uasset.to_object_id()).unwrap().clone();
    let passet_object = fixture.db.get::<AssetObject>(passet.to_object_id()).unwrap().clone();

    let reserved = |fixture: &DatabaseFixture, id: AssetId| {
        fixture
            .db
            .get::<AssetObject>(id.to_object_id())
            .unwrap()
            .reserved(&fixture.db)
            .unwrap()
    };
    let init_balance = 10000i64;
    let reserve_amount = 3000i64;

    // Reserve on the core asset.
    fixture
        .transfer(AccountId::default(), alice.id, core_object.amount(init_balance))
        .unwrap();
    let initial_reserve = reserved(&fixture, casset);
    fixture
        .push_operation_void(Operation::AssetReserve(AssetReserveOperation {
            payer: alice.id,
            amount_to_reserve: core_object.amount(reserve_amount),
            ..AssetReserveOperation::default()
        }))
        .unwrap();
    assert_eq!(
        fixture.db.get_balance(alice.id, casset).unwrap().amount.get(),
        init_balance - reserve_amount
    );
    assert_eq!(reserved(&fixture, casset) - initial_reserve, reserve_amount);
    fixture.verify_asset_supplies().unwrap();

    // Reserve on a market-issued asset is invalid.
    fixture
        .transfer(AccountId::default(), alice.id, core_object.amount(init_balance * 100))
        .unwrap();
    update_feed_producers(&mut fixture, basset, &[sam.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(basset_object.amount(2), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, basset, sam.id, &feed, None);
    borrow(&mut fixture, alice.id, basset_object.amount(init_balance), core_object.amount(100 * init_balance));
    assert_eq!(
        fixture.db.get_balance(alice.id, basset).unwrap().amount.get(),
        init_balance
    );
    assert!(fixture
        .push_operation(Operation::AssetReserve(AssetReserveOperation {
            payer: alice.id,
            amount_to_reserve: basset_object.amount(reserve_amount),
            ..AssetReserveOperation::default()
        }))
        .is_err());

    // Reserve on a prediction market is invalid too.
    fixture
        .transfer(AccountId::default(), alice.id, core_object.amount(init_balance))
        .unwrap();
    borrow(&mut fixture, alice.id, passet_object.amount(init_balance), core_object.amount(init_balance));
    assert!(fixture
        .push_operation(Operation::AssetReserve(AssetReserveOperation {
            payer: alice.id,
            amount_to_reserve: passet_object.amount(reserve_amount),
            ..AssetReserveOperation::default()
        }))
        .is_err());

    // Reserve on a user-issued asset.
    fixture.issue_uia(alice.id, uasset_object.amount(init_balance)).unwrap();
    assert_eq!(
        fixture.db.get_balance(alice.id, uasset).unwrap().amount.get(),
        init_balance
    );
    fixture.verify_asset_supplies().unwrap();
    let initial_reserve = reserved(&fixture, uasset);
    fixture
        .push_operation_void(Operation::AssetReserve(AssetReserveOperation {
            payer: alice.id,
            amount_to_reserve: uasset_object.amount(reserve_amount),
            ..AssetReserveOperation::default()
        }))
        .unwrap();
    assert_eq!(
        fixture.db.get_balance(alice.id, uasset).unwrap().amount.get(),
        init_balance - reserve_amount
    );
    assert_eq!(reserved(&fixture, uasset) - initial_reserve, reserve_amount);
    fixture.verify_asset_supplies().unwrap();
}

/// `operation_tests/vesting_balance_create_test`.
#[test]
fn vesting_balance_create_test() {
    use chain_core::asset::AssetObject;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::{
        require_op_validation_failure, require_op_validation_success, require_throw_with_value,
    };
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, VestingBalanceCreateOperation, VestingPolicyInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture =
        DatabaseFixture::for_test("vesting_balance_create_test", "operation_tests");
    let (test_id, _creator) = create_uiatest(&mut fixture);
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let test_object = fixture.db.get::<AssetObject>(test_id).unwrap().clone();

    let mut op = VestingBalanceCreateOperation {
        fee: core_object.amount(0),
        creator: AccountId::default(),
        owner: AccountId::default(),
        amount: test_object.amount(100),
        policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
            start_claim: TimePointSec::default(),
            vesting_seconds: 60 * 60 * 24,
        }),
    };

    // The fee must be non-negative.
    require_op_validation_success!(op, fee, core_object.amount(1));
    require_op_validation_success!(op, fee, core_object.amount(0));
    require_op_validation_failure!(op, fee, core_object.amount(-1));

    // The amount must be positive.
    require_op_validation_success!(op, amount, core_object.amount(1));
    require_op_validation_failure!(op, amount, core_object.amount(0));
    require_op_validation_failure!(op, amount, core_object.amount(-1));

    // The world state for the evaluation checks.
    let key = fixture.committee_key.clone();
    let alice = fixture.create_account("alice", key.clone()).unwrap();
    let bob = fixture.create_account("bob", key).unwrap();
    fixture
        .transfer(AccountId::default(), alice, core_object.amount(100000))
        .unwrap();

    op.creator = alice;
    op.owner = alice;
    let nobody = AccountId::new(1234).unwrap();

    fixture
        .trx
        .operations
        .push(Operation::VestingBalanceCreate(op.clone()));
    require_throw_with_value!(
        fixture, op, creator, nobody, Operation::VestingBalanceCreate
    );
    require_throw_with_value!(
        fixture, op, owner, nobody, Operation::VestingBalanceCreate
    );
    require_throw_with_value!(
        fixture, op, amount, core_object.amount(999_999_999), Operation::VestingBalanceCreate
    );

    // Alice can fund a bond to herself or to Bob.
    op.amount = core_object.amount(1000);
    for owner in [alice, bob] {
        let mut funded = op.clone();
        funded.owner = owner;
        fixture.trx.operations = vec![Operation::VestingBalanceCreate(funded)];
        fixture.set_expiration();
        fixture.push_transaction().unwrap();
    }
}

/// `operation_tests/cover_with_collateral_test`: a margin call only fills
/// when there is a buyer, and the collateral can then go to the maintenance
/// level.
///
/// The C++ checks for `call_order_update_unfilled_margin_call`; the port's
/// errors are family-level, so the checks are that the update fails.
#[test]
fn cover_with_collateral_test() {
    use chain_core::asset::AssetObject;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture};
    use protocol::asset::market::CallOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{borrow, create_sell_order, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("cover_with_collateral_test", "operation_tests");
    actors!(fixture, alice, bob, sam);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();

    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(10_000_000, core))
        .unwrap();
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(2), core_object.amount(100));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    // Alice borrows at 2x collateral and gives the BitUSD to Bob.
    assert!(borrow(&mut fixture, alice.id, bitusd_object.amount(100), core_object.amount(10000)).is_some());
    fixture
        .transfer(alice.id, bob.id, bitusd_object.amount(100))
        .unwrap();

    let update = |fixture: &mut DatabaseFixture, account: AccountId, collateral: i64, debt: i64| {
        fixture.set_expiration();
        fixture.trx.operations = vec![Operation::CallOrderUpdate(CallOrderUpdateOperation {
            funding_account: account,
            delta_collateral: Asset::new(collateral, core),
            delta_debt: Asset::new(debt, bitusd),
            ..CallOrderUpdateOperation::default()
        })];
        fixture.set_fees();
        fixture.push_transaction()
    };

    // Alice goes to the maintenance level plus one satoshi.
    let delta = i64::from(feed.maintenance_collateral_ratio) * 5000 / 1000 - 10000 + 1;
    update(&mut fixture, alice.id, delta, 0).unwrap();

    // One more satoshi less has no buyer.
    assert!(update(&mut fixture, alice.id, -1, 0).is_err());

    // Bob offers most of his BitUSD at the feed price.
    let unit = Price::unit_price(core);
    let order1 = create_sell_order(&mut fixture, bob.id, bitusd_object.amount(99), core_object.amount(4950), maximum_time(), unit).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order1).unwrap().for_sale, 99);

    // Alice still cannot go below.
    assert!(update(&mut fixture, alice.id, -1, 0).is_err());

    // Bob offers the rest.
    let order2 = create_sell_order(&mut fixture, bob.id, bitusd_object.amount(1), core_object.amount(50), maximum_time(), unit).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order2).unwrap().for_sale, 1);

    // Alice goes to the maintenance level and Bob's orders fill.
    update(&mut fixture, alice.id, -1, 0).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(order1).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(order2).unwrap().is_none());
}

/// `operation_tests/limit_order_update_test`.
#[test]
fn limit_order_update_test() {
    use chain_core::asset::AssetObject;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::{LimitOrderObject, CallOrderObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
    use protocol::asset::market::LimitOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{
        borrow, create_sell_order, publish_feed, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("limit_order_update_test", "operation_tests");
    fixture
        .generate_blocks_until(
            TimePointSec::new(chain_core::hardfork::hardfork_core_1604_time().sec_since_epoch() + 10),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, nathan, dan);

    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", nathan.id);
    let munee = fixture.create_user_issued_asset("MUNEE").unwrap();
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let munee_object = fixture.db.get::<AssetObject>(munee.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    let core = AssetId::default();

    update_feed_producers(&mut fixture, bitusd, &[nathan.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(200), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, bitusd, nathan.id, &feed, None);

    fixture.transfer(AccountId::default(), nathan.id, Asset::new(1500, core)).unwrap();
    fixture.issue_uia(nathan.id, munee_object.amount(100)).unwrap();
    assert!(borrow(&mut fixture, nathan.id, bitusd_object.amount(100), Asset::new(500, core)).is_some());

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let sell_price = Price::new(Asset::new(500, core), bitusd_object.amount(1000));
    let order_id = create_sell_order(&mut fixture, nathan.id, Asset::new(500, core), bitusd_object.amount(1000), expiration, Price::unit_price(core)).unwrap();
    let typed = LimitOrderId::from_object_id(order_id).unwrap();

    let order = fixture.db.get::<LimitOrderObject>(order_id).unwrap().clone();
    assert_eq!(order.for_sale, 500);
    assert_eq!(order.sell_price, sell_price);
    assert_eq!(order.expiration.sec_since_epoch(), expiration.sec_since_epoch());

    let update = |fixture: &mut DatabaseFixture, price: Option<Price>, delta: Option<Asset>, expiration: Option<TimePointSec>| {
        fixture.update_limit_order(typed, price, delta, expiration)
    };

    // Nothing is changed.
    assert!(update(&mut fixture, None, None, None).is_err());
    // Inverted and negative prices, and different assets.
    for price in [
        Price::new(bitusd_object.amount(2), core_object.amount(1)),
        Price::new(Asset::new(-1, core), bitusd_object.amount(2)),
        Price::new(core_object.amount(1), bitusd_object.amount(-2)),
        Price::new(bitusd_object.amount(2), munee_object.amount(1)),
        Price::new(munee_object.amount(2), bitusd_object.amount(1)),
        Price::new(core_object.amount(2), munee_object.amount(1)),
    ] {
        assert!(update(&mut fixture, Some(price), None, None).is_err());
    }
    // A past expiration, a zero delta, too much, too little, all of it, and
    // different kinds of funds.
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 10);
    assert!(update(&mut fixture, None, None, Some(past)).is_err());
    for delta in [0, 501, -501, -500] {
        assert!(update(&mut fixture, None, Some(Asset::new(delta, core)), None).is_err());
    }
    for delta in [bitusd_object.amount(50), bitusd_object.amount(-50), munee_object.amount(50), munee_object.amount(-50)] {
        assert!(update(&mut fixture, None, Some(delta), None).is_err());
    }

    // Someone else's order cannot be updated, but can be proposed.
    let operation = fixture.make_limit_order_update_op(dan.id, typed, None, Some(Asset::new(-1, core)), None);
    fixture.trx.operations = vec![Operation::LimitOrderUpdate(operation.clone())];
    fixture.set_fees();
    fixture.set_expiration();
    assert!(fixture.push_transaction().is_err());
    crate::helpers::propose(&mut fixture, Operation::LimitOrderUpdate(operation), nathan.id);

    // An order which does not exist.
    let missing = LimitOrderId::new(order_id.instance() + 1).unwrap();
    let operation = fixture.make_limit_order_update_op(nathan.id, missing, None, Some(Asset::new(-1, core)), None);
    fixture.trx.operations = vec![Operation::LimitOrderUpdate(operation)];
    fixture.set_fees();
    fixture.set_expiration();
    assert!(fixture.push_transaction().is_err());

    // Price changes.
    let mut price = sell_price;
    price.base = Asset::new(501, core);
    assert!(update(&mut fixture, Some(price), None, None).is_err());
    price.base = Asset::new(500, core);
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().sell_price, price);
    price.base = Asset::new(499, core);
    update(&mut fixture, Some(price), None, None).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().sell_price, price);
    price.base = Asset::new(500, core);
    price.quote = bitusd_object.amount(999);
    update(&mut fixture, Some(price), None, None).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().sell_price, price);
    price.quote = bitusd_object.amount(1000);
    update(&mut fixture, Some(price), None, None).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().sell_price, price);

    // Expiration changes.
    let expiration = TimePointSec::new(expiration.sec_since_epoch() + 50);
    update(&mut fixture, None, None, Some(expiration)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().expiration.sec_since_epoch(), expiration.sec_since_epoch());
    let past = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() - 1);
    assert!(update(&mut fixture, None, None, Some(past)).is_err());

    // Adding funds.
    update(&mut fixture, None, Some(Asset::new(50, core)), None).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().amount_for_sale().amount.get(), 550);
    assert_eq!(fixture.db.get_balance(nathan.id, core).unwrap().amount.get(), 450);

    // Removing funds.
    update(&mut fixture, None, Some(Asset::new(-100, core)), None).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().amount_for_sale().amount.get(), 450);
    assert_eq!(fixture.db.get_balance(nathan.id, core).unwrap().amount.get(), 550);

    // Everything at once.
    let expiration = TimePointSec::new(expiration.sec_since_epoch() + 50);
    price.base = Asset::new(499, core);
    price.quote = bitusd_object.amount(1001);
    update(&mut fixture, Some(price), Some(Asset::new(50, core)), Some(expiration)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().sell_price, price);
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().expiration.sec_since_epoch(), expiration.sec_since_epoch());
    assert_eq!(fixture.db.get::<LimitOrderObject>(order_id).unwrap().amount_for_sale().amount.get(), 500);
    assert_eq!(fixture.db.get_balance(nathan.id, core).unwrap().amount.get(), 500);

    fixture.generate_block();
    let _ = maximum_time();
    let _ = CallOrderObject::default();
}

/// `operation_tests/more_call_order_update_test_after_hardfork_583`.
#[test]
fn more_call_order_update_test_after_hardfork_583() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, create_sell_order, publish_feed, try_borrow, try_cover,
        update_feed_producers,
    };

    let mut fixture =
        DatabaseFixture::for_test("more_call_order_update_test_after_hardfork_583", "operation_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_583_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam, alice, bob);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();

    for who in [dan.id, sam.id, alice.id, bob.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 1.75x collateral at 1:1 is not enough.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // Alice borrows with 4x collateral.
    assert!(borrow(&mut fixture, alice.id, bitusd_object.amount(100000), core_object.amount(400000)).is_some());
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Alice sells USD at 1.05.
    let alice_sell = create_sell_order(
        &mut fixture,
        alice.id,
        bitusd_object.amount(1000),
        core_object.amount(1050),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Bob may not borrow too much.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // A smaller borrow at 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(100), core_object.amount(175)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105);

    // Bob borrows at 2x now that there is a valid order.
    let bob_call = borrow(&mut fixture, bob.id, bitusd_object.amount(100), Asset::new(200, core)).unwrap();
    let bob_call_id = bob_call.base.id;
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 200);

    // Too much more at 1.75x is not allowed.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000 - 100), core_object.amount(17500 - 200)).is_err());

    // Reducing the collateral to 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(0), Asset::new(175 - 200, core)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105 + 105);
    assert!(fixture
        .db
        .find::<chain_core::market::CallOrderObject>(bob_call_id)
        .unwrap()
        .is_none());

    // Alice cancels her order.
    let alice_order = fixture
        .db
        .get::<chain_core::market::LimitOrderObject>(alice_sell)
        .unwrap()
        .clone();
    fixture.cancel_limit_order(&alice_order).unwrap();

    // Dan borrows at 2x.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // The feed moves dan into margin-call territory.
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(180));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    for (debt, collateral) in [(2500, 5000), (2500, 5001)] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    for (debt, collateral) in [(2500, 5000), (2500, 4999)] {
        assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(4999, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 4999);
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_err());
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 4999 - 1);
    for collateral in [5002, 5003] {
        assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(collateral, core)).is_err());
    }
}

/// `operation_tests/call_order_update_evaluator_test`: the max-supply repair
/// of hardfork 1465.
#[test]
fn call_order_update_evaluator_test() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_1465_time;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::asset::market::CallOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::{BLOCKCHAIN_PRECISION, MAX_SHARE_SUPPLY};
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{publish_feed, update_feed_producers};

    let mut fixture =
        DatabaseFixture::for_test("call_order_update_evaluator_test", "operation_tests");
    actors!(fixture, alice, bob);
    fixture
        .transfer(
            AccountId::default(),
            alice.id,
            Asset::new(10_000_000 * BLOCKCHAIN_PRECISION as i64, AssetId::default()),
        )
        .unwrap();

    let bitjmj = fixture
        .create_bitasset(
            "JMJBIT",
            alice.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY / 2),
            None,
            None,
        )
        .unwrap();
    let original_max_supply = fixture
        .db
        .get::<AssetObject>(bitjmj.to_object_id())
        .unwrap()
        .options
        .max_supply;

    update_feed_producers(&mut fixture, bitjmj, &[alice.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(
        Asset::new(100000, bitjmj),
        Asset::new(1, AssetId::default()),
    );
    publish_feed(&mut fixture, bitjmj, alice.id, &feed, None);

    let update = |fixture: &mut DatabaseFixture, debt: Asset, collateral: i64| {
        fixture.set_expiration();
        fixture.trx.operations = vec![Operation::CallOrderUpdate(CallOrderUpdateOperation {
            funding_account: alice.id,
            delta_collateral: Asset::new(collateral, AssetId::default()),
            delta_debt: debt,
            ..CallOrderUpdateOperation::default()
        })];
        fixture.push_transaction()
    };

    // A call order update that exceeds max_supply (before the fix).
    update(
        &mut fixture,
        Asset::new(MAX_SHARE_SUPPLY / 2 + 1, bitjmj),
        1_000_000 * BLOCKCHAIN_PRECISION as i64,
    )
    .unwrap();
    fixture.generate_block();

    // Advance past the hardfork: the asset's max supply is repaired.
    fixture
        .generate_blocks_until(hardfork_core_1465_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    assert!(
        fixture
            .db
            .get::<AssetObject>(bitjmj.to_object_id())
            .unwrap()
            .options
            .max_supply
            > original_max_supply
    );

    // The same attempt after the hardfork throws.
    let bitusd = fixture
        .create_bitasset(
            "USDBIT",
            alice.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY / 2),
            None,
            None,
        )
        .unwrap();
    update_feed_producers(&mut fixture, bitusd, &[alice.id]);
    feed.settlement_price = Price::new(
        Asset::new(100000, bitusd),
        Asset::new(1, AssetId::default()),
    );
    publish_feed(&mut fixture, bitusd, alice.id, &feed, None);
    let max_supply = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap()
        .options
        .max_supply;
    assert!(update(
        &mut fixture,
        Asset::new(max_supply.get() + 1, bitusd),
        1_000_000 * BLOCKCHAIN_PRECISION as i64
    )
    .is_err());

    // Creating 2 bitusd and transferring them to bob.
    update(&mut fixture, Asset::new(2, bitusd), 100 * BLOCKCHAIN_PRECISION as i64).unwrap();
    fixture.transfer(alice.id, bob.id, Asset::new(2, bitusd)).unwrap();

    // max_supply - 1 throws, max_supply - 2 works.
    assert!(update(&mut fixture, Asset::new(max_supply.get() - 1, bitusd), 100000 * BLOCKCHAIN_PRECISION as i64).is_err());
    update(&mut fixture, Asset::new(max_supply.get() - 2, bitusd), 100000 * BLOCKCHAIN_PRECISION as i64).unwrap();
}

/// The two-key account creator that `update_uia_issuer` needs.
#[test]
fn two_key_account_creation() {
    use chain_core::account::AccountObject;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;

    let mut fixture = DatabaseFixture::for_test("two_key_account_creation", "operation_tests");
    let active = keys::generate_private_key("active");
    let owner = keys::generate_private_key("owner");
    let id = crate::helpers::create_account_2_keys(&mut fixture, "alice", &active, &owner);
    let account = fixture.db.get::<AccountObject>(id.to_object_id()).unwrap();
    assert_eq!(account.owner.num_auths(), 1);
    assert_eq!(account.active.num_auths(), 1);
    assert_eq!(account.owner.key_auths.get(&keys::public_key_of(&owner)), Some(&1));
    assert_eq!(account.active.key_auths.get(&keys::public_key_of(&active)), Some(&1));
}

/// `operation_tests/update_uia_issuer`: only the owner of the issuer can move
/// a UIA's issuer, and the old `asset_update` path cannot.
#[test]
fn update_uia_issuer() {
    use chain_core::asset::AssetObject;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::asset_ops::{AssetUpdateIssuerOperation, AssetUpdateOperation};
    use protocol::core::operations::{OpWrapper, Operation};
    use protocol::core::proposal::ProposalCreateOperation;

    use crate::helpers::create_account_2_keys;

    let mut fixture = DatabaseFixture::for_test("update_uia_issuer", "operation_tests");
    let alice_owner = keys::generate_private_key("key1");
    let alice_active = keys::generate_private_key("key2");
    let bob_owner = keys::generate_private_key("key3");
    let bob_active = keys::generate_private_key("key4");
    let alice = create_account_2_keys(&mut fixture, "alice", &alice_active, &alice_owner);
    let bob = create_account_2_keys(&mut fixture, "bob", &bob_active, &bob_owner);
    let test = crate::helpers::create_uia(&mut fixture, "UPDATEISSUER", alice, 0).unwrap();

    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_199_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let update_op = |issuer, new_issuer| AssetUpdateIssuerOperation {
        issuer,
        new_issuer,
        asset_to_update: test,
        ..AssetUpdateIssuerOperation::default()
    };

    // The proposal path: alice owner proposes moving the asset to bob.
    let mut proposal = ProposalCreateOperation {
        fee_paying_account: alice,
        expiration_time: TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400),
        proposed_ops: vec![OpWrapper {
            op: Operation::AssetUpdateIssuer(update_op(alice, bob)),
        }],
        ..ProposalCreateOperation::default()
    };
    proposal.fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&Operation::ProposalCreate(proposal.clone()))
        .unwrap();
    fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
    fixture.set_expiration();
    fixture.sign(&alice_owner);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    // The push path, signed by a key.
    let mut try_update = |fixture: &mut DatabaseFixture,
                          op: AssetUpdateIssuerOperation,
                          key: &platform_crypto::ecc::PrivateKey|
     -> bool {
        fixture.trx.operations = vec![Operation::AssetUpdateIssuer(op)];
        fixture.trx_signatures.clear();
        fixture.set_expiration();
        fixture.set_fees();
        fixture.sign(key);
        fixture
            .push_transaction_with(chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK)
            .is_ok()
    };

    // Not the issuer's asset: neither key works.
    assert!(!try_update(&mut fixture, update_op(bob, alice), &bob_active));
    assert!(!try_update(&mut fixture, update_op(bob, alice), &bob_owner));
    // The active key is not enough.
    assert!(!try_update(&mut fixture, update_op(alice, bob), &alice_active));

    // The old method with asset_update fails.
    let old = AssetUpdateOperation {
        issuer: alice,
        asset_to_update: test,
        new_options: fixture.db.get::<AssetObject>(test.to_object_id()).unwrap().options.clone(),
        new_issuer: Some(bob),
        ..AssetUpdateOperation::default()
    };
    fixture.trx.operations = vec![Operation::AssetUpdate(old)];
    fixture.trx_signatures.clear();
    fixture.set_expiration();
    fixture.set_fees();
    fixture.sign(&alice_owner);
    assert!(fixture
        .push_transaction_with(chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK)
        .is_err());

    // The owner key moves the issuer to bob.
    assert!(try_update(&mut fixture, update_op(alice, bob), &alice_owner));
    assert_eq!(
        fixture.db.get::<AssetObject>(test.to_object_id()).unwrap().issuer,
        bob
    );
}



/// `operation_tests/old_call_order_update_test_after_hardfork_583`.
#[test]
fn old_call_order_update_test_after_hardfork_583() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, publish_feed, try_borrow, try_cover, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("old_call_order_update_test_after_hardfork_583", "operation_tests");
    fixture
        .generate_blocks_until(
            chain_core::hardfork::hardfork_core_583_time(),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();
    for who in [dan.id, sam.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 2x collateral at 1:1.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Cover 2500 USD, free 5000 core.
    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 5000);

    // Covering the full amount without collateral fails.
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(0, core)).is_err());

    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 0);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000);

    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Just increasing collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Just decreasing debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 4000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Increasing debt without collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // A lot more debt without collateral: a black swan.
    assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(80000), Asset::new(0, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000 - 1, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000, core)).is_err());

    assert!(borrow(&mut fixture, sam.id, bitusd_object.amount(1000), Asset::new(10000, core)).is_some());
    fixture
        .transfer(sam.id, dan.id, bitusd_object.amount(1000))
        .unwrap();

    // More collateral than available.
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(4000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(collateral, core)).is_err());
    }
    // More debt than required.
    for collateral in [15000, 20000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 40000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }

    // Reduce collateral without paying debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1000, core));
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(0, core)).is_err());
}

/// `operation_tests/call_order_update_asset_auth_test`: the asset
/// authorization checks of issue 973.
#[test]
fn call_order_update_asset_auth_test() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_973_time;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        borrow, create_uia, publish_feed, try_borrow, update_feed_producers,
        upgrade_to_lifetime_member,
    };

    let mut fixture =
        DatabaseFixture::for_test("call_order_update_asset_auth_test", "operation_tests");
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork_core_973_time().sec_since_epoch() - 86400),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, dan, sam);

    let flags = IssuerPermissions::WHITE_LIST | IssuerPermissions::CHARGE_MARKET_FEE;
    let back = create_uia(&mut fixture, "BACK", sam.id, flags).unwrap();
    let usd = fixture
        .create_bitasset(
            "USDBIT",
            sam.id,
            10,
            flags,
            3,
            back,
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    fixture.issue_uia(dan.id, Asset::new(10_000_000, back)).unwrap();
    fixture.issue_uia(sam.id, Asset::new(10_000_000, back)).unwrap();
    update_feed_producers(&mut fixture, usd, &[sam.id]);

    let back_object = fixture.db.get::<AssetObject>(back.to_object_id()).unwrap().clone();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let mut feed = PriceFeed::default();
    feed.core_exchange_rate =
        Price::new(usd_object.amount(100), Asset::new(100, AssetId::default()));
    feed.settlement_price = Price::new(usd_object.amount(100), back_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    // Borrowing at 2x collateral.
    borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000));
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 5000);
    assert_eq!(fixture.db.get_balance(dan.id, back).unwrap().amount.get(), 10_000_000 - 10000);

    // Whitelisting, managed by sam.
    for asset in [usd, back] {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        options.whitelist_authorities.insert(sam.id);
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: sam.id,
                asset_to_update: asset,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    }
    upgrade_to_lifetime_member(&mut fixture, sam.id);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: sam.id,
            account_to_list: sam.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();

    // Issue 973: before the hardfork, dan is not checked.
    borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000));
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 10_000);
    assert_eq!(fixture.db.get_balance(dan.id, back).unwrap().amount.get(), 10_000_000 - 20000);

    // After the hardfork, only whitelisted accounts may borrow.
    fixture
        .generate_blocks_until(hardfork_core_973_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    borrow(&mut fixture, sam.id, usd_object.amount(5000), back_object.amount(10000));
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 5000);
    assert_eq!(fixture.db.get_balance(sam.id, back).unwrap().amount.get(), 10_000_000 - 10000);
    assert!(try_borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000)).is_err());

    // Disabling USDBIT whitelisting still leaves BACK's.
    let disable = |fixture: &mut DatabaseFixture, asset: AssetId| {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        options.whitelist_authorities.clear();
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: sam.id,
                asset_to_update: asset,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    };
    disable(&mut fixture, usd);
    borrow(&mut fixture, sam.id, usd_object.amount(5000), back_object.amount(10000));
    assert!(try_borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000)).is_err());

    disable(&mut fixture, back);
    borrow(&mut fixture, sam.id, usd_object.amount(5000), back_object.amount(10000));
    borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000));

    // Re-enabling USDBIT whitelisting blocks dan again.
    let object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let mut options = object.options.clone();
    options.whitelist_authorities.insert(sam.id);
    fixture
        .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
            issuer: sam.id,
            asset_to_update: usd,
            new_options: options,
            ..AssetUpdateOperation::default()
        }))
        .unwrap();
    borrow(&mut fixture, sam.id, usd_object.amount(5000), back_object.amount(10000));
    assert!(try_borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000)).is_err());

    fixture.generate_block();
}

/// `operation_tests/asset_settle_operation_asset_auth_test`: the asset
/// authorization checks of issue 973 for forced settlement.
#[test]
fn asset_settle_operation_asset_auth_test() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_973_time;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        borrow, create_uia, force_settle, publish_feed, update_feed_producers,
        upgrade_to_lifetime_member,
    };

    let mut fixture =
        DatabaseFixture::for_test("asset_settle_operation_asset_auth_test", "operation_tests");
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork_core_973_time().sec_since_epoch() - 86400),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, dan, sam);

    let flags = IssuerPermissions::WHITE_LIST | IssuerPermissions::CHARGE_MARKET_FEE;
    let back = create_uia(&mut fixture, "BACK", sam.id, flags).unwrap();
    let usd = fixture
        .create_bitasset("USDBIT", sam.id, 10, flags, 3, back, Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.issue_uia(dan.id, Asset::new(10_000_000, back)).unwrap();
    fixture.issue_uia(sam.id, Asset::new(10_000_000, back)).unwrap();
    update_feed_producers(&mut fixture, usd, &[sam.id]);

    let back_object = fixture.db.get::<AssetObject>(back.to_object_id()).unwrap().clone();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let mut feed = PriceFeed::default();
    feed.core_exchange_rate = Price::new(usd_object.amount(100), Asset::new(100, AssetId::default()));
    feed.settlement_price = Price::new(usd_object.amount(100), back_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000));
    fixture.transfer(dan.id, sam.id, usd_object.amount(2000)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 3000);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 2000);

    // Whitelisting, managed by sam.
    let update_options = |fixture: &mut DatabaseFixture, asset: AssetId, whitelist: bool| {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        if whitelist {
            options.whitelist_authorities.insert(sam.id);
        } else {
            options.whitelist_authorities.clear();
        }
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: sam.id,
                asset_to_update: asset,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    };
    update_options(&mut fixture, usd, true);
    update_options(&mut fixture, back, true);
    upgrade_to_lifetime_member(&mut fixture, sam.id);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: sam.id,
            account_to_list: sam.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();

    // Before the hardfork, dan may force-settle.
    force_settle(&mut fixture, dan.id, usd_object.amount(100)).unwrap();
    force_settle(&mut fixture, sam.id, usd_object.amount(100)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 2900);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 1900);

    fixture
        .generate_blocks_until(hardfork_core_973_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    // After it, only the whitelisted account may.
    assert!(force_settle(&mut fixture, dan.id, usd_object.amount(100)).is_err());
    force_settle(&mut fixture, sam.id, usd_object.amount(100)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 2900);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 1800);

    // Disabling USDBIT's whitelist keeps BACK's.
    update_options(&mut fixture, usd, false);
    assert!(force_settle(&mut fixture, dan.id, usd_object.amount(100)).is_err());
    force_settle(&mut fixture, sam.id, usd_object.amount(100)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 2900);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 1700);

    // Disabling BACK's lets both.
    update_options(&mut fixture, back, false);
    force_settle(&mut fixture, dan.id, usd_object.amount(100)).unwrap();
    force_settle(&mut fixture, sam.id, usd_object.amount(100)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 2800);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 1600);

    // Re-enabling USDBIT's blocks dan again.
    update_options(&mut fixture, usd, true);
    assert!(force_settle(&mut fixture, dan.id, usd_object.amount(100)).is_err());
    force_settle(&mut fixture, sam.id, usd_object.amount(100)).unwrap();
    assert_eq!(fixture.db.get_balance(dan.id, usd).unwrap().amount.get(), 2800);
    assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 1500);

    fixture.generate_block();
}


/// `operation_tests/bid_collateral_operation_asset_auth_test`: the asset
/// authorization checks of issue 973 for collateral bids.
#[test]
fn bid_collateral_operation_asset_auth_test() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_973_time;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        bid_collateral, borrow, create_uia, publish_feed, try_bid_collateral,
        update_feed_producers, upgrade_to_lifetime_member,
    };

    let mut fixture =
        DatabaseFixture::for_test("bid_collateral_operation_asset_auth_test", "operation_tests");
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork_core_973_time().sec_since_epoch() - 86400),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, dan, sam);

    let flags = IssuerPermissions::WHITE_LIST | IssuerPermissions::CHARGE_MARKET_FEE;
    let back = create_uia(&mut fixture, "BACK", sam.id, flags).unwrap();
    let usd = fixture
        .create_bitasset("USDBIT", sam.id, 10, flags, 3, back, Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.issue_uia(dan.id, Asset::new(10_000_000, back)).unwrap();
    fixture.issue_uia(sam.id, Asset::new(10_000_000, back)).unwrap();
    update_feed_producers(&mut fixture, usd, &[sam.id]);

    let back_object = fixture.db.get::<AssetObject>(back.to_object_id()).unwrap().clone();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let mut feed = PriceFeed::default();
    feed.core_exchange_rate = Price::new(usd_object.amount(100), Asset::new(100, AssetId::default()));
    feed.settlement_price = Price::new(usd_object.amount(100), back_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    borrow(&mut fixture, dan.id, usd_object.amount(5000), back_object.amount(10000));

    let update_options = |fixture: &mut DatabaseFixture, asset: AssetId, whitelist: bool| {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        if whitelist {
            options.whitelist_authorities.insert(sam.id);
        } else {
            options.whitelist_authorities.clear();
        }
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: sam.id,
                asset_to_update: asset,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    };
    update_options(&mut fixture, usd, true);
    update_options(&mut fixture, back, true);
    upgrade_to_lifetime_member(&mut fixture, sam.id);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: sam.id,
            account_to_list: sam.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();

    // Trigger a black swan event, globally settling USDBIT.
    feed.settlement_price = Price::new(usd_object.amount(10), back_object.amount(100));
    publish_feed(&mut fixture, usd, sam.id, &feed, None);
    let bitasset_id = fixture
        .db
        .get::<AssetObject>(usd.to_object_id())
        .unwrap()
        .bitasset_data_id
        .unwrap();
    assert!(fixture
        .db
        .get::<chain_core::asset::AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .is_globally_settled());

    // Before the hardfork, dan may bid.
    bid_collateral(&mut fixture, dan.id, Asset::new(1, back), usd_object.amount(100));
    bid_collateral(&mut fixture, sam.id, Asset::new(1, back), usd_object.amount(100));

    fixture
        .generate_blocks_until(hardfork_core_973_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    publish_feed(&mut fixture, usd, sam.id, &feed, None);

    // After it, only the whitelisted account may.
    assert!(try_bid_collateral(&mut fixture, dan.id, Asset::new(2, back), usd_object.amount(200)).is_err());
    bid_collateral(&mut fixture, sam.id, Asset::new(2, back), usd_object.amount(200));

    // Disabling USDBIT's whitelist keeps BACK's.
    update_options(&mut fixture, usd, false);
    assert!(try_bid_collateral(&mut fixture, dan.id, Asset::new(3, back), usd_object.amount(300)).is_err());
    bid_collateral(&mut fixture, sam.id, Asset::new(3, back), usd_object.amount(300));

    // Disabling BACK's lets both.
    update_options(&mut fixture, back, false);
    bid_collateral(&mut fixture, dan.id, Asset::new(4, back), usd_object.amount(400));
    bid_collateral(&mut fixture, sam.id, Asset::new(4, back), usd_object.amount(400));

    // Re-enabling USDBIT's blocks dan again.
    update_options(&mut fixture, usd, true);
    assert!(try_bid_collateral(&mut fixture, dan.id, Asset::new(5, back), usd_object.amount(500)).is_err());
    bid_collateral(&mut fixture, sam.id, Asset::new(5, back), usd_object.amount(500));

    fixture.generate_block();
}

/// `operation_tests/more_call_order_update_test_after_hardfork_bsip77_when_icr_not_set`.
#[test]
fn more_call_order_update_test_after_hardfork_bsip77_when_icr_not_set() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, create_sell_order, publish_feed, try_borrow, try_cover,
        update_feed_producers,
    };

    let mut fixture =
        DatabaseFixture::for_test("more_call_order_update_test_after_hardfork_bsip77_when_icr_not_set", "operation_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam, alice, bob);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();

    for who in [dan.id, sam.id, alice.id, bob.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 1.75x collateral at 1:1 is not enough.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // Alice borrows with 4x collateral.
    assert!(borrow(&mut fixture, alice.id, bitusd_object.amount(100000), core_object.amount(400000)).is_some());
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Alice sells USD at 1.05.
    let alice_sell = create_sell_order(
        &mut fixture,
        alice.id,
        bitusd_object.amount(1000),
        core_object.amount(1050),
        maximum_time(),
        Price::unit_price(core),
    )
    .unwrap();
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000);

    // Bob may not borrow too much.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000), core_object.amount(17500)).is_err());

    // A smaller borrow at 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(100), core_object.amount(175)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105);

    // Bob borrows at 2x now that there is a valid order.
    let bob_call = borrow(&mut fixture, bob.id, bitusd_object.amount(100), Asset::new(200, core)).unwrap();
    let bob_call_id = bob_call.base.id;
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 200);

    // Too much more at 1.75x is not allowed.
    assert!(try_borrow(&mut fixture, bob.id, bitusd_object.amount(10000 - 100), core_object.amount(17500 - 200)).is_err());

    // Reducing the collateral to 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, bitusd_object.amount(0), Asset::new(175 - 200, core)).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, core), 10_000_000 - 105 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, core), 10_000_000 - 400_000 + 105 + 105);
    assert!(fixture
        .db
        .find::<chain_core::market::CallOrderObject>(bob_call_id)
        .unwrap()
        .is_none());

    // Alice cancels her order.
    let alice_order = fixture
        .db
        .get::<chain_core::market::LimitOrderObject>(alice_sell)
        .unwrap()
        .clone();
    fixture.cancel_limit_order(&alice_order).unwrap();

    // Dan borrows at 2x.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // The feed moves dan into margin-call territory.
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(180));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    for (debt, collateral) in [(2500, 5000), (2500, 5001)] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    for (debt, collateral) in [(2500, 5000), (2500, 4999)] {
        assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(debt), Asset::new(collateral, core)).is_err());
    }
    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(4999, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 4999);
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_err());
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 4999 - 1);
    for collateral in [5002, 5003] {
        assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(collateral, core)).is_err());
    }
}

/// `operation_tests/old_call_order_update_test_after_hardfork_bsip77_when_icr_not_set`.
#[test]
fn old_call_order_update_test_after_hardfork_bsip77_when_icr_not_set() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{
        borrow, cover, publish_feed, try_borrow, try_cover, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("old_call_order_update_test_after_hardfork_bsip77_when_icr_not_set", "operation_tests");
    fixture
        .generate_blocks_until(
            chain_core::hardfork::hardfork_bsip_77_time(),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    let bitusd_object = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let core = AssetId::default();
    for who in [dan.id, sam.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(bitusd_object.amount(100), core_object.amount(100));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // 2x collateral at 1:1.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Cover 2500 USD, free 5000 core.
    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000 + 5000);

    // Covering the full amount without collateral fails.
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(0, core)).is_err());

    cover(&mut fixture, dan.id, bitusd_object.amount(2500), Asset::new(5000, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 0);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000);

    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 10000);

    // Just increasing collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(10000, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Just decreasing debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core));
    assert_eq!(balance(&fixture, dan.id, bitusd), 4000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // Increasing debt without collateral.
    assert!(borrow(&mut fixture, dan.id, bitusd_object.amount(1000), Asset::new(0, core)).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, core), 10_000_000 - 20000);

    // A lot more debt without collateral: a black swan.
    assert!(try_borrow(&mut fixture, dan.id, bitusd_object.amount(80000), Asset::new(0, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000 - 1, core)).is_err());
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(20000, core)).is_err());

    assert!(borrow(&mut fixture, sam.id, bitusd_object.amount(1000), Asset::new(10000, core)).is_some());
    fixture
        .transfer(sam.id, dan.id, bitusd_object.amount(1000))
        .unwrap();

    // More collateral than available.
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(4000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 20100, 30000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(5000), Asset::new(collateral, core)).is_err());
    }
    // More debt than required.
    for collateral in [15000, 20000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }
    for collateral in [20001, 40000] {
        assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(6000), Asset::new(collateral, core)).is_err());
    }

    // Reduce collateral without paying debt.
    cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(1000, core));
    assert!(try_cover(&mut fixture, dan.id, bitusd_object.amount(0), Asset::new(0, core)).is_err());
}

/// `operation_tests/vesting_balance_create_asset_auth_test`: the whitelist
/// checks of vesting balance creation (issue 972 / hardfork 973).
#[test]
fn vesting_balance_create_asset_auth_test() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_973_time;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, VestingBalanceCreateOperation, VestingPolicyInitializer,
    };
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::upgrade_to_lifetime_member;

    let mut fixture =
        DatabaseFixture::for_test("vesting_balance_create_asset_auth_test", "operation_tests");
    let (test_id, _creator) = create_uiatest(&mut fixture);
    fixture.generate_block();
    actors!(fixture, alice, bob, cindy);
    let typed_id = AssetId::from_object_id(test_id).unwrap();
    let test_asset = fixture.db.get::<AssetObject>(test_id).unwrap().clone();

    fixture.issue_uia(alice.id, test_asset.amount(10000)).unwrap();
    fixture.issue_uia(bob.id, test_asset.amount(10000)).unwrap();

    let policy = VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
        start_claim: TimePointSec::default(),
        vesting_seconds: 60 * 60 * 24,
    });
    let op = VestingBalanceCreateOperation {
        creator: alice.id,
        owner: alice.id,
        amount: test_asset.amount(100),
        policy,
        ..VestingBalanceCreateOperation::default()
    };
    let op2 = VestingBalanceCreateOperation {
        owner: bob.id,
        ..op.clone()
    };
    let op3 = VestingBalanceCreateOperation {
        creator: bob.id,
        ..op.clone()
    };
    let op4 = VestingBalanceCreateOperation {
        creator: bob.id,
        owner: bob.id,
        ..op.clone()
    };

    // Success while no whitelist is configured.
    for operation in [&op, &op2, &op3, &op4] {
        fixture.trx.operations = vec![Operation::VestingBalanceCreate(operation.clone())];
        fixture.set_expiration();
        fixture.push_transaction().unwrap();
    }
    fixture.generate_block();

    // Whitelisting, managed by bob.
    let mut options = test_asset.options.clone();
    options.flags = IssuerPermissions::WHITE_LIST | IssuerPermissions::CHARGE_MARKET_FEE;
    fixture
        .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
            issuer: test_asset.issuer,
            asset_to_update: typed_id,
            new_options: options.clone(),
            ..AssetUpdateOperation::default()
        }))
        .unwrap();
    options.whitelist_authorities.insert(bob.id);
    fixture
        .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
            issuer: test_asset.issuer,
            asset_to_update: typed_id,
            new_options: options,
            ..AssetUpdateOperation::default()
        }))
        .unwrap();
    upgrade_to_lifetime_member(&mut fixture, bob.id);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: bob.id,
            account_to_list: bob.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();
    fixture.generate_block();

    // Issue 972: before the hardfork the whitelist is ignored.
    fixture.trx.operations = vec![&op, &op2, &op3, &op4]
        .into_iter()
        .map(|operation| Operation::VestingBalanceCreate(operation.clone()))
        .collect();
    fixture.set_expiration();
    fixture.push_transaction().unwrap();

    fixture
        .generate_blocks_until(hardfork_core_973_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    // Now the asset authorization applies: alice may not create balances for
    // herself or for bob, and bob may not for alice.
    for operation in [&op, &op2, &op3] {
        fixture.trx.operations = vec![Operation::VestingBalanceCreate(operation.clone())];
        assert!(fixture.push_transaction().is_err());
    }
    // Bob can still create one for himself.
    fixture.trx.operations = vec![Operation::VestingBalanceCreate(op4.clone())];
    fixture.push_transaction().unwrap();

    // Whitelisting alice makes all four succeed again.
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: bob.id,
            account_to_list: alice.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();
    fixture.trx.operations = vec![&op, &op2, &op3, &op4]
        .into_iter()
        .map(|operation| Operation::VestingBalanceCreate(operation.clone()))
        .collect();
    fixture.set_expiration();
    fixture.push_transaction().unwrap();

    // Alice still cannot create one for cindy.
    let op5 = VestingBalanceCreateOperation {
        owner: cindy.id,
        ..op
    };
    fixture.trx.operations = vec![Operation::VestingBalanceCreate(op5)];
    assert!(fixture.push_transaction().is_err());

    fixture.generate_block();
}

/// Part of `operation_tests/bsip77_hardfork_time_and_param_valid_range_test`:
/// the valid range of the initial collateral ratio. The hardfork-time checks
/// (ICR rejected before BSIP-77) are still to port.
#[test]
fn bsip77_icr_valid_range() {
    use protocol::asset::asset_ops::BitassetOptions;

    let mut options = BitassetOptions::default();
    for invalid in [0u16, 1, 1000, 32001] {
        options.extensions.value.initial_collateral_ratio = Some(invalid);
        assert!(options.validate().is_err(), "{invalid} should be invalid");
    }
    for valid in [1001u16, 1750, 32000] {
        options.extensions.value.initial_collateral_ratio = Some(valid);
        assert!(options.validate().is_ok(), "{valid} should be valid");
    }
    options.extensions.value.initial_collateral_ratio = None;
    assert!(options.validate().is_ok());
}

/// `operation_tests/limit_order_update_asset_authorization_test`: the
/// whitelist, blacklist and market restrictions of an order update.
#[test]
fn limit_order_update_asset_authorization_test() {
    use chain_core::asset::AssetObject;
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, create_uia, upgrade_to_lifetime_member};

    let mut fixture =
        DatabaseFixture::for_test("limit_order_update_asset_authorization_test", "operation_tests");
    fixture
        .generate_blocks_until(
            TimePointSec::new(chain_core::hardfork::hardfork_core_1604_time().sec_since_epoch() + 10),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, nathan, dan, whitey, blacky);

    let munee = create_uia(&mut fixture, "MUNEE", dan.id, IssuerPermissions::WHITE_LIST).unwrap();
    let noomo = create_uia(&mut fixture, "NOOMO", dan.id, IssuerPermissions::WHITE_LIST).unwrap();
    let munee_object = fixture.db.get::<AssetObject>(munee.to_object_id()).unwrap().clone();
    let noomo_object = fixture.db.get::<AssetObject>(noomo.to_object_id()).unwrap().clone();
    fixture.issue_uia(nathan.id, munee_object.amount(100)).unwrap();
    fixture.issue_uia(nathan.id, noomo_object.amount(100)).unwrap();

    let expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let sell_price = Price::new(munee_object.amount(50), noomo_object.amount(60));
    let order_id = create_sell_order(
        &mut fixture,
        nathan.id,
        munee_object.amount(50),
        noomo_object.amount(60),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let typed = LimitOrderId::from_object_id(order_id).unwrap();

    let check_order = |fixture: &DatabaseFixture, expected: i64| {
        let order = fixture.db.get::<LimitOrderObject>(order_id).unwrap();
        assert_eq!(order.for_sale, expected);
        assert_eq!(order.sell_price, sell_price);
        assert_eq!(order.expiration.sec_since_epoch(), expiration.sec_since_epoch());
    };
    check_order(&fixture, 50);

    // The order can be updated.
    fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .unwrap();
    check_order(&fixture, 49);

    let update_asset = |fixture: &mut DatabaseFixture, asset: AssetId, change: &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions)| {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        change(&mut options);
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: object.issuer,
                asset_to_update: asset,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    };
    let whitelist = |fixture: &mut DatabaseFixture, account: AccountId, listing: AccountListing| {
        fixture
            .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
                authorizing_account: whitey.id,
                account_to_list: account,
                new_listing: listing as u8,
                ..AccountWhitelistOperation::default()
            }))
            .unwrap();
    };

    // Whitelist: managed by whitey.
    update_asset(&mut fixture, munee, &|options| {
        options.whitelist_authorities.insert(whitey.id);
    });
    upgrade_to_lifetime_member(&mut fixture, whitey.id);
    whitelist(&mut fixture, dan.id, AccountListing::WhiteListed);
    assert!(fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .is_err());
    check_order(&fixture, 49);
    whitelist(&mut fixture, nathan.id, AccountListing::WhiteListed);
    fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .unwrap();
    check_order(&fixture, 48);

    // Blacklist: managed by blacky.
    update_asset(&mut fixture, noomo, &|options| {
        options.blacklist_authorities.insert(blacky.id);
    });
    upgrade_to_lifetime_member(&mut fixture, blacky.id);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: blacky.id,
            account_to_list: nathan.id,
            new_listing: AccountListing::BlackListed as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();
    assert!(fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .is_err());
    check_order(&fixture, 48);
    fixture
        .push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
            authorizing_account: blacky.id,
            account_to_list: nathan.id,
            new_listing: AccountListing::NoListing as u8,
            ..AccountWhitelistOperation::default()
        }))
        .unwrap();
    fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .unwrap();
    check_order(&fixture, 47);

    // Market whitelist on MUNEE.
    update_asset(&mut fixture, munee, &|options| {
        options.whitelist_markets.insert(AssetId::default());
    });
    assert!(fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .is_err());
    check_order(&fixture, 47);
    update_asset(&mut fixture, munee, &|options| {
        options.whitelist_markets.insert(noomo);
    });
    fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .unwrap();
    check_order(&fixture, 46);

    // Market blacklist on MUNEE.
    update_asset(&mut fixture, munee, &|options| {
        options.whitelist_markets.clear();
        options.blacklist_markets.insert(noomo);
    });
    assert!(fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .is_err());
    check_order(&fixture, 46);
    update_asset(&mut fixture, munee, &|options| {
        options.blacklist_markets.remove(&noomo);
    });
    fixture
        .update_limit_order(typed, None, Some(Asset::new(-1, munee)), None)
        .unwrap();
    check_order(&fixture, 45);

    fixture.generate_block();
}


/// `operation_tests/witness_pay_test`: witness pay comes from the reserve
/// fund through the witness budget.
#[test]
fn witness_pay_test() {
    use chain_core::asset::AssetObject;
    use chain_core::governance::WitnessObject;
    use chain_core::helpers::TimePointSec;
    use chain_core::vesting::VestingBalanceObject;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::auth::account::{AccountUpgradeFeeParams, AccountUpgradeOperation};
    use protocol::core::operations::Operation;
    use chain_core::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::types::config::{CORE_ASSET_CYCLE_RATE, CORE_ASSET_CYCLE_RATE_BITS};
    use protocol::types::ids::{AccountId, AssetId};

    let mut fixture = DatabaseFixture::for_test("witness_pay_test", "operation_tests");
    let prec = Asset::scaled_precision(
        fixture
            .db
            .get::<AssetObject>(AssetId::default().to_object_id())
            .unwrap()
            .precision,
    )
    .unwrap()
    .get();

    // The first block has an immediate maintenance interval.
    fixture.generate_block();
    let key = fixture.init_account_pub_key.clone();
    let nathan = fixture.create_account("nathan", key).unwrap();
    fixture
        .transfer(AccountId::default(), nathan, Asset::new(20000 * prec, AssetId::default()))
        .unwrap();
    let init3 = parity_vectors::genesis::account_by_name(&fixture.db, "init3").unwrap();
    fixture
        .transfer(AccountId::default(), init3, Asset::new(20 * prec, AssetId::default()))
        .unwrap();
    fixture.generate_block();

    let last_witness_vbo_balance = |fixture: &DatabaseFixture| -> i64 {
        let block = fixture
            .db
            .fetch_block_by_number(fixture.db.head_block_num())
            .unwrap();
        let witness = fixture
            .db
            .get::<WitnessObject>(block.header.header.witness.to_object_id())
            .unwrap();
        match witness.pay_vb {
            Some(id) => fixture
                .db
                .get::<VestingBalanceObject>(id.to_object_id())
                .unwrap()
                .balance
                .amount
                .get(),
            None => 0,
        }
    };

    let block_interval = u64::from(fixture.db.get_global_properties().parameters.block_interval);
    fixture.enable_fees().unwrap();
    let lifetime = fixture
        .db
        .current_fee_schedule()
        .get::<AccountUpgradeFeeParams>()
        .unwrap()
        .membership_lifetime_fee;
    assert!(lifetime > 0);
    let ref_budget = ((u64::from(lifetime) * u64::from(CORE_ASSET_CYCLE_RATE) * 30
        * block_interval)
        + ((1u64 << CORE_ASSET_CYCLE_RATE_BITS) - 1))
        >> CORE_ASSET_CYCLE_RATE_BITS;
    // The C++ values: change these if ref_budget changes.
    assert_eq!(ref_budget, 594);
    let witness_ppb = ref_budget * 10 / 23 + 1;
    assert_eq!(witness_ppb, 259);
    assert!(witness_ppb * 2 < ref_budget);
    assert!(witness_ppb * 3 > ref_budget);

    let global_id = chain_types::impl_ids::GlobalPropertyId::default().to_object_id();
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |gpo| {
            gpo.parameters.witness_pay_per_block = Safe::new(witness_ppb as i64);
        })
        .unwrap();

    assert_eq!(fixture.db.get_core_dynamic_data().accumulated_fees, 0);

    // Upgrade nathan, signed with the init key.
    let mut uop = AccountUpgradeOperation {
        account_to_upgrade: nathan,
        upgrade_to_lifetime_member: true,
        ..AccountUpgradeOperation::default()
    };
    let fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&Operation::AccountUpgrade(uop.clone()))
        .unwrap();
    uop.fee = protocol::auth::compat::Asset::new(fee.amount.get(), fee.asset_id);
    fixture.trx.operations = vec![Operation::AccountUpgrade(uop)];
    fixture.set_expiration();
    let init_key = fixture.init_account_priv_key.clone();
    fixture.sign(&init_key);
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();
    let pay_fee_time = fixture.db.head_block_time().sec_since_epoch();
    fixture.trx_clear();
    assert_eq!(
        fixture.db.get_balance(nathan, AssetId::default()).unwrap().amount.get(),
        20000 * prec - lifetime as i64
    );

    fixture.generate_block();
    assert_eq!(last_witness_vbo_balance(&fixture), 0);

    let schedule_maint = |fixture: &mut DatabaseFixture| {
        let head = fixture.db.head_block_time().sec_since_epoch();
        let dpo_id = fixture.db.get_dynamic_global_properties().base.id;
        fixture
            .db
            .modify::<DynamicGlobalPropertyObject, _>(dpo_id, |dpo| {
                dpo.next_maintenance_time = TimePointSec::new(head + 1);
            })
            .unwrap();
    };

    while fixture.db.head_block_time().sec_since_epoch() - pay_fee_time < 24 * block_interval as u32 {
        fixture.generate_block();
        assert_eq!(last_witness_vbo_balance(&fixture), 0);
    }
    assert_eq!(
        fixture.db.head_block_time().sec_since_epoch() - pay_fee_time,
        24 * block_interval as u32
    );

    schedule_maint(&mut fixture);
    // The 80% lifetime referral fee went to the committee account, which
    // burned it.
    assert_eq!(
        fixture
            .db
            .get::<AssetObject>(AssetId::default().to_object_id())
            .unwrap()
            .reserved(&fixture.db)
            .unwrap(),
        8000 * prec
    );

    fixture.generate_block();
    assert_eq!(
        fixture
            .db
            .get::<AssetObject>(AssetId::default().to_object_id())
            .unwrap()
            .reserved(&fixture.db)
            .unwrap(),
        999_999_406
    );
    assert_eq!(
        fixture.db.get_dynamic_global_properties().witness_budget,
        ref_budget as i64
    );
    // The first witness is paid from the old budget.
    assert_eq!(last_witness_vbo_balance(&fixture), 0);

    fixture.generate_block();
    assert_eq!(last_witness_vbo_balance(&fixture), witness_ppb as i64);
    assert_eq!(
        fixture.db.get_dynamic_global_properties().witness_budget,
        (ref_budget - witness_ppb) as i64
    );

    fixture.generate_block();
    assert_eq!(last_witness_vbo_balance(&fixture), witness_ppb as i64);
    assert_eq!(
        fixture.db.get_dynamic_global_properties().witness_budget,
        (ref_budget - 2 * witness_ppb) as i64
    );

    fixture.generate_block();
    assert_eq!(
        last_witness_vbo_balance(&fixture),
        (ref_budget - 2 * witness_ppb) as i64
    );
    assert_eq!(fixture.db.get_dynamic_global_properties().witness_budget, 0);

    fixture.generate_block();
    assert_eq!(last_witness_vbo_balance(&fixture), 0);
    assert_eq!(fixture.db.get_dynamic_global_properties().witness_budget, 0);
    assert_eq!(
        fixture
            .db
            .get::<AssetObject>(AssetId::default().to_object_id())
            .unwrap()
            .reserved(&fixture.db)
            .unwrap(),
        999_999_406
    );
}

/// The `set_icr_for_asset` helper that the bsip77 ICR cases need.
#[test]
fn set_icr_for_asset_updates_the_bitasset() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::hardfork::hardfork_bsip_77_time;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};

    use crate::helpers::set_icr_for_asset;

    let mut fixture = DatabaseFixture::for_test("set_icr_for_asset", "operation_tests");
    actors!(fixture, sam);
    let bitusd = crate::helpers::create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    fixture
        .generate_blocks_until(hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    set_icr_for_asset(&mut fixture, bitusd, Some(1750));
    let bitasset_id = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap()
        .bitasset_data_id
        .unwrap();
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(bitasset.options.extensions.value.initial_collateral_ratio, Some(1750));

    set_icr_for_asset(&mut fixture, bitusd, None);
    let bitasset = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(bitasset.options.extensions.value.initial_collateral_ratio, None);
}

/// Part of `operation_tests/more_call_order_update_test_after_hardfork_bsip77_when_icr_is_set`:
/// with ICR 1.05 and MCR 1.75, a borrow needs more than 1.75x collateral.
#[test]
fn call_order_update_with_icr_set() {
    use chain_core::hardfork::hardfork_bsip_77_time;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        borrow, cover, create_sell_order, publish_feed, set_icr_for_asset,
        try_borrow, try_cover, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test(
        "more_call_order_update_test_after_hardfork_bsip77_when_icr_is_set",
        "operation_tests",
    );
    fixture
        .generate_blocks_until(hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam, alice, bob);

    // ICR = 1.05.
    let bitusd = fixture
        .create_bitasset(
            "USDBIT",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            Some(1050),
            None,
        )
        .unwrap();
    for who in [dan.id, sam.id, alice.id, bob.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, AssetId::default()))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, AssetId::default()));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    // At or below 1.75x collateral is not allowed.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17499, AssetId::default())).is_err());
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17500, AssetId::default())).is_err());
    // 1.7501x is.
    assert!(borrow(&mut fixture, alice.id, Asset::new(10000, bitusd), Asset::new(17501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 10000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 17501);
    // Update ICR to 1.85.
    set_icr_for_asset(&mut fixture, bitusd, Some(1850));

    // Adding more collateral is allowed.
    assert!(borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(18000 - 17501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 10000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18000);

    // Reducing collateral is not allowed if CR <= 1.85 and not margin called.
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Borrowing using 1.8502x collateral is allowed.
    assert!(borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(18502 - 18000, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18502);

    // Reducing collateral to > 1.85x is allowed.
    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default()));
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18501);

    // ... but not to <= 1.85x.
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Borrowing with 4x collateral.
    assert!(borrow(&mut fixture, alice.id, Asset::new(100000 - 10000, bitusd), Asset::new(400000 - 18501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 100000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 400000);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // Alice sells USD at 1.05.
    let expiration = chain_core::helpers::TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let alice_sell = create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(1000, bitusd),
        Asset::new(1050, AssetId::default()),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000);

    // Bob may not borrow too much at 1.75x.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17500, AssetId::default())).is_err());
    // A smaller borrow is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, Asset::new(100, bitusd), Asset::new(175, AssetId::default())).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000 + 105);

    // A 2x borrow now that there is a valid order.
    let bob_call = borrow(&mut fixture, bob.id, Asset::new(100, bitusd), Asset::new(200, AssetId::default())).unwrap();
    let bob_call_id = bob_call.base.id;
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105 - 200);

    // Too much more at 1.75x is rejected.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000 - 100, bitusd), Asset::new(17500 - 200, AssetId::default())).is_err());

    // Reducing collateral to 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, Asset::new(0, bitusd), Asset::new(175 - 200, AssetId::default())).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000 + 105 + 105);
    assert!(fixture.db.find::<chain_core::market::CallOrderObject>(bob_call_id).unwrap().is_none());

    // Alice cancels her sell order.
    let order = fixture.db.get::<chain_core::market::LimitOrderObject>(alice_sell).unwrap().clone();
    fixture.cancel_limit_order(&order).unwrap();

    // Dan borrows at 2x now that there is a valid order.
    assert!(borrow(&mut fixture, dan.id, Asset::new(5000, bitusd), Asset::new(10000, AssetId::default())).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000);

    // The feed moves Dan into margin-call territory.
    feed.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(180, AssetId::default()));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, None);

    for (debt, collateral) in [(2500, 5000), (2500, 5001)] {
        assert!(try_cover(&mut fixture, dan.id, Asset::new(debt, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }
    for (debt, collateral) in [(2500, 5000), (2500, 4999)] {
        assert!(try_borrow(&mut fixture, dan.id, Asset::new(debt, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }
    cover(&mut fixture, dan.id, Asset::new(2500, bitusd), Asset::new(4999, AssetId::default()));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000 + 4999);
    assert!(try_cover(&mut fixture, dan.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());
    assert!(borrow(&mut fixture, dan.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000 + 4999 - 1);
    for collateral in [5002, 5003] {
        assert!(try_borrow(&mut fixture, dan.id, Asset::new(2500, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }

    // Alice's call order, CR = 4.0 / 1.8.
    let alice_call = borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).unwrap();
    let alice_call_id = alice_call.base.id;
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 400000 + 1);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);

    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(67000, AssetId::default()));
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 333001);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Updating the ICR to 1.84 lets one more satoshi go.
    set_icr_for_asset(&mut fixture, bitusd, Some(1840));
    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default()));
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 333000);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);

    fixture.generate_block();

}


/// The feed-publication path stores the feed's ICR and refreshes the bitasset's
/// cached collateralization (the suspected break in `_when_icr_is_fed`).
#[test]
fn a_published_feed_icr_updates_the_bitasset() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::ids::AssetId;

    use crate::helpers::{create_bitasset_default, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("a_published_feed_icr", "operation_tests");
    actors!(fixture, sam);
    fixture
        .generate_blocks_until(
            chain_core::hardfork::hardfork_bsip_77_time(),
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", sam.id);
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, AssetId::default()));
    feed.maintenance_collateral_ratio = 1750;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, Some(1850));

    let bitasset_id = fixture
        .db
        .get::<AssetObject>(bitusd.to_object_id())
        .unwrap()
        .bitasset_data_id
        .unwrap();
    let data = fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .clone();
    assert_eq!(data.feeds.get(&sam.id).unwrap().1.initial_collateral_ratio, 1850);
    assert_eq!(
        data.current_initial_collateralization,
        data.median_feed.get_initial_collateralization().unwrap()
    );
    assert!(
        data.current_initial_collateralization > data.current_maintenance_collateralization
    );
}



/// `operation_tests/bsip77_hardfork_time_and_param_valid_range_test`: the
/// ICR parameter range, checked on direct operations and on proposals, before
/// and after the BSIP-77 hardfork.
#[test]
fn bsip77_icr_hardfork() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::hardfork::{hardfork_bsip_77_time, hardfork_core_583_time};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::core::operations::Operation;
    use protocol::types::config::{MAX_SHARE_SUPPLY, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{try_propose, try_set_icr_for_asset};

    let mut fixture = DatabaseFixture::for_test("bsip77_icr_hardfork", "operation_tests");
    actors!(fixture, sam);
    let create = |fixture: &mut DatabaseFixture, name: &str, market_fee: u16, icr: Option<u16>| {
        fixture.create_bitasset(
            name,
            sam.id,
            market_fee,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            icr,
            None,
        )
    };

    // Before the hardfork every ICR is rejected, even in the valid range.
    fixture
        .generate_blocks_until(hardfork_core_583_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let all_icrs = [Some(0u16), Some(1), Some(1000), Some(1001), Some(1750), Some(32000), Some(32001)];
    for icr in all_icrs {
        assert!(create(&mut fixture, "USDBIT", 100, icr).is_err(), "{icr:?}");
    }
    let usd = create(&mut fixture, "USDBIT", 100, None).unwrap();
    let update_op = |fixture: &DatabaseFixture, icr: Option<u16>| {
        let asset = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
        let bitasset = fixture
            .db
            .get::<AssetBitassetDataObject>(asset.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .clone();
        let mut options = bitasset.options.clone();
        options.extensions.value.initial_collateral_ratio = icr;
        protocol::asset::asset_ops::AssetUpdateBitassetOperation {
            issuer: asset.issuer,
            asset_to_update: usd,
            new_options: options,
            ..protocol::asset::asset_ops::AssetUpdateBitassetOperation::default()
        }
    };
    for icr in all_icrs {
        assert!(try_set_icr_for_asset(&mut fixture, usd, icr).is_err(), "{icr:?}");
    }
    for icr in all_icrs {
        let op = update_op(&fixture, icr);
        assert!(
            try_propose(&mut fixture, Operation::AssetUpdateBitasset(op), TEMP_ACCOUNT).is_err(),
            "{icr:?}"
        );
    }
    for icr in all_icrs {
        let op = fixture.make_bitasset(
            "USDBITA",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            icr,
            None,
        );
        assert!(
            try_propose(&mut fixture, Operation::AssetCreate(op), TEMP_ACCOUNT).is_err(),
            "{icr:?}"
        );
    }

    // After the hardfork the range [MCR, MAX_CR] is accepted.
    fixture
        .generate_blocks_until(hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let icr_of = |fixture: &DatabaseFixture, id: AssetId| -> Option<u16> {
        let bitasset_id = fixture
            .db
            .get::<AssetObject>(id.to_object_id())
            .unwrap()
            .bitasset_data_id
            .unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .options
            .extensions
            .value
            .initial_collateral_ratio
    };

    for icr in [Some(0u16), Some(1), Some(1000), Some(32001)] {
        assert!(create(&mut fixture, "USDBITB", 100, icr).is_err(), "{icr:?}");
    }
    // The market fee percent is unrelated to the ICR range.
    for market_fee in [0u16, 1, 1000, 32001] {
        assert!(create(&mut fixture, "USDBITB", market_fee, Some(0)).is_err(), "{market_fee}");
    }
    let usdc = create(&mut fixture, "USDBITC", 100, Some(1001)).unwrap();
    let usdd = create(&mut fixture, "USDBITD", 100, Some(1750)).unwrap();
    let usde = create(&mut fixture, "USDBITE", 100, Some(32000)).unwrap();
    let usdf = create(&mut fixture, "USDBITF", 100, None).unwrap();
    assert_eq!(icr_of(&fixture, usdc), Some(1001));
    assert_eq!(icr_of(&fixture, usdd), Some(1750));
    assert_eq!(icr_of(&fixture, usde), Some(32000));
    assert_eq!(icr_of(&fixture, usdf), None);

    for icr in [Some(0u16), Some(1), Some(1000), Some(32001)] {
        assert!(try_set_icr_for_asset(&mut fixture, usd, icr).is_err(), "{icr:?}");
    }
    for icr in [Some(1001u16), Some(1750), Some(32000)] {
        try_set_icr_for_asset(&mut fixture, usd, icr).unwrap();
        assert_eq!(icr_of(&fixture, usd), icr);
    }
    try_set_icr_for_asset(&mut fixture, usd, None).unwrap();
    assert_eq!(icr_of(&fixture, usd), None);

    // Proposals carrying the same operations are validated too.
    for icr in [Some(0u16), Some(1), Some(1000), Some(32001)] {
        let op = fixture.make_bitasset(
            "USDBITG",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            icr,
            None,
        );
        assert!(
            try_propose(&mut fixture, Operation::AssetCreate(op), TEMP_ACCOUNT).is_err(),
            "{icr:?}"
        );
    }
    for icr in [Some(1001u16), Some(1750), Some(32000), None] {
        let op = fixture.make_bitasset(
            "USDBITG",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            icr,
            None,
        );
        try_propose(&mut fixture, Operation::AssetCreate(op), TEMP_ACCOUNT).unwrap();
    }
    for icr in [Some(0u16), Some(1), Some(1000), Some(32001)] {
        let op = update_op(&fixture, icr);
        assert!(
            try_propose(&mut fixture, Operation::AssetUpdateBitasset(op), TEMP_ACCOUNT).is_err(),
            "{icr:?}"
        );
    }
    for icr in [Some(1001u16), Some(1750), Some(32000), None] {
        let op = update_op(&fixture, icr);
        try_propose(&mut fixture, Operation::AssetUpdateBitasset(op), TEMP_ACCOUNT).unwrap();
    }
    fixture.generate_block();
}

/// Part of `operation_tests/vesting_balance_withdraw_test`: the withdrawal
/// math of a CDD policy, including the asset-mismatch rejection.
#[test]
fn vesting_balance_withdraw_test() {
    use chain_core::helpers::TimePointSec;
    use chain_core::vesting::{VestingBalanceObject, VestingPolicy};
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::{actors, require_throw_with_value};
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, VestingBalanceCreateOperation,
        VestingBalanceWithdrawOperation, VestingPolicyInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId, VestingBalanceId};

    let mut fixture =
        DatabaseFixture::for_test("vesting_balance_withdraw_test", "operation_tests");
    let (test_id, _creator) = create_uiatest(&mut fixture);
    fixture.generate_block();
    actors!(fixture, alice);
    let test_object = fixture
        .db
        .get::<chain_core::asset::AssetObject>(test_id)
        .unwrap()
        .clone();

    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1_000_000, AssetId::default()))
        .unwrap();

    let spin_vbo_clock = |fixture: &mut DatabaseFixture, vbo_id, seconds: u32| {
        fixture
            .db
            .modify::<VestingBalanceObject, _>(vbo_id, |vbo| {
                if let VestingPolicy::Cdd(policy) = &mut vbo.policy {
                    let now = policy.coin_seconds_earned_last_update.sec_since_epoch();
                    policy.coin_seconds_earned_last_update = TimePointSec::new(now - seconds);
                }
            })
            .unwrap();
    };

    let create_op = VestingBalanceCreateOperation {
        creator: alice.id,
        owner: alice.id,
        amount: Asset::new(10000, AssetId::default()),
        policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
            start_claim: TimePointSec::default(),
            vesting_seconds: 1000,
        }),
        ..VestingBalanceCreateOperation::default()
    };
    let result = fixture
        .push_operation(Operation::VestingBalanceCreate(create_op))
        .unwrap();
    let vbo = match result {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        other => panic!("expected an object id, got {other:?}"),
    };
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_000);

    let mut op = VestingBalanceWithdrawOperation {
        vesting_balance: VestingBalanceId::from_object_id(vbo).unwrap(),
        owner: alice.id,
        amount: Asset::new(1, AssetId::default()),
        ..VestingBalanceWithdrawOperation::default()
    };
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];

    // Nothing is available yet.
    require_throw_with_value!(fixture, op, amount, Asset::new(1, AssetId::default()), Operation::VestingBalanceWithdraw);

    // After one second, 1/1000 is available, but not 11.
    spin_vbo_clock(&mut fixture, vbo, 1);
    require_throw_with_value!(fixture, op, amount, Asset::new(11, AssetId::default()), Operation::VestingBalanceWithdraw);

    // A different asset is rejected (it used to abort the process).
    require_throw_with_value!(fixture, op, amount, test_object.amount(1), Operation::VestingBalanceWithdraw);

    // Withdraw the maximum, 10.
    op.amount = Asset::new(10, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_010);
    let create_vbo = |fixture: &mut DatabaseFixture, owner: AccountId, amount: Asset, vesting_seconds: u32, elapsed: u32| {
        let op = VestingBalanceCreateOperation {
            creator: owner,
            owner,
            amount,
            policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
                start_claim: TimePointSec::default(),
                vesting_seconds,
            }),
            ..VestingBalanceCreateOperation::default()
        };
        let result = fixture.push_operation(Operation::VestingBalanceCreate(op)).unwrap();
        let id = match result {
            protocol::core::base::OperationResult::ObjectId(id) => id,
            other => panic!("expected an object id, got {other:?}"),
        };
        if elapsed > 0 {
            spin_vbo_clock(fixture, id, elapsed);
        }
        id
    };

    let top_up = |fixture: &mut DatabaseFixture| {
        let balance = fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get();
        fixture
            .transfer(AccountId::default(), alice.id, Asset::new(1_000_000 - balance, AssetId::default()))
            .unwrap();
        assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 1_000_000);
    };
    top_up(&mut fixture);

    // After 999 seconds, 9990 is available.
    let vbo = create_vbo(&mut fixture, alice.id, Asset::new(10000, AssetId::default()), 1000, 999);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_000);
    op.vesting_balance = protocol::types::ids::VestingBalanceId::from_object_id(vbo).unwrap();
    op.owner = alice.id;
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(9991, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(9990, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 999_990);

    top_up(&mut fixture);
    // After 1000 seconds, the whole balance is available.
    let vbo = create_vbo(&mut fixture, alice.id, Asset::new(10000, AssetId::default()), 1000, 1000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_000);
    op.vesting_balance = protocol::types::ids::VestingBalanceId::from_object_id(vbo).unwrap();
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(10001, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(10000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 1_000_000);

    // Three max installments: 5000 after 500s, 2000 after 400 more, 3000
    // after 1000 more.
    let vbo = create_vbo(&mut fixture, alice.id, Asset::new(10000, AssetId::default()), 1000, 0);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_000);
    op.vesting_balance = protocol::types::ids::VestingBalanceId::from_object_id(vbo).unwrap();
    op.owner = alice.id;

    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(1, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 499);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(5000, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 1);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(5001, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(5000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 995_000);

    spin_vbo_clock(&mut fixture, vbo, 399);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(2000, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 1);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(2001, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(2000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 997_000);

    spin_vbo_clock(&mut fixture, vbo, 999);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(3000, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 1);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(3001, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(3000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 1_000_000);

    // 10,000 coin-seconds per second; after 500s, 5,000,000 cs, and a
    // 2,000 withdrawal leaves 8,000 cs/s, which takes 625 more seconds.
    let vbo = create_vbo(&mut fixture, alice.id, Asset::new(10000, AssetId::default()), 1000, 0);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 990_000);
    op.vesting_balance = protocol::types::ids::VestingBalanceId::from_object_id(vbo).unwrap();
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(1, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 500);
    op.amount = Asset::new(2000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 992_000);

    spin_vbo_clock(&mut fixture, vbo, 624);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(8000, AssetId::default()), Operation::VestingBalanceWithdraw);
    spin_vbo_clock(&mut fixture, vbo, 1);
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op.clone())];
    require_throw_with_value!(fixture, op, amount, Asset::new(8001, AssetId::default()), Operation::VestingBalanceWithdraw);
    op.amount = Asset::new(8000, AssetId::default());
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(op)];
    fixture.push_transaction().unwrap();
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 1_000_000);

}

/// `operation_tests/more_call_order_update_test_after_hardfork_bsip77_when_icr_is_fed`:
/// the same scenario as [`call_order_update_with_icr_set`], but the ICR is
/// delivered through the price feed rather than an asset option update.
#[test]
fn call_order_update_with_icr_fed() {
    use chain_core::hardfork::hardfork_bsip_77_time;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        borrow, cover, create_sell_order, publish_feed, try_borrow, try_cover,
        update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test(
        "more_call_order_update_test_after_hardfork_bsip77_when_icr_is_fed",
        "operation_tests",
    );
    fixture
        .generate_blocks_until(hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, dan, sam, alice, bob);

    // ICR = 1.05.
    let bitusd = fixture
        .create_bitasset(
            "USDBIT",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    for who in [dan.id, sam.id, alice.id, bob.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(10_000_000, AssetId::default()))
            .unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[sam.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, AssetId::default()));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, sam.id, &feed, Some(1050));

    // At or below 1.75x collateral is not allowed.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17499, AssetId::default())).is_err());
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17500, AssetId::default())).is_err());
    // 1.7501x is.
    assert!(borrow(&mut fixture, alice.id, Asset::new(10000, bitusd), Asset::new(17501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 10000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 17501);
    // Update ICR to 1.85.
    publish_feed(&mut fixture, bitusd, sam.id, &feed, Some(1850));

    // Adding more collateral is allowed.
    assert!(borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(18000 - 17501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 10000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18000);

    // Reducing collateral is not allowed if CR <= 1.85 and not margin called.
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Borrowing using 1.8502x collateral is allowed.
    assert!(borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(18502 - 18000, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18502);

    // Reducing collateral to > 1.85x is allowed.
    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default()));
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 18501);

    // ... but not to <= 1.85x.
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Borrowing with 4x collateral.
    assert!(borrow(&mut fixture, alice.id, Asset::new(100000 - 10000, bitusd), Asset::new(400000 - 18501, AssetId::default())).is_some());
    assert_eq!(fixture.db.get_balance(alice.id, bitusd).unwrap().amount.get(), 100000);
    assert_eq!(fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get(), 10_000_000 - 400000);

    let balance = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| {
        fixture.db.get_balance(who, asset).unwrap().amount.get()
    };

    // Alice sells USD at 1.05.
    let expiration = chain_core::helpers::TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    let alice_sell = create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(1000, bitusd),
        Asset::new(1050, AssetId::default()),
        expiration,
        Price::unit_price(AssetId::default()),
    )
    .unwrap();
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000);

    // Bob may not borrow too much at 1.75x.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000, bitusd), Asset::new(17500, AssetId::default())).is_err());
    // A smaller borrow is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, Asset::new(100, bitusd), Asset::new(175, AssetId::default())).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000 + 105);

    // A 2x borrow now that there is a valid order.
    let bob_call = borrow(&mut fixture, bob.id, Asset::new(100, bitusd), Asset::new(200, AssetId::default())).unwrap();
    let bob_call_id = bob_call.base.id;
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105 - 200);

    // Too much more at 1.75x is rejected.
    assert!(try_borrow(&mut fixture, bob.id, Asset::new(10000 - 100, bitusd), Asset::new(17500 - 200, AssetId::default())).is_err());

    // Reducing collateral to 1.75x is allowed and margin called.
    assert!(borrow(&mut fixture, bob.id, Asset::new(0, bitusd), Asset::new(175 - 200, AssetId::default())).is_none());
    assert_eq!(balance(&fixture, bob.id, bitusd), 100 + 100);
    assert_eq!(balance(&fixture, bob.id, AssetId::default()), 10_000_000 - 105 - 105);
    assert_eq!(balance(&fixture, alice.id, bitusd), 100000 - 1000);
    assert_eq!(balance(&fixture, alice.id, AssetId::default()), 10_000_000 - 400_000 + 105 + 105);
    assert!(fixture.db.find::<chain_core::market::CallOrderObject>(bob_call_id).unwrap().is_none());

    // Alice cancels her sell order.
    let order = fixture.db.get::<chain_core::market::LimitOrderObject>(alice_sell).unwrap().clone();
    fixture.cancel_limit_order(&order).unwrap();

    // Dan borrows at 2x now that there is a valid order.
    assert!(borrow(&mut fixture, dan.id, Asset::new(5000, bitusd), Asset::new(10000, AssetId::default())).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 5000);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000);

    // The feed moves Dan into margin-call territory.
    feed.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(180, AssetId::default()));
    publish_feed(&mut fixture, bitusd, sam.id, &feed, Some(1850));

    for (debt, collateral) in [(2500, 5000), (2500, 5001)] {
        assert!(try_cover(&mut fixture, dan.id, Asset::new(debt, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }
    for (debt, collateral) in [(2500, 5000), (2500, 4999)] {
        assert!(try_borrow(&mut fixture, dan.id, Asset::new(debt, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }
    cover(&mut fixture, dan.id, Asset::new(2500, bitusd), Asset::new(4999, AssetId::default()));
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000 + 4999);
    assert!(try_cover(&mut fixture, dan.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());
    assert!(borrow(&mut fixture, dan.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_some());
    assert_eq!(balance(&fixture, dan.id, bitusd), 2500);
    assert_eq!(balance(&fixture, dan.id, AssetId::default()), 10_000_000 - 10000 + 4999 - 1);
    for collateral in [5002, 5003] {
        assert!(try_borrow(&mut fixture, dan.id, Asset::new(2500, bitusd), Asset::new(collateral, AssetId::default())).is_err());
    }

    // Alice's call order, CR = 4.0 / 1.8.
    let alice_call = borrow(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).unwrap();
    let alice_call_id = alice_call.base.id;
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 400000 + 1);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);

    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(67000, AssetId::default()));
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 333001);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);
    assert!(try_cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default())).is_err());

    // Updating the ICR to 1.84 lets one more satoshi go.
    publish_feed(&mut fixture, bitusd, sam.id, &feed, Some(1840));
    cover(&mut fixture, alice.id, Asset::new(0, bitusd), Asset::new(1, AssetId::default()));
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().collateral, 333000);
    assert_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(alice_call_id).unwrap().debt, 100000);

    fixture.generate_block();

}

/// `operation_tests/bsip77_hardfork_time_and_param_valid_range_test`: ICR
/// parameter range validation before and after the BSIP-77 hardfork, both
/// directly and inside proposals.
#[test]
fn bsip77_hardfork_time_and_param_valid_range_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use protocol::core::operations::Operation;
    use protocol::types::config::{MAX_SHARE_SUPPLY, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{set_icr_for_asset, try_propose, try_set_icr_for_asset};

    let mut fixture = DatabaseFixture::for_test("bsip77_hardfork_time_and_param_valid_range_test", "operation_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_583_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);

    let make_create = |fixture: &mut DatabaseFixture, name: &str, icr: Option<u16>| {
        fixture.make_bitasset(
            name, sam.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, AssetId::default(),
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), icr, None,
        )
    };
    let try_create = |fixture: &mut DatabaseFixture, name: &str, icr: Option<u16>| {
        let op = make_create(fixture, name, icr);
        fixture.push_operation_void(Operation::AssetCreate(op))
    };
    let propose_create = |fixture: &mut DatabaseFixture, name: &str, icr: Option<u16>| {
        let op = make_create(fixture, name, icr);
        try_propose(fixture, Operation::AssetCreate(op), TEMP_ACCOUNT)
    };
    let make_update_icr = |fixture: &DatabaseFixture, aid: AssetId, icr: Option<u16>| {
        let asset = fixture.db.get::<chain_core::asset::AssetObject>(aid.to_object_id()).unwrap().clone();
        let bitasset = fixture
            .db
            .get::<chain_core::asset::AssetBitassetDataObject>(asset.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .clone();
        let mut options = bitasset.options.clone();
        options.extensions.value.initial_collateral_ratio = icr;
        Operation::AssetUpdateBitasset(protocol::asset::asset_ops::AssetUpdateBitassetOperation {
            issuer: asset.issuer,
            asset_to_update: aid,
            new_options: options,
            ..Default::default()
        })
    };
    let propose_icr = |fixture: &mut DatabaseFixture, aid: AssetId, icr: Option<u16>| {
        let op = make_update_icr(fixture, aid, icr);
        try_propose(fixture, op, TEMP_ACCOUNT)
    };

    // Before BSIP-77, any ICR value is invalid.
    for icr in [Some(0), Some(1), Some(1000), Some(1001), Some(1750), Some(32000), Some(32001)] {
        assert!(try_create(&mut fixture, "USDBIT", icr).is_err(), "create icr={icr:?}");
        assert!(propose_create(&mut fixture, "USDBITA", icr).is_err(), "propose create icr={icr:?}");
    }
    let op = make_create(&mut fixture, "USDBIT", None);
    let usd = match fixture
        .push_operation(Operation::AssetCreate(op))
        .unwrap()
    {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    for icr in [Some(0), Some(1), Some(1000), Some(1001), Some(1750), Some(32000), Some(32001)] {
        assert!(try_set_icr_for_asset(&mut fixture, usd, icr).is_err(), "set icr={icr:?}");
        assert!(propose_icr(&mut fixture, usd, icr).is_err(), "propose set icr={icr:?}");
    }

    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_77_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    for icr in [Some(0), Some(1), Some(1000), Some(32001)] {
        assert!(try_create(&mut fixture, "USDBITB", icr).is_err(), "after create icr={icr:?}");
    }
    let icr_of = |fixture: &DatabaseFixture, aid: AssetId| {
        let asset = fixture.db.get::<chain_core::asset::AssetObject>(aid.to_object_id()).unwrap().clone();
        fixture
            .db
            .get::<chain_core::asset::AssetBitassetDataObject>(asset.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .options
            .extensions
            .value
            .initial_collateral_ratio
    };
    for (name, icr) in [("USDBITC", 1001), ("USDBITD", 1750), ("USDBITE", 32000)] {
        let op = make_create(&mut fixture, name, Some(icr));
        let id = match fixture.push_operation(Operation::AssetCreate(op)).unwrap() {
            protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        assert_eq!(icr_of(&fixture, id), Some(icr));
    }
    let op = make_create(&mut fixture, "USDBITF", None);
    let usdf = match fixture.push_operation(Operation::AssetCreate(op)).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    assert_eq!(icr_of(&fixture, usdf), None);

    for icr in [Some(0), Some(1), Some(1000), Some(32001)] {
        assert!(try_set_icr_for_asset(&mut fixture, usd, icr).is_err(), "after set icr={icr:?}");
    }
    for icr in [Some(1001), Some(1750), Some(32000), None] {
        set_icr_for_asset(&mut fixture, usd, icr);
        assert_eq!(icr_of(&fixture, usd), icr);
    }
    for icr in [Some(0), Some(1), Some(1000), Some(32001)] {
        assert!(propose_create(&mut fixture, "USDBITG", icr).is_err(), "after propose create icr={icr:?}");
        assert!(propose_icr(&mut fixture, usd, icr).is_err(), "after propose set icr={icr:?}");
    }
    for icr in [Some(1001), Some(1750), Some(32000), None] {
        propose_create(&mut fixture, "USDBITG", icr).unwrap();
        propose_icr(&mut fixture, usd, icr).unwrap();
    }
    fixture.generate_block();
}
