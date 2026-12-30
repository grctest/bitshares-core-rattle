//! Port of `tests/tests/bsrm_no_settlement_tests.cpp`.

use chain_core::asset::{AssetBitassetDataObject, AssetObject};
use chain_core::helpers::TimePointSec;
use chain_core::market::CallOrderObject;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::{
    AssetCreateOperation, AssetUpdateBitassetOperation, BitassetOptions,
};
use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

use crate::helpers::{borrow, create_sell_order, publish_feed, try_borrow, update_feed_producers};

/// The SAMMPA create of these tests, with a BSRM and (for the settlement
/// cases) a settlement delay, margin call fee ratio and feed lifetime.
fn mpa_create(symbol: &str, issuer: AccountId, bsrm: u8) -> AssetCreateOperation {
    let mut create = AssetCreateOperation {
        issuer,
        symbol: symbol.to_string(),
        precision: 2,
        ..AssetCreateOperation::default()
    };
    create.common_options.core_exchange_rate = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    create.common_options.max_supply = fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    create.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    create.bitasset_opts = Some(BitassetOptions {
        minimum_feeds: 1,
        ..BitassetOptions::default()
    });
    create
        .bitasset_opts
        .as_mut()
        .unwrap()
        .extensions
        .value
        .black_swan_response_method = Some(bsrm);
    create
}

/// `bsrm_no_settlement_tests/no_settlement_maker_margin_call_test`: with the
/// no-settlement BSRM, margin calls take from the maker's orders and the feed
/// is capped while the least collateralized call is undercollateralized.
#[test]
fn no_settlement_maker_margin_call_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test(
        "no_settlement_maker_margin_call_test",
        "bsrm_no_settlement_tests",
    );
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller, seller2);
    let core = AssetId::default();
    for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, core)).unwrap();
    }

    let mpa = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 1 /* no settlement */)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = fixture
            .db
            .get::<AssetObject>(mpa.to_object_id())
            .unwrap()
            .bitasset_data_id
            .unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, mpa), Asset::new(1, core));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, mpa), Asset::new(2000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, mpa), Asset::new(2100, core)).unwrap();
    let call2_id = call2.base.id;

    feed.settlement_price = Price::new(Asset::new(10, mpa), Asset::new(22, core));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1250, mpa), Asset::new(2000, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(try_borrow(&mut fixture, borrower3.id, Asset::new(1000, mpa), Asset::new(4180, core)).is_err());
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, mpa), Asset::new(4181, core)).unwrap();
    let call3_id = call3.base.id;

    // Increasing the collateral ratio is allowed even below the MSSR.
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(1, core)).is_some());
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(749, core)).is_some());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1250, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    // Raise the MSSR to 13% and lower the margin call fee ratio to 0.01%.
    {
        let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .options
            .clone();
        options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
        options.extensions.value.margin_call_fee_ratio = Some(1);
        let op = AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    assert_eq!(bitasset(&fixture).median_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).current_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1300, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    fixture.transfer(borrower.id, seller.id, Asset::new(1000, mpa)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(500, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller2.id, Asset::new(500, mpa)).unwrap();

    let call_object = |fixture: &DatabaseFixture, id| fixture.db.get::<CallOrderObject>(id).unwrap().clone();
    assert_eq!(call_object(&fixture, call_id).debt, 1000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 1000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let order = |fixture: &DatabaseFixture, id| fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone();
    let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(210, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_mid).for_sale, 100);
    let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(275, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_high).for_sale, 100);
    let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(285, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_highest).for_sale, 100);
    assert_eq!(fixture.get_balance(seller.id, mpa), 2500);
    assert_eq!(fixture.get_balance(seller.id, core), 0);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);

    // A maker order matches the margin-called call.
    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(111, mpa), Asset::new(210, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core));
    assert!(sell_low.is_none());
    assert_eq!(fixture.get_balance(seller.id, mpa), 2389);
    assert_eq!(fixture.get_balance(seller.id, core), 232);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(11_557, mpa), Asset::new(18_670, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(call_object(&fixture, call_id).debt, 1000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 889);
    assert_eq!(call_object(&fixture, call2_id).collateral, 1867);
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(1000, mpa), Asset::new(100, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core));
    assert!(sell_low.is_none());
    assert_eq!(fixture.get_balance(seller.id, mpa), 1389);
    assert_eq!(fixture.get_balance(seller.id, core), 2403);
    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid).unwrap().is_none());
    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_high).unwrap().is_none());
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(fixture.get_balance(seller2.id, core), 485);
    assert!(bitasset(&fixture).is_current_feed_price_capped());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(8957, mpa), Asset::new(19_600, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(call_object(&fixture, call_id).debt, 689);
    assert_eq!(call_object(&fixture, call_id).collateral, 1960);
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(1000, mpa), Asset::new(100, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    let final_check = |fixture: &DatabaseFixture| {
        assert_eq!(order(fixture, sell_low).for_sale, 311);
        assert_eq!(order(fixture, sell_highest).for_sale, 100);
        assert_eq!(fixture.get_balance(seller.id, mpa), 389);
        assert_eq!(fixture.get_balance(seller.id, core), 4362);
        assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
        assert_eq!(fixture.get_balance(seller2.id, core), 485);
        assert!(!bitasset(fixture).is_current_feed_price_capped());
        assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(bitasset(fixture).current_feed.settlement_price, feed.settlement_price);
        assert!(!bitasset(fixture).is_globally_settled());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
        assert_eq!(call_object(fixture, call3_id).debt, 1000);
        assert_eq!(call_object(fixture, call3_id).collateral, 4181);
    };
    final_check(&fixture);
    fixture.generate_block();
    final_check(&fixture);
}

/// `bsrm_no_settlement_tests/no_settlement_maker_force_settle_test`: the same
/// margin call as the first case, but the taker step is a force settlement.
#[test]
fn no_settlement_maker_force_settle_test() {
    use chain_core::market::ForceSettlementObject;
    use parity_vectors::actors;
    use protocol::types::ids::ForceSettlementId;

    use crate::helpers::force_settle;

    let mut fixture = DatabaseFixture::for_test(
        "no_settlement_maker_force_settle_test",
        "bsrm_no_settlement_tests",
    );
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller, seller2);
    let core = AssetId::default();
    for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, core)).unwrap();
    }

    let mpa = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 1 /* no settlement */)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = fixture
            .db
            .get::<AssetObject>(mpa.to_object_id())
            .unwrap()
            .bitasset_data_id
            .unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, mpa), Asset::new(1, core));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

    let call = borrow(&mut fixture, borrower.id, Asset::new(1000, mpa), Asset::new(2000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, mpa), Asset::new(2100, core)).unwrap();
    let call2_id = call2.base.id;

    feed.settlement_price = Price::new(Asset::new(10, mpa), Asset::new(22, core));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1250, mpa), Asset::new(2000, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(try_borrow(&mut fixture, borrower3.id, Asset::new(1000, mpa), Asset::new(4180, core)).is_err());
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, mpa), Asset::new(4181, core)).unwrap();
    let call3_id = call3.base.id;

    // Increasing the collateral ratio is allowed even below the MSSR.
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(1, core)).is_some());
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(749, core)).is_some());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1250, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    // Raise the MSSR to 13% and lower the margin call fee ratio to 0.01%.
    {
        let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .options
            .clone();
        options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
        options.extensions.value.margin_call_fee_ratio = Some(1);
        let op = AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    assert_eq!(bitasset(&fixture).median_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).current_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1300, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    fixture.transfer(borrower.id, seller.id, Asset::new(1000, mpa)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(1000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(500, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller2.id, Asset::new(500, mpa)).unwrap();

    let call_object = |fixture: &DatabaseFixture, id| fixture.db.get::<CallOrderObject>(id).unwrap().clone();
    assert_eq!(call_object(&fixture, call_id).debt, 1000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 1000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let order = |fixture: &DatabaseFixture, id| fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone();
    let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(210, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_mid).for_sale, 100);
    let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(275, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_high).for_sale, 100);
    let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(285, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_highest).for_sale, 100);
    assert_eq!(fixture.get_balance(seller.id, mpa), 2500);
    assert_eq!(fixture.get_balance(seller.id, core), 0);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);

    // A force settlement matches the margin-called call.
    let settled = match force_settle(&mut fixture, seller.id, Asset::new(111, mpa)).unwrap() {
        OperationResult::Extendable(ext) => {
            let id = *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap();
            ForceSettlementId::from_object_id(id).unwrap()
        }
        other => panic!("expected an extendable result, got {other:?}"),
    };
    assert!(fixture.db.find::<ForceSettlementObject>(settled.to_object_id()).unwrap().is_none());
    assert_eq!(fixture.get_balance(seller.id, mpa), 2389);
    assert_eq!(fixture.get_balance(seller.id, core), 232);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(11_557, mpa), Asset::new(18_670, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(call_object(&fixture, call_id).debt, 1000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 889);
    assert_eq!(call_object(&fixture, call2_id).collateral, 1867);
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(1000, mpa), Asset::new(100, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core));
    assert!(sell_low.is_none());
    assert_eq!(fixture.get_balance(seller.id, mpa), 1389);
    assert_eq!(fixture.get_balance(seller.id, core), 2403);
    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid).unwrap().is_none());
    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_high).unwrap().is_none());
    assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
    assert_eq!(fixture.get_balance(seller2.id, core), 485);
    assert!(bitasset(&fixture).is_current_feed_price_capped());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(8957, mpa), Asset::new(19_600, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(call_object(&fixture, call_id).debt, 689);
    assert_eq!(call_object(&fixture, call_id).collateral, 1960);
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert_eq!(call_object(&fixture, call3_id).debt, 1000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(1000, mpa), Asset::new(100, core), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core)).unwrap();
    let final_check = |fixture: &DatabaseFixture| {
        assert_eq!(order(fixture, sell_low).for_sale, 311);
        assert_eq!(order(fixture, sell_highest).for_sale, 100);
        assert_eq!(fixture.get_balance(seller.id, mpa), 389);
        assert_eq!(fixture.get_balance(seller.id, core), 4362);
        assert_eq!(fixture.get_balance(seller2.id, mpa), 200);
        assert_eq!(fixture.get_balance(seller2.id, core), 485);
        assert!(!bitasset(fixture).is_current_feed_price_capped());
        assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(bitasset(fixture).current_feed.settlement_price, feed.settlement_price);
        assert!(!bitasset(fixture).is_globally_settled());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
        assert_eq!(call_object(fixture, call3_id).debt, 1000);
        assert_eq!(call_object(fixture, call3_id).collateral, 4181);
    };
    final_check(&fixture);
    fixture.generate_block();
    final_check(&fixture);
}

/// `bsrm_no_settlement_tests/no_settlement_maker_small_settle_taker_test`: the
/// same margin call as the small-limit case, but the first taker step is a
/// force settlement.
#[test]
fn no_settlement_maker_small_settle_taker_test() {
    use chain_core::market::ForceSettlementObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::types::ids::ForceSettlementId;

    use crate::helpers::force_settle;

    let mut fixture = DatabaseFixture::for_test(
        "no_settlement_maker_small_limit_taker_test",
        "bsrm_no_settlement_tests",
    );
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller, seller2);
    let core = AssetId::default();
    for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, core)).unwrap();
    }

    let mpa = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 1)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = fixture
            .db
            .get::<AssetObject>(mpa.to_object_id())
            .unwrap()
            .bitasset_data_id
            .unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

    let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
    let call2_id = call2.base.id;

    feed.settlement_price = Price::new(Asset::new(1000, mpa), Asset::new(22, core));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(125_000, mpa), Asset::new(2000, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(try_borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4180, core)).is_err());
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4181, core)).unwrap();
    let call3_id = call3.base.id;

    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(1, core)).is_some());
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(749, core)).is_some());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(125_000, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    {
        let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .options
            .clone();
        options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
        options.extensions.value.margin_call_fee_ratio = Some(1);
        let op = AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    assert_eq!(bitasset(&fixture).median_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).current_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(130_000, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(50_000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller2.id, Asset::new(50_000, mpa)).unwrap();

    let call_object = |fixture: &DatabaseFixture, id| fixture.db.get::<CallOrderObject>(id).unwrap().clone();
    assert_eq!(call_object(&fixture, call_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);
    assert_eq!(call_object(&fixture, call3_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let order = |fixture: &DatabaseFixture, id| {
        fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone()
    };
    let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(210, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_mid).for_sale, 10_000);
    let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(275, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_high).for_sale, 10_000);
    let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(285, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_highest).for_sale, 10_000);
    assert_eq!(fixture.get_balance(seller.id, mpa), 250_000);
    assert_eq!(fixture.get_balance(seller.id, core), 0);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);

    let settled = match force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa)).unwrap() {
        OperationResult::Extendable(ext) => {
            let id = *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap();
            ForceSettlementId::from_object_id(id).unwrap()
        }
        other => panic!("expected an extendable result, got {other:?}"),
    };
    let final_check = |fixture: &DatabaseFixture| {
        assert!(fixture.db.find::<ForceSettlementObject>(settled.to_object_id()).unwrap().is_none());
        assert_eq!(fixture.get_balance(seller.id, mpa), 238_943);
        assert_eq!(fixture.get_balance(seller.id, core), 232);
        assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
        assert_eq!(fixture.get_balance(seller2.id, core), 0);
        assert!(bitasset(fixture).is_current_feed_price_capped());
        assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(
            bitasset(fixture).current_feed.settlement_price,
            Price::new(Asset::new(1_156_259, mpa), Asset::new(18_680, core))
        );
        assert!(!bitasset(fixture).is_globally_settled());
        assert_eq!(call_object(fixture, call_id).debt, 100_000);
        assert_eq!(call_object(fixture, call_id).collateral, 2750);
        assert_eq!(call_object(fixture, call2_id).debt, 88_943);
        assert_eq!(call_object(fixture, call2_id).collateral, 1868);
        assert_eq!(call_object(fixture, call3_id).debt, 100_000);
        assert_eq!(call_object(fixture, call3_id).collateral, 4181);
        assert_eq!(order(fixture, sell_mid).for_sale, 10_000);
        assert_eq!(order(fixture, sell_high).for_sale, 10_000);
    };
    final_check(&fixture);
    fixture.generate_block();
    final_check(&fixture);
}

/// `bsrm_no_settlement_tests/no_settlement_maker_small_limit_taker_test`: the
/// same margin call as the first case with larger positions and smaller taker
/// orders.
#[test]
fn no_settlement_maker_small_limit_taker_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;

    let mut fixture = DatabaseFixture::for_test(
        "no_settlement_maker_small_limit_taker_test",
        "bsrm_no_settlement_tests",
    );
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller, seller2);
    let core = AssetId::default();
    for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, core)).unwrap();
    }

    let mpa = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 1)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = fixture
            .db
            .get::<AssetObject>(mpa.to_object_id())
            .unwrap()
            .bitasset_data_id
            .unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);

    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

    let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
    let call2_id = call2.base.id;

    feed.settlement_price = Price::new(Asset::new(1000, mpa), Asset::new(22, core));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(125_000, mpa), Asset::new(2000, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(try_borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4180, core)).is_err());
    let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4181, core)).unwrap();
    let call3_id = call3.base.id;

    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(1, core)).is_some());
    assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(749, core)).is_some());
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(125_000, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    {
        let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let mut options = fixture
            .db
            .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
            .unwrap()
            .options
            .clone();
        options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
        options.extensions.value.margin_call_fee_ratio = Some(1);
        let op = AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
    }
    assert_eq!(bitasset(&fixture).median_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).current_feed.maximum_short_squeeze_ratio, 1300);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(130_000, mpa), Asset::new(2100, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());

    fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller.id, Asset::new(50_000, mpa)).unwrap();
    fixture.transfer(borrower3.id, seller2.id, Asset::new(50_000, mpa)).unwrap();

    let call_object = |fixture: &DatabaseFixture, id| fixture.db.get::<CallOrderObject>(id).unwrap().clone();
    assert_eq!(call_object(&fixture, call_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);
    assert_eq!(call_object(&fixture, call3_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);

    let order = |fixture: &DatabaseFixture, id| {
        fixture.db.get::<chain_core::market::LimitOrderObject>(id).unwrap().clone()
    };
    let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(210, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_mid).for_sale, 10_000);
    let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(275, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_high).for_sale, 10_000);
    let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(285, core), maximum_time(), Price::unit_price(core)).unwrap();
    assert_eq!(order(&fixture, sell_highest).for_sale, 10_000);
    assert_eq!(fixture.get_balance(seller.id, mpa), 250_000);
    assert_eq!(fixture.get_balance(seller.id, core), 0);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);

    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(11_100, mpa), Asset::new(210, core), maximum_time(), Price::unit_price(core));
    assert!(sell_low.is_none());
    assert_eq!(fixture.get_balance(seller.id, mpa), 238_943);
    assert_eq!(fixture.get_balance(seller.id, core), 232);
    assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
    assert_eq!(fixture.get_balance(seller2.id, core), 0);
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(1_156_259, mpa), Asset::new(18_680, core))
    );
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(call_object(&fixture, call_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2750);
    assert_eq!(call_object(&fixture, call2_id).debt, 88_943);
    assert_eq!(call_object(&fixture, call2_id).collateral, 1868);
    assert_eq!(call_object(&fixture, call3_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call3_id).collateral, 4181);
    let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core));
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
    assert!(sell_low.is_none());

    let final_check = |fixture: &DatabaseFixture| {
        assert_eq!(fixture.get_balance(seller.id, mpa), 138_973);
        assert_eq!(fixture.get_balance(seller.id, core), 2402);
        assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid).unwrap().is_none());
        assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_high).unwrap().is_none());
        assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
        assert_eq!(fixture.get_balance(seller2.id, core), 485);
        assert!(bitasset(fixture).is_current_feed_price_capped());
        assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(
            bitasset(fixture).current_feed.settlement_price,
            Price::new(Asset::new(896_649, mpa), Asset::new(19_620, core))
        );
        assert!(!bitasset(fixture).is_globally_settled());
        assert_eq!(call_object(fixture, call_id).debt, 68_973);
        assert_eq!(call_object(fixture, call_id).collateral, 1962);
        assert_eq!(call_object(fixture, call3_id).debt, 100_000);
        assert_eq!(call_object(fixture, call3_id).collateral, 4181);
        assert_eq!(order(fixture, sell_highest).for_sale, 10_000);
    };
    final_check(&fixture);
    fixture.generate_block();
    final_check(&fixture);
}

/// `bsrm_no_settlement_tests/no_settlement_update_debt_test`: each of the seven
/// debt/collateral updates of a call order is checked both before and after a
/// block is generated (the C++ commits and then pops the block).
#[test]
fn no_settlement_update_debt_test() {
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();

    // The cases: (delta_debt, delta_collateral) passed to `borrow` by
    // borrower2, and the expected state after the update.
    struct Expected {
        sell_mid: bool,
        sell_high: bool,
        sell_highest: bool,
        call2: bool,
        call: Option<(i64, i64)>,
        call2_state: Option<(i64, i64)>,
        capped_price: (i64, i64),
        borrower_core: i64,
        borrower2_core: i64,
        seller2_core: i64,
    }
    let cases = [
        Expected { sell_mid: true, sell_high: true, sell_highest: true, call2: true,
            call: Some((100_000, 2750)), call2_state: Some((100_000, 2101)),
            capped_price: (130_000, 2101), borrower_core: init_amount - 2750,
            borrower2_core: init_amount - 2101, seller2_core: 0 },
        Expected { sell_mid: false, sell_high: true, sell_highest: true, call2: true,
            call: Some((100_000, 2750)), call2_state: Some((90_000, 1989)),
            capped_price: (1_170_000, 19_890), borrower_core: init_amount - 2750,
            borrower2_core: init_amount - 2200, seller2_core: 210 },
        Expected { sell_mid: false, sell_high: true, sell_highest: true, call2: false,
            call: Some((100_000, 2750)), call2_state: None,
            capped_price: (13_000, 275), borrower_core: init_amount - 2750,
            borrower2_core: init_amount - 212, seller2_core: 210 },
        Expected { sell_mid: false, sell_high: true, sell_highest: true, call2: false,
            call: Some((99_000, 2729)), call2_state: None,
            capped_price: (128_700, 2729), borrower_core: init_amount - 2750,
            borrower2_core: init_amount - 191, seller2_core: 210 },
        Expected { sell_mid: false, sell_high: true, sell_highest: true, call2: true,
            call: Some((90_000, 2539)), call2_state: Some((100_000, 2751)),
            capped_price: (130_000, 2751), borrower_core: init_amount - 2750,
            borrower2_core: init_amount - 2751, seller2_core: 210 },
        Expected { sell_mid: false, sell_high: false, sell_highest: true, call2: false,
            call: Some((80_000, 2262)), call2_state: None,
            capped_price: (104_000, 2262), borrower_core: init_amount - 2750,
            borrower2_core: init_amount, seller2_core: 485 },
        Expected { sell_mid: true, sell_high: true, sell_highest: true, call2: true,
            call: None, call2_state: Some((100_000, 2100)),
            capped_price: (130_000, 2100), borrower_core: init_amount,
            borrower2_core: init_amount - 2100, seller2_core: 0 },
    ];

    for (i, expected) in cases.iter().enumerate() {
        let mut fixture = DatabaseFixture::for_test(
            "no_settlement_update_debt_test",
            "bsrm_no_settlement_tests",
        );
        let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller2);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }

        let mpa = match fixture
            .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 1)))
            .unwrap()
        {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let bitasset_id = fixture
                .db
                .get::<AssetObject>(mpa.to_object_id())
                .unwrap()
                .bitasset_data_id
                .unwrap();
            fixture
                .db
                .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
                .unwrap()
                .clone()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);

        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        feed.core_exchange_rate = feed.settlement_price;
        feed.maintenance_collateral_ratio = 1850;
        feed.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;

        feed.settlement_price = Price::new(Asset::new(1000, mpa), Asset::new(22, core));
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(
            bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(125_000, mpa), Asset::new(2000, core))
        );
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(try_borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4180, core)).is_err());
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(4181, core)).unwrap();
        let call3_id = call3.base.id;

        assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(1, core)).is_some());
        assert!(borrow(&mut fixture, borrower.id, Asset::new(0, mpa), Asset::new(749, core)).is_some());
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(
            bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(125_000, mpa), Asset::new(2100, core))
        );
        assert!(!bitasset(&fixture).is_globally_settled());

        {
            let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
            let mut options = fixture
                .db
                .get::<AssetBitassetDataObject>(object.bitasset_data_id.unwrap().to_object_id())
                .unwrap()
                .options
                .clone();
            options.extensions.value.maximum_short_squeeze_ratio = Some(1300);
            options.extensions.value.margin_call_fee_ratio = Some(11);
            let op = AssetUpdateBitassetOperation {
                issuer: sam.id,
                asset_to_update: mpa,
                new_options: options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.push_operation_void(Operation::AssetUpdateBitasset(op)).unwrap();
        }
        assert_eq!(bitasset(&fixture).median_feed.maximum_short_squeeze_ratio, 1300);
        assert_eq!(bitasset(&fixture).current_feed.maximum_short_squeeze_ratio, 1300);
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(
            bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(130_000, mpa), Asset::new(2100, core))
        );
        assert!(!bitasset(&fixture).is_globally_settled());

        fixture.transfer(borrower3.id, seller2.id, Asset::new(50_000, mpa)).unwrap();
        let call_state = |fixture: &DatabaseFixture, id| {
            let call = fixture.db.get::<CallOrderObject>(id).unwrap();
            (call.debt, call.collateral)
        };
        assert_eq!(call_state(&fixture, call_id), (100_000, 2750));
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2100));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 4181));

        let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(210, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(275, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(10_000, mpa), Asset::new(285, core), maximum_time(), Price::unit_price(core)).unwrap();
        let order_for_sale = |fixture: &DatabaseFixture, id| {
            fixture.db.get::<LimitOrderObject>(id).unwrap().for_sale
        };
        assert_eq!(order_for_sale(&fixture, sell_mid), 10_000);
        assert_eq!(order_for_sale(&fixture, sell_high), 10_000);
        assert_eq!(order_for_sale(&fixture, sell_highest), 10_000);
        assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
        assert_eq!(fixture.get_balance(seller2.id, core), 0);

        let (delta_debt, delta_collateral) = match i {
            0 => (0, 1),
            1 => (0, 100),
            2 => (-90_000, -1880),
            3 => (-91_000, -1880),
            4 => (0, 651),
            5 => (-100_000, -2100),
            6 => {
                try_borrow(&mut fixture, borrower.id, Asset::new(-100_000, mpa), Asset::new(-2750, core)).unwrap();
                (0, 0)
            }
            _ => unreachable!(),
        };
        if i != 6 {
            assert!(try_borrow(&mut fixture, borrower2.id, Asset::new(delta_debt, mpa), Asset::new(delta_collateral, core)).is_ok(), "i={i}");
        }

        let check_result = |fixture: &DatabaseFixture| {
            assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price);
            assert!(!bitasset(fixture).is_globally_settled());
            assert_eq!(call_state(fixture, call3_id), (100_000, 4181));
            assert_eq!(
                fixture.db.find::<LimitOrderObject>(sell_mid).unwrap().is_some(),
                expected.sell_mid,
                "i={i}: sell_mid"
            );
            assert_eq!(
                fixture.db.find::<LimitOrderObject>(sell_high).unwrap().is_some(),
                expected.sell_high,
                "i={i}: sell_high"
            );
            assert_eq!(
                fixture.db.find::<LimitOrderObject>(sell_highest).unwrap().is_some(),
                expected.sell_highest,
                "i={i}: sell_highest"
            );
            if expected.sell_high {
                assert_eq!(order_for_sale(fixture, sell_high), 10_000);
            }
            if expected.sell_highest {
                assert_eq!(order_for_sale(fixture, sell_highest), 10_000);
            }
            assert_eq!(
                bitasset(fixture).current_feed.settlement_price,
                Price::new(Asset::new(expected.capped_price.0, mpa), Asset::new(expected.capped_price.1, core)),
                "i={i}: capped price"
            );
            assert!(bitasset(fixture).is_current_feed_price_capped());
            assert_eq!(
                fixture.db.find::<CallOrderObject>(call_id).unwrap().map(|c| (c.debt, c.collateral)),
                expected.call,
                "i={i}: call"
            );
            assert_eq!(
                fixture.db.find::<CallOrderObject>(call2_id).unwrap().map(|c| (c.debt, c.collateral)),
                expected.call2_state,
                "i={i}: call2"
            );
            assert_eq!(fixture.get_balance(borrower.id, core), expected.borrower_core, "i={i}: borrower core");
            assert_eq!(fixture.get_balance(borrower2.id, core), expected.borrower2_core, "i={i}: borrower2 core");
            assert_eq!(fixture.get_balance(seller2.id, mpa), 20_000);
            assert_eq!(fixture.get_balance(seller2.id, core), expected.seller2_core, "i={i}: seller2 core");
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
    }
}

/// `bsrm_no_settlement_tests/no_settlement_taker_test`: eighteen taker
/// scenarios (limit orders and force settlements of various sizes) against the
/// same set of margin-called call orders, checked before and after a block.
#[test]
fn no_settlement_taker_test() {
    use chain_core::market::{ForceSettlementObject, LimitOrderObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::types::ids::ForceSettlementId;

    use crate::helpers::force_settle;

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();

    struct Expected {
        sell_low: bool,
        sell_mid: bool,
        sell_high: bool,
        sell_highest: bool,
        call: Option<(i64, i64)>,
        call2: Option<(i64, i64)>,
        capped_price: (i64, i64),
        capped: bool,
        borrower_core: i64,
        borrower2_core: i64,
        seller_core: i64,
        seller2_core: i64,
        settle_balance: Option<i64>,
        settle_cleared: bool,
        settle2_cleared: bool,
    }
    let d = init_amount;
    let cases = [
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: Some((1000, 2100)), capped_price: (13, 21), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 0, seller2_core: 0,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: Some((889, 1869)), capped_price: (11557, 18690), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 230, seller2_core: 0,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: Some((789, 1678)), capped_price: (10257, 16780), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 210, seller2_core: 210,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: None, capped_price: (130, 275), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100 + 3, seller_core: 1870, seller2_core: 210,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: true, sell_highest: true,
            call: Some((980, 2708)), call2: None, capped_price: (1274, 2708), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100 + 45, seller_core: 1870, seller2_core: 210,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((800, 2262)), call2: None, capped_price: (1040, 2262), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100 + 214, seller_core: 1870, seller2_core: 485,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((750, 2173)), call2: None, capped_price: (10, 22), capped: false,
            borrower_core: d - 2750, borrower2_core: d - 2100 + 303, seller_core: 1870, seller2_core: 485,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: Some((200, 1074)), call2: None, capped_price: (10, 22), capped: false,
            borrower_core: d - 2750, borrower2_core: d - 2100 + 4, seller_core: 3740, seller2_core: 0,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: None, call2: None, capped_price: (10, 22), capped: false,
            borrower_core: d - 2750 + 1807, borrower2_core: d - 2100 + 1157, seller_core: 1870, seller2_core: 0,
            settle_balance: None, settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: Some((889, 1867)), capped_price: (11557, 18670), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 231, seller2_core: 0,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: true, sell_high: true, sell_highest: true,
            call: Some((1000, 2750)), call2: Some((10, 21)), capped_price: (13, 21), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 2061, seller2_core: 0,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((805, 2272)), call2: None, capped_price: (10465, 22720), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 2071, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((800, 2262)), call2: None, capped_price: (1040, 2262), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 2083, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((750, 2121)), call2: None, capped_price: (975, 2121), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 2223, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((50, 142)), call2: None, capped_price: (65, 142), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 4185, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: None, call2: None, capped_price: (10, 22), capped: false,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 4326, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: None, call2: None, capped_price: (10, 22), capped: false,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 4326, seller2_core: 485,
            settle_balance: Some(200), settle_cleared: false, settle2_cleared: false },
        Expected { sell_low: false, sell_mid: false, sell_high: false, sell_highest: true,
            call: Some((805, 2272)), call2: None, capped_price: (10465, 22720), capped: true,
            borrower_core: d - 2750, borrower2_core: d - 2100, seller_core: 2071, seller2_core: 485,
            settle_balance: None, settle_cleared: true, settle2_cleared: true },
    ];

    for (i, expected) in cases.iter().enumerate() {
        let mut fixture = DatabaseFixture::for_test("no_settlement_taker_test", "bsrm_no_settlement_tests");
        let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, seller, seller2);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }

        let mut create = mpa_create("SAMMPA", sam.id, 1);
        create.bitasset_opts.as_mut().unwrap().extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let bitasset_id = fixture
                .db
                .get::<AssetObject>(mpa.to_object_id())
                .unwrap()
                .bitasset_data_id
                .unwrap();
            fixture
                .db
                .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
                .unwrap()
                .clone()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 1);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);

        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(Asset::new(1, mpa), Asset::new(1, core));
        feed.core_exchange_rate = feed.settlement_price;
        feed.maintenance_collateral_ratio = 1850;
        feed.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, feed.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, feed.settlement_price);

        let call = borrow(&mut fixture, borrower.id, Asset::new(1000, mpa), Asset::new(2750, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(1000, mpa), Asset::new(4181, core)).unwrap();
        let call3_id = call3.base.id;

        fixture.transfer(borrower.id, seller.id, Asset::new(1000, mpa)).unwrap();
        fixture.transfer(borrower2.id, seller.id, Asset::new(1000, mpa)).unwrap();
        fixture.transfer(borrower3.id, seller.id, Asset::new(500, mpa)).unwrap();
        fixture.transfer(borrower3.id, seller2.id, Asset::new(500, mpa)).unwrap();
        let mut expected_seller_balance_mpa = 2500;
        let mut expected_seller2_balance_mpa = 500;
        let sell_highest = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(285, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_high = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(275, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_mid = create_sell_order(&mut fixture, seller2.id, Asset::new(100, mpa), Asset::new(210, core), maximum_time(), Price::unit_price(core)).unwrap();
        expected_seller2_balance_mpa -= 300;

        let mut sell_low_id = None;
        let mut settle_id = None;
        let mut settle2_id = None;
        let sell_low_case = match i {
            1 => Some((111, 230)),
            2 => Some((111, 210)),
            3 => Some((900, 1870)),
            4 => Some((920, 1870)),
            5 => Some((1000, 1870)),
            6 => Some((1050, 1870)),
            7 => Some((1800, 1870 * 2)),
            8 => Some((2000, 1870)),
            _ => None,
        };
        if let Some((amount, min_core)) = sell_low_case {
            let id = create_sell_order(&mut fixture, seller.id, Asset::new(amount, mpa), Asset::new(min_core, core), maximum_time(), Price::unit_price(core)).unwrap();
            expected_seller_balance_mpa -= amount;
            sell_low_id = Some(id);
        } else {
            let settle_amount = match i {
                9 => Some(111), 10 => Some(990), 11 => Some(995), 12 => Some(1000),
                13 => Some(1050), 14 => Some(1750), 15 => Some(1800), 16 => Some(2000),
                _ => None,
            };
            if let Some(amount) = settle_amount {
                let result = force_settle(&mut fixture, seller.id, Asset::new(amount, mpa)).unwrap();
                let id = match result {
                    OperationResult::Extendable(ext) => {
                        let id = *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap();
                        ForceSettlementId::from_object_id(id).unwrap()
                    }
                    other => panic!("expected an extendable result, got {other:?}"),
                };
                assert!(fixture.db.find::<ForceSettlementObject>(id.to_object_id()).unwrap().is_some());
                expected_seller_balance_mpa -= amount;
                settle_id = Some(id);
            } else if i == 17 {
                for amount in [492, 503] {
                    let result = force_settle(&mut fixture, seller.id, Asset::new(amount, mpa)).unwrap();
                    let id = match result {
                        OperationResult::Extendable(ext) => {
                            let id = *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap();
                            ForceSettlementId::from_object_id(id).unwrap()
                        }
                        other => panic!("expected an extendable result, got {other:?}"),
                    };
                    assert!(fixture.db.find::<ForceSettlementObject>(id.to_object_id()).unwrap().is_some());
                    if settle_id.is_none() { settle_id = Some(id); } else { settle2_id = Some(id); }
                }
                expected_seller_balance_mpa -= 995;
            }
        }
        assert_eq!(fixture.get_balance(seller.id, mpa), expected_seller_balance_mpa, "i={i}: seller mpa");
        assert_eq!(fixture.get_balance(seller.id, core), 0, "i={i}: seller core before feed");
        let call_state = |fixture: &DatabaseFixture, id| {
            fixture.db.get::<CallOrderObject>(id).unwrap().clone()
        };
        assert_eq!(call_state(&fixture, call_id).debt, 1000);
        assert_eq!(call_state(&fixture, call_id).collateral, 2750);
        assert_eq!(call_state(&fixture, call2_id).debt, 1000);
        assert_eq!(call_state(&fixture, call2_id).collateral, 2100);
        assert_eq!(call_state(&fixture, call3_id).debt, 1000);
        assert_eq!(call_state(&fixture, call3_id).collateral, 4181);

        feed.settlement_price = Price::new(Asset::new(10, mpa), Asset::new(22, core));
        feed.maximum_short_squeeze_ratio = 1300;
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(feed_icr));
        let order_exists = |fixture: &DatabaseFixture, id| fixture.db.find::<LimitOrderObject>(id).unwrap().is_some();
        let order_for_sale = |fixture: &DatabaseFixture, id| fixture.db.get::<LimitOrderObject>(id).unwrap().for_sale;

        let check_result = |fixture: &DatabaseFixture| {
            assert_eq!(bitasset(fixture).median_feed.settlement_price, feed.settlement_price, "i={i}");
            assert!(!bitasset(fixture).is_globally_settled(), "i={i}");
            assert_eq!(fixture.get_balance(seller.id, mpa), expected_seller_balance_mpa, "i={i}: seller mpa");
            assert_eq!(fixture.get_balance(seller2.id, mpa), expected_seller2_balance_mpa, "i={i}: seller2 mpa");
            assert_eq!(call_state(fixture, call3_id).debt, 1000, "i={i}");
            assert_eq!(call_state(fixture, call3_id).collateral, 4181, "i={i}");
            if let Some(id) = sell_low_id {
                assert_eq!(order_exists(fixture, id), expected.sell_low, "i={i}: sell_low");
                if expected.sell_low { assert_eq!(order_for_sale(fixture, id), 111); }
            }
            assert_eq!(order_exists(fixture, sell_mid), expected.sell_mid, "i={i}: sell_mid");
            assert_eq!(order_exists(fixture, sell_high), expected.sell_high, "i={i}: sell_high");
            assert_eq!(order_exists(fixture, sell_highest), expected.sell_highest, "i={i}: sell_highest");
            if expected.sell_mid { assert_eq!(order_for_sale(fixture, sell_mid), 100); }
            if expected.sell_high { assert_eq!(order_for_sale(fixture, sell_high), 100); }
            if expected.sell_highest { assert_eq!(order_for_sale(fixture, sell_highest), 100); }
            assert_eq!(
                bitasset(fixture).current_feed.settlement_price,
                Price::new(Asset::new(expected.capped_price.0, mpa), Asset::new(expected.capped_price.1, core)),
                "i={i}: capped price"
            );
            assert_eq!(bitasset(fixture).is_current_feed_price_capped(), expected.capped, "i={i}: capped");
            assert_eq!(
                fixture.db.find::<CallOrderObject>(call_id).unwrap().map(|c| (c.debt, c.collateral)),
                expected.call, "i={i}: call"
            );
            assert_eq!(
                fixture.db.find::<CallOrderObject>(call2_id).unwrap().map(|c| (c.debt, c.collateral)),
                expected.call2, "i={i}: call2"
            );
            assert_eq!(fixture.get_balance(borrower.id, core), expected.borrower_core, "i={i}: borrower core");
            assert_eq!(fixture.get_balance(borrower2.id, core), expected.borrower2_core, "i={i}: borrower2 core");
            assert_eq!(fixture.get_balance(seller.id, core), expected.seller_core, "i={i}: seller core");
            assert_eq!(fixture.get_balance(seller2.id, core), expected.seller2_core, "i={i}: seller2 core");
            if let Some(id) = settle_id {
                if let Some(balance) = expected.settle_balance {
                    assert_eq!(fixture.db.get::<ForceSettlementObject>(id.to_object_id()).unwrap().balance.amount, balance, "i={i}: settle balance");
                } else {
                    assert!(fixture.db.find::<ForceSettlementObject>(id.to_object_id()).unwrap().is_none(), "i={i}: settle cleared");
                }
            }
            if let Some(id) = settle2_id {
                assert_eq!(fixture.db.find::<ForceSettlementObject>(id.to_object_id()).unwrap().is_none(), expected.settle2_cleared, "i={i}: settle2");
            }
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
    }
}
