//! Port of `tests/tests/oso_take_profit_order_tests.cpp`.

use chain_core::helpers::TimePointSec;
use chain_core::market::LimitOrderObject;
use chain_core::prelude::ObjectIdType;
use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::market::{
    CreateTakeProfitOrderAction, LimitOrderAutoAction, LimitOrderCreateOperation,
    LimitOrderUpdateOperation,
};
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

use crate::helpers::{create_uia, propose, try_propose};

fn tpa(fee_asset: AssetId, spread: u16, size: u16, expiration: u32, repeat: bool) -> LimitOrderAutoAction {
    LimitOrderAutoAction::CreateTakeProfitOrder(CreateTakeProfitOrderAction {
        fee_asset_id: fee_asset,
        spread_percent: spread,
        size_percent: size,
        expiration_seconds: expiration,
        repeat,
        ..CreateTakeProfitOrderAction::default()
    })
}

fn actions(items: &[LimitOrderAutoAction]) -> Option<Vec<LimitOrderAutoAction>> {
    if items.is_empty() { None } else { Some(items.to_vec()) }
}

/// `create_sell_order` with the `on_fill` extension of the C++ fixture.
fn create_order_with_actions(
    fixture: &mut DatabaseFixture,
    seller: AccountId,
    amount_to_sell: Asset,
    min_to_receive: Asset,
    on_fill: &[LimitOrderAutoAction],
) -> Option<ObjectIdType> {
    let mut op = LimitOrderCreateOperation {
        seller,
        amount_to_sell,
        min_to_receive,
        expiration: maximum_time().0,
        ..LimitOrderCreateOperation::default()
    };
    op.extensions.value.on_fill = actions(on_fill);
    fixture.push_operation(Operation::LimitOrderCreate(op)).ok().and_then(|result| {
        match result {
            protocol::core::base::OperationResult::ObjectId(id) => {
                if fixture.db.find::<LimitOrderObject>(id).unwrap().is_some() { Some(id) } else { None }
            }
            other => panic!("limit order create returned {other:?}"),
        }
    })
}

/// `update_limit_order` with the `on_fill` field of the C++ fixture.
fn try_update_order(
    fixture: &mut DatabaseFixture,
    seller: AccountId,
    order: ObjectIdType,
    on_fill: &[LimitOrderAutoAction],
) -> Result<(), chain_core::database::ChainError> {
    let op = LimitOrderUpdateOperation {
        seller,
        order: LimitOrderId::from_object_id(order).unwrap(),
        on_fill: actions(on_fill),
        ..LimitOrderUpdateOperation::default()
    };
    fixture.push_operation_void(Operation::LimitOrderUpdate(op))
}

fn make_update_op(
    seller: AccountId,
    order: ObjectIdType,
    on_fill: &[LimitOrderAutoAction],
) -> Operation {
    Operation::LimitOrderUpdate(LimitOrderUpdateOperation {
        seller,
        order: LimitOrderId::from_object_id(order).unwrap(),
        on_fill: actions(on_fill),
        ..LimitOrderUpdateOperation::default()
    })
}

fn make_create_op(
    seller: AccountId,
    amount_to_sell: Asset,
    min_to_receive: Asset,
    on_fill: &[LimitOrderAutoAction],
) -> Operation {
    let mut op = LimitOrderCreateOperation {
        seller,
        amount_to_sell,
        min_to_receive,
        expiration: maximum_time().0,
        ..LimitOrderCreateOperation::default()
    };
    op.extensions.value.on_fill = actions(on_fill);
    Operation::LimitOrderCreate(op)
}

/// `oso_take_profit_order_tests/oso_take_profit_order_hardfork_time_test`.
#[test]
fn oso_take_profit_order_hardfork_time_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_hardfork_time_test", "oso_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2362_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    let core = AssetId::default();
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, core)).unwrap();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();
    let on_fill = [tpa(core, 5, 10000, 3600, false)];
    assert!(create_order_with_actions(&mut fixture, sam.id, Asset::new(1, core), Asset::new(1, usd), &on_fill).is_none());
    assert!(create_order_with_actions(&mut fixture, sam.id, Asset::new(1, core), Asset::new(1, usd), &[]).is_some());
    assert!(try_propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &on_fill), sam.id).is_err());
    propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &[]), sam.id);
}

/// `oso_take_profit_order_tests/oso_take_profit_order_setup_test`.
#[test]
fn oso_take_profit_order_setup_test() {
    use parity_vectors::actors;
    const ONE_HUNDRED_PERCENT: u16 = 10_000;

    let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_setup_test", "oso_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    let core = AssetId::default();
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, core)).unwrap();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();

    // Invalid action parameters are rejected both directly and as proposals.
    for action in [
        tpa(core, 0, 10000, 3600, false),
        tpa(core, 1, 0, 3600, false),
        tpa(core, 1, ONE_HUNDRED_PERCENT + 1, 3600, false),
        tpa(core, 1, ONE_HUNDRED_PERCENT, 0, false),
    ] {
        let on_fill = [action];
        assert!(create_order_with_actions(&mut fixture, sam.id, Asset::new(1, core), Asset::new(1, usd), &on_fill).is_none());
        assert!(try_propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &on_fill), sam.id).is_err());
    }
    // Valid in a proposal even when the fee asset does not exist.
    let bad_fee = AssetId::new(usd.instance + 1).unwrap();
    propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &[tpa(bad_fee, 1, ONE_HUNDRED_PERCENT, 3600, false)]), sam.id);
    propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &[]), sam.id);
    propose(&mut fixture, make_create_op(sam.id, Asset::new(1, core), Asset::new(1, usd), &[tpa(core, 1, ONE_HUNDRED_PERCENT, 3600, false), tpa(core, 1, ONE_HUNDRED_PERCENT, 3600, false)]), sam.id);

    let tpa1 = tpa(core, 1, ONE_HUNDRED_PERCENT, 3600, false);
    let order1 = create_order_with_actions(&mut fixture, sam.id, Asset::new(1, core), Asset::new(1, usd), &[tpa1.clone()]).unwrap();
    let order2 = create_order_with_actions(&mut fixture, sam.id, Asset::new(1, core), Asset::new(1, usd), &[]).unwrap();
    let check_result = |fixture: &DatabaseFixture| {
        let second = fixture.db.get::<LimitOrderObject>(order2).unwrap();
        assert!(second.on_fill.is_empty());
        let first = fixture.db.get::<LimitOrderObject>(order1).unwrap();
        assert_eq!(first.on_fill.len(), 1);
        assert_eq!(first.on_fill[0], tpa1);
    };
    check_result(&fixture);
    fixture.generate_block();
    check_result(&fixture);
}

/// `oso_take_profit_order_tests/oso_take_profit_order_update_basic_test`.
#[test]
fn oso_take_profit_order_update_basic_test() {
    use parity_vectors::actors;
    const ONE_HUNDRED_PERCENT: u16 = 10_000;

    let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_update_basic_test", "oso_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    let core = AssetId::default();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, core)).unwrap();
    let order1 = create_order_with_actions(
        &mut fixture, sam.id, Asset::new(10_000, core), Asset::new(12_345, usd),
        &[tpa(core, 100, ONE_HUNDRED_PERCENT, 3600, false)],
    ).unwrap();

    for action in [
        tpa(core, 0, ONE_HUNDRED_PERCENT, 3600, false),
        tpa(core, 1, 0, 3600, false),
        tpa(core, 1, ONE_HUNDRED_PERCENT + 1, 3600, false),
        tpa(core, 1, ONE_HUNDRED_PERCENT, 0, false),
    ] {
        let on_fill = [action];
        assert!(try_update_order(&mut fixture, sam.id, order1, &on_fill).is_err());
        assert!(try_propose(&mut fixture, make_update_op(sam.id, order1, &on_fill), sam.id).is_err());
    }
    let bad_fee = AssetId::new(usd.instance + 1).unwrap();
    propose(&mut fixture, make_update_op(sam.id, order1, &[tpa(bad_fee, 1, ONE_HUNDRED_PERCENT, 3600, false)]), sam.id);
    let two = [tpa(core, 1, ONE_HUNDRED_PERCENT, 3600, false), tpa(core, 1, ONE_HUNDRED_PERCENT, 3600, false)];
    propose(&mut fixture, make_update_op(sam.id, order1, &two), sam.id);
    fixture.generate_block();
}

/// `oso_take_profit_order_tests/oso_take_profit_order_fail_test_1`: a take-profit
/// action whose fee asset cannot pay the fee fails without consuming an object id.
#[test]
fn oso_take_profit_order_fail_test_1() {
    use parity_vectors::actors;
    use protocol::types::config::MAX_SHARE_SUPPLY;

    use crate::helpers::create_sell_order;

    let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_fail_test_1", "oso_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam, ted);
    let core = AssetId::default();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();
    let init_amount = 10_000_000 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    fixture.fund(ted.id, Asset::new(init_amount, core)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(MAX_SHARE_SUPPLY as i64, usd)).unwrap();
    let check_balances = |fixture: &DatabaseFixture, sam_core: i64, ted_core: i64, sam_usd: i64, ted_usd: i64| {
        assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_core);
        assert_eq!(fixture.db.get_balance(ted.id, core).unwrap().amount.get(), ted_core);
        assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), sam_usd);
        assert_eq!(fixture.db.get_balance(ted.id, usd).unwrap().amount.get(), ted_usd);
    };
    check_balances(&fixture, init_amount, init_amount, 0, MAX_SHARE_SUPPLY as i64);

    let tpa1 = tpa(core, 500, 10_000, 3600, false);
    let sell_order1 = create_order_with_actions(
        &mut fixture, ted.id, Asset::new(MAX_SHARE_SUPPLY as i64, usd), Asset::new(100, core),
        &[tpa1.clone()],
    ).unwrap();
    let order1 = fixture.db.get::<LimitOrderObject>(sell_order1).unwrap().clone();
    assert_eq!(order1.take_profit_order_id, None);
    assert_eq!(order1.on_fill, vec![tpa1]);
    check_balances(&fixture, init_amount, init_amount, 0, 0);

    // Sam's buy order fills Ted's order; the take-profit order fails to be
    // created (the fee asset cannot be paid), but the trade succeeds.
    assert!(create_sell_order(
        &mut fixture, sam.id, Asset::new(100, core), Asset::new(MAX_SHARE_SUPPLY as i64, usd),
        maximum_time(), Price::unit_price(core),
    ).is_none());
    let check_result_1 = |fixture: &DatabaseFixture| {
        assert!(fixture.db.find::<LimitOrderObject>(sell_order1).unwrap().is_none());
        assert!(fixture.db.find::<LimitOrderObject>(ObjectIdType { number: sell_order1.number + 2 }).unwrap().is_none());
        check_balances(fixture, init_amount - 100, init_amount + 100, MAX_SHARE_SUPPLY as i64, 0);
    };
    check_result_1(&fixture);
    fixture.generate_block();
    check_result_1(&fixture);

    // The failed OSO operation did not consume an object id.
    let sell_order2 = create_sell_order(
        &mut fixture, sam.id, Asset::new(10_000, core), Asset::new(13_000, usd),
        maximum_time(), Price::unit_price(core),
    ).unwrap();
    assert_eq!(sell_order2.number, sell_order1.number + 2);
    check_balances(&fixture, init_amount - 10_100, init_amount + 100, MAX_SHARE_SUPPLY as i64, 0);
    fixture.generate_block();
    check_balances(&fixture, init_amount - 10_100, init_amount + 100, MAX_SHARE_SUPPLY as i64, 0);
}

/// [`try_update_order`] with the optional `on_fill` field kept explicit
/// (`None` = not specified, `Some(vec![])` = remove the action).
fn try_update_order_opt(
    fixture: &mut DatabaseFixture,
    seller: AccountId,
    order: ObjectIdType,
    on_fill: Option<Vec<LimitOrderAutoAction>>,
) -> Result<(), chain_core::database::ChainError> {
    let op = LimitOrderUpdateOperation {
        seller,
        order: LimitOrderId::from_object_id(order).unwrap(),
        on_fill,
        ..LimitOrderUpdateOperation::default()
    };
    fixture.push_operation_void(Operation::LimitOrderUpdate(op))
}

/// `oso_take_profit_order_tests/oso_take_profit_order_update_test_1`.
#[test]
fn oso_take_profit_order_update_test_1() {
    use parity_vectors::actors;
    const ONE_HUNDRED_PERCENT: u16 = 10_000;

    use crate::helpers::create_sell_order;

    let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_update_test_1", "oso_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    let core = AssetId::default();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();
    let init_amount = 10_000_000 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    let mut sam_core = init_amount;
    let check_balances = |fixture: &DatabaseFixture, sam_core: i64| {
        assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_core);
        assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), 0);
    };

    let order1 = create_sell_order(&mut fixture, sam.id, Asset::new(10_000, core), Asset::new(12_345, usd), maximum_time(), Price::unit_price(core)).unwrap();
    let order = |fixture: &DatabaseFixture| fixture.db.get::<LimitOrderObject>(order1).unwrap().clone();
    assert!(order(&fixture).on_fill.is_empty());
    assert_eq!(order(&fixture).take_profit_order_id, None);
    sam_core -= 10_000;
    check_balances(&fixture, sam_core);

    let tpa1 = tpa(core, 100, ONE_HUNDRED_PERCENT, 3600, false);
    try_update_order_opt(&mut fixture, sam.id, order1, Some(vec![tpa1.clone()])).unwrap();
    let check_result = |fixture: &DatabaseFixture, sam_core: i64, action: &LimitOrderAutoAction| {
        let obj = order(fixture);
        assert_eq!(obj.take_profit_order_id, None);
        assert_eq!(obj.on_fill, vec![action.clone()]);
        check_balances(fixture, sam_core);
    };
    check_result(&fixture, sam_core, &tpa1);
    fixture.generate_block();
    check_result(&fixture, sam_core, &tpa1);

    let tpa2 = tpa(usd, 10, 1000, 3800, true);
    try_update_order_opt(&mut fixture, sam.id, order1, Some(vec![tpa2.clone()])).unwrap();
    check_result(&fixture, sam_core, &tpa2);
    fixture.generate_block();
    check_result(&fixture, sam_core, &tpa2);

    fixture.update_limit_order(LimitOrderId::from_object_id(order1).unwrap(), None, Some(Asset::new(1, core)), None).unwrap();
    sam_core -= 1;
    check_result(&fixture, sam_core, &tpa2);
    fixture.generate_block();
    check_result(&fixture, sam_core, &tpa2);

    try_update_order_opt(&mut fixture, sam.id, order1, Some(vec![])).unwrap();
    let check_empty = |fixture: &DatabaseFixture, sam_core: i64| {
        let obj = order(fixture);
        assert_eq!(obj.take_profit_order_id, None);
        assert!(obj.on_fill.is_empty());
        check_balances(fixture, sam_core);
    };
    check_empty(&fixture, sam_core);
    fixture.generate_block();
    check_empty(&fixture, sam_core);
}

/// `oso_take_profit_order_tests/oso_take_profit_order_trigger_and_cancel_test`:
/// cascading take-profit orders, order-id budgeting and unlinking on cancel.
#[test]
fn oso_take_profit_order_trigger_and_cancel_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use protocol::asset::asset_ops::{AssetOptions, AssetUpdateOperation};
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
    use protocol::core::operations::Operation;
    use chain_core::prelude::ObjectIdType as ObjId;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{create_sell_order, create_uia, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test(
        "oso_take_profit_order_trigger_and_cancel_test",
        "oso_tests",
    );
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam, ted);
    let core = AssetId::default();
    let init_amount = 10_000_000 * 100_000;
    let mut usd_opts = protocol::asset::asset_ops::AdditionalAssetOptions::default();
    usd_opts.taker_fee_percent = Some(80);
    let usd = fixture.create_user_issued_asset_with(
        "MYUSD", ted.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE
            | protocol::types::permissions::IssuerPermissions::WHITE_LIST,
        Price::new(Asset::new(1, core), Asset::new(1, AssetId::new(1).unwrap())),
        4, 30, usd_opts.into(),
    ).unwrap();
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    fixture.fund(ted.id, Asset::new(init_amount, core)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd)).unwrap();
    let sam_core = std::cell::Cell::new(init_amount);
    let ted_core = std::cell::Cell::new(init_amount);
    let sam_usd = std::cell::Cell::new(0);
    let ted_usd = std::cell::Cell::new(init_amount);
    let check_balances = |fixture: &DatabaseFixture, phase: &str| {
        assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_core.get(), "{phase}: sam core");
        assert_eq!(fixture.db.get_balance(ted.id, core).unwrap().amount.get(), ted_core.get(), "{phase}: ted core");
        assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), sam_usd.get(), "{phase}: sam usd");
        assert_eq!(fixture.db.get_balance(ted.id, usd).unwrap().amount.get(), ted_usd.get(), "{phase}: ted usd want={}", ted_usd.get());
    };
    let order = |fixture: &DatabaseFixture, id: ObjId| {
        fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone()
    };
    let exists = |fixture: &DatabaseFixture, id: ObjId| {
        fixture.db.find::<chain_core::market::LimitOrderObject>(id).unwrap().is_some()
    };
    let check_action = |actual: &[LimitOrderAutoAction], want: &LimitOrderAutoAction| {
        assert_eq!(actual.len(), 1);
        assert_eq!(&actual[0], want);
    };

    check_balances(&fixture, "direct1");
    let tpa1 = tpa(core, 100, 10_000, 3600, false);
    let sell_order1 = create_order_with_actions(&mut fixture, sam.id, Asset::new(10_000, core), Asset::new(12_345, usd), &[tpa1.clone()]).unwrap();
    let mut last_order_id = sell_order1;
    assert_eq!(order(&fixture, sell_order1).take_profit_order_id, None);
    check_action(&order(&fixture, sell_order1).on_fill, &tpa1);
    sam_core.set(sam_core.get() - 10_000);
    check_balances(&fixture, "direct2");
    // Ted partially fills sell_order1; a take-profit buy order is created.
    assert!(create_sell_order(&mut fixture, ted.id, Asset::new(1235, usd), Asset::new(1000, core), maximum_time(), Price::unit_price(core)).is_none());
    last_order_id.number += 1;
    ted_core.set(ted_core.get() + 1000);
    ted_usd.set(ted_usd.get() - 1235);
    last_order_id.number += 1;
    let buy_order2_id = last_order_id;
    let buy_order2_expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 3600);
    let check_result_1 = |fixture: &DatabaseFixture| {
        assert!(exists(fixture, sell_order1));
        assert!(exists(fixture, buy_order2_id));
        let b2 = order(fixture, buy_order2_id);
        assert_eq!(b2.seller, sam.id);
        assert_eq!(b2.for_sale, 1232);
        assert_eq!(b2.sell_price, Price::new(Asset::new(1232, usd), Asset::new(1008, core)));
        assert_eq!(b2.expiration, buy_order2_expiration);
        assert_eq!(b2.take_profit_order_id, Some(LimitOrderId::from_object_id(sell_order1).unwrap()));
        assert!(b2.on_fill.is_empty());
        let s1 = order(fixture, sell_order1);
        assert_eq!(s1.for_sale, 9000);
        assert_eq!(s1.take_profit_order_id, Some(LimitOrderId::from_object_id(buy_order2_id).unwrap()));
        check_balances(fixture, "check2");
    };
    check_result_1(&fixture);
    fixture.generate_block();
    check_result_1(&fixture);

    let tpa2 = tpa(usd, 70, 9700, u32::MAX, true);
    let sell_order2 = create_order_with_actions(&mut fixture, sam.id, Asset::new(10_000, core), Asset::new(13_000, usd), &[tpa2.clone()]).unwrap();
    last_order_id.number += 1;
    assert_eq!(sell_order2.number, last_order_id.number);
    check_action(&order(&fixture, sell_order2).on_fill, &tpa2);
    sam_core.set(sam_core.get() - 10_000);
    check_balances(&fixture, "direct3");
    let tpa3 = tpa(usd, 70, 9970, 3600, true);
    let sell_order3 = create_order_with_actions(
        &mut fixture, sam.id, Asset::new(10_000, core), Asset::new(34_000, usd),
        &[tpa3.clone()],
    ).unwrap();
    let sell_order3_expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 7200);
    last_order_id.number += 1;
    assert_eq!(sell_order3.number, last_order_id.number);
    check_action(&order(&fixture, sell_order3).on_fill, &tpa3);
    sam_core.set(sam_core.get() - 10_000);
    check_balances(&fixture, "direct4");

    let tpa4 = tpa(core, 1, 9999, u32::MAX, true);
    assert!(create_order_with_actions(&mut fixture, ted.id, Asset::new(30_000, usd), Asset::new(7000, core), &[tpa4.clone()]).is_none());
    last_order_id.number += 1;
    let buy_order2_expiration_new = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 3600);
    let sell_order4_id = ObjId { number: last_order_id.number + 1 };
    let sell_order4_expiration = maximum_time();
    let buy_order4_id = ObjId { number: last_order_id.number + 2 };
    let buy_order4_expiration = maximum_time();
    let buy_order5_id = ObjId { number: last_order_id.number + 3 };
    last_order_id = buy_order5_id;
    let buy_order5_expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 3600);
    ted_core.set(ted_core.get() + 1);
    ted_usd.set(ted_usd.get() - (30_000 - 1));
    sam_usd.set(sam_usd.get() + 388 + 17);
    let check_result_2 = |fixture: &DatabaseFixture| {
        assert!(!exists(fixture, sell_order1));
        assert!(exists(fixture, buy_order2_id));
        let b2 = order(fixture, buy_order2_id);
        assert_eq!(b2.for_sale, 12_309);
        assert_eq!(b2.sell_price, Price::new(Asset::new(12_309, usd), Asset::new(10_071, core)));
        assert_eq!(b2.expiration, buy_order2_expiration_new);
        assert_eq!(b2.take_profit_order_id, None);
        assert!(b2.on_fill.is_empty());
        assert!(!exists(fixture, sell_order2));
        assert!(exists(fixture, buy_order4_id));
        let b4 = order(fixture, buy_order4_id);
        assert_eq!(b4.seller, sam.id);
        assert_eq!(b4.for_sale, 12_573);
        assert_eq!(b4.sell_price, Price::new(Asset::new(12_573, usd), Asset::new(9740, core)));
        assert_eq!(b4.expiration, buy_order4_expiration);
        assert_eq!(b4.take_profit_order_id, None);
        check_action(&b4.on_fill, &tpa2);
        assert!(exists(fixture, sell_order3));
        assert!(exists(fixture, buy_order5_id));
        let b5 = order(fixture, buy_order5_id);
        assert_eq!(b5.seller, sam.id);
        assert_eq!(b5.for_sale, 5855);
        assert_eq!(b5.sell_price, Price::new(Asset::new(5855, usd), Asset::new(1735, core)));
        assert_eq!(b5.expiration, buy_order5_expiration);
        assert_eq!(b5.take_profit_order_id, Some(LimitOrderId::from_object_id(sell_order3).unwrap()));
        check_action(&b5.on_fill, &tpa3);
        let s3 = order(fixture, sell_order3);
        assert_eq!(s3.for_sale, 8268);
        assert_eq!(s3.take_profit_order_id, Some(LimitOrderId::from_object_id(buy_order5_id).unwrap()));
        assert!(exists(fixture, sell_order4_id));
        let s4 = order(fixture, sell_order4_id);
        assert_eq!(s4.seller, ted.id);
        assert_eq!(s4.for_sale, 20_731);
        assert_eq!(s4.sell_price, Price::new(Asset::new(20_731, core), Asset::new(88_857, usd)));
        assert_eq!(s4.expiration, sell_order4_expiration);
        assert_eq!(s4.take_profit_order_id, None);
        check_action(&s4.on_fill, &tpa4);
        check_balances(fixture, "check4");
    };
    check_result_2(&fixture);
    fixture.generate_block();
    check_result_2(&fixture);

    let tpa5 = tpa(usd, 65535, 1, 8800, true);
    assert!(create_order_with_actions(&mut fixture, ted.id, Asset::new(1, core), Asset::new(1, usd), &[tpa5.clone()]).is_none());
    last_order_id.number += 2;
    let sell_order3_expiration_new = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 3600);
    let buy_order6_id = last_order_id;
    let buy_order6_expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 8800);
    ted_core.set(ted_core.get() - 1);
    ted_usd.set(ted_usd.get() + 2);
    let check_result_3 = |fixture: &DatabaseFixture| {
        assert!(exists(fixture, buy_order5_id));
        let b5 = order(fixture, buy_order5_id);
        assert_eq!(b5.for_sale, 5852);
        assert_eq!(b5.take_profit_order_id, Some(LimitOrderId::from_object_id(sell_order3).unwrap()));
        check_action(&b5.on_fill, &tpa3);
        assert!(exists(fixture, sell_order3));
        let s3 = order(fixture, sell_order3);
        assert_eq!(s3.for_sale, 8269);
        assert_eq!(s3.sell_price, Price::new(Asset::new(10_000, core), Asset::new(34_000, usd)));
        assert_eq!(s3.expiration, sell_order3_expiration_new);
        assert_eq!(s3.take_profit_order_id, Some(LimitOrderId::from_object_id(buy_order5_id).unwrap()));
        check_action(&s3.on_fill, &tpa3);
        assert!(exists(fixture, buy_order6_id));
        let b6 = order(fixture, buy_order6_id);
        assert_eq!(b6.seller, ted.id);
        assert_eq!(b6.for_sale, 1);
        assert_eq!(b6.sell_price, Price::new(Asset::new(1, usd), Asset::new(8, core)));
        assert_eq!(b6.expiration, buy_order6_expiration);
        assert_eq!(b6.take_profit_order_id, None);
        check_action(&b6.on_fill, &tpa5);
        check_balances(fixture, "check4");
    };
    check_result_3(&fixture);
    fixture.generate_block();
    check_result_3(&fixture);

    let tpa6 = tpa(core, 10, 10_000, u32::MAX, true);
    let buy_order7 = create_order_with_actions(&mut fixture, sam.id, Asset::new(338, usd), Asset::new(100, core), &[tpa6.clone()]).unwrap();
    last_order_id.number += 1;
    assert_eq!(buy_order7.number, last_order_id.number);
    check_action(&order(&fixture, buy_order7).on_fill, &tpa6);
    sam_usd.set(sam_usd.get() - 338);
    check_balances(&fixture, "direct5");

    // Whitelisting setup for Ted.
    let asset_obj = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let mut new_options: AssetOptions = asset_obj.options.clone();
    new_options.whitelist_authorities.insert(ted.id);
    fixture.push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
        issuer: asset_obj.issuer,
        asset_to_update: usd,
        new_options,
        ..Default::default()
    })).unwrap();
    upgrade_to_lifetime_member(&mut fixture, ted.id);
    fixture.push_operation_void(Operation::AccountWhitelist(AccountWhitelistOperation {
        authorizing_account: ted.id,
        account_to_list: ted.id,
        new_listing: AccountListing::WhiteListed.value(),
        ..Default::default()
    })).unwrap();

    assert!(create_sell_order(&mut fixture, ted.id, Asset::new(200, core), Asset::new(200, usd), maximum_time(), Price::unit_price(core)).is_none());
    last_order_id.number += 1;
    sam_core.set(sam_core.get() + 200);
    ted_core.set(ted_core.get() - 200);
    ted_usd.set(ted_usd.get() + 671);
    let check_result_4 = |fixture: &DatabaseFixture| {
        assert!(!exists(fixture, buy_order7));
        assert!(!exists(fixture, ObjId { number: last_order_id.number + 1 }));
        assert!(exists(fixture, buy_order5_id));
        let b5 = order(fixture, buy_order5_id);
        assert_eq!(b5.for_sale, 5515);
        assert_eq!(b5.expiration, buy_order5_expiration);
        assert_eq!(b5.take_profit_order_id, Some(LimitOrderId::from_object_id(sell_order3).unwrap()));
        check_action(&b5.on_fill, &tpa3);
        assert!(exists(fixture, sell_order3));
        let s3 = order(fixture, sell_order3);
        assert_eq!(s3.for_sale, 8269);
        assert_eq!(s3.expiration, sell_order3_expiration_new);
        check_action(&s3.on_fill, &tpa3);
        check_balances(fixture, "check5");
    };
    check_result_4(&fixture);
    fixture.generate_block();
    check_result_4(&fixture);

    let eur = create_uia(&mut fixture, "MYEUR", AccountId::default(), 0).unwrap();
    let buy_eur = create_sell_order(&mut fixture, ted.id, Asset::new(200, usd), Asset::new(200, eur), maximum_time(), Price::unit_price(core)).unwrap();
    last_order_id.number += 1;
    assert_eq!(buy_eur.number, last_order_id.number);
    ted_usd.set(ted_usd.get() - 200);
    check_balances(&fixture, "direct6");
    fixture.generate_block();
    check_balances(&fixture, "direct7");

    let s3_obj = order(&fixture, sell_order3);
    fixture.cancel_limit_order(&s3_obj).unwrap();
    sam_core.set(sam_core.get() + 8269);
    let check_result_6 = |fixture: &DatabaseFixture| {
        assert!(!exists(fixture, sell_order3));
        assert!(exists(fixture, buy_order5_id));
        let b5 = order(fixture, buy_order5_id);
        assert_eq!(b5.for_sale, 5515);
        assert_eq!(b5.sell_price, Price::new(Asset::new(5855, usd), Asset::new(1735, core)));
        assert_eq!(b5.expiration, buy_order5_expiration);
        assert_eq!(b5.take_profit_order_id, None);
        check_action(&b5.on_fill, &tpa3);
        check_balances(fixture, "check7");
    };
    check_result_6(&fixture);
    fixture.generate_block();
    check_result_6(&fixture);
}

/// `oso_take_profit_order_tests/oso_take_profit_order_update_test_2`: the
/// eleven permitted and rejected updates to linked take-profit orders.
#[test]
fn oso_take_profit_order_update_test_2() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use protocol::asset::asset_ops::{AdditionalAssetOptions, AssetOptions};
    use protocol::core::operations::Operation;
    use protocol::asset::market::LimitOrderUpdateOperation;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{create_sell_order, upgrade_to_lifetime_member};

    struct Expected {
        sell1_for_sale: i64,
        sell1_quote: i64,
        sell1_link: bool,
        sell1_action: Option<LimitOrderAutoAction>,
        buy2_for_sale: i64,
        buy2_quote: i64,
        buy2_exp_max: bool,
        buy2_link: bool,
        buy2_action: Option<LimitOrderAutoAction>,
    }
    let tpa1 = tpa(AssetId::default(), 100, 10_000, 3600, false);
    let tpa2a = tpa(AssetId::new(1).unwrap(), 100, 9000, 7200, false);
    let tpa2b = tpa(AssetId::default(), 101, 10_000, 3600, false);
    let tpa2c = tpa(AssetId::default(), 100, 10_000, 3600, true);
    let p10008 = Price::new(Asset::new(1232, AssetId::new(1).unwrap()), Asset::new(1008, AssetId::default()));
    let p10009 = Price::new(Asset::new(1232, AssetId::new(1).unwrap()), Asset::new(1009, AssetId::default()));
    let p12345 = Price::new(Asset::new(10_000, AssetId::default()), Asset::new(12_345, AssetId::new(1).unwrap()));
    let p12346 = Price::new(Asset::new(10_000, AssetId::default()), Asset::new(12_346, AssetId::new(1).unwrap()));
    let cases = [
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: true, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1231, buy2_quote: 1008, buy2_exp_max: false, buy2_link: true, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: true, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: true, buy2_link: true, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: false, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1009, buy2_exp_max: false, buy2_link: false, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: false, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: false, buy2_action: Some(tpa1.clone()) },
        Expected { sell1_for_sale: 9001, sell1_quote: 12345, sell1_link: true, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: true, buy2_action: None },
        Expected { sell1_for_sale: 9001, sell1_quote: 12345, sell1_link: true, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: true, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12346, sell1_link: false, sell1_action: Some(tpa1.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: false, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: false, sell1_action: None,
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: false, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: true, sell1_action: Some(tpa2a.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: true, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: false, sell1_action: Some(tpa2b.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: false, buy2_action: None },
        Expected { sell1_for_sale: 9000, sell1_quote: 12345, sell1_link: false, sell1_action: Some(tpa2c.clone()),
            buy2_for_sale: 1232, buy2_quote: 1008, buy2_exp_max: false, buy2_link: false, buy2_action: None },
    ];

    let order = |fixture: &DatabaseFixture, id: chain_core::prelude::ObjectIdType| {
        fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone()
    };
    let check_action = |actual: &[LimitOrderAutoAction], want: &LimitOrderAutoAction| {
        assert_eq!(actual.len(), 1);
        assert_eq!(&actual[0], want);
    };
    let init_amount = 10_000_000 * 100_000;
    for (i, want) in cases.iter().enumerate() {
        let mut fixture = DatabaseFixture::for_test("oso_take_profit_order_update_test_2", "oso_tests");
        fixture
            .generate_blocks_until(chain_core::hardfork::hardfork_core_2535_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        actors!(fixture, sam, ted);
        let core = AssetId::default();
        let mut opts = AdditionalAssetOptions::default();
        opts.taker_fee_percent = Some(80);
        let usd = fixture.create_user_issued_asset_with(
            "MYUSD", ted.id,
            protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE
                | protocol::types::permissions::IssuerPermissions::WHITE_LIST,
            Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, core)),
            4, 30, opts.into(),
        ).unwrap();
        fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
        fixture.fund(ted.id, Asset::new(init_amount, core)).unwrap();
        fixture.issue_uia(ted.id, Asset::new(init_amount, usd)).unwrap();
        let sam_core = std::cell::Cell::new(init_amount);
        let ted_core = std::cell::Cell::new(init_amount);
        let sam_usd = std::cell::Cell::new(0);
        let ted_usd = std::cell::Cell::new(init_amount);
        let check_balances = |fixture: &DatabaseFixture| {
            assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_core.get());
            assert_eq!(fixture.db.get_balance(ted.id, core).unwrap().amount.get(), ted_core.get());
            assert_eq!(fixture.db.get_balance(sam.id, usd).unwrap().amount.get(), sam_usd.get());
            assert_eq!(fixture.db.get_balance(ted.id, usd).unwrap().amount.get(), ted_usd.get());
        };
        check_balances(&fixture);
        let sell_order1 = create_order_with_actions(&mut fixture, sam.id, Asset::new(10_000, core), Asset::new(12_345, usd), &[tpa1.clone()]).unwrap();
        assert_eq!(order(&fixture, sell_order1).on_fill, vec![tpa1.clone()]);
        sam_core.set(sam_core.get() - 10_000);
        check_balances(&fixture);
        assert!(create_sell_order(&mut fixture, ted.id, Asset::new(1235, usd), Asset::new(1000, core), maximum_time(), Price::unit_price(core)).is_none());
        let buy_order2 = chain_core::prelude::ObjectIdType { number: sell_order1.number + 2 };
        let buy_order2_expiration = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 3600);
        ted_core.set(ted_core.get() + 1000);
        ted_usd.set(ted_usd.get() - 1235);
        let check_result = |fixture: &DatabaseFixture| {
            let s1 = order(fixture, sell_order1);
            assert_eq!(s1.for_sale, want.sell1_for_sale, "i={i}: sell1 for_sale");
            assert_eq!(s1.sell_price, Price::new(Asset::new(10_000, core), Asset::new(want.sell1_quote, usd)), "i={i}: sell1 price");
            assert_eq!(s1.take_profit_order_id == Some(LimitOrderId::from_object_id(buy_order2).unwrap()), want.sell1_link, "i={i}: sell1 link");
            if let Some(action) = &want.sell1_action {
                check_action(&s1.on_fill, action);
            } else {
                assert!(s1.on_fill.is_empty(), "i={i}: sell1 on_fill");
            }
            let b2 = order(fixture, buy_order2);
            assert_eq!(b2.seller, sam.id);
            assert_eq!(b2.for_sale, want.buy2_for_sale, "i={i}: buy2 for_sale");
            assert_eq!(b2.sell_price, Price::new(Asset::new(1232, usd), Asset::new(want.buy2_quote, core)), "i={i}: buy2 price");
            assert_eq!(b2.expiration, if want.buy2_exp_max { maximum_time() } else { buy_order2_expiration }, "i={i}: buy2 expiration");
            assert_eq!(b2.take_profit_order_id == Some(LimitOrderId::from_object_id(sell_order1).unwrap()), want.buy2_link, "i={i}: buy2 link");
            if let Some(action) = &want.buy2_action {
                check_action(&b2.on_fill, action);
            } else {
                assert!(b2.on_fill.is_empty(), "i={i}: buy2 on_fill");
            }
            check_balances(fixture);
        };
        eprintln!("DIAG before update i={i} orders={:?}", fixture.db.get_index_type::<chain_core::market::LimitOrderIndex>().unwrap().indices().primary_ids_in_order().into_iter().map(|id| {
            let o = fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap();
            (id, o.seller, o.for_sale)
        }).collect::<Vec<_>>());
        let update = |fixture: &mut DatabaseFixture,
                      id: chain_core::prelude::ObjectIdType,
                      amount: Option<Asset>,
                      new_exp: Option<TimePointSec>,
                      on_fill: Option<Vec<LimitOrderAutoAction>>| {
            let op = LimitOrderUpdateOperation {
                seller: sam.id,
                order: LimitOrderId::from_object_id(id).unwrap(),
                delta_amount_to_sell: amount,
                new_expiration: new_exp.map(Into::into),
                on_fill,
                ..Default::default()
            };
            fixture.push_operation_void(Operation::LimitOrderUpdate(op)).unwrap();
        };
        match i {
            0 => {
                update(&mut fixture, buy_order2, Some(Asset::new(-1, usd)), None, None);
                sam_usd.set(sam_usd.get() + 1);
            }
            1 => {
                let price = order(&fixture, buy_order2).sell_price;
                update(&mut fixture, buy_order2, None, Some(maximum_time()), None);
                let _ = price;
            }
            2 => {
                let mut price = order(&fixture, buy_order2).sell_price;
                price.quote.amount = fc_base::safe::Safe::new(price.quote.amount.get() + 1);
                let op = LimitOrderUpdateOperation {
                    seller: sam.id,
                    order: LimitOrderId::from_object_id(buy_order2).unwrap(),
                    new_price: Some(price),
                    ..Default::default()
                };
                fixture.push_operation_void(Operation::LimitOrderUpdate(op)).unwrap();
            }
            3 => update(&mut fixture, buy_order2, None, None, Some(vec![tpa1.clone()])),
            4 => {
                update(&mut fixture, sell_order1, Some(Asset::new(1, core)), None, None);
                sam_core.set(sam_core.get() - 1);
            }
            5 => {
                let price = order(&fixture, sell_order1).sell_price;
                let op = LimitOrderUpdateOperation {
                    seller: sam.id,
                    order: LimitOrderId::from_object_id(sell_order1).unwrap(),
                    new_price: Some(price),
                    delta_amount_to_sell: Some(Asset::new(1, core)),
                    ..Default::default()
                };
                fixture.push_operation_void(Operation::LimitOrderUpdate(op)).unwrap();
                sam_core.set(sam_core.get() - 1);
            }
            6 => {
                let mut price = order(&fixture, sell_order1).sell_price;
                price.quote.amount = fc_base::safe::Safe::new(price.quote.amount.get() + 1);
                let op = LimitOrderUpdateOperation {
                    seller: sam.id,
                    order: LimitOrderId::from_object_id(sell_order1).unwrap(),
                    new_price: Some(price),
                    ..Default::default()
                };
                fixture.push_operation_void(Operation::LimitOrderUpdate(op)).unwrap();
            }
            7 => update(&mut fixture, sell_order1, None, None, Some(vec![])),
            8 => update(&mut fixture, sell_order1, None, None, Some(vec![tpa2a.clone()])),
            9 => update(&mut fixture, sell_order1, None, None, Some(vec![tpa2b.clone()])),
            10 => update(&mut fixture, sell_order1, None, None, Some(vec![tpa2c.clone()])),
            _ => unreachable!(),
        }
        eprintln!("DIAG after update i={i} orders={:?}", fixture.db.get_index_type::<chain_core::market::LimitOrderIndex>().unwrap().indices().primary_ids_in_order().into_iter().map(|id| {
            let o = fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap();
            (id, o.seller, o.for_sale, o.sell_price)
        }).collect::<Vec<_>>());
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        let _ = (upgrade_to_lifetime_member, AssetOptions::default, p10008, p10009, p12345, p12346);
    }
}
