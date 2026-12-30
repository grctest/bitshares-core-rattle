//! The services `application_impl::startup` starts after the plugins, the
//! signal handlers, the driver loop and the shutdown.
//!
//! In the C++, `application_impl::startup` opens the database, starts the
//! plugins, then `reset_p2p_node`, `reset_websocket_server` and
//! `reset_websocket_tls_server`. The ported `app-core` `Application::startup`
//! opens the database, starts plugins and sets up P2P through
//! `Application::setup_p2p_node`; `Services::start` adopts that P2P node and
//! starts the websocket and TLS servers, in the same order.
//!
//! `main` then installs SIGINT/SIGTERM/SIGQUIT handlers that fulfil an
//! `fc::promise`, waits on it, logs the signal and returns; the application
//! destructor shuts everything down.
//!
//! ## Deliberate differences
//!
//! - The C++ runs the P2P loops, the witness production loop and the RPC
//!   servers on fc fibers and Asio threads. The port is single-threaded
//!   (`Application` is `Rc`-based and not `Send`), so [`Services::wait_for_signal`]
//!   waits with a timeout and calls [`Services::drive_once`] between
//!   timeouts: one P2P loop pass, the pending RPC messages and the witness
//!   production iteration when its scheduled wakeup has passed.
//! - The signal handlers run on dedicated threads (one `signalfd` each), and
//!   send the caught number through a channel; the C++ shares one
//!   `fc::promise`. The handled signals and their order (SIGINT, SIGTERM and,
//!   when defined, SIGQUIT) are the C++ ones.
//! - `application_impl::shutdown` stops the websocket servers, the plugins,
//!   the P2P node and the database, in that order. [`Services::shutdown`] stops
//!   the RPC server, then `Application::shutdown` (plugins and database), then
//!   the P2P node: the ported application owns the plugin and database steps
//!   together, so the P2P close lands after the database close instead of
//!   before it. The plugin-before-P2P rule that the C++ comment states is
//!   kept.

use std::sync::mpsc;
use std::time::Duration;

use app_core::application::Application;
use app_core::config_util::OptionsMap;
use fc_base::time::TimePoint;
use net_node::node::Node;
use platform_os::signals;
use plugin_witness::witness::WitnessPlugin;

use crate::error::NodeWitnessError;
use crate::options::bool_option;
use crate::p2p;
use crate::rpc::{self, ConnectionState, RpcConnection, RpcServer};

/// `SIGINT` on Linux x86-64.
pub const SIGINT: i32 = 2;
/// `SIGQUIT` on Linux x86-64.
pub const SIGQUIT: i32 = 3;
/// `SIGTERM` on Linux x86-64.
pub const SIGTERM: i32 = 15;

/// The signals `main` handles, in the C++ registration order.
pub const HANDLED_SIGNALS: [i32; 3] = [SIGINT, SIGTERM, SIGQUIT];

/// How long the driver sleeps between two passes while waiting for a signal.
pub const DRIVE_INTERVAL: Duration = Duration::from_millis(10);

/// How many queued RPC messages one connection may handle per driver pass, so
/// a busy client cannot starve the signal check.
pub const RPC_MESSAGES_PER_PASS: usize = 16;

/// The `wlog` text of the C++ signal handler for a caught signal.
pub fn caught_signal_message(signal: i32) -> Option<&'static str> {
    match signal {
        SIGINT => Some("Caught SIGINT, attempting to exit cleanly"),
        SIGTERM => Some("Caught SIGTERM, attempting to exit cleanly"),
        SIGQUIT => Some("Caught SIGQUIT, attempting to exit cleanly"),
        _ => None,
    }
}

/// The running services of one witness node.
pub struct Services {
    app: Application,
    p2p: Option<Node>,
    rpc: Option<RpcServer>,
    /// The `rpc-tls-endpoint` server, when TLS is configured.
    tls_rpc: Option<RpcServer>,
    rpc_connections: Vec<RpcConnection>,
    shutdown_done: bool,
}

impl Services {
    /// The `startup` tail: the P2P node, then the websocket servers.
    pub fn start(app: Application, options: &OptionsMap) -> Result<Services, NodeWitnessError> {
        let enable_p2p_network = bool_option(options, "enable-p2p-network", true)?;
        let p2p = if enable_p2p_network && !app.is_plugin_enabled("delayed_node") {
            match app.p2p_node() {
                Some(node) => Some(node),
                None => Some(p2p::reset_p2p_node(&app, options)?),
            }
        } else {
            None
        };
        let rpc = rpc::reset_websocket_server(&app, options)?;
        let tls_rpc = rpc::reset_websocket_tls_server(&app, options)?;
        Ok(Services {
            app,
            p2p,
            rpc,
            tls_rpc,
            rpc_connections: Vec::new(),
            shutdown_done: false,
        })
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// The P2P node, when the network is enabled.
    pub fn p2p_node(&self) -> Option<&Node> {
        self.p2p.as_ref()
    }

    /// The websocket RPC server, when `rpc-endpoint` is set.
    pub fn rpc_server(&self) -> Option<&RpcServer> {
        self.rpc.as_ref()
    }

    /// The TLS websocket RPC server, when `rpc-tls-endpoint` and
    /// `server-pem` are set.
    pub fn tls_rpc_server(&self) -> Option<&RpcServer> {
        self.tls_rpc.as_ref()
    }

    /// The accepted RPC connections.
    pub fn rpc_connections(&self) -> &[RpcConnection] {
        &self.rpc_connections
    }

    /// One pass of every driver loop.
    pub fn drive_once(&mut self) {
        if let Some(node) = &self.p2p {
            node.run_loops_once();
        }
        // `app.drive_one_step` accepts incoming P2P connections, advances
        // cooperative handshakes and active peer I/O, runs the witness
        // production tick and delivers the recorded notifications to plugins
        // and API subscribers.
        self.app.drive_one_step();
        self.drive_rpc();
    }

    /// Accept what is waiting and serve one message on every connection.
    fn drive_rpc(&mut self) {
        for server in [&mut self.rpc, &mut self.tls_rpc].into_iter().flatten() {
            loop {
                match server.accept_once() {
                    Ok(Some(connection)) => self.rpc_connections.push(connection),
                    Ok(None) => break,
                    Err(error) => {
                        fc_base::fc_wlog!(
                            fc_base::log::logger::Logger::get("default"),
                            "RPC accept failed: ${e}",
                            ("e", error.to_string())
                        );
                        break;
                    }
                }
            }
        }

        let mut keep = Vec::new();
        for mut connection in std::mem::take(&mut self.rpc_connections) {
            let mut closed = false;
            for _ in 0..RPC_MESSAGES_PER_PASS {
                match connection.serve_once() {
                    Ok(ConnectionState::Handled) => {}
                    Ok(ConnectionState::Idle) => break,
                    Ok(ConnectionState::Closed) => {
                        closed = true;
                        break;
                    }
                    Err(error) => {
                        fc_base::fc_wlog!(
                            fc_base::log::logger::Logger::get("default"),
                            "RPC connection failed: ${e}",
                            ("e", error.to_string())
                        );
                        closed = true;
                        break;
                    }
                }
            }
            if !closed {
                keep.push(connection);
            }
        }
        self.rpc_connections = keep;
    }

    /// One witness production iteration when its scheduled wakeup passed.
    ///
    /// The C++ schedules `block_production_loop` with `fc::schedule`; the
    /// plugin port exposes the wakeup time and one iteration instead.
    fn drive_block_production(&self) {
        if !self.app.is_plugin_enabled("witness") {
            return;
        }
        let now = TimePoint::now();
        let result = self
            .app
            .with_plugin_as::<WitnessPlugin, _>("witness", |plugin| match plugin.scheduled_wakeup()
            {
                Some(wakeup) if wakeup <= now => Some(plugin.block_production_loop_at(now)),
                _ => None,
            });
        match result {
            Ok(_) => {}
            Err(error) => {
                fc_base::fc_elog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Witness plugin error: ${e}",
                    ("e", error.to_string())
                );
            }
        }
    }

    /// Install the signal handlers and wait for one, driving the services in
    /// between. Returns the signal number.
    pub fn wait_for_signal(&mut self) -> Result<i32, NodeWitnessError> {
        let (sender, receiver) = mpsc::channel();
        let mut threads = Vec::new();
        for signal in HANDLED_SIGNALS {
            let sender = sender.clone();
            let handler = signals::set_signal_handler(
                move |number| {
                    let _ = sender.send(number);
                },
                signal,
            )?;
            threads.push(std::thread::spawn(move || {
                let mut handler = handler;
                let _ = handler.wait();
            }));
        }
        drop(sender);

        let caught = loop {
            match receiver.recv_timeout(DRIVE_INTERVAL) {
                Ok(signal) => {
                    // The C++ logs this inside the signal handler.
                    if let Some(message) = caught_signal_message(signal) {
                        fc_base::fc_wlog!(
                            fc_base::log::logger::Logger::get("default"),
                            "${message}",
                            ("message", message.to_string())
                        );
                    }
                    break signal;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => self.drive_once(),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(NodeWitnessError::Io(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "no signal handler is alive",
                    )))
                }
            }
        };
        // The handler threads are blocked in `wait`; detach them. The
        // process is about to exit.
        drop(threads);
        Ok(caught)
    }

    /// The C++ `application_impl::shutdown`, in the order described above.
    pub fn shutdown(&mut self) -> Result<(), NodeWitnessError> {
        if self.shutdown_done {
            return Ok(());
        }
        self.rpc_connections.clear();
        if let Some(mut server) = self.rpc.take() {
            server.close();
        }
        if let Some(mut server) = self.tls_rpc.take() {
            server.close();
        }
        let result = self.app.shutdown();
        // Close the P2P node even when a plugin failed, as the C++ destructor
        // would.
        if let Some(node) = self.p2p.take() {
            node.close();
        }
        self.shutdown_done = true;
        result.map_err(NodeWitnessError::from)
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use app_core::application::ApplicationState;
    use app_core::config_util::load_configuration_options;
    use chain_core::database::{ChainError, Database};
    use chain_core::history::BlockSummaryObject;
    use chain_core::prelude::ObjectIdType;
    use protocol::auth::compat::PublicKey;
    use protocol::types::ids::WitnessId;
    use util_misc::key_conversion::key_to_wif;
    use util_misc::program_options::{parse_command_line, OptionSpec, OptionsDescription};

    use crate::rpc::{DEFAULT_PROXY_FORWARDED_FOR_HEADER, DEFAULT_RPC_ENDPOINT};

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "node-witness-services-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn load_genesis(database: &mut Database) -> Result<(), ChainError> {
        use chain_core::asset::{AssetDynamicDataObject, AssetObject};
        use chain_core::global::{
            ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
        };
        use chain_core::governance::WitnessScheduleObject;
        database.create::<GlobalPropertyObject, _>(|_| {})?;
        database.create::<DynamicGlobalPropertyObject, _>(|_| {})?;
        database.create::<AssetObject, _>(|_| {})?;
        database.create::<AssetDynamicDataObject, _>(|_| {})?;
        database.create::<ChainPropertyObject, _>(|_| {})?;
        database.create::<WitnessScheduleObject, _>(|_| {})?;
        Ok(())
    }

    /// An application with the witness plugin started and a database.
    fn started_app(name: &str) -> (Application, PathBuf) {
        let dir = temp_dir(name);
        let app = Application::new();
        crate::plugins::register_plugins(&app).unwrap();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &cfg, &mut options).unwrap();
        crate::plugins::enable_plugins(&app, &crate::plugins::default_plugins()).unwrap();
        app.set_genesis_loader(Box::new(load_genesis));
        app.initialize(&dir, options).unwrap();
        app.startup().unwrap();
        (app, dir)
    }

    #[test]
    fn signal_messages_match_the_cpp() {
        assert_eq!(
            caught_signal_message(SIGINT),
            Some("Caught SIGINT, attempting to exit cleanly")
        );
        assert_eq!(
            caught_signal_message(SIGTERM),
            Some("Caught SIGTERM, attempting to exit cleanly")
        );
        assert_eq!(
            caught_signal_message(SIGQUIT),
            Some("Caught SIGQUIT, attempting to exit cleanly")
        );
        assert_eq!(caught_signal_message(9), None);
    }

    #[test]
    fn start_disables_p2p_when_asked_and_opens_no_rpc() {
        let (app, _dir) = started_app("p2p-off");
        let description = OptionsDescription::new("test").add_option(
            util_misc::program_options::OptionSpec::value("enable-p2p-network")
                .implicit_value("true"),
        );
        let argv: Vec<String> = ["witness_node", "--enable-p2p-network=false"]
            .iter()
            .map(|arg| arg.to_string())
            .collect();
        let options = OptionsMap::with_command_line(
            util_misc::program_options::parse_command_line(&argv, &description).unwrap(),
        );
        let mut services = Services::start(app, &options).unwrap();
        assert!(services.p2p_node().is_none());
        assert!(services.rpc_server().is_none());
        // Driving with no services is harmless.
        services.drive_once();
        services.shutdown().unwrap();
        assert_eq!(services.app().state(), ApplicationState::ShutDown);
        // Idempotent.
        services.shutdown().unwrap();
    }

    #[test]
    fn the_service_driver_serves_a_wallet_remote_over_websocket() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let (app, _dir) = started_app("wallet-remote");
        let description = OptionsDescription::new("test")
            .add_option(
                util_misc::program_options::OptionSpec::value("enable-p2p-network")
                    .implicit_value("true"),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("rpc-endpoint")
                    .implicit_value(DEFAULT_RPC_ENDPOINT),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("proxy-forwarded-for-header")
                    .implicit_value(DEFAULT_PROXY_FORWARDED_FOR_HEADER),
            );
        let argv: Vec<String> = [
            "witness_node",
            "--enable-p2p-network=false",
            "--rpc-endpoint=127.0.0.1:0",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let options = OptionsMap::with_command_line(
            util_misc::program_options::parse_command_line(&argv, &description).unwrap(),
        );
        let mut services = Services::start(app, &options).unwrap();
        let port = services
            .rpc_server()
            .unwrap()
            .local_endpoint()
            .unwrap()
            .port();
        let (sender, receiver) = mpsc::channel();
        let client = std::thread::spawn(move || {
            use wallet_api::remote::RemoteNode;
            let remote = wallet_api::websocket::WebsocketRemote::connect(
                &format!("ws://127.0.0.1:{port}"),
                "",
                "",
            )
            .unwrap();
            let count = remote.get_account_count().unwrap();
            sender.send(count).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let count = loop {
            if let Ok(count) = receiver.try_recv() {
                break count;
            }
            services.drive_once();
            assert!(Instant::now() < deadline, "the RPC client did not finish");
            std::thread::sleep(Duration::from_millis(1));
        };
        client.join().unwrap();
        assert_eq!(count, 0);
        services.shutdown().unwrap();
    }

    #[test]
    fn the_delayed_node_plugin_disables_p2p() {
        let (app, _dir) = started_app("delayed");
        app.enable_plugin("delayed_node").unwrap();
        let options = OptionsMap::new();
        let services = Services::start(app, &options).unwrap();
        assert!(services.p2p_node().is_none());
    }

    const BLOCK_SECRET: [u8; 32] = [7u8; 32];

    fn block_signing_key() -> PublicKey {
        protocol::core::transaction::PrivateKey(BLOCK_SECRET)
            .public_key()
            .expect("the test secret is a valid secp256k1 key")
    }

    fn block_private_key_pair() -> String {
        format!(
            "[\"{}\", \"{}\"]",
            block_signing_key().to_base58(),
            key_to_wif(&BLOCK_SECRET)
        )
    }

    /// Genesis shared by the two test nodes: one witness (1.6.0) with the
    /// block signing key, a one-witness schedule, and a controlled start time.
    fn load_two_node_genesis(
        database: &mut Database,
        genesis_time: u32,
        signing_key: PublicKey,
    ) -> Result<(), ChainError> {
        use chain_core::asset::{AssetDynamicDataObject, AssetObject};
        use chain_core::global::{
            ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
        };
        use chain_core::governance::{WitnessObject, WitnessScheduleObject};

        database.create::<GlobalPropertyObject, _>(|_| {})?;
        database.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = chain_core::helpers::TimePointSec::new(genesis_time);
            dynamic.next_maintenance_time = chain_core::helpers::TimePointSec::new(u32::MAX);
        })?;
        database.create::<AssetObject, _>(|_| {})?;
        database.create::<AssetDynamicDataObject, _>(|_| {})?;
        database.create::<ChainPropertyObject, _>(|_| {})?;
        database.create::<WitnessScheduleObject, _>(|_| {})?;
        database.create::<WitnessObject, _>(|witness| witness.signing_key = signing_key)?;
        for num in 0..16u64 {
            let mut summary = BlockSummaryObject::default();
            summary.base.id = ObjectIdType::new(2, 8, num).unwrap();
            database.insert(Box::new(summary))?;
        }
        database.modify::<WitnessScheduleObject, _>(
            ObjectIdType::new(2, 12, 0).unwrap(),
            |schedule| {
                schedule.current_shuffled_witnesses = vec![WitnessId::new(0).unwrap()];
            },
        )?;
        Ok(())
    }

    fn node_options(args: &[String]) -> OptionsMap {
        let description = OptionsDescription::new("test")
            .add_option(OptionSpec::value("enable-p2p-network").implicit_value("true"))
            .add_option(OptionSpec::value("seed-nodes"))
            .add_option(OptionSpec::value("seed-node"))
            .add_option(OptionSpec::value("p2p-endpoint"))
            .add_option(OptionSpec::value("rpc-endpoint"))
            .add_option(OptionSpec::value("proxy-forwarded-for-header"))
            .add_option(OptionSpec::value("io-threads"))
            .add_option(OptionSpec::flag("enable-stale-production"))
            .add_option(OptionSpec::value("required-participation"))
            .add_option(OptionSpec::value("witness-id"))
            .add_option(OptionSpec::value("private-key"));
        let mut argv = vec!["witness_node".to_string()];
        argv.extend(args.iter().cloned());
        OptionsMap::with_command_line(parse_command_line(&argv, &description).unwrap())
    }

    fn started_node(
        name: &str,
        args: &[String],
        genesis_time: u32,
        signing_key: PublicKey,
    ) -> (Services, PathBuf) {
        let dir = temp_dir(name);
        let app = Application::new();
        crate::plugins::register_plugins(&app).unwrap();
        crate::plugins::enable_plugins(&app, &crate::plugins::default_plugins()).unwrap();
        app.set_genesis_loader(Box::new(move |database| {
            load_two_node_genesis(database, genesis_time, signing_key)
        }));
        let options = node_options(args);
        app.initialize(&dir, options.clone()).unwrap();
        app.startup().unwrap();
        let services = Services::start(app, &options).unwrap();
        (services, dir)
    }

    #[test]
    fn two_nodes_produce_and_serve_rpc_while_their_workers_are_blocked() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let signing_key = block_signing_key();
        let genesis_time = TimePoint::now().sec_since_epoch();
        let pair = block_private_key_pair();
        let producer_args = vec![
            "--enable-p2p-network".to_string(),
            "--p2p-endpoint".to_string(),
            "127.0.0.1:0".to_string(),
            "--seed-nodes".to_string(),
            "[]".to_string(),
            "--rpc-endpoint".to_string(),
            "127.0.0.1:0".to_string(),
            "--io-threads".to_string(),
            "1".to_string(),
            "--enable-stale-production".to_string(),
            "--required-participation".to_string(),
            "0".to_string(),
            "--witness-id".to_string(),
            "\"1.6.0\"".to_string(),
            "--private-key".to_string(),
            pair,
        ];
        let (mut producer, _producer_dir) =
            started_node("two-node-producer", &producer_args, genesis_time, signing_key);
        let producer_endpoint = producer
            .p2p_node()
            .unwrap()
            .get_actual_listening_endpoint();

        let peer_args = vec![
            "--enable-p2p-network".to_string(),
            "--p2p-endpoint".to_string(),
            "127.0.0.1:0".to_string(),
            "--seed-nodes".to_string(),
            format!("[\"{}\"]", producer_endpoint),
            "--rpc-endpoint".to_string(),
            "127.0.0.1:0".to_string(),
            "--io-threads".to_string(),
            "1".to_string(),
        ];
        let (mut peer, _peer_dir) =
            started_node("two-node-peer", &peer_args, genesis_time, signing_key);
        let peer_rpc_port = peer
            .rpc_server()
            .unwrap()
            .local_endpoint()
            .unwrap()
            .port();

        // Both peers run behind a low token bucket.
        producer
            .p2p_node()
            .unwrap()
            .set_total_bandwidth_limit(2_000, 2_000);
        peer.p2p_node()
            .unwrap()
            .set_total_bandwidth_limit(2_000, 2_000);

        // Finish the cooperative connect loop and handshake before blocking
        // the workers, so the remaining progress is driven by normal loops.
        let deadline = Instant::now() + Duration::from_secs(10);
        while producer.p2p_node().unwrap().get_connection_count() == 0
            || peer.p2p_node().unwrap().get_connection_count() == 0
        {
            producer.drive_once();
            peer.drive_once();
            assert!(
                Instant::now() < deadline,
                "the two nodes did not connect through the normal connect loop"
            );
            std::thread::sleep(Duration::from_millis(1));
        }

        // Occupy each application's only io-threads worker.
        let producer_finished = Arc::new(AtomicBool::new(false));
        let peer_finished = Arc::new(AtomicBool::new(false));
        let (producer_started_tx, producer_started_rx) = mpsc::channel();
        let (producer_release_tx, producer_release_rx) = mpsc::channel::<()>();
        let (peer_started_tx, peer_started_rx) = mpsc::channel();
        let (peer_release_tx, peer_release_rx) = mpsc::channel::<()>();
        let finished = Arc::clone(&producer_finished);
        assert!(producer.app().post_io_job(move || {
            let _ = producer_started_tx.send(());
            let _ = producer_release_rx.recv();
            finished.store(true, Ordering::SeqCst);
        }));
        let finished = Arc::clone(&peer_finished);
        assert!(peer.app().post_io_job(move || {
            let _ = peer_started_tx.send(());
            let _ = peer_release_rx.recv();
            finished.store(true, Ordering::SeqCst);
        }));
        producer_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("producer worker started the blocking job");
        peer_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("peer worker started the blocking job");

        // A third connection is a JSON-RPC client on the peer node.
        let (head_tx, head_rx) = mpsc::channel();
        let client = std::thread::spawn(move || {
            use wallet_api::remote::RemoteNode;
            let endpoint = format!("ws://127.0.0.1:{peer_rpc_port}");
            let remote = match wallet_api::websocket::WebsocketRemote::connect(&endpoint, "", "") {
                Ok(remote) => remote,
                Err(error) => {
                    let _ = head_tx.send(Err(format!("RPC connect failed: {error}")));
                    return;
                }
            };
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match remote.get_dynamic_global_properties() {
                    Ok(properties) => {
                        let head = properties
                            .get_object()
                            .ok()
                            .and_then(|object| object.get("head_block_number"))
                            .and_then(|value| value.as_uint64().ok())
                            .unwrap_or(0);
                        if head > 0 {
                            let _ = head_tx.send(Ok(head));
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = head_tx.send(Err(format!("RPC call failed: {error}")));
                        return;
                    }
                }
                if Instant::now() >= deadline {
                    let _ = head_tx.send(Err("RPC client timed out waiting for a block".to_string()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });

        // Drive P2P, block production and RPC until the peer reports a block,
        // while both workers are still blocked.
        let deadline = Instant::now() + Duration::from_secs(20);
        let result = loop {
            match head_rx.try_recv() {
                Ok(result) => break result,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err("RPC client stopped without a result".to_string())
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            let started = Instant::now();
            producer.drive_once();
            peer.drive_once();
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_secs(1),
                "a driver tick stalled for {elapsed:?} while a worker was blocked"
            );
            assert!(!producer_finished.load(Ordering::SeqCst));
            assert!(!peer_finished.load(Ordering::SeqCst));
            if Instant::now() >= deadline {
                break Err("the nodes did not produce and propagate a block".to_string());
            }
            std::thread::sleep(Duration::from_millis(1));
        };

        // Release the workers only after the observation ended.
        let _ = producer_release_tx.send(());
        let _ = peer_release_tx.send(());
        let join_deadline = Instant::now() + Duration::from_secs(2);
        while !client.is_finished() && Instant::now() < join_deadline {
            producer.drive_once();
            peer.drive_once();
            std::thread::sleep(Duration::from_millis(1));
        }
        if client.is_finished() {
            client.join().unwrap();
        }

        let peer_head = peer
            .app()
            .with_chain_database(|database| database.head_block_num())
            .unwrap_or(0);
        let producer_head = producer
            .app()
            .with_chain_database(|database| database.head_block_num())
            .unwrap_or(0);
        producer.shutdown().unwrap();
        peer.shutdown().unwrap();

        let rpc_head = result.expect("the RPC client must observe the block");
        assert!(rpc_head >= 1, "RPC head {rpc_head}");
        assert!(producer_head >= 1, "producer head {producer_head}");
        assert!(peer_head >= 1, "peer head {peer_head}");
        assert!(
            producer_head >= peer_head,
            "producer head {producer_head} is behind peer head {peer_head}"
        );
    }
}
