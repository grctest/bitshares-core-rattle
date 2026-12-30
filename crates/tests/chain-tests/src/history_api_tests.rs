//! Port of `tests/tests/history_api_tests.cpp`.

use crate::helpers::AppFixture;

/// `history_api_tests/api_limit_get_relative_account_history`.
#[test]
fn api_limit_get_relative_account_history() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::AccountId;

    let mut app_fixture = AppFixture::for_test(
        "api_limit_get_relative_account_history",
        "history_api_tests",
    );
    crate::helpers::create_bitasset_default(
        &mut app_fixture.fixture,
        "USD",
        AccountId::default(),
    );
    let key = parity_vectors::keys::generate_private_key("dan");
    let key2 = parity_vectors::keys::generate_private_key("bob");
    app_fixture.fixture.create_account("dan", parity_vectors::keys::public_key_of(&key)).unwrap();
    app_fixture.fixture.create_account("bob", parity_vectors::keys::public_key_of(&key2)).unwrap();
    app_fixture.fixture.generate_block();

    app_fixture.with_app(|app| {
        let history_api = HistoryApi::new(app);
        // Over the configured limit (250 for this test).
        assert!(history_api.get_relative_account_history("1.2.0", 126, 260, 0).is_err());
        // At it: no history for the committee account.
        assert_eq!(
            history_api.get_relative_account_history("1.2.0", 126, 210, 0).unwrap().len(),
            0
        );
    });
}


use app_core::config_util::OptionsMap;
use app_core::plugin::AbstractPlugin;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::core::base::TimePointSec;
use protocol::core::block::SignedBlock;

/// Start the `account_history` plugin on the fixture's application, as the
/// C++ fixture's application always loads it.
pub(crate) fn start_account_history(app_fixture: &mut AppFixture) {
    start_account_history_with(app_fixture, &[]);
}

/// [`start_account_history`] with command-line options, as the C++ fixture
/// sets them for some test cases (`track-account`, `partial-operations`, ...).
fn start_account_history_with(app_fixture: &mut AppFixture, args: &[&str]) {
    let app = &app_fixture.app;
    app.add_available_plugin(Box::new(AccountHistoryPlugin::new(app)));
    app.enable_plugin("account_history").unwrap();
    let options = if args.is_empty() {
        OptionsMap::new()
    } else {
        app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
            let mut cli =
                util_misc::program_options::OptionsDescription::new("account_history");
            let mut cfg = util_misc::program_options::OptionsDescription::default();
            plugin.plugin_set_program_options(&mut cli, &mut cfg);
            let mut argv = vec!["prog".to_string()];
            argv.extend(args.iter().map(|arg| arg.to_string()));
            let map = util_misc::program_options::parse_command_line(&argv, &cli).unwrap();
            OptionsMap::with_command_line(map)
        })
        .unwrap()
    };
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        plugin.plugin_initialize(&options).unwrap();
        plugin.plugin_startup().unwrap();
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
}

/// Feed one applied block to the `account_history` plugin (the C++ plugin
/// reads the operations during the `applied_block` signal; here the block is
/// processed after it was applied).
pub(crate) fn apply_block_to_history(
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
fn generate_block_with_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
) {
    let block = fixture.generate_block();
    apply_block_to_history(fixture, app, &block);
}

/// `generate_blocks( timestamp, miss_intermediate_blocks = true, skip = ~0 )`
/// followed by the plugin's processing of each generated block.
fn generate_until_with_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    timestamp: TimePointSec,
) {
    generate_block_with_history(fixture, app);
    let slots_to_miss = fixture.db.get_slot_at_time(timestamp).unwrap();
    if slots_to_miss <= 1 {
        return;
    }
    let slots_to_miss = slots_to_miss - 1;
    let key = fixture.init_account_priv_key.clone();
    let block = fixture.generate_block_with(SKIP_ALL, &key, slots_to_miss);
    apply_block_to_history(fixture, app, &block);
}

/// `history_api_tests/get_account_history`.
#[test]
fn get_account_history() {
    use app_core::api::HistoryApi;
    use protocol::types::config::{TEMP_ACCOUNT, WITNESS_ACCOUNT};
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture = AppFixture::for_test("get_account_history", "history_api_tests");
    start_account_history(&mut app_fixture);
    crate::helpers::create_bitasset_default(
        &mut app_fixture.fixture,
        "USD",
        AccountId::default(),
    );
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let bob_key = parity_vectors::keys::generate_private_key("bob");
    app_fixture
        .fixture
        .create_account_with("dan", AccountId::default(), WITNESS_ACCOUNT, 0, parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    app_fixture
        .fixture
        .create_account_with("bob", AccountId::default(), TEMP_ACCOUNT, 0, parity_vectors::keys::public_key_of(&bob_key))
        .unwrap();

    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let asset_create_op_id = 10u64; // operation::tag<asset_create_operation>
    let account_create_op_id = 5u64; // operation::tag<account_create_operation>
    let time1 = app_fixture.fixture.db.head_block_time();
    let head_block_num = app_fixture.fixture.db.head_block_num();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);

        // account_id_type() did 3 ops, the oldest one is id 0.
        let mut histories = api
            .get_account_history("1.2.0", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 3);
        assert_eq!(histories[2].base.id.instance(), 0);
        assert_eq!(histories[2].op.which(), asset_create_op_id);
        assert_eq!(histories[2].block_time, time1);
        assert!(!histories[2].is_virtual);

        // One account-create op is larger than id 1.
        histories = api
            .get_account_history("1.2.0", OperationHistoryId::new(1).unwrap(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_ne!(histories[0].base.id.instance(), 0);
        assert_eq!(histories[0].op.which(), account_create_op_id);

        // A limit of 2 returns 2 results.
        histories = api
            .get_account_history("1.2.0", OperationHistoryId::default(), 2, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 2);
        assert_ne!(histories[1].base.id.instance(), 0);
        assert_eq!(histories[1].op.which(), account_create_op_id);

        // Bob has 1 op, and the witness account none.
        histories = api
            .get_account_history("bob", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id);
        histories = api
            .get_account_history("witness-account", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 0);

        // get_block_operation_history
        histories = api.get_block_operation_history(head_block_num, None).unwrap();
        assert_eq!(histories.len(), 3);
        histories = api.get_block_operation_history(head_block_num, Some(1)).unwrap();
        assert_eq!(histories.len(), 1);

        // get_block_operations_by_time
        histories = api.get_block_operations_by_time(Some(time1)).unwrap();
        assert_eq!(histories.len(), 3);
        histories = api
            .get_block_operations_by_time(Some(TimePointSec::new(time1.sec_since_epoch() + 1)))
            .unwrap();
        assert_eq!(histories.len(), 3);
        histories = api
            .get_block_operations_by_time(Some(TimePointSec::new(time1.sec_since_epoch() - 1)))
            .unwrap();
        assert_eq!(histories.len(), 0);
    });

    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let time2 = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api.get_block_operations_by_time(Some(time1)).unwrap();
        assert_eq!(histories.len(), 3);
        let histories = api
            .get_block_operations_by_time(Some(TimePointSec::new(time1.sec_since_epoch() - 1)))
            .unwrap();
        assert_eq!(histories.len(), 0);
        // The empty block at time2 reports the operations of the block before.
        let histories = api.get_block_operations_by_time(Some(time2)).unwrap();
        assert_eq!(histories.len(), 3);
    });

    crate::helpers::create_bitasset_default(
        &mut app_fixture.fixture,
        "USX",
        AccountId::default(),
    );
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let time3 = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api.get_block_operations_by_time(Some(time2)).unwrap();
        assert_eq!(histories.len(), 3);
        let histories = api.get_block_operations_by_time(Some(time3)).unwrap();
        assert_eq!(histories.len(), 1);
        let histories = api
            .get_block_operations_by_time(Some(TimePointSec::new(time3.sec_since_epoch() + 1)))
            .unwrap();
        assert_eq!(histories.len(), 1);
    });
}

/// `history_api_tests/get_account_history_virtual_operation_test`: the
/// history of Dan includes the virtual fill-order and order-cancel operations.
#[test]
fn get_account_history_virtual_operation_test() {
    use app_core::api::HistoryApi;
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price};
    use protocol::types::ids::{AccountId, AssetId, OperationHistoryId};

    use crate::helpers::create_sell_order;
    use parity_vectors::database_fixture::maximum_time;

    let mut app_fixture = AppFixture::for_test(
        "get_account_history_virtual_operation_test",
        "history_api_tests",
    );
    start_account_history(&mut app_fixture);
    let usd = app_fixture
        .fixture
        .create_user_issued_asset("USD")
        .unwrap();

    let dan_key = keys::generate_private_key("dan");
    let bob_key = keys::generate_private_key("bob");
    let dan = app_fixture
        .fixture
        .create_account("dan", keys::public_key_of(&dan_key))
        .unwrap();
    let bob = app_fixture
        .fixture
        .create_account("bob", keys::public_key_of(&bob_key))
        .unwrap();
    let core = AssetId::default();
    app_fixture.fixture.fund(dan, Asset::new(100, core)).unwrap();
    app_fixture.fixture.issue_uia(bob, Asset::new(100, usd)).unwrap();

    // Two crossing orders: the second fills the first.
    create_sell_order(&mut app_fixture.fixture, dan, Asset::new(100, core), Asset::new(100, usd), maximum_time(), Price::unit_price(core));
    create_sell_order(&mut app_fixture.fixture, bob, Asset::new(100, usd), Asset::new(100, core), maximum_time(), Price::unit_price(core));

    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let head_time = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("dan", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert!(!histories.is_empty());
        assert_eq!(histories.first().unwrap().op.which(), 4); // fill_order, a virtual op
        assert_eq!(histories.first().unwrap().block_time, head_time);
        assert!(histories.first().unwrap().is_virtual);
    });

    // A limit order that expires in 300 seconds.
    let expiring = create_sell_order(
        &mut app_fixture.fixture,
        dan,
        Asset::new(10, usd),
        Asset::new(10, core),
        protocol::core::base::TimePointSec::new(head_time.sec_since_epoch() + 300),
        Price::unit_price(core),
    )
    .expect("the order rests");
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    assert!(app_fixture
        .fixture
        .db
        .find::<chain_core::market::LimitOrderObject>(expiring)
        .unwrap()
        .is_some());

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("dan", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert!(!histories.is_empty());
        assert_eq!(histories.first().unwrap().op.which(), 1); // limit_order_create
        assert!(!histories.first().unwrap().is_virtual);
    });

    // Let the order expire.
    let target = protocol::core::base::TimePointSec::new(
        app_fixture.fixture.db.head_block_time().sec_since_epoch() + 300,
    );
    // Every block must reach the plugin, so advance one block at a time: the
    // expiry may happen in any of them.
    generate_until_with_history(&mut app_fixture.fixture, &app_fixture.app, target);
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    assert!(app_fixture
        .fixture
        .db
        .find::<chain_core::market::LimitOrderObject>(expiring)
        .unwrap()
        .is_none(), "the order expired");

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("dan", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        let types: Vec<u64> = histories.iter().map(|history| history.op.which()).collect();
        assert!(!histories.is_empty());
        assert_eq!(histories.first().unwrap().op.which(), 2, "types: {types:?}"); // limit_order_cancel
        assert!(histories.first().unwrap().is_virtual);
        assert!(matches!(
            histories.first().unwrap().result,
            protocol::core::base::OperationResult::Asset(_)
        ));
    });
}

/// `history_api_tests/get_account_history_notify_all_on_creation`: after the
/// core-265 hardfork the referrer is notified of an account creation, so the
/// witness account has one operation.
#[test]
fn get_account_history_notify_all_on_creation() {
    use app_core::api::HistoryApi;
    use plugin_account_history::plugin::hardfork_core_265_time;
    use protocol::types::config::{TEMP_ACCOUNT, WITNESS_ACCOUNT};
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture = AppFixture::for_test(
        "get_account_history_notify_all_on_creation",
        "history_api_tests",
    );
    start_account_history(&mut app_fixture);

    // Pass the core-265 hardfork.
    let hardfork = hardfork_core_265_time();
    app_fixture
        .fixture
        .generate_blocks_until(hardfork, true, SKIP_ALL)
        .unwrap();
    if app_fixture.fixture.db.head_block_time() < hardfork {
        app_fixture.fixture.generate_block();
    }
    app_fixture.fixture.set_expiration();

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default());
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let bob_key = parity_vectors::keys::generate_private_key("bob");
    app_fixture
        .fixture
        .create_account_with("dan", AccountId::default(), WITNESS_ACCOUNT, 0, parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    app_fixture
        .fixture
        .create_account_with("bob", AccountId::default(), TEMP_ACCOUNT, 0, parity_vectors::keys::public_key_of(&bob_key))
        .unwrap();

    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let asset_create_op_id = 10u64; // operation::tag<asset_create_operation>
    let account_create_op_id = 5u64; // operation::tag<account_create_operation>

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);

        // account_id_type() did 3 ops, the oldest one is id 0.
        let mut histories = api
            .get_account_history("1.2.0", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 3);
        assert_eq!(histories[2].base.id.instance(), 0);
        assert_eq!(histories[2].op.which(), asset_create_op_id);

        // One account-create op is larger than id 1.
        histories = api
            .get_account_history("1.2.0", OperationHistoryId::new(1).unwrap(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_ne!(histories[0].base.id.instance(), 0);
        assert_eq!(histories[0].op.which(), account_create_op_id);

        // A limit of 2 returns 2 results.
        histories = api
            .get_account_history("1.2.0", OperationHistoryId::default(), 2, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 2);
        assert_ne!(histories[1].base.id.instance(), 0);
        assert_eq!(histories[1].op.which(), account_create_op_id);

        // Bob has 1 op.
        histories = api
            .get_account_history("bob", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id);

        // The witness account has 1 op: it was the referrer of Dan.
        histories = api
            .get_account_history("witness-account", OperationHistoryId::default(), 100, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id);
    });
}

/// `history_api_tests/get_account_history_additional`: the stop/limit/start
/// combinations of `get_account_history` on two accounts sharing an operation.
#[test]
fn get_account_history_additional() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture =
        AppFixture::for_test("get_account_history_additional", "history_api_tests");
    start_account_history(&mut app_fixture);

    // A = committee account with records { 5, 3, 1, 0 },
    // B = dan with records { 6, 4, 2, 1 }; both share operation 1.
    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("1.2.0", OperationHistoryId::new(0).unwrap(), 4, OperationHistoryId::new(0).unwrap())
            .unwrap();
        assert_eq!(histories.len(), 0);
    });

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default()); // op 0
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("1.2.0", OperationHistoryId::default(), 4, OperationHistoryId::default())
            .unwrap();
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].base.id.instance(), 0);
    });

    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let dan = app_fixture
        .fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap(); // op 1
    for (symbol, issuer) in [
        ("CNY", dan),         // op 2
        ("BTC", AccountId::default()), // op 3
        ("XMR", dan),         // op 4
        ("EUR", AccountId::default()), // op 5
        ("OIL", dan),         // op 6
    ] {
        crate::helpers::create_bitasset_default(&mut app_fixture.fixture, symbol, issuer);
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let check = |account: &str, stop: u64, limit: u32, start: u64, expected: &[u64]| {
            let histories = api
                .get_account_history(
                    account,
                    OperationHistoryId::new(stop).unwrap(),
                    limit,
                    OperationHistoryId::new(start).unwrap(),
                )
                .unwrap_or_else(|error| panic!("f({account}, {stop}, {limit}, {start}): {error}"));
            let ids: Vec<u64> = histories.iter().map(|h| h.base.id.instance()).collect();
            assert_eq!(ids, expected, "f({account}, {stop}, {limit}, {start})");
        };

        // f(A, stop, limit, start)
        check("1.2.0", 0, 4, 9, &[5, 3, 1, 0]);
        check("1.2.0", 0, 4, 6, &[5, 3, 1, 0]);
        check("1.2.0", 0, 4, 5, &[5, 3, 1, 0]);
        check("1.2.0", 0, 4, 4, &[3, 1, 0]);
        check("1.2.0", 0, 4, 3, &[3, 1, 0]);
        check("1.2.0", 0, 4, 2, &[1, 0]);
        check("1.2.0", 0, 4, 1, &[1, 0]);
        check("1.2.0", 0, 4, 0, &[5, 3, 1, 0]);
        check("1.2.0", 1, 5, 9, &[5, 3]);
        check("1.2.0", 1, 5, 6, &[5, 3]);
        check("1.2.0", 1, 5, 5, &[5, 3]);
        check("1.2.0", 1, 5, 4, &[3]);
        check("1.2.0", 1, 5, 3, &[3]);
        check("1.2.0", 1, 5, 2, &[]);
        check("1.2.0", 1, 5, 1, &[]);
        check("1.2.0", 1, 5, 0, &[5, 3]);
        check("1.2.0", 0, 3, 9, &[5, 3, 1]);
        check("1.2.0", 0, 3, 6, &[5, 3, 1]);
        check("1.2.0", 0, 3, 5, &[5, 3, 1]);
        check("1.2.0", 0, 3, 4, &[3, 1, 0]);
        check("1.2.0", 0, 3, 3, &[3, 1, 0]);
        check("1.2.0", 0, 3, 2, &[1, 0]);
        check("1.2.0", 0, 3, 1, &[1, 0]);
        check("1.2.0", 0, 3, 0, &[5, 3, 1]);

        // f(B, stop, limit, start)
        check("dan", 0, 4, 9, &[6, 4, 2, 1]);
        check("dan", 0, 4, 6, &[6, 4, 2, 1]);
        check("dan", 0, 4, 5, &[4, 2, 1]);
        check("dan", 0, 4, 4, &[4, 2, 1]);
        check("dan", 0, 4, 3, &[2, 1]);
        check("dan", 0, 4, 2, &[2, 1]);
        check("dan", 0, 4, 1, &[1]);
        check("dan", 0, 4, 0, &[6, 4, 2, 1]);
        check("dan", 2, 4, 9, &[6, 4]);
        check("dan", 2, 4, 6, &[6, 4]);
        check("dan", 2, 4, 5, &[4]);
        check("dan", 2, 4, 4, &[4]);
        check("dan", 2, 4, 3, &[]);
        check("dan", 2, 4, 2, &[]);
        check("dan", 2, 4, 1, &[]);
        check("dan", 2, 4, 0, &[6, 4]);

        // Zero limits.
        check("dan", 0, 0, 0, &[]);
        check("1.2.0", 3, 0, 9, &[]);
        // A non-existent account.
        check("1.2.18", 0, 4, 0, &[]);
    });

    // C = alice { 7 }.
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    app_fixture
        .fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let instances = |histories: &[chain_core::history::OperationHistoryObject]| -> Vec<u64> {
            histories.iter().map(|h| h.base.id.instance()).collect()
        };
        let histories = api
            .get_account_history("alice", OperationHistoryId::new(0).unwrap(), 4, OperationHistoryId::new(10).unwrap())
            .unwrap();
        assert_eq!(instances(&histories), vec![7]);
        let histories = api
            .get_account_history("alice", OperationHistoryId::new(8).unwrap(), 4, OperationHistoryId::new(10).unwrap())
            .unwrap();
        assert_eq!(instances(&histories), Vec::<u64>::new());
        let histories = api
            .get_account_history("1.2.0", OperationHistoryId::new(0).unwrap(), 10, OperationHistoryId::new(0).unwrap())
            .unwrap();
        assert_eq!(instances(&histories), vec![7, 5, 3, 1, 0]);
    });
}

/// `history_api_tests/get_account_history_by_time`: the limit and start-time
/// combinations of `get_account_history_by_time` on two accounts.
#[test]
fn get_account_history_by_time() {
    use app_core::api::HistoryApi;
    use protocol::core::base::TimePointSec;
    use protocol::types::ids::AccountId;

    let mut app_fixture = AppFixture::for_test("get_account_history_by_time", "history_api_tests");
    start_account_history(&mut app_fixture);
    let time1 = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        assert_eq!(api.get_account_history_by_time("1.2.0", None, None).unwrap().len(), 0);
    });

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default()); // op 0
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let time2 = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let instances = |histories: &[chain_core::history::OperationHistoryObject]| -> Vec<u64> {
            histories.iter().map(|h| h.base.id.instance()).collect()
        };
        // One entry, id 0.
        let histories = api.get_account_history_by_time("1.2.0", None, None).unwrap();
        assert_eq!(instances(&histories), vec![0]);
        // A zero limit returns nothing.
        let histories = api.get_account_history_by_time("1.2.0", Some(0), None).unwrap();
        assert_eq!(histories.len(), 0);
        // A start time before the entry excludes it.
        let histories = api.get_account_history_by_time("1.2.0", Some(2), Some(time1)).unwrap();
        assert_eq!(histories.len(), 0);
        // At the entry's time it is included.
        let histories = api.get_account_history_by_time("1.2.0", Some(10), Some(time2)).unwrap();
        assert_eq!(instances(&histories), vec![0]);
        let histories = api.get_account_history_by_time("1.2.0", None, Some(time2)).unwrap();
        assert_eq!(instances(&histories), vec![0]);
        // Over the configured API limit.
        assert!(api.get_account_history_by_time("1.2.0", Some(102), None).is_err());
    });

    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let dan = app_fixture
        .fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap(); // op 1
    for (symbol, issuer) in [
        ("CNY", dan),                  // op 2
        ("BTC", AccountId::default()), // op 3
        ("XMR", dan),                  // op 4
        ("EUR", AccountId::default()), // op 5
        ("OIL", dan),                  // op 6
    ] {
        crate::helpers::create_bitasset_default(&mut app_fixture.fixture, symbol, issuer);
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let time3 = app_fixture.fixture.db.head_block_time();

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let instances = |histories: &[chain_core::history::OperationHistoryObject]| -> Vec<u64> {
            histories.iter().map(|h| h.base.id.instance()).collect()
        };

        let histories = api.get_account_history_by_time("1.2.0", None, Some(time2)).unwrap();
        assert_eq!(instances(&histories), vec![0]);
        let histories = api
            .get_account_history_by_time("1.2.0", None, Some(TimePointSec::new(time2.sec_since_epoch() + 1)))
            .unwrap();
        assert_eq!(instances(&histories), vec![0]);
        let histories = api.get_account_history_by_time("1.2.0", None, Some(time3)).unwrap();
        assert_eq!(instances(&histories), vec![5, 3, 1, 0]);
        let histories = api.get_account_history_by_time("1.2.0", Some(2), Some(time3)).unwrap();
        assert_eq!(instances(&histories), vec![5, 3]);
        let histories = api.get_account_history_by_time("1.2.0", Some(2), None).unwrap();
        assert_eq!(instances(&histories), vec![5, 3]);
        let histories = api.get_account_history_by_time("1.2.0", None, None).unwrap();
        assert_eq!(instances(&histories), vec![5, 3, 1, 0]);

        let histories = api.get_account_history_by_time("dan", None, Some(time3)).unwrap();
        assert_eq!(instances(&histories), vec![6, 4, 2, 1]);
        let histories = api.get_account_history_by_time("dan", Some(5), Some(time3)).unwrap();
        assert_eq!(instances(&histories), vec![6, 4, 2, 1]);
        let histories = api.get_account_history_by_time("dan", Some(5), None).unwrap();
        assert_eq!(instances(&histories), vec![6, 4, 2, 1]);
        let histories = api.get_account_history_by_time("dan", None, None).unwrap();
        assert_eq!(instances(&histories), vec![6, 4, 2, 1]);
        let histories = api.get_account_history_by_time("dan", Some(2), Some(time3)).unwrap();
        assert_eq!(instances(&histories), vec![6, 4]);
        let histories = api.get_account_history_by_time("dan", Some(2), Some(time2)).unwrap();
        assert_eq!(histories.len(), 0);
        let histories = api.get_account_history_by_time("dan", None, Some(time1)).unwrap();
        assert_eq!(histories.len(), 0);
        // A non-existent account.
        let histories = api.get_account_history_by_time("nathan", Some(2), None).unwrap();
        assert_eq!(histories.len(), 0);
    });
}

/// `history_api_tests/track_account`: with `track-account` set, only the
/// tracked account's operations are recorded, and replaying a popped block
/// keeps the same operation ids.
#[test]
fn track_account() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture = AppFixture::for_test("track_account", "history_api_tests");
    // The C++ fixture tracks 1.2.17 (Dan) and enables partial operations.
    start_account_history_with(
        &mut app_fixture,
        &["--track-account", "\"1.2.17\"", "--partial-operations", "true"],
    );

    // The committee account creates Alice (not tracked) and some assets.
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    app_fixture
        .fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "CNY", AccountId::default());
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default());

    // Dan is the tracked account.
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    let dan = app_fixture
        .fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "EUR", dan);
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let check = |app: &app_core::application::Application,
                 account: &str,
                 stop: u64,
                 limit: u32,
                 start: u64,
                 expected: &[u64]| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history(
                account,
                OperationHistoryId::new(stop).unwrap(),
                limit,
                OperationHistoryId::new(start).unwrap(),
            )
            .unwrap();
        let ids: Vec<u64> = histories.iter().map(|h| h.base.id.instance()).collect();
        assert_eq!(ids, expected, "f({account}, {stop}, {limit}, {start})");
    };
    app_fixture.with_app(|app| {
        // The committee account is not tracked.
        check(app, "1.2.0", 0, 10, 0, &[]);
        check(app, "1.2.0", 1, 10, 0, &[]);
        check(app, "1.2.0", 1, 1, 2, &[]);
        // Nor is Alice.
        check(app, "alice", 0, 10, 0, &[]);
        check(app, "alice", 1, 10, 0, &[]);
        check(app, "alice", 1, 1, 2, &[]);
        // Dan has his account create and the EUR create.
        check(app, "dan", 0, 10, 0, &[4, 3]);
    });

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "BTC", AccountId::default());
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "GBP", dan);
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    app_fixture.with_app(|app| check(app, "dan", 0, 10, 0, &[6, 4, 3]));

    app_fixture.fixture.pop_block().unwrap();
    // The C++ relies on the re-created transactions being identical and the
    // pending-transaction restorer de-duplicating them. The fixture's push
    // helpers always refresh the expiration, so the popped queue is dropped
    // instead.
    app_fixture.fixture.db.clear_popped_transactions();

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "BTC", AccountId::default());
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "GBP", dan);
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    app_fixture.with_app(|app| check(app, "dan", 0, 10, 0, &[6, 4, 3]));
}

/// `history_api_tests/track_account2`: with two tracked accounts, each keeps
/// only its own operations, and the stop/limit/start bounds isolate them.
#[test]
fn track_account2() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture = AppFixture::for_test("track_account2", "history_api_tests");
    // The C++ fixture tracks 1.2.0 (committee) and 1.2.16 (Alice).
    start_account_history_with(
        &mut app_fixture,
        &["--track-account", "[\"1.2.0\", \"1.2.16\"]"],
    );

    // The committee account creates Alice (tracked) and some assets.
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    let alice = app_fixture
        .fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    assert_eq!(alice.to_object_id().instance(), 16);
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "CNY", AccountId::default());
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default());
    // Alice makes one operation.
    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "EUR", alice);
    // Dan is not tracked.
    let dan_key = parity_vectors::keys::generate_private_key("dan");
    app_fixture
        .fixture
        .create_account("dan", parity_vectors::keys::public_key_of(&dan_key))
        .unwrap();
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let check = |account: &str, stop: u64, limit: u32, start: u64, expected: &[u64]| {
            let histories = api
                .get_account_history(
                    account,
                    OperationHistoryId::new(stop).unwrap(),
                    limit,
                    OperationHistoryId::new(start).unwrap(),
                )
                .unwrap();
            let ids: Vec<u64> = histories.iter().map(|h| h.base.id.instance()).collect();
            assert_eq!(ids, expected, "f({account}, {stop}, {limit}, {start})");
        };

        // The committee account has 4 ops {4,2,1,0}.
        check("committee-account", 0, 10, 0, &[4, 2, 1, 0]);
        // Alice has 2 ops {3, 0}.
        check("alice", 0, 10, 0, &[3, 0]);
        // Her first op is {0}, the second {3}.
        check("alice", 0, 1, 1, &[0]);
        check("alice", 1, 1, 0, &[3]);
        // Dan is not tracked.
        check("dan", 0, 10, 0, &[]);
        check("dan", 1, 10, 0, &[]);
        check("dan", 1, 1, 2, &[]);
    });
}

/// `history_api_tests/min_blocks_to_keep_test`: the plugin keeps at least
/// `min-blocks-to-keep` blocks of history while capping the operations per
/// account at `max-ops-per-account`.
#[test]
fn min_blocks_to_keep_test() {
    use app_core::api::HistoryApi;
    use chain_core::history::OperationHistoryObject;
    use protocol::types::ids::AccountId;

    let mut app_fixture = AppFixture::for_test("min_blocks_to_keep_test", "history_api_tests");
    // max-ops-per-account = 2, min-blocks-to-keep = 3,
    // max-ops-per-acc-by-min-blocks = 5, partial operations.
    start_account_history_with(
        &mut app_fixture,
        &[
            "--partial-operations", "true",
            "--max-ops-per-account", "2",
            "--min-blocks-to-keep", "3",
            "--max-ops-per-acc-by-min-blocks", "5",
        ],
    );

    for _ in 0..5 {
        generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    }
    let count = |app: &app_core::application::Application, expected: usize| {
        let api = HistoryApi::new(app);
        let histories = api
            .get_account_history("1.2.0", protocol::types::ids::OperationHistoryId::new(0).unwrap(), 10, protocol::types::ids::OperationHistoryId::new(0).unwrap())
            .unwrap();
        assert_eq!(histories.len(), expected);
        histories.last().map(|history| history.base.id)
    };
    app_fixture.with_app(|app| {
        count(app, 0);
    });

    for symbol in ["USA", "USB", "USC"] {
        crate::helpers::create_bitasset_default(&mut app_fixture.fixture, symbol, AccountId::default());
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    let oldest = app_fixture
        .with_app(|app| count(app, 3))
        .expect("there is an oldest operation");
    assert!(app_fixture
        .fixture
        .db
        .find::<OperationHistoryObject>(oldest)
        .unwrap()
        .is_some());

    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    app_fixture.with_app(|app| {
        count(app, 3);
    });

    for symbol in ["USD", "USE", "USF", "USG"] {
        crate::helpers::create_bitasset_default(&mut app_fixture.fixture, symbol, AccountId::default());
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
    app_fixture.with_app(|app| {
        count(app, 5);
    });
    assert!(app_fixture
        .fixture
        .db
        .find::<OperationHistoryObject>(oldest)
        .unwrap()
        .is_none());

    // Each further block prunes down to the few kept ones.
    for expected in [4, 4, 2, 2, 2] {
        generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);
        app_fixture.with_app(|app| {
            count(app, expected);
        });
    }
}

/// `history_api_tests/get_account_history_operations`: filtering an account's
/// history by operation type, with the stored history capped at 75.
#[test]
fn get_account_history_operations() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture =
        AppFixture::for_test("get_account_history_operations", "history_api_tests");
    start_account_history_with(
        &mut app_fixture,
        &["--max-ops-per-account", "75", "--min-blocks-to-keep", "0"],
    );

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "CNY", AccountId::default());
    for name in ["sam", "alice"] {
        let key = parity_vectors::keys::generate_private_key(name);
        app_fixture
            .fixture
            .create_account(name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let asset_create_op_id = 10i64;
    let account_create_op_id = 5i64;

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let query = |account: &str, op: i64, start: u64, stop: u64, limit: u32| {
            api.get_account_history_operations(
                account,
                op,
                OperationHistoryId::new(start).unwrap(),
                OperationHistoryId::new(stop).unwrap(),
                limit,
            )
            .unwrap()
        };

        // The committee account did one asset_create.
        let histories = query("committee-account", asset_create_op_id, 0, 0, 100);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].base.id.instance(), 0);
        assert_eq!(histories[0].op.which(), asset_create_op_id as u64);

        // And two account_create.
        let histories = query("committee-account", account_create_op_id, 0, 0, 100);
        assert_eq!(histories.len(), 2);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);

        // No asset_create larger than id 1.
        let histories = query("committee-account", asset_create_op_id, 0, 1, 100);
        assert_eq!(histories.len(), 0);

        // A limit of 1 returns 1.
        let histories = query("committee-account", account_create_op_id, 0, 0, 1);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);

        // Alice has 1 op.
        let histories = query("alice", account_create_op_id, 0, 0, 100);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);
    });

    // A bunch of accounts; the stored history is capped at 75 per account.
    for i in 0..80 {
        let name = format!("mytempacct{i}");
        let key = parity_vectors::keys::generate_private_key(&name);
        app_fixture
            .fixture
            .create_account(&name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        // Asking for more than stored returns the stored 75, and does not throw.
        let histories = api
            .get_account_history_operations(
                "committee-account",
                account_create_op_id,
                OperationHistoryId::default(),
                OperationHistoryId::default(),
                100,
            )
            .unwrap();
        assert_eq!(histories.len(), 75);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);
    });
}

/// `history_api_tests/api_limit_get_account_history_operations`: with the API
/// limit raised to 300, calls over it throw and the stored history caps the
/// results at 125.
#[test]
fn api_limit_get_account_history_operations() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture =
        AppFixture::for_test("api_limit_get_account_history_operations", "history_api_tests");
    start_account_history_with(
        &mut app_fixture,
        // The API limit (300) is an application option, set by the fixture
        // options for this test name.
        &["--max-ops-per-account", "125", "--min-blocks-to-keep", "0"],
    );

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "CNY", AccountId::default());
    for name in ["sam", "alice"] {
        let key = parity_vectors::keys::generate_private_key(name);
        app_fixture
            .fixture
            .create_account(name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let asset_create_op_id = 10i64;
    let account_create_op_id = 5i64;

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let query = |account: &str, op: i64, start: u64, stop: u64, limit: u32| {
            api.get_account_history_operations(
                account,
                op,
                OperationHistoryId::new(start).unwrap(),
                OperationHistoryId::new(stop).unwrap(),
                limit,
            )
            .unwrap()
        };

        let histories = query("committee-account", asset_create_op_id, 0, 0, 200);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].base.id.instance(), 0);
        assert_eq!(histories[0].op.which(), asset_create_op_id as u64);

        let histories = query("committee-account", account_create_op_id, 0, 0, 200);
        assert_eq!(histories.len(), 2);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);

        let histories = query("committee-account", asset_create_op_id, 0, 1, 200);
        assert_eq!(histories.len(), 0);

        let histories = query("committee-account", account_create_op_id, 0, 0, 1);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);

        let histories = query("alice", account_create_op_id, 0, 0, 200);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id as u64);
    });

    // A bunch of accounts.
    for i in 0..126 {
        let name = format!("mytempacct{i}");
        let key = parity_vectors::keys::generate_private_key(&name);
        app_fixture
            .fixture
            .create_account(&name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        // Over the API limit of 300 throws.
        assert!(api
            .get_account_history_operations(
                "commitee-account",
                5,
                OperationHistoryId::default(),
                OperationHistoryId::default(),
                301,
            )
            .is_err());
        // Within it, the stored 125 are returned.
        let histories = api
            .get_account_history_operations(
                "committee-account",
                5,
                OperationHistoryId::default(),
                OperationHistoryId::default(),
                200,
            )
            .unwrap();
        assert_eq!(histories.len(), 125);
    });
}

/// `history_api_tests/api_limit_get_account_history`: with the API limit at
/// 250, a 260-limit call throws and the stored history caps results at 125.
#[test]
fn api_limit_get_account_history() {
    use app_core::api::HistoryApi;
    use protocol::types::ids::{AccountId, OperationHistoryId};

    let mut app_fixture = AppFixture::for_test("api_limit_get_account_history", "history_api_tests");
    // The 250 API limit and the 125/0 storage limits come from the fixture
    // options for this test name.
    start_account_history_with(
        &mut app_fixture,
        &["--max-ops-per-account", "125", "--min-blocks-to-keep", "0"],
    );

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default());
    for name in ["dan", "bob"] {
        let key = parity_vectors::keys::generate_private_key(name);
        app_fixture
            .fixture
            .create_account(name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    let asset_create_op_id = 10u64;
    let account_create_op_id = 5u64;

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let query = |account: &str, stop: u64, limit: u32, start: u64| {
            api.get_account_history(
                account,
                OperationHistoryId::new(stop).unwrap(),
                limit,
                OperationHistoryId::new(start).unwrap(),
            )
            .unwrap()
        };

        // Three ops, the oldest one is id 0.
        let histories = query("1.2.0", 0, 210, 0);
        assert_eq!(histories.len(), 3);
        assert_eq!(histories[2].base.id.instance(), 0);
        assert_eq!(histories[2].op.which(), asset_create_op_id);

        // One account-create op is larger than id 1.
        let histories = query("1.2.0", 1, 210, 0);
        assert_eq!(histories.len(), 1);
        assert_ne!(histories[0].base.id.instance(), 0);
        assert_eq!(histories[0].op.which(), account_create_op_id);

        // A limit of 2 returns 2.
        let histories = query("1.2.0", 0, 2, 0);
        assert_eq!(histories.len(), 2);
        assert_ne!(histories[1].base.id.instance(), 0);
        assert_eq!(histories[1].op.which(), account_create_op_id);

        // Bob has 1 op.
        let histories = query("bob", 0, 210, 0);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].op.which(), account_create_op_id);
    });

    for i in 0..126 {
        let name = format!("mytempacct{i}");
        let key = parity_vectors::keys::generate_private_key(&name);
        app_fixture
            .fixture
            .create_account(&name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        // Over the 250 API limit throws.
        assert!(api
            .get_account_history(
                "1.2.0",
                OperationHistoryId::default(),
                260,
                OperationHistoryId::default(),
            )
            .is_err());
        // Within it, the stored 125 are returned.
        let histories = api
            .get_account_history(
                "1.2.0",
                OperationHistoryId::default(),
                210,
                OperationHistoryId::default(),
            )
            .unwrap();
        assert_eq!(histories.len(), 125);
    });
}

/// `history_api_tests/api_limit_get_account_history_by_operations`: with the
/// API limit at 250, a 260-limit call throws and 210 returns the three stored
/// operations.
#[test]
fn api_limit_get_account_history_by_operations() {
    use app_core::api::HistoryApi;
    use protocol::auth::compat::FlatSet;
    use protocol::types::ids::AccountId;

    let mut app_fixture =
        AppFixture::for_test("api_limit_get_account_history_by_operations", "history_api_tests");
    // The API limits come from the fixture options for this test name.
    start_account_history(&mut app_fixture);

    crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USD", AccountId::default());
    for name in ["dan", "bob"] {
        let key = parity_vectors::keys::generate_private_key(name);
        app_fixture
            .fixture
            .create_account(name, parity_vectors::keys::public_key_of(&key))
            .unwrap();
    }
    generate_block_with_history(&mut app_fixture.fixture, &app_fixture.app);

    app_fixture.with_app(|app| {
        let api = HistoryApi::new(app);
        let operation_types = FlatSet::<u16>::new();
        // Over the 250 API limit throws.
        assert!(api
            .get_account_history_by_operations("1.2.0", &operation_types, 0, 260)
            .is_err());
        // Within it, the three operations of the committee account.
        let histories = api
            .get_account_history_by_operations("1.2.0", &operation_types, 0, 210)
            .unwrap();
        assert_eq!(histories.total_count, 3);
    });
}
