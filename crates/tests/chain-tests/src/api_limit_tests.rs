//! Port of `tests/tests/api_limit_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( api_limit_tests, database_fixture )`.
//! Each case checks that a `database_api` method rejects a `limit` above the
//! configured `api-limit-*` value (the values come from
//! [`parity_vectors::options::fixture_options`]) and accepts one at it.
//!
//! The APIs run against the fixture's chain state through
//! [`AppFixture::with_app`]. The C++ builds `database_api(db, &opt)`; the port
//! is [`DatabaseApi::with_options`] when a case changes the options and
//! [`DatabaseApi::new`] otherwise.
//!
//! The three market-history cases (`get_trade_history`,
//! `get_trade_history_by_sequence`, `get_top_markets`) initialize the
//! `market_history` plugin on the fixture's database, which registers its
//! indices and its [`app_core::database_api::MarketHistorySource`] hook.

use app_core::application::ApplicationOptions;
use app_core::config_util::OptionsMap;
use app_core::plugin::AbstractPlugin;
use app_core::database_api::DatabaseApi;
use chain_core::helpers::TimePointSec;
use plugin_market_history::plugin::MarketHistoryPlugin;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::keys;
use parity_vectors::{actors, check, check_eq, graphene_require_throw, require_eq};
use protocol::asset::asset::{Asset, Price};
use parity_vectors::database_fixture::maximum_time;
use protocol::types::config::SYMBOL as GRAPHENE_SYMBOL;
use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionId};

use chain_core::hardfork::hardfork_core_216_time;

use crate::helpers::{
    bid_collateral, borrow, create_bitasset_cpp_defaults, create_bitasset_default, create_sell_order,
    create_uia, create_worker, propose, publish_feed, update_feed_producers, AppFixture,
};


/// An [`AppFixture`] whose application initialized the `market_history`
/// plugin on the fixture's database, so `database_api` has its source.
fn market_history_app(test_name: &str) -> AppFixture {
    let mut app_fixture = AppFixture::for_test(test_name, "api_limit_tests");
    app_fixture.with_app(|app| {
        app.add_available_plugin(Box::new(MarketHistoryPlugin::new(app)));
        app.enable_plugin("market_history")
            .unwrap_or_else(|error| panic!("cannot enable market_history: {error}"));
        // The application was already initialized, so run the plugin's
        // initialization here, while the fixture's database is installed.
        let plugin = app.get_plugin("market_history").expect("registered above");
        plugin
            .borrow_mut()
            .plugin_initialize(&OptionsMap::new())
            .unwrap_or_else(|error| panic!("cannot initialize market_history: {error}"));
    });
    app_fixture
}

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `create_sell_order(user, amount, recv)` with the C++ default expiration and
/// fee core exchange rate.
fn sell(
    fixture: &mut DatabaseFixture,
    user: AccountId,
    amount: Asset,
    recv: Asset,
) -> Option<protocol::types::object_id::ObjectIdType> {
    create_sell_order(
        fixture,
        user,
        amount,
        recv,
        maximum_time(),
        Price::unit_price(AssetId::default()),
    )
}

/// `api_limit_tests/api_limit_get_key_references`.
#[test]
fn api_limit_get_key_references() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_key_references", "api_limit_tests");
    let num_keys = 210i32;
    let num_keys1 = 2i32;
    let mut numbered_key_id = Vec::new();

    app_fixture.with_app(|app| {
        let mut opt1 = app.get_options();
        opt1.has_api_helper_indexes_plugin = false;
        let db_api1 = DatabaseApi::with_options(app, opt1);
        graphene_require_throw!(db_api1.get_key_references(numbered_key_id.clone()));

        let opt = app.get_options();
        let db_api = DatabaseApi::with_options(app, opt);

        for i in 0..num_keys1 {
            let privkey = keys::generate_private_key(&format!("key_{i}"));
            let pubkey = keys::public_key_of(&privkey);
            numbered_key_id.push(pubkey);
        }
        let final_result = db_api.get_key_references(numbered_key_id.clone()).unwrap();
        require_eq!(final_result.len(), 2usize);
        for i in num_keys1..num_keys {
            let privkey = keys::generate_private_key(&format!("key_{i}"));
            let pubkey = keys::public_key_of(&privkey);
            numbered_key_id.push(pubkey);
        }
        graphene_require_throw!(db_api.get_key_references(numbered_key_id.clone()));
    });
}

/// `api_limit_tests/api_limit_get_full_accounts`: 50 accounts per call and 500
/// items per list by default.
#[test]
fn api_limit_get_full_accounts() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_full_accounts", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    actors!(*fixture, alice);
    let alice_id = alice.id;

    let mut accounts = Vec::new();
    for i in 0..50usize {
        let account_name = format!("testaccount{i}");
        fixture
            .create_account(
                &account_name,
                keys::generate_public_key(&account_name),
            )
            .unwrap();
        accounts.push(account_name);
    }
    accounts.push("alice".to_string());

    let op = protocol::ops::transfer::TransferOperation {
        from: alice_id,
        amount: core(1),
        ..protocol::ops::transfer::TransferOperation::default()
    };
    for _ in 0..501 {
        propose(fixture, protocol::core::operations::Operation::Transfer(op.clone()), alice_id);
    }

    app_fixture.with_app(|app| {
        let mut opt = app.get_options();
        opt.has_api_helper_indexes_plugin = true;
        let db_api = DatabaseApi::with_options(app, opt);

        // Too many accounts
        graphene_require_throw!(db_api.get_full_accounts(&accounts, Some(false)));

        let mut accounts = accounts.clone();
        accounts.remove(0);
        let full_accounts = db_api.get_full_accounts(&accounts, Some(false)).unwrap();
        check!(full_accounts.len() == 50);

        // The default max list size is 500
        let full_accounts = full_accounts;
        check!(full_accounts.contains_key("alice"));
        check_eq!(full_accounts["alice"].proposals.len(), 500usize);
        check!(full_accounts["alice"].more_data_available.proposals);
        check!(full_accounts.contains_key("testaccount9"));
        check_eq!(full_accounts["testaccount9"].proposals.len(), 0);
        check!(!full_accounts["testaccount9"].more_data_available.proposals);

        // not an account
        let mut accounts = accounts;
        accounts.remove(0);
        accounts.push("nosuchaccount".to_string());

        // non existing accounts will be ignored in the results
        let full_accounts = db_api.get_full_accounts(&accounts, Some(false)).unwrap();
        check!(full_accounts.len() == 49);
    });
}

/// `api_limit_tests/api_limit_get_limit_orders`.
#[test]
fn api_limit_get_limit_orders() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_limit_orders", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    create_bitasset_default(fixture, "USD", AccountId::default());
    fixture
        .create_account("dan", keys::generate_public_key("dan"))
        .unwrap();
    fixture
        .create_account("bob", keys::generate_public_key("bob"))
        .unwrap();
    let bit_jmj = create_bitasset_cpp_defaults(fixture, "JMJBIT");
    fixture.generate_block();

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let core_id = AssetId::default().to_string();
        let jmj_id = bit_jmj.to_string();
        graphene_require_throw!(db_api.get_limit_orders(&core_id, &jmj_id, 370));
        let limit_orders = db_api.get_limit_orders(&core_id, &jmj_id, 340).unwrap();
        require_eq!(limit_orders.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_limit_orders_by_account`.
#[test]
fn api_limit_get_limit_orders_by_account() {
    let mut app_fixture =
        AppFixture::for_test("api_limit_get_limit_orders_by_account", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    let test = create_uia(
        fixture,
        "TESTASSET",
        AccountId::default(),
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    sell(
        fixture,
        AccountId::default(),
        Asset::new(1, AssetId::default()),
        Asset::new(1, test),
    );
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let account_id = AccountId::default().to_string();
        graphene_require_throw!(db_api.get_limit_orders_by_account(&account_id, Some(160), None));
        let limit_orders = db_api
            .get_limit_orders_by_account(&account_id, Some(145), None)
            .unwrap();
        require_eq!(limit_orders.len(), 1usize);
    });
}

/// `api_limit_tests/api_limit_get_call_orders`.
#[test]
fn api_limit_get_call_orders() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_call_orders", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    let nathan_private_key = keys::generate_private_key("nathan");
    let nathan_id = fixture
        .create_account("nathan", keys::public_key_of(&nathan_private_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan_id, core(100))
        .unwrap();
    let bitusd_id = fixture
        .create_bitasset(
            "USDBIT",
            nathan_id,
            100,
            protocol::types::permissions::IssuerPermissions::DISABLE_FORCE_SETTLE,
            2,
            AssetId::default(),
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    fixture.generate_block();
    check!(fixture.asset(bitusd_id).unwrap().is_market_issued());

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let bitusd = bitusd_id.to_string();
        graphene_require_throw!(db_api.get_call_orders(&bitusd, 370));
        let call_order = db_api.get_call_orders(&bitusd, 340).unwrap();
        require_eq!(call_order.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_settle_orders`.
#[test]
fn api_limit_get_settle_orders() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_settle_orders", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    let nathan_private_key = keys::generate_private_key("nathan");
    let nathan_id = fixture
        .create_account("nathan", keys::public_key_of(&nathan_private_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan_id, core(100))
        .unwrap();
    let bitusd_id = fixture
        .create_bitasset(
            "USDBIT",
            nathan_id,
            100,
            protocol::types::permissions::IssuerPermissions::DISABLE_FORCE_SETTLE,
            2,
            AssetId::default(),
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    fixture.generate_block();

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let bitusd = bitusd_id.to_string();
        graphene_require_throw!(db_api.get_settle_orders(&bitusd, 370));
        let result = db_api.get_settle_orders(&bitusd, 340).unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_order_book`.
#[test]
fn api_limit_get_order_book() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_order_book", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    let nathan_private_key = keys::generate_private_key("nathan");
    let dan_private_key = keys::generate_private_key("dan");
    let nathan_id = fixture
        .create_account("nathan", keys::public_key_of(&nathan_private_key))
        .unwrap();
    let dan_id = fixture
        .create_account("dan", keys::public_key_of(&dan_private_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), nathan_id, core(100))
        .unwrap();
    fixture
        .transfer(AccountId::default(), dan_id, core(100))
        .unwrap();
    let usdbit = create_uia(
        fixture,
        "USDBIT",
        nathan_id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let danbit = create_uia(
        fixture,
        "DANBIT",
        dan_id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    fixture
        .issue_uia(nathan_id, Asset::new(100, usdbit))
        .unwrap();
    fixture.issue_uia(dan_id, Asset::new(100, danbit)).unwrap();
    sell(fixture, nathan_id, Asset::new(100, usdbit), Asset::new(10000, danbit));
    sell(fixture, dan_id, Asset::new(100, danbit), Asset::new(10000, usdbit));
    fixture.generate_block();

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let usdbit = usdbit.to_string();
        let danbit = danbit.to_string();
        graphene_require_throw!(db_api.get_order_book(&usdbit, &danbit, 89));
        let result = db_api.get_order_book(&usdbit, &danbit, 78).unwrap();
        require_eq!(result.bids.len(), 1usize);
        check!(result.bids.first().unwrap().owner_name == "nathan");
        require_eq!(result.asks.len(), 1usize);
        check!(result.asks.first().unwrap().owner_name == "dan");
    });
}

/// `api_limit_tests/api_limit_lookup_accounts`: the genesis has 17 accounts
/// and the limit is 200.
#[test]
fn api_limit_lookup_accounts() {
    let mut app_fixture = AppFixture::for_test("api_limit_lookup_accounts", "api_limit_tests");
    actors!(app_fixture.fixture, bob);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        graphene_require_throw!(db_api.lookup_accounts("bob", 220, None));
        let result = db_api.lookup_accounts("bob", 190, None).unwrap();
        require_eq!(result.len(), 17usize);
    });
}

/// `api_limit_tests/api_limit_lookup_witness_accounts`: the genesis has 10
/// witnesses.
#[test]
fn api_limit_lookup_witness_accounts() {
    let mut app_fixture =
        AppFixture::for_test("api_limit_lookup_witness_accounts", "api_limit_tests");
    actors!(app_fixture.fixture, bob);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        graphene_require_throw!(db_api.lookup_witness_accounts("bob", 220));
        let result = db_api.lookup_witness_accounts("bob", 190).unwrap();
        require_eq!(result.len(), 10usize);
    });
}

/// `api_limit_tests/api_limit_get_full_accounts2`: 200 accounts per call and
/// 120 items per list.
#[test]
fn api_limit_get_full_accounts2() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_full_accounts2", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    actors!(*fixture, alice);
    let alice_id = alice.id;

    let mut accounts = Vec::new();
    for i in 0..200usize {
        let acct_name = format!("mytempacct{i}");
        let account_id = fixture
            .create_account(&acct_name, keys::generate_public_key(&acct_name))
            .unwrap();
        accounts.push(fixture.account(account_id).unwrap().name.clone());
    }
    accounts.push("alice".to_string());

    let op = protocol::ops::transfer::TransferOperation {
        from: alice_id,
        amount: core(1),
        ..protocol::ops::transfer::TransferOperation::default()
    };
    for _ in 0..501 {
        propose(fixture, protocol::core::operations::Operation::Transfer(op.clone()), alice_id);
    }

    app_fixture.with_app(|app| {
        let mut opt = app.get_options();
        opt.has_api_helper_indexes_plugin = true;
        let db_api = DatabaseApi::with_options(app, opt);

        graphene_require_throw!(db_api.get_full_accounts(&accounts, Some(false)));
        let mut accounts = accounts.clone();
        accounts.remove(0);
        let full_accounts = db_api.get_full_accounts(&accounts, Some(false)).unwrap();
        require_eq!(full_accounts.len(), 200usize);

        // The updated max list size is 120
        check!(full_accounts.contains_key("alice"));
        check_eq!(full_accounts["alice"].proposals.len(), 120usize);
        check!(full_accounts["alice"].more_data_available.proposals);
        check!(full_accounts.contains_key("mytempacct9"));
        check_eq!(full_accounts["mytempacct9"].proposals.len(), 0);
        check!(!full_accounts["mytempacct9"].more_data_available.proposals);
    });
}

/// `api_limit_tests/api_limit_get_withdraw_permissions_by_recipient`.
#[test]
fn api_limit_get_withdraw_permissions_by_recipient() {
    let mut app_fixture = AppFixture::for_test(
        "api_limit_get_withdraw_permissions_by_recipient",
        "api_limit_tests",
    );
    actors!(app_fixture.fixture, bob);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let withdraw_permission = WithdrawPermissionId::default();
        graphene_require_throw!(db_api.get_withdraw_permissions_by_recipient(
            "bob",
            withdraw_permission,
            251
        ));
        let result = db_api
            .get_withdraw_permissions_by_recipient("bob", withdraw_permission, 250)
            .unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_withdraw_permissions_by_giver`.
#[test]
fn api_limit_get_withdraw_permissions_by_giver() {
    let mut app_fixture = AppFixture::for_test(
        "api_limit_get_withdraw_permissions_by_giver",
        "api_limit_tests",
    );
    actors!(app_fixture.fixture, bob);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let withdraw_permission = WithdrawPermissionId::default();
        graphene_require_throw!(db_api.get_withdraw_permissions_by_giver(
            "bob",
            withdraw_permission,
            251
        ));
        let result = db_api
            .get_withdraw_permissions_by_giver("bob", withdraw_permission, 250)
            .unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_trade_history_by_sequence`.
#[test]
fn api_limit_get_trade_history_by_sequence() {
    let mut app_fixture = market_history_app("api_limit_get_trade_history_by_sequence");
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        db_api.set_options(ApplicationOptions {
            has_market_history_plugin: true,
            api_limit_get_trade_history_by_sequence: 250,
            ..ApplicationOptions::default()
        });
        graphene_require_throw!(db_api.get_trade_history_by_sequence(
            "1.3.0",
            "1.3.0",
            0,
            TimePointSec::default(),
            251
        ));
        let result = db_api
            .get_trade_history_by_sequence("1.3.0", "1.3.0", 0, TimePointSec::default(), 250)
            .unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_trade_history`.
#[test]
fn api_limit_get_trade_history() {
    let mut app_fixture = market_history_app("api_limit_get_trade_history");
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        db_api.set_options(ApplicationOptions {
            has_market_history_plugin: true,
            api_limit_get_trade_history: 250,
            ..ApplicationOptions::default()
        });
        graphene_require_throw!(db_api.get_trade_history(
            "1.3.0",
            "1.3.0",
            TimePointSec::default(),
            TimePointSec::default(),
            251
        ));
        let result = db_api
            .get_trade_history("1.3.0", "1.3.0", TimePointSec::default(), TimePointSec::default(), 250)
            .unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_top_markets`.
#[test]
fn api_limit_get_top_markets() {
    let mut app_fixture = market_history_app("api_limit_get_top_markets");
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        db_api.set_options(ApplicationOptions {
            has_market_history_plugin: true,
            api_limit_get_top_markets: 250,
            ..ApplicationOptions::default()
        });
        graphene_require_throw!(db_api.get_top_markets(251));
        let result = db_api.get_top_markets(250).unwrap();
        require_eq!(result.len(), 0usize);
    });
}

/// `api_limit_tests/api_limit_get_collateral_bids`.
#[test]
fn api_limit_get_collateral_bids() {
    let mut app_fixture =
        AppFixture::for_test("api_limit_get_collateral_bids", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;

    let init_balance: i64 = 10000;
    actors!(*fixture, borrower, borrower2, feedproducer);
    let bitusd = create_bitasset_default(fixture, "USDBIT", feedproducer.id);
    let swan = bitusd;
    let back = AssetId::default();
    update_feed_producers(fixture, swan, &[feedproducer.id]);
    fixture
        .transfer(AccountId::default(), borrower.id, core(init_balance))
        .unwrap();
    fixture
        .transfer(AccountId::default(), borrower2.id, core(init_balance))
        .unwrap();

    fixture
        .generate_blocks_until(hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750; // the testnet default differs
    feed.settlement_price = price_of(fixture, swan, 1, back, 1);
    publish_feed(fixture, swan, feedproducer.id, &feed, None);
    // start out with 2:1 collateral
    borrow(fixture, borrower.id, Asset::new(10, swan), Asset::new(2 * 10, back));
    borrow(fixture, borrower2.id, Asset::new(10, swan), Asset::new(4 * 10, back));
    // feed 1: 2
    feed.settlement_price = price_of(fixture, swan, 1, back, 2);
    publish_feed(fixture, swan, feedproducer.id, &feed, None);

    // this sell order is designed to trigger a black swan
    sell(fixture, borrower2.id, Asset::new(1, swan), Asset::new(3, back));
    check!(fixture
        .asset(swan)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .is_globally_settled());
    // making 3 collateral bids
    for i in 0..3usize {
        let acct_name = format!("mytempacct{i}");
        let account_id = fixture
            .create_account(&acct_name, keys::generate_public_key(&acct_name))
            .unwrap();
        fixture
            .transfer(AccountId::default(), account_id, core(init_balance))
            .unwrap();
        bid_collateral(fixture, account_id, Asset::new(10, back), Asset::new(1, swan));
    }
    let swan_symbol = fixture.asset(swan).unwrap().symbol.clone();

    // validating the normal case: total_bids = 3; result_bids = 3
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let mut result_bids = db_api.get_collateral_bids(&swan_symbol, 250, 0).unwrap();
        check_eq!(result_bids.len(), 3usize);

        // verify skip: skip=1; total_bids = 3; result_bids = 2
        result_bids = db_api.get_collateral_bids(&swan_symbol, 250, 1).unwrap();
        check_eq!(result_bids.len(), 2usize);
        // skip = total_bids = 3; result_bids = 0
        result_bids = db_api.get_collateral_bids(&swan_symbol, 250, 3).unwrap();
        check_eq!(result_bids.len(), 0usize);
        // skip > total_bids = 4; result_bids = 0
        result_bids = db_api.get_collateral_bids(&swan_symbol, 250, 4).unwrap();
        check_eq!(result_bids.len(), 0usize);
    });

    // verify limit
    let fixture = &mut app_fixture.fixture;
    for i in 3..255usize {
        let acct_name = format!("mytempacct{i}");
        let account_id = fixture
            .create_account(&acct_name, keys::generate_public_key(&acct_name))
            .unwrap();
        fixture
            .transfer(AccountId::default(), account_id, core(init_balance))
            .unwrap();
        bid_collateral(fixture, account_id, Asset::new(10, back), Asset::new(1, swan));
    }
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let result_bids = db_api.get_collateral_bids(&swan_symbol, 250, 0).unwrap();
        check_eq!(result_bids.len(), 250usize);
        // limit > api_limit throws
        graphene_require_throw!(db_api.get_collateral_bids(&swan_symbol, 253, 3));
    });
}

/// `price(asset(a1, id1), asset(a2, id2))` from the asset amounts.
fn price_of(
    fixture: &DatabaseFixture,
    asset1: AssetId,
    amount1: i64,
    asset2: AssetId,
    amount2: i64,
) -> Price {
    Price::new(
        fixture.asset(asset1).unwrap().amount(amount1),
        fixture.asset(asset2).unwrap().amount(amount2),
    )
}

/// `api_limit_tests/api_limit_get_account_limit_orders`.
#[test]
fn api_limit_get_account_limit_orders() {
    let mut app_fixture =
        AppFixture::for_test("api_limit_get_account_limit_orders", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    actors!(*fixture, seller);
    let bitcny = create_bitasset_cpp_defaults(fixture, "CNY");

    let init_balance: i64 = 10_000_000;
    fixture
        .transfer(AccountId::default(), seller.id, core(init_balance))
        .unwrap();

    // Create versatile orders
    for i in 0..250i64 {
        check!(sell(
            fixture,
            seller.id,
            core(100),
            Asset::new(250 + i, bitcny)
        )
        .is_some());
    }

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let seller_name = fixture_account_name(app, seller.id);
        let results = db_api
            .get_account_limit_orders(&seller_name, GRAPHENE_SYMBOL, "CNY", 250, None, None)
            .unwrap();
        require_eq!(results.len(), 250usize);
        graphene_require_throw!(db_api.get_account_limit_orders(
            &seller_name,
            GRAPHENE_SYMBOL,
            "CNY",
            251,
            None,
            None
        ));
    });
}

/// The name of an account through the application's database.
fn fixture_account_name(app: &app_core::application::Application, id: AccountId) -> String {
    app.with_chain_database(|db| {
        db.get::<chain_core::account::AccountObject>(id.to_object_id())
            .unwrap()
            .name
            .clone()
    })
    .unwrap()
}

/// `api_limit_tests/api_limit_lookup_vote_ids`.
#[test]
fn api_limit_lookup_vote_ids() {
    let mut app_fixture = AppFixture::for_test("api_limit_lookup_vote_ids", "api_limit_tests");
    let fixture = &mut app_fixture.fixture;
    actors!(*fixture, connie, whitney, wolverine);
    fixture.fund(connie.id, core(500000)).unwrap();
    fixture.upgrade_to_lifetime_member(connie.id).unwrap();
    fixture.fund(whitney.id, core(500000)).unwrap();
    fixture.upgrade_to_lifetime_member(whitney.id).unwrap();
    fixture.fund(wolverine.id, core(500000)).unwrap();
    fixture.upgrade_to_lifetime_member(wolverine.id).unwrap();
    let committee = fixture.create_committee_member(connie.id).unwrap();
    let witness = fixture
        .create_witness(whitney.id, &whitney.private_key)
        .unwrap();
    let worker = create_worker(fixture, wolverine.id, 10000, 24 * 60 * 60);
    let mut votes = Vec::new();
    votes.push(
        fixture
            .db
            .get::<chain_core::governance::CommitteeMemberObject>(committee.to_object_id())
            .unwrap()
            .vote_id,
    );
    votes.push(
        fixture
            .db
            .get::<chain_core::governance::WitnessObject>(witness.to_object_id())
            .unwrap()
            .vote_id,
    );
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let results = db_api.lookup_vote_ids(&votes).unwrap();
        require_eq!(results.len(), 2usize);
        votes.push(
            app.with_chain_database(|db| {
                db.get::<chain_core::governance::WorkerObject>(worker.to_object_id())
                    .unwrap()
                    .vote_for
            })
            .unwrap(),
        );
        graphene_require_throw!(db_api.lookup_vote_ids(&votes));
    });
}

/// `api_limit_tests/api_limit_lookup_committee_member_accounts`.
#[test]
fn api_limit_lookup_committee_member_accounts() {
    let mut app_fixture =
        AppFixture::for_test("api_limit_lookup_committee_member_accounts", "api_limit_tests");
    actors!(app_fixture.fixture, bob);
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        graphene_require_throw!(db_api.lookup_committee_member_accounts("bob", 220));
        let result = db_api.lookup_committee_member_accounts("bob", 190).unwrap();
        require_eq!(result.len(), 10usize);
    });
}
