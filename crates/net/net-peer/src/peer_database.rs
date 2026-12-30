//! Port of `libraries/net/peer_database.cpp` and
//! `libraries/net/include/graphene/net/peer_database.hpp`.
//!
//! `potential_peer_record` is the per-endpoint row (when we last saw it, how
//! the last connection went, attempt counters and the last error), and
//! `peer_database` keeps the rows in a Boost multi-index container with two
//! indexes: unique by endpoint, and ordered by `last_seen_time` descending.
//! The port keeps a single `Vec` sorted by `last_seen_time` descending and
//! searches it linearly by endpoint; the container holds at most
//! [`MAXIMUM_PEERDB_SIZE`] rows, so that is the same work.
//!
//! Persistence is the C++ form: `fc::json` of `vector<potential_peer_record>`
//! written to the configured path on [`PeerDatabase::close`], and read back on
//! [`PeerDatabase::open`]. `fc-io`'s JSON and `fc-base`'s variant are used, so
//! the file is the same shape as the C++ one: endpoints and times as strings,
//! the disposition as its enumerator name, counters as `uint64`, and
//! `last_error` as `null` or a string.
//!
//! Deliberate differences:
//!
//! - `fc::exception` cannot be stored in a record, so `last_error` is the
//!   exception's text (`Option<String>`). A legacy file whose `last_error` is
//!   an object (the C++ exception variant) loads as `None`.
//! - `open` keeps the C++ behavior of logging and starting clean on a bad
//!   file; [`PeerDatabase::load`] is the same operation with the error
//!   returned. [`PeerDatabase::close`] returns the save error where the C++
//!   logged it (it still clears the database either way).
//! - [`PeerDatabase::expire`] is an addition. The C++ only prunes the
//!   over-sized database while opening it; expiry by age is the operation the
//!   node's reconnect logic wants, and it is tested here.

use std::fs;
use std::path::{Path, PathBuf};

use fc_base::time::TimePointSec;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use platform_net::ip::Endpoint;

use net_core::config::{MAXIMUM_PEERDB_SIZE, MAX_NESTED_OBJECTS};

/// `potential_peer_last_connection_disposition`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PotentialPeerLastConnectionDisposition {
    /// `never_attempted_to_connect`.
    #[default]
    NeverAttemptedToConnect,
    /// `last_connection_failed`.
    LastConnectionFailed,
    /// `last_connection_rejected`.
    LastConnectionRejected,
    /// `last_connection_handshaking_failed`.
    LastConnectionHandshakingFailed,
    /// `last_connection_succeeded`.
    LastConnectionSucceeded,
}

impl PotentialPeerLastConnectionDisposition {
    /// Every enumerator, in declaration order.
    pub const ALL: [Self; 5] = [
        Self::NeverAttemptedToConnect,
        Self::LastConnectionFailed,
        Self::LastConnectionRejected,
        Self::LastConnectionHandshakingFailed,
        Self::LastConnectionSucceeded,
    ];

    /// The C++ integer value of the enumerator.
    pub fn value(self) -> u8 {
        match self {
            Self::NeverAttemptedToConnect => 0,
            Self::LastConnectionFailed => 1,
            Self::LastConnectionRejected => 2,
            Self::LastConnectionHandshakingFailed => 3,
            Self::LastConnectionSucceeded => 4,
        }
    }

    /// The enumerator for a C++ integer value, or `None` out of range.
    pub fn from_value(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.value() == value)
    }

    /// The name `FC_REFLECT_ENUM` writes in a variant.
    pub fn name(self) -> &'static str {
        match self {
            Self::NeverAttemptedToConnect => "never_attempted_to_connect",
            Self::LastConnectionFailed => "last_connection_failed",
            Self::LastConnectionRejected => "last_connection_rejected",
            Self::LastConnectionHandshakingFailed => "last_connection_handshaking_failed",
            Self::LastConnectionSucceeded => "last_connection_succeeded",
        }
    }

    /// The inverse of [`name`](Self::name).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.name() == name)
    }
}

/// `potential_peer_record`: one row of the peer database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PotentialPeerRecord {
    pub endpoint: Endpoint,
    pub last_seen_time: TimePointSec,
    pub last_connection_disposition: PotentialPeerLastConnectionDisposition,
    pub last_connection_attempt_time: TimePointSec,
    pub number_of_successful_connection_attempts: u32,
    pub number_of_failed_connection_attempts: u32,
    /// `fc::optional<fc::exception>` in C++; the exception's text here.
    pub last_error: Option<String>,
}

impl PotentialPeerRecord {
    /// The C++ constructor: everything but the endpoint defaults.
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            ..Self::default()
        }
    }

    /// The C++ constructor with the disposition argument.
    pub fn with_disposition(
        endpoint: Endpoint,
        last_seen_time: TimePointSec,
        last_connection_disposition: PotentialPeerLastConnectionDisposition,
    ) -> Self {
        Self {
            endpoint,
            last_seen_time,
            last_connection_disposition,
            ..Self::default()
        }
    }
}

/// `FC_REFLECT` of `potential_peer_record`: the field names and variant forms.
impl ToVariant for PotentialPeerRecord {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("endpoint", self.endpoint.to_string().to_variant(depth)?);
        object.push("last_seen_time", self.last_seen_time.to_iso_string().to_variant(depth)?);
        object.push(
            "last_connection_disposition",
            self.last_connection_disposition.name().to_variant(depth)?,
        );
        object.push(
            "last_connection_attempt_time",
            self.last_connection_attempt_time.to_iso_string().to_variant(depth)?,
        );
        object.push(
            "number_of_successful_connection_attempts",
            self.number_of_successful_connection_attempts.to_variant(depth)?,
        );
        object.push(
            "number_of_failed_connection_attempts",
            self.number_of_failed_connection_attempts.to_variant(depth)?,
        );
        object.push(
            "last_error",
            match &self.last_error {
                Some(error) => error.to_variant(depth)?,
                None => Variant::Null,
            },
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for PotentialPeerRecord {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = Self::default();
        if let Some(item) = object.get("endpoint") {
            let text = item.as_string()?;
            result.endpoint = Endpoint::from_string(&text).map_err(|_| VariantError::BadCast {
                from: VariantType::String,
                to: "fc::ip::endpoint",
            })?;
        }
        if let Some(item) = object.get("last_seen_time") {
            result.last_seen_time = time_from_variant(item)?;
        }
        if let Some(item) = object.get("last_connection_disposition") {
            result.last_connection_disposition = disposition_from_variant(item)?;
        }
        if let Some(item) = object.get("last_connection_attempt_time") {
            result.last_connection_attempt_time = time_from_variant(item)?;
        }
        if let Some(item) = object.get("number_of_successful_connection_attempts") {
            result.number_of_successful_connection_attempts = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("number_of_failed_connection_attempts") {
            result.number_of_failed_connection_attempts = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("last_error") {
            result.last_error = match item {
                Variant::Null => None,
                Variant::String(text) => Some(text.clone()),
                // A legacy fc::exception object; see the module docs.
                _ => None,
            };
        }
        Ok(result)
    }
}

/// `fc::time_point_sec` in a variant: its ISO string.
fn time_from_variant(value: &Variant) -> Result<TimePointSec, VariantError> {
    let text = value.as_string()?;
    TimePointSec::from_iso_string(&text).map_err(|_| VariantError::BadCast {
        from: VariantType::String,
        to: "fc::time_point_sec",
    })
}

/// `fc::enum_type<uint8_t, potential_peer_last_connection_disposition>`:
/// `FC_REFLECT_ENUM` writes the name, but an integer is accepted too.
fn disposition_from_variant(
    value: &Variant,
) -> Result<PotentialPeerLastConnectionDisposition, VariantError> {
    match value {
        Variant::String(name) => PotentialPeerLastConnectionDisposition::from_name(name)
            .ok_or(VariantError::BadCast {
                from: VariantType::String,
                to: "potential_peer_last_connection_disposition",
            }),
        other => {
            let number = other.as_uint64()?;
            u8::try_from(number)
                .ok()
                .and_then(PotentialPeerLastConnectionDisposition::from_value)
                .ok_or(VariantError::BadCast {
                    from: VariantType::Uint64,
                    to: "potential_peer_last_connection_disposition",
                })
        }
    }
}

/// A failed peer-database operation.
#[derive(Debug)]
pub enum PeerDatabaseError {
    /// A file operation failed.
    Io(std::io::Error),
    /// The peer database file did not parse.
    Json(json::Error),
    /// A record could not be converted to or from its variant form.
    Variant(VariantError),
}

impl std::fmt::Display for PeerDatabaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PeerDatabaseError::Io(error) => write!(f, "{error}"),
            PeerDatabaseError::Json(error) => write!(f, "{error}"),
            PeerDatabaseError::Variant(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for PeerDatabaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PeerDatabaseError::Io(error) => Some(error),
            PeerDatabaseError::Json(error) => Some(error),
            PeerDatabaseError::Variant(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for PeerDatabaseError {
    fn from(error: std::io::Error) -> Self {
        PeerDatabaseError::Io(error)
    }
}

impl From<json::Error> for PeerDatabaseError {
    fn from(error: json::Error) -> Self {
        PeerDatabaseError::Json(error)
    }
}

impl From<VariantError> for PeerDatabaseError {
    fn from(error: VariantError) -> Self {
        PeerDatabaseError::Variant(error)
    }
}

/// `peer_database`: the set of potential peers, persisted as JSON.
#[derive(Debug, Default)]
pub struct PeerDatabase {
    /// Kept sorted by `last_seen_time`, descending, like the C++ ordered
    /// non-unique index; equal times keep insertion order.
    records: Vec<PotentialPeerRecord>,
    filename: Option<PathBuf>,
}

impl PeerDatabase {
    /// The C++ constructor: an empty, unopened database.
    pub fn new() -> Self {
        Self::default()
    }

    /// `open(filename)`: remember the path and load the file if it exists.
    ///
    /// Like the C++, a file that fails to parse is logged and ignored, and the
    /// database starts clean.
    pub fn open(&mut self, filename: impl AsRef<Path>) {
        self.filename = Some(filename.as_ref().to_path_buf());
        if let Err(error) = self.load() {
            eprintln!(
                "error opening peer database file {}: {}; starting with a clean database",
                filename.as_ref().display(),
                error
            );
        }
    }

    /// `open`'s load step, with the error returned instead of logged.
    pub fn load(&mut self) -> Result<(), PeerDatabaseError> {
        let Some(filename) = &self.filename else {
            return Ok(());
        };
        if !filename.exists() {
            return Ok(());
        }
        let records: Vec<PotentialPeerRecord> =
            json::from_file_as(filename, json::ParseType::Legacy, MAX_NESTED_OBJECTS)?;
        for record in records {
            // The C++ inserts into a hashed-unique index: the first row for an
            // endpoint wins and later duplicates are dropped.
            if self.index_of(record.endpoint).is_none() {
                self.records.push(record);
            }
        }
        self.sort_by_last_seen();
        self.prune_to_maximum_size();
        Ok(())
    }

    /// `close()`: write the database out and clear it.
    ///
    /// The C++ logs a save failure instead of throwing and still clears.
    pub fn close(&mut self) -> Result<(), PeerDatabaseError> {
        let result = self.save();
        self.records.clear();
        result
    }

    /// `close`'s save step, with the error returned.
    pub fn save(&self) -> Result<(), PeerDatabaseError> {
        let Some(filename) = &self.filename else {
            return Ok(());
        };
        if let Some(parent) = filename.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent)?;
            }
        }
        let variant = self.records.to_variant(MAX_NESTED_OBJECTS)?;
        json::save_to_file(&variant, filename)?;
        Ok(())
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.records.clear();
    }

    /// `erase(endpoint)`: drop the row for an endpoint, if present.
    pub fn erase(&mut self, endpoint: Endpoint) {
        if let Some(index) = self.index_of(endpoint) {
            self.records.remove(index);
        }
    }

    /// `update_entry(record)`: replace or insert the row for its endpoint.
    pub fn update_entry(&mut self, updated: PotentialPeerRecord) {
        match self.index_of(updated.endpoint) {
            Some(index) => self.records[index] = updated,
            None => self.records.push(updated),
        }
        self.sort_by_last_seen();
    }

    /// `lookup_or_create_entry_for_ep(endpoint)`.
    pub fn lookup_or_create_entry_for_ep(&self, endpoint: Endpoint) -> PotentialPeerRecord {
        self.lookup_entry_for_endpoint(endpoint)
            .unwrap_or_else(|| PotentialPeerRecord::new(endpoint))
    }

    /// `lookup_entry_for_endpoint(endpoint)`.
    pub fn lookup_entry_for_endpoint(&self, endpoint: Endpoint) -> Option<PotentialPeerRecord> {
        self.index_of(endpoint).map(|index| self.records[index].clone())
    }

    /// `begin()`/`end()`: the rows in `last_seen_time` order, newest first.
    pub fn iter(&self) -> std::slice::Iter<'_, PotentialPeerRecord> {
        self.records.iter()
    }

    /// `size()`.
    pub fn size(&self) -> usize {
        self.records.len()
    }

    /// Whether the database has no rows.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The configured persistence path, if [`open`](Self::open) was called.
    pub fn filename(&self) -> Option<&Path> {
        self.filename.as_deref()
    }

    /// Drop every row last seen before `older_than`. Returns how many went.
    ///
    /// An addition over the C++ (see the module docs).
    pub fn expire(&mut self, older_than: TimePointSec) -> usize {
        let before = self.records.len();
        self.records.retain(|record| record.last_seen_time >= older_than);
        before - self.records.len()
    }

    /// The C++ prune on open: keep the [`MAXIMUM_PEERDB_SIZE`] newest rows.
    fn prune_to_maximum_size(&mut self) {
        self.records.truncate(MAXIMUM_PEERDB_SIZE);
    }

    /// The linear scan of the C++ hashed-unique endpoint index.
    fn index_of(&self, endpoint: Endpoint) -> Option<usize> {
        self.records
            .iter()
            .position(|record| record.endpoint == endpoint)
    }

    /// Keep the ordered index's invariant: `last_seen_time` descending,
    /// stable for equal times.
    fn sort_by_last_seen(&mut self) {
        self.records
            .sort_by(|left, right| right.last_seen_time.cmp(&left.last_seen_time));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    fn record(port: u16, last_seen: u32) -> PotentialPeerRecord {
        let mut record = PotentialPeerRecord::new(endpoint(port));
        record.last_seen_time = TimePointSec::new(last_seen);
        record
    }

    #[test]
    fn add_lookup_and_find() {
        let mut database = PeerDatabase::new();
        assert!(database.is_empty());
        let mut entry = record(1000, 10);
        entry.number_of_successful_connection_attempts = 3;
        entry.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionSucceeded;
        database.update_entry(entry.clone());

        assert_eq!(database.size(), 1);
        assert_eq!(database.lookup_entry_for_endpoint(endpoint(1000)), Some(entry));
        assert_eq!(database.lookup_entry_for_endpoint(endpoint(2000)), None);
        // lookup_or_create defaults for an unknown endpoint.
        let created = database.lookup_or_create_entry_for_ep(endpoint(2000));
        assert_eq!(created.endpoint, endpoint(2000));
        assert_eq!(
            created.last_connection_disposition,
            PotentialPeerLastConnectionDisposition::NeverAttemptedToConnect
        );
        // ... and returns the stored row for a known one.
        assert_eq!(
            database.lookup_or_create_entry_for_ep(endpoint(1000)),
            database.lookup_entry_for_endpoint(endpoint(1000)).unwrap()
        );
    }

    #[test]
    fn update_replaces_and_reorders() {
        let mut database = PeerDatabase::new();
        database.update_entry(record(1, 10));
        database.update_entry(record(2, 20));
        database.update_entry(record(3, 5));
        // Newest first.
        let order: Vec<u16> = database.iter().map(|entry| entry.endpoint.port()).collect();
        assert_eq!(order, vec![2, 1, 3]);

        // Updating an existing endpoint replaces the row and moves it.
        database.update_entry(record(3, 30));
        assert_eq!(database.size(), 3);
        let order: Vec<u16> = database.iter().map(|entry| entry.endpoint.port()).collect();
        assert_eq!(order, vec![3, 2, 1]);
    }

    #[test]
    fn remove_and_clear() {
        let mut database = PeerDatabase::new();
        for port in [1, 2, 3] {
            database.update_entry(record(port, port as u32));
        }
        database.erase(endpoint(2));
        assert_eq!(database.size(), 2);
        assert!(database.lookup_entry_for_endpoint(endpoint(2)).is_none());
        // Erasing an unknown endpoint is a no-op.
        database.erase(endpoint(9));
        assert_eq!(database.size(), 2);
        database.clear();
        assert!(database.is_empty());
    }

    #[test]
    fn expire_drops_old_rows() {
        let mut database = PeerDatabase::new();
        database.update_entry(record(1, 100));
        database.update_entry(record(2, 200));
        database.update_entry(record(3, 300));
        assert_eq!(database.expire(TimePointSec::new(200)), 1);
        assert_eq!(database.size(), 2);
        assert!(database.lookup_entry_for_endpoint(endpoint(1)).is_none());
        // Everything older than the cutoff goes; nothing newer does.
        assert_eq!(database.expire(TimePointSec::new(1000)), 2);
        assert!(database.is_empty());
    }

    #[test]
    fn persist_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "net-peer-peer-db-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = dir.join("peers.json");
        let _ = fs::remove_dir_all(&dir);

        let mut written = PeerDatabase::new();
        written.open(&path);
        let mut first = record(1234, 111);
        first.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionHandshakingFailed;
        first.number_of_successful_connection_attempts = 2;
        first.number_of_failed_connection_attempts = 7;
        first.last_error = Some("boom".to_string());
        let second = record(4321, 222);
        written.update_entry(first.clone());
        written.update_entry(second.clone());
        written.close().unwrap();
        assert!(path.exists());
        assert!(written.is_empty(), "close clears like the C++");

        let mut read = PeerDatabase::new();
        read.open(&path);
        assert_eq!(read.size(), 2);
        assert_eq!(read.lookup_entry_for_endpoint(endpoint(1234)), Some(first));
        assert_eq!(read.lookup_entry_for_endpoint(endpoint(4321)), Some(second));
        // Order is by last_seen_time descending.
        let order: Vec<u16> = read.iter().map(|entry| entry.endpoint.port()).collect();
        assert_eq!(order, vec![4321, 1234]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_ignores_a_bad_file() {
        let dir = std::env::temp_dir().join(format!(
            "net-peer-peer-db-bad-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = dir.join("peers.json");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, b"this is not json").unwrap();

        let mut database = PeerDatabase::new();
        database.open(&path);
        assert!(database.is_empty(), "the C++ starts clean on a parse error");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_prunes_to_the_maximum_size() {
        let dir = std::env::temp_dir().join(format!(
            "net-peer-peer-db-prune-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = dir.join("peers.json");
        let _ = fs::remove_dir_all(&dir);

        let mut written = PeerDatabase::new();
        written.open(&path);
        for index in 0..(MAXIMUM_PEERDB_SIZE as u32 + 10) {
            let mut entry = PotentialPeerRecord::new(endpoint((index + 1) as u16));
            entry.last_seen_time = TimePointSec::new(index);
            written.update_entry(entry);
        }
        let full = written.size();
        written.close().unwrap();

        let mut read = PeerDatabase::new();
        read.open(&path);
        assert!(read.size() <= MAXIMUM_PEERDB_SIZE);
        assert!(read.size() <= full);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn variant_round_trip() {
        let mut entry = record(5555, 42);
        entry.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionRejected;
        entry.last_connection_attempt_time = TimePointSec::new(41);
        entry.number_of_successful_connection_attempts = 1;
        entry.number_of_failed_connection_attempts = 2;
        entry.last_error = Some("nope".to_string());
        let variant = entry.to_variant(10).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.get("endpoint"), Some(&Variant::String("127.0.0.1:5555".into())));
        assert_eq!(object.get("last_error"), Some(&Variant::String("nope".into())));
        assert_eq!(
            PotentialPeerRecord::from_variant(&variant, 10).unwrap(),
            entry
        );

        // A null error and a numeric disposition are accepted.
        let mut plain = PotentialPeerRecord::new(endpoint(1));
        plain.last_seen_time = TimePointSec::new(1);
        let mut object = MutableVariantObject::new();
        object.extend_from_object(plain.to_variant(10).unwrap().get_object().unwrap());
        object.set("last_connection_disposition", Variant::Uint64(4));
        let variant = object.into_object().as_variant();
        plain.last_connection_disposition =
            PotentialPeerLastConnectionDisposition::LastConnectionSucceeded;
        assert_eq!(PotentialPeerRecord::from_variant(&variant, 10).unwrap(), plain);
    }
}
