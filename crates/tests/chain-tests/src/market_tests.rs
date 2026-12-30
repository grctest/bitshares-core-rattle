//! Port of `tests/tests/market_tests.cpp`.

use chain_core::account::AccountObject;
use chain_core::asset::AssetObject;
use chain_core::helpers::TimePointSec;
use chain_core::market::{CallOrderObject, LimitOrderObject};
use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::types::ids::{AccountId, AssetId};

use crate::helpers::{
    borrow, create_bitasset_default, create_sell_order, force_settle, publish_feed,
    update_feed_producers,
};

fn balance(fixture: &DatabaseFixture, who: AccountId, asset: AssetId) -> i64 {
    fixture.db.get_balance(who, asset).unwrap().amount.get()
}

fn call_state(fixture: &DatabaseFixture, id: chain_core::prelude::ObjectIdType) -> (i64, i64) {
    let call = fixture.db.get::<CallOrderObject>(id).unwrap();
    (call.debt, call.collateral)
}

fn feed(fixture: &mut DatabaseFixture, asset: AssetId, base: i64, quote: i64) {
    let asset_object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
    let core_object = fixture
        .db
        .get::<AssetObject>(AssetId::default().to_object_id())
        .unwrap()
        .clone();
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(asset_object.amount(base), core_object.amount(quote));
    publish_feed(fixture, asset, asset_object.issuer, &current, None);
}

/// `market_tests/issue_338_etc`.
#[test]
fn issue_338_etc() {
    let mut fixture = DatabaseFixture::for_test("issue_338_etc", "market_tests");
    fixture
        .generate_blocks_until(
            chain_core::hardfork::hardfork_615_time(),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let accounts = [
        "buyer", "seller", "borrower", "borrower2", "borrower3", "feedproducer",
    ];
    let key = fixture.committee_key.clone();
    let mut ids = std::collections::BTreeMap::new();
    for name in accounts {
        ids.insert(name, fixture.create_account(name, key.clone()).unwrap());
    }
    let buyer = ids["buyer"];
    let seller = ids["seller"];
    let borrower = ids["borrower"];
    let borrower2 = ids["borrower2"];
    let borrower3 = ids["borrower3"];
    let feedproducer = ids["feedproducer"];

    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(core.to_object_id()).unwrap().clone();

    let init_balance = 1_000_000i64;
    for who in [buyer, borrower, borrower2, borrower3] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer]);

    feed(&mut fixture, usd, 1, 5);

    // 300% collateral.
    let call = borrow(&mut fixture, borrower, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    // 310%.
    let call2 = borrow(&mut fixture, borrower2, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    // 320%.
    let call3 = borrow(&mut fixture, borrower3, usd_object.amount(1000), Asset::new(16000, core)).unwrap();
    let call3_id = call3.base.id;
    fixture.transfer(borrower, seller, usd_object.amount(1000)).unwrap();

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(balance(&fixture, seller, usd), 1000);
    assert_eq!(balance(&fixture, seller, core), 0);

    // Move the call order into margin-call territory.
    feed(&mut fixture, usd, 1, 10);

    // These orders are not matched (issue 606).
    let sell_low = create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_high = create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med = create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(60, core), maximum_time(), Price::unit_price(core)).unwrap();

    for order in [sell_med, sell_high, sell_low] {
        let object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
        fixture.cancel_limit_order(&object).unwrap();
    }

    // An incoming limit order is filled at the requested price (issue 338).
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(60, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 993);
    assert_eq!(balance(&fixture, seller, core), 60);
    assert_eq!(call_state(&fixture, call_id), (993, 14940));

    let buy_low = create_sell_order(&mut fixture, buyer, Asset::new(90, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    // The margin call takes precedence.
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(60, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 986);
    assert_eq!(balance(&fixture, seller, core), 120);
    assert_eq!(call_state(&fixture, call_id), (986, 14880));

    let buy_med = create_sell_order(&mut fixture, buyer, Asset::new(105, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(70, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 979);
    assert_eq!(balance(&fixture, seller, core), 190);
    assert_eq!(call_state(&fixture, call_id), (979, 14810));

    let buy_high = create_sell_order(&mut fixture, buyer, Asset::new(115, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    // The margin call still has precedence (issue 625).
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(77, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 972);
    assert_eq!(balance(&fixture, seller, core), 267);
    assert_eq!(call_state(&fixture, call_id), (972, 14733));

    for order in [buy_high, buy_med, buy_low] {
        let object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
        fixture.cancel_limit_order(&object).unwrap();
    }

    // Call with more USD.
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(700), Asset::new(7700, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 272);
    assert_eq!(balance(&fixture, seller, core), 7967);
    assert_eq!(call_state(&fixture, call_id), (272, 7033));

    // Still matches the first call order (issue 343).
    assert!(create_sell_order(&mut fixture, seller, usd_object.amount(10), Asset::new(110, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller, usd), 262);
    assert_eq!(balance(&fixture, seller, core), 8077);
    assert_eq!(call_state(&fixture, call_id), (262, 6923));

    // Force settle.
    force_settle(&mut fixture, seller, usd_object.amount(10)).unwrap();
    assert_eq!(balance(&fixture, seller, usd), 252);
    assert_eq!(balance(&fixture, seller, core), 8077);
    assert_eq!(call_state(&fixture, call_id), (262, 6923));

    // Generate blocks so the settle order executes.
    fixture
        .generate_blocks_until(
            TimePointSec::new(chain_core::hardfork::hardfork_615_time().sec_since_epoch() + 25 * 3600),
            true,
            SKIP_ALL,
        )
        .unwrap();
    assert_eq!(balance(&fixture, seller, usd), 252);
    assert_eq!(balance(&fixture, seller, core), 8177);
    assert_eq!(call_state(&fixture, call_id), (262, 6923));
    assert_eq!(call_state(&fixture, call2_id), (990, 15400));

    fixture.set_expiration();
    update_feed_producers(&mut fixture, usd, &[feedproducer]);

    // Move call2 into black-swan territory, but not the first call order.
    feed(&mut fixture, usd, 1, 20);
    let bitasset_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    assert!(!fixture.db.get::<chain_core::asset::AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());

    // A block, then the feed back.
    fixture.generate_block();
    fixture.set_expiration();
    update_feed_producers(&mut fixture, usd, &[feedproducer]);
    feed(&mut fixture, usd, 1, 10);

    fixture.transfer(borrower2, seller, usd_object.amount(1000)).unwrap();
    fixture.transfer(borrower3, seller, usd_object.amount(1000)).unwrap();

    let soon = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 300);
    let sell_low = create_sell_order(&mut fixture, seller, usd_object.amount(7), Asset::new(59, core), soon, Price::unit_price(core)).unwrap();
    let sell_med = create_sell_order(&mut fixture, seller, usd_object.amount(262), Asset::new(2620, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med2 = create_sell_order(&mut fixture, seller, usd_object.amount(1200), Asset::new(12120, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med3 = create_sell_order(&mut fixture, seller, usd_object.amount(120), Asset::new(1224, core), maximum_time(), Price::unit_price(core)).unwrap();

    // sell_low expires.
    fixture
        .generate_blocks_until(
            TimePointSec::new(chain_core::hardfork::hardfork_615_time().sec_since_epoch() + 26 * 3600),
            true,
            SKIP_ALL,
        )
        .unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(sell_low).unwrap().is_none());
    // The issue-453 matching.
    assert!(fixture.db.find::<LimitOrderObject>(sell_med).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med2).unwrap().is_some());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med3).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_some());
}

/// `market_tests/hardfork_core_453_test`.
#[test]
fn hardfork_core_453_test() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_453_test", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_343_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(core.to_object_id()).unwrap().clone();

    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(16000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // No margin call yet.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(10000, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med2 = create_sell_order(&mut fixture, seller.id, usd_object.amount(1200), Asset::new(12120, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med3 = create_sell_order(&mut fixture, seller.id, usd_object.amount(120), Asset::new(1224, core), maximum_time(), Price::unit_price(core)).unwrap();

    // The call orders enter margin-call territory (issue 453).
    feed(&mut fixture, usd, 1, 10);

    assert!(fixture.db.find::<LimitOrderObject>(sell_med).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med2).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med3).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_some());

    fixture.generate_block();
}

/// `market_tests/hardfork_core_625_big_limit_order_test`.
#[test]
fn hardfork_core_625_big_limit_order_test() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_625_big_limit_order_test", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_625_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(
        fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(25000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);
    for who in [borrower.id, borrower2.id, borrower3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }

    // A sell order above the MSSP is not matched with a call.
    feed(&mut fixture, usd, 1, 10);
    let sell_high = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 2993);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // A buy order too low is not matched with a sell order.
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    // At the MSSP, matched only if no margin call.
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(11000, core), usd_object.amount(1000), maximum_time(), Price::unit_price(core)).unwrap();
    // Above the MSSP, matched with a sell order.
    let buy_high = create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();

    for who in [buyer.id, buyer2.id, buyer3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // A big sell order slightly below the call price, matched with several orders.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(700 * 4), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());

    // First buy_high, at its price.
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer3.id, usd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // Then call, at the MSSP 1/11.
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower.id, usd), 0);

    // Then call2, at the MSSP.
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower2.id, usd), 0);

    // Then buy_med, partially filled. 790 USD minus the 1% market fee.
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 11000 - 8690);

    // call3 is not margin called.
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));

    // buy_low is not matched.
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    assert_eq!(balance(&fixture, seller.id, usd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30801);

    // Cancel buy_med.
    let object = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&object).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 8690);

    // Another sell order slightly below the call price does not fill.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 193 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 30801);
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);

    fixture.generate_block();
}

/// `market_tests/hard_fork_649_cross_test`.
#[test]
fn hard_fork_649_cross_test() {
    use chain_core::asset::AssetBitassetDataObject;
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hard_fork_649_cross_test", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_343_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(
        fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap().base.id;
    let call3_id = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(16000, core)).unwrap().base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Margin-call territory.
    feed(&mut fixture, usd, 1, 10);

    // Matches the first call order at 707/6464.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(707), Asset::new(6464, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 707);
    assert_eq!(balance(&fixture, seller.id, core), 6464);
    assert_eq!(call_state(&fixture, call_id), (293, 8536));

    fixture.generate_block();
    fixture.set_expiration();
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);

    // Black-swan territory.
    feed(&mut fixture, usd, 1, 20);
    let bitasset_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled();
    // Due to issue 649, the black swan does not occur yet.
    assert!(!settled(&fixture));
    fixture.generate_block();
    assert!(!settled(&fixture));

    // Crossing the hard fork makes it occur.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    assert!(settled(&fixture));
    for id in [call_id, call2_id, call3_id] {
        assert!(fixture.db.find::<CallOrderObject>(id).unwrap().is_none());
    }

    // The settlement fund and price of the least collateral ratio (15.5).
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let fund = 15500 * 2 + (293 * 155 + 9) / 10;
    assert_eq!(bitasset.settlement_fund, fund);
    assert_eq!(bitasset.settlement_price, Price::new(Asset::new(2293, usd), Asset::new(fund, core)));

    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 707);
    assert_eq!(balance(&fixture, seller.id, core), 6464);
    assert_eq!(balance(&fixture, borrower.id, usd), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 6464 - (293 * 155 + 9) / 10);
    assert_eq!(balance(&fixture, borrower2.id, usd), 0);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, usd), 0);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 15500);

    fixture.generate_block();
}

/// `market_tests/hard_fork_343_cross_test`: the sorting of call orders when
/// matching against a limit order.
#[test]
fn hard_fork_343_cross_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hard_fork_343_cross_test", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_343_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(
        fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap().base.id;
    let call3_id = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(17500, core)).unwrap().base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 17500));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Margin-call territory.
    feed(&mut fixture, usd, 1, 10);

    // Matches with the first call order at 700/6400.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(700), Asset::new(6400, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 700);
    assert_eq!(balance(&fixture, seller.id, core), 6400);
    assert_eq!(call_state(&fixture, call_id), (300, 8600));

    fixture.generate_block();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // Crosses the hard fork: matches call2 at 7/77 (issue 343).
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(7 * 50), Asset::new(65 * 50, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 700 - 7 * 50);
    assert_eq!(balance(&fixture, seller.id, core), 6400 + 77 * 50);
    assert_eq!(call_state(&fixture, call_id), (300, 8600));
    assert_eq!(call_state(&fixture, call2_id), (1000 - 7 * 50, 15500 - 77 * 50));
    assert_eq!(call_state(&fixture, call3_id), (1000, 17500));

    // Then call3, also at 7/77.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(65, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 700 - 7 * 50 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 6400 + 77 * 50 + 77);
    assert_eq!(call_state(&fixture, call_id), (300, 8600));
    assert_eq!(call_state(&fixture, call2_id), (1000 - 7 * 50, 15500 - 77 * 50));
    assert_eq!(call_state(&fixture, call3_id), (1000 - 7, 17500 - 77));

    // No more margin calls.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(65, core), maximum_time(), Price::unit_price(core)).is_some());

    fixture.generate_block();
}

/// `market_tests/hard_fork_338_cross_test`.
#[test]
fn hard_fork_338_cross_test() {
    use chain_core::asset::AssetBitassetDataObject;
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hard_fork_338_cross_test", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_338_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(
        fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap().base.id;
    let call3_id = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(16000, core)).unwrap().base.id;
    let call4_id = borrow(&mut fixture, borrower4.id, usd_object.amount(1000), Asset::new(20000, core)).unwrap().base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Margin-call territory.
    feed(&mut fixture, usd, 1, 10);

    // Before the hardfork these are not matched (issue 606).
    let sell_low = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(7000, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_low2 = create_sell_order(&mut fixture, seller.id, usd_object.amount(1007), Asset::new(8056, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(64, core), maximum_time(), Price::unit_price(core)).unwrap();

    // Black-swan territory.
    feed(&mut fixture, usd, 1, 16);
    let bitasset_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled();
    // Due to sell_low, the black swan does not occur yet.
    assert!(!settled(&fixture));
    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 1000 - 1007 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    fixture.generate_block();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();

    // Matching after the hardfork.
    assert!(fixture.db.find::<LimitOrderObject>(sell_low).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_low2).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med).unwrap().is_none());

    // A black swan occurs right away (call3 is at 16.1 > 16).
    assert!(settled(&fixture));
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call4_id).unwrap().is_none());

    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset.settlement_fund, 1986 * 16);
    assert_eq!(bitasset.settlement_price, Price::new(Asset::new(1, usd), Asset::new(16, core)));

    assert_eq!(balance(&fixture, seller.id, usd), 3000 - 1000 - 1007 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 7000 + 8056 + 64);
    assert_eq!(balance(&fixture, borrower3.id, usd), 0);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 16000 + 15880 - 986 * 16);
    assert_eq!(balance(&fixture, borrower4.id, usd), 1000);
    assert_eq!(balance(&fixture, borrower4.id, core), init_balance - 1000 * 16);

    fixture.generate_block();
}

/// `market_tests/mcfr_blackswan_test`: global settlement occurs even with a
/// good sell order when the margin call fee squeezes the collateral.
#[test]
fn mcfr_blackswan_test() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::hardfork::hardfork_core_bsip74_time;
    use parity_vectors::actors;
    use protocol::asset::asset_ops::AssetUpdateBitassetOperation;
    use protocol::core::operations::Operation;

    let mut fixture = DatabaseFixture::for_test("mcfr_blackswan_test", "market_tests");
    fixture
        .generate_blocks_until(hardfork_core_bsip74_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, seller, borrower, borrower2, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    for who in [borrower.id, borrower2.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(1_000_000, core))
            .unwrap();
    }

    // Margin call fee ratio 80%.
    let bitasset_id = usd_object.bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let mut options = bitasset.options.clone();
    options.extensions.value.margin_call_fee_ratio = Some(80);
    fixture
        .push_operation_void(Operation::AssetUpdateBitasset(AssetUpdateBitassetOperation {
            issuer: usd_object.issuer,
            asset_to_update: usd,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        }))
        .unwrap();

    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(20000, core)).unwrap().base.id;
    fixture.transfer(borrower.id, seller.id, usd_object.amount(1000)).unwrap();
    fixture.transfer(borrower2.id, seller.id, usd_object.amount(1000)).unwrap();

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 20000));
    assert_eq!(balance(&fixture, seller.id, usd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Enough to close the first debt position, and no GS with a 0 fee ratio.
    let sell_mid = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(14900, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1000);
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 20000));
    assert_eq!(balance(&fixture, seller.id, usd), 1000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Black-swan territory.
    feed(&mut fixture, usd, 1, 18);
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    // The price is 1/18, but the first call order only had 15,000.
    assert_eq!(bitasset.settlement_fund, 15000 + 18000);
    // The sell order does not change.
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1000);

    fixture.generate_block();
}

/// `market_tests/gs_price_test`, before hardfork 2481: a global settlement
/// occurs when the MSSP reaches the call order's collateralization.
#[test]
fn gs_price_test() {
    use chain_core::asset::AssetBitassetDataObject;
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("gs_price_test", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, seller, borrower, borrower2, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [borrower.id, borrower2.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(40000, core)).unwrap().base.id;
    fixture.transfer(borrower.id, seller.id, usd_object.amount(1000)).unwrap();
    fixture.transfer(borrower2.id, seller.id, usd_object.amount(1000)).unwrap();

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Right at the MSSP of the first debt position.
    let sell_mid = create_sell_order(&mut fixture, seller.id, usd_object.amount(2000), Asset::new(30000, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 2000);
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 0);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // The MSSP becomes equal to the call's collateralization.
    feed(&mut fixture, usd, 11, 150);
    let bitasset_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    // GS occurs.
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    // The sell order did not change.
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 2000);

    fixture.generate_block();
}

/// `market_tests/gs_price_test_after_hf2481`, before hardfork 2481: a global settlement
/// occurs when the MSSP reaches the call order's collateralization.
#[test]
fn gs_price_test_after_hf2481() {
    use chain_core::asset::AssetBitassetDataObject;
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("gs_price_test_after_hf2481", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(fixture, seller, borrower, borrower2, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [borrower.id, borrower2.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(40000, core)).unwrap().base.id;
    fixture.transfer(borrower.id, seller.id, usd_object.amount(1000)).unwrap();
    fixture.transfer(borrower2.id, seller.id, usd_object.amount(1000)).unwrap();

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Right at the MSSP of the first debt position.
    let sell_mid = create_sell_order(&mut fixture, seller.id, usd_object.amount(2000), Asset::new(30000, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 2000);
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 0);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // The MSSP becomes equal to the call's collateralization.
    feed(&mut fixture, usd, 11, 150);
    let bitasset_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    // GS does not occur; the call order got filled.
    assert!(!bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    // The sell order got half-filled.
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1000);
    // call2 did not change.
    assert_eq!(call_state(&fixture, call2_id), (1000, 40000));

    fixture.generate_block();
}

/// `market_tests/mcfr_blackswan_test_after_hf_core_2481`: after the 2481
/// hardfork the settlement fund and collateral fees are split by the margin
/// call fee.
#[test]
fn mcfr_blackswan_test_after_hf_core_2481() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use protocol::core::operations::Operation;
    use parity_vectors::actors;
    use protocol::asset::asset_ops::AssetUpdateBitassetOperation;

    let mut fixture =
        DatabaseFixture::for_test("mcfr_blackswan_test_after_hf_core_2481", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(fixture, seller, borrower, borrower2, borrower3, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(1_000_000, core))
            .unwrap();
    }

    // Margin call fee ratio 80%.
    let bitasset_id = usd_object.bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let mut options = bitasset.options.clone();
    options.extensions.value.margin_call_fee_ratio = Some(80);
    fixture
        .push_operation_void(Operation::AssetUpdateBitasset(AssetUpdateBitassetOperation {
            issuer: usd_object.issuer,
            asset_to_update: usd,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        }))
        .unwrap();

    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let call_id = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(20000, core)).unwrap().base.id;
    let call3_id = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(40000, core)).unwrap().base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 20000));
    assert_eq!(call_state(&fixture, call3_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Enough to close the first debt position, and no GS with a 0 fee ratio.
    let sell_mid = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(14900, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1000);
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 20000));
    assert_eq!(call_state(&fixture, call3_id), (1000, 40000));
    assert_eq!(balance(&fixture, seller.id, usd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // Black-swan territory.
    feed(&mut fixture, usd, 1, 18);
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset.is_globally_settled());
    for id in [call_id, call2_id, call3_id] {
        assert!(fixture.db.find::<CallOrderObject>(id).unwrap().is_none());
    }

    // The first call order pays all collateral; the margin call fee is split
    // out of the fund (round_up(15000/1.1) = 13637).
    assert_eq!(bitasset.settlement_fund, 13637 * 3);
    let dynamic_id = usd_object.dynamic_asset_data_id;
    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().accumulated_collateral_fees,
        1363 * 2
    );
    // The sell order does not change.
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1000);

    fixture.generate_block();
}

/// `market_tests/hard_fork_453_cross_test`: the issue-453 matching across
/// three bitassets.
#[test]
fn hard_fork_453_cross_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hard_fork_453_cross_test", "market_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_453_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let assets = ["USDBIT", "EURBIT", "CNYBIT"]
        .map(|name| create_bitasset_default(&mut fixture, name, feedproducer.id));
    let core = AssetId::default();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(AccountId::default(), who, Asset::new(init_balance, core)).unwrap();
    }
    for asset in assets {
        update_feed_producers(&mut fixture, asset, &[feedproducer.id]);
        feed(&mut fixture, asset, 1, 5);
    }
    let amount = |fixture: &DatabaseFixture, asset: AssetId, value: i64| {
        fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().amount(value)
    };

    let mut call1 = Vec::new();
    let mut call2 = Vec::new();
    let mut call3 = Vec::new();
    for asset in assets {
        let thousand = amount(&fixture, asset, 1000);
        call1.push(borrow(&mut fixture, borrower.id, thousand, Asset::new(15000, core)).unwrap().base.id);
        call2.push(borrow(&mut fixture, borrower2.id, thousand, Asset::new(15500, core)).unwrap().base.id);
        call3.push(borrow(&mut fixture, borrower3.id, thousand, Asset::new(16000, core)).unwrap().base.id);
        for borrower in [borrower.id, borrower2.id, borrower3.id] {
            fixture.transfer(borrower, seller.id, thousand).unwrap();
        }
    }
    for index in 0..3 {
        assert_eq!(call_state(&fixture, call1[index]), (1000, 15000));
        assert_eq!(call_state(&fixture, call2[index]), (1000, 15500));
        assert_eq!(call_state(&fixture, call3[index]), (1000, 16000));
        assert_eq!(balance(&fixture, seller.id, assets[index]), 3000);
    }
    assert_eq!(balance(&fixture, seller.id, core), 0);

    for asset in assets {
        feed(&mut fixture, asset, 1, 10);
    }
    let mut low = Vec::new();
    let mut low2 = Vec::new();
    let mut high = Vec::new();
    let mut med = Vec::new();
    let mut med2 = Vec::new();
    for asset in assets {
        let (thousand, thousand7, seven, seven_hundred) = (
            amount(&fixture, asset, 1000),
            amount(&fixture, asset, 1007),
            amount(&fixture, asset, 7),
            amount(&fixture, asset, 700),
        );
        low.push(create_sell_order(&mut fixture, seller.id, thousand, Asset::new(7000, core), maximum_time(), Price::unit_price(core)).unwrap());
        low2.push(create_sell_order(&mut fixture, seller.id, thousand7, Asset::new(8056, core), maximum_time(), Price::unit_price(core)).unwrap());
        high.push(create_sell_order(&mut fixture, seller.id, seven, Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap());
        med.push(create_sell_order(&mut fixture, seller.id, seven_hundred, Asset::new(6400, core), maximum_time(), Price::unit_price(core)).unwrap());
        med2.push(create_sell_order(&mut fixture, seller.id, seven, Asset::new(65, core), maximum_time(), Price::unit_price(core)).unwrap());
    }
    let seller_left = 3000 - 1000 - 1007 - 7 - 700 - 7;
    for asset in assets {
        assert_eq!(balance(&fixture, seller.id, asset), seller_left);
    }
    assert_eq!(balance(&fixture, seller.id, core), 0);

    fixture.generate_block();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();

    for index in 0..3 {
        assert!(fixture.db.find::<LimitOrderObject>(low[index]).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call1[index]).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call2[index]).unwrap().is_none());
        assert!(fixture.db.find::<LimitOrderObject>(low2[index]).unwrap().is_none());
        assert!(fixture.db.find::<LimitOrderObject>(med[index]).unwrap().is_none());
        // call3 is no longer in margin call state, so med2 is not matched.
        assert_eq!(fixture.db.get::<LimitOrderObject>(med2[index]).unwrap().for_sale, 7);
        // high did not match anything.
        assert_eq!(fixture.db.get::<LimitOrderObject>(high[index]).unwrap().for_sale, 7);
        // The matching price is the limit order price.
        assert_eq!(balance(&fixture, seller.id, assets[index]), seller_left);
        assert_eq!(call_state(&fixture, call3[index]), (1000 - 7 - 700, 16000 - 56 - 6400));
        let call = fixture.db.get::<CallOrderObject>(call3[index]).unwrap();
        assert_eq!(call.call_price, Price::new(Asset::new(38176, core), Asset::new(2051, assets[index])));
    }
    assert_eq!(balance(&fixture, seller.id, core), (7000 + 8056 + 6400) * 3);

    fixture.generate_block();
}

/// Shared setup of the `mcr_bug_*` cases: wait for the chosen hardfork, fund
/// the two borrowers and publish the initial feed.
fn mcr_bug_setup(name: &str, before_1270: bool) -> (DatabaseFixture, AssetId, AccountId, AccountId, AccountId, chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType) {
    use parity_vectors::actors;
    use chain_core::prelude::ObjectIdType as ObjId;

    let mut fixture = DatabaseFixture::for_test(name, "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let target = if before_1270 {
        chain_core::hardfork::hardfork_core_453_time()
    } else {
        chain_core::hardfork::hardfork_core_2481_time()
    };
    fixture
        .generate_blocks_until(TimePointSec::new(target.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, seller, borrower, borrower2, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    fixture.transfer(fixture.genesis.committee_account, borrower.id, Asset::new(init_balance, core)).unwrap();
    fixture.transfer(fixture.genesis.committee_account, borrower2.id, Asset::new(init_balance, core)).unwrap();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, core));
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let b1 = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(1800, core)).unwrap();
    let b2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(2000, core)).unwrap();
    assert_eq!(balance(&fixture, borrower.id, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 1800);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 2000);
    (
        fixture, bitusd, feedproducer.id, borrower.id, borrower2.id,
        ObjId::from(b1.base.id), ObjId::from(b2.base.id),
    )
}

/// `market_tests/mcr_bug_increase_before1270`: raising MCR before core-1270
/// does not cause a margin call on a sell order at MSSR.
#[test]
fn mcr_bug_increase_before1270() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_increase_before1270", true);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, core));
    current.maintenance_collateral_ratio = 2000;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// `market_tests/mcr_bug_increase_after1270`: the same after core-1270 calls
/// the least collateralized short order.
#[test]
fn mcr_bug_increase_after1270() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_increase_after1270", false);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, core));
    current.maintenance_collateral_ratio = 2000;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998900);
    assert_eq!(balance(&fixture, borrower2, core), 999100);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// `market_tests/mcr_bug_decrease_before1270`.
#[test]
fn mcr_bug_decrease_before1270() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_decrease_before1270", true);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(150, core));
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    current.maintenance_collateral_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998350);
    assert_eq!(balance(&fixture, borrower2, core), 999650);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// `market_tests/mcr_bug_decrease_after1270`.
#[test]
fn mcr_bug_decrease_after1270() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_decrease_after1270", false);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(150, core));
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    current.maintenance_collateral_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// `market_tests/mcr_bug_cross1270`: start from the before-1270 state and
/// cross the hardfork with an MCR change.
#[test]
fn mcr_bug_cross1270() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, _b1, _b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_cross1270", true);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, core));
    current.maintenance_collateral_ratio = 2000;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, core), 998200);

    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let bitasset = |fixture: &DatabaseFixture| {
        let id = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap();
        fixture.db.get::<chain_core::asset::AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
    };
    assert_eq!(bitasset(&fixture).current_feed.maintenance_collateral_ratio, 1750);
    current.maintenance_collateral_ratio = 2000;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(bitasset(&fixture).current_feed.maintenance_collateral_ratio, 2000);
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    assert_eq!(bitasset(&fixture).current_feed.maintenance_collateral_ratio, 2000);
}

/// `market_tests/target_cr_test_call_limit`: a limit sell order triggers margin
/// calls whose covered debt is capped by the calls' target collateral ratios.
#[test]
fn target_cr_test_call_limit() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_call_limit", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25000, core)).unwrap();
    fixture.transfer(borrower.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);

    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    let sell_id = create_sell_order(&mut fixture, seller.id, Asset::new(500, bitusd), Asset::new(4500, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_id).unwrap().for_sale, 500);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    let match_price = fixture.db.get::<LimitOrderObject>(sell_id).unwrap().sell_price;
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15000 - call_to_cover * 9));
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    let new_call2 = 500 - call_to_cover;
    assert_eq!(call_state(&fixture, call2_id), (1000 - new_call2, 15500 - new_call2 * 9));
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert!(fixture.db.find::<LimitOrderObject>(sell_id).unwrap().is_none());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2493);
    assert_eq!(balance(&fixture, seller.id, core), 4500);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    fixture.generate_block();
}

/// `market_tests/mcfr_rounding_test`: rounding of the margin call fee when a
/// black swan is triggered after core-2481 (BSIP-74).
#[test]
fn mcfr_rounding_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use protocol::core::operations::Operation;
    use parity_vectors::actors;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("mcfr_rounding_test", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, seller, borrower, borrower2, feedproducer, feeder2, feeder3);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    fixture.transfer(fixture.genesis.committee_account, borrower.id, Asset::new(init_balance, core)).unwrap();
    fixture.transfer(fixture.genesis.committee_account, borrower2.id, Asset::new(init_balance, core)).unwrap();
    let bitasset_of = |fixture: &DatabaseFixture| {
        let asset = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
        fixture.db.get::<AssetBitassetDataObject>(asset.bitasset_data_id.unwrap().to_object_id()).unwrap().clone()
    };
    {
        let mut options = bitasset_of(&fixture).options.clone();
        options.extensions.value.margin_call_fee_ratio = Some(70);
        options.feed_lifetime_sec = 86400;
        options.minimum_feeds = 1;
        let op = protocol::asset::asset_ops::AssetUpdateBitassetOperation {
            issuer: feedproducer.id,
            asset_to_update: bitusd,
            new_options: options,
            ..Default::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id, feeder2.id, feeder3.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(40_000, core)).unwrap();
    let call2_id = call2.base.id;
    fixture.transfer(borrower.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    let sell_mid = create_sell_order(&mut fixture, seller.id, Asset::new(1100, bitusd), Asset::new(15_451, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1100);
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 900);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 40_000);

    let mut feed2 = current;
    feed2.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(18, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &feed2, None);
    let bitasset = bitasset_of(&fixture);
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    let call_pays_to_fund = (15_000 * 10 + 10) / 11;
    assert_eq!(bitasset.settlement_fund, call_pays_to_fund * 2);
    let dyn_data = fixture
        .db
        .get::<AssetDynamicDataObject>(fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id())
        .unwrap();
    assert_eq!(dyn_data.accumulated_collateral_fees, 15_000 - call_pays_to_fund);
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1100);
    assert_eq!(balance(&fixture, seller.id, bitusd), 900);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - call_pays_to_fund);
    fixture.generate_block();
}

/// `market_tests/hardfork_core_338_test`: limit order matching against several
/// call orders, force settlement matching, and global settlement after core-2481.
#[test]
fn hardfork_core_338_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hardfork_core_338_test", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(16_000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).is_some());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(90, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer.id, Asset::new(110, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_high = create_sell_order(&mut fixture, buyer.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(5900, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, buyer.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2293);
    assert_eq!(balance(&fixture, seller.id, core), 7701);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(6000, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, seller.id, bitusd), 1593);
    assert_eq!(balance(&fixture, seller.id, core), 15_401);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));

    force_settle(&mut fixture, seller.id, Asset::new(10, bitusd));
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_511);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (990, 15_890));
    fixture.generate_block();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 24 * 3600);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_511);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (990, 15_890));

    fixture.set_expiration();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(16, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let bitasset = fixture
        .db
        .get::<chain_core::asset::AssetBitassetDataObject>(
            fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap().to_object_id(),
        )
        .unwrap();
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
    fixture.generate_block();
}

/// `market_tests/target_cr_test_limit_call`: a taker limit sell order matches
/// several maker call orders capped by their target collateral ratios.
#[test]
fn target_cr_test_limit_call() {
    use parity_vectors::actors;
    use protocol::asset::asset::PriceFeed;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_limit_call", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25_000, core)).unwrap();
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(33_000, core), Asset::new(3000, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer2.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    let match_price = Price::new(Asset::new(1, bitusd), Asset::new(11, core));
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700 * 4, bitusd), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_some());
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15_000 - call_to_cover * 11));
    assert!((1000 - call_to_cover) * 10 * 1750 < (15_000 - call_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call2_id), (1000 - call2_to_cover, 15_500 - call2_to_cover * 11));
    assert!((1000 - call2_to_cover) * 10 * 2000 < (15_500 - call2_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15_500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    let mut buy_med_get = 700 * 4 - 10 - call_to_cover - call2_to_cover;
    let buy_med_pay = buy_med_get * 11;
    buy_med_get -= buy_med_get / 100;
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 33_000 - buy_med_pay);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    let buy_med_obj = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&buy_med_obj).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - buy_med_pay);
    let sell_med = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 186);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn hardfork_core_453_test_after_hf1270() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_453_test_after_hf1270", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(core.to_object_id()).unwrap().clone();

    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(16000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // No margin call yet.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(10000, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med2 = create_sell_order(&mut fixture, seller.id, usd_object.amount(1200), Asset::new(12120, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med3 = create_sell_order(&mut fixture, seller.id, usd_object.amount(120), Asset::new(1224, core), maximum_time(), Price::unit_price(core)).unwrap();

    // The call orders enter margin-call territory (issue 453).
    feed(&mut fixture, usd, 1, 10);

    assert!(fixture.db.find::<LimitOrderObject>(sell_med).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med2).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med3).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_some());

    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn hardfork_core_453_test_after_hf2481() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_453_test_after_hf2481", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(core.to_object_id()).unwrap().clone();

    let init_balance = 1_000_000i64;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(16000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // No margin call yet.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(1000), Asset::new(10000, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med2 = create_sell_order(&mut fixture, seller.id, usd_object.amount(1200), Asset::new(12120, core), maximum_time(), Price::unit_price(core)).unwrap();
    let sell_med3 = create_sell_order(&mut fixture, seller.id, usd_object.amount(120), Asset::new(1224, core), maximum_time(), Price::unit_price(core)).unwrap();

    // The call orders enter margin-call territory (issue 453).
    feed(&mut fixture, usd, 1, 10);

    assert!(fixture.db.find::<LimitOrderObject>(sell_med).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med2).unwrap().is_none());
    assert!(fixture.db.find::<LimitOrderObject>(sell_med3).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_some());

    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn hardfork_core_625_big_limit_order_test_after_hf1270() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_625_big_limit_order_test_after_hf1270", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(
        fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(25000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);
    for who in [borrower.id, borrower2.id, borrower3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }

    // A sell order above the MSSP is not matched with a call.
    feed(&mut fixture, usd, 1, 10);
    let sell_high = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 2993);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // A buy order too low is not matched with a sell order.
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    // At the MSSP, matched only if no margin call.
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(11000, core), usd_object.amount(1000), maximum_time(), Price::unit_price(core)).unwrap();
    // Above the MSSP, matched with a sell order.
    let buy_high = create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();

    for who in [buyer.id, buyer2.id, buyer3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // A big sell order slightly below the call price, matched with several orders.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(700 * 4), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());

    // First buy_high, at its price.
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer3.id, usd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // Then call, at the MSSP 1/11.
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower.id, usd), 0);

    // Then call2, at the MSSP.
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower2.id, usd), 0);

    // Then buy_med, partially filled. 790 USD minus the 1% market fee.
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 11000 - 8690);

    // call3 is not margin called.
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));

    // buy_low is not matched.
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    assert_eq!(balance(&fixture, seller.id, usd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30801);

    // Cancel buy_med.
    let object = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&object).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 8690);

    // Another sell order slightly below the call price does not fill.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 193 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 30801);
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);

    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn hardfork_core_625_big_limit_order_test_after_hf2481() {
    use parity_vectors::actors;

    let mut fixture =
        DatabaseFixture::for_test("hardfork_core_625_big_limit_order_test_after_hf2481", "market_tests");
    let maintenance_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - maintenance_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    actors!(
        fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer
    );
    let usd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let usd_object = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().clone();
    let init_balance = 1_000_000i64;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    feed(&mut fixture, usd, 1, 5);

    let call = borrow(&mut fixture, borrower.id, usd_object.amount(1000), Asset::new(15000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, usd_object.amount(1000), Asset::new(15500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, usd_object.amount(1000), Asset::new(25000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, usd_object.amount(1000)).unwrap();
    }

    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, usd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);
    for who in [borrower.id, borrower2.id, borrower3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }

    // A sell order above the MSSP is not matched with a call.
    feed(&mut fixture, usd, 1, 10);
    let sell_high = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 2993);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    // A buy order too low is not matched with a sell order.
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();
    // At the MSSP, matched only if no margin call.
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(11000, core), usd_object.amount(1000), maximum_time(), Price::unit_price(core)).unwrap();
    // Above the MSSP, matched with a sell order.
    let buy_high = create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), usd_object.amount(10), maximum_time(), Price::unit_price(core)).unwrap();

    for who in [buyer.id, buyer2.id, buyer3.id] {
        assert_eq!(balance(&fixture, who, usd), 0);
    }
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // A big sell order slightly below the call price, matched with several orders.
    assert!(create_sell_order(&mut fixture, seller.id, usd_object.amount(700 * 4), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());

    // First buy_high, at its price.
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer3.id, usd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    // Then call, at the MSSP 1/11.
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower.id, usd), 0);

    // Then call2, at the MSSP.
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 11000);
    assert_eq!(balance(&fixture, borrower2.id, usd), 0);

    // Then buy_med, partially filled. 790 USD minus the 1% market fee.
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 11000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 11000 - 8690);

    // call3 is not margin called.
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));

    // buy_low is not matched.
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    assert_eq!(balance(&fixture, seller.id, usd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30801);

    // Cancel buy_med.
    let object = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&object).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, usd), 783);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 8690);

    // Another sell order slightly below the call price does not fill.
    let sell_med = create_sell_order(&mut fixture, seller.id, usd_object.amount(7), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, usd), 193 - 7);
    assert_eq!(balance(&fixture, seller.id, core), 30801);
    assert_eq!(call_state(&fixture, call3_id), (1000, 25000));
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);

    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn target_cr_test_limit_call_after_hf1270() {
    use parity_vectors::actors;
    use protocol::asset::asset::PriceFeed;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_limit_call_after_hf1270", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25_000, core)).unwrap();
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(33_000, core), Asset::new(3000, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer2.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    let match_price = Price::new(Asset::new(1, bitusd), Asset::new(11, core));
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700 * 4, bitusd), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_some());
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15_000 - call_to_cover * 11));
    assert!((1000 - call_to_cover) * 10 * 1750 < (15_000 - call_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call2_id), (1000 - call2_to_cover, 15_500 - call2_to_cover * 11));
    assert!((1000 - call2_to_cover) * 10 * 2000 < (15_500 - call2_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15_500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    let mut buy_med_get = 700 * 4 - 10 - call_to_cover - call2_to_cover;
    let buy_med_pay = buy_med_get * 11;
    buy_med_get -= buy_med_get / 100;
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 33_000 - buy_med_pay);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    let buy_med_obj = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&buy_med_obj).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - buy_med_pay);
    let sell_med = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 186);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn target_cr_test_limit_call_after_hf2481() {
    use parity_vectors::actors;
    use protocol::asset::asset::PriceFeed;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_limit_call_after_hf2481", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, buyer2, buyer3, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, buyer2.id, buyer3.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25_000, core)).unwrap();
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer2.id, Asset::new(33_000, core), Asset::new(3000, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    create_sell_order(&mut fixture, buyer3.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer2.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);

    let match_price = Price::new(Asset::new(1, bitusd), Asset::new(11, core));
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700 * 4, bitusd), Asset::new(5900 * 4, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_some());
    assert_eq!(balance(&fixture, buyer3.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer3.id, core), init_balance - 111);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15_000 - call_to_cover * 11));
    assert!((1000 - call_to_cover) * 10 * 1750 < (15_000 - call_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call2_id), (1000 - call2_to_cover, 15_500 - call2_to_cover * 11));
    assert!((1000 - call2_to_cover) * 10 * 2000 < (15_500 - call2_to_cover * 11) * 1000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15_500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    let mut buy_med_get = 700 * 4 - 10 - call_to_cover - call2_to_cover;
    let buy_med_pay = buy_med_get * 11;
    buy_med_get -= buy_med_get / 100;
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - 33_000);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 33_000 - buy_med_pay);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 193);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    let buy_med_obj = fixture.db.get::<LimitOrderObject>(buy_med).unwrap().clone();
    fixture.cancel_limit_order(&buy_med_obj).unwrap();
    assert!(fixture.db.find::<LimitOrderObject>(buy_med).unwrap().is_none());
    assert_eq!(balance(&fixture, buyer2.id, bitusd), buy_med_get);
    assert_eq!(balance(&fixture, buyer2.id, core), init_balance - buy_med_pay);
    let sell_med = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(59, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_med).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 186);
    assert_eq!(balance(&fixture, seller.id, core), 30_801);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25_000));
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn target_cr_test_call_limit_after_hf1270() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_call_limit_after_hf1270", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25000, core)).unwrap();
    fixture.transfer(borrower.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);

    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    let sell_id = create_sell_order(&mut fixture, seller.id, Asset::new(500, bitusd), Asset::new(4500, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_id).unwrap().for_sale, 500);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    let match_price = fixture.db.get::<LimitOrderObject>(sell_id).unwrap().sell_price;
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15000 - call_to_cover * 9));
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    let new_call2 = 500 - call_to_cover;
    assert_eq!(call_state(&fixture, call2_id), (1000 - new_call2, 15500 - new_call2 * 9));
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert!(fixture.db.find::<LimitOrderObject>(sell_id).unwrap().is_none());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2493);
    assert_eq!(balance(&fixture, seller.id, core), 4500);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn target_cr_test_call_limit_after_hf2481() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("target_cr_test_call_limit_after_hf2481", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = crate::helpers::borrow_with_cr(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15000, core), 1700).unwrap();
    let call_id = call.base.id;
    let call2 = crate::helpers::borrow_with_cr(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15500, core), 2000).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(25000, core)).unwrap();
    fixture.transfer(borrower.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (1000, 15000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15500));
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower3.id, core), init_balance - 25000);

    let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_high).unwrap().for_sale, 7);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(80, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 80);
    let sell_id = create_sell_order(&mut fixture, seller.id, Asset::new(500, bitusd), Asset::new(4500, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_id).unwrap().for_sale, 500);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    let match_price = fixture.db.get::<LimitOrderObject>(sell_id).unwrap().sell_price;
    let call_obj = fixture.db.get::<CallOrderObject>(call_id).unwrap().clone();
    let call_to_cover = call_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    let call2_obj = fixture.db.get::<CallOrderObject>(call2_id).unwrap().clone();
    let call2_to_cover = call2_obj.get_max_debt_to_cover(match_price, current.settlement_price, 1750, None).unwrap();
    assert!(call_to_cover < call_obj.debt && call2_to_cover < call2_obj.debt);
    assert!(call_to_cover < call2_to_cover);
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert_eq!(call_state(&fixture, call_id), (1000 - call_to_cover, 15000 - call_to_cover * 9));
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15000);
    assert_eq!(balance(&fixture, borrower.id, bitusd), 0);
    let new_call2 = 500 - call_to_cover;
    assert_eq!(call_state(&fixture, call2_id), (1000 - new_call2, 15500 - new_call2 * 9));
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 15500);
    assert_eq!(balance(&fixture, borrower2.id, bitusd), 0);
    assert_eq!(call_state(&fixture, call3.base.id), (1000, 25000));
    assert!(fixture.db.find::<LimitOrderObject>(sell_id).unwrap().is_none());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2493);
    assert_eq!(balance(&fixture, seller.id, core), 4500);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 80);
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn mcr_bug_decrease_after2481() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_decrease_after1270", false);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(150, core));
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    current.maintenance_collateral_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn mcr_bug_increase_after2481() {
    let (mut fixture, bitusd, feedproducer, borrower, borrower2, b1, b2): (
        DatabaseFixture, AssetId, AccountId, AccountId, AccountId,
        chain_core::prelude::ObjectIdType, chain_core::prelude::ObjectIdType,
    ) =
        mcr_bug_setup("mcr_bug_increase_after1270", false);
    let core = AssetId::default();
    let mut current = PriceFeed::default();
    current.settlement_price = Price::new(Asset::new(100, bitusd), Asset::new(100, core));
    current.maintenance_collateral_ratio = 2000;
    current.maximum_short_squeeze_ratio = 1100;
    publish_feed(&mut fixture, bitusd, feedproducer, &current, None);
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower, core), 998200);
    assert_eq!(balance(&fixture, borrower2, core), 998000);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
    create_sell_order(&mut fixture, borrower2, Asset::new(1000, bitusd), Asset::new(1100, core), maximum_time(), Price::unit_price(core));
    assert_eq!(balance(&fixture, borrower, bitusd), 1000);
    assert_eq!(balance(&fixture, borrower2, bitusd), 0);
    assert_eq!(balance(&fixture, borrower, core), 998900);
    assert_eq!(balance(&fixture, borrower2, core), 999100);
    assert!(fixture.db.find::<CallOrderObject>(b1).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(b2).unwrap().is_some());
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn mcfr_rounding_test_after2481() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use protocol::core::operations::Operation;
    use parity_vectors::actors;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("mcfr_rounding_test_after2481", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, seller, borrower, borrower2, feedproducer, feeder2, feeder3);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    fixture.transfer(fixture.genesis.committee_account, borrower.id, Asset::new(init_balance, core)).unwrap();
    fixture.transfer(fixture.genesis.committee_account, borrower2.id, Asset::new(init_balance, core)).unwrap();
    let bitasset_of = |fixture: &DatabaseFixture| {
        let asset = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
        fixture.db.get::<AssetBitassetDataObject>(asset.bitasset_data_id.unwrap().to_object_id()).unwrap().clone()
    };
    {
        let mut options = bitasset_of(&fixture).options.clone();
        options.extensions.value.margin_call_fee_ratio = Some(70);
        options.feed_lifetime_sec = 86400;
        options.minimum_feeds = 1;
        let op = protocol::asset::asset_ops::AssetUpdateBitassetOperation {
            issuer: feedproducer.id,
            asset_to_update: bitusd,
            new_options: options,
            ..Default::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id, feeder2.id, feeder3.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(40_000, core)).unwrap();
    let call2_id = call2.base.id;
    fixture.transfer(borrower.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, bitusd)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 2000);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    let sell_mid = create_sell_order(&mut fixture, seller.id, Asset::new(1100, bitusd), Asset::new(15_451, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1100);
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 40_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 900);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - 40_000);

    let mut feed2 = current;
    feed2.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(18, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &feed2, None);
    let bitasset = bitasset_of(&fixture);
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    let call_pays_to_fund = (15_000 * 10 + 10) / 11;
    assert_eq!(bitasset.settlement_fund, call_pays_to_fund * 2);
    let dyn_data = fixture
        .db
        .get::<AssetDynamicDataObject>(fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id())
        .unwrap();
    assert_eq!(dyn_data.accumulated_collateral_fees, 15_000 - call_pays_to_fund);
    assert_eq!(fixture.db.get::<LimitOrderObject>(sell_mid).unwrap().for_sale, 1100);
    assert_eq!(balance(&fixture, seller.id, bitusd), 900);
    assert_eq!(balance(&fixture, seller.id, core), 0);
    assert_eq!(balance(&fixture, borrower.id, core), init_balance - 15_000);
    assert_eq!(balance(&fixture, borrower2.id, core), init_balance - call_pays_to_fund);
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant.
#[test]
fn hardfork_core_338_test_after_hf1270() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hardfork_core_338_test_after_hf1270", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(16_000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).is_some());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(90, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer.id, Asset::new(110, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_high = create_sell_order(&mut fixture, buyer.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(5900, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, buyer.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2293);
    assert_eq!(balance(&fixture, seller.id, core), 7701);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(6000, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, seller.id, bitusd), 1593);
    assert_eq!(balance(&fixture, seller.id, core), 15_401);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));

    force_settle(&mut fixture, seller.id, Asset::new(10, bitusd));
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_401);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    fixture.generate_block();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 24 * 3600);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_501);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (990, 15_900));

    fixture.set_expiration();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(16, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let bitasset = fixture
        .db
        .get::<chain_core::asset::AssetBitassetDataObject>(
            fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap().to_object_id(),
        )
        .unwrap();
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
    fixture.generate_block();
}

/// C++ `INVOKE` hardfork variant (same core-2481 body as `hardfork_core_338_test`).
#[test]
fn hardfork_core_338_test_after_hf2481() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("hardfork_core_338_test_after_hf2481", "market_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, buyer, seller, borrower, borrower2, borrower3, feedproducer);
    let bitusd = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);
    let core = AssetId::default();
    let init_balance = 1_000_000;
    for who in [buyer.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(fixture.genesis.committee_account, who, Asset::new(init_balance, core)).unwrap();
    }
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current = PriceFeed::default();
    current.maintenance_collateral_ratio = 1750;
    current.maximum_short_squeeze_ratio = 1100;
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, bitusd), Asset::new(15_000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, bitusd), Asset::new(15_500, core)).unwrap();
    let call2_id = call2.base.id;
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, bitusd), Asset::new(16_000, core)).unwrap();
    let call3_id = call3.base.id;
    for who in [borrower.id, borrower2.id, borrower3.id] {
        fixture.transfer(who, seller.id, Asset::new(1000, bitusd)).unwrap();
    }
    assert_eq!(call_state(&fixture, call_id), (1000, 15_000));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert_eq!(balance(&fixture, seller.id, bitusd), 3000);
    assert_eq!(balance(&fixture, seller.id, core), 0);

    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(10, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(7, bitusd), Asset::new(78, core), maximum_time(), Price::unit_price(core)).is_some());
    assert_eq!(balance(&fixture, seller.id, bitusd), 2993);
    let buy_low = create_sell_order(&mut fixture, buyer.id, Asset::new(90, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_med = create_sell_order(&mut fixture, buyer.id, Asset::new(110, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    let buy_high = create_sell_order(&mut fixture, buyer.id, Asset::new(111, core), Asset::new(10, bitusd), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(balance(&fixture, buyer.id, bitusd), 0);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(5900, core), maximum_time(), Price::unit_price(core)).is_none());
    assert!(fixture.db.find::<LimitOrderObject>(buy_high).unwrap().is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, buyer.id, bitusd), 10);
    assert_eq!(balance(&fixture, buyer.id, core), init_balance - 90 - 110 - 111);
    assert_eq!(balance(&fixture, seller.id, bitusd), 2293);
    assert_eq!(balance(&fixture, seller.id, core), 7701);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (1000, 15_500));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));
    assert!(create_sell_order(&mut fixture, seller.id, Asset::new(700, bitusd), Asset::new(6000, core), maximum_time(), Price::unit_price(core)).is_none());
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_med).unwrap().for_sale, 110);
    assert_eq!(fixture.db.get::<LimitOrderObject>(buy_low).unwrap().for_sale, 90);
    assert_eq!(balance(&fixture, seller.id, bitusd), 1593);
    assert_eq!(balance(&fixture, seller.id, core), 15_401);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (1000, 16_000));

    force_settle(&mut fixture, seller.id, Asset::new(10, bitusd));
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_511);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (990, 15_890));
    fixture.generate_block();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 24 * 3600);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert_eq!(balance(&fixture, seller.id, bitusd), 1583);
    assert_eq!(balance(&fixture, seller.id, core), 15_511);
    assert_eq!(call_state(&fixture, call_id), (310, 7410));
    assert_eq!(call_state(&fixture, call2_id), (300, 7800));
    assert_eq!(call_state(&fixture, call3_id), (990, 15_890));

    fixture.set_expiration();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    current.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(16, core));
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current, None);
    let bitasset = fixture
        .db
        .get::<chain_core::asset::AssetBitassetDataObject>(
            fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap().to_object_id(),
        )
        .unwrap();
    assert!(bitasset.is_globally_settled());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
    fixture.generate_block();
}
