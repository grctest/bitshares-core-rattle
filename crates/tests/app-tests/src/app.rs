//! Port of `tests/app/main.cpp`.
//!
//! The C++ file has six `BOOST_AUTO_TEST_CASE`s: the four
//! `load_configuration_options_*` cases exercise
//! [`app_core::config_util::load_configuration_options`], and both node-level
//! cases are ported and active:
//!
//! - `five_node_network`: five applications with the shared test genesis
//!   connect over cooperative P2P, propagate a witness-signed block and a
//!   signed transaction, and sync a late joiner.
//! - `application_impl_breakout`: subclasses `detail::application_impl` and
//!   overrides the `node_delegate` method `has_item` through
//!   [`app_core::application::NodeDelegate`].

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use app_core::application::Application;
use app_core::config_util::{extend_options, load_configuration_options, OptionsMap};
use fc_base::log::logger::{self, Logger};
use fc_base::log::appender;
use util_misc::program_options::{OptionSpec, OptionsDescription};

/// `fc::temp_directory`: a fresh directory under the system temp dir.
///
/// The C++ destructor removes it; Rust tests leave it for inspection, as the
/// other test crates do.
fn temp_dir(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "app-tests-{name}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The logging registry is process-wide, so the four configuration cases,
/// which configure it, run one at a time. (Boost.Test runs them one at a
/// time anyway.)
static LOGGING_LOCK: Mutex<()> = Mutex::new(());

fn logging_lock() -> MutexGuard<'static, ()> {
    LOGGING_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `load_configuration_options_test_config_logging_files_created`.
#[test]
fn load_configuration_options_test_config_logging_files_created() {
    let _guard = logging_lock();
    let app_dir = temp_dir("config-logging-files");
    let config_ini_file = app_dir.join("config.ini");
    let logging_ini_file = app_dir.join("logging.ini");

    // create default config options
    let node = Application::new();
    let mut cli = OptionsDescription::new("Command line options");
    let mut cfg = OptionsDescription::new("Configuration file options");
    node.set_program_options(&mut cli, &mut cfg);
    let mut cfg_options = OptionsDescription::new("BitShares Witness Node");
    extend_options(&mut cfg_options, &cfg);

    // check preconditions
    assert!(!config_ini_file.exists());
    assert!(!logging_ini_file.exists());

    let mut options = OptionsMap::new();
    load_configuration_options(&app_dir, &cfg_options, &mut options).unwrap();

    // check post-conditions
    assert!(config_ini_file.exists());
    assert!(logging_ini_file.exists());
    assert!(std::fs::metadata(&config_ini_file).unwrap().len() > 0);
    assert!(std::fs::metadata(&logging_ini_file).unwrap().len() > 0);
}

/// `load_configuration_options_test_config_ini_options`.
#[test]
fn load_configuration_options_test_config_ini_options() {
    let _guard = logging_lock();
    let app_dir = temp_dir("config-ini-options");
    let config_ini_file = app_dir.join("config.ini");
    let logging_ini_file = app_dir.join("logging.ini");

    // create config.ini
    let cfg_options = OptionsDescription::new("config.ini options")
        .add_option(OptionSpec::value("option1").describe(""))
        .add_option(OptionSpec::value("option2").describe(""));
    std::fs::write(&config_ini_file, "option1=is present\noption2=1\n\n").unwrap();

    // check preconditions
    assert!(config_ini_file.exists());
    assert!(!logging_ini_file.exists());

    let mut options = OptionsMap::new();
    load_configuration_options(&app_dir, &cfg_options, &mut options).unwrap();

    // check the options values are parsed into the output map
    assert!(!options.is_empty());
    assert_eq!(options.count("option1"), 1);
    assert_eq!(options.count("option2"), 1);
    assert_eq!(
        options.get::<String>("option1").unwrap(),
        Some("is present".to_string())
    );
    assert_eq!(options.get::<i64>("option2").unwrap(), Some(1));

    // when config.ini exists and does not contain logging configuration while
    // logging.ini does not exist, logging.ini is not created
    assert!(!logging_ini_file.exists());
}

/// `load_configuration_options_test_logging_ini_options`.
#[test]
fn load_configuration_options_test_logging_ini_options() {
    let _guard = logging_lock();
    let app_dir = temp_dir("logging-ini-options");
    let logging_ini_file = app_dir.join("logging.ini");

    // create logging.ini: exactly one logger and one appender
    std::fs::write(
        &logging_ini_file,
        "[log.file_appender.default]\n\
         filename=test.log\n\n\
         [logger.default]\n\
         level=info\n\
         appenders=default\n\n",
    )
    .unwrap();

    // clear logger and appender state
    logger::clear();
    appender::clear();
    assert!(logger::names().is_empty());
    // The C++ also checks `get_appender_map().empty()`; the ported registry
    // has no name list, so emptiness is read through the name the config uses.
    assert!(appender::get("default").is_none());

    let cfg_options = OptionsDescription::new("empty");
    let mut options = OptionsMap::new();
    load_configuration_options(&app_dir, &cfg_options, &mut options).unwrap();

    // check the options values are parsed into the output map. There is no
    // output variable for the logging config, so it is read from the registry.
    let logger_map = logger::names();
    assert_eq!(logger_map.len(), 1);
    assert!(logger_map.iter().any(|name| name == "default"));
    assert!(appender::get("default").is_some());
    // One appender was configured, and it is the one attached to the logger.
    assert_eq!(Logger::get("default").get_appenders().len(), 1);
}

/// `load_configuration_options_test_legacy_config_ini_options`.
#[test]
fn load_configuration_options_test_legacy_config_ini_options() {
    let _guard = logging_lock();
    let app_dir = temp_dir("legacy-config-ini-options");
    let config_ini_file = app_dir.join("config.ini");
    let logging_ini_file = app_dir.join("logging.ini");

    // create config.ini, with both node options and logging sections
    let cfg_options = OptionsDescription::new("config.ini options")
        .add_option(OptionSpec::value("option1").describe(""))
        .add_option(OptionSpec::value("option2").describe(""));
    std::fs::write(
        &config_ini_file,
        "option1=is present\n\
         option2=1\n\n\
         [log.file_appender.default]\n\
         filename=test.log\n\n\
         [logger.default]\n\
         level=info\n\
         appenders=default\n\n",
    )
    .unwrap();

    // clear logger and appender state
    logger::clear();
    appender::clear();
    assert!(logger::names().is_empty());
    assert!(appender::get("default").is_none());

    let mut options = OptionsMap::new();
    load_configuration_options(&app_dir, &cfg_options, &mut options).unwrap();

    // check logging.ini is not created
    assert!(!logging_ini_file.exists());

    // check the options values are parsed into the output map
    assert!(!options.is_empty());
    assert_eq!(options.count("option1"), 1);
    assert_eq!(options.count("option2"), 1);
    assert_eq!(
        options.get::<String>("option1").unwrap(),
        Some("is present".to_string())
    );
    assert_eq!(options.get::<i64>("option2").unwrap(), Some(1));

    let logger_map = logger::names();
    assert_eq!(logger_map.len(), 1);
    assert!(logger_map.iter().any(|name| name == "default"));
    assert!(appender::get("default").is_some());
    assert_eq!(Logger::get("default").get_appenders().len(), 1);
}

/// `app/application_impl_breakout`: the `node_delegate::has_item` method of
/// `detail::application_impl` can be overridden (in Rust, via a trait
/// implementation installed on the public `ApplicationImpl`).
#[test]
fn application_impl_breakout() {
    use app_core::application::NodeDelegate;
    use net_core::core_messages::ItemId;

    struct TestImpl;
    impl NodeDelegate for TestImpl {
        fn has_item(&self, _id: &ItemId) -> bool {
            true
        }
    }

    let app = Application::new();
    let handle = app.handle();
    assert!(std::rc::Rc::strong_count(handle) >= 1);
    assert!(!handle.borrow().has_item(&ItemId::default()));
    handle.borrow_mut().set_node_delegate(std::rc::Rc::new(TestImpl));
    assert!(handle.borrow().has_item(&ItemId::default()));
}

/// `Application::startup` P2P wiring: with `p2p-endpoint` set, a `Node` with
/// the `AppNodeDelegate` is installed and started, then closed on shutdown.
#[test]
fn p2p_startup_wiring() {
    use util_misc::program_options::{parse_command_line, OptionSpec, OptionsDescription};

    let _guard = logging_lock();
    let app_dir = temp_dir("p2p-startup-wiring");
    let desc = OptionsDescription::default();
    let desc = desc.add_option(OptionSpec::value("p2p-endpoint"));
    let cli = parse_command_line(
        &["program".to_string(), "--p2p-endpoint=127.0.0.1:0".to_string()],
        &desc,
    )
    .unwrap();
    let options = OptionsMap::with_command_line(cli);
    let app = Application::new();
    app.set_genesis_loader(Box::new(|db| {
        use chain_core::asset::{AssetDynamicDataObject, AssetObject};
        use chain_core::global::{ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject};
        use chain_core::governance::WitnessScheduleObject;
        db.create::<GlobalPropertyObject, _>(|_| {})?;
        db.create::<DynamicGlobalPropertyObject, _>(|_| {})?;
        db.create::<AssetObject, _>(|_| {})?;
        db.create::<AssetDynamicDataObject, _>(|_| {})?;
        db.create::<ChainPropertyObject, _>(|_| {})?;
        db.create::<WitnessScheduleObject, _>(|_| {})?;
        Ok(())
    }));
    app.initialize(&app_dir, options).unwrap();
    app.startup().unwrap();
    let node = app.p2p_node().expect("P2P node installed by startup");
    assert_eq!(node.get_connection_count(), 0);
    assert!(!node.get_node_id().as_bytes().is_empty());
    app.shutdown().unwrap();
}


/// `app/five_node_network`: five applications with the shared test genesis
/// connect over loopback P2P, negotiate listening ports, propagate a
/// generated block and a signed transaction, and sync a late joiner.
#[test]
fn five_node_network() {
    use net_node::delegate::NodeDelegate;
    use app_core::p2p_delegate::AppNodeDelegate;
    use net_core::core_messages::{BlockMessage, ItemHash, ItemId, TrxMessage};
    use net_core::message::{Message, MessageHashType};
    use parity_vectors::{genesis, keys};
    use protocol::core::base::SignatureType;
    use protocol::core::block::SignedBlock;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::{PrecomputableTransaction, PrivateKey, SignedTransaction};
    use protocol::types::hash_types::{ChainIdType, DigestType};
    use protocol::types::ids::AccountId;
    use util_misc::program_options::{parse_command_line, OptionSpec, OptionsDescription};

    let _guard = logging_lock();
    let init_key = keys::null_private_key();
    let init_pub = keys::public_key_of(&init_key);
    let mut genesis_state = genesis::default_test_genesis_for("five_node_network", init_pub);
    genesis_state.initial_chain_id = genesis::genesis_chain_id(&genesis_state);
    let chain_id = genesis_state.initial_chain_id;

    /// A delegate that records P2P deliveries while still applying them to the
    /// application's chain database.
    struct RecordingDelegate {
        inner: AppNodeDelegate,
        transactions: std::rc::Rc<std::cell::RefCell<Vec<bool>>>,
        blocks: std::rc::Rc<std::cell::RefCell<Vec<ItemHash>>>,
    }
    impl NodeDelegate for RecordingDelegate {
        fn has_item(&mut self, id: &ItemId) -> bool { self.inner.has_item(id) }
        fn handle_block(&mut self, msg: &BlockMessage, sync: bool, ids: &mut Vec<MessageHashType>) -> Result<bool, net_node::error::DelegateError> {
            let result = self.inner.handle_block(msg, sync, ids);
            if result.is_ok() { self.blocks.borrow_mut().push(msg.block_id); }
            result
        }
        fn handle_transaction(&mut self, msg: &TrxMessage) -> Result<(), net_node::error::DelegateError> {
            let result = self.inner.handle_transaction(msg);
            self.transactions.borrow_mut().push(result.is_ok());
            result
        }
        fn handle_message(&mut self, msg: &Message) -> Result<(), net_node::error::DelegateError> { self.inner.handle_message(msg) }
        fn get_block_ids(&mut self, s: &[ItemHash], r: &mut u32, l: u32) -> Result<Vec<ItemHash>, net_node::error::DelegateError> { self.inner.get_block_ids(s, r, l) }
        fn get_item(&mut self, id: &ItemId) -> Result<Message, net_node::error::DelegateError> { self.inner.get_item(id) }
        fn get_chain_id(&self) -> ChainIdType { self.inner.get_chain_id() }
        fn get_blockchain_synopsis(&mut self, r: &ItemHash, n: u32) -> Result<Vec<ItemHash>, net_node::error::DelegateError> { self.inner.get_blockchain_synopsis(r, n) }
        fn sync_status(&mut self, t: u32, c: u32) { self.inner.sync_status(t, c) }
        fn connection_count_changed(&mut self, c: u32) { self.inner.connection_count_changed(c) }
        fn get_block_number(&mut self, id: &ItemHash) -> u32 { self.inner.get_block_number(id) }
        fn get_block_time(&mut self, id: &ItemHash) -> fc_base::time::TimePointSec { self.inner.get_block_time(id) }
        fn get_head_block_id(&self) -> ItemHash { self.inner.get_head_block_id() }
        fn estimate_last_known_fork_from_git_revision_timestamp(&self, t: u32) -> u32 { self.inner.estimate_last_known_fork_from_git_revision_timestamp(t) }
        fn error_encountered(&mut self, m: &str, e: Option<&fc_base::exception::Exception>) { self.inner.error_encountered(m, e) }
        fn get_current_block_interval_in_seconds(&self) -> u8 { self.inner.get_current_block_interval_in_seconds() }
    }

    let start_app = |name: &str, endpoint: &str, seeds: Option<&str>| -> Application {
        let dir = temp_dir(name);
        let desc = OptionsDescription::default()
            .add_option(OptionSpec::value("p2p-endpoint"))
            .add_option(OptionSpec::value("seed-nodes"));
        let mut args = vec!["program".to_string(), format!("--p2p-endpoint={endpoint}")];
        if let Some(seeds) = seeds {
            args.push(format!("--seed-nodes={seeds}"));
        }
        let cli = parse_command_line(&args, &desc).unwrap();
        let app = Application::new();
        let genesis = genesis_state.clone();
        app.set_genesis_loader(Box::new(move |db| {
            genesis::apply_genesis(db, &genesis)?;
            Ok(())
        }));
        app.initialize(&dir, OptionsMap::with_command_line(cli)).unwrap();
        app.startup().unwrap();
        app
    };
    let pump = |apps: &[Application], rounds: usize| {
        for _ in 0..rounds {
            for app in apps {
                if let Some(node) = app.p2p_node() {
                    let _ = node.accept_once();
                    node.step();
                }
            }
        }
    };
    let head_block = |app: &Application| -> u32 {
        app.with_chain_database(|db| db.head_block_num()).unwrap_or(0)
    };

    let app1 = start_app("five-node-1", "127.0.0.1:0", None);
    let port1 = app1.p2p_node().unwrap().network_get_info()
        .index("listening_on").unwrap().as_string().unwrap();
    assert!(port1.starts_with("127.0.0.1:"), "{port1}");
    let seeds1 = format!("[\"{port1}\"]");

    let app2 = start_app("five-node-2", "127.0.0.1:0", Some(&seeds1));
    let port2 = app2.p2p_node().unwrap().network_get_info()
        .index("listening_on").unwrap().as_string().unwrap();
    assert_ne!(port1, port2);
    // In a single process the synchronous p2p connect loop would block in
    // its handshake while the peer cannot be pumped; use the cooperative
    // connect that the driver advances with accept/step.
    app2.p2p_node().unwrap()
        .connect_to_endpoint_coop(platform_net::ip::Endpoint::from_string(&port1).unwrap())
        .unwrap();
    let tx_received_a = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let blocks_received_a = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let tx_received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let blocks_received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    app1.p2p_node().unwrap().set_node_delegate(Box::new(RecordingDelegate {
        inner: AppNodeDelegate::new(app1.handle()),
        transactions: tx_received_a.clone(),
        blocks: blocks_received_a.clone(),
    }));
    app2.p2p_node().unwrap().set_node_delegate(Box::new(RecordingDelegate {
        inner: AppNodeDelegate::new(app2.handle()),
        transactions: tx_received.clone(),
        blocks: blocks_received.clone(),
    }));
    pump(&[app1.clone(), app2.clone()], 40);
    let node1 = app1.p2p_node().unwrap();
    assert_eq!(node1.get_connection_count(), 1);
    assert_eq!(node1.get_connected_peers()[0].host.address().to_string(), "127.0.0.1");
    assert_eq!(app2.p2p_node().unwrap().get_connection_count(), 1);
    assert_eq!(head_block(&app1), 0);
    assert_eq!(head_block(&app2), 0);

    // Generate block 1 on db2 with the fixture's null witness key, then
    // broadcast it over P2P to app1.
    let block_1: SignedBlock = app2.with_chain_database_mut(|db| {
        let when = db.get_slot_time(1).unwrap();
        let witness = db.get_scheduled_witness(1).unwrap();
        let key = PrivateKey(init_key.get_secret());
        let block = db.generate_block(
            when, witness, &key,
            u32::MAX & !chain_core::database::Database::SKIP_WITNESS_SIGNATURE,
        ).unwrap();
        db.clear_pending().unwrap();
        block
    }).unwrap();
    assert_eq!(block_1.header.block_num(), 1);
    assert_eq!(head_block(&app2), 1);
    let block_message = BlockMessage::new(block_1.clone()).unwrap();
    app2.p2p_node().unwrap().broadcast(&Message::from_payload(&block_message).unwrap());
    let block_id = ItemHash::from_bytes(*block_1.header.id().unwrap().as_bytes());
    for _ in 0..40 {
        pump(&[app1.clone(), app2.clone()], 1);
        if head_block(&app1) == 1 { break; }
    }
    assert_eq!(head_block(&app1), 1);
    assert!(blocks_received_a.borrow().contains(&block_id));
    assert_eq!(
        app1.with_chain_database(|db| db.head_block_id()).unwrap(),
        block_1.header.id().unwrap()
    );

    // A signed CORE transfer from init0 to init1, pushed on db1 and
    // broadcast; app2's delegate applies it to its own database.
    let trx = {
        use protocol::auth::account::{AccountCreateOperation, AccountOptions};
        let authority = chain_genesis::db_genesis::key_authority(123, init_pub, 123);
        let mut options = AccountOptions::default();
        options.memo_key = init_pub;
        let mut tx = SignedTransaction::default();
        tx.transaction.operations.push(Operation::AccountCreate(AccountCreateOperation {
            registrar: AccountId::new(11).unwrap(),
            referrer: AccountId::new(11).unwrap(),
            referrer_percent: 100,
            name: "five-node-acct".to_string(),
            owner: authority.clone(),
            active: authority,
            options,
            ..AccountCreateOperation::default()
        }));
        tx.transaction.set_expiration(protocol::core::base::TimePointSec::new(1431700000 + 86400));
        let digest: DigestType = tx.sig_digest(&chain_id).unwrap();
        let signature = init_key.sign_compact(digest.as_bytes(), true);
        tx.signatures.push(SignatureType::new(signature.to_bytes()));
        tx
    };
    {
        let pre = PrecomputableTransaction::new(trx.clone());
        app1.with_chain_database_mut(|db| {
            db.push_transaction(&pre, u32::MAX).unwrap();
        }).unwrap();
    }
    app1.p2p_node().unwrap().broadcast_transaction(trx);
    for _ in 0..60 {
        pump(&[app1.clone(), app2.clone()], 1);
        if !tx_received.borrow().is_empty() { break; }
    }
    assert!(!tx_received.borrow().is_empty(), "app2 never received the transaction");
    assert!(tx_received.borrow()[0], "app2 rejected the transaction: {:?}", tx_received.borrow());

    // Late joiners: app3 syncs from app2, app4 connects beside app2 with a
    // distinct listening port, and app5 waits to take over app2's port.
    let seeds2 = format!("[\"{port2}\"]");
    let app3 = start_app("five-node-3", "127.0.0.1:0", Some(&seeds2));
    let app4 = start_app("five-node-4", "127.0.0.1:0", Some(&seeds1));
    let port4 = app4.p2p_node().unwrap().network_get_info()
        .index("listening_on").unwrap().as_string().unwrap();
    assert_ne!(port4, port2);
    app3.p2p_node().unwrap()
        .connect_to_endpoint_coop(platform_net::ip::Endpoint::from_string(&port2).unwrap())
        .unwrap();
    app4.p2p_node().unwrap()
        .connect_to_endpoint_coop(platform_net::ip::Endpoint::from_string(&port1).unwrap())
        .unwrap();
    pump(&[app1.clone(), app2.clone(), app3.clone(), app4.clone()], 80);
    assert!(app3.p2p_node().unwrap().get_connection_count() >= 1);
    assert!(app4.p2p_node().unwrap().get_connection_count() >= 1);
    assert_eq!(head_block(&app3), 1);

    let app5 = start_app("five-node-5", "127.0.0.1:0", Some(&seeds2));
    app5.p2p_node().unwrap()
        .connect_to_endpoint_coop(platform_net::ip::Endpoint::from_string(&port2).unwrap())
        .unwrap();
    pump(&[app1.clone(), app2.clone(), app3.clone(), app4.clone(), app5.clone()], 80);
    assert!(app5.p2p_node().unwrap().get_connection_count() >= 1);
    for app in [&app5, &app4, &app3, &app2, &app1] {
        app.shutdown().unwrap();
    }
}
