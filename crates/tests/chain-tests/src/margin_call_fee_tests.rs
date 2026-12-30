//! Port of `tests/tests/margin_call_fee_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(margin_call_fee_tests,
//! bitasset_database_fixture)`; the fixture only adds the `create_sell_operation`
//! and `create_user_issued_asset_operation` builders, which are local to the
//! port's cases.
//!
//! The cases that check fill-order histories use [`AppFixture`] with the
//! `account_history` plugin started by hand ([`start_account_history`]) and fed
//! every generated block ([`generate_block_with_history`]), as the C++
//! fixture's application always has the plugin loaded. The history query is
//! `history_api::get_account_history_operations`, which `app-core` ports.
//!
//! `idump` calls and `BOOST_TEST_MESSAGE`s are diagnostics and are not ported;
//! every assertion is.

use app_core::api::LoginApi;
use app_core::plugin::AbstractPlugin;
use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
use chain_core::hardfork::hardfork_core_bsip_87_74_collatfee_time;
use chain_core::history::OperationHistoryObject;
use chain_core::prelude::AbstractObject;
use parity_vectors::database_fixture::{
    maximum_time, AdditionalAssetOptions, DatabaseFixture, SKIP_ALL,
};
use parity_vectors::{
    actors, check, check_eq, check_throw, get_actor, require_exception_with_text,
};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::asset::asset::{Asset, Price, PriceFeed, Ratio};
use protocol::asset::asset_ops::{AssetCreateOperation, AssetUpdateBitassetOperation};
use protocol::asset::market::{FillOrderOperation, LimitOrderCreateOperation};
use protocol::core::base::TimePointSec;
use protocol::core::block::SignedBlock;
use protocol::core::operations::{Operation, OpWrapper};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::types::config::{COMMITTEE_ACCOUNT, MAX_SHARE_SUPPLY, TEMP_ACCOUNT};
use protocol::types::ids::{AccountId, AssetId, OperationHistoryId};
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{
    borrow, borrow_with_cr, call_order, limit_order, make_bitasset_update_op,
    publish_feed, update_feed_producers, AppFixture,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn ratio(numerator: i32, denominator: i32) -> Ratio {
    Ratio::new(numerator, denominator)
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

/// Start the `account_history` plugin on the fixture's application, as the
/// C++ fixture's application always loads it.
fn start_account_history(app_fixture: &mut AppFixture) {
    let app = &app_fixture.app;
    app.add_available_plugin(Box::new(AccountHistoryPlugin::new(app)));
    app.enable_plugin("account_history").unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        plugin
            .plugin_initialize(&app_core::config_util::OptionsMap::new())
            .unwrap();
        plugin.plugin_startup().unwrap();
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
}

/// Feed one applied block to the `account_history` plugin.
fn apply_block_to_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    block: &SignedBlock,
) {
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        app.with_chain_database_mut(|db| {
            let hist = db.get_last_applied_operations().to_vec();
            plugin.update_account_histories_with(db, block, &hist).unwrap();
        })
        .expect("the application owns a database handle");
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
}

/// `generate_block()` followed by the plugin's applied-block processing.
fn generate_block_with_history(app_fixture: &mut AppFixture) {
    let block = app_fixture.fixture.generate_block();
    apply_block_to_history(&mut app_fixture.fixture, &app_fixture.app, &block);
}

/// `operation::tag<fill_order_operation>::value`.
fn fill_order_op_id() -> i64 {
    Operation::FillOrder(FillOrderOperation::default()).which() as i64
}

/// `history_api::get_account_history_operations(account, fill_order, 0, 0, 100)`.
fn fill_order_histories(app_fixture: &mut AppFixture, account: &str) -> Vec<OperationHistoryObject> {
    app_fixture.with_app(|app| {
        let login = LoginApi::new(app);
        login.login(Some(""), Some("")).unwrap();
        login
            .history()
            .unwrap()
            .get_account_history_operations(
                account,
                fill_order_op_id(),
                OperationHistoryId::default(),
                OperationHistoryId::default(),
                100,
            )
            .unwrap()
    })
}

/// `histories.front().op.get<fill_order_operation>()`.
fn fill_order_of(history: &OperationHistoryObject) -> FillOrderOperation {
    match &history.op {
        Operation::FillOrder(op) => op.clone(),
        other => panic!(
            "expected a fill_order operation, got {}",
            other.variant_name()
        ),
    }
}

/// `create_sell_operation(user, amount, recv)` with the C++ defaults.
fn make_sell_op(user: AccountId, amount: Asset, recv: Asset) -> LimitOrderCreateOperation {
    LimitOrderCreateOperation {
        seller: user,
        amount_to_sell: amount,
        min_to_receive: recv,
        expiration: maximum_time().into(),
        ..LimitOrderCreateOperation::default()
    }
}

/// `create_user_issued_asset_operation(name, issuer, flags, core_exchange_rate,
/// precision, maker_fee_percent, taker_fee_percent)`.
#[allow(clippy::too_many_arguments)]
fn make_uia_op(
    name: &str,
    issuer: AccountId,
    flags: u16,
    core_exchange_rate: Price,
    precision: u8,
    maker_fee_percent: u16,
    taker_fee_percent: u16,
) -> AssetCreateOperation {
    let mut creator = AssetCreateOperation {
        issuer,
        symbol: name.to_string(),
        precision,
        ..AssetCreateOperation::default()
    };
    creator.common_options.core_exchange_rate = core_exchange_rate;
    creator.common_options.max_supply = fc_base::safe::Safe::new(MAX_SHARE_SUPPLY);
    creator.common_options.flags = flags;
    creator.common_options.issuer_permissions = flags;
    creator.common_options.market_fee_percent = maker_fee_percent;
    creator.common_options.extensions.value.taker_fee_percent = Some(taker_fee_percent);
    creator
}

/// The C++ `create_bitasset(..)` of the margin call fee fixture: a bitasset
/// with explicit precision and margin call fee ratio.
fn create_smart_bit(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    precision: u8,
    margin_call_fee_ratio: u16,
) -> AssetId {
    fixture
        .create_bitasset(
            name,
            issuer,
            2 * 100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            precision,
            AssetId::default(),
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            None,
            Some(margin_call_fee_ratio),
        )
        .unwrap()
}

/// Test the effects of different MCFRs on derived prices and ratios.
#[test]
fn mcfr_tests() {
    let mut fixture = fixture_for("mcfr_tests", "margin_call_fee_tests");
    actors!(fixture, charlie);
    let core_id = AssetId::default();

    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let core_asset = fixture.asset(core_id).unwrap().clone();
    let smartbit_market_fee_percent = 2 * 100u16;
    let smartbit2_id = fixture
        .create_bitasset(
            "SMARTBIT2",
            charlie.id,
            smartbit_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    fixture.generate_block();
    let smartbit2 = fixture.asset(smartbit2_id).unwrap().clone();
    check_eq!(smartbit2.precision, 2);

    // Initial price of 1 satoshi SMARTBIT2 for 20 satoshi CORE
    let initial_price = Price::new(smartbit2.amount(1), core_asset.amount(20));

    let mut feed = PriceFeed {
        settlement_price: initial_price,
        maintenance_collateral_ratio: 1750,
        maximum_short_squeeze_ratio: 1500,
        ..PriceFeed::default()
    };

    // MSSR = 150%, MCFR not set: paid price = price / MSSR
    let mcfr: Option<u16> = None;
    let mut expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(feed.max_short_squeeze_price().unwrap(), expected_offer_price);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(
        feed.margin_call_order_price(mcfr).unwrap(),
        expected_offer_price
    );
    let mut expected_margin_call_pays_ratio = ratio(1, 1);
    check_eq!(
        feed.margin_call_pays_ratio(mcfr),
        expected_margin_call_pays_ratio
    );

    // MSSR = 150%, MCFR = 0
    let mcfr: Option<u16> = Some(0);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(feed.max_short_squeeze_price().unwrap(), expected_offer_price);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(
        feed.margin_call_order_price(mcfr).unwrap(),
        expected_offer_price
    );
    expected_margin_call_pays_ratio = ratio(1, 1);
    check_eq!(
        feed.margin_call_pays_ratio(mcfr),
        expected_margin_call_pays_ratio
    );

    // MSSR = 150%, MCFR = 5%
    let mcfr: Option<u16> = Some(50);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(feed.max_short_squeeze_price().unwrap(), expected_offer_price);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(29));
    check_eq!(
        feed.margin_call_order_price(mcfr).unwrap(),
        expected_offer_price
    );
    expected_margin_call_pays_ratio = ratio(29, 30);
    check_eq!(
        feed.margin_call_pays_ratio(mcfr),
        expected_margin_call_pays_ratio
    );

    // MSSR = 150%, MCFR = 30%
    let mcfr: Option<u16> = Some(300);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(feed.max_short_squeeze_price().unwrap(), expected_offer_price);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(24));
    check_eq!(
        feed.margin_call_order_price(mcfr).unwrap(),
        expected_offer_price
    );
    expected_margin_call_pays_ratio = ratio(4, 5);
    check_eq!(
        feed.margin_call_pays_ratio(mcfr),
        expected_margin_call_pays_ratio
    );

    // MSSR = 150%, MCFR = 60%: (MSSR - MCFR) has a floor of 1
    let mcfr: Option<u16> = Some(600);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(30));
    check_eq!(feed.max_short_squeeze_price().unwrap(), expected_offer_price);
    expected_offer_price = Price::new(smartbit2.amount(1), core_asset.amount(20));
    check_eq!(
        feed.margin_call_order_price(mcfr).unwrap(),
        expected_offer_price
    );
    expected_margin_call_pays_ratio = ratio(2, 3);
    check_eq!(
        feed.margin_call_pays_ratio(mcfr),
        expected_margin_call_pays_ratio
    );

    let _ = &mut feed;
}

/// A complete fill of a call order as a maker after the hardfork: the call is
/// charged the margin call fee and the limit order is the taker.
#[test]
fn complete_fill_of_call_order_as_maker() {
    let mut app_fixture = AppFixture::for_test(
        "complete_fill_of_call_order_as_maker",
        "margin_call_fee_tests",
    );
    start_account_history(&mut app_fixture);
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let smartbit_market_fee_percent = 2 * 100u16;
        let smartbit_margin_call_fee_ratio = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            smartbit_margin_call_fee_ratio,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let alice_initial_core = core(core_unit * 5_000_000);
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core = core(
            2 * (&bob_initial_smart * &initial_feed_price).amount.get(),
        );
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        // Bob borrows a small amount of SMARTBIT.
        let bob_call = borrow(
            fixture,
            bob.id,
            bob_initial_smart,
            bob_initial_core,
        )
        .unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        // Drop the CR to 1.7x with a new feed price.
        let intermediate_feed_price = &bob_initial_cr.invert() * &ratio(17, 10);
        check!(intermediate_feed_price < initial_feed_price);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);

        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        check_eq!(call_order(fixture, bob_call_id).unwrap().debt, bob_initial_smart.amount.get());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
        );
        check_eq!(fixture.get_balance(bob.id, smartbit_id), bob_initial_smart.amount.get());
        check_eq!(fixture.get_balance(bob.id, core_id), 0);

        // Alice obtains her SMARTBIT from Bob and places a large sell order.
        fixture.transfer(bob.id, alice.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, smartbit_id),
            bob_initial_smart.amount.get()
        );

        let alice_order_price_implied = &intermediate_feed_price * &ratio(11, 10);
        let alice_debt_to_sell = smartbit.amount(fixture.get_balance(alice.id, smartbit_id));
        let alice_collateral_to_buy = alice_debt_to_sell
            .multiply_and_round_up(&alice_order_price_implied)
            .unwrap();
        let alice_sell_op = make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        fixture.trx_clear();
        fixture
            .trx
            .operations
            .push(Operation::LimitOrderCreate(alice_sell_op));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        let ratio_numerator =
            current_feed.maximum_short_squeeze_ratio - smartbit_margin_call_fee_ratio;
        check_eq!(ratio_numerator, 1450);
        let expected_match_price = &intermediate_feed_price * &ratio(1000, ratio_numerator as i32);
        check_eq!(expected_match_price.base.amount.get(), 17);
        check_eq!(expected_match_price.quote.amount.get(), 580);

        let expected_payment_to_alice_core = core(68_235_295);
        let expected_payment_from_bob_core = core(70_588_236);
        let expected_margin_call_fee =
            expected_payment_from_bob_core - expected_payment_to_alice_core;

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, core_id),
            alice_initial_core.amount.get() + expected_payment_to_alice_core.amount.get()
        );
        check!(limit_order(fixture, alice_order_id).is_none());
        check!(call_order(fixture, bob_call_id).is_none());
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(bob.id, core_id),
            bob_initial_core.amount.get() - expected_payment_from_bob_core.amount.get()
        );
        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    // Alice's fill order has zero fee and the expected fill price.
    let histories = fill_order_histories(&mut app_fixture, "alice");
    check_eq!(histories.len(), 1usize);
    let alice_fill_op = fill_order_of(&histories[0]);
    check!(alice_fill_op.fee == Asset::default());
    let expected_match_price = {
        let fixture = &app_fixture.fixture;
        let bitusd = fixture.get_asset("SMARTBIT").unwrap();
        let feed = bitasset_data(fixture, bitusd).current_feed;
        &feed.settlement_price * &ratio(1000, 1450)
    };
    check_eq!(alice_fill_op.fill_price.invert(), expected_match_price);

    // Bob's fill order carries the margin call fee.
    let histories = fill_order_histories(&mut app_fixture, "bob");
    check_eq!(histories.len(), 1usize);
    let bob_fill_op = fill_order_of(&histories[0]);
    check_eq!(bob_fill_op.fee, core(2_352_941));
    check_eq!(bob_fill_op.fill_price.invert(), expected_match_price);
}

/// The C++ `prevention_before_hardfork_test`: creating and updating a bitasset
/// with a MCFR before the hardfork fails, and succeeds after.
#[test]
fn prevention_before_hardfork_test() {
    let mut fixture = fixture_for("prevention_before_hardfork_test", "margin_call_fee_tests");

    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, assetowner);

    let core_id = AssetId::default();
    let initial_balance_core = 10_000_000i64;
    fixture.fund(assetowner.id, core(initial_balance_core)).unwrap();

    check!(fixture.head_block_time() < hardfork_core_bsip_87_74_collatfee_time());

    let market_fee_percent = 2 * 100u16;
    let icr_opt: Option<u16> = None;
    let mcfr_5 = 50u16;
    let mut mcfr_opt: Option<u16> = Some(mcfr_5);

    // 1. Fails to create the smart coin with a MCFR
    {
        let create_op = fixture.make_bitasset(
            "USDBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_opt,
        );
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetCreate(create_op));
        require_exception_with_text!(
            fixture.push_transaction(),
            "cannot be set before Hardfork BSIP74"
        );
    }

    // 2. Fails to create it in a proposal
    {
        let create_op = fixture.make_bitasset(
            "USDBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_opt,
        );
        let mut cop = ProposalCreateOperation {
            fee_paying_account: TEMP_ACCOUNT,
            review_period_seconds: Some(86400),
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 86400 + 3600,
            ),
            ..ProposalCreateOperation::default()
        };
        cop.proposed_ops.push(OpWrapper {
            op: Operation::AssetCreate(create_op),
        });
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::ProposalCreate(cop));
        require_exception_with_text!(
            fixture.push_transaction(),
            "cannot be set before Hardfork BSIP74"
        );
    }

    // 3. Succeeds to create it without a MCFR
    let mcfr_null_opt: Option<u16> = None;
    {
        let create_op = fixture.make_bitasset(
            "USDBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_null_opt,
        );
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetCreate(create_op));
        fixture.push_transaction().unwrap();
    }
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio
            .is_none()
    );

    // 4. Fails to update the smart coin with a MCFR
    let mcfr_3 = 30u16;
    let mut uop = make_bitasset_update_op(&fixture, bitusd_id, |options| {
        options.extensions.value.margin_call_fee_ratio = Some(mcfr_3);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop.clone()));
    fixture.set_fees();
    require_exception_with_text!(
        fixture.push_transaction(),
        "cannot be set before Hardfork BSIP74"
    );
    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio
            .is_none()
    );

    // 5. Fails to update it with a MCFR in a proposal
    {
        let mut cop = ProposalCreateOperation {
            fee_paying_account: TEMP_ACCOUNT,
            review_period_seconds: Some(86400),
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 86400 + 3600,
            ),
            ..ProposalCreateOperation::default()
        };
        cop.proposed_ops.push(OpWrapper {
            op: Operation::AssetUpdateBitasset(uop),
        });
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::ProposalCreate(cop));
        require_exception_with_text!(
            fixture.push_transaction(),
            "cannot be set before Hardfork BSIP74"
        );
        check!(
            bitasset_data(&fixture, bitusd_id)
                .options
                .extensions
                .value
                .margin_call_fee_ratio
                .is_none()
        );
    }

    // 6. Activate HARDFORK_CORE_BSIP74_TIME
    check!(fixture.head_block_time() < hardfork_core_bsip_87_74_collatfee_time());
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    // 7. Succeeds to create CNYBIT with a MCFR
    {
        mcfr_opt = Some(mcfr_3);
        let create_op = fixture.make_bitasset(
            "CNYBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_opt,
        );
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetCreate(create_op));
        fixture.push_transaction().unwrap();
    }
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitcny_id = fixture.get_asset("CNYBIT").unwrap();
    check_eq!(
        bitasset_data(&fixture, bitcny_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio,
        Some(mcfr_3)
    );

    // 8. Succeeds to create RUBBIT with a MCFR in a proposal
    let mcfr_1 = 10u16;
    let bitrub_id = {
        mcfr_opt = Some(mcfr_1);
        let create_op = fixture.make_bitasset(
            "RUBBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_opt,
        );
        push_and_approve_proposal(&mut fixture, Operation::AssetCreate(create_op), assetowner.id);
        fixture.get_asset("RUBBIT").unwrap()
    };
    check_eq!(
        bitasset_data(&fixture, bitrub_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio,
        Some(mcfr_1)
    );

    // 9. Succeeds to update CNYBIT with a MCFR
    uop = make_bitasset_update_op(&fixture, bitcny_id, |options| {
        options.extensions.value.margin_call_fee_ratio = Some(mcfr_5);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    check_eq!(
        bitasset_data(&fixture, bitcny_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio,
        Some(mcfr_5)
    );

    // 10. Succeeds to update RUBBIT with a MCFR in a proposal
    {
        let uop = make_bitasset_update_op(&fixture, bitrub_id, |options| {
            options.extensions.value.margin_call_fee_ratio = Some(mcfr_5);
        });
        push_and_approve_proposal(&mut fixture, Operation::AssetUpdateBitasset(uop), assetowner.id);
    }
    check_eq!(
        bitasset_data(&fixture, bitrub_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio,
        Some(mcfr_5)
    );

    // 11. Succeeds to create YENBIT without a MCFR
    {
        let create_op = fixture.make_bitasset(
            "YENBIT",
            assetowner.id,
            market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            core_id,
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            icr_opt,
            mcfr_null_opt,
        );
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetCreate(create_op));
        fixture.push_transaction().unwrap();
    }
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();
    let bityen_id = fixture.get_asset("YENBIT").unwrap();
    check!(
        bitasset_data(&fixture, bityen_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio
            .is_none()
    );

    // 12. Succeeds to update RUBBIT without a MCFR in a proposal
    {
        let uop = make_bitasset_update_op(&fixture, bitrub_id, |options| {
            options.extensions.value.margin_call_fee_ratio = mcfr_null_opt;
        });
        push_and_approve_proposal(&mut fixture, Operation::AssetUpdateBitasset(uop), assetowner.id);
    }
    check!(
        bitasset_data(&fixture, bitrub_id)
            .options
            .extensions
            .value
            .margin_call_fee_ratio
            .is_none()
    );
}

/// Push a proposal, approve it with `approver`, and advance to its expiration
/// so that the proposed operation runs.
fn push_and_approve_proposal(
    fixture: &mut DatabaseFixture,
    op: Operation,
    approver: AccountId,
) {
    let mut cop = ProposalCreateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        review_period_seconds: Some(86400),
        expiration_time: TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + 86400 + 3600,
        ),
        ..ProposalCreateOperation::default()
    };
    cop.proposed_ops.push(OpWrapper { op });
    let expiration = cop.expiration_time;
    fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
    let processed = fixture
        .push_transaction()
        .unwrap_or_else(|error| panic!("proposal create: {error}"));
    let pid = protocol::types::ids::ProposalId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(
            processed.operation_results[0].clone(),
        )
        .unwrap(),
    )
    .unwrap();
    fixture.trx_clear();

    let mut pup = ProposalUpdateOperation {
        fee_paying_account: approver,
        proposal: pid,
        ..ProposalUpdateOperation::default()
    };
    pup.active_approvals_to_add.insert(approver);
    fixture.trx.operations = vec![Operation::ProposalUpdate(pup)];
    fixture.set_expiration();
    fixture
        .push_transaction()
        .unwrap_or_else(|error| panic!("proposal update: {error}"));
    fixture.trx_clear();

    fixture
        .generate_blocks_until(expiration, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
}

/// The single fill_order history entry of `account`.
fn single_fill_order(app_fixture: &mut AppFixture, account: &str) -> FillOrderOperation {
    let histories = fill_order_histories(app_fixture, account);
    check_eq!(histories.len(), 1usize);
    fill_order_of(&histories[0])
}

/// The C++ `complete_fill_of_call_order_as_maker_2`: a limit order at exactly
/// the margin call price does not match, one just above it does.
#[test]
fn complete_fill_of_call_order_as_maker_2() {
    let mut app_fixture =
        AppFixture::for_test("complete_fill_of_call_order_as_maker_2", "margin_call_fee_tests");
    start_account_history(&mut app_fixture);
    let mut expected_match_price;
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob, charlie);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let smartbit_margin_call_fee_ratio = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            smartbit_margin_call_fee_ratio,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let alice_initial_core = core(core_unit * 5_000_000);
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core =
            core(2 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let charlie_initial_smart = smartbit.amount(200 * smartbit_unit);
        let charlie_initial_core =
            core(3 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(charlie.id, charlie_initial_core).unwrap();
        check_eq!(fixture.get_balance(charlie.id, core_id), 120_000_000);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        let bob_call = borrow(fixture, bob.id, bob_initial_smart, bob_initial_core).unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        let intermediate_feed_price = &bob_initial_cr.invert() * &ratio(17, 10);
        check!(intermediate_feed_price < initial_feed_price);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);

        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        // Charlie borrows SMARTBIT into a call order.
        let charlie_call =
            borrow(fixture, charlie.id, charlie_initial_smart, charlie_initial_core).unwrap();
        let charlie_call_id = charlie_call.get_id();
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let charlie_initial_cr = call_order(fixture, charlie_call_id).unwrap().collateralization();
        check_eq!(charlie_initial_cr.base.amount.get(), 120_000_000);
        check_eq!(charlie_initial_cr.quote.amount.get(), 2_000_000);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);
        check_eq!(
            fixture.get_balance(charlie.id, smartbit_id),
            charlie_initial_smart.amount.get()
        );

        let ratio_numerator =
            current_feed.maximum_short_squeeze_ratio - smartbit_margin_call_fee_ratio;
        check_eq!(ratio_numerator, 1450);
        expected_match_price = &intermediate_feed_price * &ratio(1000, ratio_numerator as i32);
        check_eq!(expected_match_price.base.amount.get(), 17);
        check_eq!(expected_match_price.quote.amount.get(), 580);

        // Charlie's order is exactly at the edge, and due to rounding it ends
        // up slightly below the match price, so it does not match.
        let charlie_order_price = Price::new(smartbit.amount(17), core_asset.amount(580));
        check_eq!(charlie_order_price, expected_match_price);
        let charlie_debt_to_sell =
            smartbit.amount(fixture.get_balance(charlie.id, smartbit_id));
        let charlie_collateral_to_buy = charlie_debt_to_sell
            .multiply_and_round_up(&charlie_order_price)
            .unwrap();
        let charlie_sell_op =
            make_sell_op(charlie.id, charlie_debt_to_sell, charlie_collateral_to_buy);
        check!(charlie_sell_op.get_price().unwrap() < expected_match_price);
        fixture.trx_clear();
        fixture
            .trx
            .operations
            .push(Operation::LimitOrderCreate(charlie_sell_op));
        let processed = fixture.push_transaction().unwrap();
        let charlie_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        check!(limit_order(fixture, charlie_order_id).is_some());
        let charlie_limit_order = limit_order(fixture, charlie_order_id).unwrap();
        check_eq!(charlie_limit_order.amount_for_sale(), charlie_debt_to_sell);
        check_eq!(charlie_limit_order.amount_to_receive(), charlie_collateral_to_buy);
        check!(call_order(fixture, bob_call_id).is_some());
        check_eq!(call_order(fixture, bob_call_id).unwrap().debt, bob_initial_smart.amount.get());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
        );

        // Alice's order is just above the match price, so it matches.
        fixture.transfer(bob.id, alice.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, smartbit_id),
            bob_initial_smart.amount.get()
        );

        let alice_order_price_implied = &intermediate_feed_price * &ratio(11, 10);
        let alice_order_price = Price::new(smartbit.amount(17 + 1), core_asset.amount(580));
        check!(alice_order_price > expected_match_price);

        let alice_debt_to_sell = smartbit.amount(fixture.get_balance(alice.id, smartbit_id));
        let alice_collateral_to_buy = alice_debt_to_sell
            .multiply_and_round_up(&alice_order_price_implied)
            .unwrap();
        let alice_sell_op = make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::LimitOrderCreate(alice_sell_op));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        let expected_payment_to_alice_core = core(68_235_295);
        let expected_payment_from_bob_core = core(70_588_236);
        let expected_margin_call_fee =
            expected_payment_from_bob_core - expected_payment_to_alice_core;

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, core_id),
            alice_initial_core.amount.get() + expected_payment_to_alice_core.amount.get()
        );
        check!(limit_order(fixture, alice_order_id).is_none());
        check!(call_order(fixture, bob_call_id).is_none());
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(bob.id, core_id),
            bob_initial_core.amount.get() - expected_payment_from_bob_core.amount.get()
        );
        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    let alice_fill_op = single_fill_order(&mut app_fixture, "alice");
    check!(alice_fill_op.fee == Asset::default());
    check_eq!(alice_fill_op.fill_price.invert(), expected_match_price);
    let bob_fill_op = single_fill_order(&mut app_fixture, "bob");
    check_eq!(bob_fill_op.fee, core(2_352_941));
    check_eq!(bob_fill_op.fill_price.invert(), expected_match_price);
}

/// The C++ `target_cr_partial_fill_of_call_order_as_maker`: the call order's
/// target collateral ratio only sells enough collateral to stay at the TCR.
#[test]
fn target_cr_partial_fill_of_call_order_as_maker() {
    let mut app_fixture = AppFixture::for_test(
        "target_cr_partial_fill_of_call_order_as_maker",
        "margin_call_fee_tests",
    );
    start_account_history(&mut app_fixture);
    let mut expected_match_price;
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let smartbit_margin_call_fee_ratio = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            smartbit_margin_call_fee_ratio,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let alice_initial_core = core(core_unit * 5_000_000);
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core =
            core(2 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        let tcr = 2200u16;
        let bob_call =
            borrow_with_cr(fixture, bob.id, bob_initial_smart, bob_initial_core, tcr).unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        let intermediate_feed_price = &bob_initial_cr.invert() * &ratio(17, 10);
        check!(intermediate_feed_price < initial_feed_price);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);

        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        check_eq!(call_order(fixture, bob_call_id).unwrap().debt, bob_initial_smart.amount.get());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
        );
        check_eq!(fixture.get_balance(bob.id, smartbit_id), bob_initial_smart.amount.get());
        check_eq!(fixture.get_balance(bob.id, core_id), 0);

        fixture.transfer(bob.id, alice.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, smartbit_id),
            bob_initial_smart.amount.get()
        );

        let alice_order_price_implied = &intermediate_feed_price * &ratio(11, 10);
        let alice_debt_to_sell = smartbit.amount(fixture.get_balance(alice.id, smartbit_id));
        let alice_collateral_to_buy = alice_debt_to_sell
            .multiply_and_round_up(&alice_order_price_implied)
            .unwrap();
        let alice_sell_op = make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::LimitOrderCreate(alice_sell_op.clone()));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        let ratio_numerator =
            current_feed.maximum_short_squeeze_ratio - smartbit_margin_call_fee_ratio;
        check_eq!(ratio_numerator, 1450);
        expected_match_price = &intermediate_feed_price * &ratio(1000, ratio_numerator as i32);
        check_eq!(expected_match_price.base.amount.get(), 17);
        check_eq!(expected_match_price.quote.amount.get(), 580);

        // The BSIP38 partial fill of the maker call.
        let expected_max_debt_to_cover = smartbit.amount(1_428_572);
        let expected_payment_to_alice_core = core(48_739_516);
        let expected_payment_from_bob_core = core(50_420_189);
        let expected_margin_call_fee =
            expected_payment_from_bob_core - expected_payment_to_alice_core;

        check_eq!(
            fixture.get_balance(alice.id, core_id),
            alice_initial_core.amount.get() + expected_payment_to_alice_core.amount.get()
        );
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);

        // Alice's limit order is open because of its partial filling
        let alice_limit_order = limit_order(fixture, alice_order_id).unwrap();
        let expected_alice_remaining_smart_for_sale =
            alice_debt_to_sell - expected_max_debt_to_cover;
        check_eq!(
            alice_limit_order.amount_for_sale().amount.get(),
            expected_alice_remaining_smart_for_sale.amount.get()
        );
        check_eq!(alice_limit_order.sell_price, alice_sell_op.get_price().unwrap());

        // Bob's debt position is open because of its partial filling
        check!(call_order(fixture, bob_call_id).is_some());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().debt,
            bob_initial_smart.amount.get() - expected_max_debt_to_cover.amount.get()
        );
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
                - expected_payment_to_alice_core.amount.get()
                - expected_margin_call_fee.amount.get()
        );
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);

        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    let alice_fill_op = single_fill_order(&mut app_fixture, "alice");
    check!(alice_fill_op.fee == Asset::default());
    check_eq!(alice_fill_op.fill_price.invert(), expected_match_price);
    let bob_fill_op = single_fill_order(&mut app_fixture, "bob");
    check_eq!(bob_fill_op.fee, core(1_680_673));
    check_eq!(bob_fill_op.fill_price.invert(), expected_match_price);
}

/// The C++ `complete_fill_of_call_order_as_taker`: the call order is the
/// taker against a maker limit order, and pays the margin call fee.
#[test]
fn complete_fill_of_call_order_as_taker() {
    let mut app_fixture =
        AppFixture::for_test("complete_fill_of_call_order_as_taker", "margin_call_fee_tests");
    start_account_history(&mut app_fixture);
    let expected_taker_match_price;
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob, charlie);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let smartbit_margin_call_fee_ratio = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            smartbit_margin_call_fee_ratio,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let alice_initial_smart = smartbit.amount(500 * smartbit_unit);
        let alice_initial_core =
            core(4 * (&alice_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core =
            core(2 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let expected_bob_initial_cr =
            Price::new(core_asset.amount(2 * 20), smartbit.amount(1));
        let intermediate_feed_price =
            &expected_bob_initial_cr.invert() * &ratio(17, 10);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);
        check!(intermediate_feed_price < initial_feed_price);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        // Alice borrows into a call order, then offers her SMARTBIT.
        let alice_call = borrow(fixture, alice.id, alice_initial_smart, alice_initial_core).unwrap();
        let alice_call_id = alice_call.get_id();
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 500 * smartbit_unit);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        let alice_order_price_implied = &intermediate_feed_price * &ratio(11, 10);
        check_eq!(alice_order_price_implied.base.amount.get(), 187);
        check_eq!(alice_order_price_implied.quote.amount.get(), 4000);

        let alice_debt_to_sell = smartbit.amount(fixture.get_balance(alice.id, smartbit_id));
        let alice_collateral_to_buy = alice_debt_to_sell
            .multiply_and_round_up(&alice_order_price_implied)
            .unwrap();
        let alice_sell_op = make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        expected_taker_match_price = alice_sell_op.get_price().unwrap();
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::LimitOrderCreate(alice_sell_op.clone()));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);

        // Bob borrows a small amount.
        let bob_initial_debt_smart = bob_initial_smart;
        let bob_initial_debt_collateral = bob_initial_core;
        let bob_call = borrow(
            fixture,
            bob.id,
            bob_initial_debt_smart,
            bob_initial_debt_collateral,
        )
        .unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr, expected_bob_initial_cr);
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        // Alice's balances and call order did not change.
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);
        let alice_initial_cr = call_order(fixture, alice_call_id).unwrap().collateralization();
        check_eq!(alice_initial_cr.base.amount.get(), 400_000_000);
        check_eq!(alice_initial_cr.quote.amount.get(), 5_000_000);

        // Bob transfers his SMARTBIT to Charlie to clarify the accounting.
        fixture.transfer(bob.id, charlie.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);

        // The feed drops: Bob's call is margin called and matched with
        // Alice's limit order.
        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        let expected_margin_call_from_bob_debt_core = core(42_780_749);
        let expected_margin_call_fee_from_bob_debt_core = core(1_475_199);
        let expected_return_from_bob_debt_core = bob_initial_core
            - expected_margin_call_from_bob_debt_core
            - expected_margin_call_fee_from_bob_debt_core;

        check!(call_order(fixture, bob_call_id).is_none());
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(bob.id, core_id),
            expected_return_from_bob_debt_core.amount.get()
        );
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, core_id),
            expected_margin_call_from_bob_debt_core.amount.get()
        );

        check!(call_order(fixture, alice_call_id).is_some());
        let alice_cr_now = call_order(fixture, alice_call_id).unwrap().collateralization();
        check_eq!(alice_cr_now.base.amount.get(), 400_000_000);
        check_eq!(alice_cr_now.quote.amount.get(), 5_000_000);

        let alice_limit_order = limit_order(fixture, alice_order_id).unwrap();
        let expected_alice_remaining_smart_for_sale = alice_debt_to_sell - bob_initial_debt_smart;
        let expected_alice_remaining_core_to_receive =
            alice_collateral_to_buy - expected_margin_call_from_bob_debt_core;
        check_eq!(alice_limit_order.amount_for_sale(), expected_alice_remaining_smart_for_sale);
        check_eq!(
            alice_limit_order.amount_to_receive(),
            expected_alice_remaining_core_to_receive
        );

        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee_from_bob_debt_core.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    let alice_fill_op = single_fill_order(&mut app_fixture, "alice");
    check!(alice_fill_op.fee == Asset::default());
    check_eq!(alice_fill_op.fill_price, expected_taker_match_price);
    let bob_fill_op = single_fill_order(&mut app_fixture, "bob");
    check_eq!(bob_fill_op.fee, core(1_475_199));
    check_eq!(bob_fill_op.fill_price, expected_taker_match_price);
}

/// The C++ `target_cr_partial_fill_of_call_order_as_taker`: a taker call order
/// with a TCR is only partially filled.
#[test]
fn target_cr_partial_fill_of_call_order_as_taker() {
    let mut app_fixture = AppFixture::for_test(
        "target_cr_partial_fill_of_call_order_as_taker",
        "margin_call_fee_tests",
    );
    start_account_history(&mut app_fixture);
    let expected_taker_match_price;
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob, charlie);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let smartbit_margin_call_fee_ratio = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            smartbit_margin_call_fee_ratio,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let alice_initial_smart = smartbit.amount(500 * smartbit_unit);
        let alice_initial_core =
            core(4 * (&alice_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core =
            core(2 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let expected_bob_initial_cr = Price::new(core_asset.amount(2 * 20), smartbit.amount(1));
        let intermediate_feed_price = &expected_bob_initial_cr.invert() * &ratio(17, 10);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);
        check!(intermediate_feed_price < initial_feed_price);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        // Alice borrows and offers her SMARTBIT.
        borrow(fixture, alice.id, alice_initial_smart, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 500 * smartbit_unit);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        let alice_order_price_implied = &intermediate_feed_price * &ratio(11, 10);
        check_eq!(alice_order_price_implied.base.amount.get(), 187);
        check_eq!(alice_order_price_implied.quote.amount.get(), 4000);

        let alice_debt_to_sell = smartbit.amount(fixture.get_balance(alice.id, smartbit_id));
        let alice_collateral_to_buy = alice_debt_to_sell
            .multiply_and_round_up(&alice_order_price_implied)
            .unwrap();
        let alice_sell_op = make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        expected_taker_match_price = alice_sell_op.get_price().unwrap();
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::LimitOrderCreate(alice_sell_op.clone()));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);

        // Bob borrows with a target collateral ratio.
        let tcr = 2200u16;
        let bob_call =
            borrow_with_cr(fixture, bob.id, bob_initial_smart, bob_initial_core, tcr).unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        fixture.transfer(bob.id, charlie.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);

        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        let expected_max_debt_to_cover = smartbit.amount(793_928);
        let expected_payment_to_alice_core = core(16_982_418);
        let expected_payment_from_bob_core = core(17_568_018);
        let expected_margin_call_fee =
            expected_payment_from_bob_core - expected_payment_to_alice_core;

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), expected_payment_to_alice_core.amount.get());

        let alice_limit_order = limit_order(fixture, alice_order_id).unwrap();
        let expected_alice_remaining_smart_for_sale =
            alice_debt_to_sell - expected_max_debt_to_cover;
        check_eq!(
            alice_limit_order.amount_for_sale().amount.get(),
            expected_alice_remaining_smart_for_sale.amount.get()
        );
        check_eq!(alice_limit_order.sell_price, alice_sell_op.get_price().unwrap());

        check!(call_order(fixture, bob_call_id).is_some());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().debt,
            bob_initial_smart.amount.get() - expected_max_debt_to_cover.amount.get()
        );
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
                - expected_payment_to_alice_core.amount.get()
                - expected_margin_call_fee.amount.get()
        );
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);

        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    let alice_fill_op = single_fill_order(&mut app_fixture, "alice");
    check!(alice_fill_op.fee == Asset::default());
    check_eq!(alice_fill_op.fill_price, expected_taker_match_price);
    let bob_fill_op = single_fill_order(&mut app_fixture, "bob");
    check_eq!(bob_fill_op.fee, core(585_600));
    check_eq!(bob_fill_op.fill_price, expected_taker_match_price);
}

/// The C++ `mcfr_reduction_triggers_matching_of_margin_call_order`: lowering
/// the MCFR moves the margin call order price and makes a previously
/// unmatchable limit order match.
#[test]
fn mcfr_reduction_triggers_matching_of_margin_call_order() {
    let mut app_fixture = AppFixture::for_test(
        "mcfr_reduction_triggers_matching_of_margin_call_order",
        "margin_call_fee_tests",
    );
    start_account_history(&mut app_fixture);
    let expected_taker_match_price;
    {
        let mut fixture = &mut app_fixture.fixture;
        fixture
            .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        fixture.set_expiration();
        fixture.trx_clear();
        fixture.set_expiration();

        actors!(fixture, alice, bob, charlie);
        actors!(fixture, smartissuer, feedproducer);

        let core_id = AssetId::default();
        let core_asset = fixture.asset(core_id).unwrap().clone();
        let core_unit = Asset::scaled_precision(core_asset.precision).unwrap().get();

        let smartbit_unit = 10000i64;
        let initial_mcfr = 400u16;
        let final_mcfr = 50u16;
        let smartbit_id = create_smart_bit(
            fixture,
            "SMARTBIT",
            smartissuer.id,
            4,
            initial_mcfr,
        );
        fixture.generate_block();
        update_feed_producers(fixture, smartbit_id, &[feedproducer.id]);

        let smartbit = fixture.asset(smartbit_id).unwrap().clone();
        let initial_feed_price = Price::new(smartbit.amount(1), core_asset.amount(20));
        let alice_initial_smart = smartbit.amount(500 * smartbit_unit);
        let alice_initial_core =
            core(4 * (&alice_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(alice.id, alice_initial_core).unwrap();
        check_eq!(fixture.get_balance(alice.id, core_id), alice_initial_core.amount.get());

        let bob_initial_smart = smartbit.amount(200 * smartbit_unit);
        let bob_initial_core =
            core(2 * (&bob_initial_smart * &initial_feed_price).amount.get());
        fixture.fund(bob.id, bob_initial_core).unwrap();
        check_eq!(fixture.get_balance(bob.id, core_id), 80_000_000);

        let expected_bob_initial_cr = Price::new(core_asset.amount(2 * 20), smartbit.amount(1));
        let intermediate_feed_price = &expected_bob_initial_cr.invert() * &ratio(17, 10);
        check_eq!(intermediate_feed_price.base.amount.get(), 17);
        check_eq!(intermediate_feed_price.quote.amount.get(), 400);
        check!(intermediate_feed_price < initial_feed_price);

        let mssr = 1500u16;
        let initial_ratio_numerator = mssr - initial_mcfr;
        check_eq!(initial_ratio_numerator, 1100);
        let planned_initial_mcop =
            &intermediate_feed_price * &ratio(1000, initial_ratio_numerator as i32);
        check_eq!(planned_initial_mcop.base.amount.get(), 17);
        check_eq!(planned_initial_mcop.quote.amount.get(), 440);

        let final_ratio_numerator = mssr - final_mcfr;
        check_eq!(final_ratio_numerator, 1450);
        let planned_final_mcop =
            &intermediate_feed_price * &ratio(1000, final_ratio_numerator as i32);
        check_eq!(planned_final_mcop.base.amount.get(), 17);
        check_eq!(planned_final_mcop.quote.amount.get(), 580);

        let mut current_feed = PriceFeed {
            settlement_price: initial_feed_price,
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: mssr,
            ..PriceFeed::default()
        };
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );

        // Alice borrows and offers her SMARTBIT at 1/30, between the two MCOPs.
        let alice_call = borrow(fixture, alice.id, alice_initial_smart, alice_initial_core).unwrap();
        let alice_call_id = alice_call.get_id();
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 500 * smartbit_unit);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());

        let alice_debt_to_sell = smartbit.amount(500 * smartbit_unit);
        let alice_collateral_to_buy = core(1500 * core_unit);
        let alice_sell_op =
            make_sell_op(alice.id, alice_debt_to_sell, alice_collateral_to_buy);
        expected_taker_match_price = alice_sell_op.get_price().unwrap();
        let alice_order_price_implied = Price::new(smartbit.amount(1), core_asset.amount(30));
        check_eq!(alice_sell_op.get_price().unwrap(), alice_order_price_implied);
        check!(alice_sell_op.get_price().unwrap() < planned_initial_mcop);
        check!(alice_sell_op.get_price().unwrap() > planned_final_mcop);
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::LimitOrderCreate(alice_sell_op.clone()));
        fixture.sign(&alice.private_key);
        let processed = fixture.push_transaction().unwrap();
        let alice_order_id = parity_vectors::database_fixture::object_id_from_result(processed.operation_results[0].clone()).unwrap();
        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);

        let bob_initial_debt_smart = bob_initial_smart;
        let bob_initial_debt_collateral = bob_initial_core;
        let bob_call = borrow(
            fixture,
            bob.id,
            bob_initial_debt_smart,
            bob_initial_debt_collateral,
        )
        .unwrap();
        let bob_call_id = bob_call.get_id();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        let bob_initial_cr = call_order(fixture, bob_call_id).unwrap().collateralization();
        check_eq!(bob_initial_cr, expected_bob_initial_cr);
        check_eq!(bob_initial_cr.base.amount.get(), 80_000_000);
        check_eq!(bob_initial_cr.quote.amount.get(), 2_000_000);

        check_eq!(fixture.get_balance(alice.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(alice.id, core_id), 0);
        let alice_cr = call_order(fixture, alice_call_id).unwrap().collateralization();
        check_eq!(alice_cr.base.amount.get(), 400_000_000);
        check_eq!(alice_cr.quote.amount.get(), 5_000_000);

        fixture.transfer(bob.id, charlie.id, bob_initial_smart).unwrap();
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);

        // The feed drops: the margin call is in territory, but its price is
        // below Alice's offer, so nothing matches.
        current_feed.settlement_price = intermediate_feed_price;
        publish_feed(fixture, smartbit_id, feedproducer.id, &current_feed, None);
        check_eq!(
            bitasset_data(fixture, smartbit_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check!(!bitasset_data(fixture, smartbit_id).is_globally_settled());
        check_eq!(
            bitasset_data(fixture, smartbit_id)
                .current_feed
                .margin_call_order_price(Some(initial_mcfr))
                .unwrap(),
            planned_initial_mcop
        );
        check!(limit_order(fixture, alice_order_id).is_some());
        check_eq!(
            limit_order(fixture, alice_order_id).unwrap().amount_for_sale().amount.get(),
            alice_debt_to_sell.amount.get()
        );
        check!(call_order(fixture, bob_call_id).is_some());
        check_eq!(call_order(fixture, bob_call_id).unwrap().debt, bob_initial_smart.amount.get());
        check_eq!(
            call_order(fixture, bob_call_id).unwrap().collateral,
            bob_initial_core.amount.get()
        );
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(fixture.get_balance(bob.id, core_id), 0);

        // Reduce the MCFR: the margin call order price moves up to Alice's
        // offer and the margin call is matched.
        let uop = make_bitasset_update_op(fixture, smartbit_id, |options| {
            options.extensions.value.margin_call_fee_ratio = Some(final_mcfr);
        });
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
        fixture.set_fees();
        fixture.sign(&smartissuer.private_key);
        fixture.push_transaction().unwrap();
        check_eq!(
            bitasset_data(fixture, smartbit_id)
                .options
                .extensions
                .value
                .margin_call_fee_ratio,
            Some(final_mcfr)
        );
        check_eq!(
            bitasset_data(fixture, smartbit_id)
                .current_feed
                .margin_call_order_price(Some(final_mcfr))
                .unwrap(),
            planned_final_mcop
        );

        let expected_margin_call_from_bob_debt_core = core(60_000_000);
        let expected_margin_call_fee_from_bob_debt_core = core(2_068_966);
        let expected_return_from_bob_debt_core = bob_initial_core
            - expected_margin_call_from_bob_debt_core
            - expected_margin_call_fee_from_bob_debt_core;

        check!(call_order(fixture, bob_call_id).is_none());
        check_eq!(fixture.get_balance(bob.id, smartbit_id), 0);
        check_eq!(
            fixture.get_balance(bob.id, core_id),
            expected_return_from_bob_debt_core.amount.get()
        );
        check_eq!(fixture.get_balance(charlie.id, smartbit_id), 200 * smartbit_unit);
        check_eq!(fixture.get_balance(charlie.id, core_id), 0);
        check_eq!(
            fixture.get_balance(alice.id, core_id),
            expected_margin_call_from_bob_debt_core.amount.get()
        );
        check!(call_order(fixture, alice_call_id).is_some());
        let alice_cr = call_order(fixture, alice_call_id).unwrap().collateralization();
        check_eq!(alice_cr.base.amount.get(), 400_000_000);
        check_eq!(alice_cr.quote.amount.get(), 5_000_000);

        let alice_limit_order = limit_order(fixture, alice_order_id).unwrap();
        let expected_alice_remaining_smart_for_sale =
            alice_debt_to_sell - bob_initial_debt_smart;
        let expected_alice_remaining_core_to_receive =
            alice_collateral_to_buy - expected_margin_call_from_bob_debt_core;
        check_eq!(alice_limit_order.amount_for_sale(), expected_alice_remaining_smart_for_sale);
        check_eq!(
            alice_limit_order.amount_to_receive(),
            expected_alice_remaining_core_to_receive
        );
        check_eq!(dynamic_data(fixture, smartbit_id).accumulated_fees, 0);
        check_eq!(
            dynamic_data(fixture, smartbit_id).accumulated_collateral_fees,
            expected_margin_call_fee_from_bob_debt_core.amount.get()
        );
    }

    generate_block_with_history(&mut app_fixture);

    let alice_fill_op = single_fill_order(&mut app_fixture, "alice");
    check!(alice_fill_op.fee == Asset::default());
    check_eq!(alice_fill_op.fill_price, expected_taker_match_price);
    let bob_fill_op = single_fill_order(&mut app_fixture, "bob");
    check_eq!(bob_fill_op.fee, core(2_068_966));
    check_eq!(bob_fill_op.fill_price, expected_taker_match_price);
}
