//! Port of `tests/tests/force_settle_match_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(force_settle_match_tests,
//! database_fixture)`. The cases match force-settlement orders with call
//! orders ("instant settle"), with the BSIP38 target collateral ratio and the
//! BSIP74 margin call fee ratio.
//!
//! `idump` calls are diagnostics and are not ported; every assertion is.

use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
use chain_core::hardfork::hardfork_core_2481_time;
use chain_core::prelude::AbstractObject;
use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use parity_vectors::{
    actors, check, check_eq, check_gt, check_lt, check_throw, require,
};
use protocol::asset::asset::{Asset, Price, Ratio};
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId};

use crate::helpers::{
    borrow, borrow_with_cr, call_order, create_bitasset_default, create_sell_order,
    first_new_object, force_settle, limit_order, make_bitasset_update_op, publish_feed,
    try_borrow, try_borrow_with_target, update_feed_producers,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn ratio(numerator: i32, denominator: i32) -> Ratio {
    Ratio::new(numerator, denominator)
}

/// `db.head_block_time() + seconds`.
fn later(fixture: &DatabaseFixture, seconds: u32) -> TimePointSec {
    TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds)
}

/// Advance to just before and then past the core-2481 hardfork.
fn advance_to_hf2481(fixture: &mut DatabaseFixture) {
    let mi = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hf = hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hf.sec_since_epoch() - mi), true, SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
}

/// Set a bitasset's margin call fee ratio through an owner update.
fn set_mcfr(fixture: &mut DatabaseFixture, asset_id: AssetId, mcfr: u16) {
    let uop = make_bitasset_update_op(fixture, asset_id, |options| {
        options.extensions.value.margin_call_fee_ratio = Some(mcfr);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
}

/// `bitusd.bitasset_data(db)`.
fn bitasset_data(fixture: &DatabaseFixture, asset_id: AssetId) -> AssetBitassetDataObject {
    fixture
        .asset(asset_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone()
}

/// `bitusd.dynamic_asset_data_id(db)`.
fn dynamic_data(fixture: &DatabaseFixture, asset_id: AssetId) -> AssetDynamicDataObject {
    fixture
        .asset(asset_id)
        .unwrap()
        .dynamic_data(&fixture.db)
        .unwrap()
        .clone()
}

/// The C++ `create_sell_order(user, amount, recv)` defaults: an order that
/// never expires, with the unit fee core exchange rate.
fn sell(
    fixture: &mut DatabaseFixture,
    user: AccountId,
    amount: Asset,
    recv: Asset,
) -> protocol::types::object_id::ObjectIdType {
    create_sell_order(
        fixture,
        user,
        amount,
        recv,
        maximum_time(),
        Price::unit_price(AssetId::default()),
    )
    .expect("the C++ dereferences the created limit order")
}

/// The `BOOST_REQUIRE` block before reading a force settlement's id, then the
/// id itself.
fn settle_order_id(result: &OperationResult) -> protocol::types::ids::ForceSettlementId {
    require!(matches!(result, OperationResult::Extendable(_)));
    let OperationResult::Extendable(extension) = result else {
        unreachable!()
    };
    require!(extension.value.new_objects.is_some());
    require!(!extension.value.new_objects.as_ref().unwrap().is_empty());
    protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(result)).unwrap()
}

/// BSIP38 `target_collateral_ratio` test after core-2481: a taker settle order
/// matches multiple maker call orders.
#[test]
fn tcr_test_hf2481_settle_call() {
    let mut fixture = fixture_for("tcr_test_hf2481_settle_call", "force_settle_match_tests");
    advance_to_hf2481(&mut fixture);

    actors!(
        fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer
    );

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let usd_id = bitusd_id;

    set_mcfr(&mut fixture, usd_id, 30); // 3%

    let init_balance = 1_000_000i64;
    for actor in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(actor, core(init_balance)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(5));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // 300% collateral; tcr 170% is lower than 175%
    let call = borrow_with_cr(
        &mut fixture,
        borrower.id,
        bitusd.amount(1000),
        core(15000),
        1700,
    )
    .unwrap();
    let call_id = call.get_id();
    // 310% collateral; tcr 200% > 175%
    let call2 = borrow_with_cr(
        &mut fixture,
        borrower2.id,
        bitusd.amount(1000),
        core(15500),
        2000,
    )
    .unwrap();
    let call2_id = call2.get_id();
    // 500% collateral; no tcr
    let call3 = borrow(&mut fixture, borrower3.id, bitusd.amount(1000), core(25000)).unwrap();
    let call3_id = call3.get_id();

    for borrower in [borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(borrower, seller.id, bitusd.amount(1000))
            .unwrap();
    }

    check_eq!(call_order(&fixture, call_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
    check_eq!(call_order(&fixture, call2_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 15500);
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 3000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower3.id, AssetId::default()), init_balance - 25000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);

    // Adjust the feed to get call and call2 (but not call3) into margin call
    // territory.
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(10));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    // settlement price = 1/10, mssp = 1/11
    let mc = Price::new(core(10 * 175), Asset::new(1 * 100, usd_id));

    // This sell order above MSSP will not be matched with a call
    let sell_high = sell(&mut fixture, seller.id, bitusd.amount(7), core(78));
    check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 7);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 2993);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // This buy order is too low to be matched with a sell order
    let buy_low = sell(&mut fixture, buyer.id, core(80), bitusd.amount(10));
    // This buy order at MSSP will be matched only if no margin call
    let buy_med = sell(&mut fixture, buyer2.id, core(33000), bitusd.amount(3000));
    // This buy order above MSSP will be matched with a sell order
    let buy_high = sell(&mut fixture, buyer3.id, core(111), bitusd.amount(10));

    check_eq!(fixture.get_balance(buyer.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(buyer2.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(buyer3.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(buyer.id, AssetId::default()), init_balance - 80);
    check_eq!(fixture.get_balance(buyer2.id, AssetId::default()), init_balance - 33000);
    check_eq!(fixture.get_balance(buyer3.id, AssetId::default()), init_balance - 111);

    // Neither call nor call2 will be completely filled.
    let match_price = Price::new(bitusd.amount(1), core(11));
    let call_to_cover = call_order(&fixture, call_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    let call2_to_cover = call_order(&fixture, call2_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    check_gt!(call_to_cover, 0);
    check_gt!(call2_to_cover, 0);
    check_lt!(call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_lt!(call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
    // call's TCR is less than call2's, so call covers less.
    check_lt!(call_to_cover, call2_to_cover);

    // Create a force settlement, matched with several call orders
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(700 * 4)).unwrap();
    let settle_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());

    // buy orders won't change
    check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);
    check_eq!(limit_order(&fixture, buy_med).unwrap().for_sale, 33000);
    check_eq!(limit_order(&fixture, buy_high).unwrap().for_sale, 111);

    // the settle order matches call at mssp: 1/11 = 1000/11000
    check!(call_order(&fixture, call_id).is_some());

    let call_to_pay = call_to_cover * 11;
    let call_to_settler = (call_to_cover * 10 * 107 + 99) / 100; // round up
    check_eq!(1000 - call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_eq!(15000 - call_to_pay, call_order(&fixture, call_id).unwrap().collateral);
    check!(
        call_order(&fixture, call_id).unwrap().debt * 10 * 1750
            < call_order(&fixture, call_id).unwrap().collateral * 1000
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);

    // then call2 at mssp
    check!(call_order(&fixture, call2_id).is_some());
    let call2_to_pay = call2_to_cover * 11;
    let call2_to_settler = (call2_to_cover * 10 * 107 + 99) / 100; // round up
    check_eq!(1000 - call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
    check_eq!(15500 - call2_to_pay, call_order(&fixture, call2_id).unwrap().collateral);
    check!(
        call_order(&fixture, call2_id).unwrap().debt * 10 * 2000
            < call_order(&fixture, call2_id).unwrap().collateral * 1000
    );
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);

    // call3 is not in margin call territory so won't be matched
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);

    // check the settle order's balance
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        700 * 4 - call2_to_cover - call_to_cover
    );

    // check seller balance
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 193); // 3000 - 7 - 700*4
    let expected_seller_core_balance = call_to_settler + call2_to_settler;
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        expected_seller_core_balance
    );

    // asset's force_settled_volume does not change
    check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

    fixture.generate_block();
}

/// After core-2481, matching small taker settle orders with a big maker call
/// order; also tests tiny call orders.
#[test]
fn hf2481_small_settle_call() {
    let mut fixture = fixture_for("hf2481_small_settle_call", "force_settle_match_tests");
    advance_to_hf2481(&mut fixture);

    actors!(fixture, seller, borrower, borrower2, borrower3, feedproducer);

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let usd_id = bitusd_id;

    set_mcfr(&mut fixture, usd_id, 30); // 3%

    let init_balance = 1_000_000i64;
    for actor in [borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(actor, core(init_balance)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // 300% collateral; tcr 170% is lower than 175%
    let call = borrow_with_cr(
        &mut fixture,
        borrower.id,
        bitusd.amount(100000),
        core(15000),
        1700,
    )
    .unwrap();
    let call_id = call.get_id();
    // another position with 285% collateral
    let call2 = borrow_with_cr(
        &mut fixture,
        borrower2.id,
        bitusd.amount(7),
        core(1),
        1700,
    )
    .unwrap();
    let call2_id = call2.get_id();
    // yet another position with 285% collateral
    let call3 = borrow_with_cr(
        &mut fixture,
        borrower3.id,
        bitusd.amount(14),
        core(2),
        1700,
    )
    .unwrap();
    let call3_id = call3.get_id();

    fixture
        .transfer(borrower.id, seller.id, bitusd.amount(100000))
        .unwrap();

    // adjust price feed to get call orders into margin call territory
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(10));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    // settlement price = 10/1, mssp = 100/11, mcop = 1000/107, mcpr = 110/107

    check_eq!(call_order(&fixture, call_id).unwrap().debt, 100000);
    check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
    check_eq!(call_order(&fixture, call2_id).unwrap().debt, 7);
    check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 1);
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 14);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 2);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 100000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 1);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 7);
    check_eq!(fixture.get_balance(borrower3.id, AssetId::default()), init_balance - 2);
    check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 14);

    // Create a force settlement, matched with the call orders
    let amount_to_settle = 117i64;
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(amount_to_settle)).unwrap();
    let settle_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle_id).is_none());

    // the settle order matches call2 at mssp: 100/11; call2 is too small so
    // it pays all
    check!(call_order(&fixture, call2_id).is_none());

    // then call3, which has TCR and stays with debt 5, collateral 1
    check!(call_order(&fixture, call3_id).is_some());
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 5);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 1);

    // then call
    check!(call_order(&fixture, call_id).is_some());
    let expected_amount_to_settle = 101i64; // 117 - 7 - 9
    let call_to_settler = expected_amount_to_settle * 107 / 1000; // round down: 10
    let call_to_cover = (call_to_settler * 1000 + 106) / 107; // stabilize: 94
    let call_to_pay = call_to_cover * 11 / 100; // round down: 10
    check_eq!(100000 - call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_eq!(15000 - call_to_pay, call_order(&fixture, call_id).unwrap().collateral);
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);

    // check seller balance
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 99890); // 100000 - 7 - 9 - 94
    let mut expected_seller_core_balance = 1 + 1 + call_to_settler;
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        expected_seller_core_balance
    );
    check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

    // Settle again
    let amount_to_settle2 = 100i64;
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(amount_to_settle2)).unwrap();
    let settle2_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle2_id).is_none());
    check!(call_order(&fixture, call_id).is_some());

    let call_to_settler2 = amount_to_settle2 * 107 / 1000; // round down: 10
    let call_to_cover2 = (call_to_settler2 * 1000 + 106) / 107; // stabilize: 94
    let call_to_pay2 = call_to_cover2 * 11 / 100; // round down: 10
    check_eq!(
        100000 - call_to_cover - call_to_cover2,
        call_order(&fixture, call_id).unwrap().debt
    );
    check_eq!(
        15000 - call_to_pay - call_to_pay2,
        call_order(&fixture, call_id).unwrap().collateral
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 99796); // 100000 - 7 - 9 - 94 - 94
    expected_seller_core_balance += call_to_settler2;
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        expected_seller_core_balance
    );
    check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

    // increase mssr and mcfr: settlement price = 10/1, mssp = 100/13,
    // mcop = 1000/103, mcpr = 130/103
    {
        let uop = make_bitasset_update_op(&fixture, usd_id, |options| {
            options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
            options.extensions.value.margin_call_fee_ratio = Some(270);
        });
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    // Settle again with a much smaller amount
    let amount_to_settle3 = 9i64;
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(amount_to_settle3)).unwrap();
    let settle3_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle3_id).is_none());
    check!(call_order(&fixture, call_id).is_some());

    let call_to_settler3 = amount_to_settle3 * 103 / 1000; // round down: 0
    check_eq!(call_to_settler3, 0);
    // the settle order is cancelled
    check_eq!(
        100000 - call_to_cover - call_to_cover2,
        call_order(&fixture, call_id).unwrap().debt
    );
    check_eq!(
        15000 - call_to_pay - call_to_pay2,
        call_order(&fixture, call_id).unwrap().collateral
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 99796);
    expected_seller_core_balance += call_to_settler3;
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        expected_seller_core_balance
    );
    check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

    // Settle again with a tiny amount that would receive nothing
    let amount_to_settle4 = 5i64;
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(amount_to_settle4)).unwrap();
    let settle4_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle4_id).is_none());
    check!(call_order(&fixture, call_id).is_some());
    // no data change
    check_eq!(
        100000 - call_to_cover - call_to_cover2,
        call_order(&fixture, call_id).unwrap().debt
    );
    check_eq!(
        15000 - call_to_pay - call_to_pay2,
        call_order(&fixture, call_id).unwrap().collateral
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 99796);
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        expected_seller_core_balance
    );
    check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

    fixture.generate_block();
}

/// BSIP38 target_collateral_ratio after core-2481: matching taker call orders
/// with maker settle orders.
#[test]
fn tcr_test_hf2481_call_settle() {
    let mut fixture = fixture_for("tcr_test_hf2481_call_settle", "force_settle_match_tests");
    advance_to_hf2481(&mut fixture);

    actors!(
        fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let usd_id = bitusd_id;

    set_mcfr(&mut fixture, usd_id, 30);

    let init_balance = 1_000_000i64;
    for actor in [buyer.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
        fixture.fund(actor, core(init_balance)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(5));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    let call = borrow_with_cr(
        &mut fixture,
        borrower.id,
        bitusd.amount(1000),
        core(15000),
        1700,
    )
    .unwrap();
    let call_id = call.get_id();
    let call2 = borrow_with_cr(
        &mut fixture,
        borrower2.id,
        bitusd.amount(1000),
        core(15500),
        2000,
    )
    .unwrap();
    let call2_id = call2.get_id();
    let call3 = borrow(&mut fixture, borrower3.id, bitusd.amount(1000), core(25000)).unwrap();
    let call3_id = call3.get_id();
    let call4 = borrow(&mut fixture, borrower4.id, bitusd.amount(10), core(160)).unwrap();
    let call4_id = call4.get_id();

    for borrower in [borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(borrower, seller.id, bitusd.amount(1000))
            .unwrap();
    }

    check_eq!(call_order(&fixture, call_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
    check_eq!(call_order(&fixture, call2_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 15500);
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 3000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower3.id, AssetId::default()), init_balance - 25000);
    check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 160);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 10);

    // This sell order above MSSP will not be matched with a call
    let sell_high = sell(&mut fixture, seller.id, bitusd.amount(7), core(78));
    check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 7);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 2993);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // This buy order is too low to be matched with a sell order
    let buy_low = sell(&mut fixture, buyer.id, core(80), bitusd.amount(10));
    check_eq!(fixture.get_balance(buyer.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(buyer.id, AssetId::default()), init_balance - 80);

    // A sell order matched with several call orders later, price 1/9
    let sell_id = sell(&mut fixture, seller.id, bitusd.amount(500), core(4500));
    check_eq!(limit_order(&fixture, sell_id).unwrap().for_sale, 500);

    // Create a force settlement, matched with several call orders later
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(2400)).unwrap();
    let settle_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());

    // prepare the feed to get call and call2 (but not call3) into margin call
    // territory
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(10));
    let mc = Price::new(core(10 * 175), Asset::new(1 * 100, usd_id));

    let match_price = &limit_order(&fixture, sell_id).unwrap().sell_price * &ratio(107, 110);
    let mut call_to_cover = call_order(&fixture, call_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    let mut call2_to_cover = call_order(&fixture, call2_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    check_gt!(call_to_cover, 0);
    check_gt!(call2_to_cover, 0);
    check_lt!(call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_lt!(call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
    check_lt!(call_to_cover, call2_to_cover);

    let mut call2_copy = call_order(&fixture, call2_id).unwrap();

    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    // settlement price = 1/10, mssp = 1/11, mcop = 10/107, mcpr = 110/107

    // firstly the limit order matches call, at the limit order's price: 1/9
    check!(call_order(&fixture, call_id).is_some());
    let call_to_pay = (call_to_cover * 9 * 110 + 106) / 107; // round up
    check_eq!(1000 - call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_eq!(15000 - call_to_pay, call_order(&fixture, call_id).unwrap().collateral);
    check!(
        call_order(&fixture, call_id).unwrap().debt * 10 * 1750
            < call_order(&fixture, call_id).unwrap().collateral * 1000
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);

    // then the limit order matches call2, at 1/9; if the limit is big enough
    // call2 receives call2_to_cover, but it isn't
    check!(call_order(&fixture, call2_id).is_some());
    call2_to_cover = 500 - call_to_cover;
    let call2_to_pay = call2_to_cover * 9 * 110 / 107; // round down
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);

    // call4 matches the settle order; it has no tcr, so it is fully closed
    // at match price 1/11
    check!(call_order(&fixture, call4_id).is_none());
    check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 110);
    check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 10);

    // call2 is still in margin call territory; it matches the settle order
    let call_pays_price = Price::new(Asset::new(1, usd_id), core(11));
    call2_copy.debt -= call2_to_cover;
    call2_copy.collateral -= call2_to_pay;
    let call2_to_cover2 = call2_copy
        .get_max_debt_to_cover(call_pays_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    check_gt!(call2_to_cover2, 0);
    let call2_to_pay2 = call2_to_cover2 * 11;
    check_eq!(
        1000 - call2_to_cover - call2_to_cover2,
        call_order(&fixture, call2_id).unwrap().debt
    );
    check_eq!(
        15500 - call2_to_pay - call2_to_pay2,
        call_order(&fixture, call2_id).unwrap().collateral
    );

    // call3 is not in margin call territory
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);

    // sell_id is completely filled
    check!(limit_order(&fixture, sell_id).is_none());
    // settle order is not fully filled
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());

    // check seller balance
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 93); // 3000 - 7 - 500 - 2400
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        4500 + 107 + (call2_to_cover2 * 107 + 9) / 10 // round up
    );

    // buy_low's price is too low to be matched
    check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);

    // Cannot reduce CR of a call order to trigger a margin call but not get
    // fully filled and end with CR <= ICR
    check_throw!(try_borrow_with_target(
        &mut fixture,
        borrower.id,
        Asset::new(10000, usd_id),
        core(160000),
        Some(1700)
    ));

    // Cannot create a new call order that is partially called instantly if
    // final CR <= ICR
    check_throw!(try_borrow_with_target(
        &mut fixture,
        borrower4.id,
        Asset::new(10000, usd_id),
        core(160000),
        Some(1700)
    ));

    // Cannot create a new call order that is undercollateralized
    check_throw!(try_borrow(
        &mut fixture,
        borrower4.id,
        Asset::new(10, usd_id),
        core(10)
    ));

    // Cannot reduce CR of a call order to make it undercollateralized
    check_throw!(try_borrow(
        &mut fixture,
        borrower3.id,
        Asset::new(0, usd_id),
        core(-24000)
    ));

    // Cannot create a new call order that would trigger a black swan event
    check_throw!(try_borrow(
        &mut fixture,
        borrower4.id,
        Asset::new(10000, usd_id),
        core(10000)
    ));

    // Able to reduce CR of a call order to trigger a margin call if final CR
    // is above ICR
    borrow_with_cr(&mut fixture, borrower.id, Asset::new(10, usd_id), core(0), 1700);
    // Able to create a new call order that is partially called instantly if
    // final CR is above ICR
    borrow_with_cr(&mut fixture, borrower4.id, Asset::new(10, usd_id), core(160), 1700);

    fixture.generate_block();
}

/// Request force settlement before the hardfork, match taker call orders with
/// maker settle orders at hardfork time.
#[test]
fn hf2481_cross_test() {
    let mut fixture = fixture_for("hf2481_cross_test", "force_settle_match_tests");
    let mi = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hf = hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hf.sec_since_epoch() - mi), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(
        fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let usd_id = bitusd_id;

    {
        let uop = make_bitasset_update_op(&fixture, usd_id, |options| {
            options.feed_lifetime_sec = mi * 10;
            options.force_settlement_delay_sec = mi * 10;
            options.extensions.value.margin_call_fee_ratio = Some(30);
        });
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    let init_balance = 1_000_000i64;
    for actor in [buyer.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
        fixture.fund(actor, core(init_balance)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(5));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    let call = borrow_with_cr(
        &mut fixture,
        borrower.id,
        bitusd.amount(1000),
        core(15000),
        1700,
    )
    .unwrap();
    let call_id = call.get_id();
    let call2 = borrow_with_cr(
        &mut fixture,
        borrower2.id,
        bitusd.amount(1000),
        core(15500),
        2000,
    )
    .unwrap();
    let call2_id = call2.get_id();
    let call3 = borrow(&mut fixture, borrower3.id, bitusd.amount(1000), core(25000)).unwrap();
    let call3_id = call3.get_id();
    let call4 = borrow(&mut fixture, borrower4.id, bitusd.amount(10), core(160)).unwrap();
    let call4_id = call4.get_id();

    for borrower in [borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(borrower, seller.id, bitusd.amount(1000))
            .unwrap();
    }

    check_eq!(call_order(&fixture, call_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
    check_eq!(call_order(&fixture, call2_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 15500);
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 3000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower3.id, AssetId::default()), init_balance - 25000);
    check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 160);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 10);

    let sell_high = sell(&mut fixture, seller.id, bitusd.amount(7), core(78));
    check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 7);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 2993);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    let buy_low = sell(&mut fixture, buyer.id, core(80), bitusd.amount(10));
    check_eq!(fixture.get_balance(buyer.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(buyer.id, AssetId::default()), init_balance - 80);

    let sell_id = sell(&mut fixture, seller.id, bitusd.amount(500), core(4500));
    check_eq!(limit_order(&fixture, sell_id).unwrap().for_sale, 500);

    let result = force_settle(&mut fixture, seller.id, bitusd.amount(2400)).unwrap();
    let settle_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        2400
    );

    current_feed.settlement_price = Price::new(bitusd.amount(1), core(10));
    let mc = Price::new(core(10 * 175), Asset::new(1 * 100, usd_id));

    let match_price = &limit_order(&fixture, sell_id).unwrap().sell_price * &ratio(107, 110);
    let call_to_cover = call_order(&fixture, call_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    let mut call2_to_cover = call_order(&fixture, call2_id)
        .unwrap()
        .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    check_gt!(call_to_cover, 0);
    check_gt!(call2_to_cover, 0);
    check_lt!(call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_lt!(call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
    check_lt!(call_to_cover, call2_to_cover);

    let mut call2_copy = call_order(&fixture, call2_id).unwrap();

    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    // settlement price = 1/10, mssp = 1/11, mcop = 10/107, mcpr = 110/107

    fixture.generate_block();

    // firstly the limit order matches call, at the limit order's price: 1/9
    check!(call_order(&fixture, call_id).is_some());
    let call_to_pay = (call_to_cover * 9 * 110 + 106) / 107; // round up
    check_eq!(1000 - call_to_cover, call_order(&fixture, call_id).unwrap().debt);
    check_eq!(15000 - call_to_pay, call_order(&fixture, call_id).unwrap().collateral);
    check!(
        call_order(&fixture, call_id).unwrap().debt * 10 * 1750
            < call_order(&fixture, call_id).unwrap().collateral * 1000
    );
    check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);

    // then the limit order matches call2
    check!(call_order(&fixture, call2_id).is_some());
    call2_to_cover = 500 - call_to_cover;
    let call2_to_pay = call2_to_cover * 9 * 110 / 107; // round down
    check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);

    // sell_id is completely filled
    check!(limit_order(&fixture, sell_id).is_none());

    // all call orders are still there
    check!(call_order(&fixture, call_id).is_some());
    check!(call_order(&fixture, call2_id).is_some());
    check!(call_order(&fixture, call3_id).is_some());
    check!(call_order(&fixture, call4_id).is_some());

    check_eq!(1000 - call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
    check_eq!(15500 - call2_to_pay, call_order(&fixture, call2_id).unwrap().collateral);

    // settle order does not change
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        2400
    );

    // check borrower4's balances
    check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 160);
    check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 10);

    // check seller balance
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 93); // 3000 - 7 - 500 - 2400
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 4500); // 500*9

    // call3 is not in margin call territory
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);

    // buy_low's price is too low to be matched
    check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);

    // pass the hard fork time
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // call4 matches the settle order; no tcr so it is fully closed at 1/11
    check!(call_order(&fixture, call4_id).is_none());
    check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 110);
    check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 10);

    // call2 still in margin call territory matches the settle order
    let call_pays_price = Price::new(Asset::new(1, usd_id), core(11));
    call2_copy.debt -= call2_to_cover;
    call2_copy.collateral -= call2_to_pay;
    let call2_to_cover2 = call2_copy
        .get_max_debt_to_cover(call_pays_price, current_feed.settlement_price, 1750, Some(mc))
        .unwrap();
    check_gt!(call2_to_cover2, 0);
    let call2_to_pay2 = call2_to_cover2 * 11;
    check_eq!(
        1000 - call2_to_cover - call2_to_cover2,
        call_order(&fixture, call2_id).unwrap().debt
    );
    check_eq!(
        15500 - call2_to_pay - call2_to_pay2,
        call_order(&fixture, call2_id).unwrap().collateral
    );

    // call3 is not in margin call territory
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);

    // settle order is not fully filled
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        2400 - 10 - call2_to_cover2
    );

    // check seller balance
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 93); // 3000 - 7 - 500 - 2400
    check_eq!(
        fixture.get_balance(seller.id, AssetId::default()),
        4500 + 107 + (call2_to_cover2 * 107 + 9) / 10 // round up
    );

    // buy_low's price is too low to be matched
    check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);

    fixture.generate_block();
}

/// Matching taker call orders with maker settle orders, triggering a black
/// swan event. Three passes: no matching limit order, a small one, a big one.
#[test]
fn call_settle_blackswan() {
    let mut fixture = fixture_for("call_settle_blackswan", "force_settle_match_tests");
    advance_to_hf2481(&mut fixture);

    for _i in 0..3 {
        fixture.set_expiration();

        actors!(
            fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, borrower5,
            feedproducer
        );

        let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
        let bitusd = fixture.asset(bitusd_id).unwrap().clone();
        let usd_id = bitusd_id;

        set_mcfr(&mut fixture, usd_id, 30);

        let init_balance = 1_000_000i64;
        for actor in [
            buyer.id,
            borrower.id,
            borrower2.id,
            borrower3.id,
            borrower4.id,
            borrower5.id,
        ] {
            fixture.fund(actor, core(init_balance)).unwrap();
        }
        update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

        let mut current_feed = protocol::asset::asset::PriceFeed::default();
        current_feed.maintenance_collateral_ratio = 1750;
        current_feed.maximum_short_squeeze_ratio = 1100;
        current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
        publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

        let call = borrow_with_cr(
            &mut fixture,
            borrower.id,
            bitusd.amount(100000),
            core(15000),
            1700,
        )
        .unwrap();
        let call_id = call.get_id();
        let call2 = borrow_with_cr(
            &mut fixture,
            borrower2.id,
            bitusd.amount(100000),
            core(15500),
            2000,
        )
        .unwrap();
        let call2_id = call2.get_id();
        let call3 = borrow(&mut fixture, borrower3.id, bitusd.amount(100000), core(25000)).unwrap();
        let call3_id = call3.get_id();
        let call4 = borrow(&mut fixture, borrower4.id, bitusd.amount(1000), core(160)).unwrap();
        let call4_id = call4.get_id();
        let call5 = borrow(&mut fixture, borrower5.id, bitusd.amount(100000), core(45000)).unwrap();
        let call5_id = call5.get_id();

        for borrower in [borrower.id, borrower2.id, borrower3.id] {
            fixture
                .transfer(borrower, seller.id, bitusd.amount(100000))
                .unwrap();
        }

        check_eq!(call_order(&fixture, call_id).unwrap().debt, 100000);
        check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
        check_eq!(call_order(&fixture, call2_id).unwrap().debt, 100000);
        check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 15500);
        check_eq!(call_order(&fixture, call3_id).unwrap().debt, 100000);
        check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 25000);
        check_eq!(fixture.get_balance(seller.id, bitusd_id), 300000);
        check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
        check_eq!(fixture.get_balance(borrower.id, AssetId::default()), init_balance - 15000);
        check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
        check_eq!(fixture.get_balance(borrower3.id, AssetId::default()), init_balance - 25000);
        check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 160);
        check_eq!(fixture.get_balance(borrower5.id, AssetId::default()), init_balance - 45000);
        check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
        check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);
        check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);
        check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 1000);
        check_eq!(fixture.get_balance(borrower5.id, bitusd_id), 100000);

        let mut expected_seller_usd_balance = 300000i64;

        // This sell order above the MCOP will not be matched with a call
        let sell_high = sell(&mut fixture, seller.id, bitusd.amount(700), core(150));
        check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 700);
        expected_seller_usd_balance -= 700;
        check_eq!(fixture.get_balance(seller.id, bitusd_id), expected_seller_usd_balance);
        check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

        // This buy order is too low to be matched with a sell order
        let buy_low = sell(&mut fixture, buyer.id, core(80), bitusd.amount(1000));
        check_eq!(fixture.get_balance(buyer.id, bitusd_id), 0);
        check_eq!(fixture.get_balance(buyer.id, AssetId::default()), init_balance - 80);

        // A sell order matched with several call orders later, price 100/9
        let sell_id = sell(&mut fixture, seller.id, bitusd.amount(100000), core(9000));
        check_eq!(limit_order(&fixture, sell_id).unwrap().for_sale, 100000);
        expected_seller_usd_balance -= 100000;

        // Another sell order, matched in passes 1 and 2
        let mut sell_swan: Option<protocol::types::object_id::ObjectIdType> = None;
        if _i == 1 {
            sell_swan = Some(sell(&mut fixture, seller.id, bitusd.amount(100), core(21)));
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 100);
            expected_seller_usd_balance -= 100;
        } else if _i == 2 {
            sell_swan = Some(sell(&mut fixture, seller.id, bitusd.amount(10000), core(2100)));
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 10000);
            expected_seller_usd_balance -= 10000;
        }

        // A force settlement, matched with several call orders later
        let result = force_settle(&mut fixture, seller.id, bitusd.amount(40000)).unwrap();
        let settle_id = settle_order_id(&result);
        check!(crate::helpers::settle_order(&fixture, settle_id).is_some());
        expected_seller_usd_balance -= 40000;

        // Another force settlement
        let result = force_settle(&mut fixture, seller.id, bitusd.amount(10000)).unwrap();
        let settle2_id = settle_order_id(&result);
        check!(crate::helpers::settle_order(&fixture, settle2_id).is_some());
        expected_seller_usd_balance -= 10000;

        // The third force settlement, which is small
        let result = force_settle(&mut fixture, seller.id, bitusd.amount(3)).unwrap();
        let settle3_id = settle_order_id(&result);
        check!(crate::helpers::settle_order(&fixture, settle3_id).is_some());
        expected_seller_usd_balance -= 3;

        check_eq!(fixture.get_balance(seller.id, bitusd_id), expected_seller_usd_balance);
        check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

        // The fourth force settlement, a little bigger but still small
        let result = force_settle(&mut fixture, seller.id, bitusd.amount(5)).unwrap();
        let settle4_id = settle_order_id(&result);
        check!(crate::helpers::settle_order(&fixture, settle4_id).is_some());
        expected_seller_usd_balance -= 5;

        check_eq!(fixture.get_balance(seller.id, bitusd_id), expected_seller_usd_balance);
        check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

        let mut call_copy = call_order(&fixture, call_id).unwrap();
        let mut call2_copy = call_order(&fixture, call2_id).unwrap();
        let call3_copy = call_order(&fixture, call3_id).unwrap();
        let call4_copy = call_order(&fixture, call4_id).unwrap();
        let call5_copy = call_order(&fixture, call5_id).unwrap();

        // prepare the feed to get call..call4 (but not call5) into margin call
        // territory
        current_feed.settlement_price = Price::new(bitusd.amount(100), core(20));
        let mc = Price::new(core(20 * 175), Asset::new(100 * 100, usd_id));

        let match_price = &limit_order(&fixture, sell_id).unwrap().sell_price * &ratio(107, 110);
        let call_to_cover = call_copy
            .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
            .unwrap();
        let mut call2_to_cover = call2_copy
            .get_max_debt_to_cover(match_price, current_feed.settlement_price, 1750, Some(mc))
            .unwrap();
        check_gt!(call_to_cover, 0);
        check_gt!(call2_to_cover, 0);
        check_lt!(call_to_cover, call_order(&fixture, call_id).unwrap().debt);
        check_lt!(call2_to_cover, call_order(&fixture, call2_id).unwrap().debt);
        check_lt!(call_to_cover, call2_to_cover);

        publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
        // settlement price = 100/20, mssp = 100/22, mcop = 500/107,
        // mcpr = 110/107

        let mut expected_margin_call_fees = 0i64;

        // firstly the sell limit order matches call, at 100/9
        let call_to_pay = (call_to_cover * 99 + 1069) / 1070; // round up
        call_copy.debt -= call_to_cover;
        call_copy.collateral -= call_to_pay;
        let sell_receives1 = (call_to_cover * 9 + 99) / 100; // round up
        let margin_call_fee_limit_1 = call_to_pay - sell_receives1;
        expected_margin_call_fees += margin_call_fee_limit_1;

        // then call2, at 100/9
        call2_to_cover = 100000 - call_to_cover;
        let sell_receives2 = call2_to_cover * 9 / 100; // round down
        let call2_to_cover_old = call2_to_cover;
        call2_to_cover = (sell_receives2 * 100 + 8) / 9; // stabilize
        let call2_to_pay = call2_to_cover * 99 / 1070; // round down
        let sell_refund = call2_to_cover_old - call2_to_cover;
        call2_copy.debt -= call2_to_cover;
        call2_copy.collateral -= call2_to_pay;
        let margin_call_fee_limit_2 = call2_to_pay - sell_receives2;
        expected_margin_call_fees += margin_call_fee_limit_2;

        // sell_id is completely filled
        check!(limit_order(&fixture, sell_id).is_none());

        // call4 has the lowest CR; it matches the settle order and is fully
        // closed, losing all 160 collateral.
        let settle_receives4 = 156i64; // round_up(1000 * 214 / 1375)
        let margin_call_fee_settle_4 = 4i64; // 160 - 156
        expected_margin_call_fees += margin_call_fee_settle_4;
        check_eq!(fixture.get_balance(borrower4.id, AssetId::default()), init_balance - 160);
        check_eq!(fixture.get_balance(borrower4.id, bitusd_id), 1000);

        // now call2 has the lowest CR; the settle orders are too small to
        // fill it
        let mut call2_to_cover1 = 39000i64; // 40000 - 1000
        let settle_receives2 = call2_to_cover1 * call2_copy.collateral * 107
            / (call2_copy.debt * 110); // round down
        let call2_to_cover1_old = call2_to_cover1;
        call2_to_cover1 = (settle_receives2 * call2_copy.debt * 110
            + call2_copy.collateral * 107
            - 1)
            / (call2_copy.collateral * 107);
        let call2_to_pay1 = call2_to_cover1 * call2_copy.collateral / call2_copy.debt; // round down
        let settle_refund = call2_to_cover1_old - call2_to_cover1;
        let margin_call_fee_settle_2 = call2_to_pay1 - settle_receives2;
        expected_margin_call_fees += margin_call_fee_settle_2;

        call2_copy.debt -= call2_to_cover1;
        call2_copy.collateral -= call2_to_pay1;

        // call2 matches the other settle order
        let mut call2_to_cover2 = 10000i64;
        let settle2_receives2 = call2_to_cover2 * call2_copy.collateral * 107
            / (call2_copy.debt * 110); // round down
        let call2_to_cover2_old = call2_to_cover2;
        call2_to_cover2 = (settle2_receives2 * call2_copy.debt * 110
            + call2_copy.collateral * 107
            - 1)
            / (call2_copy.collateral * 107);
        let call2_to_pay2 = call2_to_cover2 * call2_copy.collateral / call2_copy.debt; // round down
        let settle2_refund = call2_to_cover2_old - call2_to_cover2;
        let margin_call_fee_settle2_2 = call2_to_pay2 - settle2_receives2;
        expected_margin_call_fees += margin_call_fee_settle2_2;

        call2_copy.debt -= call2_to_cover2;
        call2_copy.collateral -= call2_to_pay2;

        // settle orders are fully filled; settle3 and settle4 are cancelled
        check!(crate::helpers::settle_order(&fixture, settle_id).is_none());
        check!(crate::helpers::settle_order(&fixture, settle2_id).is_none());
        check!(crate::helpers::settle_order(&fixture, settle3_id).is_none());
        let settle3_refund = 3i64;
        check!(crate::helpers::settle_order(&fixture, settle4_id).is_none());
        let settle4_refund = 5i64;

        // black swan event occurs
        check!(bitasset_data(&fixture, usd_id).is_globally_settled());
        check!(call_order(&fixture, call_id).is_none());
        check!(call_order(&fixture, call2_id).is_none());
        check!(call_order(&fixture, call3_id).is_none());
        check!(call_order(&fixture, call4_id).is_none());
        check!(call_order(&fixture, call5_id).is_none());

        let mut expected_gs_fund = 0i64;

        // call2 has the lowest CR below required
        let call2_to_gs_fund = (call2_copy.collateral * 10 + 10) / 11; // round up
        let margin_call_fee_gs_2 = call2_copy.collateral - call2_to_gs_fund;
        expected_margin_call_fees += margin_call_fee_gs_2;
        expected_gs_fund += call2_to_gs_fund;

        check_eq!(fixture.get_balance(borrower2.id, AssetId::default()), init_balance - 15500);
        check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);

        // call3 is in margin call territory
        let call3_to_pay_gs =
            (call3_copy.debt * call2_copy.collateral + call2_copy.debt - 1) / call2_copy.debt;
        let call3_to_gs_fund = (call3_copy.debt * call2_copy.collateral * 10
            + call2_copy.debt * 11
            - 1)
            / (call2_copy.debt * 11);
        let margin_call_fee_gs_3 = call3_to_pay_gs - call3_to_gs_fund;
        expected_margin_call_fees += margin_call_fee_gs_3;
        expected_gs_fund += call3_to_gs_fund;

        check_eq!(
            fixture.get_balance(borrower3.id, AssetId::default()),
            init_balance - call3_to_pay_gs
        );
        check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);

        // call is not in margin call territory
        let call_to_gs_fund = (call_copy.debt * call2_copy.collateral * 10
            + call2_copy.debt * 11
            - 1)
            / (call2_copy.debt * 11);
        let call_to_pay_gs = call_to_gs_fund;
        expected_gs_fund += call_to_gs_fund;

        check_eq!(
            fixture.get_balance(borrower.id, AssetId::default()),
            init_balance - call_to_pay - call_to_pay_gs
        );
        check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);

        // call5 is not in margin call territory
        let call5_to_gs_fund = (call5_copy.debt * call2_copy.collateral * 10
            + call2_copy.debt * 11
            - 1)
            / (call2_copy.debt * 11);
        let call5_to_pay_gs = call5_to_gs_fund;
        expected_gs_fund += call5_to_gs_fund;

        check_eq!(
            fixture.get_balance(borrower5.id, AssetId::default()),
            init_balance - call5_to_pay_gs
        );
        check_eq!(fixture.get_balance(borrower5.id, bitusd_id), 100000);

        // check seller balance
        expected_seller_usd_balance +=
            sell_refund + settle_refund + settle2_refund + settle3_refund + settle4_refund;
        let expected_seller_core_balance = sell_receives1
            + sell_receives2
            + settle_receives4
            + settle_receives2
            + settle2_receives2;
        check_eq!(fixture.get_balance(seller.id, bitusd_id), expected_seller_usd_balance);
        check_eq!(
            fixture.get_balance(seller.id, AssetId::default()),
            expected_seller_core_balance
        );

        // unmatched orders
        check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);
        check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 700);
        if _i == 1 {
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 100);
        } else if _i == 2 {
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 10000);
        }

        // check gs fund
        check_eq!(bitasset_data(&fixture, usd_id).settlement_fund, expected_gs_fund);
        check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);

        // check margin call fees
        check_eq!(
            dynamic_data(&fixture, usd_id).accumulated_collateral_fees,
            expected_margin_call_fees
        );

        fixture.generate_block();

        // Check again after the block
        check_eq!(limit_order(&fixture, buy_low).unwrap().for_sale, 80);
        check_eq!(limit_order(&fixture, sell_high).unwrap().for_sale, 700);
        if _i == 1 {
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 100);
        } else if _i == 2 {
            check_eq!(limit_order(&fixture, sell_swan.unwrap()).unwrap().for_sale, 10000);
        }
        check_eq!(bitasset_data(&fixture, usd_id).settlement_fund, expected_gs_fund);
        check_eq!(bitasset_data(&fixture, usd_id).force_settled_volume, 0);
        check_eq!(
            dynamic_data(&fixture, usd_id).accumulated_collateral_fees,
            expected_margin_call_fees
        );

        // reset
        fixture.pop_block().unwrap();
    }
}

/// Match taker call orders with maker settle orders, then taker call orders
/// with maker limit orders again.
#[test]
fn call_settle_limit_settle() {
    let mut fixture = fixture_for("call_settle_limit_settle", "force_settle_match_tests");
    advance_to_hf2481(&mut fixture);

    actors!(
        fixture, buyer, seller, seller2, borrower, borrower2, borrower3, feedproducer
    );

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let usd_id = bitusd_id;
    let core_id = AssetId::default();

    set_mcfr(&mut fixture, usd_id, 30);

    let init_balance = 1_000_000i64;
    for actor in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(actor, core(init_balance)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    let call = borrow_with_cr(
        &mut fixture,
        borrower.id,
        bitusd.amount(100000),
        core(15000),
        1700,
    )
    .unwrap();
    let call_id = call.get_id();
    let call2 = borrow(&mut fixture, borrower2.id, bitusd.amount(100000), core(18000)).unwrap();
    let call2_id = call2.get_id();
    let call3 = borrow(&mut fixture, borrower3.id, bitusd.amount(100000), core(40000)).unwrap();
    let call3_id = call3.get_id();

    fixture
        .transfer(borrower.id, seller.id, bitusd.amount(100000))
        .unwrap();
    fixture
        .transfer(borrower2.id, seller.id, bitusd.amount(100000))
        .unwrap();
    fixture
        .transfer(borrower3.id, seller2.id, bitusd.amount(100000))
        .unwrap();

    check_eq!(call_order(&fixture, call_id).unwrap().debt, 100000);
    check_eq!(call_order(&fixture, call_id).unwrap().collateral, 15000);
    check_eq!(call_order(&fixture, call2_id).unwrap().debt, 100000);
    check_eq!(call_order(&fixture, call2_id).unwrap().collateral, 18000);
    check_eq!(call_order(&fixture, call3_id).unwrap().debt, 100000);
    check_eq!(call_order(&fixture, call3_id).unwrap().collateral, 40000);
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 200000);
    check_eq!(fixture.get_balance(seller.id, core_id), 0);
    check_eq!(fixture.get_balance(seller2.id, bitusd_id), 100000);
    check_eq!(fixture.get_balance(seller2.id, core_id), 0);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_balance - 15000);
    check_eq!(fixture.get_balance(borrower2.id, core_id), init_balance - 18000);
    check_eq!(fixture.get_balance(borrower3.id, core_id), init_balance - 40000);
    check_eq!(fixture.get_balance(borrower.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower2.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(borrower3.id, bitusd_id), 0);

    // A sell order that would trigger a black swan event if matched, price
    // 100/16
    let sell_swan = sell(&mut fixture, seller2.id, bitusd.amount(10000), core(1600));
    check_eq!(limit_order(&fixture, sell_swan).unwrap().for_sale, 10000);

    // A force settlement, matched with several call orders later
    let result = force_settle(&mut fixture, seller.id, bitusd.amount(200000)).unwrap();
    let settle_id = settle_order_id(&result);
    check!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        200000
    );

    // Check balances
    check_eq!(fixture.get_balance(seller.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), 0);
    check_eq!(fixture.get_balance(seller2.id, bitusd_id), 90000);
    check_eq!(fixture.get_balance(seller2.id, core_id), 0);

    // adjust the price feed to get call and call2 (but not call3) into margin
    // call territory
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(16));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    // settlement price = 100/16, mssp = 1000/176, mcop = 625/107,
    // mcpr = 110/107

    let check_result = |fixture: &DatabaseFixture| {
        // matching call with sell_swan would trigger a black swan, so it is
        // skipped; call is matched with settle and fully filled
        check!(call_order(fixture, call_id).is_none());
        // call2 matches sell_swan, which is fully filled
        check!(limit_order(fixture, sell_swan).is_none());
        // then call2 matches settle and is fully filled
        check!(call_order(fixture, call2_id).is_none());
        // the settle order is not fully filled
        check_eq!(
            crate::helpers::settle_order(fixture, settle_id)
                .unwrap()
                .balance
                .amount
                .get(),
            10000
        );
        // no change to call3
        check_eq!(call_order(fixture, call3_id).unwrap().debt, 100000);
        check_eq!(call_order(fixture, call3_id).unwrap().collateral, 40000);
        // black swan event did not occur
        check!(!bitasset_data(fixture, usd_id).is_globally_settled());
        // check balances
        check_eq!(fixture.get_balance(seller.id, usd_id), 0);
        check_eq!(fixture.get_balance(seller.id, core_id), 14591 + 15408);
        check_eq!(fixture.get_balance(seller2.id, usd_id), 90000);
        check_eq!(fixture.get_balance(seller2.id, core_id), 1600);
        check_eq!(fixture.get_balance(borrower.id, core_id), init_balance - 15000);
        check_eq!(
            fixture.get_balance(borrower2.id, core_id),
            init_balance - 1644 - 15840
        );
        check_eq!(fixture.get_balance(borrower3.id, core_id), init_balance - 40000);
    };

    check_result(&fixture);

    fixture.generate_block();

    check_result(&fixture);
}
