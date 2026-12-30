//! Port of `libraries/plugins/debug_witness/include/graphene/debug_witness/debug_witness.hpp`
//! and `debug_witness.cpp`.
//!
//! [`DebugWitnessPlugin`] is the C++ `debug_witness_plugin`:
//!
//! - it declares the `debug-private-key` option and fills the private-key map
//!   from it during `plugin_initialize`;
//! - during `plugin_startup` the C++ connects to the database's
//!   `applied_block`, `changed_objects` and `removed_objects` signals;
//! - the handlers write one JSON line per event to the stream configured by
//!   [`DebugWitnessPlugin::set_json_object_stream`], which the debug API
//!   (see [`crate::debug_api`]) exposes.
//!
//! ## Deliberate differences
//!
//! - `chain-core` records notifications instead of exposing signals, so
//!   [`DebugWitnessPlugin::handle_notification`] and
//!   [`DebugWitnessPlugin::drain_notifications`] stand in for the three
//!   connections. `applied_block` comes after the object notifications in
//!   the record, as the C++ emits it after `notify_changed_objects`.
//! - The C++ `removed_objects` signal carries the removed objects; the record
//!   keeps their ids, which is what the handler writes (`{"id":...}`).
//! - `FC_LOG_AND_RETHROW`/`FC_CAPTURE_AND_RETHROW` become
//!   [`DebugWitnessError`] values.
//! - Encoded JSON lines are queued in FIFO order. When the application has
//!   an `io-threads` worker pool, a worker writes them to the file;
//!   [`DebugWitnessPlugin::flush_json_object_stream`] and
//!   [`DebugWitnessPlugin::cleanup`] drain the queue on the calling thread
//!   before flushing and closing, so shutdown never loses queued lines.

use std::rc::Rc;
use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use app_core::application::Application;
use app_core::config_util::{GRAPHENE_MAX_NESTED_OBJECTS, OptionsMap, add_option};
use app_core::plugin::{
    AbstractPlugin, ApplicationHandle, Plugin, PluginError, default_value_vector,
};
use chain_core::database::{ChainError, Database};
use chain_core::db_notify::Notification;
use chain_core::prelude::{IndexError, ObjectIdType, ToVariant};
use fc_base::variant::{Variant, VariantError};
use fc_crypto::ecc::PublicKeyData;
use fc_io::json;
use platform_crypto::ecc::PrivateKey;
use platform_crypto::sha256::Sha256;
use protocol::auth::compat::PublicKey;
use protocol::core::block::SignedBlock;
use protocol::types::public_key::PublicKeyType;
use util_misc::key_conversion::{key_to_wif, wif_to_key};
use util_misc::program_options::{OptionSpec, OptionsDescription, OptionsError};

/// The failures of the debug witness plugin and its API.
#[derive(Debug)]
pub enum DebugWitnessError {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// An option could not be read.
    Options(OptionsError),
    /// A plugin error from the inherited base.
    Plugin(PluginError),
    /// A JSON text could not be parsed or written.
    Json(json::Error),
    /// A variant conversion failed.
    Variant(VariantError),
    /// The chain database failed.
    Chain(ChainError),
    /// An object database index failed.
    Index(IndexError),
    /// A file operation failed.
    Io(std::io::Error),
    /// A WIF private key could not be read.
    InvalidPrivateKey(String),
    /// The application has no chain database.
    NoDatabase,
    /// The named plugin is not active.
    UnknownPlugin(String),
    /// The plugin is not of the expected type.
    WrongPluginType(&'static str),
}

impl std::fmt::Display for DebugWitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DebugWitnessError::Assert(message) => write!(f, "assert_exception: {message}"),
            DebugWitnessError::Options(error) => write!(f, "{error}"),
            DebugWitnessError::Plugin(error) => write!(f, "{error}"),
            DebugWitnessError::Json(error) => write!(f, "{error}"),
            DebugWitnessError::Variant(error) => write!(f, "{error:?}"),
            DebugWitnessError::Chain(error) => write!(f, "{error}"),
            DebugWitnessError::Index(error) => write!(f, "index error: {error}"),
            DebugWitnessError::Io(error) => write!(f, "{error}"),
            DebugWitnessError::InvalidPrivateKey(key) => {
                write!(f, "Invalid WIF-format private key {key}")
            }
            DebugWitnessError::NoDatabase => write!(f, "chain database is not operational"),
            DebugWitnessError::UnknownPlugin(name) => write!(f, "Unknown plugin '{name}'"),
            DebugWitnessError::WrongPluginType(name) => {
                write!(f, "Unable to load plugin '{name}'")
            }
        }
    }
}

impl std::error::Error for DebugWitnessError {}

impl From<OptionsError> for DebugWitnessError {
    fn from(error: OptionsError) -> Self {
        DebugWitnessError::Options(error)
    }
}

impl From<PluginError> for DebugWitnessError {
    fn from(error: PluginError) -> Self {
        DebugWitnessError::Plugin(error)
    }
}

impl From<json::Error> for DebugWitnessError {
    fn from(error: json::Error) -> Self {
        DebugWitnessError::Json(error)
    }
}

impl From<VariantError> for DebugWitnessError {
    fn from(error: VariantError) -> Self {
        DebugWitnessError::Variant(error)
    }
}

impl From<ChainError> for DebugWitnessError {
    fn from(error: ChainError) -> Self {
        DebugWitnessError::Chain(error)
    }
}

impl From<IndexError> for DebugWitnessError {
    fn from(error: IndexError) -> Self {
        DebugWitnessError::Index(error)
    }
}

impl From<std::io::Error> for DebugWitnessError {
    fn from(error: std::io::Error) -> Self {
        DebugWitnessError::Io(error)
    }
}

/// The C++ `debug_witness_plugin::detail` helpers merged into the plugin: the
/// plugin state that the API drives.
/// The file and first worker error of an open JSON stream.
struct JsonStreamState {
    out: BufWriter<File>,
    first_error: Option<String>,
}

/// One open debug JSON stream with a FIFO queue of encoded lines.
///
/// The plugin encodes and queues lines on the driver thread; when the
/// application installed its `io-threads` dispatcher, a worker drains the
/// queue and writes the file. Flush and cleanup drain the queue on the
/// calling thread, so a stopped worker cannot lose lines.
struct SharedJsonStream {
    state: Arc<Mutex<JsonStreamState>>,
    pending: Arc<Mutex<VecDeque<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn drain_json_stream(
    state: &Arc<Mutex<JsonStreamState>>,
    pending: &Arc<Mutex<VecDeque<String>>>,
) -> Result<(), std::io::Error> {
    let mut state = lock(state);
    let lines: Vec<String> = {
        let mut queue = lock(pending);
        queue.drain(..).collect()
    };
    for line in lines {
        if state.first_error.is_none() {
            if let Err(error) = writeln!(state.out, "{line}") {
                state.first_error = Some(error.to_string());
            }
        }
    }
    match &state.first_error {
        Some(message) => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            message.clone(),
        )),
        None => Ok(()),
    }
}

impl SharedJsonStream {
    fn new(file: File) -> Self {
        SharedJsonStream {
            state: Arc::new(Mutex::new(JsonStreamState {
                out: BufWriter::new(file),
                first_error: None,
            })),
            pending: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Drain the queue on this thread and return the first write error.
    fn flush(&self) -> Result<(), std::io::Error> {
        let drained = drain_json_stream(&self.state, &self.pending);
        let flushed = {
            let mut state = lock(&self.state);
            state.out.flush()
        };
        match (drained, flushed) {
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }
}

pub struct DebugWitnessPlugin {
    base: Plugin,
    /// `_options`: the C++ reference, stored as a clone.
    options: Option<OptionsMap>,
    /// `_private_keys`.
    private_keys: BTreeMap<PublicKeyType, PrivateKey>,
    /// `_json_object_stream`.
    json_stream: Option<SharedJsonStream>,
    /// Whether `plugin_startup` connected the signals.
    started: bool,
}

impl DebugWitnessPlugin {
    /// `debug_witness_plugin(application&)`.
    pub fn new(app: ApplicationHandle) -> Self {
        DebugWitnessPlugin {
            base: Plugin::new(app),
            options: None,
            private_keys: BTreeMap::new(),
            json_stream: None,
            started: false,
        }
    }

    /// The inherited base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// The stored options (`_options`).
    pub fn options(&self) -> Option<&OptionsMap> {
        self.options.as_ref()
    }

    /// `_private_keys`.
    pub fn private_keys(&self) -> &BTreeMap<PublicKeyType, PrivateKey> {
        &self.private_keys
    }

    /// Whether the handlers are connected (`plugin_startup` ran).
    pub fn is_started(&self) -> bool {
        self.started
    }

    /// Whether a JSON stream is open.
    pub fn has_json_object_stream(&self) -> bool {
        self.json_stream.is_some()
    }

    /// `set_json_object_stream(filename)`: close the old stream and open
    /// `filename`.
    ///
    /// The C++ `std::ofstream` fails silently; the port reports the error.
    pub fn set_json_object_stream(&mut self, filename: &Path) -> Result<(), DebugWitnessError> {
        if let Some(old) = self.json_stream.take() {
            old.flush()?;
        }
        let file = File::create(filename)?;
        self.json_stream = Some(SharedJsonStream::new(file));
        Ok(())
    }

    /// `flush_json_object_stream()`.
    pub fn flush_json_object_stream(&mut self) -> Result<(), DebugWitnessError> {
        if let Some(stream) = self.json_stream.as_ref() {
            stream.flush()?;
        }
        Ok(())
    }

    /// Queue one encoded JSON line when a stream is open.
    ///
    /// The application's worker pool performs the write when it exists;
    /// without a pool (standalone tests, tools) the queue drains in place.
    fn enqueue_json_line(&self, line: String) -> Result<(), DebugWitnessError> {
        let Some(stream) = self.json_stream.as_ref() else {
            return Ok(());
        };
        lock(&stream.pending).push_back(line);
        let state = Arc::clone(&stream.state);
        let pending = Arc::clone(&stream.pending);
        let job = move || {
            let _ = drain_json_stream(&state, &pending);
        };
        if !self.base.app().post_io_job(job) {
            drain_json_stream(&stream.state, &stream.pending)?;
        }
        Ok(())
    }

    /// `on_changed_objects(ids, impacted_accounts)`.
    ///
    /// The impacted accounts are not used by the C++ handler.
    pub fn on_changed_objects(
        &mut self,
        ids: &[ObjectIdType],
        db: &Database,
    ) -> Result<(), DebugWitnessError> {
        if self.json_stream.is_some() && !ids.is_empty() {
            for oid in ids {
                let Some(object) = db.find_object(*oid) else {
                    continue;
                };
                let line = json::to_string(&object.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?)?;
                self.enqueue_json_line(line)?;
            }
        }
        Ok(())
    }

    /// `on_removed_objects(ids, objs, impacted_accounts)`.
    pub fn on_removed_objects(&mut self, ids: &[ObjectIdType]) -> Result<(), DebugWitnessError> {
        if self.json_stream.is_some() {
            for id in ids {
                let line = json::to_string(&id.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?)?;
                self.enqueue_json_line(format!("{{\"id\":{line}}}"))?;
            }
        }
        Ok(())
    }

    /// `on_applied_block(b)`.
    pub fn on_applied_block(&mut self, b: &SignedBlock) -> Result<(), DebugWitnessError> {
        if self.json_stream.is_some() {
            self.enqueue_json_line(format!("{{\"bn\":{}}}", b.header.block_num()))?;
        }
        Ok(())
    }

    /// Handle one recorded `chain-core` notification.
    pub fn handle_notification(
        &mut self,
        db: &Database,
        notification: &Notification,
    ) -> Result<(), DebugWitnessError> {
        match notification {
            Notification::ChangedObjects(ids, _) => self.on_changed_objects(ids, db),
            Notification::RemovedObjects(ids, _) => self.on_removed_objects(ids),
            Notification::AppliedBlock(block) => self.on_applied_block(block),
            Notification::NewObjects(_, _) | Notification::PendingTransaction(_) => Ok(()),
        }
    }

    /// Drain the database notifications through the handlers.
    pub fn drain_notifications(&mut self, db: &mut Database) -> Result<(), DebugWitnessError> {
        let notifications = db.take_notifications();
        for notification in &notifications {
            self.handle_notification(db, notification)?;
        }
        Ok(())
    }

    /// `cleanup()`: drain queued lines, flush, and close the stream.
    pub fn cleanup(&mut self) {
        if let Some(stream) = self.json_stream.take() {
            let _ = stream.flush();
        }
    }
}

impl AbstractPlugin for DebugWitnessPlugin {
    fn plugin_name(&self) -> String {
        "debug_witness".to_string()
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database(|db| -> Result<(), PluginError> {
            for notification in notifications {
                self.handle_notification(db, notification)
                    .map_err(|error| PluginError::assert(error.to_string()))?;
            }
            Ok(())
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))?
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
        let key = default_debug_private_key_pair();
        let options = [OptionSpec::value("debug-private-key")
            .default_value(&default_value_vector(&key))
            .describe("Tuple of [PublicKey, WIF private key] (may specify multiple times)")];
        for option in options {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "debug_witness plugin:  plugin_initialize() begin"
        );
        self.options = Some(options.clone());

        if options.count("debug-private-key") > 0 {
            let text = options.value("debug-private-key").unwrap_or_default();
            let strings = private_key_option_strings(text)
                .map_err(|error| PluginError::assert(error.to_string()))?;
            for string in strings {
                let pair: (PublicKeyType, String) =
                    app_core::plugin::dejsonify(&string, GRAPHENE_MAX_NESTED_OBJECTS)?;
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "debug key for ${public}",
                    ("public", pair.0.to_string())
                );
                let private_key =
                    match wif_to_key(&pair.1).and_then(|secret| PrivateKey::from_bytes(&secret)) {
                        Some(key) => key,
                        None => {
                            // The key isn't in WIF format; see if it is still the
                            // old native private key format.
                            match native_private_key(&pair.1) {
                                Some(key) => key,
                                None => {
                                    return Err(PluginError::assert(format!(
                                        "Invalid WIF-format private key {}",
                                        pair.1
                                    )));
                                }
                            }
                        }
                    };
                self.private_keys.insert(pair.0, private_key);
            }
        }

        let app = self.base.app();
        app.set_debug_api_source(Rc::new(crate::debug_api::DebugApi::new(&app)));
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "debug_witness plugin:  plugin_initialize() end"
        );
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "debug_witness_plugin::plugin_startup() begin"
        );
        // The C++ connects applied_block, changed_objects and
        // removed_objects here; notifications are handled on demand instead.
        let app = self.base.app();
        app.set_debug_api_source(Rc::new(crate::debug_api::DebugApi::new(&app)));
        self.started = true;
        Ok(())
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        self.cleanup();
        self.started = false;
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl Drop for DebugWitnessPlugin {
    /// The C++ `~debug_witness_plugin() { cleanup(); }`.
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// The deterministic debug key the C++ uses as the option default:
/// `private_key::regenerate(sha256("nathan"))`.
pub fn default_debug_private_key() -> PrivateKey {
    let secret = Sha256::digest(b"nathan");
    PrivateKey::from_bytes(&secret).expect("sha256(\"nathan\") is a valid secp256k1 secret")
}

/// The `[PublicKey, WIF]` text of the default debug key.
pub fn default_debug_private_key_pair() -> (PublicKeyType, String) {
    let key = default_debug_private_key();
    let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
    (public, key_to_wif(&key.get_secret()))
}

/// Split a stored multi-value option into the strings it stands for.
fn private_key_option_strings(value: &str) -> Result<Vec<String>, DebugWitnessError> {
    match json::from_string(value)? {
        Variant::Array(items) => {
            // `[public key, WIF]` is one pair, not two strings.
            if items.len() == 2 {
                if let (Ok(first), Ok(_)) = (items[0].as_string(), items[1].as_string()) {
                    if PublicKeyType::from_base58(&first).is_ok() {
                        return Ok(vec![value.to_string()]);
                    }
                }
            }
            let mut strings = Vec::with_capacity(items.len());
            for item in &items {
                strings.push(item.as_string()?);
            }
            Ok(strings)
        }
        Variant::String(text) => Ok(vec![text]),
        _ => Err(DebugWitnessError::Assert(
            "expected a string or an array of strings".to_string(),
        )),
    }
}

/// The old native private-key form: a JSON array of 32 bytes, or a
/// 64-character hex string. `None` when the text is neither.
fn native_private_key(text: &str) -> Option<PrivateKey> {
    // The hex form is checked first: a 64-digit string parses as a number,
    // not as the string it is.
    if text.len() == 64 {
        let mut bytes = [0u8; 32];
        if let Ok(32) = fc_crypto::hex::from_hex(text.as_bytes(), &mut bytes) {
            return PrivateKey::from_bytes(&bytes);
        }
    }
    let variant = json::from_string(text).ok()?;
    let bytes: Option<[u8; 32]> = match &variant {
        Variant::Array(items) if items.len() == 32 => {
            let mut bytes = [0u8; 32];
            for (slot, item) in bytes.iter_mut().zip(items.iter()) {
                let value = item.as_uint64().ok()?;
                if value > 255 {
                    return None;
                }
                *slot = value as u8;
            }
            Some(bytes)
        }
        Variant::String(text) if text.len() == 64 => {
            let mut bytes = [0u8; 32];
            match fc_crypto::hex::from_hex(text.as_bytes(), &mut bytes) {
                Ok(32) => Some(bytes),
                _ => None,
            }
        }
        _ => None,
    };
    PrivateKey::from_bytes(&bytes?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use app_core::plugin::PluginRegistry;
    use chain_core::account::AccountObject;
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use chain_core::global::{
        ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
    };
    use chain_core::governance::{WitnessIndex, WitnessObject, WitnessScheduleObject};
    use chain_core::history::BlockSummaryObject;
    use chain_types::impl_ids::WitnessScheduleId;
    use protocol::core::block::{BlockHeader, SignedBlock, SignedBlockHeader};
    use protocol::types::hash_types::BlockIdType;
    use protocol::types::ids::WitnessId;
    use util_misc::program_options::parse_command_line;

    /// A temporary directory that removes itself.
    struct TempDir(PathBuf);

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
            "plugin-debug-witness-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    const BLOCK_SECRET: [u8; 32] = [7u8; 32];

    fn block_private_key() -> PrivateKey {
        PrivateKey::from_bytes(&BLOCK_SECRET).unwrap()
    }

    fn block_public_key() -> PublicKey {
        PublicKey::new(block_private_key().get_public_key().serialize())
    }

    fn block_public_key_type() -> PublicKeyType {
        PublicKeyType::new(PublicKeyData(
            block_private_key().get_public_key().serialize(),
        ))
    }

    fn application() -> Application {
        Application::new()
    }

    fn open_witness_database(app: &Application, dir: &Path) {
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
                "plugin-debug-witness-test",
            )
        })
        .unwrap()
        .unwrap();

        app.with_chain_database_mut(|db| {
            db.modify::<WitnessObject, _>(WitnessId::new(0).unwrap().to_object_id(), |witness| {
                witness.signing_key = block_public_key()
            })
            .unwrap();
            db.modify::<WitnessScheduleObject, _>(
                WitnessScheduleId::default().to_object_id(),
                |schedule| schedule.current_shuffled_witnesses = vec![WitnessId::new(0).unwrap()],
            )
            .unwrap();
        });
    }

    fn plugin(app: &Application) -> DebugWitnessPlugin {
        DebugWitnessPlugin::new(ApplicationHandle::new(app))
    }

    fn description(plugin: &DebugWitnessPlugin) -> (OptionsDescription, OptionsDescription) {
        let mut cli = OptionsDescription::new("debug witness plugin");
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        (cli, cfg)
    }

    fn options(plugin: &DebugWitnessPlugin, args: &[&str]) -> OptionsMap {
        let (cli, _) = description(plugin);
        let mut argv = vec!["prog".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        let map = parse_command_line(&argv, &cli).unwrap();
        OptionsMap::with_command_line(map)
    }

    fn block(number: u32) -> SignedBlock {
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&(number - 1).to_be_bytes());
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous: BlockIdType::from_bytes(previous),
                timestamp: chain_core::helpers::TimePointSec::new(number * 10).into(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    #[test]
    fn options_are_registered_on_both_descriptions() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, cfg) = description(&plugin);
        assert!(
            cli.options()
                .iter()
                .any(|option| option.name() == "debug-private-key")
        );
        assert!(
            cfg.options()
                .iter()
                .any(|option| option.name() == "debug-private-key")
        );
        let option = cli
            .options()
            .iter()
            .find(|option| option.name() == "debug-private-key")
            .unwrap();
        assert!(option.default_value_text().unwrap().starts_with("[\"BTS"));
    }

    #[test]
    fn option_parsing_fills_the_private_keys() {
        let app = application();
        let mut plugin = plugin(&app);
        let key = block_private_key();
        let pair = format!(
            "[\"{}\", \"{}\"]",
            block_public_key_type(),
            key_to_wif(&key.get_secret())
        );
        let map = options(&plugin, &["--debug-private-key", &pair]);
        plugin.plugin_initialize(&map).unwrap();
        assert_eq!(plugin.private_keys().len(), 1);
        assert!(plugin.private_keys().contains_key(&block_public_key_type()));
    }

    #[test]
    fn default_option_is_a_valid_pair() {
        let (public, wif) = default_debug_private_key_pair();
        let secret = wif_to_key(&wif).unwrap();
        let key = PrivateKey::from_bytes(&secret).unwrap();
        assert_eq!(
            public,
            PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()))
        );
    }

    #[test]
    fn native_private_key_form_is_accepted() {
        let app = application();
        let mut plugin = plugin(&app);
        let key = PrivateKey::from_bytes(&[17u8; 32]).unwrap();
        let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
        let hex = fc_crypto::hex::to_hex(&key.get_secret());
        let map = options(
            &plugin,
            &[
                "--debug-private-key",
                &format!("[\"{}\", \"{}\"]", public, hex),
            ],
        );
        plugin.plugin_initialize(&map).unwrap();
        assert_eq!(plugin.private_keys().len(), 1);
        assert_eq!(
            plugin.private_keys()[&public].get_secret(),
            key.get_secret()
        );
    }

    #[test]
    fn invalid_private_key_is_rejected() {
        let app = application();
        let mut plugin = plugin(&app);
        let pair = format!("[\"{}\", \"not-a-key\"]", block_public_key_type());
        let map = options(&plugin, &["--debug-private-key", &pair]);
        assert!(matches!(
            plugin.plugin_initialize(&map),
            Err(PluginError::Assert(message)) if message.contains("Invalid WIF-format private key")
        ));
    }

    #[test]
    fn lifecycle_through_the_registry() {
        let app = application();
        let mut registry = PluginRegistry::new();
        registry.register(Box::new(plugin(&app)), false).unwrap();
        registry.enable("debug_witness").unwrap();
        let plugin = registry.active("debug_witness").unwrap();
        plugin
            .borrow_mut()
            .plugin_initialize(&OptionsMap::new())
            .unwrap();
        plugin.borrow_mut().plugin_startup().unwrap();
        assert!(
            plugin
                .borrow()
                .as_any()
                .downcast_ref::<DebugWitnessPlugin>()
                .unwrap()
                .is_started()
        );
        plugin.borrow_mut().plugin_shutdown().unwrap();
        assert!(
            !plugin
                .borrow()
                .as_any()
                .downcast_ref::<DebugWitnessPlugin>()
                .unwrap()
                .is_started()
        );
    }

    #[test]
    fn no_database_indices_are_registered_by_the_plugin() {
        let db = Database::new();
        assert!(db.get_index_type::<WitnessIndex>().is_ok());
        assert!(db.get_index(0, 1).is_err());
    }

    #[test]
    fn json_stream_writes_changed_removed_and_applied() {
        let dir = temp_dir("stream");
        let dest = dir.0.join("objects.json");
        let app = application();
        let mut plugin = plugin(&app);
        plugin.set_json_object_stream(&dest).unwrap();

        let mut db = Database::new();
        let account = db
            .create::<AccountObject, _>(|account| account.name = "alice".to_string())
            .unwrap();
        plugin
            .handle_notification(
                &db,
                &Notification::ChangedObjects(vec![account], Default::default()),
            )
            .unwrap();
        plugin
            .handle_notification(
                &db,
                &Notification::RemovedObjects(vec![account], Default::default()),
            )
            .unwrap();
        plugin
            .handle_notification(&db, &Notification::AppliedBlock(block(4)))
            .unwrap();
        plugin.flush_json_object_stream().unwrap();

        let text = std::fs::read_to_string(&dest).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        let changed = json::from_string(lines[0]).unwrap();
        assert_eq!(
            changed
                .get_object()
                .unwrap()
                .get("name")
                .unwrap()
                .as_string()
                .unwrap(),
            "alice"
        );
        let removed = json::from_string(lines[1]).unwrap();
        assert_eq!(
            removed
                .get_object()
                .unwrap()
                .get("id")
                .unwrap()
                .as_string()
                .unwrap(),
            "1.2.0"
        );
        let applied = json::from_string(lines[2]).unwrap();
        assert_eq!(
            applied.get_object().unwrap().get("bn").unwrap(),
            &Variant::from(4u64)
        );

        std::fs::remove_dir_all(&dir.0).unwrap();
    }

    #[test]
    fn notifications_are_drained_in_order() {
        let dir = temp_dir("drain");
        let dest = dir.0.join("objects.json");
        let app = application();
        let mut plugin = plugin(&app);
        plugin.set_json_object_stream(&dest).unwrap();
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<AccountObject, _>(|_| {}).unwrap();
        let session = db.start_undo_session(false);
        db.modify::<AccountObject, _>(ObjectIdType::new(1, 2, 0).unwrap(), |account| {
            account.name = "bob".to_string();
        })
        .unwrap();
        db.notify_changed_objects();
        db.notify_applied_block(&block(1));
        db.undo_session(session).unwrap();
        plugin.drain_notifications(&mut db).unwrap();
        plugin.flush_json_object_stream().unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert!(text.lines().count() >= 2);
        assert!(text.lines().last().unwrap().starts_with("{\"bn\":1}"));
        std::fs::remove_dir_all(&dir.0).unwrap();
    }

    #[test]
    fn generate_blocks_with_the_debug_key() {
        let dir = temp_dir("generate");
        let app = application();
        open_witness_database(&app, &dir.0);
        let wif = key_to_wif(&block_private_key().get_secret());
        let api = crate::debug_api::DebugApi::new(&app);
        api.debug_generate_blocks(&wif, 1).unwrap();
        app.with_chain_database(|db| assert_eq!(db.head_block_num(), 1))
            .unwrap();
    }

    #[test]
    fn generate_blocks_changes_a_foreign_witness_key() {
        let dir = temp_dir("generate-foreign");
        let app = application();
        open_witness_database(&app, &dir.0);
        // The scheduled witness signs with another key.
        let other = PrivateKey::from_bytes(&[9u8; 32]).unwrap();
        app.with_chain_database_mut(|db| {
            db.modify::<WitnessObject, _>(WitnessId::new(0).unwrap().to_object_id(), |witness| {
                witness.signing_key = PublicKey::new(other.get_public_key().serialize())
            })
            .unwrap();
        });
        let wif = key_to_wif(&block_private_key().get_secret());
        let api = crate::debug_api::DebugApi::new(&app);
        // The first iteration would call debug_update on block 0, which has no
        // head block to re-apply; the C++ has the same failure, so generate one
        // block with the witness's own key first.
        api.debug_generate_blocks(&key_to_wif(&other.get_secret()), 2)
            .unwrap();
        // The debug key replaces the witness key by re-applying the head
        // block, which needs a block below it in the fork database.
        api.debug_generate_blocks(&wif, 1).unwrap();
        app.with_chain_database(|db| assert_eq!(db.head_block_num(), 3))
            .unwrap();
    }

    #[test]
    fn update_object_through_the_debug_api() {
        let dir = temp_dir("update");
        let app = application();
        open_witness_database(&app, &dir.0);
        app.with_chain_database_mut(|db| {
            db.create::<AccountObject, _>(|account| account.name = "alice".to_string())
                .unwrap();
        });
        let api = crate::debug_api::DebugApi::new(&app);
        let wif = key_to_wif(&block_private_key().get_secret());
        // `debug_update` pops and re-applies the head block, which needs a
        // block below it in the fork database.
        api.debug_generate_blocks(&wif, 2).unwrap();

        let mut update = fc_base::variant_object::MutableVariantObject::new();
        update
            .set("_action", Variant::from("update"))
            .set("id", Variant::from("1.2.0"))
            .set("name", Variant::from("renamed"));
        api.debug_update_object(update.into_object()).unwrap();
        app.with_chain_database(|db| {
            assert_eq!(
                db.get::<AccountObject>(ObjectIdType::new(1, 2, 0).unwrap())
                    .unwrap()
                    .name,
                "renamed"
            )
        })
        .unwrap();
    }

    #[test]
    fn push_blocks_from_a_block_database() {
        use chain_core::block_database::BlockDatabase;

        let dir = temp_dir("push");
        let app = application();
        open_witness_database(&app, &dir.0);
        let wif = key_to_wif(&block_private_key().get_secret());
        let api = crate::debug_api::DebugApi::new(&app);

        // Generate two signed blocks and keep them in a block database.
        api.debug_generate_blocks(&wif, 2).unwrap();
        let blocks_dir = dir.0.join("source-blocks");
        let mut block_db = BlockDatabase::new();
        block_db.open(&blocks_dir).unwrap();
        app.with_chain_database(|db| {
            for num in 1..=2u32 {
                let block = db.fetch_block_by_number(num).unwrap();
                block_db.store(&block.header.id().unwrap(), &block).unwrap();
            }
        })
        .unwrap();
        block_db.close();

        // A fresh chain database receives them.
        let app2 = application();
        let dir2 = temp_dir("push-target");
        open_witness_database(&app2, &dir2.0);
        let api2 = crate::debug_api::DebugApi::new(&app2);
        api2.debug_push_blocks(blocks_dir.to_str().unwrap(), 2)
            .unwrap();
        app2.with_chain_database(|db| assert_eq!(db.head_block_num(), 2))
            .unwrap();

        std::fs::remove_dir_all(&dir2.0).unwrap();
    }

    #[test]
    fn json_stream_writes_are_ordered_and_flushed_while_the_worker_is_blocked() {
        let dir = temp_dir("worker-stream");
        let dest = dir.0.join("objects.json");
        std::fs::write(dir.0.join("config.ini"), "io-threads = 1\n").unwrap();

        let app = application();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        app_core::config_util::load_configuration_options(&dir.0, &cfg, &mut options).unwrap();
        app.initialize(&dir.0, options).unwrap();

        // Occupy the only worker so queued stream writes cannot run yet.
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        assert!(app.post_io_job(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx.recv().unwrap();

        let mut plugin = plugin(&app);
        plugin.set_json_object_stream(&dest).unwrap();
        let db = Database::new();
        for number in 1..=3u32 {
            plugin
                .handle_notification(&db, &Notification::AppliedBlock(block(number)))
                .unwrap();
        }
        // The notification calls returned after queueing; the blocked worker
        // wrote nothing.
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), 0);

        // Flush drains the queue on the calling thread even though the worker
        // is blocked.
        plugin.flush_json_object_stream().unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(text, "{\"bn\":1}\n{\"bn\":2}\n{\"bn\":3}\n");

        // Cleanup also drains a line whose worker job has not run.
        plugin
            .handle_notification(&db, &Notification::AppliedBlock(block(4)))
            .unwrap();
        plugin.cleanup();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(text, "{\"bn\":1}\n{\"bn\":2}\n{\"bn\":3}\n{\"bn\":4}\n");
        assert!(!plugin.has_json_object_stream());

        release_tx.send(()).unwrap();
        app.shutdown().unwrap();
        std::fs::remove_dir_all(&dir.0).unwrap();
    }
}
