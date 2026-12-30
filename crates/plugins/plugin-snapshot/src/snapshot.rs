//! Port of `libraries/plugins/snapshot/include/graphene/snapshot/snapshot.hpp`
//! and `snapshot.cpp`.
//!
//! The plugin is enabled by `snapshot-at-block` or `snapshot-at-time`; either
//! needs `snapshot-to`, the JSON-lines destination. On every applied block it
//! compares the block number and timestamp with the configured limits and,
//! when one is crossed, writes the whole object graph:
//!
//! ```text
//! {"id":"1.2.0", ...}
//! {"id":"1.2.1", ...}
//! ...
//! ```
//!
//! One line per object, in index order (space, then type, then primary-index
//! order), which is the order of the C++ `inspect_all_objects` loops.
//!
//! ## Deliberate differences
//!
//! - The `applied_block` signal becomes [`SnapshotPlugin::check_snapshot`]
//!   plus [`SnapshotPlugin::handle_notification`]; see the crate docs.
//! - The C++ `fc::path dest` is a [`std::path::PathBuf`].
//! - `fc::time_point_sec::from_iso_string` becomes
//!   [`TimePointSec::from_iso_string`], whose [`TimeError`] is kept.
//! - `db.get_index(space, type)` throws `fc::assert_exception` for an
//!   unregistered index and the C++ ignores exactly that. [`IndexError`] has
//!   no separate runtime failures here, so every error skips the slot, with
//!   the error text kept in the log message.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

use app_core::config_util::{GRAPHENE_MAX_NESTED_OBJECTS, OptionsMap, add_option};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::database::{ChainError, Database};
use chain_core::db_notify::Notification;
use chain_core::prelude::Object;
use fc_base::time::{TimeError, TimePointSec};
use fc_io::json;
use platform_thread::parallel::WorkerPool;
use protocol::core::block::SignedBlock;
use util_misc::program_options::{OptionSpec, OptionsDescription};

/// `OPT_BLOCK_NUM`: block number after which to snapshot.
pub const OPT_BLOCK_NUM: &str = "snapshot-at-block";
/// `OPT_BLOCK_TIME`: block time (ISO format) after which to snapshot.
pub const OPT_BLOCK_TIME: &str = "snapshot-at-time";
/// `OPT_DEST`: the JSON file to write.
pub const OPT_DEST: &str = "snapshot-to";

/// The failures of the snapshot plugin.
#[derive(Debug)]
pub enum SnapshotError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// An option could not be read.
    Options(util_misc::program_options::OptionsError),
    /// A plugin error from the inherited base.
    Plugin(PluginError),
    /// The chain database failed.
    Chain(ChainError),
    /// A JSON value could not be written.
    Json(json::Error),
    /// A variant conversion failed.
    Variant(fc_base::variant::VariantError),
    /// An I/O error while writing the snapshot.
    Io(std::io::Error),
    /// A time string could not be parsed.
    Time(TimeError),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::Assert(message) => write!(f, "assert_exception: {message}"),
            SnapshotError::Options(error) => write!(f, "{error}"),
            SnapshotError::Plugin(error) => write!(f, "{error}"),
            SnapshotError::Chain(error) => write!(f, "{error}"),
            SnapshotError::Json(error) => write!(f, "{error}"),
            SnapshotError::Variant(error) => write!(f, "{error:?}"),
            SnapshotError::Io(error) => write!(f, "{error}"),
            SnapshotError::Time(error) => write!(f, "{}", error.message()),
        }
    }
}

impl std::error::Error for SnapshotError {}

impl From<util_misc::program_options::OptionsError> for SnapshotError {
    fn from(error: util_misc::program_options::OptionsError) -> Self {
        SnapshotError::Options(error)
    }
}

impl From<PluginError> for SnapshotError {
    fn from(error: PluginError) -> Self {
        SnapshotError::Plugin(error)
    }
}

impl From<ChainError> for SnapshotError {
    fn from(error: ChainError) -> Self {
        SnapshotError::Chain(error)
    }
}

impl From<json::Error> for SnapshotError {
    fn from(error: json::Error) -> Self {
        SnapshotError::Json(error)
    }
}

impl From<fc_base::variant::VariantError> for SnapshotError {
    fn from(error: fc_base::variant::VariantError) -> Self {
        SnapshotError::Variant(error)
    }
}

impl From<std::io::Error> for SnapshotError {
    fn from(error: std::io::Error) -> Self {
        SnapshotError::Io(error)
    }
}

impl From<TimeError> for SnapshotError {
    fn from(error: TimeError) -> Self {
        SnapshotError::Time(error)
    }
}

/// `graphene::snapshot_plugin::snapshot_plugin`.
pub struct SnapshotPlugin {
    base: Plugin,
    /// `snapshot_block`, initialized to `-1` as in the C++.
    snapshot_block: u32,
    /// `last_block`.
    last_block: u32,
    /// `snapshot_time`, `time_point_sec::maximum()`.
    snapshot_time: TimePointSec,
    /// `last_time`, `time_point_sec(1)`.
    last_time: TimePointSec,
    /// `dest`.
    dest: PathBuf,
    /// The C++ signal connection is installed in `plugin_initialize`.
    connected: bool,
    /// The application's `io-threads` pool, when it was configured.
    io_pool: Option<Arc<WorkerPool>>,
    /// Snapshot writes queued on the worker pool, drained by [`Self::on_tick`].
    pending_snapshots: Vec<mpsc::Receiver<Result<(), String>>>,
}

impl SnapshotPlugin {
    /// The inherited `plugin(application&)` constructor.
    pub fn new(app: ApplicationHandle) -> Self {
        SnapshotPlugin {
            base: Plugin::new(app),
            snapshot_block: u32::MAX,
            last_block: 0,
            snapshot_time: TimePointSec::maximum(),
            last_time: TimePointSec::new(1),
            dest: PathBuf::new(),
            connected: false,
            io_pool: None,
            pending_snapshots: Vec::new(),
        }
    }

    /// The inherited base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// The configured block number (`snapshot_block`).
    pub fn snapshot_block(&self) -> u32 {
        self.snapshot_block
    }

    /// The configured time (`snapshot_time`).
    pub fn snapshot_time(&self) -> TimePointSec {
        self.snapshot_time
    }

    /// The last block seen (`last_block`).
    pub fn last_block(&self) -> u32 {
        self.last_block
    }

    /// The last time seen (`last_time`).
    pub fn last_time(&self) -> TimePointSec {
        self.last_time
    }

    /// The destination path (`dest`).
    pub fn destination(&self) -> &Path {
        &self.dest
    }

    /// Whether the applied-block connection was installed.
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// `check_snapshot(b)`: snapshot when the block number or time crosses
    /// the configured limit, then remember the block.
    pub fn check_snapshot(&mut self, db: &Database, b: &SignedBlock) -> Result<(), SnapshotError> {
        let current_block = b.header.block_num();
        let timestamp: TimePointSec = b.header.header.timestamp.into();
        if (self.last_block < self.snapshot_block && self.snapshot_block <= current_block)
            || (self.last_time < self.snapshot_time && self.snapshot_time <= timestamp)
        {
            self.create_snapshot_for_plugin(db)?;
        }
        self.last_block = current_block;
        self.last_time = timestamp;
        Ok(())
    }

    /// Write a snapshot synchronously, or hand the encoded lines to the
    /// application's worker pool when one is configured.
    fn create_snapshot_for_plugin(&mut self, db: &Database) -> Result<(), SnapshotError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "snapshot plugin: creating snapshot"
        );
        let lines = snapshot_lines(db)?;
        if let Some(pool) = self.io_pool.clone() {
            let dest = self.dest.clone();
            let (sender, receiver) = mpsc::channel();
            pool.post(move || {
                let result = write_snapshot_lines(&dest, &lines).map_err(|error| error.to_string());
                let _ = sender.send(result);
            });
            self.pending_snapshots.push(receiver);
            Ok(())
        } else {
            write_snapshot_lines(&self.dest, &lines)
        }
    }

    /// Collect completed snapshot writes without blocking the driver.
    fn drain_pending_snapshots(&mut self) -> Result<(), PluginError> {
        let mut remaining = Vec::new();
        let mut first_error: Option<PluginError> = None;
        for receiver in self.pending_snapshots.drain(..) {
            match receiver.try_recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    if first_error.is_none() {
                        first_error = Some(PluginError::assert(error));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => remaining.push(receiver),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if first_error.is_none() {
                        first_error = Some(PluginError::assert("snapshot writer stopped"));
                    }
                }
            }
        }
        self.pending_snapshots = remaining;
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Wait for every queued snapshot write, as shutdown must leave the file
    /// complete.
    fn wait_pending_snapshots(&mut self) -> Result<(), PluginError> {
        let mut first_error: Option<PluginError> = None;
        for receiver in self.pending_snapshots.drain(..) {
            match receiver.recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    if first_error.is_none() {
                        first_error = Some(PluginError::assert(error));
                    }
                }
                Err(_) => {
                    if first_error.is_none() {
                        first_error = Some(PluginError::assert("snapshot writer stopped"));
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Handle one recorded `chain-core` notification.
    ///
    /// The C++ connects to `applied_block` only.
    pub fn handle_notification(
        &mut self,
        db: &Database,
        notification: &Notification,
    ) -> Result<(), SnapshotError> {
        match notification {
            Notification::AppliedBlock(block) => self.check_snapshot(db, block),
            _ => Ok(()),
        }
    }

    /// Drain the database notifications through the handlers.
    pub fn drain_notifications(&mut self, db: &mut Database) -> Result<(), SnapshotError> {
        let notifications = db.take_notifications();
        for notification in &notifications {
            self.handle_notification(db, notification)?;
        }
        Ok(())
    }
}

impl AbstractPlugin for SnapshotPlugin {
    fn plugin_name(&self) -> String {
        "snapshot".to_string()
    }

    fn plugin_description(&self) -> String {
        "Create snapshots at a specified time or block number.".to_string()
    }

    fn app(&self) -> app_core::application::Application {
        self.base.app()
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let options = [
            OptionSpec::value(OPT_BLOCK_NUM).describe("Block number after which to do a snapshot"),
            OptionSpec::value(OPT_BLOCK_TIME)
                .describe("Block time (ISO format) after which to do a snapshot"),
            OptionSpec::value(OPT_DEST)
                .describe("Pathname of JSON file where to store the snapshot"),
        ];
        for option in options {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "snapshot plugin: plugin_initialize() begin"
        );
        self.io_pool = self.base.app().io_pool();

        if options.count(OPT_BLOCK_NUM) > 0 || options.count(OPT_BLOCK_TIME) > 0 {
            if options.count(OPT_DEST) == 0 {
                return Err(PluginError::assert(
                    "Must specify snapshot-to in addition to snapshot-at-block or snapshot-at-time!",
                ));
            }
            self.dest = options.get::<PathBuf>(OPT_DEST)?.unwrap_or_default();
            if let Some(block) = options.get::<u32>(OPT_BLOCK_NUM)? {
                self.snapshot_block = block;
            }
            if let Some(time) = options.get::<String>(OPT_BLOCK_TIME)? {
                self.snapshot_time = TimePointSec::from_iso_string(&time)
                    .map_err(|error| PluginError::assert(error.message()))?;
            }
            // connect with no group specified to process after the ones with
            // a group specified
            self.connected = true;
        } else {
            fc_base::fc_ilog!(
                fc_base::log::logger::Logger::get("default"),
                "snapshot plugin is not enabled because neither snapshot-at-block nor snapshot-at-time is specified"
            );
        }

        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "snapshot plugin: plugin_initialize() end"
        );
        Ok(())
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database(|db| -> Result<(), SnapshotError> {
            for notification in notifications {
                if let Notification::AppliedBlock(block) = notification {
                    self.check_snapshot(db, block)?;
                }
            }
            Ok(())
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))?
        .map_err(|error| PluginError::assert(error.to_string()))
    }

    fn on_tick(&mut self) -> Result<(), PluginError> {
        self.drain_pending_snapshots()
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        self.wait_pending_snapshots()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// `create_snapshot(db, dest)`: write every object as one JSON line.
///
/// A destination that cannot be opened is logged and skipped, as the C++
/// `fc::ofstream` failure is. Write and conversion failures are returned.
pub fn create_snapshot(db: &Database, dest: &Path) -> Result<(), SnapshotError> {
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "snapshot plugin: creating snapshot"
    );
    let lines = snapshot_lines(db)?;
    write_snapshot_lines(dest, &lines)
}

/// Enumerate the whole database as one JSON string per object.
fn snapshot_lines(db: &Database) -> Result<Vec<String>, SnapshotError> {
    let mut lines = Vec::new();
    for space_id in 0..256u32 {
        for type_id in 0..256u32 {
            let index = match db.get_index(space_id as u8, type_id as u8) {
                Ok(index) => index,
                // The C++ catches fc::assert_exception and continues.
                Err(_) => continue,
            };
            let mut failure: Option<SnapshotError> = None;
            index.inspect_all_objects(&mut |object: &dyn Object| {
                if failure.is_some() {
                    return;
                }
                let result = object
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(SnapshotError::from)
                    .and_then(|variant| json::to_string(&variant).map_err(SnapshotError::from));
                match result {
                    Ok(line) => lines.push(line),
                    Err(error) => failure = Some(error),
                }
            });
            if let Some(error) = failure {
                return Err(error);
            }
        }
    }
    Ok(lines)
}

/// Write already encoded JSON lines to the destination file.
fn write_snapshot_lines(dest: &Path, lines: &[String]) -> Result<(), SnapshotError> {
    let file = match File::create(dest) {
        Ok(file) => file,
        Err(error) => {
            fc_base::fc_wlog!(
                fc_base::log::logger::Logger::get("default"),
                "Failed to open snapshot destination: ${ex}",
                ("ex", error.to_string())
            );
            return Ok(());
        }
    };
    let mut out = BufWriter::new(file);
    for line in lines {
        writeln!(out, "{line}")?;
    }
    out.flush()?;
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "snapshot plugin: created snapshot"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use app_core::plugin::PluginRegistry;
    use chain_core::account::AccountObject;
    use chain_core::asset::AssetObject;
    use chain_core::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use chain_core::prelude::Variant;
    use protocol::core::block::{BlockHeader, SignedBlock, SignedBlockHeader};
    use protocol::types::hash_types::BlockIdType;
    use util_misc::program_options::{OptionsDescription, parse_command_line};

    fn application() -> app_core::application::Application {
        app_core::application::Application::new()
    }

    fn plugin(app: &app_core::application::Application) -> SnapshotPlugin {
        SnapshotPlugin::new(ApplicationHandle::new(app))
    }

    fn description(plugin: &SnapshotPlugin) -> (OptionsDescription, OptionsDescription) {
        let mut cli = OptionsDescription::new("snapshot plugin");
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        (cli, cfg)
    }

    fn options(plugin: &SnapshotPlugin, args: &[&str]) -> OptionsMap {
        let (cli, _) = description(plugin);
        let mut argv = vec!["prog".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        let map = parse_command_line(&argv, &cli).unwrap();
        OptionsMap::with_command_line(map)
    }

    fn block(number: u32, timestamp: u32) -> SignedBlock {
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&(number - 1).to_be_bytes());
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous: BlockIdType::from_bytes(previous),
                timestamp: fc_base::time::TimePointSec::new(timestamp).into(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "plugin-snapshot-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn populated_database() -> Database {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = "TEST".to_string();
        })
        .unwrap();
        db.create::<AccountObject, _>(|account| {
            account.name = "alice".to_string();
        })
        .unwrap();
        db
    }

    #[test]
    fn options_are_registered_on_both_descriptions() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, cfg) = description(&plugin);
        for name in [OPT_BLOCK_NUM, OPT_BLOCK_TIME, OPT_DEST] {
            assert!(cli.options().iter().any(|option| option.name() == name));
            assert!(cfg.options().iter().any(|option| option.name() == name));
        }
    }

    #[test]
    fn option_parsing_sets_the_limits() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(
            &plugin,
            &[
                "--snapshot-at-block",
                "42",
                "--snapshot-at-time",
                "2020-01-02T03:04:05",
                "--snapshot-to",
                "/tmp/out.json",
            ],
        );
        plugin.plugin_initialize(&map).unwrap();
        assert_eq!(plugin.snapshot_block(), 42);
        assert_eq!(
            plugin.snapshot_time(),
            TimePointSec::from_iso_string("2020-01-02T03:04:05").unwrap()
        );
        assert_eq!(plugin.destination(), Path::new("/tmp/out.json"));
        assert!(plugin.is_connected());
    }

    #[test]
    fn destination_is_required_with_a_limit() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--snapshot-at-block", "42"]);
        match plugin.plugin_initialize(&map) {
            Err(PluginError::Assert(message)) => {
                assert!(message.contains("snapshot-to"), "{message}");
            }
            other => panic!("expected an assert, got {other:?}"),
        }
    }

    #[test]
    fn without_a_limit_the_plugin_stays_disabled() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--snapshot-to", "/tmp/out.json"]);
        plugin.plugin_initialize(&map).unwrap();
        assert!(!plugin.is_connected());
        assert_eq!(plugin.snapshot_block(), u32::MAX);
        assert_eq!(plugin.snapshot_time(), TimePointSec::maximum());
        assert_eq!(plugin.destination(), Path::new(""));
    }

    #[test]
    fn lifecycle_through_the_registry() {
        let app = application();
        let mut registry = PluginRegistry::new();
        registry.register(Box::new(plugin(&app)), false).unwrap();
        registry.enable("snapshot").unwrap();
        let plugin = registry.active("snapshot").unwrap();
        let map = OptionsMap::new();
        plugin.borrow_mut().plugin_initialize(&map).unwrap();
        plugin.borrow_mut().plugin_startup().unwrap();
        plugin.borrow_mut().plugin_shutdown().unwrap();
    }

    #[test]
    fn database_indices_are_the_core_registration() {
        // The snapshot plugin registers no index of its own: it walks the
        // database's indices. Count them so a missing registration shows.
        let db = Database::new();
        let mut registered = BTreeMap::new();
        for space in 0..=255u8 {
            for type_ in 0..=255u8 {
                if let Ok(index) = db.get_index(space, type_) {
                    registered.insert(
                        (space, type_),
                        (index.object_space_id(), index.object_type_id()),
                    );
                }
            }
        }
        // Implementation space: global property, dynamic global property,
        // account statistics, asset dynamic data, block summary, chain
        // property, witness schedule, ...
        assert!(registered.contains_key(&(2, 0)));
        assert!(registered.contains_key(&(2, 1)));
        assert!(registered.contains_key(&(2, 12)));
        // Protocol space: accounts (1.2) and witnesses (1.6).
        assert!(registered.contains_key(&(1, 2)));
        assert!(registered.contains_key(&(1, 6)));
        for ((space, type_), (index_space, index_type)) in registered {
            assert_eq!((space, type_), (index_space, index_type));
        }
    }

    #[test]
    fn snapshot_file_is_json_lines_in_index_order() {
        let db = populated_database();
        let dir = temp_dir("format");
        let dest = dir.join("snapshot.json");
        create_snapshot(&db, &dest).unwrap();

        let text = std::fs::read_to_string(&dest).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(!lines.is_empty());

        // Every line is a JSON object with an id, and the ids are strictly
        // increasing: index order, then primary-index order.
        let mut last = String::new();
        for line in &lines {
            let variant = json::from_string(line).unwrap();
            let object = variant.get_object().unwrap();
            let id = object.get("id").unwrap().as_string().unwrap();
            assert!(last < id, "{last} < {id}");
            last = id.to_string();
        }

        // The first objects are the null object, accounts, assets, ...; the
        // populated account and asset are present.
        assert!(lines.iter().any(|line| line.contains("\"alice\"")));
        assert!(lines.iter().any(|line| line.contains("\"TEST\"")));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The first path where two variants differ, for a readable failure.
    fn first_difference(a: &Variant, b: &Variant, path: &str) -> Option<String> {
        match (a, b) {
            (Variant::Array(xs), Variant::Array(ys)) => {
                if xs.len() != ys.len() {
                    return Some(format!("{path}: lengths {} != {}", xs.len(), ys.len()));
                }
                for (i, (x, y)) in xs.iter().zip(ys.iter()).enumerate() {
                    if let Some(diff) = first_difference(x, y, &format!("{path}[{i}]")) {
                        return Some(diff);
                    }
                }
                None
            }
            (Variant::Object(xs), Variant::Object(ys)) => {
                for entry in xs.iter() {
                    let other = ys.get(entry.key());
                    match other {
                        Some(other) => {
                            if let Some(diff) = first_difference(
                                entry.value(),
                                other,
                                &format!("{path}.{}", entry.key()),
                            ) {
                                return Some(diff);
                            }
                        }
                        None => {
                            return Some(format!("{path}.{}: missing on the right", entry.key()));
                        }
                    }
                }
                for entry in ys.iter() {
                    if xs.get(entry.key()).is_none() {
                        return Some(format!("{path}.{}: missing on the left", entry.key()));
                    }
                }
                None
            }
            _ => {
                if a != b {
                    Some(format!("{path}: {a:?} != {b:?}"))
                } else {
                    None
                }
            }
        }
    }

    #[test]
    fn snapshot_round_trips_each_object_variant() {
        let db = populated_database();
        let dir = temp_dir("round-trip");
        let dest = dir.join("snapshot.json");
        create_snapshot(&db, &dest).unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();

        let mut expected: BTreeMap<String, Variant> = BTreeMap::new();
        for space in 0..=255u8 {
            for type_ in 0..=255u8 {
                let Ok(index) = db.get_index(space, type_) else {
                    continue;
                };
                index.inspect_all_objects(&mut |object: &dyn Object| {
                    let variant = object.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).unwrap();
                    let id = variant
                        .get_object()
                        .unwrap()
                        .get("id")
                        .unwrap()
                        .as_string()
                        .unwrap();
                    expected.insert(id, variant);
                });
            }
        }

        let mut seen = 0;
        for line in text.lines() {
            let variant = json::from_string(line).unwrap();
            let id = variant
                .get_object()
                .unwrap()
                .get("id")
                .unwrap()
                .as_string()
                .unwrap();
            let expected_variant = expected.get(&id).expect("object was enumerated");
            if variant.try_ne(expected_variant).unwrap_or(true) {
                panic!(
                    "object {id} differs: {}",
                    first_difference(&variant, expected_variant, "$").unwrap_or_default()
                );
            }
            seen += 1;
        }
        assert_eq!(seen, expected.len());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn snapshots_once_when_the_block_number_is_crossed() {
        let db = populated_database();
        let dir = temp_dir("block-trigger");
        let dest = dir.join("snapshot.json");
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(
            &plugin,
            &[
                "--snapshot-at-block",
                "3",
                "--snapshot-to",
                dest.to_str().unwrap(),
            ],
        );
        plugin.plugin_initialize(&map).unwrap();

        plugin.check_snapshot(&db, &block(2, 10)).unwrap();
        assert!(!dest.exists(), "not yet at block 3");
        plugin.check_snapshot(&db, &block(3, 20)).unwrap();
        assert!(dest.exists());
        let first = std::fs::read_to_string(&dest).unwrap();
        assert!(!first.is_empty());

        // A later block does not snapshot again (last_block >= limit).
        std::fs::write(&dest, "marker").unwrap();
        plugin.check_snapshot(&db, &block(4, 30)).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "marker");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn snapshots_once_when_the_time_is_crossed() {
        let db = populated_database();
        let dir = temp_dir("time-trigger");
        let dest = dir.join("snapshot.json");
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(
            &plugin,
            &[
                "--snapshot-at-time",
                "1970-01-01T00:00:10",
                "--snapshot-to",
                dest.to_str().unwrap(),
            ],
        );
        plugin.plugin_initialize(&map).unwrap();

        plugin.check_snapshot(&db, &block(1, 5)).unwrap();
        assert!(!dest.exists());
        plugin.check_snapshot(&db, &block(2, 10)).unwrap();
        assert!(dest.exists());

        std::fs::write(&dest, "marker").unwrap();
        plugin.check_snapshot(&db, &block(3, 20)).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "marker");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn notifications_drive_the_check() {
        let db_dir = temp_dir("notifications");
        let dest = db_dir.join("snapshot.json");
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(
            &plugin,
            &[
                "--snapshot-at-block",
                "1",
                "--snapshot-to",
                dest.to_str().unwrap(),
            ],
        );
        plugin.plugin_initialize(&map).unwrap();

        let mut db = populated_database();
        db.notify_applied_block(&block(1, 10));
        plugin.drain_notifications(&mut db).unwrap();
        assert!(dest.exists());

        std::fs::remove_dir_all(&db_dir).unwrap();
    }

    #[test]
    fn snapshot_write_is_offloaded_and_drained_by_on_tick() {
        let pool = Arc::new(WorkerPool::new(1));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        pool.post(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();

        let db = populated_database();
        let dir = temp_dir("async");
        let dest = dir.join("snapshot.json");
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(
            &plugin,
            &[
                "--snapshot-at-block",
                "1",
                "--snapshot-to",
                dest.to_str().unwrap(),
            ],
        );
        plugin.plugin_initialize(&map).unwrap();
        plugin.io_pool = Some(Arc::clone(&pool));

        // The worker is occupied, but triggering the snapshot and a driver
        // tick both return without waiting on file I/O.
        let started = std::time::Instant::now();
        plugin.check_snapshot(&db, &block(1, 10)).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(plugin.pending_snapshots.len(), 1);
        assert!(!dest.exists(), "the blocked worker has not written the file");

        let tick_started = std::time::Instant::now();
        plugin.on_tick().unwrap();
        assert!(tick_started.elapsed() < std::time::Duration::from_millis(200));
        assert_eq!(plugin.pending_snapshots.len(), 1);
        assert!(!dest.exists());

        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !plugin.pending_snapshots.is_empty() {
            plugin.on_tick().unwrap();
            assert!(std::time::Instant::now() < deadline, "snapshot worker did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let written = std::fs::read_to_string(&dest).unwrap();
        assert!(written.lines().any(|line| line.contains("\"alice\"")));
        assert!(written.lines().any(|line| line.contains("\"TEST\"")));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unopenable_destination_is_logged_and_skipped() {
        let db = populated_database();
        let missing = Path::new("/nonexistent-directory-for-snapshot/out.json");
        // The C++ logs a warning and returns.
        create_snapshot(&db, missing).unwrap();
    }
}
