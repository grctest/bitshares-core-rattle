//! Port of `tests/tests/bsrm_indvd_settlement_tests.cpp`.

use chain_core::asset::{AssetBitassetDataObject, AssetObject};
use chain_core::market::{CallOrderObject, ForceSettlementObject};
use chain_core::helpers::TimePointSec;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::{
    AssetCreateOperation, BitassetOptions,
};
use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId, ForceSettlementId};
use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

use crate::helpers::{borrow, force_settle, publish_feed, update_feed_producers};

/// The USDBIT-style MPA create of these tests: 1% market fee, feeds and
/// settlement options, a BSRM and a margin call fee ratio.
fn mpa_create(
    symbol: &str,
    issuer: AccountId,
    force_settlement_delay_sec: u32,
) -> AssetCreateOperation {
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
        feed_lifetime_sec: 86_400,
        force_settlement_delay_sec,
        ..BitassetOptions::default()
    });
    create
        .bitasset_opts
        .as_mut()
        .unwrap()
        .extensions
        .value
        .black_swan_response_method = Some(3); // individual settlement to order
    create
        .bitasset_opts
        .as_mut()
        .unwrap()
        .extensions
        .value
        .margin_call_fee_ratio = Some(11);
    create
}

fn balance(fixture: &DatabaseFixture, who: AccountId, asset: AssetId) -> i64 {
    fixture.db.get_balance(who, asset).unwrap().amount.get()
}

fn call_state(fixture: &DatabaseFixture, id: chain_core::prelude::ObjectIdType) -> (i64, i64) {
    let call = fixture.db.get::<CallOrderObject>(id).unwrap();
    (call.debt, call.collateral)
}

/// `bsrm_indvd_settlement_tests/settle_order_cancel_due_to_no_debt_position`:
/// a force settlement is cancelled when the call position it settled against
/// no longer exists.
#[test]
fn settle_order_cancel_due_to_no_debt_position() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;

    let mut fixture = DatabaseFixture::for_test(
        "settle_order_cancel_due_to_no_debt_position",
        "bsrm_indvd_settlement_tests",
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
    actors!(fixture, sam, feeder, borrower, seller);
    for who in [sam.id, feeder.id, borrower.id] {
        fixture
            .fund(who, Asset::new(10_000_000 * 100_000, AssetId::default()))
            .unwrap();
    }
    let core = AssetId::default();

    // Two MPAs: one settles after 600 seconds, the other after 60000.
    let mpa = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA", sam.id, 600)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let mpa2 = match fixture
        .push_operation(Operation::AssetCreate(mpa_create("SAMMPA2", sam.id, 60_000)))
        .unwrap()
    {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    update_feed_producers(&mut fixture, mpa2, &[feeder.id]);

    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    let mut feed2 = feed.clone();
    feed2.settlement_price = Price::new(Asset::new(100, mpa2), Asset::new(1, core));
    feed2.core_exchange_rate = feed2.settlement_price;
    publish_feed(&mut fixture, mpa2, feeder.id, &feed2, Some(1900));

    let bitasset_id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset.median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
    assert!(!bitasset.is_globally_settled());
    assert!(!bitasset.is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa2), Asset::new(2100, core)).unwrap();
    let call2_id = call2.base.id;
    fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa2)).unwrap();
    let call_object = |fixture: &DatabaseFixture, id| fixture.db.get::<CallOrderObject>(id).unwrap().clone();
    assert_eq!(call_object(&fixture, call_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call_id).collateral, 2000);
    assert_eq!(call_object(&fixture, call2_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);
    assert_eq!(fixture.get_balance(seller.id, mpa), 100_000);
    assert_eq!(fixture.get_balance(seller.id, mpa2), 100_000);
    assert_eq!(fixture.get_balance(seller.id, core), 0);

    // The price drops: the first call order is settled to an order, the
    // second one stays.
    feed.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, core));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset.median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
    assert!(!bitasset.is_globally_settled());
    assert!(!bitasset.is_individually_settled_to_fund());
    {
        let settled_debt = fixture.db.find_settled_debt_order(mpa).unwrap().unwrap();
        assert_eq!(settled_debt.for_sale, 1983);
        assert_eq!(settled_debt.amount_to_receive().amount.get(), 100_000);
    }
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(call_object(&fixture, call2_id).debt, 100_000);
    assert_eq!(call_object(&fixture, call2_id).collateral, 2100);

    // Both settle orders are created.
    let settle = |result: OperationResult| -> ForceSettlementId {
        match result {
            OperationResult::Extendable(ext) => {
                let id = *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap();
                ForceSettlementId::from_object_id(id).unwrap()
            }
            other => panic!("expected an extendable result, got {other:?}"),
        }
    };
    let settle_id = settle(force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa)).unwrap());
    assert!(fixture.db.find::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().is_some());
    assert_eq!(
        fixture.db.get::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().balance.amount.get(),
        11_100
    );
    let settle2_id = settle(force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa2)).unwrap());
    assert!(fixture.db.find::<ForceSettlementObject>(settle2_id.to_object_id()).unwrap().is_some());
    assert_eq!(fixture.get_balance(seller.id, mpa), 88_900);
    assert_eq!(fixture.get_balance(seller.id, mpa2), 88_900);
    assert_eq!(fixture.get_balance(seller.id, core), 0);

    // After the 600-second delay the first settle order is processed: there is
    // no debt position to settle against, so it is cancelled and refunded.
    let target = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 600);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset.median_feed.settlement_price, feed.settlement_price);
    assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
    assert!(!bitasset.is_globally_settled());
    assert!(!bitasset.is_individually_settled_to_fund());
    {
        let settled_debt = fixture.db.find_settled_debt_order(mpa).unwrap().unwrap();
        assert_eq!(settled_debt.for_sale, 1983); // no change
        assert_eq!(settled_debt.amount_to_receive().amount.get(), 100_000);
    }
    assert!(fixture.db.find::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().is_none());
    assert!(fixture.db.find::<ForceSettlementObject>(settle2_id.to_object_id()).unwrap().is_some());
    assert_eq!(fixture.get_balance(seller.id, mpa), 100_000);
    assert_eq!(fixture.get_balance(seller.id, mpa2), 88_900);
    assert_eq!(fixture.get_balance(seller.id, core), 0);
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_fund_and_no_feed`: an
/// individual-settlement-to-fund bitasset keeps its settlement pool after the
/// feed expires, and force settlement pays out from the pool with no feed.
#[test]
fn individual_settlement_to_fund_and_no_feed() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;
    use protocol::core::base::ExtendableOperationResult;

    let mut fixture = DatabaseFixture::for_test("individual_settlement_to_fund_and_no_feed", "bsrm_indvd_settlement_tests");
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower, borrower2, seller);
    let core = AssetId::default();
    let init_amount = 10_000_000 * 100_000;
    for who in [sam.id, feeder.id] {
        fixture.fund(who, Asset::new(init_amount, core)).unwrap();
    }
    let samcoin = fixture.create_user_issued_asset_with(
        "SAMCOIN", sam.id, 1,
        Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, core)),
        2, 100, Default::default(),
    ).unwrap();
    fixture.issue_uia(borrower.id, Asset::new(init_amount, samcoin)).unwrap();
    fixture.issue_uia(borrower2.id, Asset::new(init_amount, samcoin)).unwrap();

    let mut create = mpa_create("SAMMPA", sam.id, 0);
    let opts = create.bitasset_opts.as_mut().unwrap();
    opts.feed_lifetime_sec = 300;
    opts.force_settlement_delay_sec = 86_400;
    opts.short_backing_asset = samcoin;
    opts.extensions.value.black_swan_response_method = Some(2); // individual settlement to fund
    opts.extensions.value.force_settle_fee_percent = Some(300);
    let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
        OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
        fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
    };
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 2);
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mut f = PriceFeed::default();
    f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, samcoin));
    f.core_exchange_rate = Price::new(Asset::new(100, mpa), Asset::new(1, core));
    f.maintenance_collateral_ratio = 1850;
    f.maximum_short_squeeze_ratio = 1250;
    let feed_icr = 1900;
    publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
    assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
    assert!(!bitasset(&fixture).is_current_feed_price_capped());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, samcoin)).unwrap();
    let call_id = call.base.id;
    let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2500, samcoin)).unwrap();
    let call2_id = call2.base.id;
    fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
    assert_eq!(call_state(&fixture, call_id), (100_000, 2000));
    assert_eq!(call_state(&fixture, call2_id), (100_000, 2500));
    assert_eq!(balance(&fixture, seller.id, mpa), 200_000);
    assert_eq!(balance(&fixture, seller.id, samcoin), 0);

    f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, samcoin));
    publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
    assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
    assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
    assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
    assert_eq!(
        bitasset(&fixture).current_feed.settlement_price,
        Price::new(Asset::new(100_000 * 1239, mpa), Asset::new(1983 * 1000, samcoin))
    );
    assert!(bitasset(&fixture).is_current_feed_price_capped());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(call_state(&fixture, call2_id), (100_000, 2500));

    // Let the feed expire: the individual settlement fund remains.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 350);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(bitasset(&fixture).median_feed.settlement_price.is_null());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).is_individually_settled_to_fund());
    assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
    assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert_eq!(call_state(&fixture, call2_id), (100_000, 2500));
    assert!(force_settle(&mut fixture, seller.id, Asset::new(100_001, mpa)).is_err());

    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2587_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let result = force_settle(&mut fixture, seller.id, Asset::new(100_001, mpa)).unwrap();
    let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
        panic!("expected an extendable result");
    };
    assert!(value.new_objects.is_none());
    assert_eq!(value.paid.as_ref().unwrap(), &vec![Asset::new(100_000, mpa)]);
    assert_eq!(value.received.as_ref().unwrap(), &vec![Asset::new(1964, samcoin)]);
    assert_eq!(value.fees.as_ref().unwrap(), &vec![Asset::new(19, samcoin)]);
    let check_result = |fixture: &mut DatabaseFixture| {
        assert_eq!(bitasset(fixture).individual_settlement_fund, 0);
        assert_eq!(bitasset(fixture).individual_settlement_debt, 0);
        assert!(!bitasset(fixture).is_globally_settled());
        assert!(!bitasset(fixture).is_individually_settled_to_fund());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
        assert!(bitasset(fixture).median_feed.settlement_price.is_null());
        assert!(bitasset(fixture).current_feed.settlement_price.is_null());
        assert!(!bitasset(fixture).is_current_feed_price_capped());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(call_state(fixture, call2_id), (100_000, 2500));
        assert_eq!(balance(fixture, seller.id, mpa), 100_000);
        assert_eq!(balance(fixture, seller.id, samcoin), 1964);
        assert!(force_settle(fixture, seller.id, Asset::new(1000, mpa)).is_err());
    };
    check_result(&mut fixture);
    fixture.generate_block();
    check_result(&mut fixture);
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_fund_and_disable_force_settle_test`:
/// force settlement pays out from the individual settlement pool even when the
/// `disable_force_settle` flag is set, with and without a live feed.
#[test]
fn individual_settlement_to_fund_and_disable_force_settle_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;
    use protocol::core::base::ExtendableOperationResult;
    use protocol::types::permissions::IssuerPermissions;

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for i in 0..2 {
        let mut fixture = DatabaseFixture::for_test(
            "individual_settlement_to_fund_and_disable_force_settle_test",
            "bsrm_indvd_settlement_tests",
        );
        let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, seller);
        for who in [sam.id, feeder.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let samcoin = fixture.create_user_issued_asset_with(
            "SAMCOIN", sam.id, IssuerPermissions::CHARGE_MARKET_FEE,
            Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, core)),
            2, 100, Default::default(),
        ).unwrap();
        fixture.issue_uia(borrower.id, Asset::new(init_amount, samcoin)).unwrap();
        fixture.issue_uia(borrower2.id, Asset::new(init_amount, samcoin)).unwrap();
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        create.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE | IssuerPermissions::DISABLE_FORCE_SETTLE;
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.feed_lifetime_sec = 300;
        opts.force_settlement_delay_sec = 86_400;
        opts.short_backing_asset = samcoin;
        opts.extensions.value.black_swan_response_method = Some(2);
        opts.extensions.value.force_settle_fee_percent = Some(300);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 2);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, samcoin));
        f.core_exchange_rate = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_current_feed_price_capped());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, samcoin)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2500, samcoin)).unwrap();
        let call2_id = call2.base.id;
        fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        assert_eq!(call_state(&fixture, call_id), (100_000, 2000));
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2500));
        assert_eq!(balance(&fixture, seller.id, mpa), 200_000);
        assert!(force_settle(&mut fixture, seller.id, Asset::new(1000, mpa)).is_err());

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, samcoin));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(bitasset(&fixture).is_individually_settled_to_fund());
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
        assert_eq!(
            bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(100_000 * 1239, mpa), Asset::new(1983 * 1000, samcoin))
        );
        assert!(bitasset(&fixture).is_current_feed_price_capped());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2500));
        if i == 1 {
            let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 350);
            fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
            fixture.set_expiration();
            assert!(bitasset(&fixture).median_feed.settlement_price.is_null());
            assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
            assert!(bitasset(&fixture).is_individually_settled_to_fund());
            assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        }
        let result = force_settle(&mut fixture, seller.id, Asset::new(10_000, mpa)).unwrap();
        let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
            panic!("expected an extendable result");
        };
        assert!(value.new_objects.is_none());
        assert_eq!(value.paid.as_ref().unwrap(), &vec![Asset::new(9985, mpa)]);
        assert_eq!(value.received.as_ref().unwrap(), &vec![Asset::new(197, samcoin)]);
        assert_eq!(value.fees.as_ref().unwrap(), &vec![Asset::new(1, samcoin)]);
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1785);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 90_015);
        assert!(bitasset(&fixture).is_individually_settled_to_fund());
        if i == 0 {
            assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
            assert_eq!(
                bitasset(&fixture).current_feed.settlement_price,
                Price::new(Asset::new(90_015 * 1239, mpa), Asset::new(1785 * 1000, samcoin))
            );
            assert!(bitasset(&fixture).is_current_feed_price_capped());
        } else {
            assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
            assert!(!bitasset(&fixture).is_current_feed_price_capped());
        }
        assert_eq!(balance(&fixture, seller.id, mpa), 190_015);
        assert_eq!(balance(&fixture, seller.id, samcoin), 197);

        let result = force_settle(&mut fixture, seller.id, Asset::new(150_000, mpa)).unwrap();
        let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
            panic!("expected an extendable result");
        };
        let check_result = |fixture: &mut DatabaseFixture| {
            assert!(value.new_objects.is_none());
            assert_eq!(value.paid.as_ref().unwrap(), &vec![Asset::new(90_015, mpa)]);
            assert_eq!(value.received.as_ref().unwrap(), &vec![Asset::new(1768, samcoin)]);
            assert_eq!(value.fees.as_ref().unwrap(), &vec![Asset::new(17, samcoin)]);
            assert_eq!(bitasset(fixture).individual_settlement_fund, 0);
            assert_eq!(bitasset(fixture).individual_settlement_debt, 0);
            assert!(!bitasset(fixture).is_globally_settled());
            assert!(!bitasset(fixture).is_individually_settled_to_fund());
            assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
            if i == 0 {
                assert_eq!(bitasset(fixture).median_feed.settlement_price, f.settlement_price);
                assert_eq!(bitasset(fixture).current_feed.settlement_price, f.settlement_price);
                assert!(!bitasset(fixture).is_current_feed_price_capped());
            } else {
                assert!(bitasset(fixture).current_feed.settlement_price.is_null());
                assert!(!bitasset(fixture).is_current_feed_price_capped());
            }
            assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
            assert_eq!(call_state(fixture, call2_id), (100_000, 2500));
            assert_eq!(balance(fixture, seller.id, mpa), 100_000);
            assert_eq!(balance(fixture, seller.id, samcoin), 1965);
            assert!(force_settle(fixture, seller.id, Asset::new(1000, mpa)).is_err());
        };
        check_result(&mut fixture);
        fixture.generate_block();
        check_result(&mut fixture);
    }
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_fund_and_taking_test`:
/// taking from the individual settlement fund by force settlement, with and
/// without a live feed after core-2582.
#[test]
fn individual_settlement_to_fund_and_taking_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;
    use protocol::core::base::ExtendableOperationResult;

    use crate::helpers::{create_sell_order, try_borrow};

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for i in 0..3 {
        let mut fixture = DatabaseFixture::for_test(
            "individual_settlement_to_fund_and_taking_test",
            "bsrm_indvd_settlement_tests",
        );
        let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        if i == 2 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2582_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, borrower4, borrower5, seller, seller2);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id, borrower4.id, borrower5.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.force_settlement_delay_sec = 86_400;
        opts.extensions.value.black_swan_response_method = Some(2);
        opts.extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 2);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.core_exchange_rate = f.settlement_price;
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_current_feed_price_capped());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(2200, core)).unwrap();
        let call3_id = call3.base.id;
        let call4 = borrow(&mut fixture, borrower4.id, Asset::new(100_000, mpa), Asset::new(2500, core)).unwrap();
        let call4_id = call4.base.id;
        fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower3.id, seller2.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower4.id, seller2.id, Asset::new(100_000, mpa)).unwrap();
        assert_eq!(call_state(&fixture, call_id), (100_000, 2000));
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2100));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 2200));
        assert_eq!(call_state(&fixture, call4_id), (100_000, 2500));
        assert_eq!(balance(&fixture, seller.id, mpa), 200_000);
        assert_eq!(balance(&fixture, seller2.id, mpa), 200_000);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(bitasset(&fixture).is_individually_settled_to_fund());
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
        assert_eq!(
            bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(100_000 * 1239, mpa), Asset::new(1983 * 1000, core))
        );
        assert!(bitasset(&fixture).is_current_feed_price_capped());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2100));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 2200));
        assert_eq!(call_state(&fixture, call4_id), (100_000, 2500));
        assert!(try_borrow(&mut fixture, borrower5.id, Asset::new(100_000, mpa), Asset::new(3135, core)).is_err());
        let call5 = borrow(&mut fixture, borrower5.id, Asset::new(100_000, mpa), Asset::new(3136, core)).unwrap();
        assert_eq!(call_state(&fixture, call5.base.id), (100_000, 3136));
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(80_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
        assert_eq!(call_state(&fixture, call2_id), (20_020, 500));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 2200));
        assert_eq!(call_state(&fixture, call4_id), (100_000, 2500));
        assert_eq!(balance(&fixture, seller.id, mpa), 120_020);
        assert_eq!(balance(&fixture, seller.id, core), 1586);
        assert_eq!(balance(&fixture, seller2.id, mpa), 200_000);
        assert_eq!(balance(&fixture, seller2.id, core), 0);
        let limit_id = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(2000, core), maximum_time(), Price::unit_price(core)).unwrap();
        assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 100_000);
        assert!(force_settle(&mut fixture, seller2.id, Asset::new(50, mpa)).is_err());

        let amount_to_settle = if i == 0 { 150_000 } else { 100_000 };
        if i == 1 {
            assert!(force_settle(&mut fixture, seller2.id, Asset::new(amount_to_settle, mpa)).is_err());
            fixture.generate_block();
            fixture.pop_block().unwrap();
            continue;
        }
        let result = force_settle(&mut fixture, seller2.id, Asset::new(amount_to_settle, mpa)).unwrap();
        let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
            panic!("expected an extendable result");
        };
        let check_result = |fixture: &mut DatabaseFixture| {
            if i == 0 {
                assert!(value.new_objects.is_some());
            } else {
                assert!(value.new_objects.is_none());
            }
            assert_eq!(value.paid.as_ref().unwrap(), &vec![Asset::new(100_000, mpa)]);
            assert_eq!(value.received.as_ref().unwrap(), &vec![Asset::new(1983, core)]);
            let b = bitasset(fixture);
            assert_eq!(b.median_feed.settlement_price, f.settlement_price);
            assert!(!b.is_globally_settled());
            assert!(!b.is_individually_settled_to_fund());
            assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
            assert_eq!(b.individual_settlement_fund, 0);
            assert_eq!(b.individual_settlement_debt, 0);
            assert_eq!(b.current_feed.settlement_price, f.settlement_price);
            assert!(!b.is_current_feed_price_capped());
            assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
            assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(limit_id).unwrap().is_none());
            if i == 0 {
                let settle_id = *value.new_objects.as_ref().unwrap().iter().next().unwrap();
                assert!(fixture.db.find::<ForceSettlementObject>(settle_id).unwrap().is_none());
                assert_eq!(call_state(fixture, call4_id), (70_063, 1883));
                assert_eq!(balance(fixture, seller.id, mpa), 20_020);
                assert_eq!(balance(fixture, seller.id, core), 3586);
                assert_eq!(balance(fixture, seller2.id, mpa), 50_043);
                assert_eq!(balance(fixture, seller2.id, core), 3005);
                assert_eq!(balance(fixture, borrower.id, core), init_amount - 2000);
                assert_eq!(balance(fixture, borrower2.id, core), init_amount - 2013);
                assert_eq!(balance(fixture, borrower3.id, core), init_amount - 2018);
                assert_eq!(balance(fixture, borrower4.id, core), init_amount - 2500);
                assert_eq!(balance(fixture, borrower5.id, core), init_amount - 3136);
            } else {
                assert_eq!(call_state(fixture, call2_id), (20_020, 500));
                assert_eq!(call_state(fixture, call4_id), (100_000, 2500));
                assert_eq!(balance(fixture, seller.id, mpa), 20_020);
                assert_eq!(balance(fixture, seller.id, core), 3586);
                assert_eq!(balance(fixture, seller2.id, mpa), 100_000);
                assert_eq!(balance(fixture, seller2.id, core), 1983);
                assert_eq!(balance(fixture, borrower.id, core), init_amount - 2000);
                assert_eq!(balance(fixture, borrower2.id, core), init_amount - 2100);
                assert_eq!(balance(fixture, borrower3.id, core), init_amount - 2018);
                assert_eq!(balance(fixture, borrower4.id, core), init_amount - 2500);
                assert_eq!(balance(fixture, borrower5.id, core), init_amount - 3136);
            }
        };
        check_result(&mut fixture);
        fixture.generate_block();
        check_result(&mut fixture);
    }
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_order_and_matching_as_taker_test`:
/// a taker limit order matches the settled-debt order of an
/// individual-settlement-to-order bitasset in six configurations.
#[test]
fn individual_settlement_to_order_and_matching_as_taker_test() {
    use chain_core::asset::AssetDynamicDataObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;

    use crate::helpers::create_sell_order;

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for i in 0..6 {
        let mut fixture = DatabaseFixture::for_test(
            "individual_settlement_to_order_and_matching_as_taker_test",
            "bsrm_indvd_settlement_tests",
        );
        let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        if i >= 1 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, seller, seller2);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.force_settlement_delay_sec = 86_400;
        opts.extensions.value.black_swan_response_method = Some(3);
        opts.extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        let accum_fees = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().dynamic_asset_data_id;
            fixture.db.get::<AssetDynamicDataObject>(id.to_object_id()).unwrap().accumulated_collateral_fees
        };
        let settled_debt = |fixture: &DatabaseFixture| {
            fixture.db.find_settled_debt_order(mpa).unwrap().cloned()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 3);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.core_exchange_rate = f.settlement_price;
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(settled_debt(&fixture).is_none());
        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        assert_eq!(call_state(&fixture, call_id), (100_000, 2000));
        assert_eq!(balance(&fixture, seller.id, mpa), 100_000);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        let debt_order = settled_debt(&fixture).unwrap();
        assert!(debt_order.is_settled_debt);
        assert_eq!(debt_order.for_sale, 1983);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert_eq!(debt_order.sell_price, Price::new(Asset::new(1983, core), Asset::new(100_000, mpa)));
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(accum_fees(&fixture), 17);
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
        let debt_order = settled_debt(&fixture).unwrap();
        assert_eq!(debt_order.for_sale, 1785);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 90_015);
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1785);
        let expected_price = if i == 0 {
            Price::new(Asset::new(1785, core), Asset::new(90_015, mpa))
        } else {
            Price::new(Asset::new(1983, core), Asset::new(100_000, mpa))
        };
        assert_eq!(debt_order.sell_price, expected_price);
        assert_eq!(balance(&fixture, seller.id, mpa), 90_015);
        assert_eq!(balance(&fixture, seller.id, core), 198);
        assert_eq!(accum_fees(&fixture), 17);

        f.settlement_price = Price::new(Asset::new(200, mpa), Asset::new(1, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        let debt_order = settled_debt(&fixture).unwrap();
        if i == 0 {
            assert_eq!(debt_order.for_sale, 1785);
            assert_eq!(debt_order.sell_price, expected_price);
            assert!(create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(150, core), maximum_time(), Price::unit_price(core)).is_none());
            let debt_order = settled_debt(&fixture).unwrap();
            assert_eq!(debt_order.for_sale, 1587);
            assert_eq!(bitasset(&fixture).individual_settlement_debt, 80_030);
            assert_eq!(bitasset(&fixture).individual_settlement_fund, 1587);
            assert_eq!(debt_order.sell_price, Price::new(Asset::new(1587, core), Asset::new(80_030, mpa)));
            assert_eq!(accum_fees(&fixture), 17);
            fixture.generate_block();
            fixture.pop_block().unwrap();
            continue;
        }
        assert_eq!(debt_order.for_sale, 558);
        assert_eq!(debt_order.sell_price, Price::new(Asset::new(1239, core), Asset::new(200_000, mpa)));
        let limit_id = create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(150, core), maximum_time(), Price::unit_price(core)).unwrap();
        assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 10_000);
        assert_eq!(settled_debt(&fixture).unwrap().for_sale, 558);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 90_015);
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1785);
        assert_eq!(balance(&fixture, seller.id, mpa), 80_015);
        assert_eq!(balance(&fixture, seller.id, core), 198);
        assert_eq!(accum_fees(&fixture), 17);

        let mut call2_id = None;
        let mut limit2_id = None;
        match i {
            2 => {
                let call2 = borrow(&mut fixture, borrower2.id, Asset::new(10_000, mpa), Asset::new(100, core)).unwrap();
                call2_id = Some(call2.base.id);
            }
            3 => {
                let call2 = borrow(&mut fixture, borrower2.id, Asset::new(1_000_000, mpa), Asset::new(10_000, core)).unwrap();
                call2_id = Some(call2.base.id);
            }
            4 => {
                let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2400, core)).unwrap();
                call2_id = Some(call2.base.id);
            }
            5 => {
                let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(5000, core)).unwrap();
                call2_id = Some(call2.base.id);
                fixture.transfer(borrower2.id, seller2.id, Asset::new(100_000, mpa)).unwrap();
                limit2_id = Some(create_sell_order(&mut fixture, seller2.id, Asset::new(100_000, mpa), Asset::new(1550, core), maximum_time(), Price::unit_price(core)).unwrap());
                assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit2_id.unwrap()).unwrap().for_sale, 100_000);
            }
            _ => {}
        }

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1350, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        let check_result = |fixture: &DatabaseFixture| {
            assert_eq!(bitasset(fixture).median_feed.settlement_price, f.settlement_price);
            assert_eq!(bitasset(fixture).current_feed.settlement_price, f.settlement_price);
            assert!(!bitasset(fixture).is_globally_settled());
            assert!(!bitasset(fixture).is_individually_settled_to_fund());
            match i {
                1 => {
                    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(limit_id).unwrap().is_none());
                    let d = settled_debt(fixture).unwrap();
                    assert_eq!(d.for_sale, 1339);
                    assert_eq!(bitasset(fixture).individual_settlement_debt, 80_015);
                    assert_eq!(bitasset(fixture).individual_settlement_fund, 1587);
                    assert_eq!(d.sell_price, Price::new(Asset::new(167_265, core), Asset::new(10_000_000, mpa)));
                    assert_eq!(balance(fixture, seller.id, mpa), 80_015);
                    assert_eq!(balance(fixture, seller.id, core), 348);
                    assert_eq!(accum_fees(fixture), 65);
                }
                2 => {
                    assert!(fixture.db.find::<CallOrderObject>(call2_id.unwrap()).unwrap().is_none());
                    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(limit_id).unwrap().is_none());
                    let d = settled_debt(fixture).unwrap();
                    assert_eq!(d.for_sale, 1506);
                    assert_eq!(bitasset(fixture).individual_settlement_debt, 90_015);
                    assert_eq!(bitasset(fixture).individual_settlement_fund, 1697);
                    assert_eq!(d.sell_price, Price::new(Asset::new(167_265, core), Asset::new(10_000_000, mpa)));
                    assert_eq!(balance(fixture, seller.id, mpa), 80_015);
                    assert_eq!(balance(fixture, seller.id, core), 348);
                    assert_eq!(accum_fees(fixture), 55);
                }
                3 => {
                    assert!(fixture.db.find::<CallOrderObject>(call2_id.unwrap()).unwrap().is_none());
                    assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 10_000);
                    let d = settled_debt(fixture).unwrap();
                    assert_eq!(d.for_sale, 11_697);
                    assert_eq!(bitasset(fixture).individual_settlement_debt, 1_090_015);
                    assert_eq!(bitasset(fixture).individual_settlement_fund, 11_697);
                    assert_eq!(d.sell_price, Price::new(Asset::new(11_697, core), Asset::new(1_090_015, mpa)));
                    assert_eq!(balance(fixture, seller.id, mpa), 80_015);
                    assert_eq!(balance(fixture, seller.id, core), 198);
                    assert_eq!(accum_fees(fixture), 105);
                }
                4 => {
                    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(limit_id).unwrap().is_none());
                    assert_eq!(call_state(fixture, call2_id.unwrap()), (90_000, 2249));
                    let d = settled_debt(fixture).unwrap();
                    assert_eq!(d.for_sale, 1506);
                    assert_eq!(bitasset(fixture).individual_settlement_debt, 90_015);
                    assert_eq!(bitasset(fixture).individual_settlement_fund, 1785);
                    assert_eq!(d.sell_price, Price::new(Asset::new(167_265, core), Asset::new(10_000_000, mpa)));
                    assert_eq!(balance(fixture, seller.id, mpa), 80_015);
                    assert_eq!(balance(fixture, seller.id, core), 348);
                    assert_eq!(accum_fees(fixture), 18);
                }
                5 => {
                    assert_eq!(call_state(fixture, call2_id.unwrap()), (100_000, 5000));
                    assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(limit_id).unwrap().is_none());
                    assert!(settled_debt(fixture).is_none());
                    assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit2_id.unwrap()).unwrap().for_sale, 19_985);
                    assert_eq!(balance(fixture, seller.id, mpa), 80_015);
                    assert_eq!(balance(fixture, seller.id, core), 348);
                    assert_eq!(balance(fixture, seller2.id, mpa), 0);
                    assert_eq!(balance(fixture, seller2.id, core), 1241);
                    assert_eq!(accum_fees(fixture), 411);
                }
                _ => unreachable!(),
            }
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        fixture.pop_block().unwrap();
    }
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_order_and_matching_as_maker_test`:
/// limit orders take from the settled-debt order of an
/// individual-settlement-to-order bitasset, before and after core-2591.
#[test]
fn individual_settlement_to_order_and_matching_as_maker_test() {
    use chain_core::asset::AssetDynamicDataObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;

    use crate::helpers::create_sell_order;

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for i in 0..2 {
        let mut fixture = DatabaseFixture::for_test(
            "individual_settlement_to_order_and_matching_as_maker_test",
            "bsrm_indvd_settlement_tests",
        );
        let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        if i == 1 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, borrower4, seller);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id, borrower4.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.force_settlement_delay_sec = 86_400;
        opts.extensions.value.black_swan_response_method = Some(3);
        opts.extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        let accum_fees = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().dynamic_asset_data_id;
            fixture.db.get::<AssetDynamicDataObject>(id.to_object_id()).unwrap().accumulated_collateral_fees
        };
        let settled_debt = |fixture: &DatabaseFixture| fixture.db.find_settled_debt_order(mpa).unwrap().cloned();
        let check_debt = |fixture: &DatabaseFixture, for_sale: i64, receive: i64, debt: i64, price: Price| {
            let d = settled_debt(fixture).unwrap();
            assert!(d.is_settled_debt);
            assert_eq!(d.for_sale, for_sale);
            assert_eq!(d.amount_to_receive().amount.get(), receive);
            assert_eq!(bitasset(fixture).individual_settlement_debt, debt);
            assert_eq!(d.sell_price, price);
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 3);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.core_exchange_rate = f.settlement_price;
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(settled_debt(&fixture).is_none());
        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(2200, core)).unwrap();
        let call3_id = call3.base.id;
        let call4 = borrow(&mut fixture, borrower4.id, Asset::new(100_000, mpa), Asset::new(2500, core)).unwrap();
        let call4_id = call4.base.id;
        for who in [borrower.id, borrower2.id, borrower3.id, borrower4.id] {
            fixture.transfer(who, seller.id, Asset::new(100_000, mpa)).unwrap();
        }
        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        check_debt(&fixture, 1983, 100_000, 100_000, Price::new(Asset::new(1983, core), Asset::new(100_000, mpa)));
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(accum_fees(&fixture), 17);
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
        assert_eq!(call_state(&fixture, call2_id), (90_021, 1895));
        check_debt(&fixture, 1983, 100_000, 100_000, Price::new(Asset::new(1983, core), Asset::new(100_000, mpa)));
        assert_eq!(balance(&fixture, seller.id, mpa), 390_021);
        assert_eq!(balance(&fixture, seller.id, core), 204);
        assert_eq!(accum_fees(&fixture), 18);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1800, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
        assert_eq!(call_state(&fixture, call4_id), (100_000, 2500));
        check_debt(&fixture, 6043, 290_021, 290_021, Price::new(Asset::new(6043, core), Asset::new(290_021, mpa)));
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 6043);
        assert_eq!(accum_fees(&fixture), 53);
        let buy_high = create_sell_order(&mut fixture, borrower.id, Asset::new(10, core), Asset::new(100, mpa), maximum_time(), Price::unit_price(core)).unwrap();
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(120, mpa), Asset::new(1, core), maximum_time(), Price::unit_price(core)).is_none());
        assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(buy_high).unwrap().is_none());
        assert_eq!(balance(&fixture, seller.id, mpa), 389_921);
        assert_eq!(balance(&fixture, seller.id, core), 214);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1600, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        if i == 0 {
            check_debt(&fixture, 6043, 290_021, 290_021, Price::new(Asset::new(6043, core), Asset::new(290_021, mpa)));
        } else {
            check_debt(&fixture, 5750, 290_052, 290_021, Price::new(Asset::new(19_824, core), Asset::new(1_000_000, mpa)));
            assert_eq!(bitasset(&fixture).individual_settlement_debt, 290_021);
            assert_eq!(bitasset(&fixture).individual_settlement_fund, 6043);
        }
        let buy_high = create_sell_order(&mut fixture, borrower.id, Asset::new(10, core), Asset::new(100, mpa), maximum_time(), Price::unit_price(core)).unwrap();
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(120, mpa), Asset::new(1, core), maximum_time(), Price::unit_price(core)).is_none());
        assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(buy_high).unwrap().is_none());
        assert_eq!(balance(&fixture, seller.id, mpa), 389_821);
        assert_eq!(balance(&fixture, seller.id, core), 224);
        assert_eq!(accum_fees(&fixture), 53);

        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
        if i == 0 {
            check_debt(&fixture, 5835, 280_038, 280_038, Price::new(Asset::new(5835, core), Asset::new(280_038, mpa)));
            assert_eq!(balance(&fixture, seller.id, mpa), 379_838);
            assert_eq!(balance(&fixture, seller.id, core), 432);
        } else {
            assert_eq!(call_state(&fixture, call4_id), (90_012, 2301));
            check_debt(&fixture, 5750, 290_052, 290_021, Price::new(Asset::new(19_824, core), Asset::new(1_000_000, mpa)));
            assert_eq!(bitasset(&fixture).individual_settlement_debt, 290_021);
            assert_eq!(bitasset(&fixture).individual_settlement_fund, 6043);
            assert_eq!(balance(&fixture, seller.id, mpa), 379_833);
            assert_eq!(balance(&fixture, seller.id, core), 422);
            assert_eq!(accum_fees(&fixture), 54);
        }
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(300_000, mpa), Asset::new(3000, core), maximum_time(), Price::unit_price(core)).is_none());
        let check_result = |fixture: &DatabaseFixture| {
            assert_eq!(bitasset(fixture).median_feed.settlement_price, f.settlement_price);
            assert_eq!(bitasset(fixture).current_feed.settlement_price, f.settlement_price);
            assert!(!bitasset(fixture).is_globally_settled());
            assert!(!bitasset(fixture).is_individually_settled_to_fund());
            if i == 0 {
                assert!(settled_debt(fixture).is_none());
                assert_eq!(balance(fixture, seller.id, mpa), 79_874);
                assert_eq!(balance(fixture, seller.id, core), 6662);
                assert_eq!(call_state(fixture, call4_id), (80_074, 2102));
                assert_eq!(accum_fees(fixture), 56);
            } else {
                check_debt(fixture, 1588, 80_104, 80_073, Price::new(Asset::new(19_824, core), Asset::new(1_000_000, mpa)));
                assert_eq!(bitasset(fixture).individual_settlement_debt, 80_073);
                assert_eq!(bitasset(fixture).individual_settlement_fund, 1669);
                assert_eq!(balance(fixture, seller.id, mpa), 79_873);
                assert_eq!(balance(fixture, seller.id, core), 6369);
                assert_eq!(accum_fees(fixture), 282);
            }
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        if i == 1 {
            let call5 = borrow(&mut fixture, borrower4.id, Asset::new(100_000, mpa), Asset::new(5000, core)).unwrap();
            assert_eq!(call_state(&fixture, call5.base.id), (100_000, 5000));
            fixture.transfer(borrower4.id, seller.id, Asset::new(100_000, mpa)).unwrap();
            assert_eq!(balance(&fixture, seller.id, mpa), 179_873);
            assert_eq!(balance(&fixture, seller.id, core), 6369);
            let limit_id = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(1000, core), maximum_time(), Price::unit_price(core)).unwrap();
            let check_result_1 = |fixture: &DatabaseFixture| {
                assert!(settled_debt(fixture).is_none());
                assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 19_927);
                assert_eq!(balance(fixture, seller.id, mpa), 79_873);
                assert_eq!(balance(fixture, seller.id, core), 7957);
                assert_eq!(accum_fees(fixture), 363);
            };
            check_result_1(&fixture);
            fixture.generate_block();
            check_result_1(&fixture);
            fixture.pop_block().unwrap();
        }
        fixture.pop_block().unwrap();
    }
}

/// `bsrm_indvd_settlement_tests/individual_settlement_to_fund_and_taking_price_test`:
/// prices of force settlements taking from the individual settlement fund,
/// before and after core-2591.
#[test]
fn individual_settlement_to_fund_and_taking_price_test() {
    use chain_core::asset::AssetDynamicDataObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;
    use protocol::core::base::ExtendableOperationResult;

    use crate::helpers::{create_sell_order, try_borrow};

    struct Expected {
        settle_amount: i64,
        paid: i64,
        received: i64,
        fees: Option<i64>,
        new_objects: bool,
        in_fund: bool,
        fund: i64,
        fund_debt: i64,
        call3: (i64, i64),
        accum_fees: i64,
        seller2_mpa: i64,
        seller2_core: i64,
    }
    let cases = [
        Expected { settle_amount: 90_000, paid: 89_965, received: 1784, fees: None, new_objects: false, in_fund: true,
            fund: 199, fund_debt: 10_035, call3: (100_000, 2200), accum_fees: 31, seller2_mpa: 110_035, seller2_core: 1784 },
        Expected { settle_amount: 100_000, paid: 100_000, received: 1983, fees: None, new_objects: false, in_fund: false,
            fund: 0, fund_debt: 0, call3: (100_000, 2200), accum_fees: 31, seller2_mpa: 100_000, seller2_core: 1983 },
        Expected { settle_amount: 110_000, paid: 100_000, received: 1983, fees: None, new_objects: true, in_fund: false,
            fund: 0, fund_debt: 0, call3: (90_036, 2020), accum_fees: 32, seller2_mpa: 90_036, seller2_core: 2162 },
        Expected { settle_amount: 90_000, paid: 89_965, received: 1617, fees: Some(167), new_objects: false, in_fund: true,
            fund: 199, fund_debt: 10_035, call3: (100_000, 2200), accum_fees: 198, seller2_mpa: 110_035, seller2_core: 1617 },
        Expected { settle_amount: 100_000, paid: 100_000, received: 1797, fees: Some(186), new_objects: false, in_fund: false,
            fund: 0, fund_debt: 0, call3: (100_000, 2200), accum_fees: 217, seller2_mpa: 100_000, seller2_core: 1797 },
        Expected { settle_amount: 110_000, paid: 100_000, received: 1797, fees: Some(186), new_objects: true, in_fund: false,
            fund: 0, fund_debt: 0, call3: (90_036, 2020), accum_fees: 218, seller2_mpa: 90_036, seller2_core: 1976 },
    ];

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for (i, expected) in cases.iter().enumerate() {
        let mut fixture = DatabaseFixture::for_test(
            "individual_settlement_to_fund_and_taking_price_test",
            "bsrm_indvd_settlement_tests",
        );
        fixture
            .generate_blocks_until(chain_core::hardfork::hardfork_core_2582_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        if i >= 3 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, borrower4, borrower5, seller, seller2);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id, borrower4.id, borrower5.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.force_settlement_delay_sec = 86_400;
        opts.extensions.value.black_swan_response_method = Some(2);
        opts.extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        let accum_fees = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().dynamic_asset_data_id;
            fixture.db.get::<AssetDynamicDataObject>(id.to_object_id()).unwrap().accumulated_collateral_fees
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 2);
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.core_exchange_rate = f.settlement_price;
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(2200, core)).unwrap();
        let call3_id = call3.base.id;
        let call4 = borrow(&mut fixture, borrower4.id, Asset::new(100_000, mpa), Asset::new(2500, core)).unwrap();
        let call4_id = call4.base.id;
        fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower3.id, seller2.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower4.id, seller2.id, Asset::new(100_000, mpa)).unwrap();
        assert_eq!(balance(&fixture, seller.id, mpa), 200_000);
        assert_eq!(balance(&fixture, seller2.id, mpa), 200_000);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1650, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(bitasset(&fixture).is_individually_settled_to_fund());
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert_eq!(bitasset(&fixture).individual_settlement_debt, 100_000);
        assert_eq!(accum_fees(&fixture), 17);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price,
            Price::new(Asset::new(100_000 * 1239, mpa), Asset::new(1983 * 1000, core)));
        assert!(bitasset(&fixture).is_current_feed_price_capped());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
        assert_eq!(call_state(&fixture, call2_id), (100_000, 2100));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 2200));
        assert_eq!(call_state(&fixture, call4_id), (100_000, 2500));
        assert!(try_borrow(&mut fixture, borrower5.id, Asset::new(100_000, mpa), Asset::new(3135, core)).is_err());
        let call5 = borrow(&mut fixture, borrower5.id, Asset::new(100_000, mpa), Asset::new(3136, core)).unwrap();
        assert_eq!(call_state(&fixture, call5.base.id), (100_000, 3136));
        assert!(create_sell_order(&mut fixture, seller.id, Asset::new(80_000, mpa), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
        assert_eq!(call_state(&fixture, call2_id), (20_020, 500));
        assert_eq!(call_state(&fixture, call3_id), (100_000, 2200));
        assert_eq!(balance(&fixture, seller.id, mpa), 120_020);
        assert_eq!(balance(&fixture, seller.id, core), 1586);
        assert_eq!(balance(&fixture, seller2.id, mpa), 200_000);
        assert_eq!(accum_fees(&fixture), 31);
        let limit_id = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(2000, core), maximum_time(), Price::unit_price(core)).unwrap();
        assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 100_000);
        assert!(force_settle(&mut fixture, seller2.id, Asset::new(50, mpa)).is_err());

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1450, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert!(bitasset(&fixture).is_individually_settled_to_fund());
        assert_eq!(bitasset(&fixture).individual_settlement_fund, 1983);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_current_feed_price_capped());

        let result = force_settle(&mut fixture, seller2.id, Asset::new(expected.settle_amount, mpa)).unwrap();
        let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
            panic!("expected an extendable result");
        };
        let check_result = |fixture: &mut DatabaseFixture| {
            assert_eq!(value.new_objects.is_some(), expected.new_objects);
            assert_eq!(value.paid.as_ref().unwrap(), &vec![Asset::new(expected.paid, mpa)]);
            assert_eq!(value.received.as_ref().unwrap(), &vec![Asset::new(expected.received, core)]);
            assert_eq!(bitasset(fixture).is_individually_settled_to_fund(), expected.in_fund);
            assert_eq!(bitasset(fixture).individual_settlement_fund, expected.fund);
            assert_eq!(bitasset(fixture).individual_settlement_debt, expected.fund_debt);
            assert_eq!(call_state(fixture, call2_id), (20_020, 500));
            assert_eq!(call_state(fixture, call3_id), expected.call3);
            assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(limit_id).unwrap().for_sale, 100_000);
            assert_eq!(accum_fees(fixture), expected.accum_fees);
            assert_eq!(balance(fixture, seller.id, mpa), 20_020);
            assert_eq!(balance(fixture, seller.id, core), 1586);
            assert_eq!(balance(fixture, seller2.id, mpa), expected.seller2_mpa);
            assert_eq!(balance(fixture, seller2.id, core), expected.seller2_core);
            if let Some(fee) = expected.fees {
                assert_eq!(value.fees.as_ref().unwrap().len(), 2);
                assert_eq!(value.fees.as_ref().unwrap()[0], Asset::new(fee, core));
            }
        };
        check_result(&mut fixture);
        fixture.generate_block();
        check_result(&mut fixture);
    }
}

/// `bsrm_indvd_settlement_tests/individual_settlement_test`: the nine
/// combinations of BSRM (`individual_settlement_to_order` vs
/// `individual_settlement_to_fund`) and hardforks 2582 / 2591.
#[test]
fn individual_settlement_test() {
    use chain_core::asset::AssetDynamicDataObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::PriceFeed;
    use protocol::core::base::ExtendableOperationResult;
    use protocol::types::ids::ForceSettlementId;

    use crate::helpers::{create_sell_order, try_borrow};

    let init_amount = 10_000_000 * 100_000;
    let core = AssetId::default();
    for i in 0..9 {
        let mut fixture = DatabaseFixture::for_test("individual_settlement_test", "bsrm_indvd_settlement_tests");
        let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
        let hardfork = chain_core::hardfork::hardfork_core_2467_time();
        fixture
            .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
            .unwrap();
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        if i >= 3 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2582_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        if i >= 6 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2, borrower3, borrower4, borrower5, seller, seller2, seller3, seller4);
        for who in [sam.id, feeder.id, borrower.id, borrower2.id, borrower3.id, borrower4.id, borrower5.id] {
            fixture.fund(who, Asset::new(init_amount, core)).unwrap();
        }
        let to_order = i % 3 == 0;
        let mut create = mpa_create("SAMMPA", sam.id, 0);
        let opts = create.bitasset_opts.as_mut().unwrap();
        opts.force_settlement_delay_sec = 86_400;
        opts.extensions.value.black_swan_response_method = Some(if to_order { 3 } else { 2 });
        opts.extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let bitasset = |fixture: &DatabaseFixture| {
            let id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
            fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
        };
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), if to_order { 3 } else { 2 });
        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mut f = PriceFeed::default();
        f.settlement_price = Price::new(Asset::new(100, mpa), Asset::new(1, core));
        f.core_exchange_rate = f.settlement_price;
        f.maintenance_collateral_ratio = 1850;
        f.maximum_short_squeeze_ratio = 1250;
        let feed_icr = 1900;
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        assert_eq!(bitasset(&fixture).median_feed.settlement_price, f.settlement_price);
        assert_eq!(bitasset(&fixture).current_feed.settlement_price, f.settlement_price);
        assert!(!bitasset(&fixture).is_current_feed_price_capped());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
        let call = borrow(&mut fixture, borrower.id, Asset::new(100_000, mpa), Asset::new(2000, core)).unwrap();
        let call_id = call.base.id;
        let call2 = borrow(&mut fixture, borrower2.id, Asset::new(100_000, mpa), Asset::new(2100, core)).unwrap();
        let call2_id = call2.base.id;
        let call3 = borrow(&mut fixture, borrower3.id, Asset::new(100_000, mpa), Asset::new(2200, core)).unwrap();
        let call3_id = call3.base.id;
        let call4 = borrow(&mut fixture, borrower4.id, Asset::new(100_000, mpa), Asset::new(2500, core)).unwrap();
        let call4_id = call4.base.id;
        let call5 = borrow(&mut fixture, borrower5.id, Asset::new(1_000_000, mpa), Asset::new(22_400, core)).unwrap();
        let call5_id = call5.base.id;
        fixture.transfer(borrower.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower2.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower3.id, seller.id, Asset::new(100_000, mpa)).unwrap();
        fixture.transfer(borrower4.id, seller2.id, Asset::new(50_000, mpa)).unwrap();
        fixture.transfer(borrower4.id, seller3.id, Asset::new(50_000, mpa)).unwrap();
        fixture.transfer(borrower5.id, seller4.id, Asset::new(1_000_000, mpa)).unwrap();
        assert_eq!(balance(&fixture, seller.id, mpa), 300_000);
        assert_eq!(balance(&fixture, seller2.id, mpa), 50_000);
        assert_eq!(balance(&fixture, seller3.id, mpa), 50_000);
        assert_eq!(balance(&fixture, seller4.id, mpa), 1_000_000);
        let sell_low = create_sell_order(&mut fixture, seller.id, Asset::new(10_000, mpa), Asset::new(190, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_mid = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(2000, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_mid2 = create_sell_order(&mut fixture, seller4.id, Asset::new(20_000, mpa), Asset::new(439, core), maximum_time(), Price::unit_price(core)).unwrap();
        let sell_high = create_sell_order(&mut fixture, seller.id, Asset::new(100_000, mpa), Asset::new(2400, core), maximum_time(), Price::unit_price(core)).unwrap();
        let settle_op = |fixture: &mut DatabaseFixture, who: AccountId, amount: i64| {
            let result = force_settle(fixture, who, Asset::new(amount, mpa)).unwrap();
            let OperationResult::Extendable(ExtendableOperationResult { value }) = result else {
                panic!("expected an extendable result");
            };
            ForceSettlementId::from_object_id(*value.new_objects.as_ref().unwrap().iter().next().unwrap()).unwrap()
        };
        let settle_id = settle_op(&mut fixture, seller2.id, 50_000);
        let settle2_id = settle_op(&mut fixture, seller3.id, 10_000);
        assert_eq!(fixture.db.get::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().balance.amount.get(), 50_000);
        assert_eq!(fixture.db.get::<ForceSettlementObject>(settle2_id.to_object_id()).unwrap().balance.amount.get(), 10_000);
        assert_eq!(balance(&fixture, seller.id, mpa), 90_000);
        assert_eq!(balance(&fixture, seller2.id, mpa), 0);
        assert_eq!(balance(&fixture, seller3.id, mpa), 40_000);
        assert_eq!(balance(&fixture, seller4.id, mpa), 980_000);

        f.settlement_price = Price::new(Asset::new(100_000, mpa), Asset::new(1800, core));
        publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
        let check_result = |fixture: &DatabaseFixture| {
            assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_low).unwrap().is_none());
            assert!(fixture.db.find::<ForceSettlementObject>(settle_id.to_object_id()).unwrap().is_none());
            assert!(fixture.db.find::<ForceSettlementObject>(settle2_id.to_object_id()).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call3_id).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call5_id).unwrap().is_none());
            assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid).unwrap().is_none());
            assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid2).unwrap().is_none());
            assert_eq!(fixture.db.get::<chain_core::market::LimitOrderObject>(sell_high).unwrap().for_sale, 100_000);
            assert_eq!(bitasset(fixture).median_feed.settlement_price, f.settlement_price);
            assert!(!bitasset(fixture).is_globally_settled());
            if to_order {
                assert_eq!(call_state(fixture, call4_id), (100_000, 2500));
                assert!(!bitasset(fixture).is_individually_settled_to_fund());
                assert!(!bitasset(fixture).is_current_feed_price_capped());
                let d = fixture.db.find_settled_debt_order(mpa).unwrap().unwrap();
                assert_eq!(d.for_sale, 24_546);
                assert_eq!(d.amount_to_receive().amount.get(), 1_110_029);
                assert_eq!(balance(fixture, borrower2.id, core), init_amount - 2018);
                assert_eq!(balance(fixture, borrower3.id, core), init_amount - 2200);
            } else {
                assert_eq!(call_state(fixture, call4_id), (80_000, 2058));
                assert!(bitasset(fixture).is_individually_settled_to_fund());
                assert_eq!(bitasset(fixture).individual_settlement_fund, 24_885);
                assert_eq!(bitasset(fixture).individual_settlement_debt, 1_130_029);
                assert_eq!(bitasset(fixture).current_feed.settlement_price,
                    Price::new(Asset::new(1_130_029 * 1239, mpa), Asset::new(24_885 * 1000, core)));
                assert!(bitasset(fixture).is_current_feed_price_capped());
                assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                assert_eq!(balance(fixture, borrower2.id, core), init_amount - 2100);
                assert_eq!(balance(fixture, borrower3.id, core), init_amount - 2018);
            }
            assert_eq!(balance(fixture, borrower.id, core), init_amount - 2000);
            assert_eq!(balance(fixture, borrower4.id, core), init_amount - 2500);
            assert_eq!(balance(fixture, borrower5.id, core), init_amount - 22_400);
            assert_eq!(balance(fixture, seller.id, mpa), 90_000);
            assert_eq!(balance(fixture, seller.id, core), 2190);
            assert_eq!(balance(fixture, seller2.id, mpa), 7);
            assert_eq!(balance(fixture, seller2.id, core), 996);
            assert_eq!(balance(fixture, seller3.id, mpa), 40_022);
            assert_eq!(balance(fixture, seller3.id, core), 199);
            assert_eq!(balance(fixture, seller4.id, mpa), 980_000);
            assert_eq!(balance(fixture, seller4.id, core), 439);
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        if i >= 3 && i % 3 == 1 {
            fixture.set_expiration();
            let high_obj = fixture.db.get::<chain_core::market::LimitOrderObject>(sell_high).unwrap().clone();
            fixture.cancel_limit_order(&high_obj).unwrap();
            f.settlement_price = Price::new(Asset::new(80_000, mpa), Asset::new(2057, core));
            publish_feed(&mut fixture, mpa, feeder.id, &f, Some(feed_icr));
            assert!(fixture.db.find::<CallOrderObject>(call4_id).unwrap().is_none());
            fixture.generate_block();
            assert!(fixture.db.find::<CallOrderObject>(call4_id).unwrap().is_none());
            fixture.pop_block().unwrap();
        } else if i >= 3 && i % 3 == 2 {
            fixture.set_expiration();
            crate::helpers::borrow_with_cr(&mut fixture, borrower4.id, Asset::new(0, mpa), Asset::new(605, core), 1000);
            let sell_mid3 = create_sell_order(&mut fixture, seller4.id, Asset::new(20_000, mpa), Asset::new(439, core), maximum_time(), Price::unit_price(core)).unwrap();
            assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(sell_mid3).unwrap().for_sale < 20_000);
            assert!(fixture.db.find::<CallOrderObject>(call4_id).unwrap().unwrap().debt < 80_000);
            fixture.generate_block();
            assert!(fixture.db.find::<chain_core::market::LimitOrderObject>(sell_mid3).unwrap().is_some());
            assert!(fixture.db.find::<CallOrderObject>(call4_id).unwrap().unwrap().debt < 80_000);
            fixture.pop_block().unwrap();
        }
        let _ = AssetDynamicDataObject::default;
    }
}
