//! Port of `libraries/plugins/delayed_node/include/graphene/delayed_node/delayed_node_plugin.hpp`
//! and `delayed_node_plugin.cpp`.
//!
//! [`DelayedNodePlugin`] is the C++ `delayed_node_plugin`:
//!
//! - `plugin_set_program_options` declares `trusted-node`, the RPC endpoint
//!   of a trusted validating node;
//! - `plugin_initialize` requires it and builds `ws://<endpoint>`;
//! - `plugin_startup` connects and starts the mainloop;
//! - the mainloop notices a new remote head and
//!   [`sync_with_trusted_node`](DelayedNodePlugin::sync_with_trusted_node)
//!   pushes blocks up to the trusted node's last irreversible block.
//!
//! ## Deliberate differences
//!
//! - The C++ starts the mainloop with `fc::async` and sleeps 296645
//!   microseconds between passes. The embedder drives
//!   [`DelayedNodePlugin::mainloop_once`] through `on_tick`, which enforces
//!   the same 296645-microsecond interval before each pass.
//! - `fc::schedule(connect, now + 5s)` becomes
//!   [`DelayedNodePlugin::reconnect_at`], a timestamp for the embedder.
//! - `fc::http::websocket_client`/`websocket_api_connection`/
//!   `fc::api<database_api>` are the [`rpc_client`] module's
//!   [`WebsocketDatabaseApi`](crate::rpc_client::WebsocketDatabaseApi) and
//!   [`RemoteDatabaseApi`](crate::rpc_client::RemoteDatabaseApi).
//! - `fc::exception` becomes [`DelayedNodeError`].

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use app_core::application::Application;
use app_core::config_util::{OptionsMap, add_option};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::database::{ChainError, Database};
use chain_core::global::DynamicGlobalPropertyObject;
use fc_base::time::TimePoint;
use fc_base::variant::Variant;
use protocol::types::hash_types::BlockIdType;
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::rpc_client::{
    RemoteDatabaseApi, RpcError, WebsocketDatabaseApi, block_id_from_callback,
};

/// The retry delay of `connection_failed()`: 5 seconds.
pub const RECONNECT_DELAY_SECONDS: u32 = 5;

/// The mainloop sleep: 296645 microseconds, a little over 3Hz.
pub const MAINLOOP_SLEEP_MICROSECONDS: i64 = 296_645;

/// The failures of the delayed node plugin.
#[derive(Debug)]
pub enum DelayedNodeError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// An option could not be read.
    Options(util_misc::program_options::OptionsError),
    /// A plugin error from the inherited base.
    Plugin(PluginError),
    /// The chain database failed.
    Chain(ChainError),
    /// The RPC client failed.
    Rpc(RpcError),
    /// `plugin_initialize` was not called.
    NotInitialized,
    /// The remote API is not connected.
    MissingDatabaseApi,
    /// The application has no chain database.
    NoDatabase,
}

impl std::fmt::Display for DelayedNodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DelayedNodeError::Assert(message) => write!(f, "assert_exception: {message}"),
            DelayedNodeError::Options(error) => write!(f, "{error}"),
            DelayedNodeError::Plugin(error) => write!(f, "{error}"),
            DelayedNodeError::Chain(error) => write!(f, "{error}"),
            DelayedNodeError::Rpc(error) => write!(f, "{error}"),
            DelayedNodeError::NotInitialized => {
                write!(f, "delayed node plugin is not initialized")
            }
            DelayedNodeError::MissingDatabaseApi => {
                write!(f, "the trusted node connection is not open")
            }
            DelayedNodeError::NoDatabase => write!(f, "chain database is not operational"),
        }
    }
}

impl std::error::Error for DelayedNodeError {}

impl From<util_misc::program_options::OptionsError> for DelayedNodeError {
    fn from(error: util_misc::program_options::OptionsError) -> Self {
        DelayedNodeError::Options(error)
    }
}

impl From<PluginError> for DelayedNodeError {
    fn from(error: PluginError) -> Self {
        DelayedNodeError::Plugin(error)
    }
}

impl From<ChainError> for DelayedNodeError {
    fn from(error: ChainError) -> Self {
        DelayedNodeError::Chain(error)
    }
}

impl From<RpcError> for DelayedNodeError {
    fn from(error: RpcError) -> Self {
        DelayedNodeError::Rpc(error)
    }
}

/// `delayed_node_plugin_impl`: the connection state.
pub struct DelayedNodePluginImpl {
    /// `remote_endpoint`.
    pub remote_endpoint: String,
    /// `database_api`: the remote API (it owns the websocket connection).
    pub database_api: Option<Box<dyn RemoteDatabaseApi>>,
    /// `last_received_remote_head`, shared with the block-applied callback.
    pub last_received_remote_head: Rc<RefCell<BlockIdType>>,
    /// `last_processed_remote_head`.
    pub last_processed_remote_head: BlockIdType,
    /// `client_connection_closed`: the closed signal's state.
    pub client_connection_closed: bool,
    /// The scheduled reconnect time, in place of `fc::schedule`.
    pub reconnect_at: Option<TimePoint>,
    /// The next time `mainloop_once` may run (`fc::usleep(296645)`).
    pub next_mainloop_at: Option<TimePoint>,
}

impl DelayedNodePluginImpl {
    fn new(remote_endpoint: String) -> Self {
        DelayedNodePluginImpl {
            remote_endpoint,
            database_api: None,
            last_received_remote_head: Rc::new(RefCell::new(BlockIdType::default())),
            last_processed_remote_head: BlockIdType::default(),
            client_connection_closed: false,
            reconnect_at: None,
            next_mainloop_at: None,
        }
    }
}

/// `graphene::delayed_node::delayed_node_plugin`.
pub struct DelayedNodePlugin {
    base: Plugin,
    my: Option<DelayedNodePluginImpl>,
}

impl DelayedNodePlugin {
    /// `delayed_node_plugin(application&)`.
    pub fn new(app: ApplicationHandle) -> Self {
        DelayedNodePlugin {
            base: Plugin::new(app),
            my: None,
        }
    }

    /// The inherited base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// The impl state (`my`), once initialized.
    pub fn implementation(&self) -> Option<&DelayedNodePluginImpl> {
        self.my.as_ref()
    }

    /// The impl state, mutably.
    pub fn implementation_mut(&mut self) -> Option<&mut DelayedNodePluginImpl> {
        self.my.as_mut()
    }

    /// `remote_endpoint`, once initialized.
    pub fn remote_endpoint(&self) -> Option<&str> {
        self.my.as_ref().map(|my| my.remote_endpoint.as_str())
    }

    /// The scheduled reconnect time.
    pub fn reconnect_at(&self) -> Option<TimePoint> {
        self.my.as_ref().and_then(|my| my.reconnect_at)
    }

    /// The last remote head received through the block-applied callback.
    pub fn last_received_remote_head(&self) -> BlockIdType {
        self.my
            .as_ref()
            .map(|my| *my.last_received_remote_head.borrow())
            .unwrap_or_default()
    }

    /// The last remote head processed by the mainloop.
    pub fn last_processed_remote_head(&self) -> BlockIdType {
        self.my
            .as_ref()
            .map(|my| my.last_processed_remote_head)
            .unwrap_or_default()
    }

    /// Make the received block-applied callback head visible to the test
    /// (the callback writes the shared cell in production).
    pub fn set_last_received_remote_head(&mut self, head: BlockIdType) {
        if let Some(my) = self.my.as_mut() {
            *my.last_received_remote_head.borrow_mut() = head;
        }
    }

    /// Install an already built remote API, as `connect` does after the
    /// websocket handshake, and register the block-applied callback.
    pub fn connect_with(
        &mut self,
        mut api: Box<dyn RemoteDatabaseApi>,
    ) -> Result<(), DelayedNodeError> {
        let my = self.my.as_mut().ok_or(DelayedNodeError::NotInitialized)?;
        let received = Rc::clone(&my.last_received_remote_head);
        api.set_block_applied_callback(Box::new(move |variant: &Variant| {
            if let Ok(block_id) = block_id_from_callback(variant) {
                *received.borrow_mut() = block_id;
            }
        }))?;
        my.database_api = Some(api);
        my.client_connection_closed = false;
        my.reconnect_at = None;
        Ok(())
    }

    /// `connect()`: open the websocket endpoint and install the API.
    ///
    /// A failure logs and calls [`DelayedNodePlugin::connection_failed`],
    /// as the C++ catch does.
    pub fn connect(&mut self) {
        match self.try_connect() {
            Ok(()) => {}
            Err(error) => {
                fc_base::fc_wlog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Error while connecting: ${e}",
                    ("e", error.to_string())
                );
                self.connection_failed();
            }
        }
    }

    /// [`DelayedNodePlugin::connect`] without the catch.
    pub fn try_connect(&mut self) -> Result<(), DelayedNodeError> {
        let endpoint = self
            .my
            .as_ref()
            .ok_or(DelayedNodeError::NotInitialized)?
            .remote_endpoint
            .clone();
        let api = WebsocketDatabaseApi::connect(&endpoint)?;
        self.connect_with(Box::new(api))
    }

    /// `connection_failed()`: drop the pending head, log, and schedule a
    /// retry 5 seconds later.
    pub fn connection_failed(&mut self) {
        if let Some(my) = self.my.as_mut() {
            *my.last_received_remote_head.borrow_mut() = my.last_processed_remote_head;
            my.client_connection_closed = true;
            my.reconnect_at =
                Some(TimePoint::now() + fc_base::time::seconds(i64::from(RECONNECT_DELAY_SECONDS)));
        }
        fc_base::fc_elog!(
            fc_base::log::logger::Logger::get("default"),
            "Connection to trusted node failed; retrying in 5 seconds..."
        );
    }

    /// `sync_with_trusted_node()`: push blocks until the trusted node's last
    /// irreversible block is reached.
    pub fn sync_with_trusted_node(&mut self) -> Result<(), DelayedNodeError> {
        let app = self.base.app();
        let my = self.my.as_mut().ok_or(DelayedNodeError::NotInitialized)?;
        let api = my
            .database_api
            .as_mut()
            .ok_or(DelayedNodeError::MissingDatabaseApi)?;
        match app.with_chain_database_mut(|db| sync_loop(db, api.as_mut())) {
            Some(result) => result,
            None => Err(DelayedNodeError::NoDatabase),
        }
    }

    /// One pass of `mainloop()`: if the remote head changed, sync and mark it
    /// processed.
    ///
    /// Returns whether it synced.
    pub fn mainloop_once(&mut self) -> Result<bool, DelayedNodeError> {
        let my = self.my.as_mut().ok_or(DelayedNodeError::NotInitialized)?;
        if *my.last_received_remote_head.borrow() == my.last_processed_remote_head {
            return Ok(false);
        }

        match self.sync_with_trusted_node() {
            Ok(()) => {
                let my = self.my.as_mut().expect("still initialized");
                my.last_processed_remote_head = *my.last_received_remote_head.borrow();
                Ok(true)
            }
            Err(error) => {
                // The C++ mainloop catches and logs, then retries.
                fc_base::fc_elog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Error during connection: ${e}",
                    ("e", error.to_string())
                );
                Err(error)
            }
        }
    }
}

/// The body of `sync_with_trusted_node`, with the database and remote API.
pub fn sync_loop(
    db: &mut Database,
    api: &mut dyn RemoteDatabaseApi,
) -> Result<(), DelayedNodeError> {
    let mut synced_blocks: u32 = 0;
    let mut pass_count: u32 = 0;
    loop {
        let remote_dpo: DynamicGlobalPropertyObject = api.get_dynamic_global_properties()?;
        if remote_dpo.last_irreversible_block_num <= db.head_block_num() {
            if remote_dpo.last_irreversible_block_num < db.head_block_num() {
                fc_base::fc_wlog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Trusted node seems to be behind delayed node"
                );
            }
            if synced_blocks > 1 {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Delayed node finished syncing ${n} blocks in ${k} passes",
                    ("n", synced_blocks.to_string()),
                    ("k", pass_count.to_string())
                );
            }
            break;
        }
        pass_count += 1;
        while remote_dpo.last_irreversible_block_num > db.head_block_num() {
            let block = api.get_block(db.head_block_num() + 1)?;
            // TODO: during sync, decouple requesting blocks from
            // preprocessing + applying them.
            let block = block.ok_or_else(|| {
                DelayedNodeError::Assert(
                    "Trusted node claims it has blocks it doesn't actually have.".to_string(),
                )
            })?;
            fc_base::fc_ilog!(
                fc_base::log::logger::Logger::get("default"),
                "Pushing block #${n}",
                ("n", block.header.block_num().to_string())
            );
            db.precompute_parallel_block(&block, Database::SKIP_NOTHING)?;
            db.push_block(&block, Database::SKIP_NOTHING)?;
            synced_blocks += 1;
        }
    }
    Ok(())
}

impl AbstractPlugin for DelayedNodePlugin {
    fn plugin_name(&self) -> String {
        "delayed_node".to_string()
    }

    fn plugin_description(&self) -> String {
        // The C++ does not override plugin_description().
        String::new()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let option = OptionSpec::value("trusted-node")
            .describe("RPC endpoint of a trusted validating node (required for delayed_node)");
        add_option(command_line_options, option.clone());
        add_option(config_file_options, option);
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        if options.count("trusted-node") == 0 {
            return Err(PluginError::assert(
                "trusted-node is required for the delayed_node plugin",
            ));
        }
        let endpoint = options.get::<String>("trusted-node")?.unwrap_or_default();
        self.my = Some(DelayedNodePluginImpl::new(format!("ws://{endpoint}")));
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        // The C++ starts the mainloop with fc::async here; the application's
        // driver loop calls on_tick() for the same effect.
        self.connect();
        Ok(())
    }

    fn on_tick(&mut self) -> Result<(), PluginError> {
        let (connection_closed, reconnect_due) = match &self.my {
            Some(my) => (
                my.client_connection_closed,
                my.reconnect_at
                    .map(|at| TimePoint::now() >= at)
                    .unwrap_or(false),
            ),
            None => return Ok(()),
        };
        if connection_closed {
            if reconnect_due {
                self.connect();
            }
            return Ok(());
        }
        let now = TimePoint::now();
        let mainloop_due = self
            .my
            .as_ref()
            .and_then(|my| my.next_mainloop_at)
            .map(|at| now >= at)
            .unwrap_or(true);
        if !mainloop_due {
            return Ok(());
        }
        if let Some(my) = self.my.as_mut() {
            my.next_mainloop_at = Some(now + fc_base::time::Microseconds::new(MAINLOOP_SLEEP_MICROSECONDS));
        }
        if let Err(error) = self.mainloop_once() {
            fc_base::fc_elog!(
                fc_base::log::logger::Logger::get("default"),
                "Error during connection: ${e}",
                ("e", error.to_string())
            );
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use app_core::plugin::PluginRegistry;
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use chain_core::global::{ChainPropertyObject, GlobalPropertyObject};
    use chain_core::governance::{WitnessObject, WitnessScheduleObject};
    use chain_core::history::BlockSummaryObject;
    use chain_core::prelude::ObjectIdType;
    use chain_types::impl_ids::WitnessScheduleId;
    use fc_base::variant::ToVariant;
    use platform_crypto::ecc::PrivateKey;
    use protocol::auth::compat::PublicKey;
    use protocol::core::block::SignedBlock;
    use protocol::types::ids::WitnessId;
    use util_misc::program_options::parse_command_line;

    /// A temporary directory that removes itself.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "plugin-delayed-node-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    const BLOCK_SECRET: [u8; 32] = [7u8; 32];

    fn block_private_key() -> PrivateKey {
        PrivateKey::from_bytes(&BLOCK_SECRET).unwrap()
    }

    fn open_witness_database(app: &Application, dir: &std::path::Path) {
        app.with_chain_database_mut(|db| {
            db.open(
                dir,
                |db| {
                    db.create::<GlobalPropertyObject, _>(|_| {})?;
                    db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
                        dynamic.next_maintenance_time =
                            chain_core::helpers::TimePointSec::new(u32::MAX);
                    })?;
                    db.create::<AssetObject, _>(|_| {})?;
                    db.create::<AssetDynamicDataObject, _>(|_| {})?;
                    db.create::<ChainPropertyObject, _>(|_| {})?;
                    db.create::<WitnessScheduleObject, _>(|_| {})?;
                    db.create::<WitnessObject, _>(|_| {})?;
                    for num in 0..16u64 {
                        let mut summary = BlockSummaryObject::default();
                        summary.base.id = ObjectIdType::new(2, 8, num).unwrap();
                        db.insert(Box::new(summary))?;
                    }
                    Ok(())
                },
                "plugin-delayed-node-test",
            )
        })
        .unwrap()
        .unwrap();

        app.with_chain_database_mut(|db| {
            db.modify::<WitnessObject, _>(WitnessId::new(0).unwrap().to_object_id(), |witness| {
                witness.signing_key =
                    PublicKey::new(block_private_key().get_public_key().serialize())
            })
            .unwrap();
            db.modify::<WitnessScheduleObject, _>(
                WitnessScheduleId::default().to_object_id(),
                |schedule| schedule.current_shuffled_witnesses = vec![WitnessId::new(0).unwrap()],
            )
            .unwrap();
        });
    }

    /// A remote node with a fixed dynamic global property and block list.
    struct MockDatabaseApi {
        dpo: DynamicGlobalPropertyObject,
        blocks: BTreeMap<u32, SignedBlock>,
        callbacks: Vec<Box<dyn FnMut(&Variant)>>,
        pending: Vec<Variant>,
        calls: Vec<String>,
    }

    impl MockDatabaseApi {
        fn new(dpo: DynamicGlobalPropertyObject) -> Self {
            MockDatabaseApi {
                dpo,
                blocks: BTreeMap::new(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                calls: Vec::new(),
            }
        }
    }

    impl RemoteDatabaseApi for MockDatabaseApi {
        fn get_dynamic_global_properties(
            &mut self,
        ) -> Result<DynamicGlobalPropertyObject, RpcError> {
            self.calls.push("get_dynamic_global_properties".to_string());
            Ok(self.dpo.clone())
        }

        fn get_block(&mut self, block_num: u32) -> Result<Option<SignedBlock>, RpcError> {
            self.calls.push(format!("get_block({block_num})"));
            Ok(self.blocks.get(&block_num).cloned())
        }

        fn set_block_applied_callback(
            &mut self,
            callback: Box<dyn FnMut(&Variant)>,
        ) -> Result<(), RpcError> {
            self.calls.push("set_block_applied_callback".to_string());
            self.callbacks.push(callback);
            Ok(())
        }

        fn process_pending(&mut self) -> Result<usize, RpcError> {
            let pending = std::mem::take(&mut self.pending);
            for value in &pending {
                for callback in self.callbacks.iter_mut() {
                    callback(value);
                }
            }
            Ok(pending.len())
        }
    }

    fn application() -> Application {
        Application::new()
    }

    fn plugin(app: &Application) -> DelayedNodePlugin {
        DelayedNodePlugin::new(ApplicationHandle::new(app))
    }

    fn description(plugin: &DelayedNodePlugin) -> (OptionsDescription, OptionsDescription) {
        let mut cli = OptionsDescription::new("delayed node plugin");
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        (cli, cfg)
    }

    fn options(plugin: &DelayedNodePlugin, args: &[&str]) -> OptionsMap {
        let (cli, _) = description(plugin);
        let mut argv = vec!["prog".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        let map = parse_command_line(&argv, &cli).unwrap();
        OptionsMap::with_command_line(map)
    }

    #[test]
    fn options_are_registered_on_both_descriptions() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, cfg) = description(&plugin);
        assert!(
            cli.options()
                .iter()
                .any(|option| option.name() == "trusted-node")
        );
        assert!(
            cfg.options()
                .iter()
                .any(|option| option.name() == "trusted-node")
        );
    }

    #[test]
    fn option_parsing_builds_the_ws_endpoint() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();
        assert_eq!(plugin.remote_endpoint(), Some("ws://127.0.0.1:8090"));
    }

    #[test]
    fn trusted_node_is_required() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &[]);
        assert!(matches!(
            plugin.plugin_initialize(&map),
            Err(PluginError::Assert(message)) if message.contains("trusted-node")
        ));
    }

    #[test]
    fn lifecycle_through_the_registry() {
        let dir = temp_dir("lifecycle");
        let app = application();
        open_witness_database(&app, &dir.0);
        let mut registry = PluginRegistry::new();
        registry.register(Box::new(plugin(&app)), false).unwrap();
        registry.enable("delayed_node").unwrap();
        let plugin_ptr = registry.active("delayed_node").unwrap();
        let map = options(
            &plugin_ptr
                .borrow()
                .as_any()
                .downcast_ref::<DelayedNodePlugin>()
                .unwrap(),
            &["--trusted-node", "127.0.0.1:1"],
        );
        plugin_ptr.borrow_mut().plugin_initialize(&map).unwrap();
        // Startup connects; nothing listens on port 1, so the connection fails
        // and a retry is scheduled instead of panicking.
        plugin_ptr.borrow_mut().plugin_startup().unwrap();
        {
            let borrowed = plugin_ptr.borrow();
            let plugin = borrowed
                .as_any()
                .downcast_ref::<DelayedNodePlugin>()
                .unwrap();
            assert!(plugin.reconnect_at().is_some());
            assert!(plugin.implementation().unwrap().client_connection_closed);
        }
        plugin_ptr.borrow_mut().plugin_shutdown().unwrap();
    }

    #[test]
    fn no_database_indices_are_registered_by_the_plugin() {
        let db = Database::new();
        assert!(
            db.get_index_type::<chain_core::governance::WitnessIndex>()
                .is_ok()
        );
        assert!(db.get_index(0, 1).is_err());
    }

    #[test]
    fn callback_updates_the_received_head() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();
        let mut mock = MockDatabaseApi::new(DynamicGlobalPropertyObject::default());
        let block_id = BlockIdType::from_bytes([4u8; 20]);
        mock.pending.push(block_id.to_variant(200).unwrap());
        plugin.connect_with(Box::new(mock)).unwrap();

        let received = plugin.last_received_remote_head();
        assert_eq!(received, BlockIdType::default());

        // The callback is stored in the mock; dispatch a pending value.
        plugin
            .implementation_mut()
            .unwrap()
            .database_api
            .as_mut()
            .unwrap()
            .process_pending()
            .unwrap();
        assert_eq!(plugin.last_received_remote_head(), block_id);
    }

    #[test]
    fn sync_pushes_blocks_up_to_the_trusted_head() {
        // Produce two signed blocks in one database.
        let source_dir = temp_dir("sync-source");
        let source_app = application();
        open_witness_database(&source_app, &source_dir.0);
        let key = protocol::core::transaction::PrivateKey(BLOCK_SECRET);
        let mut blocks = Vec::new();
        source_app
            .with_chain_database_mut(|db| {
                for _ in 0..2 {
                    let when = db.get_slot_time(1)?;
                    let witness = db.get_scheduled_witness(1)?;
                    let block = db.generate_block(when, witness, &key, Database::SKIP_NOTHING)?;
                    blocks.push(block);
                }
                Ok::<(), ChainError>(())
            })
            .unwrap()
            .unwrap();

        // A fresh target database starts at head 0.
        let target_dir = temp_dir("sync-target");
        let target_app = application();
        open_witness_database(&target_app, &target_dir.0);

        let mut plugin = plugin(&target_app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();

        let mut dpo = DynamicGlobalPropertyObject::default();
        dpo.last_irreversible_block_num = 2;
        let mut mock = MockDatabaseApi::new(dpo);
        for block in &blocks {
            mock.blocks.insert(block.header.block_num(), block.clone());
        }
        plugin.connect_with(Box::new(mock)).unwrap();

        plugin.sync_with_trusted_node().unwrap();
        target_app
            .with_chain_database(|db| assert_eq!(db.head_block_num(), 2))
            .unwrap();
    }

    #[test]
    fn a_trusted_node_behind_is_accepted() {
        let target_dir = temp_dir("behind");
        let target_app = application();
        open_witness_database(&target_app, &target_dir.0);
        target_app.with_chain_database_mut(|db| {
            db.modify::<DynamicGlobalPropertyObject, _>(
                chain_types::impl_ids::DynamicGlobalPropertyId::default().to_object_id(),
                |dynamic| dynamic.head_block_number = 5,
            )
            .unwrap();
        });

        let mut plugin = plugin(&target_app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();
        let mut dpo = DynamicGlobalPropertyObject::default();
        dpo.last_irreversible_block_num = 2;
        plugin
            .connect_with(Box::new(MockDatabaseApi::new(dpo)))
            .unwrap();
        // Nothing is pushed: the loop breaks with a warning.
        plugin.sync_with_trusted_node().unwrap();
        target_app
            .with_chain_database(|db| assert_eq!(db.head_block_num(), 5))
            .unwrap();
    }

    #[test]
    fn a_missing_remote_block_is_an_assert() {
        let target_dir = temp_dir("missing");
        let target_app = application();
        open_witness_database(&target_app, &target_dir.0);
        let mut plugin = plugin(&target_app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();
        let mut dpo = DynamicGlobalPropertyObject::default();
        dpo.last_irreversible_block_num = 2;
        plugin
            .connect_with(Box::new(MockDatabaseApi::new(dpo)))
            .unwrap();
        assert!(matches!(
            plugin.sync_with_trusted_node(),
            Err(DelayedNodeError::Assert(message)) if message.contains("Trusted node claims")
        ));
    }

    #[test]
    fn mainloop_syncs_only_a_changed_head() {
        let target_dir = temp_dir("mainloop");
        let target_app = application();
        open_witness_database(&target_app, &target_dir.0);
        let mut plugin = plugin(&target_app);
        let map = options(&plugin, &["--trusted-node", "127.0.0.1:8090"]);
        plugin.plugin_initialize(&map).unwrap();
        let dpo = DynamicGlobalPropertyObject::default();
        plugin
            .connect_with(Box::new(MockDatabaseApi::new(dpo)))
            .unwrap();

        // Same head: nothing to do.
        assert!(!plugin.mainloop_once().unwrap());

        // A new received head runs a sync pass and is marked processed.
        let head = BlockIdType::from_bytes([5u8; 20]);
        plugin.set_last_received_remote_head(head);
        assert!(plugin.mainloop_once().unwrap());
        assert_eq!(plugin.last_processed_remote_head(), head);
        assert!(!plugin.mainloop_once().unwrap());
    }
}
