//! Port of `tests/tests/settle_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( settle_tests, database_fixture )`.
//! It covers force settlement ("instant settle") against call orders and the
//! settlement fund, the force-settle rounding rules, the market fee of settle
//! orders, and the cancellation of settle orders on expiration.
//!
//! The C++ wrapper cases `INVOKE` another case after setting one of the
//! fixture's `hf1270`, `hf2467` and `hf2481` flags. The port factors each body
//! into a `pass_*` function taking those flags, and every wrapper is its own
//! `#[test]`, so the case names and the covered combinations stay the same.
//!
//! `global_settle_ticker_test` checks the `market_history` plugin's ticker
//! objects; the port drives the plugin by hand with
//! [`crate::helpers::MarketHistoryHarness`], as the C++ fixture's application
//! has it loaded.
//!
//! Error expectations become [`check_throw!`] on the port's `Result` values.

use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
use chain_core::hardfork::{
    hardfork_615_time, hardfork_core_1270_time, hardfork_core_1780_time,
    hardfork_core_2467_time, hardfork_core_2481_time, hardfork_core_2582_time,
    hardfork_core_2591_time,
};
use chain_core::prelude::AbstractObject;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::{
    actors, check, check_eq, check_throw, get_actor, require, require_eq,
};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::{
    AssetCreateOperation, AssetUpdateOperation, BitassetOptions,
};
use protocol::core::base::{ExtendableOperationResultDtl, OperationResult, TimePointSec};
use protocol::core::operations::Operation;
use protocol::types::config::{
    BLOCKCHAIN_PRECISION, BLOCKCHAIN_PRECISION_DIGITS, MAX_SHARE_SUPPLY,
};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::{
    IssuerPermissions, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
};

use crate::helpers::{
    borrow, call_order, create_bitasset_default, force_global_settle, force_settle, publish_feed,
    update_feed_producers,
};
use crate::test_setup::fixture_for;

const INIT_AMOUNT: i64 = 10_000_000 * BLOCKCHAIN_PRECISION as i64;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `db.head_block_time() + seconds`.
fn later(fixture: &DatabaseFixture, seconds: u32) -> TimePointSec {
    TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds)
}

fn hours(count: u32) -> u32 {
    count * 3600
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

/// `result.get<extendable_operation_result>().value`.
fn extendable_result(result: &OperationResult) -> &ExtendableOperationResultDtl {
    match result {
        OperationResult::Extendable(extension) => &extension.value,
        other => panic!("expected an extendable operation result, got {other:?}"),
    }
}

/// The C++ test asset `SAMMPA`: precision 2, 1% market fee, core exchange rate
/// 1:1, one required feed and the given settlement options.
fn make_sam_mpa(
    fixture: &mut DatabaseFixture,
    issuer: AccountId,
    feed_lifetime_sec: u32,
    force_settlement_delay_sec: u32,
    force_settlement_offset_percent: u16,
) -> AssetId {
    let mut acop = AssetCreateOperation {
        issuer,
        symbol: "SAMMPA".to_string(),
        precision: 2,
        ..AssetCreateOperation::default()
    };
    acop.common_options.core_exchange_rate = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    acop.common_options.max_supply = fc_base::safe::Safe::new(MAX_SHARE_SUPPLY);
    acop.common_options.market_fee_percent = 100; // 1%
    acop.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    acop.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    let mut bitasset = BitassetOptions::default();
    bitasset.minimum_feeds = 1;
    bitasset.feed_lifetime_sec = feed_lifetime_sec;
    bitasset.force_settlement_delay_sec = force_settlement_delay_sec;
    bitasset.force_settlement_offset_percent = force_settlement_offset_percent;
    acop.bitasset_opts = Some(bitasset);

    fixture
        .push_operation_object(Operation::AssetCreate(acop))
        .and_then(|id| {
            AssetId::from_object_id(id)
                .map_err(|error| chain_core::database::ChainError::Chain(error.to_string()))
        })
        .unwrap()
}

/// The body of the C++ `create_bitassets`, shared by the market-fee cases.
fn pass_create_bitassets(mut fixture: &mut DatabaseFixture) {
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_480_time(), true, SKIP_ALL)
        .unwrap(); // avoid being affected by the price feed bug
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, paul, rachelregistrar, rachelreferrer);

    fixture.upgrade_to_lifetime_member(rachelregistrar.id).unwrap();
    fixture.upgrade_to_lifetime_member(rachelreferrer.id).unwrap();

    let market_fee_percent = 50 * 100u16;
    let biteur_reward_percent = 90 * 100u16;
    let referrer_reward_percent = 10 * 100u16;

    let biteur_id = fixture
        .create_bitasset(
            "EURBIT",
            paul.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let bitusd_id = fixture
        .create_bitasset(
            "USDBIT",
            paul.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            biteur_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    let rachel_id = fixture
        .create_account_with(
            "rachel",
            rachelregistrar.id,
            rachelreferrer.id,
            referrer_reward_percent,
            parity_vectors::keys::generate_public_key("rachel"),
        )
        .unwrap();

    for actor in [rachelregistrar.id, rachelreferrer.id, rachel_id] {
        fixture.fund(actor, core(10_000_000)).unwrap();
    }
    fixture.fund(paul.id, core(10_000_000_000)).unwrap();

    let biteur = fixture.asset(biteur_id).unwrap().clone();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let mut op = AssetUpdateOperation {
        issuer: biteur.issuer,
        asset_to_update: biteur_id,
        ..AssetUpdateOperation::default()
    };
    op.new_options.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE;
    op.new_options.extensions.value.reward_percent = Some(biteur_reward_percent);
    op.new_options.flags = bitusd.options.flags | IssuerPermissions::CHARGE_MARKET_FEE;
    op.new_options.core_exchange_rate = Price::new(
        Asset::new(20, biteur_id),
        Asset::new(1, AssetId::default()),
    );
    op.new_options.market_fee_percent = market_fee_percent;
    fixture.trx.operations = vec![Operation::AssetUpdate(op)];
    fixture.sign(&paul.private_key);
    fixture.push_transaction().unwrap();
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();
}

/// Publish a feed with explicit prices for a bitasset.
fn publish_plain_feed(
    fixture: &mut DatabaseFixture,
    asset_id: AssetId,
    publisher: AccountId,
    settlement: Price,
    core_exchange_rate: Price,
) {
    let feed = PriceFeed {
        settlement_price: settlement,
        core_exchange_rate,
        maintenance_collateral_ratio: 1750, // 175 * COLLATERAL_RATIO_DENOM / 100
        maximum_short_squeeze_ratio: 1100, // 110 * COLLATERAL_RATIO_DENOM / 100
        ..PriceFeed::default()
    };
    publish_feed(fixture, asset_id, publisher, &feed, None);
}

/// The C++ `create_bitassets`.
#[test]
fn create_bitassets() {
    let mut fixture = fixture_for("create_bitassets", "settle_tests");
    pass_create_bitassets(&mut fixture);
}

/// The C++ `market_fee_of_settle_order_before_hardfork_1780`.
#[test]
fn market_fee_of_settle_order_before_hardfork_1780() {
    let mut fixture = fixture_for(
        "market_fee_of_settle_order_before_hardfork_1780",
        "settle_tests",
    );
    pass_create_bitassets(&mut fixture);

    get_actor!(fixture, paul);
    get_actor!(fixture, rachel);
    get_actor!(fixture, rachelregistrar);
    get_actor!(fixture, rachelreferrer);

    let biteur_id = fixture.get_asset("EURBIT").unwrap();
    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let biteur = fixture.asset(biteur_id).unwrap().clone();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();

    // add a feed to bitusd
    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        bitusd_id,
        paul.id,
        Price::new(bitusd.amount(100), biteur.amount(5)),
        Price::new(bitusd.amount(100), core(1)),
    );

    // add a feed to biteur
    update_feed_producers(&mut fixture, biteur_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        biteur_id,
        paul.id,
        Price::new(biteur.amount(100), core(5)),
        Price::new(biteur.amount(100), core(5)),
    );

    fixture.enable_fees().unwrap();

    // paul gets some bitusd and biteur
    borrow(&mut fixture, paul.id, biteur.amount(20000), core(2000)).unwrap();
    borrow(&mut fixture, paul.id, bitusd.amount(10000), biteur.amount(1000)).unwrap();

    // and transfer some bitusd to rachel
    let rachel_bitusd_count = 1000i64;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_bitusd_count, bitusd_id))
        .unwrap();

    force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_bitusd_count)).unwrap();
    fixture.generate_block();
    let target = later(&fixture, hours(24));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let mut biteur_balance = 0i64;
    let mut biteur_accumulated_fee = 0i64;
    let mut bitusd_accumulated_fee = 0i64;
    {
        // 1 biteur = 20 bitusd
        let biteur_expected_result = rachel_bitusd_count / 20;
        let biteur_market_fee = biteur_expected_result / 2; // market fee percent = 50%
        biteur_balance += biteur_expected_result - biteur_market_fee;

        check_eq!(fixture.get_balance(rachel.id, biteur_id), biteur_balance);
        check_eq!(fixture.get_balance(rachel.id, bitusd_id), 0);

        let rachelregistrar_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelregistrar.id, biteur_id);
        let rachelreferrer_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelreferrer.id, biteur_id);
        check_eq!(rachelregistrar_reward, 0);
        check_eq!(rachelreferrer_reward, 0);

        // market fee
        biteur_accumulated_fee += biteur_market_fee;
        bitusd_accumulated_fee += 0; // usd market fee percent 50%, but call orders don't pay
        check_eq!(dynamic_data(&fixture, biteur_id).accumulated_fees, biteur_accumulated_fee);
        check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, bitusd_accumulated_fee);
    }

    // Update the feed to bitusd to trigger a global settlement
    publish_plain_feed(
        &mut fixture,
        bitusd_id,
        paul.id,
        Price::new(bitusd.amount(10), biteur.amount(5)),
        Price::new(bitusd.amount(100), core(1)),
    );

    // Transfer more bitusd to rachel and settle instantly
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_bitusd_count, bitusd_id))
        .unwrap();
    force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_bitusd_count)).unwrap();

    {
        // 950 biteur = 9000 bitusd in the settlement fund
        let biteur_expected_result = rachel_bitusd_count * 950 / 9000;
        let biteur_market_fee = 0; // market fee percent = 50%, but doesn't pay before hf
        biteur_balance += biteur_expected_result - biteur_market_fee;
        check_eq!(fixture.get_balance(rachel.id, biteur_id), biteur_balance);
        check_eq!(fixture.get_balance(rachel.id, bitusd_id), 0);

        let rachelregistrar_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelregistrar.id, biteur_id);
        let rachelreferrer_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelreferrer.id, biteur_id);
        check_eq!(rachelregistrar_reward, 0);
        check_eq!(rachelreferrer_reward, 0);

        // No market fee for instant settlement before hf
        biteur_accumulated_fee += 0;
        bitusd_accumulated_fee += 0;
        check_eq!(dynamic_data(&fixture, biteur_id).accumulated_fees, biteur_accumulated_fee);
        check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, bitusd_accumulated_fee);
    }
}

/// The C++ `market_fee_of_settle_order_after_hardfork_1780`, also invoked by
/// its `hf2481` wrapper.
fn pass_market_fee_of_settle_order_after_hardfork_1780(hf2481: bool) {
    let test_name = if hf2481 {
        "market_fee_of_settle_order_after_hardfork_2481"
    } else {
        "market_fee_of_settle_order_after_hardfork_1780"
    };
    let mut fixture = fixture_for(test_name, "settle_tests");
    pass_create_bitassets(&mut fixture);

    if hf2481 {
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2481_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    get_actor!(fixture, paul);
    get_actor!(fixture, rachel);
    get_actor!(fixture, rachelregistrar);
    get_actor!(fixture, rachelreferrer);

    let biteur_id = fixture.get_asset("EURBIT").unwrap();
    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let biteur = fixture.asset(biteur_id).unwrap().clone();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();

    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        bitusd_id,
        paul.id,
        Price::new(bitusd.amount(100), biteur.amount(5)),
        Price::new(bitusd.amount(100), core(1)),
    );

    update_feed_producers(&mut fixture, biteur_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        biteur_id,
        paul.id,
        Price::new(biteur.amount(100), core(5)),
        Price::new(biteur.amount(100), core(5)),
    );

    fixture.enable_fees().unwrap();

    borrow(&mut fixture, paul.id, biteur.amount(20000), core(2000)).unwrap();
    borrow(&mut fixture, paul.id, bitusd.amount(10000), biteur.amount(1000)).unwrap();

    let rachel_bitusd_count = 1000i64;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_bitusd_count, bitusd_id))
        .unwrap();

    force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_bitusd_count)).unwrap();
    fixture.generate_block();
    let target = later(&fixture, hours(24));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let mut biteur_balance = 0i64;
    let mut biteur_accumulated_fee = 0i64;
    let mut bitusd_accumulated_fee = 0i64;
    {
        let biteur_expected_result = rachel_bitusd_count / 20;
        let biteur_market_fee = biteur_expected_result / 2;
        biteur_balance += biteur_expected_result - biteur_market_fee;
        check_eq!(fixture.get_balance(rachel.id, biteur_id), biteur_balance);
        check_eq!(fixture.get_balance(rachel.id, bitusd_id), 0);

        let rachelregistrar_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelregistrar.id, biteur_id);
        let rachelreferrer_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelreferrer.id, biteur_id);

        let biteur_reward = biteur_market_fee * 9 / 10; // 90%
        let referrer_reward = biteur_reward / 10; // 10%
        let registrar_reward = biteur_reward - referrer_reward;
        check_eq!(rachelregistrar_reward, registrar_reward);
        check_eq!(rachelreferrer_reward, referrer_reward);

        biteur_accumulated_fee += biteur_market_fee - biteur_reward;
        bitusd_accumulated_fee += 0;
        check_eq!(dynamic_data(&fixture, biteur_id).accumulated_fees, biteur_accumulated_fee);
        check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, bitusd_accumulated_fee);
    }
}

#[test]
fn market_fee_of_settle_order_after_hardfork_1780() {
    pass_market_fee_of_settle_order_after_hardfork_1780(false);
}

#[test]
fn market_fee_of_settle_order_after_hardfork_2481() {
    pass_market_fee_of_settle_order_after_hardfork_1780(true);
}

/// The C++ `market_fee_of_instant_settle_order_after_hardfork_1780`, also
/// invoked by its `hf2481` wrapper.
fn pass_market_fee_of_instant_settle_order_after_hardfork_1780(hf2481: bool) {
    let test_name = if hf2481 {
        "market_fee_of_instant_settle_order_after_hardfork_2481"
    } else {
        "market_fee_of_instant_settle_order_after_hardfork_1780"
    };
    let mut fixture = fixture_for(test_name, "settle_tests");
    pass_create_bitassets(&mut fixture);

    if hf2481 {
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2481_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    get_actor!(fixture, paul);
    get_actor!(fixture, rachel);
    get_actor!(fixture, rachelregistrar);
    get_actor!(fixture, rachelreferrer);

    let biteur_id = fixture.get_asset("EURBIT").unwrap();
    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let biteur = fixture.asset(biteur_id).unwrap().clone();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();

    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        bitusd_id,
        paul.id,
        Price::new(bitusd.amount(100), biteur.amount(5)),
        Price::new(bitusd.amount(100), core(1)),
    );

    update_feed_producers(&mut fixture, biteur_id, &[paul.id]);
    publish_plain_feed(
        &mut fixture,
        biteur_id,
        paul.id,
        Price::new(biteur.amount(100), core(5)),
        Price::new(biteur.amount(100), core(5)),
    );

    fixture.enable_fees().unwrap();

    borrow(&mut fixture, paul.id, biteur.amount(20000), core(2000)).unwrap();
    borrow(&mut fixture, paul.id, bitusd.amount(10000), biteur.amount(1000)).unwrap();

    // Update the feed to bitusd to trigger a global settlement
    publish_plain_feed(
        &mut fixture,
        bitusd_id,
        paul.id,
        Price::new(bitusd.amount(10), biteur.amount(5)),
        Price::new(bitusd.amount(100), core(1)),
    );

    let rachel_bitusd_count = 1000i64;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_bitusd_count, bitusd_id))
        .unwrap();
    force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_bitusd_count)).unwrap();

    let mut biteur_balance = 0i64;
    let mut biteur_accumulated_fee = 0i64;
    let mut bitusd_accumulated_fee = 0i64;
    {
        // before hf2481: 1000 biteur = 10000 bitusd in the settlement fund
        // after hf2481: round_up(10000/11) in the settlement fund
        let biteur_expected_result = if hf2481 {
            (rachel_bitusd_count + 10) / 11
        } else {
            rachel_bitusd_count / 10
        };
        let biteur_market_fee = biteur_expected_result / 2;
        biteur_balance += biteur_expected_result - biteur_market_fee;
        check_eq!(fixture.get_balance(rachel.id, biteur_id), biteur_balance);
        check_eq!(fixture.get_balance(rachel.id, bitusd_id), 0);

        let rachelregistrar_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelregistrar.id, biteur_id);
        let rachelreferrer_reward =
            crate::helpers::get_market_fee_reward(&fixture, rachelreferrer.id, biteur_id);
        let biteur_reward = biteur_market_fee * 9 / 10;
        let referrer_reward = biteur_reward / 10;
        let registrar_reward = biteur_reward - referrer_reward;
        check_eq!(rachelregistrar_reward, registrar_reward);
        check_eq!(rachelreferrer_reward, referrer_reward);

        biteur_accumulated_fee += biteur_market_fee - biteur_reward;
        bitusd_accumulated_fee += 0;
        check_eq!(dynamic_data(&fixture, biteur_id).accumulated_fees, biteur_accumulated_fee);
        check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, bitusd_accumulated_fee);
    }
}

#[test]
fn market_fee_of_instant_settle_order_after_hardfork_1780() {
    pass_market_fee_of_instant_settle_order_after_hardfork_1780(false);
}

#[test]
fn market_fee_of_instant_settle_order_after_hardfork_2481() {
    pass_market_fee_of_instant_settle_order_after_hardfork_1780(true);
}

/// The C++ `pm_instant_settlement_price_test`: after core-2591, prediction
/// market forced settlements are not filled at the margin call order price.
#[test]
fn pm_instant_settlement_price_test() {
    let mut fixture = fixture_for("pm_instant_settlement_price_test", "settle_tests");
    fixture
        .generate_blocks_until(hardfork_core_2582_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    for i in 0..2 {
        if i == 1 {
            fixture
                .generate_blocks_until(hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();

        actors!(fixture, judge, alice, feeder);

        let pmark_id = fixture
            .create_prediction_market(
                "PMARK",
                judge.id,
                100,
                IssuerPermissions::CHARGE_MARKET_FEE,
                BLOCKCHAIN_PRECISION_DIGITS,
                AssetId::default(),
            )
            .unwrap();
        let pm_id = pmark_id;

        let init_balance = 1_000_000i64;
        fixture.fund(judge.id, core(init_balance)).unwrap();
        fixture.fund(alice.id, core(init_balance)).unwrap();

        borrow(&mut fixture, alice.id, Asset::new(1000, pm_id), core(1000)).unwrap();
        check_eq!(fixture.get_balance(alice.id, pm_id), 1000);
        check_eq!(fixture.get_balance(alice.id, AssetId::default()), init_balance - 1000);

        update_feed_producers(&mut fixture, pm_id, &[feeder.id]);

        let f = PriceFeed {
            settlement_price: Price::new(Asset::new(100, pm_id), core(1)),
            core_exchange_rate: Price::new(Asset::new(100, pm_id), core(1)),
            maintenance_collateral_ratio: 1850,
            maximum_short_squeeze_ratio: 1250,
            ..PriceFeed::default()
        };
        let feed_icr = 1900u16;
        publish_feed(&mut fixture, pm_id, feeder.id, &f, Some(feed_icr));

        check_eq!(fixture.get_balance(alice.id, pm_id), 1000);
        check_eq!(fixture.get_balance(alice.id, AssetId::default()), init_balance - 1000);

        force_global_settle(
            &mut fixture,
            pmark_id,
            Price::new(Asset::new(1, pmark_id), core(1)),
        );
        check_eq!(fixture.get_balance(alice.id, pm_id), 1000);
        check_eq!(fixture.get_balance(alice.id, AssetId::default()), init_balance - 1000);

        let result =
            force_settle(&mut fixture, alice.id, Asset::new(300, pm_id)).unwrap();
        let op_result = extendable_result(&result);

        check!(op_result.new_objects.is_none()); // no force settlement order
        require!(op_result.paid.is_some());
        let paid = op_result.paid.as_ref().unwrap();
        check_eq!(paid.len(), 1usize);
        check_eq!(paid[0], Asset::new(300, pm_id));
        require!(op_result.received.is_some());
        let received = op_result.received.as_ref().unwrap();
        check_eq!(received.len(), 1usize);
        check_eq!(received[0], core(300));
        require!(op_result.fees.is_some());
        let fees = op_result.fees.as_ref().unwrap();
        check_eq!(fees.len(), 1usize);
        check_eq!(fees[0], core(0));

        let check_result = |fixture: &DatabaseFixture| {
            check!(!bitasset_data(fixture, pm_id).is_individually_settled_to_fund());
            check!(bitasset_data(fixture, pm_id).is_globally_settled());
            check_eq!(bitasset_data(fixture, pm_id).settlement_fund, 700);
            check_eq!(dynamic_data(fixture, pm_id).accumulated_collateral_fees, 0);
            check_eq!(fixture.get_balance(alice.id, pm_id), 700);
            check_eq!(fixture.get_balance(alice.id, AssetId::default()), init_balance - 700);
        };

        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        fixture.pop_block().unwrap();
    }
}

/// The C++ `settle_order_cancel_due_to_gs`.
#[test]
fn settle_order_cancel_due_to_gs() {
    let mut fixture = fixture_for("settle_order_cancel_due_to_gs", "settle_tests");
    fixture
        .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam, feeder, borrower, seller);

    for actor in [sam.id, feeder.id, borrower.id] {
        fixture.fund(actor, core(INIT_AMOUNT)).unwrap();
    }

    let mpa_id = make_sam_mpa(&mut fixture, sam.id, 800, 600, 0);
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let f = PriceFeed {
        settlement_price: Price::new(Asset::new(100, mpa_id), core(1)),
        core_exchange_rate: Price::new(Asset::new(100, mpa_id), core(1)),
        maintenance_collateral_ratio: 1850,
        maximum_short_squeeze_ratio: 1250,
        ..PriceFeed::default()
    };
    publish_feed(&mut fixture, mpa_id, feeder.id, &f, None);

    let call = borrow(
        &mut fixture,
        borrower.id,
        Asset::new(100_000, mpa_id),
        core(2000),
    );
    require!(call.is_some());
    let call_id = call.unwrap().get_id();

    fixture
        .transfer(borrower.id, seller.id, Asset::new(100_000, mpa_id))
        .unwrap();

    check_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().debt, 100_000);
    check_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().collateral, 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // seller settles some
    let result = force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa_id)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900); // 100000 - 11100
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
    check!(!bitasset_data(&fixture, mpa_id).is_globally_settled());

    fixture.generate_block();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // a new feed makes the asset globally settled
    publish_feed(
        &mut fixture,
        mpa_id,
        feeder.id,
        &PriceFeed {
            settlement_price: Price::new(Asset::new(100, mpa_id), core(10)),
            ..f.clone()
        },
        None,
    );
    check!(bitasset_data(&fixture, mpa_id).is_globally_settled());
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    fixture.generate_block();
    check!(bitasset_data(&fixture, mpa_id).is_globally_settled());
    require!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
}

/// The C++ `settle_order_cancel_due_to_no_feed`, also invoked by its
/// `hf2467` wrapper.
fn pass_settle_order_cancel_due_to_no_feed(hf2467: bool) {
    let test_name = if hf2467 {
        "settle_order_cancel_due_to_no_feed_after_hf_2467"
    } else {
        "settle_order_cancel_due_to_no_feed"
    };
    let mut fixture = fixture_for(test_name, "settle_tests");
    if hf2467 {
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2467_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    actors!(fixture, sam, feeder, borrower, seller);
    for actor in [sam.id, feeder.id, borrower.id] {
        fixture.fund(actor, core(INIT_AMOUNT)).unwrap();
    }

    let mpa_id = make_sam_mpa(&mut fixture, sam.id, 400, 600, 0);
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let f = PriceFeed {
        settlement_price: Price::new(Asset::new(100, mpa_id), core(1)),
        core_exchange_rate: Price::new(Asset::new(100, mpa_id), core(1)),
        maintenance_collateral_ratio: 1850,
        maximum_short_squeeze_ratio: 1250,
        ..PriceFeed::default()
    };
    publish_feed(&mut fixture, mpa_id, feeder.id, &f, None);

    let call = borrow(
        &mut fixture,
        borrower.id,
        Asset::new(100_000, mpa_id),
        core(2000),
    );
    require!(call.is_some());
    let call_id = call.unwrap().get_id();
    fixture
        .transfer(borrower.id, seller.id, Asset::new(100_000, mpa_id))
        .unwrap();
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().debt,
        100_000
    );
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().collateral,
        2000
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    let result = force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa_id)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // let the price feed expire
    let target = later(&fixture, 400);
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    check!(bitasset_data(&fixture, mpa_id).current_feed.settlement_price.is_null());
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // let the settle order expire
    let target = later(&fixture, 200);
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    check!(bitasset_data(&fixture, mpa_id).current_feed.settlement_price.is_null());
    require!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // unable to settle when there is no feed
    check_throw!(force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa_id)));
    fixture.generate_block();
}

#[test]
fn settle_order_cancel_due_to_no_feed() {
    pass_settle_order_cancel_due_to_no_feed(false);
}

#[test]
fn settle_order_cancel_due_to_no_feed_after_hf_2467() {
    pass_settle_order_cancel_due_to_no_feed(true);
}

/// The C++ `settle_order_cancel_due_to_zero_amount`, also invoked by its
/// `hf2467` wrapper.
fn pass_settle_order_cancel_due_to_zero_amount(hf2467: bool) {
    let test_name = if hf2467 {
        "settle_order_cancel_due_to_zero_amount_after_hf_2467"
    } else {
        "settle_order_cancel_due_to_zero_amount"
    };
    let mut fixture = fixture_for(test_name, "settle_tests");
    if hf2467 {
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2467_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    actors!(fixture, sam, feeder, borrower, seller);
    for actor in [sam.id, feeder.id, borrower.id] {
        fixture.fund(actor, core(INIT_AMOUNT)).unwrap();
    }

    let mpa_id = make_sam_mpa(&mut fixture, sam.id, 800, 600, 0);
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let f = PriceFeed {
        settlement_price: Price::new(Asset::new(100, mpa_id), core(1)),
        core_exchange_rate: Price::new(Asset::new(100, mpa_id), core(1)),
        maintenance_collateral_ratio: 1850,
        maximum_short_squeeze_ratio: 1250,
        ..PriceFeed::default()
    };
    publish_feed(&mut fixture, mpa_id, feeder.id, &f, None);

    let call = borrow(
        &mut fixture,
        borrower.id,
        Asset::new(100_000, mpa_id),
        core(2000),
    );
    require!(call.is_some());
    let call_id = call.unwrap().get_id();
    fixture
        .transfer(borrower.id, seller.id, Asset::new(100_000, mpa_id))
        .unwrap();
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().debt,
        100_000
    );
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().collateral,
        2000
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    let result = force_settle(&mut fixture, seller.id, Asset::new(0, mpa_id)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        0
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    fixture.generate_block();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        0
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // let the settle order expire
    let target = later(&fixture, 600);
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    check_eq!(bitasset_data(&fixture, mpa_id).current_feed.settlement_price, f.settlement_price);
    require!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
}

#[test]
fn settle_order_cancel_due_to_zero_amount() {
    pass_settle_order_cancel_due_to_zero_amount(false);
}

#[test]
fn settle_order_cancel_due_to_zero_amount_after_hf_2467() {
    pass_settle_order_cancel_due_to_zero_amount(true);
}

/// The C++ `settle_order_cancel_due_to_100_percent_offset`, also invoked by
/// its `hf2467` wrapper.
fn pass_settle_order_cancel_due_to_100_percent_offset(hf2467: bool) {
    let test_name = if hf2467 {
        "settle_order_cancel_due_to_100_percent_offset_after_hf_2467"
    } else {
        "settle_order_cancel_due_to_100_percent_offset"
    };
    let mut fixture = fixture_for(test_name, "settle_tests");
    if hf2467 {
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2467_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(hardfork_core_1780_time(), true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    actors!(fixture, sam, feeder, borrower, seller);
    for actor in [sam.id, feeder.id, borrower.id] {
        fixture.fund(actor, core(INIT_AMOUNT)).unwrap();
    }

    let mpa_id = make_sam_mpa(&mut fixture, sam.id, 800, 600, 10_000);
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let f = PriceFeed {
        settlement_price: Price::new(Asset::new(100, mpa_id), core(1)),
        core_exchange_rate: Price::new(Asset::new(100, mpa_id), core(1)),
        maintenance_collateral_ratio: 1850,
        maximum_short_squeeze_ratio: 1250,
        ..PriceFeed::default()
    };
    publish_feed(&mut fixture, mpa_id, feeder.id, &f, None);

    let call = borrow(
        &mut fixture,
        borrower.id,
        Asset::new(100_000, mpa_id),
        core(2000),
    );
    require!(call.is_some());
    let call_id = call.unwrap().get_id();
    fixture
        .transfer(borrower.id, seller.id, Asset::new(100_000, mpa_id))
        .unwrap();
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().debt,
        100_000
    );
    check_eq!(
        fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().collateral,
        2000
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    let result = force_settle(&mut fixture, seller.id, Asset::new(11_100, mpa_id)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    fixture.generate_block();
    require!(crate::helpers::settle_order(&fixture, settle_id).is_some());
    check_eq!(
        crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(),
        11_100
    );
    check_eq!(fixture.get_balance(seller.id, mpa_id), 88_900);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

    // let the settle order expire
    let target = later(&fixture, 600);
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    check_eq!(bitasset_data(&fixture, mpa_id).current_feed.settlement_price, f.settlement_price);
    require!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
    check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);
}

#[test]
fn settle_order_cancel_due_to_100_percent_offset() {
    pass_settle_order_cancel_due_to_100_percent_offset(false);
}

#[test]
fn settle_order_cancel_due_to_100_percent_offset_after_hf_2467() {
    pass_settle_order_cancel_due_to_100_percent_offset(true);
}

/// The C++ `settle_rounding_test`: the 20% per maintenance interval settle
/// limit, rounding of settle payouts and cancellation of settle orders.
#[test]
fn settle_rounding_test() {
    let mut fixture = fixture_for("settle_rounding_test", "settle_tests");

    // get around Graphene issue #615 feed expiration bug
    fixture
        .generate_blocks_until(hardfork_615_time(), true, SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, paul, michael, rachel, alice, bob, ted, joe, jim);

    // create assets
    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", paul.id);
    let bitcny_id = create_bitasset_default(&mut fixture, "CNYBIT", paul.id);
    let core_id = AssetId::default();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let bitcny = fixture.asset(bitcny_id).unwrap().clone();

    // fund accounts
    fixture.fund(michael.id, core(100_000_000)).unwrap();
    fixture.fund(paul.id, core(10_000_000)).unwrap();
    fixture.fund(alice.id, core(10_000_000)).unwrap();
    fixture.fund(bob.id, core(10_000_000)).unwrap();
    fixture.fund(jim.id, core(10_000_000)).unwrap();

    // add a feed to asset
    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, paul.id, &current_feed, None);

    // paul gets some bitusd
    let call_paul =
        borrow(&mut fixture, paul.id, bitusd.amount(1000), core(100)).unwrap();
    let call_paul_id = call_paul.get_id();
    require_eq!(fixture.get_balance(paul.id, bitusd_id), 1000);

    // and transfer some to rachel
    fixture
        .transfer(paul.id, rachel.id, Asset::new(200, bitusd_id))
        .unwrap();

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);

    // michael gets some bitusd
    let call_michael =
        borrow(&mut fixture, michael.id, bitusd.amount(6), core(8)).unwrap();
    let call_michael_id = call_michael.get_id();

    // add settle order and check rounding issue
    let result = force_settle(&mut fixture, rachel.id, bitusd.amount(4)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(), 4);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 196);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);

    let target = later(&fixture, hours(20));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // default feed and settlement expire at the same time; add a new feed so
    // there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(6));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();

    check!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(rachel.id, core_id), 0); // rachel paid 4 usd and got nothing
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 196);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 996);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1002); // 1000 + 6 - 4

    // settle more and check rounding issue, less than 20% of the supply
    fixture.set_expiration();
    let result2 = force_settle(&mut fixture, rachel.id, bitusd.amount(34)).unwrap();
    let settle_id2 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result2),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id2).unwrap().balance.amount.get(), 34);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 162); // 196-34
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 996);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);

    let target = later(&fixture, hours(10));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // add a new feed so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(16));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    check!(crate::helpers::settle_order(&fixture, settle_id2).is_none());
    check_eq!(fixture.get_balance(rachel.id, core_id), 1); // rachel got 1 core
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 162);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 962); // 996 - 34
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 99); // 100 - 1
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 968); // 1002 - 34

    // prepare for more tests
    fixture
        .transfer(paul.id, rachel.id, Asset::new(300, bitusd_id))
        .unwrap();
    borrow(&mut fixture, michael.id, bitusd.amount(2), core(3)).unwrap();

    // settle even more, more than 20% of the supply
    let result3 = force_settle(&mut fixture, rachel.id, bitusd.amount(3)).unwrap();
    let result4 = force_settle(&mut fixture, rachel.id, bitusd.amount(434)).unwrap();
    let result5 = force_settle(&mut fixture, rachel.id, bitusd.amount(5)).unwrap();

    let settle_id3 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result3),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id3).unwrap().balance.amount.get(), 3);
    let settle_id4 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result4),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 434);
    let settle_id5 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result5),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 1);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20); // 162 + 300 - 3 - 434 - 5
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 8); // 6 + 2
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_989); // 99999992 - 3
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500); // 800 - 300
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 962);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 99);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 8); // 6 + 2
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 11); // 8 + 3
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 970); // 968 + 2

    let target = later(&fixture, hours(4));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // add new feeds so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(22));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // checks: at most 20% of 970 can be settled; settle_id3 is filled for
    // nothing, settle_id4 pays 191 and gets 9 core, settle_id5 waits.
    check!(crate::helpers::settle_order(&fixture, settle_id3).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 243); // 434 - 191
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10); // 1 + 9
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 8);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_989);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 768); // 962 - 3 - 191
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90); // 99 - 9
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 8);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 11);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 776); // 970 - 3 - 191
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 194); // 3 + 191

    fixture.generate_block();

    // michael borrows more
    fixture.set_expiration();
    borrow(&mut fixture, michael.id, bitusd.amount(18), core(200)).unwrap();

    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 243);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 26); // 8 + 18
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_789); // 99999989 - 200
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 768);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 26); // 8 + 18
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 211); // 11 + 200
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 794); // 776 + 18
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 194);

    fixture.generate_block();

    // at most round_down((794+194) * 20%) = 197, already 194 settled, so 3
    // more: settle_id4 pays 3 and gets nothing.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 240); // 243 - 3
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 26);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_789);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 765); // 768 - 3
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 26);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 211);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 791); // 794 - 3
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 197); // 194 + 3

    // michael borrows a little more
    fixture.set_expiration();
    borrow(&mut fixture, michael.id, bitusd.amount(20), core(20)).unwrap();

    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 240);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46); // 26 + 20
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769); // 99999789 - 20
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 765);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46); // 26 + 20
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231); // 211 + 20
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 811); // 791 + 20
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 197);

    fixture.generate_block();

    // at most round_down((811+197) * 20%) = 201, already 197, so 4 more:
    // settle_id4 pays 4 and gets nothing.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 236); // 240 - 4
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);
    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 761); // 765 - 4
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 807); // 811 - 4
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 201); // 197 + 4

    fixture.generate_block();

    // jim borrows some cny
    let call_jim = borrow(&mut fixture, jim.id, bitcny.amount(2000), core(2000)).unwrap();
    let call_jim_id = call_jim.get_id();
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 2000);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 2000);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 2000);

    // jim transfers some cny to joe
    fixture
        .transfer(jim.id, joe.id, Asset::new(1500, bitcny_id))
        .unwrap();
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 1500);

    fixture.generate_block();

    // give ted some usd
    fixture
        .transfer(paul.id, ted.id, Asset::new(100, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 100);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400); // 500 - 100

    // ted settles
    let result6 = force_settle(&mut fixture, ted.id, bitusd.amount(20)).unwrap();
    let result7 = force_settle(&mut fixture, ted.id, bitusd.amount(21)).unwrap();
    let result8 = force_settle(&mut fixture, ted.id, bitusd.amount(22)).unwrap();
    let settle_id6 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result6),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    let settle_id7 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result7),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    let settle_id8 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result8),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37); // 100 - 20 - 21 - 22

    // joe settles
    let result101 = force_settle(&mut fixture, joe.id, bitcny.amount(100)).unwrap();
    let result102 = force_settle(&mut fixture, joe.id, bitcny.amount(1000)).unwrap();
    let result103 = force_settle(&mut fixture, joe.id, bitcny.amount(300)).unwrap();
    let settle_id101 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result101),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id101).unwrap().balance.amount.get(), 100);
    let settle_id102 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result102),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 1000);
    let settle_id103 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result103),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100); // 1500 - 100 - 1000 - 300

    fixture.generate_block();

    // add new feeds so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // get to another maintenance interval
    let target = later(&fixture, hours(22));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // at most round_down(807 * 20%) = 161, settle_id4 pays 161 and gets 7
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 75); // 236 - 161
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);

    check_eq!(fixture.get_balance(rachel.id, core_id), 17); // 10 + 7
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 600); // 761 - 161
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 83); // 90 - 7
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 646); // 807 - 161
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 161); // reset to 0, then 161

    // current cny data
    check_eq!(crate::helpers::settle_order(&fixture, settle_id101).unwrap().balance.amount.get(), 100);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 1000);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 2000);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 2000);
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 2000);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 0);

    // bob borrows some
    let call_bob = borrow(&mut fixture, bob.id, bitusd.amount(19), core(2)).unwrap();
    let call_bob_id = call_bob.get_id();
    check_eq!(fixture.get_balance(bob.id, core_id), 9_999_998); // 10000000 - 2
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().debt, 19);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().collateral, 2);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 665); // 646 + 19
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 161);

    fixture.generate_block();

    // at most round_down((665+161) * 20%) = 165; settle_id4 pays 4 and gets
    // nothing; bob's call has the lowest CR and is partially settled.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 71); // 75 - 4
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);

    check_eq!(fixture.get_balance(bob.id, core_id), 9_999_998);
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(fixture.get_balance(rachel.id, core_id), 17);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().debt, 15); // 19 - 4
    check_eq!(call_order(&fixture, call_bob_id).unwrap().collateral, 2); // no change
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 600);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 83);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 661); // 665 - 4
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 165); // 161 + 4

    // add new feeds so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // generate some blocks
    let target = later(&fixture, hours(10));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // check cny: at most 400 of 2000 can be settled; settle_id101 is fully
    // processed (49 core for 100 cny), settle_id102 gets 300 cny processed
    // (148 core), settle_id103 waits.
    check!(crate::helpers::settle_order(&fixture, settle_id101).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 700); // 1000 - 300
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 197); // 49 + 148
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 1600); // 2000 - 100 - 300
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 1803); // 2000 - 49 - 148
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 1600);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 400); // 100 + 300

    // add new feeds so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // get to another maintenance interval
    let target = later(&fixture, hours(14));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // at most round_down(661 * 20%) = 132...
    check!(crate::helpers::settle_order(&fixture, settle_id4).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id5).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id6).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id7).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 7); // 22 - 15

    check_eq!(fixture.get_balance(bob.id, core_id), 10_000_000); // 9999998 + 2
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(fixture.get_balance(rachel.id, core_id), 19); // 17 + 2
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 20);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 1); // 0 + 1
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37);
    check!(crate::helpers::call_order(&fixture, call_bob_id).is_none());
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 483); // 600 - 56 - 5 - 20 - 21 - 15
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 80); // 83 - 2 - 1
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 529); // 661 - 132
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 132); // reset to 0, then 132

    // check cny: at most 320 of 1600; settle_id102 pays 320 and gets 158.
    check!(crate::helpers::settle_order(&fixture, settle_id101).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 380); // 700 - 320
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 355); // 197 + 158
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 1280); // 1600 - 320
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 1645); // 1803 - 158
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 1280);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 320); // reset to 0, then 320

    fixture.generate_block();
}

/// The C++ `settle_rounding_test_after_hf_184`, also invoked by the `hf1270`
/// and `hf2481` wrappers: the same scenario with the post-184 rounding.
fn pass_settle_rounding_test_after_hf_184(test_name: &str, hf1270: bool, hf2481: bool) {
    let mut fixture = fixture_for(test_name, "settle_tests");
    let mi = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    if hf2481 {
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2481_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
    } else if hf1270 {
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_1270_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(
                TimePointSec::new(
                    chain_core::hardfork::hardfork_core_184_time().sec_since_epoch() - mi,
                ),
                true,
                SKIP_ALL,
            )
            .unwrap();
    }
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, paul, michael, rachel, alice, bob, ted, joe, jim);

    // create assets
    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", paul.id);
    let bitcny_id = create_bitasset_default(&mut fixture, "CNYBIT", paul.id);
    let core_id = AssetId::default();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let bitcny = fixture.asset(bitcny_id).unwrap().clone();

    // fund accounts
    fixture.fund(michael.id, core(100_000_000)).unwrap();
    fixture.fund(paul.id, core(10_000_000)).unwrap();
    fixture.fund(alice.id, core(10_000_000)).unwrap();
    fixture.fund(bob.id, core(10_000_000)).unwrap();
    fixture.fund(jim.id, core(10_000_000)).unwrap();

    // add a feed to asset
    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, paul.id, &current_feed, None);

    // paul gets some bitusd
    let call_paul = borrow(&mut fixture, paul.id, bitusd.amount(1000), core(100)).unwrap();
    let call_paul_id = call_paul.get_id();
    require_eq!(fixture.get_balance(paul.id, bitusd_id), 1000);

    // and transfer some to rachel
    fixture
        .transfer(paul.id, rachel.id, Asset::new(200, bitusd_id))
        .unwrap();

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);

    // michael gets some bitusd
    let call_michael = borrow(&mut fixture, michael.id, bitusd.amount(6), core(8)).unwrap();
    let call_michael_id = call_michael.get_id();

    // add settle order and check rounding issue
    let result = force_settle(&mut fixture, rachel.id, bitusd.amount(4)).unwrap();
    let settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id).unwrap().balance.amount.get(), 4);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 196);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);

    let target = later(&fixture, hours(20));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // default feed and settlement expire at the same time; add a new feed
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(6));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();

    check!(crate::helpers::settle_order(&fixture, settle_id).is_none());
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200); // the settle order is cancelled and refunded
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1006); // 1000 + 6

    // settle more and check rounding issue, less than 20% of the supply
    fixture.set_expiration();
    let result2 = force_settle(&mut fixture, rachel.id, bitusd.amount(34)).unwrap();
    let settle_id2 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result2),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id2).unwrap().balance.amount.get(), 34);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 166); // 200-34
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 1000);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 100);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);

    let target = later(&fixture, hours(10));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // add a new feed
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(16));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    check!(crate::helpers::settle_order(&fixture, settle_id2).is_none());
    check_eq!(fixture.get_balance(rachel.id, core_id), 1); // rachel got 1 core
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 179); // paid 21 usd
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_992);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 800);

    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 979); // 1000 - 21
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 99); // 100 - 1
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 6);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 8);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 985); // 1006 - 21

    // prepare for more tests
    fixture
        .transfer(paul.id, rachel.id, Asset::new(300, bitusd_id))
        .unwrap();
    borrow(&mut fixture, michael.id, bitusd.amount(2), core(3)).unwrap();

    // settle even more, more than 20% of the supply
    let result3 = force_settle(&mut fixture, rachel.id, bitusd.amount(3)).unwrap();
    let result4 = force_settle(&mut fixture, rachel.id, bitusd.amount(434)).unwrap();
    let result5 = force_settle(&mut fixture, rachel.id, bitusd.amount(5)).unwrap();
    let settle_id3 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result3),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id3).unwrap().balance.amount.get(), 3);
    let settle_id4 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result4),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 434);
    let settle_id5 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result5),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 1);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 37); // 179 + 300 - 3 - 434 - 5
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 8); // 6 + 2
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_989); // 99999992 - 3
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500); // 800 - 300
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 979);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 99);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 8); // 6 + 2
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 11); // 8 + 3
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 987); // 985 + 2

    let target = later(&fixture, hours(4));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // now the settlement expires
    let target = later(&fixture, hours(22));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // settle_id3 is cancelled as too small; at most 197; 182 usd pays for 9
    // core.
    check!(crate::helpers::settle_order(&fixture, settle_id3).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 252); // 434 - 182
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10); // 1 + 9
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40); // 37 + 3
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 8);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_989);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 797); // 979 - 182
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90); // 99 - 9
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 8);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 11);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 805); // 987 - 182
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 182);

    fixture.generate_block();

    // michael borrows more
    fixture.set_expiration();
    borrow(&mut fixture, michael.id, bitusd.amount(18), core(200)).unwrap();

    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 252);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 26); // 8 + 18
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_789); // 99999989 - 200
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 797);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 26); // 8 + 18
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 211); // 11 + 200
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 823); // 805 + 18
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 182);

    fixture.generate_block();

    // at most round_down((823+182) * 20%) = 201, already 182, so 19 more,
    // worth less than 1 core: nothing happens.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 252);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 26);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_789);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 797);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 26);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 211);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 823);
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 182);

    // michael borrows a little more
    fixture.set_expiration();
    borrow(&mut fixture, michael.id, bitusd.amount(20), core(20)).unwrap();

    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 252);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 10);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46); // 26 + 20
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769); // 99999789 - 20
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 797);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 90);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46); // 26 + 20
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231); // 211 + 20
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 843); // 823 + 20
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 182);

    fixture.generate_block();

    // at most round_down((843+182) * 20%) = 205, already 182, so 23 more,
    // worth more than 1 core but less than 2: fill 1 core for 21 usd.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 231); // 252 - 21
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);

    check_eq!(fixture.get_balance(rachel.id, core_id), 11); // 10 + 1
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 500);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 776); // 797 - 21
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 89); // 90 - 1
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 822); // 843 - 21
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 203); // 182 + 21

    // jim borrows some cny
    let call_jim = borrow(&mut fixture, jim.id, bitcny.amount(2000), core(2000)).unwrap();
    let call_jim_id = call_jim.get_id();
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 2000);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 2000);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 2000);

    fixture
        .transfer(jim.id, joe.id, Asset::new(1500, bitcny_id))
        .unwrap();
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 1500);

    fixture.generate_block();

    // give ted some usd
    fixture
        .transfer(paul.id, ted.id, Asset::new(100, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 100);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400); // 500 - 100

    // ted settles
    let result6 = force_settle(&mut fixture, ted.id, bitusd.amount(20)).unwrap();
    let result7 = force_settle(&mut fixture, ted.id, bitusd.amount(21)).unwrap();
    let result8 = force_settle(&mut fixture, ted.id, bitusd.amount(22)).unwrap();
    let settle_id6 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result6),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    let settle_id7 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result7),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    let settle_id8 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result8),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37); // 100 - 20 - 21 - 22

    // joe settles
    let result101 = force_settle(&mut fixture, joe.id, bitcny.amount(100)).unwrap();
    let result102 = force_settle(&mut fixture, joe.id, bitcny.amount(1000)).unwrap();
    let result103 = force_settle(&mut fixture, joe.id, bitcny.amount(300)).unwrap();
    let settle_id101 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result101),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id101).unwrap().balance.amount.get(), 100);
    let settle_id102 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result102),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 1000);
    let settle_id103 = protocol::types::ids::ForceSettlementId::from_object_id(
        crate::helpers::first_new_object(&result103),
    )
    .unwrap();
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100); // 1500 - 100 - 1000 - 300

    fixture.generate_block();

    // add new feeds so there is a valid price to exit
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // get to another maintenance interval
    let target = later(&fixture, hours(22));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // maximum 164: settle_id4 pays 162 and gets 8 core
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 69); // 231 - 162
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);

    check_eq!(fixture.get_balance(rachel.id, core_id), 19); // 11 + 8
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 614); // 776 - 162
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 81); // 89 - 8
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 660); // 822 - 162
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 162); // reset to 0, then 162

    // current cny data
    check_eq!(crate::helpers::settle_order(&fixture, settle_id101).unwrap().balance.amount.get(), 100);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 1000);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 0);
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 100);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 2000);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 2000);
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 2000);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 0);

    // bob borrows some
    let call_bob = borrow(&mut fixture, bob.id, bitusd.amount(19), core(2)).unwrap();
    let call_bob_id = call_bob.get_id();
    check_eq!(fixture.get_balance(bob.id, core_id), 9_999_998);
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().debt, 19);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().collateral, 2);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 679); // 660 + 19
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 162);

    fixture.generate_block();

    // maximum 168, already 162, so 6 more, worth less than 1 core: nothing.
    check_eq!(crate::helpers::settle_order(&fixture, settle_id4).unwrap().balance.amount.get(), 69);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id5).unwrap().balance.amount.get(), 5);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id6).unwrap().balance.amount.get(), 20);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id7).unwrap().balance.amount.get(), 21);
    check_eq!(crate::helpers::settle_order(&fixture, settle_id8).unwrap().balance.amount.get(), 22);

    check_eq!(fixture.get_balance(bob.id, core_id), 9_999_998);
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(fixture.get_balance(rachel.id, core_id), 19);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 40);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 0);
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 37);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().debt, 19);
    check_eq!(call_order(&fixture, call_bob_id).unwrap().collateral, 2);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 614);
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 81);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 679);
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 162);

    // add new feeds
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // generate some blocks
    let target = later(&fixture, hours(10));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // check cny: at most 400; settle_id101 gets 49 core for 99 cny and 1 cny
    // is refunded; settle_id102 gets 149 core for 301 cny.
    check!(crate::helpers::settle_order(&fixture, settle_id101).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 699); // 1000 - 301
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 198); // 49 + 149
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 101); // 100 + 1
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 1600); // 2000 - 99 - 301
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 1802); // 2000 - 49 - 149
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 1600);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 400); // 99 + 301

    // add new feeds
    update_feed_producers(&mut fixture, bitusd_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(101), core(5));
    publish_feed(&mut fixture, bitusd_id, alice.id, &current_feed, None);

    update_feed_producers(&mut fixture, bitcny_id, &[alice.id]);
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitcny.amount(101), core(50));
    publish_feed(&mut fixture, bitcny_id, alice.id, &current_feed, None);

    // get to another maintenance interval
    let target = later(&fixture, hours(14));
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // maximum 135: settle_id4 is fully processed (call_bob closed), then
    // call_paul is matched for 41 usd and 2 core; settle_id5 and 6 are
    // cancelled, settle_id7 is filled, settle_id8 pays part.
    check!(crate::helpers::settle_order(&fixture, settle_id4).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id5).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id6).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id7).is_none());
    check!(crate::helpers::settle_order(&fixture, settle_id8).is_none());

    check_eq!(fixture.get_balance(bob.id, core_id), 9_999_999); // 9999998 + 1
    check_eq!(fixture.get_balance(bob.id, bitusd_id), 19);
    check_eq!(fixture.get_balance(rachel.id, core_id), 22); // 19 + 1 + 2
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 54); // 40 + 9 + 5
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 46);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_769);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 400);
    check_eq!(fixture.get_balance(ted.id, core_id), 2); // 0 + 1 + 1
    check_eq!(fixture.get_balance(ted.id, bitusd_id), 58); // 37 + 20 + 1
    check!(crate::helpers::call_order(&fixture, call_bob_id).is_none());
    check_eq!(call_order(&fixture, call_paul_id).unwrap().debt, 531); // 614 - 41 - 21 - 21
    check_eq!(call_order(&fixture, call_paul_id).unwrap().collateral, 77); // 81 - 2 - 1 - 1
    check_eq!(call_order(&fixture, call_michael_id).unwrap().debt, 46);
    check_eq!(call_order(&fixture, call_michael_id).unwrap().collateral, 231);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 577); // 679 - 19 - 41 - 21 - 21
    check_eq!(bitasset_data(&fixture, bitusd_id).force_settled_volume, 102); // reset to 0, then 19+41+21+21

    // check cny: at most 320; settle_id102 pays 320 and gets 158.
    check!(crate::helpers::settle_order(&fixture, settle_id101).is_none());
    check_eq!(crate::helpers::settle_order(&fixture, settle_id102).unwrap().balance.amount.get(), 379); // 699 - 320
    check_eq!(crate::helpers::settle_order(&fixture, settle_id103).unwrap().balance.amount.get(), 300);
    check_eq!(fixture.get_balance(jim.id, core_id), 9_998_000);
    check_eq!(fixture.get_balance(jim.id, bitcny_id), 500);
    check_eq!(fixture.get_balance(joe.id, core_id), 356); // 198 + 158
    check_eq!(fixture.get_balance(joe.id, bitcny_id), 101);
    check_eq!(call_order(&fixture, call_jim_id).unwrap().debt, 1280); // 1600 - 320
    check_eq!(call_order(&fixture, call_jim_id).unwrap().collateral, 1644); // 1802 - 158
    check_eq!(dynamic_data(&fixture, bitcny_id).current_supply, 1280);
    check_eq!(bitasset_data(&fixture, bitcny_id).force_settled_volume, 320); // reset to 0, then 320

    fixture.generate_block();
}

#[test]
fn settle_rounding_test_after_hf_184() {
    pass_settle_rounding_test_after_hf_184("settle_rounding_test_after_hf_184", false, false);
}

#[test]
fn settle_rounding_test_after_hf_1270() {
    pass_settle_rounding_test_after_hf_184("settle_rounding_test_after_hf_1270", true, false);
}

#[test]
fn settle_rounding_test_after_hf_2481() {
    pass_settle_rounding_test_after_hf_184("settle_rounding_test_after_hf_2481", false, true);
}

/// The C++ `global_settle_rounding_test`: the rounding of settlement-fund
/// payouts after a global settlement.
#[test]
fn global_settle_rounding_test() {
    let mut fixture = fixture_for("global_settle_rounding_test", "settle_tests");

    // get around Graphene issue #615 feed expiration bug
    fixture
        .generate_blocks_until(hardfork_615_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, paul, michael, rachel, alice);

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", paul.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let core_id = AssetId::default();

    fixture.fund(michael.id, core(100_000_000)).unwrap();
    fixture.fund(paul.id, core(10_000_000)).unwrap();
    fixture.fund(alice.id, core(10_000_000)).unwrap();

    // allow global settle in bitusd
    let mut op = AssetUpdateOperation {
        issuer: bitusd.issuer,
        asset_to_update: bitusd_id,
        ..AssetUpdateOperation::default()
    };
    op.new_options.issuer_permissions = IssuerPermissions::GLOBAL_SETTLE;
    op.new_options.flags = bitusd.options.flags;
    op.new_options.core_exchange_rate = Price::new(Asset::new(1, bitusd_id), core(1));
    fixture.trx.operations = vec![Operation::AssetUpdate(op)];
    fixture.sign(&paul.private_key);
    fixture.push_transaction().unwrap();
    fixture.generate_block();
    fixture.trx_clear();

    // add a feed to asset
    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, paul.id, &current_feed, None);

    check_eq!(fixture.get_balance(paul.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(paul.id, core_id), 10_000_000);

    // paul gets some bitusd
    let call_paul = borrow(&mut fixture, paul.id, bitusd.amount(1001), core(101)).unwrap();
    let call_paul_id = call_paul.get_id();
    require_eq!(fixture.get_balance(paul.id, bitusd_id), 1001);
    require_eq!(fixture.get_balance(paul.id, core_id), 10_000_000 - 101);

    fixture
        .transfer(paul.id, rachel.id, Asset::new(200, bitusd_id))
        .unwrap();

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_899);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);

    // michael borrows some bitusd
    let call_michael = borrow(&mut fixture, michael.id, bitusd.amount(6), core(8)).unwrap();
    let call_michael_id = call_michael.get_id();
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000 - 8);

    // add global settle
    force_global_settle(
        &mut fixture,
        bitusd_id,
        Price::new(bitusd.amount(10), core(1)),
    );
    fixture.generate_block();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(100))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 100); // 100 from paul, 0 from michael
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1007);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000); // michael paid nothing
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900); // paul paid 100 core
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);
    check!(call_order(&fixture, call_paul_id).is_none());
    check!(call_order(&fixture, call_michael_id).is_none());

    // add settle order and check rounding
    force_settle(&mut fixture, rachel.id, bitusd.amount(4)).unwrap();
    fixture.generate_block();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(100))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 100); // paid nothing
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1003); // settled 4 usd
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 196); // paid 4 usd, got nothing
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);

    // rachel settles more than 1 core
    force_settle(&mut fixture, rachel.id, bitusd.amount(13)).unwrap();
    fixture.generate_block();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(100))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 99); // paid 1 core
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 990); // settled 13 usd
    check_eq!(fixture.get_balance(rachel.id, core_id), 1);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 183); // paid 13 usd, got 1 core
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_900);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);
}

/// The C++ `global_settle_rounding_test_after_hf_184`, also invoked by the
/// `hf1270` and `hf2481` wrappers.
fn pass_global_settle_rounding_test_after_hf_184(test_name: &str, hf1270: bool, hf2481: bool) {
    let mut fixture = fixture_for(test_name, "settle_tests");
    let mi = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    if hf2481 {
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_2481_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
    } else if hf1270 {
        fixture
            .generate_blocks_until(
                TimePointSec::new(hardfork_core_1270_time().sec_since_epoch() - mi),
                true,
                SKIP_ALL,
            )
            .unwrap();
    } else {
        fixture
            .generate_blocks_until(
                TimePointSec::new(
                    chain_core::hardfork::hardfork_core_184_time().sec_since_epoch() - mi,
                ),
                true,
                SKIP_ALL,
            )
            .unwrap();
    }
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, paul, michael, rachel, alice);

    let bitusd_id = create_bitasset_default(&mut fixture, "USDBIT", paul.id);
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let core_id = AssetId::default();

    fixture.fund(michael.id, core(100_000_000)).unwrap();
    fixture.fund(paul.id, core(10_000_000)).unwrap();
    fixture.fund(alice.id, core(10_000_000)).unwrap();

    let mut op = AssetUpdateOperation {
        issuer: fixture.asset(bitusd_id).unwrap().issuer,
        asset_to_update: bitusd_id,
        ..AssetUpdateOperation::default()
    };
    op.new_options.issuer_permissions = IssuerPermissions::GLOBAL_SETTLE;
    op.new_options.flags = bitusd.options.flags;
    op.new_options.core_exchange_rate = Price::new(Asset::new(1, bitusd_id), core(1));
    fixture.trx.operations = vec![Operation::AssetUpdate(op)];
    fixture.sign(&paul.private_key);
    fixture.push_transaction().unwrap();
    fixture.generate_block();
    fixture.trx_clear();

    update_feed_producers(&mut fixture, bitusd_id, &[paul.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(100), core(5));
    publish_feed(&mut fixture, bitusd_id, paul.id, &current_feed, None);

    check_eq!(fixture.get_balance(paul.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(paul.id, core_id), 10_000_000);

    let call_paul = borrow(&mut fixture, paul.id, bitusd.amount(1001), core(101)).unwrap();
    let call_paul_id = call_paul.get_id();
    require_eq!(fixture.get_balance(paul.id, bitusd_id), 1001);
    require_eq!(fixture.get_balance(paul.id, core_id), 10_000_000 - 101);

    fixture
        .transfer(paul.id, rachel.id, Asset::new(200, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 0);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_899);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);

    let call_michael = borrow(&mut fixture, michael.id, bitusd.amount(6), core(8)).unwrap();
    let call_michael_id = call_michael.get_id();
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 100_000_000 - 8);

    force_global_settle(
        &mut fixture,
        bitusd_id,
        Price::new(bitusd.amount(10), core(1)),
    );
    fixture.generate_block();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(102))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 102); // 101 from paul, 1 from michael
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1007);

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_999); // michael paid 1 core
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_899); // paul paid 101 core
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);
    check!(call_order(&fixture, call_paul_id).is_none());
    check!(call_order(&fixture, call_michael_id).is_none());

    // settle order will not execute after HF due to being too small
    check_throw!(force_settle(&mut fixture, rachel.id, bitusd.amount(4)));
    fixture.generate_block();

    // balances unchanged
    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(102))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 102);
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 1007);
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 200);
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_999);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_899);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);

    // rachel settles more than 1 core
    force_settle(&mut fixture, rachel.id, bitusd.amount(13)).unwrap();
    fixture.generate_block();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).settlement_price,
        Price::new(bitusd.amount(1007), core(102))
    );
    check_eq!(bitasset_data(&fixture, bitusd_id).settlement_fund, 101); // paid 1 core
    check_eq!(dynamic_data(&fixture, bitusd_id).current_supply, 997); // settled 10 usd
    check_eq!(fixture.get_balance(rachel.id, core_id), 1);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), 190); // paid 10 usd, got 1 core, 3 usd returned
    check_eq!(fixture.get_balance(michael.id, bitusd_id), 6);
    check_eq!(fixture.get_balance(michael.id, core_id), 99_999_999);
    check_eq!(fixture.get_balance(paul.id, core_id), 9_999_899);
    check_eq!(fixture.get_balance(paul.id, bitusd_id), 801);
}

#[test]
fn global_settle_rounding_test_after_hf_184() {
    pass_global_settle_rounding_test_after_hf_184(
        "global_settle_rounding_test_after_hf_184",
        false,
        false,
    );
}

#[test]
fn global_settle_rounding_test_after_hf_1270() {
    pass_global_settle_rounding_test_after_hf_184(
        "global_settle_rounding_test_after_hf_1270",
        true,
        false,
    );
}

#[test]
fn global_settle_rounding_test_after_hf_2481() {
    pass_global_settle_rounding_test_after_hf_184(
        "global_settle_rounding_test_after_hf_2481",
        false,
        true,
    );
}

/// The C++ `collateral_fee_of_instant_settlement_test`: instant settlement at
/// the margin call order price, before and after core-2591.
#[test]
fn collateral_fee_of_instant_settlement_test() {
    let mut fixture = fixture_for("collateral_fee_of_instant_settlement_test", "settle_tests");
    fixture
        .generate_blocks_until(hardfork_core_2582_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    for i in 0..6 {
        if i == 3 {
            fixture
                .generate_blocks_until(hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }

        fixture.set_expiration();

        actors!(fixture, sam, feeder, borrower, seller);

        for actor in [sam.id, feeder.id, borrower.id] {
            fixture.fund(actor, core(INIT_AMOUNT)).unwrap();
        }

        // Create asset
        let mut acop = AssetCreateOperation {
            issuer: sam.id,
            symbol: "SAMMPA".to_string(),
            precision: 2,
            ..AssetCreateOperation::default()
        };
        acop.common_options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::new(1).unwrap()),
            Asset::new(1, AssetId::default()),
        );
        acop.common_options.max_supply = fc_base::safe::Safe::new(MAX_SHARE_SUPPLY);
        acop.common_options.market_fee_percent = 100; // 1%
        acop.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
        acop.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
        let mut bitasset = BitassetOptions::default();
        bitasset.minimum_feeds = 1;
        bitasset.extensions.value.margin_call_fee_ratio = Some(11);
        acop.bitasset_opts = Some(bitasset);

        let mpa_id = fixture
            .push_operation_object(Operation::AssetCreate(acop))
            .and_then(|id| {
                AssetId::from_object_id(id)
                    .map_err(|error| chain_core::database::ChainError::Chain(error.to_string()))
            })
            .unwrap();

        check_eq!(
            bitasset_data(&fixture, mpa_id).get_black_swan_response_method(),
            protocol::asset::asset_ops::BlackSwanResponseType::GlobalSettlement.as_u8()
        );

        // add a price feed publisher and publish a feed
        update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

        let mut f = PriceFeed {
            settlement_price: Price::new(Asset::new(100, mpa_id), core(1)),
            core_exchange_rate: Price::new(Asset::new(100, mpa_id), core(1)),
            maintenance_collateral_ratio: 1850,
            maximum_short_squeeze_ratio: 1250,
            ..PriceFeed::default()
        };
        let feed_icr = 1900u16;
        publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));
        check_eq!(
            bitasset_data(&fixture, mpa_id).median_feed.settlement_price,
            f.settlement_price
        );
        check_eq!(
            bitasset_data(&fixture, mpa_id).current_feed.settlement_price,
            f.settlement_price
        );
        check!(!bitasset_data(&fixture, mpa_id).is_current_feed_price_capped());
        check!(!bitasset_data(&fixture, mpa_id).is_globally_settled());
        check!(!bitasset_data(&fixture, mpa_id).is_individually_settled_to_fund());
        check!(fixture.db.find_settled_debt_order(mpa_id).unwrap().is_none());

        // borrowers borrow some
        let call = borrow(
            &mut fixture,
            borrower.id,
            Asset::new(100_000, mpa_id),
            core(2000),
        );
        require!(call.is_some());
        let call_id = call.unwrap().get_id();

        fixture
            .transfer(borrower.id, seller.id, Asset::new(100_000, mpa_id))
            .unwrap();

        check_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().debt, 100_000);
        check_eq!(fixture.db.get::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().collateral, 2000);
        check_eq!(fixture.get_balance(seller.id, mpa_id), 100_000);
        check_eq!(fixture.get_balance(seller.id, AssetId::default()), 0);

        // publish a new feed so that the debt position is undercollateralized
        if i == 0 || i == 3 {
            f.settlement_price = Price::new(
                Asset::new(1, mpa_id),
                Asset::new(MAX_SHARE_SUPPLY, AssetId::default()),
            );
        } else {
            f.settlement_price = Price::new(Asset::new(100, mpa_id), core(2));
        }
        publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));

        check_eq!(
            bitasset_data(&fixture, mpa_id).median_feed.settlement_price,
            f.settlement_price
        );
        check_eq!(
            bitasset_data(&fixture, mpa_id).current_feed.settlement_price,
            f.settlement_price
        );
        check!(bitasset_data(&fixture, mpa_id).is_globally_settled());
        check!(!bitasset_data(&fixture, mpa_id).is_individually_settled_to_fund());
        check!(fixture.db.find_settled_debt_order(mpa_id).unwrap().is_none());
        check_eq!(bitasset_data(&fixture, mpa_id).settlement_fund, 1600);
        check_eq!(dynamic_data(&fixture, mpa_id).accumulated_collateral_fees, 400);
        check_eq!(
            bitasset_data(&fixture, mpa_id).settlement_price,
            Price::new(Asset::new(100_000, mpa_id), core(1600))
        );
        check!(fixture.db.find::<chain_core::market::CallOrderObject>(call_id.to_object_id()).unwrap().is_none());

        if i == 2 || i == 5 {
            // price recovers
            f.settlement_price = Price::new(Asset::new(100, mpa_id), core(1));
            publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));
        }

        // seller settles
        let amount_to_settle = 56_789i64;
        let result = force_settle(&mut fixture, seller.id, Asset::new(amount_to_settle, mpa_id)).unwrap();
        let op_result = extendable_result(&result).clone();

        let check_result = |fixture: &DatabaseFixture| {
            check!(op_result.new_objects.is_none()); // no force settlement order

            if i == 5 {
                // settlement fund pays 908, seller pays 56750, fund 692,
                // debt 43250, seller receives 704, collateral fee 204
                require!(op_result.paid.is_some());
                let paid = op_result.paid.as_ref().unwrap();
                check_eq!(paid.len(), 1usize);
                check_eq!(paid[0], Asset::new(56_750, mpa_id));
                require!(op_result.received.is_some());
                let received = op_result.received.as_ref().unwrap();
                check_eq!(received.len(), 1usize);
                check_eq!(received[0], core(704));
                require!(op_result.fees.is_some());
                let fees = op_result.fees.as_ref().unwrap();
                check_eq!(fees.len(), 2usize);
                check_eq!(fees[0], core(204));

                check!(!bitasset_data(fixture, mpa_id).is_individually_settled_to_fund());
                check!(bitasset_data(fixture, mpa_id).is_globally_settled());
                check_eq!(bitasset_data(fixture, mpa_id).settlement_fund, 692);
                check_eq!(dynamic_data(fixture, mpa_id).accumulated_collateral_fees, 604); // 400 + 204
                check_eq!(fixture.get_balance(seller.id, mpa_id), 43_250);
                check_eq!(fixture.get_balance(seller.id, AssetId::default()), 704);
            } else {
                // receives 908, pays 56750, fund 692, debt 43250
                require!(op_result.paid.is_some());
                let paid = op_result.paid.as_ref().unwrap();
                check_eq!(paid.len(), 1usize);
                check_eq!(paid[0], Asset::new(56_750, mpa_id));
                require!(op_result.received.is_some());
                let received = op_result.received.as_ref().unwrap();
                check_eq!(received.len(), 1usize);
                check_eq!(received[0], core(908));
                require!(op_result.fees.is_some());
                let fees = op_result.fees.as_ref().unwrap();
                check_eq!(fees.len(), 1usize);
                check_eq!(fees[0], core(0));

                check!(!bitasset_data(fixture, mpa_id).is_individually_settled_to_fund());
                check!(bitasset_data(fixture, mpa_id).is_globally_settled());
                check_eq!(bitasset_data(fixture, mpa_id).settlement_fund, 692);
                check_eq!(dynamic_data(fixture, mpa_id).accumulated_collateral_fees, 400);
                check_eq!(fixture.get_balance(seller.id, mpa_id), 43_250);
                check_eq!(fixture.get_balance(seller.id, AssetId::default()), 908);
            }
        };

        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        fixture.pop_block().unwrap();
    }
}

/// The C++ `global_settle_ticker_test`: a single fill_order in the rolling
/// buffer is rolled out once (issue 1883).
#[test]
fn global_settle_ticker_test() {
    use plugin_market_history::market_objects::{
        HistoryIndex, MarketTickerIndex, MarketTickerMetaObject, MarketTickerMetaSimpleIndex,
        MarketTickerObject,
    };

    let mut fixture = fixture_for("global_settle_ticker_test", "settle_tests");
    let mut harness = crate::helpers::MarketHistoryHarness::start(&mut fixture);
    harness.generate_block(&mut fixture);

    {
        let meta_idx = fixture
            .db
            .get_index_type::<MarketTickerMetaSimpleIndex>()
            .unwrap();
        let ticker_idx = fixture.db.get_index_type::<MarketTickerIndex>().unwrap();
        let history_idx = fixture.db.get_index_type::<HistoryIndex>().unwrap();
        check_eq!(meta_idx.size(), 0);
        check_eq!(ticker_idx.indices().primary_ids_in_order().len(), 0);
        check_eq!(history_idx.indices().primary_ids_in_order().len(), 0);
    }

    actors!(fixture, judge, alice);

    let pmark_id = fixture
        .create_prediction_market(
            "PMARK",
            judge.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            BLOCKCHAIN_PRECISION_DIGITS,
            AssetId::default(),
        )
        .unwrap();
    let core_id = AssetId::default();

    let init_balance = 1_000_000i64;
    fixture.fund(judge.id, core(init_balance)).unwrap();
    fixture.fund(alice.id, core(init_balance)).unwrap();

    borrow(&mut fixture, alice.id, Asset::new(1000, pmark_id), core(1000)).unwrap();
    force_global_settle(
        &mut fixture,
        pmark_id,
        Price::new(Asset::new(1, pmark_id), core(1)),
    );

    harness.generate_block(&mut fixture);

    let first_ticker = |fixture: &DatabaseFixture| -> MarketTickerObject {
        let index = fixture.db.get_index_type::<MarketTickerIndex>().unwrap();
        let id = index.indices().primary_ids_in_order()[0];
        index.indices().get(id).unwrap().clone()
    };
    let first_meta = |fixture: &DatabaseFixture| -> MarketTickerMetaObject {
        let index = fixture
            .db
            .get_index_type::<MarketTickerMetaSimpleIndex>()
            .unwrap();
        index.iter().next().unwrap().clone()
    };
    let first_history = |fixture: &DatabaseFixture| -> protocol::types::object_id::ObjectIdType {
        let index = fixture.db.get_index_type::<HistoryIndex>().unwrap();
        index.indices().primary_ids_in_order()[0]
    };

    {
        let meta = first_meta(&fixture);
        let tick = first_ticker(&fixture);
        let hist_id = first_history(&fixture);
        check_eq!(meta.rolling_min_order_his_id, hist_id);
        check!(!meta.skip_min_order_his_id);
        check_eq!(tick.base_volume.0, 1000u128);
        check_eq!(tick.quote_volume.0, 1000u128);
    }

    // less than a day: nothing changes
    let target = later(&fixture, 86_000);
    harness.generate_until(&mut fixture, target);
    {
        let meta = first_meta(&fixture);
        let tick = first_ticker(&fixture);
        let hist_id = first_history(&fixture);
        check_eq!(meta.rolling_min_order_his_id, hist_id);
        check!(!meta.skip_min_order_his_id);
        check_eq!(tick.base_volume.0, 1000u128);
        check_eq!(tick.quote_volume.0, 1000u128);
    }

    // now more than 24 hours: the history is rolled out, the volume is 0
    let target = later(&fixture, 4000);
    harness.generate_until(&mut fixture, target);
    {
        let meta = first_meta(&fixture);
        let tick = first_ticker(&fixture);
        let hist_id = first_history(&fixture);
        check_eq!(meta.rolling_min_order_his_id, hist_id);
        check!(meta.skip_min_order_his_id); // skipped on the next roll
        check_eq!(tick.base_volume.0, 0u128);
        check_eq!(tick.quote_volume.0, 0u128);
    }

    harness.generate_block(&mut fixture);

    // nothing changes
    {
        let meta = first_meta(&fixture);
        let tick = first_ticker(&fixture);
        let hist_id = first_history(&fixture);
        check_eq!(meta.rolling_min_order_his_id, hist_id);
        check!(meta.skip_min_order_his_id);
        check_eq!(tick.base_volume.0, 0u128);
        check_eq!(tick.quote_volume.0, 0u128);
    }
}
