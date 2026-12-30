//! The chain database: the object graph, the fork and block databases, and the
//! pending/undo state.
//!
//! Port of `libraries/chain/include/graphene/chain/database.hpp` and
//! `libraries/chain/database.cpp`, which is just the include list of the
//! `db_*.cpp` files. The methods are split across the sibling modules:
//!
//! | C++ | Here |
//! |---|---|
//! | `database.hpp`, `database.cpp` | this module: the type and its lifecycle |
//! | `db_init.cpp` | [`crate::db_init`]: index and evaluator registration |
//! | `db_block.cpp` | [`crate::db_block`]: blocks, transactions, undo |
//! | `db_getter.cpp` | [`crate::db_getter`]: lookups |
//! | `db_debug.cpp` | [`crate::db_debug`]: the debug dump and updates |
//! | `db_with.hpp` | [`crate::db_with`]: temporarily changed skip flags |
//! | `block_database.{hpp,cpp}` | [`crate::block_database`] |
//! | `fork_database.{hpp,cpp}` | [`crate::fork_database`] |
//! | `db_management.cpp` | `open`, `close`, `wipe` and `reindex` here |
//!
//! The C++ `database` derives from `db::object_database`. Rust has no
//! inheritance, so [`Database`] owns an [`ObjectDatabase`] and derefs to it:
//! `db.get_index_type::<T>()` works as it does on the C++ object.
//!
//! Deliberate differences:
//!
//! - Exceptions become [`ChainError`] values (see its variants for the C++
//!   classes). The C++ `catch`-and-rethrow macros have no equivalent; the same
//!   error value travels up.
//! - The C++ caches pointers to the core singleton objects. Rust cannot keep
//!   stable pointers into an index that may reallocate, so the getters in
//!   [`crate::db_getter`] look the objects up by their fixed ids.
//! - `fc::signal` is part of the notification wave (`db_notify.cpp`); the
//!   signal fields are not represented yet.
//! - The C++ `undo_database::session` undoes in its destructor. A
//!   [`Session`] here is a token that must be passed back, so every place that
//!   relied on the destructor calls `undo_session` explicitly.
//! - `open` takes a genesis callback that initializes the database, because
//!   `genesis_state_type` and `init_genesis` belong to `chain-genesis` and the
//!   genesis wave. It is called only for a database that has no global
//!   property object, as the C++ calls `genesis_loader` only then.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::path::Path;

use db_core::index::IndexError;
use db_core::object::Object;
use db_core::object_database::ObjectDatabase;
use db_core::undo_database::Session;
use fc_base::exception::Exception;
use fc_base::variant::VariantError;
use fc_io::raw_fwd::Error as PackError;
use protocol::core::transaction::{PrecomputableTransaction, ProcessedTransaction};
use protocol::types::hash_types::BlockIdType;
use protocol::types::object_id::ObjectIdType;

use crate::block_database::BlockDatabase;
use crate::fork_database::ForkDatabase;
use crate::helpers::TimePointSec;
use crate::misc::NodePropertyObject;

/// The errors of the chain database and its helpers.
///
/// The C++ throws `fc::exception` subclasses; this enum keeps one variant per
/// C++ class, with the C++ code in the doc comment, so failure cases stay
/// distinguishable; `chain-types::exceptions` carries the generated code/name
/// table. Plain `FC_ASSERT` failures are [`ChainError::Chain`] (the
/// `chain_exception` base).
#[derive(Debug)]
pub enum ChainError {
    /// `chain_exception` (3,000,000): the base of the chain hierarchy, and
    /// what a bare `FC_ASSERT` in chain code throws.
    Chain(String),
    /// `database_query_exception` (3,010,000).
    DatabaseQuery(String),
    /// `block_validate_exception` (3,020,000).
    BlockValidate(String),
    /// `transaction_process_exception` (3,030,000).
    TransactionProcess(String),
    /// `duplicate_transaction` (3,030,001).
    DuplicateTransaction(String),
    /// `operation_validate_exception` (3,040,000).
    OperationValidate(String),
    /// `operation_evaluate_exception` (3,050,000).
    OperationEvaluate(String),
    /// `utility_exception` (3,060,000).
    Utility(String),
    /// `undo_database_exception` (3,070,000).
    UndoDatabase(String),
    /// `unlinkable_block_exception` (3,080,000).
    UnlinkableBlock(String),
    /// `fc::key_not_found_exception` (6), used by the block database.
    KeyNotFound(String),
    /// `fc::assert_exception` (10) from a protocol-level check.
    Assert(String),
    /// An error from the object database.
    Index(IndexError),
    /// An `fc::exception` returned by a protocol function.
    Exception(Exception),
    /// A `graphene::chain` exception with its C++ numeric code, from the
    /// generated table in `chain-types`.
    Graphene(chain_types::exceptions::GrapheneException),
    /// An `fc::raw` encoding error.
    Pack(PackError),
    /// An `fc::variant` conversion error.
    Variant(VariantError),
    /// An I/O error.
    Io(std::io::Error),
    /// A `dynamic_cast` would have failed.
    WrongObjectType,
    /// Code that a later migration wave owns, naming the C++ source.
    Unimplemented(&'static str),
}

/// Build a `ChainError::Graphene` carrying the exact C++ exception `code`.
pub fn graphene_error(code: i64, message: impl Into<String>) -> ChainError {
    ChainError::Graphene(chain_types::exceptions::GrapheneException::new(code, message))
}

impl ChainError {
    /// The numeric code of the matching C++ exception class, when it has one.
    pub fn code(&self) -> i64 {
        match self {
            ChainError::Chain(_) => 3_000_000,
            ChainError::DatabaseQuery(_) => 3_010_000,
            ChainError::BlockValidate(_) => 3_020_000,
            ChainError::TransactionProcess(_) => 3_030_000,
            ChainError::DuplicateTransaction(_) => 3_030_001,
            ChainError::OperationValidate(_) => 3_040_000,
            ChainError::OperationEvaluate(_) => 3_050_000,
            ChainError::Utility(_) => 3_060_000,
            ChainError::UndoDatabase(_) => 3_070_000,
            ChainError::UnlinkableBlock(_) => 3_080_000,
            ChainError::KeyNotFound(_) => 6,
            ChainError::Assert(_) => 10,
            ChainError::Index(_) => 0,
            ChainError::Exception(error) => error.code(),
            ChainError::Graphene(error) => error.code(),
            ChainError::Pack(_)
            | ChainError::Variant(_)
            | ChainError::Io(_)
            | ChainError::WrongObjectType
            | ChainError::Unimplemented(_) => 0,
        }
    }

    /// A plain `FC_ASSERT` failure.
    pub fn assert(message: impl Into<String>) -> Self {
        ChainError::Chain(message.into())
    }
}

impl fmt::Display for ChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChainError::Chain(message) => write!(f, "chain exception: {message}"),
            ChainError::DatabaseQuery(message) => write!(f, "database query exception: {message}"),
            ChainError::BlockValidate(message) => write!(f, "block validate exception: {message}"),
            ChainError::TransactionProcess(message) => {
                write!(f, "transaction process exception: {message}")
            }
            ChainError::DuplicateTransaction(message) => {
                write!(f, "duplicate transaction: {message}")
            }
            ChainError::OperationValidate(message) => {
                write!(f, "operation validate exception: {message}")
            }
            ChainError::OperationEvaluate(message) => {
                write!(f, "operation evaluate exception: {message}")
            }
            ChainError::Utility(message) => write!(f, "utility exception: {message}"),
            ChainError::UndoDatabase(message) => write!(f, "undo database exception: {message}"),
            ChainError::UnlinkableBlock(message) => {
                write!(f, "unlinkable block exception: {message}")
            }
            ChainError::KeyNotFound(message) => write!(f, "key not found: {message}"),
            ChainError::Assert(message) => write!(f, "assert exception: {message}"),
            ChainError::Index(error) => write!(f, "index error: {error}"),
            ChainError::Exception(error) => write!(f, "{error}"),
            ChainError::Graphene(error) => write!(f, "{error}"),
            ChainError::Pack(error) => write!(f, "pack error: {error:?}"),
            ChainError::Variant(error) => write!(f, "variant error: {error:?}"),
            ChainError::Io(error) => write!(f, "io error: {error}"),
            ChainError::WrongObjectType => write!(f, "wrong object type"),
            ChainError::Unimplemented(source) => write!(f, "not ported yet: {source}"),
        }
    }
}

impl std::error::Error for ChainError {}

impl From<IndexError> for ChainError {
    fn from(error: IndexError) -> Self {
        ChainError::Index(error)
    }
}

impl From<Exception> for ChainError {
    fn from(error: Exception) -> Self {
        ChainError::Exception(error)
    }
}

impl From<PackError> for ChainError {
    fn from(error: PackError) -> Self {
        ChainError::Pack(error)
    }
}

impl From<VariantError> for ChainError {
    fn from(error: VariantError) -> Self {
        ChainError::Variant(error)
    }
}

impl From<std::io::Error> for ChainError {
    fn from(error: std::io::Error) -> Self {
        ChainError::Io(error)
    }
}

impl From<protocol::types::object_id::ObjectIdError> for ChainError {
    fn from(error: protocol::types::object_id::ObjectIdError) -> Self {
        ChainError::Chain(error.to_string())
    }
}

/// The read-only part of the database that object methods use.
///
/// The C++ objects call into `graphene::chain::database` directly. Rust
/// cannot store a back-pointer from an object to the database that owns it, so
/// those methods take a `D: DatabaseView` argument instead. This keeps the
/// dependency one-way and lets the database implement the trait on its
/// concrete type.
pub trait DatabaseView {
    /// `database::find(id)`: the object with this id, if it exists.
    fn find_object(&self, id: ObjectIdType) -> Option<&dyn Object>;

    /// `database::head_block_time()`.
    fn head_block_time(&self) -> TimePointSec;

    /// `database::head_block_num()`.
    fn head_block_num(&self) -> u32;
}

/// An in-memory database with no objects, for tests and for methods that only
/// need the interface to exist.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyDatabase {
    pub time: TimePointSec,
    pub block_num: u32,
}

impl DatabaseView for EmptyDatabase {
    fn find_object(&self, _id: ObjectIdType) -> Option<&dyn Object> {
        None
    }

    fn head_block_time(&self) -> TimePointSec {
        self.time
    }

    fn head_block_num(&self) -> u32 {
        self.block_num
    }
}

/// `database`: the chain state machine.
///
/// The fields are the C++ private members. `pub(crate)` gives the sibling
/// `db_*` modules the access that C++ member functions have.
pub struct Database {
    /// The port of the `db::object_database` base.
    pub(crate) odb: ObjectDatabase,
    /// `_pending_tx_session`.
    pub(crate) pending_tx_session: Option<Session>,
    /// `_pending_tx`.
    pub(crate) pending_tx: Vec<ProcessedTransaction>,
    /// `_popped_tx`.
    pub(crate) popped_tx: VecDeque<PrecomputableTransaction>,
    /// `_fork_db`.
    pub(crate) fork_db: ForkDatabase,
    /// `_block_id_to_block`.
    pub(crate) block_db: BlockDatabase,
    /// `_applied_ops`.
    pub(crate) applied_ops: Vec<Option<crate::history::OperationHistoryObject>>,
    /// The applied operations of the last finished block.
    ///
    /// The C++ `applied_block` signal runs while `_applied_ops` is populated;
    /// this crate has no signal, so it keeps the last block's operations for an
    /// embedder that dispatches the block's notification afterwards. See
    /// [`Database::get_last_applied_operations`].
    pub(crate) last_applied_ops: Vec<Option<crate::history::OperationHistoryObject>>,
    /// `_current_block_time`.
    pub current_block_time: TimePointSec,
    /// `_current_block_num`.
    pub current_block_num: u32,
    /// `_current_trx_in_block`.
    pub(crate) current_trx_in_block: u16,
    /// `_current_op_in_trx`.
    pub(crate) current_op_in_trx: u16,
    /// `_current_virtual_op`.
    pub(crate) current_virtual_op: u32,
    /// `_checkpoints`.
    pub(crate) checkpoints: BTreeMap<u32, BlockIdType>,
    /// `_node_property_object`.
    pub(crate) node_property_object: NodePropertyObject,
    /// `_track_standby_votes`.
    pub(crate) track_standby_votes: bool,
    /// `_opened`.
    pub(crate) opened: bool,
    /// `_undo_session_nesting_depth`.
    pub(crate) undo_session_nesting_depth: u32,
    /// `_issue_453_affected_assets`.
    pub(crate) issue_453_affected_assets: BTreeSet<protocol::types::ids::AssetId>,
    /// `_operation_evaluators`: the registry, one slot per operation tag.
    ///
    /// The C++ keeps a `unique_ptr<op_evaluator>` in place while it runs, and
    /// `op_evaluator_impl::evaluate` builds a fresh stateless evaluator per
    /// call, so a proposal may recursively execute the same operation type.
    /// An `Rc` clone gives that re-entrancy: the slot keeps its evaluator
    /// while a call runs.
    pub(crate) operation_evaluators:
        Vec<Option<std::rc::Rc<dyn crate::db_init::OperationEvaluator>>>,
    /// The recorded notifications of `db_notify.cpp`, in emission order.
    pub(crate) notifications: Vec<crate::db_notify::Notification>,
    /// `_vote_tally_buffer`: votes per vote id, rebuilt each maintenance.
    pub(crate) vote_tally_buffer: Vec<crate::helpers::ShareType>,
    /// `_witness_count_histogram_buffer`.
    pub(crate) witness_count_histogram_buffer: Vec<u64>,
    /// `_committee_count_histogram_buffer`.
    pub(crate) committee_count_histogram_buffer: Vec<u64>,
    /// `_total_voting_stake`, indexed by committee and witness.
    pub(crate) total_voting_stake: [crate::helpers::ShareType; 2],
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for Database {
    type Target = ObjectDatabase;

    fn deref(&self) -> &ObjectDatabase {
        &self.odb
    }
}

impl DerefMut for Database {
    fn deref_mut(&mut self) -> &mut ObjectDatabase {
        &mut self.odb
    }
}

impl DatabaseView for Database {
    fn find_object(&self, id: ObjectIdType) -> Option<&dyn Object> {
        // The C++ asserts that the index exists.
        self.odb
            .find_object(id)
            .expect("the index of the object id is registered")
    }

    fn head_block_time(&self) -> TimePointSec {
        Database::head_block_time(self)
    }

    fn head_block_num(&self) -> u32 {
        Database::head_block_num(self)
    }
}

impl Database {
    /// `database::find(id)`: the object with this id, if it exists.
    ///
    /// This is the C++ `database::find`, returning an optional pointer. The
    /// object database's own `find_object` (which reports index errors) is
    /// reached as `db.odb.find_object(id)`; this inherent method keeps the
    /// two from being selected by import order.
    pub fn find_object(&self, id: ObjectIdType) -> Option<&dyn Object> {
        <Self as DatabaseView>::find_object(self, id)
    }
}

impl Database {
    /// The `validation_steps` enum of `database.hpp`: bits that skip checks.
    pub const SKIP_NOTHING: u32 = 0;
    /// Used while reindexing.
    pub const SKIP_WITNESS_SIGNATURE: u32 = 1 << 0;
    /// Used by non-witness nodes.
    pub const SKIP_TRANSACTION_SIGNATURES: u32 = 1 << 1;
    /// Used while reindexing.
    pub const SKIP_TRANSACTION_DUPE_CHECK: u32 = 1 << 2;
    /// Used when applying locally generated transactions.
    pub const SKIP_BLOCK_SIZE_CHECK: u32 = 1 << 4;
    /// Used while reindexing -- note this skips the expiration check too.
    pub const SKIP_TAPOS_CHECK: u32 = 1 << 5;
    /// Used while reindexing.
    pub const SKIP_MERKLE_CHECK: u32 = 1 << 7;
    /// Used while reindexing.
    pub const SKIP_ASSERT_EVALUATION: u32 = 1 << 8;
    /// Used while reindexing.
    pub const SKIP_UNDO_HISTORY_CHECK: u32 = 1 << 9;
    /// Used while reindexing.
    pub const SKIP_WITNESS_SCHEDULE_CHECK: u32 = 1 << 10;

    /// `database::database()`: register the indexes and the evaluators.
    ///
    /// The C++ constructor can throw; a Rust `new` cannot, so a registration
    /// failure panics (it can only be a programming error in the static index
    /// list).
    pub fn new() -> Self {
        let mut database = Database {
            odb: ObjectDatabase::new(),
            pending_tx_session: None,
            pending_tx: Vec::new(),
            popped_tx: VecDeque::new(),
            fork_db: ForkDatabase::new(),
            block_db: BlockDatabase::new(),
            applied_ops: Vec::new(),
            last_applied_ops: Vec::new(),
            current_block_time: TimePointSec::default(),
            current_block_num: 0,
            current_trx_in_block: 0,
            current_op_in_trx: 0,
            current_virtual_op: 0,
            checkpoints: BTreeMap::new(),
            node_property_object: NodePropertyObject::new(),
            track_standby_votes: true,
            opened: false,
            undo_session_nesting_depth: 0,
            issue_453_affected_assets: BTreeSet::new(),
            operation_evaluators: Vec::new(),
            notifications: Vec::new(),
            vote_tally_buffer: Vec::new(),
            witness_count_histogram_buffer: Vec::new(),
            committee_count_histogram_buffer: Vec::new(),
            total_voting_stake: [0; 2],
        };
        database
            .initialize_indexes()
            .expect("static index registration cannot fail");
        database.initialize_evaluators();
        database
    }

    /// Whether `open` succeeded and `close` has not run since.
    pub fn is_opened(&self) -> bool {
        self.opened
    }

    /// `open(data_dir, genesis_loader, db_version)`.
    ///
    /// `genesis_loader` stands in for the C++ `std::function<genesis_state_type()>`:
    /// `chain-genesis` (above this crate) supplies `db_genesis::init_genesis`,
    /// so the caller passes a callback that initializes the database. It is
    /// called only when the database has no global property object, as in the
    /// C++.
    pub fn open<F>(
        &mut self,
        data_dir: &Path,
        genesis_loader: F,
        db_version: &str,
    ) -> Result<(), ChainError>
    where
        F: FnOnce(&mut Database) -> Result<(), ChainError>,
    {
        let version_file = data_dir.join("db_version");
        let wipe_object_db = if version_file.exists() {
            let version = std::fs::read_to_string(&version_file)?;
            version != db_version
        } else {
            true
        };
        if wipe_object_db {
            self.odb.wipe(data_dir)?;
            std::fs::create_dir_all(data_dir)?;
            std::fs::write(&version_file, db_version.as_bytes())?;
        }

        self.odb.open(data_dir)?;
        self.block_db
            .open(&data_dir.join("database").join("block_num_to_block"))?;

        let global_property_id =
            chain_types::impl_ids::GlobalPropertyId::default().to_object_id();
        if self.odb.find_object(global_property_id)?.is_none() {
            genesis_loader(self)?;
        } else {
            // The C++ caches pointers to these objects here; the Rust getters
            // look them up by id, so this only checks that the database is
            // consistent (the C++ would dereference null later otherwise).
            self.check_core_objects()?;
        }

        if let Some(last_block) = self.block_db.last_id() {
            if last_block < self.head_block_id() {
                return Err(ChainError::Chain(format!(
                    "last block ID does not match current chain state: last_block->id {last_block} head_block_id {}",
                    self.head_block_id()
                )));
            }
            self.reindex(data_dir)?;
        }
        self.opened = true;
        Ok(())
    }

    /// The objects the C++ caches in `open`: core asset, its dynamic data,
    /// global property, chain property, dynamic global property and witness
    /// schedule.
    fn check_core_objects(&self) -> Result<(), ChainError> {
        use chain_types::impl_ids::{
            AssetDynamicDataId, ChainPropertyId, DynamicGlobalPropertyId, GlobalPropertyId,
            WitnessScheduleId,
        };
        use protocol::types::ids::AssetId;

        let ids = [
            AssetId::default().to_object_id(),
            AssetDynamicDataId::default().to_object_id(),
            GlobalPropertyId::default().to_object_id(),
            ChainPropertyId::default().to_object_id(),
            DynamicGlobalPropertyId::default().to_object_id(),
            WitnessScheduleId::default().to_object_id(),
        ];
        for id in ids {
            if self.odb.find_object(id)?.is_none() {
                return Err(ChainError::Chain(format!(
                    "database is missing the core object {id}"
                )));
            }
        }
        Ok(())
    }

    /// `reindex(data_dir)`: rebuild the object graph from the block history.
    ///
    /// The C++ prefetches up to 20 blocks and runs `precompute_parallel` on
    /// the io thread pool; here [`Database::precompute_parallel_block`] is
    /// synchronous, so each block is precomputed and then applied in order.
    /// Old blocks (before the undo point) are applied without undo history,
    /// newer ones through [`Database::push_block`], and the object database is
    /// flushed at the undo point, as in the C++.
    pub fn reindex(&mut self, _data_dir: &Path) -> Result<(), ChainError> {
        use protocol::core::block::num_from_id;

        let Some(last_block) = self.block_db.last() else {
            // The C++ logs "!no last block" and returns.
            return Ok(());
        };
        let last_block_num = last_block.header.block_num();
        if last_block_num <= self.head_block_num() {
            return Ok(());
        }

        let undo_point = if last_block_num < chain_types::config::MAX_UNDO_HISTORY as u32 {
            0
        } else {
            last_block_num - chain_types::config::MAX_UNDO_HISTORY as u32
        };

        if self.head_block_num() >= undo_point {
            if self.head_block_num() > 0 {
                let head_block = self
                    .fetch_block_by_number(self.head_block_num())
                    .ok_or_else(|| {
                        ChainError::Chain(format!(
                            "missing block {} while starting the reindex",
                            self.head_block_num()
                        ))
                    })?;
                self.fork_db.start_block(head_block)?;
            }
        } else {
            self.undo_db.disable();
        }

        let mut skip = self.get_node_properties().skip_flags;
        let maximum_time_until_expiration = self
            .get_global_properties()
            .parameters
            .maximum_time_until_expiration;
        let last_block_timestamp = last_block.header.header.timestamp.sec_since_epoch();

        let mut next_block_num = self.head_block_num() + 1;
        let mut i = next_block_num;
        while next_block_num <= last_block_num {
            let block = match self.block_db.fetch_by_number(next_block_num) {
                Some(block) => block,
                None => {
                    // Reindexing is terminated by a gap; drop the blocks
                    // after it, as the C++ does.
                    let mut dropped_count = 0u32;
                    loop {
                        let Some(last_id) = self.block_db.last_id() else {
                            break;
                        };
                        // This can trigger if a block file has block #2 but
                        // no block #1, or when the gap is reached.
                        if num_from_id(&last_id) <= next_block_num {
                            break;
                        }
                        self.block_db.remove(&last_id)?;
                        dropped_count += 1;
                    }
                    let _ = dropped_count;
                    break;
                }
            };
            next_block_num += 1;

            if block.header.header.timestamp.sec_since_epoch()
                >= last_block_timestamp.wrapping_sub(maximum_time_until_expiration)
            {
                skip &= !Database::SKIP_TRANSACTION_DUPE_CHECK;
            }

            self.precompute_parallel_block(&block, skip)?;
            if i == undo_point {
                self.odb.flush()?;
            }
            if i < undo_point {
                self.apply_block(&block, skip)?;
            } else {
                self.undo_db.enable();
                self.push_block(&block, skip)?;
            }
            i += 1;
        }
        self.undo_db.enable();
        Ok(())
    }

    /// `wipe(data_dir, include_blocks)`.
    pub fn wipe(&mut self, data_dir: &Path, include_blocks: bool) -> Result<(), ChainError> {
        if self.opened {
            self.close(true)?;
        }
        self.odb.wipe(data_dir)?;
        if include_blocks {
            let database_dir = data_dir.join("database");
            if database_dir.exists() {
                std::fs::remove_dir_all(database_dir)?;
            }
        }
        Ok(())
    }

    /// `close(rewind)`: flush the object database and stop.
    ///
    /// With `rewind`, blocks are popped down to the last irreversible block
    /// first. The C++ wraps that loop in `try`/`catch` and logs; here a
    /// failure stops the rewind and is reported after the flush.
    pub fn close(&mut self, rewind: bool) -> Result<(), ChainError> {
        if !self.opened {
            return Ok(());
        }
        self.clear_pending()?;

        let mut rewind_error = None;
        if rewind {
            let cutoff = self.get_dynamic_global_properties().last_irreversible_block_num;
            while self.head_block_num() > cutoff {
                let popped_block_id = self.head_block_id();
                if let Err(error) = self.pop_block() {
                    // The C++ logs and gives up on the exception.
                    rewind_error = Some(error);
                    break;
                }
                // Doesn't throw on missing.
                self.fork_db.remove(popped_block_id)?;
            }
        }

        // pop_block() moves the popped transactions into pending, so clear
        // them again for a clean state (issue #336).
        self.clear_pending()?;

        self.odb.flush()?;
        self.odb.close();
        if self.block_db.is_open() {
            self.block_db.close();
        }
        self.fork_db.reset();
        self.opened = false;
        match rewind_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Undo and drop the pending transaction session, as the C++
    /// `_pending_tx_session.reset()` does through the session destructor.
    pub(crate) fn reset_pending_tx_session(&mut self) -> Result<(), ChainError> {
        match self.pending_tx_session.take() {
            Some(session) => {
                self.undo_session(session)?;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Enable or disable tracking of votes of standby witnesses and committee
    /// members.
    pub fn enable_standby_votes_tracking(&mut self, enable: bool) {
        self.track_standby_votes = enable;
    }

    /// `_node_property_object`, read-only.
    pub fn get_node_properties(&self) -> &NodePropertyObject {
        &self.node_property_object
    }

    /// `node_properties()`.
    pub fn node_properties(&mut self) -> &mut NodePropertyObject {
        &mut self.node_property_object
    }

    /// `_popped_tx.clear()`: drop the transactions of popped blocks so that a
    /// later block push does not restore them.
    pub fn clear_popped_transactions(&mut self) {
        self.popped_tx.clear();
    }

    /// `_popped_tx`: the transactions of the blocks popped so far, newest
    /// first. The C++ tests read the member directly.
    pub fn popped_transactions(&self) -> &VecDeque<PrecomputableTransaction> {
        &self.popped_tx
    }
}

/// The C++ `time_point::now().sec_since_epoch()`, as a signed count for
// comparisons.
pub(crate) fn now_sec_since_epoch() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(error) => -(error.duration().as_secs() as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::account::AccountObject;
    use crate::global::{
        ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
    };
    use crate::governance::WitnessScheduleObject;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "chain-core-database-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The objects that every opened database has, created in index order so
    /// the ids are the fixed ones.
    fn load_genesis(db: &mut Database) -> Result<(), ChainError> {
        db.create::<GlobalPropertyObject, _>(|_| {})?;
        db.create::<DynamicGlobalPropertyObject, _>(|_| {})?;
        db.create::<AssetObject, _>(|_| {})?;
        db.create::<AssetDynamicDataObject, _>(|_| {})?;
        db.create::<ChainPropertyObject, _>(|_| {})?;
        db.create::<WitnessScheduleObject, _>(|_| {})?;
        Ok(())
    }

    #[test]
    fn open_and_close_round_trip() {
        let dir = temp_dir("open-close");
        let mut db = Database::new();
        db.open(&dir, load_genesis, "test-version").unwrap();
        assert!(db.is_opened());

        let account_id = db
            .create::<AccountObject, _>(|account| {
                account.name = "alice".to_string();
            })
            .unwrap();
        assert_eq!(account_id.to_string(), "1.2.0");
        db.close(false).unwrap();
        assert!(!db.is_opened());

        // Reopening loads the object database and does not call the loader.
        let mut reopened = Database::new();
        reopened
            .open(
                &dir,
                |_| panic!("genesis loader must not run for an existing database"),
                "test-version",
            )
            .unwrap();
        let account = reopened.get::<AccountObject>(account_id).unwrap();
        assert_eq!(account.name, "alice");
        reopened.close(false).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_different_version_wipes_the_object_database() {
        let dir = temp_dir("version");
        let mut db = Database::new();
        db.open(&dir, load_genesis, "v1").unwrap();
        db.create::<AccountObject, _>(|account| account.name = "bob".to_string())
            .unwrap();
        db.close(false).unwrap();

        let mut db = Database::new();
        db.open(&dir, load_genesis, "v2").unwrap();
        // The version changed, so the old objects are gone and genesis ran.
        assert!(db.get_index_type::<crate::account::AccountIndex>().unwrap().indices().is_empty());
        db.close(false).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn object_insertion_lookup_and_modification() {
        let mut db = Database::new();
        let id = db
            .create::<AccountObject, _>(|account| {
                account.name = "carol".to_string();
            })
            .unwrap();
        assert!(db.find_object(id).is_some());
        assert!(db.find_object(ObjectIdType::new(1, 2, 7).unwrap()).is_none());

        db.modify::<AccountObject, _>(id, |account| {
            account.name = "carol-2".to_string();
        })
        .unwrap();
        assert_eq!(db.get::<AccountObject>(id).unwrap().name, "carol-2");

        db.remove(id).unwrap();
        assert!(db.find_object(id).is_none());
    }

    #[test]
    fn undo_session_commit_and_undo() {
        let mut db = Database::new();

        // Undo: the created object disappears.
        let session = db.start_undo_session(false);
        let id = db.create::<AccountObject, _>(|account| account.name = "dave".to_string()).unwrap();
        assert!(db.find_object(id).is_some());
        db.undo_session(session).unwrap();
        assert!(db.find_object(id).is_none());

        // Commit: the object stays, and a later pop_undo removes it.
        let session = db.start_undo_session(false);
        let id = db.create::<AccountObject, _>(|account| account.name = "erin".to_string()).unwrap();
        db.commit_session(session).unwrap();
        assert!(db.find_object(id).is_some());
        db.pop_undo().unwrap();
        assert!(db.find_object(id).is_none());

        // Modification is undone too.
        let id = db.create::<AccountObject, _>(|account| account.name = "frank".to_string()).unwrap();
        let session = db.start_undo_session(false);
        db.modify::<AccountObject, _>(id, |account| account.name = "changed".to_string())
            .unwrap();
        db.undo_session(session).unwrap();
        assert_eq!(db.get::<AccountObject>(id).unwrap().name, "frank");
    }

    #[test]
    fn open_rejects_an_inconsistent_database() {
        let dir = temp_dir("inconsistent");
        let mut db = Database::new();
        db.open(
            &dir,
            |db| {
                db.create::<GlobalPropertyObject, _>(|_| {})?;
                Ok(())
            },
            "v",
        )
        .unwrap();
        db.close(false).unwrap();

        // The global property exists, so the loader is not called, but the
        // other core objects are missing.
        let mut reopened = Database::new();
        assert!(matches!(
            reopened.open(&dir, |_| panic!("loader must not run"), "v"),
            Err(ChainError::Chain(_))
        ));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wipe_removes_the_object_and_block_databases() {
        let dir = temp_dir("wipe");
        let mut db = Database::new();
        db.open(&dir, load_genesis, "v").unwrap();
        db.close(false).unwrap();
        db.wipe(&dir, true).unwrap();
        assert!(!dir.join("object_database").exists());
        assert!(!dir.join("database").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn database_view_is_implemented() {
        let mut db = Database::new();
        let id = db
            .create::<DynamicGlobalPropertyObject, _>(|dynamic| {
                dynamic.head_block_number = 3;
                dynamic.time = TimePointSec::new(5);
            })
            .unwrap();
        assert_eq!(DatabaseView::head_block_num(&db), 3);
        assert_eq!(DatabaseView::head_block_time(&db), TimePointSec::new(5));
        assert!(DatabaseView::find_object(&db, id).is_some());

        let empty = EmptyDatabase::default();
        assert!(DatabaseView::find_object(&empty, id).is_none());

        // A second dynamic global property is a distinct object; the getter
        // always reads the fixed 2.1.0 id.
        let second = db.create::<DynamicGlobalPropertyObject, _>(|_| {}).unwrap();
        assert_eq!(second.to_string(), "2.1.1");
        assert_eq!(db.get_dynamic_global_properties().head_block_number, 3);
    }
}
