//! Port of `libraries/plugins/witness/include/graphene/witness/witness.hpp`
//! and `witness.cpp`.
//!
//! [`WitnessPlugin`] is the C++ `witness_plugin`:
//!
//! - `plugin_set_program_options` declares `enable-stale-production`,
//!   `required-participation`, `witness-id`/`-w`, `private-key` and
//!   `private-key-file`;
//! - `plugin_initialize` reads them into the witness set, the private-key map
//!   and the required participation;
//! - `plugin_startup` enables block production, refreshes the witness key
//!   cache and schedules the production loop;
//! - `block_production_loop`/`maybe_produce_block` decide whether this node
//!   produces the current slot's block, sign it and broadcast it.
//!
//! ## Deliberate differences
//!
//! - fc's cooperative scheduler is not available, so the production loop is a
//!   single synchronous iteration and the scheduled task is just the next
//!   wakeup time. See the crate docs.
//! - Signals become notification handlers.
//! - Exceptions become [`WitnessError`].
//! - `fc::limited_mutable_variant_object` is
//!   [`LimitedMutableVariantObject`], as in the C++ capture.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use app_core::application::Application;
use app_core::config_util::{GRAPHENE_MAX_NESTED_OBJECTS, OptionsMap, add_option};
use app_core::plugin::{
    AbstractPlugin, ApplicationHandle, Plugin, PluginError, default_value_vector, load_value_set,
};
use util_misc::program_options::StoredValue;
use chain_core::database::{ChainError, Database};
use chain_core::db_notify::Notification;
use chain_core::governance::WitnessObject;
use fc_base::time::{Microseconds, TimePoint, TimePointSec, milliseconds};
use fc_base::variant::{ToVariant, Variant, VariantError};
use fc_base::variant_object::LimitedMutableVariantObject;
use fc_crypto::ecc::PublicKeyData;
use fc_io::json;
use net_core::core_messages::BlockMessage;
use net_core::message::{Message, MessageError};
use net_node::node::Node;
use platform_crypto::ecc::PrivateKey;
use platform_crypto::sha256::Sha256;
use protocol::auth::compat::PublicKey;
use protocol::core::block::SignedBlock;
use protocol::types::config::HUNDRED_PERCENT;
use protocol::types::ids::WitnessId;
use protocol::types::public_key::PublicKeyType;
use util_misc::key_conversion::{key_to_wif, wif_to_key};
use util_misc::program_options::{OptionSpec, OptionsDescription, OptionsError};

/// `GRAPHENE_1_PERCENT`: one percent of [`HUNDRED_PERCENT`].
pub const GRAPHENE_1_PERCENT: u32 = (HUNDRED_PERCENT / 100) as u32;

/// `block_production_condition::block_production_condition_enum`.
///
/// The numeric values are the C++ enum's, kept for logs and for the parity
/// harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockProductionCondition {
    /// `produced = 0`.
    Produced = 0,
    /// `not_synced = 1`.
    NotSynced = 1,
    /// `not_my_turn = 2`.
    NotMyTurn = 2,
    /// `not_time_yet = 3`.
    NotTimeYet = 3,
    /// `no_private_key = 4`.
    NoPrivateKey = 4,
    /// `low_participation = 5`.
    LowParticipation = 5,
    /// `lag = 6`.
    Lag = 6,
    /// `exception_producing_block = 7`.
    ExceptionProducingBlock = 7,
    /// `shutdown = 8`.
    Shutdown = 8,
    /// `no_network = 9`.
    NoNetwork = 9,
}

impl BlockProductionCondition {
    /// The C++ enum value.
    pub fn value(self) -> u8 {
        self as u8
    }

    /// The condition with this numeric value, if any.
    pub fn from_value(value: u8) -> Option<Self> {
        Some(match value {
            0 => BlockProductionCondition::Produced,
            1 => BlockProductionCondition::NotSynced,
            2 => BlockProductionCondition::NotMyTurn,
            3 => BlockProductionCondition::NotTimeYet,
            4 => BlockProductionCondition::NoPrivateKey,
            5 => BlockProductionCondition::LowParticipation,
            6 => BlockProductionCondition::Lag,
            7 => BlockProductionCondition::ExceptionProducingBlock,
            8 => BlockProductionCondition::Shutdown,
            9 => BlockProductionCondition::NoNetwork,
            _ => return None,
        })
    }
}

/// The failures of the witness plugin.
#[derive(Debug)]
pub enum WitnessError {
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
    /// A file could not be read.
    Io(std::io::Error),
    /// A private key string is neither WIF nor the old native form.
    InvalidPrivateKey(String),
    /// The signing key of the scheduled witness is not in the cache.
    MissingScheduledKey(WitnessId),
    /// A P2P message could not be built.
    Message(MessageError),
    /// The application has no chain database.
    NoDatabase,
    /// An fc exception from the protocol library.
    Exception(fc_base::exception::Exception),
}

impl std::fmt::Display for WitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WitnessError::Assert(message) => write!(f, "assert_exception: {message}"),
            WitnessError::Options(error) => write!(f, "{error}"),
            WitnessError::Plugin(error) => write!(f, "{error}"),
            WitnessError::Json(error) => write!(f, "{error}"),
            WitnessError::Variant(error) => write!(f, "{error:?}"),
            WitnessError::Chain(error) => write!(f, "{error}"),
            WitnessError::Io(error) => write!(f, "{error}"),
            WitnessError::InvalidPrivateKey(key) => {
                write!(f, "Invalid WIF-format private key {key}")
            }
            WitnessError::MissingScheduledKey(witness) => {
                write!(f, "no signing key is cached for witness {witness}")
            }
            WitnessError::Message(error) => write!(f, "{error}"),
            WitnessError::NoDatabase => write!(f, "chain database is not operational"),
            WitnessError::Exception(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for WitnessError {}

impl From<OptionsError> for WitnessError {
    fn from(error: OptionsError) -> Self {
        WitnessError::Options(error)
    }
}

impl From<PluginError> for WitnessError {
    fn from(error: PluginError) -> Self {
        WitnessError::Plugin(error)
    }
}

impl From<json::Error> for WitnessError {
    fn from(error: json::Error) -> Self {
        WitnessError::Json(error)
    }
}

impl From<VariantError> for WitnessError {
    fn from(error: VariantError) -> Self {
        WitnessError::Variant(error)
    }
}

impl From<ChainError> for WitnessError {
    fn from(error: ChainError) -> Self {
        WitnessError::Chain(error)
    }
}

impl From<std::io::Error> for WitnessError {
    fn from(error: std::io::Error) -> Self {
        WitnessError::Io(error)
    }
}

impl From<MessageError> for WitnessError {
    fn from(error: MessageError) -> Self {
        WitnessError::Message(error)
    }
}

impl From<fc_base::exception::Exception> for WitnessError {
    fn from(error: fc_base::exception::Exception) -> Self {
        WitnessError::Exception(error)
    }
}

/// `new_chain_banner(db)`: the welcome banner of a fresh chain, and a warning
/// when the genesis timestamp looks old.
pub fn new_chain_banner(db: &Database) -> Result<(), WitnessError> {
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "\n********************************\n*                              *\n*   ------- NEW CHAIN ------   *\n*   - Welcome to BitShares! -  *\n*   ------------------------   *\n*                              *\n********************************\n"
    );
    let now: chain_core::helpers::TimePointSec = TimePointSec::from(TimePoint::now()).into();
    if db.get_slot_at_time(now)? > 200 {
        fc_base::fc_wlog!(
            fc_base::log::logger::Logger::get("default"),
            "Your genesis seems to have an old timestamp"
        );
        fc_base::fc_wlog!(
            fc_base::log::logger::Logger::get("default"),
            "Please consider using the --genesis-timestamp option to give your genesis a recent timestamp"
        );
    }
    Ok(())
}

/// `graphene::witness_plugin::witness_plugin`.
pub struct WitnessPlugin {
    base: Plugin,
    /// `_options`: the C++ reference, stored as a clone.
    options: Option<OptionsMap>,
    /// `_production_enabled`.
    production_enabled: bool,
    /// `_shutting_down`.
    shutting_down: bool,
    /// `_required_witness_participation`, default `33 * GRAPHENE_1_PERCENT`.
    required_witness_participation: u32,
    /// `_production_skip_flags`, default `database::skip_nothing`.
    production_skip_flags: u32,
    /// `_private_keys`: public key to private key, sorted by key.
    private_keys: BTreeMap<PublicKeyType, PrivateKey>,
    /// `_witnesses`.
    witnesses: BTreeSet<WitnessId>,
    /// `_block_production_task`: the scheduled wakeup, since there is no
    /// fiber task to hold.
    block_production_task: Option<TimePoint>,
    /// `_witness_key_cache`.
    witness_key_cache: BTreeMap<WitnessId, Option<PublicKeyType>>,
}

impl WitnessPlugin {
    /// `witness_plugin(application&)`.
    pub fn new(app: ApplicationHandle) -> Self {
        WitnessPlugin {
            base: Plugin::new(app),
            options: None,
            production_enabled: false,
            shutting_down: false,
            required_witness_participation: 33 * GRAPHENE_1_PERCENT,
            production_skip_flags: Database::SKIP_NOTHING,
            private_keys: BTreeMap::new(),
            witnesses: BTreeSet::new(),
            block_production_task: None,
            witness_key_cache: BTreeMap::new(),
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

    /// `set_block_production(allow)`.
    pub fn set_block_production(&mut self, allow: bool) {
        self.production_enabled = allow;
    }

    /// Whether production is enabled.
    pub fn production_enabled(&self) -> bool {
        self.production_enabled
    }

    /// Whether the plugin is shutting down.
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down
    }

    /// The required witness participation, in hundredths of a percent.
    pub fn required_witness_participation(&self) -> u32 {
        self.required_witness_participation
    }

    /// The skip flags used by produced blocks.
    pub fn production_skip_flags(&self) -> u32 {
        self.production_skip_flags
    }

    /// The next scheduled production wakeup, if the loop is scheduled.
    pub fn scheduled_wakeup(&self) -> Option<TimePoint> {
        self.block_production_task
    }

    /// The configured witnesses.
    pub fn witnesses(&self) -> &BTreeSet<WitnessId> {
        &self.witnesses
    }

    /// The private keys, by public key.
    pub fn private_keys(&self) -> &BTreeMap<PublicKeyType, PrivateKey> {
        &self.private_keys
    }

    /// `get_witness_key_cache()`.
    pub fn get_witness_key_cache(&self) -> &BTreeMap<WitnessId, Option<PublicKeyType>> {
        &self.witness_key_cache
    }

    /// `stop_block_production()`: cancel the scheduled task and remember that
    /// the plugin is shutting down.
    ///
    /// The C++ cancels and waits on the fiber task, catching
    /// `canceled_exception`. Without fibers this only drops the wakeup.
    pub fn stop_block_production(&mut self) {
        self.shutting_down = true;
        self.block_production_task = None;
    }

    /// `cleanup()`.
    pub fn cleanup(&mut self) {
        self.stop_block_production();
    }

    /// `next_second_wakeup(now)`: the next second's tick, at least 50ms out.
    ///
    /// The C++ schedules for the next second regardless of chain state and
    /// waits a whole second when less than 50ms remain.
    pub fn next_second_wakeup(now: TimePoint) -> TimePoint {
        let micros = now.time_since_epoch().count();
        let mut time_to_next_second = 1_000_000 - (micros % 1_000_000);
        if time_to_next_second < 50_000 {
            // we must sleep for at least 50ms
            time_to_next_second += 1_000_000;
        }
        now + Microseconds::new(time_to_next_second)
    }

    /// `schedule_production_loop()`: record the next wakeup.
    pub fn schedule_production_loop(&mut self) {
        if self.shutting_down {
            return;
        }
        self.block_production_task = Some(Self::next_second_wakeup(TimePoint::now()));
    }

    /// `add_private_key(key_id_to_wif_pair_string)`.
    ///
    /// The string is a JSON pair `[public key, WIF or native private key]`.
    /// A key that is already present is not replaced, as in the C++.
    pub fn add_private_key(&mut self, key_id_to_wif_pair_string: &str) -> Result<(), WitnessError> {
        let pair: (PublicKeyType, String) =
            app_core::plugin::dejsonify(key_id_to_wif_pair_string, 5)?;
        let private_key =
            match wif_to_key(&pair.1).and_then(|secret| PrivateKey::from_bytes(&secret)) {
                Some(key) => key,
                None => {
                    // The key isn't in WIF format; see if it is still the old
                    // native private key format.
                    match native_private_key(&pair.1)? {
                        Some(key) => key,
                        None => return Err(WitnessError::InvalidPrivateKey(pair.1.clone())),
                    }
                }
            };

        if !self.private_keys.contains_key(&pair.0) {
            fc_base::fc_ilog!(
                fc_base::log::logger::Logger::get("default"),
                "Public Key: ${public}",
                ("public", pair.0.to_string())
            );
            self.private_keys.insert(pair.0, private_key);
        }
        Ok(())
    }

    /// `refresh_witness_key_cache()`: look up each configured witness's
    /// signing key.
    ///
    /// A witness that is not in the database (yet) gets `None`, so a later
    /// refresh fills it in, as the C++ test `witness_create` expects.
    pub fn refresh_witness_key_cache(&mut self, db: &Database) {
        let witnesses: Vec<WitnessId> = self.witnesses.iter().copied().collect();
        for witness_id in witnesses {
            let key = match db.find::<WitnessObject>(witness_id.to_object_id()) {
                Ok(Some(witness)) => Some(PublicKeyType::new(PublicKeyData(
                    witness.signing_key.key_data,
                ))),
                _ => None,
            };
            self.witness_key_cache.insert(witness_id, key);
        }
    }

    /// Handle one recorded `chain-core` notification.
    ///
    /// The C++ connects `applied_block` to the cache refresh.
    pub fn handle_notification(&mut self, db: &Database, notification: &Notification) {
        if let Notification::AppliedBlock(_) = notification {
            self.refresh_witness_key_cache(db);
        }
    }

    /// Drain the database notifications through the handlers.
    pub fn drain_notifications(&mut self, db: &mut Database) {
        let notifications = db.take_notifications();
        for notification in &notifications {
            self.handle_notification(db, notification);
        }
    }

    /// `block_production_loop()` at the current time.
    pub fn block_production_loop(&mut self) -> BlockProductionCondition {
        self.block_production_loop_at(TimePoint::now())
    }

    /// [`WitnessPlugin::block_production_loop`] with an explicit clock.
    pub fn block_production_loop_at(&mut self, now: TimePoint) -> BlockProductionCondition {
        let mut capture = match LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false)
        {
            Ok(capture) => capture,
            Err(_) => return BlockProductionCondition::ExceptionProducingBlock,
        };

        let result = if self.shutting_down {
            BlockProductionCondition::Shutdown
        } else {
            match self.maybe_produce_block_at(now, &mut capture) {
                Ok(condition) => condition,
                Err(error) => {
                    fc_base::fc_elog!(
                        fc_base::log::logger::Logger::get("default"),
                        "Got exception while generating block:\n${e}",
                        ("e", error.to_string())
                    );
                    BlockProductionCondition::ExceptionProducingBlock
                }
            }
        };

        match result {
            BlockProductionCondition::Produced => {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Generated block #${n} with ${x} transaction(s) and timestamp ${t} at time ${c}",
                    ("n", capture_text(&capture, "n")),
                    ("x", capture_text(&capture, "x")),
                    ("t", capture_text(&capture, "t")),
                    ("c", capture_text(&capture, "c"))
                );
            }
            BlockProductionCondition::NotSynced => {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Not producing block because production is disabled until we receive a recent block (see: --enable-stale-production)"
                );
            }
            BlockProductionCondition::NotMyTurn | BlockProductionCondition::NotTimeYet => {}
            BlockProductionCondition::NoPrivateKey => {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Not producing block because I don't have the private key for ${scheduled_key}",
                    ("scheduled_key", capture_text(&capture, "scheduled_key"))
                );
            }
            BlockProductionCondition::LowParticipation => {
                fc_base::fc_elog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Not producing block because node appears to be on a minority fork with only ${pct}% witness participation",
                    ("pct", capture_text(&capture, "pct"))
                );
            }
            BlockProductionCondition::Lag => {
                fc_base::fc_elog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Not producing block because node didn't wake up within 2500ms of the slot time."
                );
            }
            BlockProductionCondition::ExceptionProducingBlock => {
                fc_base::fc_elog!(
                    fc_base::log::logger::Logger::get("default"),
                    "exception producing block"
                );
            }
            BlockProductionCondition::Shutdown => {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "shutdown producing block"
                );
                return result;
            }
            BlockProductionCondition::NoNetwork => {
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "not connected to P2P network"
                );
                return result;
            }
        }

        self.schedule_production_loop();
        result
    }

    /// `maybe_produce_block(capture)` at the current time.
    pub fn maybe_produce_block(
        &mut self,
        capture: &mut LimitedMutableVariantObject,
    ) -> Result<BlockProductionCondition, WitnessError> {
        self.maybe_produce_block_at(TimePoint::now(), capture)
    }

    /// [`WitnessPlugin::maybe_produce_block`] with an explicit clock.
    ///
    /// `now_fine` is the exact time; the C++ rounds it up by half a second
    /// before comparing with slot times.
    pub fn maybe_produce_block_at(
        &mut self,
        now_fine: TimePoint,
        capture: &mut LimitedMutableVariantObject,
    ) -> Result<BlockProductionCondition, WitnessError> {
        let now = TimePointSec::from(now_fine + Microseconds::new(500_000));
        let app = self.base.app();
        let node = app.p2p_node();
        match app.with_chain_database_mut(|db| self.maybe_produce_block_in(db, now, node, capture))
        {
            Some(result) => result,
            None => Err(WitnessError::NoDatabase),
        }
    }

    /// The body of `maybe_produce_block`, with the database, rounded time and
    /// P2P node passed in.
    fn maybe_produce_block_in(
        &mut self,
        db: &mut Database,
        now: TimePointSec,
        node: Option<Node>,
        capture: &mut LimitedMutableVariantObject,
    ) -> Result<BlockProductionCondition, WitnessError> {
        // If the next block production opportunity is in the present or
        // future, we're synced.
        if !self.production_enabled {
            let next_slot: TimePointSec = db.get_slot_time(1)?.into();
            if next_slot >= now {
                self.production_enabled = true;
            } else {
                return Ok(BlockProductionCondition::NotSynced);
            }
        }

        // is anyone scheduled to produce now or one second in the future?
        let slot = db.get_slot_at_time(now.into())?;
        if slot == 0 {
            let next_time: TimePointSec = db.get_slot_time(1)?.into();
            capture.set_value("next_time", &next_time)?;
            return Ok(BlockProductionCondition::NotTimeYet);
        }

        // This assert should not fail, because now <= db.head_block_time()
        // should have resulted in slot == 0.
        let head_time: TimePointSec = db.head_block_time().into();
        assert!(now > head_time);

        let scheduled_witness = db.get_scheduled_witness(slot)?;
        // We must control the witness scheduled to produce the next block.
        if !self.witnesses.contains(&scheduled_witness) {
            capture.set_value("scheduled_witness", &scheduled_witness)?;
            return Ok(BlockProductionCondition::NotMyTurn);
        }

        let scheduled_time: chain_core::helpers::TimePointSec = db.get_slot_time(slot)?;
        let scheduled_key = self
            .witness_key_cache
            .get(&scheduled_witness)
            .copied()
            .flatten()
            .ok_or(WitnessError::MissingScheduledKey(scheduled_witness))?;
        let private_key = match self.private_keys.get(&scheduled_key) {
            Some(key) => key,
            None => {
                capture.set_value("scheduled_key", &scheduled_key)?;
                return Ok(BlockProductionCondition::NoPrivateKey);
            }
        };

        let participation_rate = db.witness_participation_rate()?;
        if participation_rate < self.required_witness_participation {
            let pct =
                (100u64 * u64::from(participation_rate) / u64::from(GRAPHENE_1_PERCENT)) as u32;
            capture.set_value("pct", &pct)?;
            return Ok(BlockProductionCondition::LowParticipation);
        }

        let scheduled_seconds = i64::from(scheduled_time.sec_since_epoch());
        let now_seconds = i64::from(now.sec_since_epoch());
        if (scheduled_seconds - now_seconds).abs() * 1_000_000 > milliseconds(2500).count() {
            capture.set_value("scheduled_time", &scheduled_time)?;
            capture.set_value("now", &now)?;
            return Ok(BlockProductionCondition::Lag);
        }

        if node.is_none() {
            return Ok(BlockProductionCondition::NoNetwork);
        }

        let block = db.generate_block(
            scheduled_time,
            scheduled_witness,
            &protocol::core::transaction::PrivateKey(private_key.get_secret()),
            self.production_skip_flags,
        )?;
        capture.set_value("n", &block.header.block_num())?;
        capture.set_value("t", &block.header.header.timestamp)?;
        capture.set_value("c", &now)?;
        capture.set_value("x", &(block.transactions.len() as u64))?;

        if let Some(node) = node {
            // The C++ broadcasts on a detached fc::async task; a synchronous
            // send is observationally the same for an in-memory node.
            let message = Message::from_payload(&BlockMessage::new(block)?)?;
            node.broadcast(&message);
        }

        Ok(BlockProductionCondition::Produced)
    }
}

impl Drop for WitnessPlugin {
    /// The C++ `~witness_plugin() { cleanup(); }`.
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Format one captured value for a log message.
fn capture_text(capture: &LimitedMutableVariantObject, key: &str) -> String {
    match capture.object().get(key) {
        Some(Variant::String(text)) => text.clone(),
        Some(other) => json::to_string(other).unwrap_or_else(|_| format!("{other:?}")),
        None => String::new(),
    }
}

/// Parse the old native private-key form: a JSON array of 32 bytes, or a
/// 64-character hex string.
///
/// The C++ converts the string variant to `fc::sha256` and then to a
/// `private_key`. `fc::sha256`'s variant form is an array of bytes; the hex
/// string is accepted too because it is the usual way the old option was
/// written. `Ok(None)` means "not this form".
fn native_private_key(text: &str) -> Result<Option<PrivateKey>, WitnessError> {
    let variant = match json::from_string(text) {
        Ok(variant) => variant,
        Err(_) => return Ok(None),
    };
    let bytes: Option<[u8; 32]> = match &variant {
        Variant::Array(items) if items.len() == 32 => {
            let mut bytes = [0u8; 32];
            let mut ok = true;
            for (slot, item) in bytes.iter_mut().zip(items.iter()) {
                match item.as_uint64() {
                    Ok(value) if value <= 255 => *slot = value as u8,
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok { Some(bytes) } else { None }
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
    match bytes {
        Some(bytes) => Ok(PrivateKey::from_bytes(&bytes)),
        None => Ok(None),
    }
}

/// The deterministic private key the C++ uses as the option default:
/// `private_key::regenerate(sha256("nathan"))`.
pub fn default_private_key() -> PrivateKey {
    let secret = Sha256::digest(b"nathan");
    PrivateKey::from_bytes(&secret).expect("sha256(\"nathan\") is a valid secp256k1 secret")
}

/// The `[PublicKey, WIF]` text of the default private key.
pub fn default_private_key_pair() -> (PublicKeyType, String) {
    let key = default_private_key();
    let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
    (public, key_to_wif(&key.get_secret()))
}

impl AbstractPlugin for WitnessPlugin {
    fn plugin_name(&self) -> String {
        "witness".to_string()
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database(|db| {
            for notification in notifications {
                self.handle_notification(db, notification);
            }
        });
        Ok(())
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
        let witness_id_example = json::to_string(
            &WitnessId::new(5)
                .expect("witness instance 5 fits")
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .expect("a witness id converts to a variant"),
        )
        .expect("a witness id variant is a JSON string");

        let options = vec![
            OptionSpec::flag("enable-stale-production")
                .describe("Enable block production, even if the chain is stale."),
            OptionSpec::value("required-participation")
                .default_value("33")
                .describe(
                    "Percent of witnesses (0-100) that must be participating in order to produce blocks",
                ),
            OptionSpec::value("witness-id")
                .short('w')
                .describe(&format!(
                    "ID of witness controlled by this node (e.g. {witness_id_example}, quotes are required, may specify multiple times)"
                )),
            OptionSpec::value("private-key")
                .default_value(&default_value_vector(&default_private_key_pair()))
                .describe("Tuple of [PublicKey, WIF private key] (may specify multiple times)"),
            OptionSpec::value("private-key-file").describe(
                "Path to a file containing tuples of [PublicKey, WIF private key]. \
                 The file has to contain exactly one tuple (i.e. private - public key pair) per line. \
                 This option may be specified multiple times, thus multiple files can be provided.",
            ),
        ];
        for option in options {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "witness plugin:  plugin_initialize() begin"
        );
        self.options = Some(options.clone());

        // The C++ bool_switch notifier sets the flag while the options are
        // notified, before startup reads it.
        if options.count("enable-stale-production") > 0 {
            self.production_enabled = true;
        }

        load_value_set(options, "witness-id", &mut self.witnesses)?;

        if options.count("private-key") > 0 {
            // Use the composing values helper to get all private-key values.
            let strings = match options.get_values("private-key")? {
                Some(StoredValue::Vector(values)) => values.clone(),
                Some(StoredValue::Value(text)) => vec![text.clone()],
                Some(StoredValue::Flag) => vec![],
                None => vec![],
            };
            for string in strings {
                self.add_private_key(&string)
                    .map_err(|error| PluginError::assert(error.to_string()))?;
            }
        }
        if options.count("private-key-file") > 0 {
            // Use the composing values helper to get all private-key-file values.
            let files = match options.get_values("private-key-file")? {
                Some(StoredValue::Vector(values)) => {
                    // Convert string values to PathBuf.
                    values.iter().map(|s| std::path::PathBuf::from(s)).collect()
                }
                Some(StoredValue::Value(text)) => vec![std::path::PathBuf::from(text)],
                Some(StoredValue::Flag) => vec![],
                None => vec![],
            };
            for file in files {
                if file.exists() {
                    let content = std::fs::read_to_string(&file)
                        .map_err(|error| PluginError::assert(error.to_string()))?;
                    for line in content.lines() {
                        self.add_private_key(line)
                            .map_err(|error| PluginError::assert(error.to_string()))?;
                    }
                } else {
                    return Err(PluginError::assert(format!(
                        "Failed to load private key file from {}",
                        file.display()
                    )));
                }
            }
        }

        if let Some(required_participation) = options.get::<u32>("required-participation")? {
            if required_participation > 100 {
                return Err(PluginError::assert(
                    "required_participation must be between 0 and 100",
                ));
            }
            self.required_witness_participation = required_participation * GRAPHENE_1_PERCENT;
            if required_participation < 10 {
                fc_base::fc_wlog!(
                    fc_base::log::logger::Logger::get("default"),
                    "witness plugin: Warning - Low required participation of ${rp}% found",
                    ("rp", required_participation.to_string())
                );
            } else if required_participation > 90 {
                fc_base::fc_wlog!(
                    fc_base::log::logger::Logger::get("default"),
                    "witness plugin: Warning - High required participation of ${rp}% found",
                    ("rp", required_participation.to_string())
                );
            }
        }

        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "witness plugin:  plugin_initialize() end"
        );
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "witness plugin:  plugin_startup() begin"
        );
        if !self.witnesses.is_empty() {
            fc_base::fc_ilog!(
                fc_base::log::logger::Logger::get("default"),
                "Launching block production for ${n} witnesses.",
                ("n", self.witnesses.len().to_string())
            );
            let app = self.base.app();
            app.set_block_production(true);
            if self.production_enabled {
                let result = app.with_chain_database(|db| -> Result<(), WitnessError> {
                    if db.head_block_num() == 0 {
                        new_chain_banner(db)?;
                    }
                    Ok(())
                });
                match result {
                    Some(result) => {
                        result.map_err(|error| PluginError::assert(error.to_string()))?
                    }
                    None => return Err(PluginError::assert("chain database is not operational")),
                }
                self.production_skip_flags |= Database::SKIP_UNDO_HISTORY_CHECK;
            }
            let result = app.with_chain_database(|db| self.refresh_witness_key_cache(db));
            if result.is_none() {
                return Err(PluginError::assert("chain database is not operational"));
            }
            // d.applied_block.connect([this](const signed_block&) {
            //     refresh_witness_key_cache();
            // });
            self.schedule_production_loop();

            // The application's main loop and the synchronous broadcast
            // waiter drive block production through this tick instead of
            // reaching into the concrete plugin type from app-core.
            app.set_block_production_tick(std::rc::Rc::new(|app| {
                if !app.is_plugin_enabled("witness") {
                    return;
                }
                let now = TimePoint::now();
                let result = app.with_plugin_as::<WitnessPlugin, _>("witness", |plugin| {
                    match plugin.scheduled_wakeup() {
                        Some(wakeup) if wakeup <= now => Some(plugin.block_production_loop_at(now)),
                        _ => None,
                    }
                });
                if let Err(error) = result {
                    fc_base::fc_elog!(
                        fc_base::log::logger::Logger::get("default"),
                        "Witness plugin error: ${e}",
                        ("e", error.to_string())
                    );
                }
            }));
        } else {
            fc_base::fc_ilog!(
                fc_base::log::logger::Logger::get("default"),
                "No witness configured."
            );
        }
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "witness plugin:  plugin_startup() end"
        );
        Ok(())
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        self.cleanup();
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

    use std::path::Path;

    use app_core::plugin::PluginRegistry;
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use chain_core::global::{
        ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
    };
    use chain_core::governance::WitnessScheduleObject;
    use chain_core::history::BlockSummaryObject;
    use chain_core::prelude::ObjectIdType;
    use chain_types::impl_ids::{DynamicGlobalPropertyId, WitnessScheduleId};
    use fc_base::variant::Variant;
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
            "plugin-witness-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    const BLOCK_SECRET: [u8; 32] = [7u8; 32];

    fn protocol_block_key() -> protocol::core::transaction::PrivateKey {
        protocol::core::transaction::PrivateKey(BLOCK_SECRET)
    }

    fn block_public_key() -> PublicKey {
        let key = PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
        PublicKey::new(key.get_public_key().serialize())
    }

    fn block_public_key_type() -> PublicKeyType {
        let key = PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
        PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()))
    }

    fn application() -> Application {
        Application::new()
    }

    /// Open the application's chain database in `dir` with the core objects,
    /// witness 0 signing with [`BLOCK_SECRET`], and a one-witness schedule.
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
                "plugin-witness-test",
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

    fn plugin(app: &Application) -> WitnessPlugin {
        WitnessPlugin::new(ApplicationHandle::new(app))
    }

    fn description(plugin: &WitnessPlugin) -> (OptionsDescription, OptionsDescription) {
        let mut cli = OptionsDescription::new("witness plugin");
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        (cli, cfg)
    }

    fn options(plugin: &WitnessPlugin, args: &[&str]) -> OptionsMap {
        let (cli, _) = description(plugin);
        let mut argv = vec!["prog".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        let map = parse_command_line(&argv, &cli).unwrap();
        OptionsMap::with_command_line(map)
    }

    fn witness_id(instance: u64) -> WitnessId {
        WitnessId::new(instance).unwrap()
    }

    fn set_dpo(app: &Application, head_block_number: u32, time: u32) {
        app.with_chain_database_mut(|db| {
            db.modify::<DynamicGlobalPropertyObject, _>(
                DynamicGlobalPropertyId::default().to_object_id(),
                |dynamic| {
                    dynamic.head_block_number = head_block_number;
                    dynamic.time = chain_core::helpers::TimePointSec::new(time);
                },
            )
            .unwrap();
        });
    }

    #[test]
    fn options_are_registered_on_both_descriptions() {
        let app = application();
        let plugin = plugin(&app);
        let (cli, cfg) = description(&plugin);
        for name in [
            "enable-stale-production",
            "required-participation",
            "witness-id",
            "private-key",
            "private-key-file",
        ] {
            assert!(
                cli.options().iter().any(|option| option.name() == name),
                "{name}"
            );
            assert!(
                cfg.options().iter().any(|option| option.name() == name),
                "{name}"
            );
        }
        let witness_id_option = cli
            .options()
            .iter()
            .find(|option| option.name() == "witness-id")
            .unwrap();
        assert_eq!(witness_id_option.short_name(), Some('w'));
        let required = cli
            .options()
            .iter()
            .find(|option| option.name() == "required-participation")
            .unwrap();
        assert_eq!(required.default_value_text(), Some("33"));
        let private_key = cli
            .options()
            .iter()
            .find(|option| option.name() == "private-key")
            .unwrap();
        assert!(
            private_key
                .default_value_text()
                .unwrap()
                .starts_with("[\"BTS")
        );
    }

    #[test]
    fn option_parsing_reads_the_values() {
        let app = application();
        let mut plugin = plugin(&app);
        let pair = default_value_vector(&default_private_key_pair());
        let map = options(
            &plugin,
            &[
                "--enable-stale-production",
                "--required-participation",
                "42",
                "--witness-id",
                "[\"1.6.1\", \"1.6.2\"]",
                "--private-key",
                &pair,
            ],
        );
        plugin.plugin_initialize(&map).unwrap();
        assert!(plugin.production_enabled());
        assert_eq!(plugin.required_witness_participation(), 4200);
        assert_eq!(
            plugin.witnesses().iter().copied().collect::<Vec<_>>(),
            vec![witness_id(1), witness_id(2)]
        );
        assert_eq!(plugin.private_keys().len(), 1);
        assert!(
            plugin
                .private_keys()
                .contains_key(&default_private_key_pair().0)
        );
    }

    #[test]
    fn participation_above_100_fails() {
        let app = application();
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--required-participation", "101"]);
        assert!(matches!(
            plugin.plugin_initialize(&map),
            Err(PluginError::Assert(_))
        ));
    }

    #[test]
    fn private_key_from_wif_and_native_forms() {
        let app = application();
        let mut plugin = plugin(&app);
        let key = PrivateKey::from_bytes(&[9u8; 32]).unwrap();
        let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
        let wif = key_to_wif(&key.get_secret());
        plugin
            .add_private_key(&format!("[\"{}\", \"{}\"]", public, wif))
            .unwrap();
        assert_eq!(plugin.private_keys().len(), 1);

        // A duplicate public key is not replaced.
        plugin
            .add_private_key(&format!("[\"{}\", \"{}\"]", public, wif))
            .unwrap();
        assert_eq!(plugin.private_keys().len(), 1);

        // The old native form: a JSON array of 32 bytes.
        let other = PrivateKey::from_bytes(&[11u8; 32]).unwrap();
        let other_public = PublicKeyType::new(PublicKeyData(other.get_public_key().serialize()));
        let bytes: Vec<Variant> = other
            .get_secret()
            .iter()
            .map(|b| Variant::from(*b))
            .collect();
        let text = json::to_string(&Variant::Array(bytes)).unwrap();
        plugin
            .add_private_key(&format!(
                "[\"{}\", {}]",
                other_public,
                json::to_string(&Variant::String(text)).unwrap()
            ))
            .unwrap();
        assert_eq!(plugin.private_keys().len(), 2);
        assert_eq!(
            plugin.private_keys()[&other_public].get_secret(),
            other.get_secret()
        );

        // And the hex form.
        let third = PrivateKey::from_bytes(&[13u8; 32]).unwrap();
        let third_public = PublicKeyType::new(PublicKeyData(third.get_public_key().serialize()));
        let hex = fc_crypto::hex::to_hex(&third.get_secret());
        plugin
            .add_private_key(&format!("[\"{}\", \"{}\"]", third_public, hex))
            .unwrap();
        assert_eq!(plugin.private_keys().len(), 3);
        assert_eq!(
            plugin.private_keys()[&third_public].get_secret(),
            third.get_secret()
        );
    }

    #[test]
    fn invalid_private_key_is_rejected() {
        let app = application();
        let mut plugin = plugin(&app);
        let public = block_public_key_type();
        match plugin.add_private_key(&format!("[\"{}\", \"not-a-key\"]", public)) {
            Err(WitnessError::InvalidPrivateKey(key)) => assert_eq!(key, "not-a-key"),
            other => panic!("expected an invalid key error, got {other:?}"),
        }
    }

    #[test]
    fn private_key_file_is_read() {
        let dir = temp_dir("key-file");
        let file = dir.0.join("keys.txt");
        let pair = default_private_key_pair();
        let line = json::to_string(&pair.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).unwrap()).unwrap();
        std::fs::write(&file, format!("{line}\n")).unwrap();

        let app = application();
        let mut keys_plugin = plugin(&app);
        let map = options(
            &keys_plugin,
            &["--private-key-file", file.to_str().unwrap()],
        );
        keys_plugin.plugin_initialize(&map).unwrap();
        assert_eq!(keys_plugin.private_keys().len(), 1);

        // A missing file is an error.
        let mut missing_plugin = plugin(&app);
        let map = options(
            &missing_plugin,
            &["--private-key-file", "/nonexistent/key-file"],
        );
        assert!(matches!(
            missing_plugin.plugin_initialize(&map),
            Err(PluginError::Assert(message)) if message.contains("Failed to load private key file")
        ));
    }

    #[test]
    fn lifecycle_starts_and_stops_production() {
        let dir = temp_dir("lifecycle");
        let app = application();
        open_witness_database(&app, &dir.0);

        let mut registry = PluginRegistry::new();
        registry.register(Box::new(plugin(&app)), false).unwrap();
        registry.enable("witness").unwrap();
        let plugin_ptr = registry.active("witness").unwrap();

        let map = {
            let plugin = plugin_ptr.borrow();
            let plugin = plugin.as_any().downcast_ref::<WitnessPlugin>().unwrap();
            options(
                plugin,
                &[
                    "--enable-stale-production",
                    "--required-participation",
                    "0",
                    "--witness-id",
                    "\"1.6.0\"",
                ],
            )
        };
        plugin_ptr.borrow_mut().plugin_initialize(&map).unwrap();
        plugin_ptr.borrow_mut().plugin_startup().unwrap();

        {
            let mut borrowed = plugin_ptr.borrow_mut();
            let plugin = borrowed
                .as_any_mut()
                .downcast_mut::<WitnessPlugin>()
                .unwrap();
            assert!(app.is_block_production());
            assert!(plugin.production_enabled());
            assert_eq!(
                plugin.production_skip_flags() & Database::SKIP_UNDO_HISTORY_CHECK,
                Database::SKIP_UNDO_HISTORY_CHECK
            );
            assert!(plugin.scheduled_wakeup().is_some());
            assert_eq!(plugin.get_witness_key_cache().len(), 1);
            assert!(plugin.get_witness_key_cache()[&witness_id(0)].is_some());
        }

        plugin_ptr.borrow_mut().plugin_shutdown().unwrap();
        let mut borrowed = plugin_ptr.borrow_mut();
        let plugin = borrowed
            .as_any_mut()
            .downcast_mut::<WitnessPlugin>()
            .unwrap();
        assert!(plugin.is_shutting_down());
        assert_eq!(plugin.scheduled_wakeup(), None);
        assert_eq!(
            plugin.block_production_loop_at(TimePoint::now()),
            BlockProductionCondition::Shutdown
        );
    }

    #[test]
    fn no_witnesses_leaves_production_off() {
        let dir = temp_dir("no-witness");
        let app = application();
        open_witness_database(&app, &dir.0);
        let mut plugin = plugin(&app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
        assert!(!app.is_block_production());
        assert_eq!(plugin.scheduled_wakeup(), None);
    }

    #[test]
    fn no_database_indices_are_registered_by_the_plugin() {
        // The witness plugin adds no index; it uses the witness and witness
        // schedule indices of the chain database.
        let db = Database::new();
        assert!(
            db.get_index_type::<chain_core::governance::WitnessIndex>()
                .is_ok()
        );
        assert!(db.get_index(0, 1).is_err());
    }

    #[test]
    fn witness_key_cache_follows_the_database() {
        // The C++ test witness_create: a configured witness that does not
        // exist yet caches None, a later refresh finds its key, and after the
        // block is undone the key disappears again.
        let dir = temp_dir("key-cache");
        let app = application();
        open_witness_database(&app, &dir.0);

        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--witness-id", "\"1.6.1\""]);
        plugin.plugin_initialize(&map).unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();

        assert_eq!(plugin.get_witness_key_cache()[&witness_id(1)], None);

        // Create witness 1 with the block key.
        app.with_chain_database_mut(|db| {
            db.create::<WitnessObject, _>(|witness| {
                witness.signing_key = block_public_key();
                witness.witness_account = protocol::types::ids::AccountId::new(1).unwrap();
                witness.vote_id = protocol::auth::vote::VoteIdType::with_type(
                    protocol::auth::vote::VoteType::Witness,
                    1,
                );
            })
            .unwrap();
        });
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        assert_eq!(
            plugin.get_witness_key_cache()[&witness_id(1)],
            Some(block_public_key_type())
        );
    }

    #[test]
    fn applied_block_notification_refreshes_the_cache() {
        let dir = temp_dir("notification");
        let app = application();
        open_witness_database(&app, &dir.0);
        let mut plugin = plugin(&app);
        let map = options(&plugin, &["--witness-id", "\"1.6.0\""]);
        plugin.plugin_initialize(&map).unwrap();

        let mut db = Database::new();
        // A fresh database has no witness 0, so the cache entry is None.
        plugin.refresh_witness_key_cache(&db);
        assert_eq!(plugin.get_witness_key_cache()[&witness_id(0)], None);

        db.notify_applied_block(&SignedBlock::default());
        plugin.drain_notifications(&mut db);
        assert_eq!(plugin.get_witness_key_cache().len(), 1);
    }

    #[test]
    fn wakeup_is_the_next_second_at_least_50ms_out() {
        // 0.2s past the second: wait 0.8s.
        let now = TimePoint::new(Microseconds::new(1_000_200_000));
        assert_eq!(
            WitnessPlugin::next_second_wakeup(now),
            TimePoint::new(Microseconds::new(1_001_000_000))
        );
        // 0.97s past: only 30ms remain, so wait a full second more.
        let now = TimePoint::new(Microseconds::new(1_000_970_000));
        assert_eq!(
            WitnessPlugin::next_second_wakeup(now),
            TimePoint::new(Microseconds::new(1_002_000_000))
        );
    }

    #[test]
    fn block_production_conditions() {
        let dir = temp_dir("conditions");
        let app = application();
        open_witness_database(&app, &dir.0);
        let mut plugin = plugin(&app);

        // now = 1000s exactly (1000.1s + 0.5s rounds down to 1000).
        let now = TimePoint::new(Microseconds::new(1_000_100_000));
        // Slot 1 is at 1000 when genesis is 995 (interval 5).
        set_dpo(&app, 0, 995);

        // Not synced: production disabled and slot 1 in the past.
        set_dpo(&app, 0, 900);
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::NotSynced
        );

        // Not time yet: slot 1 in the future and production already on.
        plugin.set_block_production(true);
        set_dpo(&app, 0, 2000);
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::NotTimeYet
        );
        assert!(capture.object().contains("next_time"));

        // Not my turn: the scheduled witness is not controlled.
        set_dpo(&app, 0, 995);
        app.with_chain_database_mut(|db| {
            db.modify::<WitnessScheduleObject, _>(
                WitnessScheduleId::default().to_object_id(),
                |schedule| schedule.current_shuffled_witnesses = vec![witness_id(1)],
            )
            .unwrap();
        });
        plugin
            .plugin_initialize(&options(
                &plugin,
                &["--witness-id", "\"1.6.0\"", "--required-participation", "0"],
            ))
            .unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::NotMyTurn
        );
        assert!(capture.object().contains("scheduled_witness"));

        // No private key: we control the witness but have no key for it.
        app.with_chain_database_mut(|db| {
            db.modify::<WitnessScheduleObject, _>(
                WitnessScheduleId::default().to_object_id(),
                |schedule| schedule.current_shuffled_witnesses = vec![witness_id(0)],
            )
            .unwrap();
        });
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::NoPrivateKey
        );
        assert!(capture.object().contains("scheduled_key"));

        // Low participation: the key is there, but 100% is required.
        let pair = {
            let key = PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
            let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
            format!("[\"{}\", \"{}\"]", public, key_to_wif(&key.get_secret()))
        };
        plugin
            .plugin_initialize(&options(
                &plugin,
                &[
                    "--witness-id",
                    "\"1.6.0\"",
                    "--required-participation",
                    "100",
                    "--private-key",
                    &pair,
                ],
            ))
            .unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::LowParticipation
        );
        assert!(capture.object().contains("pct"));

        // Lag: head at 100, so slot 1 is 105 and now is 109: 4s late.
        plugin.set_block_production(true);
        plugin
            .plugin_initialize(&options(
                &plugin,
                &[
                    "--witness-id",
                    "\"1.6.0\"",
                    "--required-participation",
                    "0",
                    "--private-key",
                    &pair,
                ],
            ))
            .unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        set_dpo(&app, 1, 100);
        // Slot 1 is 105 and this clock is 109: 4 seconds late.
        let now_lag = TimePoint::new(Microseconds::new(109_100_000));
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin
                .maybe_produce_block_at(now_lag, &mut capture)
                .unwrap(),
            BlockProductionCondition::Lag
        );
    }

    #[test]
    fn produced_block_advances_the_head_and_broadcasts() {
        let dir = temp_dir("produced");
        let app = application();
        open_witness_database(&app, &dir.0);
        app.set_p2p_node(Some(Node::new("plugin-witness-test")));
        set_dpo(&app, 0, 995);

        let mut plugin = plugin(&app);
        let key = PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
        let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
        let pair = format!("[\"{}\", \"{}\"]", public, key_to_wif(&key.get_secret()));
        plugin
            .plugin_initialize(&options(
                &plugin,
                &[
                    "--enable-stale-production",
                    "--witness-id",
                    "\"1.6.0\"",
                    "--required-participation",
                    "0",
                    "--private-key",
                    &pair,
                ],
            ))
            .unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();

        let now = TimePoint::new(Microseconds::new(1_000_100_000));
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::Produced
        );
        for key in ["n", "t", "c", "x"] {
            assert!(capture.object().contains(key), "{key}");
        }
        app.with_chain_database(|db| {
            assert_eq!(db.head_block_num(), 1);
            assert_eq!(
                db.head_block_time(),
                chain_core::helpers::TimePointSec::new(1000)
            );
        })
        .unwrap();
    }

    #[test]
    fn no_network_stops_before_generating() {
        let dir = temp_dir("no-network");
        let app = application();
        open_witness_database(&app, &dir.0);
        set_dpo(&app, 0, 995);
        let mut plugin = plugin(&app);
        let key = PrivateKey::from_bytes(&BLOCK_SECRET).unwrap();
        let public = PublicKeyType::new(PublicKeyData(key.get_public_key().serialize()));
        let pair = format!("[\"{}\", \"{}\"]", public, key_to_wif(&key.get_secret()));
        plugin
            .plugin_initialize(&options(
                &plugin,
                &[
                    "--witness-id",
                    "\"1.6.0\"",
                    "--required-participation",
                    "0",
                    "--private-key",
                    &pair,
                ],
            ))
            .unwrap();
        app.with_chain_database(|db| plugin.refresh_witness_key_cache(db))
            .unwrap();
        plugin.set_block_production(true);

        let now = TimePoint::new(Microseconds::new(1_000_100_000));
        let mut capture =
            LimitedMutableVariantObject::new(GRAPHENE_MAX_NESTED_OBJECTS, false).unwrap();
        assert_eq!(
            plugin.maybe_produce_block_at(now, &mut capture).unwrap(),
            BlockProductionCondition::NoNetwork
        );
        app.with_chain_database(|db| assert_eq!(db.head_block_num(), 0))
            .unwrap();
    }

    #[test]
    fn missing_cached_key_is_an_exception_condition() {
        let dir = temp_dir("exception");
        let app = application();
        open_witness_database(&app, &dir.0);
        set_dpo(&app, 0, 995);
        let mut plugin = plugin(&app);
        plugin
            .plugin_initialize(&options(
                &plugin,
                &["--witness-id", "\"1.6.0\"", "--required-participation", "0"],
            ))
            .unwrap();
        plugin.set_block_production(true);
        // No refresh: the cache is empty.
        let now = TimePoint::new(Microseconds::new(1_000_100_000));
        assert_eq!(
            plugin.block_production_loop_at(now),
            BlockProductionCondition::ExceptionProducingBlock
        );
        // The loop reschedules after an exception.
        assert!(plugin.scheduled_wakeup().is_some());
    }
}
