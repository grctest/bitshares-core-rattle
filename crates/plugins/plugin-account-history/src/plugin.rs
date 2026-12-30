//! The `account_history` plugin.
//!
//! Port of `account_history_plugin` and
//! `detail::account_history_plugin_impl` from
//! `libraries/plugins/account_history`.
//!
//! `plugin_initialize` reads the history options and registers the
//! operation-history, account-history and exceeded-account indices. After
//! every block, `update_account_histories` walks the applied operations,
//! works out the impacted accounts of each one, links the operation into
//! their history lists, and trims the oldest entries.
//!
//! # Configuration
//!
//! | Option | Meaning |
//! |---|---|
//! | `track-account` | Accounts to track; unset tracks all |
//! | `partial-operations` | Keep only operations related to tracked history |
//! | `max-ops-per-account` | Maximum operations kept per account |
//! | `extended-max-ops-per-account` | The limit for extended-history accounts |
//! | `extended-history-by-account` | Accounts with the extended limit |
//! | `extended-history-by-registrar` | Accounts of these registrars get it too |
//! | `min-blocks-to-keep` | Operations in the latest blocks are kept (30000) |
//! | `max-ops-per-acc-by-min-blocks` | A cap on what the block rule keeps (1000) |
//!
//! # Deliberate differences
//!
//! - `database::applied_block` has no signal in `chain-core`, so the embedder
//!   calls [`AccountHistoryPlugin::on_applied_block`].
//! - `_oho_index` is looked up by id when needed instead of stored.
//! - `flat_set`/`flat_map` are `BTreeSet`/`BTreeMap`.
//! - `fc::exception`s are [`AccountHistoryError`].
//! - `HARDFORK_CORE_265_PASSED` is defined here from `CORE_265.hf`, since
//!   `chain-core`'s hardfork module does not list it yet.

use std::collections::BTreeSet;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{
    get_program_option, load_value_set, AbstractPlugin, ApplicationHandle, Plugin, PluginError,
};
use chain_core::account::{AccountObject, AccountStatisticsObject};
use chain_core::database::Database;
use chain_core::db_notify::operation_get_impacted_accounts;
use chain_core::hardfork::must_ignore_custom_op_reqd_auths;
use chain_core::helpers::TimePointSec;
use chain_core::history::{
    AccountHistoryIndex, AccountHistoryObject, OperationHistoryIndex, OperationHistoryObject,
};
use chain_core::prelude::AbstractObject;
use chain_types::impl_ids::AccountHistoryId;
use protocol::auth::authority::Authority;
use protocol::auth::compat::FlatSet;
use protocol::core::base::OperationResult;
use protocol::core::operations::{operation_get_required_authorities, Operation};
use protocol::core::block::SignedBlock;
use protocol::types::ids::{AccountId, OperationHistoryId};
use protocol::types::object_id::ObjectIdType;
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::error::AccountHistoryError;
use crate::objects::{ExceededAccountIndex, ExceededAccountObject};

/// `HARDFORK_CORE_265_TIME` from `libraries/chain/hardfork.d/CORE_265.hf`.
///
/// A function rather than a constant because `TimePointSec::new` is not
/// `const` in the workspace.
pub fn hardfork_core_265_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_265_PASSED(now)`.
pub fn hardfork_core_265_passed(now: TimePointSec) -> bool {
    now >= hardfork_core_265_time()
}

/// `template< typename T > static T get_biggest_number_to_remove( T biggest_number, T amount_to_keep )`.
pub fn get_biggest_number_to_remove<T>(biggest_number: T, amount_to_keep: T) -> T
where
    T: Copy + Default + PartialOrd + std::ops::Sub<Output = T>,
{
    if biggest_number > amount_to_keep {
        biggest_number - amount_to_keep
    } else {
        T::default()
    }
}

/// The plugin's state, the C++ `detail::account_history_plugin_impl`.
pub struct AccountHistoryPlugin {
    base: Plugin,
    /// `flat_set<account_id_type> _tracked_accounts`.
    tracked_accounts: BTreeSet<AccountId>,
    /// `flat_set<account_id_type> _extended_history_accounts`.
    extended_history_accounts: BTreeSet<AccountId>,
    /// `flat_set<account_id_type> _extended_history_registrars`.
    extended_history_registrars: BTreeSet<AccountId>,
    /// `bool _partial_operations`.
    partial_operations: bool,
    /// `uint64_t _max_ops_per_account = -1`.
    max_ops_per_account: u64,
    /// `uint64_t _extended_max_ops_per_account = -1`.
    extended_max_ops_per_account: u64,
    /// `uint32_t _min_blocks_to_keep = 30000`.
    min_blocks_to_keep: u32,
    /// `uint64_t _max_ops_per_acc_by_min_blocks = 1000`.
    max_ops_per_acc_by_min_blocks: u64,
    /// `uint32_t _latest_block_number_to_remove = 0`.
    latest_block_number_to_remove: u32,
}

impl AccountHistoryPlugin {
    /// `account_history_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        AccountHistoryPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            tracked_accounts: BTreeSet::new(),
            extended_history_accounts: BTreeSet::new(),
            extended_history_registrars: BTreeSet::new(),
            partial_operations: false,
            // The C++ members are initialized with -1, which wraps to the
            // maximum of the unsigned type.
            max_ops_per_account: u64::MAX,
            extended_max_ops_per_account: u64::MAX,
            min_blocks_to_keep: 30_000,
            max_ops_per_acc_by_min_blocks: 1_000,
            latest_block_number_to_remove: 0,
        }
    }

    /// The wrapped `graphene::app::plugin` base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// `tracked_accounts()`: the accounts whose history is kept.
    pub fn tracked_accounts(&self) -> BTreeSet<AccountId> {
        self.tracked_accounts.clone()
    }

    /// The configured accounts with extended history.
    pub fn extended_history_accounts(&self) -> &BTreeSet<AccountId> {
        &self.extended_history_accounts
    }

    /// The configured registrars whose accounts get extended history.
    pub fn extended_history_registrars(&self) -> &BTreeSet<AccountId> {
        &self.extended_history_registrars
    }

    /// Whether only operations related to tracked history are kept.
    pub fn partial_operations(&self) -> bool {
        self.partial_operations
    }

    /// The per-account operation limit.
    pub fn max_ops_per_account(&self) -> u64 {
        self.max_ops_per_account
    }

    /// The extended per-account operation limit.
    pub fn extended_max_ops_per_account(&self) -> u64 {
        self.extended_max_ops_per_account
    }

    /// The minimum number of blocks whose operations are kept.
    pub fn min_blocks_to_keep(&self) -> u32 {
        self.min_blocks_to_keep
    }

    /// The cap on operations kept by the block rule.
    pub fn max_ops_per_acc_by_min_blocks(&self) -> u64 {
        self.max_ops_per_acc_by_min_blocks
    }

    /// The highest block number whose old entries are removed.
    pub fn latest_block_number_to_remove(&self) -> u32 {
        self.latest_block_number_to_remove
    }

    /// `detail::account_history_plugin_impl::init_program_options(options)`.
    fn init_program_options(&mut self, options: &OptionsMap) -> Result<(), AccountHistoryError> {
        load_value_set(options, "track-account", &mut self.tracked_accounts)?;

        get_program_option(options, "partial-operations", &mut self.partial_operations)?;
        get_program_option(options, "max-ops-per-account", &mut self.max_ops_per_account)?;
        get_program_option(
            options,
            "extended-max-ops-per-account",
            &mut self.extended_max_ops_per_account,
        )?;
        if self.extended_max_ops_per_account < self.max_ops_per_account {
            self.extended_max_ops_per_account = self.max_ops_per_account;
        }

        load_value_set(
            options,
            "extended-history-by-account",
            &mut self.extended_history_accounts,
        )?;
        load_value_set(
            options,
            "extended-history-by-registrar",
            &mut self.extended_history_registrars,
        )?;

        get_program_option(options, "min-blocks-to-keep", &mut self.min_blocks_to_keep)?;
        get_program_option(
            options,
            "max-ops-per-acc-by-min-blocks",
            &mut self.max_ops_per_acc_by_min_blocks,
        )?;
        if self.max_ops_per_acc_by_min_blocks < self.max_ops_per_account {
            self.max_ops_per_acc_by_min_blocks = self.max_ops_per_account;
        }
        Ok(())
    }

    /// `get_max_ops_to_keep(account_id)`: the limit for one account, at least
    /// 1 (the C++ guarantees `_max_ops_per_account` is non-zero at its call
    /// sites).
    fn get_max_ops_to_keep(
        &self,
        db: &Database,
        account_id: AccountId,
    ) -> Result<u64, AccountHistoryError> {
        let mut extended_hist = self.extended_history_accounts.contains(&account_id);
        if !extended_hist && !self.extended_history_registrars.is_empty() {
            let registrar_id = db
                .get::<AccountObject>(account_id.to_object_id())?
                .registrar;
            extended_hist = self.extended_history_registrars.contains(&registrar_id);
        }
        let mut max_ops_to_keep = self.max_ops_per_account;
        if extended_hist && self.extended_max_ops_per_account > max_ops_to_keep {
            max_ops_to_keep = self.extended_max_ops_per_account;
        }
        if max_ops_to_keep == 0 {
            return Ok(1);
        }
        Ok(max_ops_to_keep)
    }

    /// `check_and_remove_op_history_obj(op)`: with partial operations, remove
    /// the operation history object once nothing references it.
    fn check_and_remove_op_history_obj(
        &self,
        db: &mut Database,
        op: &OperationHistoryObject,
    ) -> Result<(), AccountHistoryError> {
        if !self.partial_operations {
            return Ok(());
        }
        let operation_id = OperationHistoryId::from_object_id(op.base.id)?;
        let referenced = {
            let his_idx = db.get_index_type::<AccountHistoryIndex>()?;
            his_idx.indices().by_opid.find(&operation_id).is_some()
        };
        if !referenced {
            db.remove(op.base.id)?;
        }
        Ok(())
    }

    /// `add_account_history(account_id, op)`: append one history record, then
    /// trim the account's oldest entries.
    fn add_account_history(
        &mut self,
        db: &mut Database,
        account_id: AccountId,
        op: &OperationHistoryObject,
    ) -> Result<(), AccountHistoryError> {
        let stats = db.get_account_stats_by_owner(account_id).clone();
        let stats_id = stats.get_id().to_object_id();
        let operation_id = OperationHistoryId::from_object_id(op.base.id)?;
        // The C++ `total_ops + 1` is unsigned arithmetic: it wraps.
        let sequence = stats.total_ops.wrapping_add(1);
        let next = stats.most_recent_op;

        let aho_id = db.create::<AccountHistoryObject, _>(|obj| {
            obj.operation_id = operation_id;
            obj.account = account_id;
            obj.sequence = sequence;
            obj.next = next;
        })?;
        let most_recent_op = AccountHistoryId::from_object_id(aho_id)?;
        db.modify::<AccountStatisticsObject, _>(stats_id, |obj| {
            obj.most_recent_op = most_recent_op;
            obj.total_ops = sequence;
        })?;
        self.remove_old_histories_by_account(db, account_id, None)
    }

    /// `remove_old_histories()`: trim every account whose exceeded-account
    /// record is old enough.
    fn remove_old_histories(&mut self, db: &mut Database) -> Result<(), AccountHistoryError> {
        if self.latest_block_number_to_remove == 0 {
            return Ok(());
        }
        loop {
            let entry = {
                let exa_idx = db.get_index_type::<ExceededAccountIndex>()?;
                exa_idx
                    .indices()
                    .by_block_num
                    .iter()
                    .next()
                    .and_then(|(_, id)| exa_idx.indices().get(*id).cloned())
            };
            let Some(entry) = entry else { break };
            if entry.block_num > self.latest_block_number_to_remove {
                break;
            }
            self.remove_old_histories_by_account(db, entry.account_id, Some(entry.base.id))?;
        }
        Ok(())
    }

    /// `remove_old_histories_by_account(stats_obj, p_exa_obj)`: trim one
    /// account's history and keep its `exceeded_account_object` in step.
    fn remove_old_histories_by_account(
        &mut self,
        db: &mut Database,
        account_id: AccountId,
        p_exa_obj: Option<ObjectIdType>,
    ) -> Result<(), AccountHistoryError> {
        let stats = db.get_account_stats_by_owner(account_id).clone();
        let stats_id = stats.get_id().to_object_id();
        let max_ops_to_keep = self.get_max_ops_to_keep(db, account_id)?; // >= 1
        let number_of_ops_to_remove =
            get_biggest_number_to_remove(stats.total_ops, max_ops_to_keep);
        let number_of_ops_to_remove_by_blks =
            get_biggest_number_to_remove(stats.total_ops, self.max_ops_per_acc_by_min_blocks);

        // The by_seq entries in key order; the C++ walks the live index.
        let entries: Vec<AccountHistoryObject> = {
            let his_idx = db.get_index_type::<AccountHistoryIndex>()?;
            his_idx
                .indices()
                .by_seq
                .iter()
                .filter_map(|(_, id)| his_idx.indices().get(*id).cloned())
                .collect()
        };

        let mut removed_ops = stats.removed_ops;
        // Look for the earliest entry if needed.
        let mut position = if removed_ops < number_of_ops_to_remove {
            entries
                .iter()
                .position(|entry| (entry.account, entry.sequence) >= (account_id, 0))
                .unwrap_or(entries.len())
        } else {
            0
        };

        let mut oldest_block_num = self.latest_block_number_to_remove;
        while removed_ops < number_of_ops_to_remove {
            let Some(entry) = entries.get(position) else { break };
            // Make sure not to remove the latest one.
            if entry.account != account_id
                || entry.base.id == stats.most_recent_op.to_object_id()
            {
                break;
            }

            // If found, check whether to remove.
            let remove_op = db
                .get::<OperationHistoryObject>(entry.operation_id.to_object_id())?
                .clone();
            oldest_block_num = remove_op.block_num;
            if remove_op.block_num > self.latest_block_number_to_remove
                && removed_ops >= number_of_ops_to_remove_by_blks
            {
                break;
            }

            // Remove the entry.
            position += 1;
            db.remove(entry.base.id)?;
            removed_ops += 1;

            // Remove the operation history entry if configured and no
            // reference is left.
            self.check_and_remove_op_history_obj(db, &remove_op)?;
        }

        // Adjust the account stats object and the oldest entry.
        if removed_ops != stats.removed_ops {
            db.modify::<AccountStatisticsObject, _>(stats_id, |obj| {
                obj.removed_ops = removed_ops;
            })?;
            // Modify the previous node's next pointer. The C++ checks that
            // the iterator still points at this account.
            if let Some(entry) = entries.get(position) {
                if entry.account == account_id {
                    db.modify::<AccountHistoryObject, _>(entry.base.id, |obj| {
                        obj.next = AccountHistoryId::default();
                    })?;
                }
            }
        }

        // Deal with exceeded_account_object.
        let exa = match p_exa_obj {
            Some(id) => db.find::<ExceededAccountObject>(id)?.cloned(),
            None => {
                let exa_idx = db.get_index_type::<ExceededAccountIndex>()?;
                exa_idx
                    .indices()
                    .by_account
                    .find(&account_id)
                    .and_then(|id| exa_idx.indices().get(*id))
                    .cloned()
            }
        };
        // The C++ reads `stats_obj.removed_ops` after the modify above, which
        // is the local `removed_ops` either way.
        if removed_ops < number_of_ops_to_remove {
            // Create or update the exceeded_account_object.
            if let Some(exa) = &exa {
                db.modify::<ExceededAccountObject, _>(exa.base.id, |obj| {
                    obj.block_num = oldest_block_num;
                })?;
            } else {
                db.create::<ExceededAccountObject, _>(|obj| {
                    obj.account_id = account_id;
                    obj.block_num = oldest_block_num;
                })?;
            }
        } else if let Some(exa) = &exa {
            // Remove the exceeded_account_object.
            db.remove(exa.base.id)?;
        }
        Ok(())
    }

    /// The C++ `create_oho` lambda body: create a new operation history
    /// object holding a copy of `o_op`'s fields, and return it with its id.
    fn create_operation_history(
        db: &mut Database,
        o_op: &OperationHistoryObject,
    ) -> Result<OperationHistoryObject, AccountHistoryError> {
        let id = db.create::<OperationHistoryObject, _>(|h| {
            h.op = o_op.op.clone();
            h.result = o_op.result.clone();
            h.block_num = o_op.block_num;
            h.trx_in_block = o_op.trx_in_block;
            h.op_in_trx = o_op.op_in_trx;
            h.virtual_op = o_op.virtual_op;
            h.is_virtual = o_op.is_virtual;
            h.block_time = o_op.block_time;
        })?;
        Ok(db.get::<OperationHistoryObject>(id)?.clone())
    }

    /// The C++ `skip_oho_id` lambda: burn the next operation-history id, in a
    /// way that the undo database rolls back.
    fn skip_operation_history_id(
        db: &mut Database,
        is_first: &mut bool,
    ) -> Result<(), AccountHistoryError> {
        if *is_first && db.undo_db.enabled() {
            // This ensures the current id is rolled back on undo.
            let created = db.create::<OperationHistoryObject, _>(|_obj| {})?;
            db.remove(created)?;
            *is_first = false;
        } else {
            db.get_index_mut(1, 11)?.use_next_id();
        }
        Ok(())
    }

    /// `update_account_histories(block)`: process the operations of a block.
    pub fn update_account_histories(
        &mut self,
        db: &mut Database,
        block: &SignedBlock,
    ) -> Result<(), AccountHistoryError> {
        let hist: Vec<Option<OperationHistoryObject>> = db.get_applied_operations_for_signal().to_vec();
        self.update_account_histories_with(db, block, &hist)
    }

    /// The body of `update_account_histories`, with the applied operations
    /// passed in: `Database` keeps them private, so the caller supplies the
    /// same slice that [`Database::get_applied_operations`] returns.
    pub fn update_account_histories_with(
        &mut self,
        db: &mut Database,
        block: &SignedBlock,
        hist: &[Option<OperationHistoryObject>],
    ) -> Result<(), AccountHistoryError> {
        self.latest_block_number_to_remove =
            get_biggest_number_to_remove(block.header.block_num(), self.min_blocks_to_keep);
        let mut is_first = true;

        for o_op in hist {
            let mut oho: Option<OperationHistoryObject> = None;

            let Some(op) = o_op else {
                // !o_op.valid()
                Self::skip_operation_history_id(db, &mut is_first)?;
                continue;
            };

            if self.max_ops_per_account == 0 && self.partial_operations {
                // The 2nd check is for performance: when the database is not
                // clean it breaks consistency of the stats, but it makes the
                // removals in add_account_history safe.
                Self::skip_operation_history_id(db, &mut is_first)?;
                continue;
            } else if !self.partial_operations {
                // Add to the operation history index.
                is_first = false;
                oho = Some(Self::create_operation_history(db, op)?);
            }

            // Get the set of accounts this operation applies to.
            let mut impacted = FlatSet::new();
            let mut other: Vec<Authority> = Vec::new();
            let ignore_custom_op_reqd_auths =
                must_ignore_custom_op_reqd_auths(db.head_block_time());
            {
                // The C++ passes the same set as active and owner.
                let mut active = FlatSet::new();
                let mut owner = FlatSet::new();
                operation_get_required_authorities(
                    &op.op,
                    &mut active,
                    &mut owner,
                    &mut other,
                    ignore_custom_op_reqd_auths,
                );
                for account in active.iter().chain(owner.iter()) {
                    impacted.insert(*account);
                }
            }

            let is_account_create = matches!(op.op, Operation::AccountCreate(_));
            if is_account_create {
                if let OperationResult::ObjectId(id) = &op.result {
                    impacted.insert(AccountId::from_object_id(*id)?);
                }
            }

            // https://github.com/bitshares/bitshares-core/issues/265
            if hardfork_core_265_passed(block.header.header.timestamp) || !is_account_create {
                operation_get_impacted_accounts(
                    &op.op,
                    &mut impacted,
                    ignore_custom_op_reqd_auths,
                );
            }

            if let OperationResult::Extendable(ext) = &op.result {
                if let Some(accounts) = &ext.value.impacted_accounts {
                    for account in accounts.iter() {
                        impacted.insert(*account);
                    }
                }
            }

            for authority in &other {
                for (account, _weight) in authority.account_auths.iter() {
                    impacted.insert(*account);
                }
            }

            // Be here: either max_ops_per_account > 0, or partial_operations
            // is false, or both.
            if self.tracked_accounts.is_empty() {
                // Tracking all accounts.
                if !impacted.is_empty() && oho.is_none() {
                    is_first = false;
                    oho = Some(Self::create_operation_history(db, op)?);
                }
                if self.max_ops_per_account > 0 {
                    if let Some(created) = &oho {
                        for account_id in impacted.iter() {
                            self.add_account_history(db, *account_id, created)?;
                        }
                    }
                }
            } else {
                // Tracking a subset of accounts.
                if self.max_ops_per_account > 0 {
                    let tracked: Vec<AccountId> =
                        self.tracked_accounts.iter().copied().collect();
                    for account_id in tracked {
                        if impacted.contains(&account_id) {
                            if oho.is_none() {
                                is_first = false;
                                oho = Some(Self::create_operation_history(db, op)?);
                            }
                            self.add_account_history(
                                db,
                                account_id,
                                oho.as_ref().expect("just created"),
                            )?;
                        }
                    }
                }
            }
            if self.partial_operations && oho.is_none() {
                Self::skip_operation_history_id(db, &mut is_first)?;
            }
        }

        self.remove_old_histories(db)
    }

    /// The `applied_block` callback: process a block that the application has
    /// applied.
    pub fn on_applied_block(&mut self, block: &SignedBlock) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| self.update_account_histories(db, block))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))?
            .map_err(|error| PluginError::assert(error.to_string()))
    }
}

impl AbstractPlugin for AccountHistoryPlugin {
    fn plugin_name(&self) -> String {
        "account_history".to_string()
    }

    /// The C++ does not override `plugin_description`; the base returns "".
    fn plugin_description(&self) -> String {
        String::new()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.init_program_options(options)
            .map_err(|error| PluginError::assert(error.to_string()))?;

        // Register the indices. The C++ also connects `applied_block` here;
        // see the module documentation.
        let app = self.base.app();
        app.with_chain_database_mut(|db| {
            db.add_index::<OperationHistoryIndex>()?;
            db.add_index::<AccountHistoryIndex>()?;
            db.add_index::<ExceededAccountIndex>()?;
            Ok::<(), db_core::index::IndexError>(())
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))?
        .map_err(|error| PluginError::assert(error.to_string()))
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_notifications(
        &mut self,
        notifications: &[chain_core::db_notify::Notification],
    ) -> Result<(), PluginError> {
        for notification in notifications {
            if let chain_core::db_notify::Notification::AppliedBlock(block) = notification {
                self.on_applied_block(block)?;
            }
        }
        Ok(())
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let options = [
            OptionSpec::value("track-account").describe(
                "Account ID to track history for (may specify multiple times; if unset will track \
                 all accounts)",
            ),
            OptionSpec::value("partial-operations").describe(
                "Keep only those operations in memory that are related to account history tracking",
            ),
            OptionSpec::value("max-ops-per-account").describe(
                "Maximum number of operations per account that will be kept in memory. Note that \
                 the actual number may be higher due to the min-blocks-to-keep option.",
            ),
            OptionSpec::value("extended-max-ops-per-account").describe(
                "Maximum number of operations to keep for accounts for which extended history is \
                 kept. This option only takes effect when track-account is not used and \
                 max-ops-per-account is not zero.",
            ),
            OptionSpec::value("extended-history-by-account").describe(
                "Track longer history for these accounts (may specify multiple times)",
            ),
            OptionSpec::value("extended-history-by-registrar").describe(
                "Track longer history for accounts with this registrar (may specify multiple \
                 times)",
            ),
            OptionSpec::value("min-blocks-to-keep").describe(
                "Operations which are in the latest X blocks will be kept in memory. This option \
                 only takes effect when track-account is not used and max-ops-per-account is not \
                 zero. Note that this option may cause more history records to be kept in memory \
                 than the limit defined by the max-ops-per-account option, but the amount will be \
                 limited by the max-ops-per-acc-by-min-blocks option. (default: 30000)",
            ),
            OptionSpec::value("max-ops-per-acc-by-min-blocks").describe(
                "A potential higher limit on the maximum number of operations per account to be \
                 kept in memory when the min-blocks-to-keep option causes the amount to exceed \
                 the limit defined by the max-ops-per-account option. If this is less than \
                 max-ops-per-account, max-ops-per-account will be used. (default: 1000)",
            ),
        ];
        // The C++ adds the options to the command line and then `cfg.add(cli)`.
        for option in options {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::config_util::OptionsMap;
    use chain_core::history::AccountHistoryIndex;
    use protocol::ops::transfer::TransferOperation;
    use util_misc::program_options::parse_command_line;

    fn test_app() -> Application {
        let app = Application::new();
        // `head_block_time()` reads the dynamic global property object.
        app.with_chain_database_mut(|db| {
            db.create::<chain_core::global::DynamicGlobalPropertyObject, _>(|_| {})
                .unwrap();
        })
        .unwrap();
        app
    }

    fn options_for(plugin: &AccountHistoryPlugin, args: &[&str]) -> OptionsMap {
        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        OptionsMap::with_command_line(parse_command_line(&argv, &cli).unwrap())
    }

    fn started(app: &Application) -> AccountHistoryPlugin {
        let mut plugin = AccountHistoryPlugin::new(app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
        plugin
    }

    fn started_with(app: &Application, args: &[&str]) -> AccountHistoryPlugin {
        let mut plugin = AccountHistoryPlugin::new(app);
        let options = options_for(&plugin, args);
        plugin.plugin_initialize(&options).unwrap();
        plugin.plugin_startup().unwrap();
        plugin
    }

    /// Create an account and its statistics object, in id order.
    fn make_account(app: &Application, instance: u64) -> AccountId {
        let id = AccountId::new(instance).unwrap();
        app.with_chain_database_mut(|db| {
            let account_id = db
                .create::<AccountObject, _>(|account: &mut AccountObject| {
                    account.name = format!("acc{instance}");
                })
                .unwrap();
            assert_eq!(account_id.instance(), instance);
            let stats_id = db
                .create::<AccountStatisticsObject, _>(
                    |stats: &mut AccountStatisticsObject| {
                        stats.owner = id;
                        stats.name = format!("acc{instance}");
                    },
                )
                .unwrap();
            assert_eq!(stats_id.instance(), instance);
        })
        .unwrap();
        id
    }

    fn transfer(from: u64, to: u64, block_num: u32) -> OperationHistoryObject {
        let mut op = OperationHistoryObject::default();
        op.op = Operation::Transfer(TransferOperation {
            from: AccountId::new(from).unwrap(),
            to: AccountId::new(to).unwrap(),
            ..TransferOperation::default()
        });
        op.block_num = block_num;
        op
    }

    #[test]
    fn metadata_and_index_registration() {
        let app = test_app();
        let plugin = AccountHistoryPlugin::new(&app);
        assert_eq!(plugin.plugin_name(), "account_history");
        assert_eq!(plugin.plugin_description(), "");
        assert!(plugin.tracked_accounts().is_empty());

        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        let cli_names: Vec<_> = cli.options().iter().map(|option| option.name()).collect();
        assert_eq!(cli_names.len(), 8);
        assert_eq!(cfg.options().len(), 8);
        assert!(cli_names.contains(&"track-account"));

        let mut plugin = AccountHistoryPlugin::new(&app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        app.with_chain_database(|db| {
            assert!(db.get_index_type::<OperationHistoryIndex>().is_ok());
            assert!(db.get_index_type::<AccountHistoryIndex>().is_ok());
            assert!(db.get_index_type::<ExceededAccountIndex>().is_ok());
        })
        .unwrap();
    }

    #[test]
    fn program_option_defaults_and_overrides() {
        let app = test_app();
        let description_owner = AccountHistoryPlugin::new(&app);

        let mut plugin = AccountHistoryPlugin::new(&app);
        plugin
            .plugin_initialize(&options_for(&description_owner, &["prog"]))
            .unwrap();
        assert_eq!(plugin.max_ops_per_account(), u64::MAX);
        assert_eq!(plugin.extended_max_ops_per_account(), u64::MAX);
        assert_eq!(plugin.min_blocks_to_keep(), 30_000);
        // The cross-check raises the block cap to the (unlimited) max.
        assert_eq!(plugin.max_ops_per_acc_by_min_blocks(), u64::MAX);
        assert!(!plugin.partial_operations());
        assert!(plugin.tracked_accounts().is_empty());

        // A fresh application: indices can only be registered once.
        let app = test_app();
        let mut plugin = AccountHistoryPlugin::new(&app);
        plugin
            .plugin_initialize(&options_for(
                &description_owner,
                &[
                    "prog",
                    "--max-ops-per-account",
                    "5",
                    "--extended-max-ops-per-account",
                    "3",
                    "--max-ops-per-acc-by-min-blocks",
                    "2",
                    "--min-blocks-to-keep",
                    "7",
                    "--partial-operations",
                    "true",
                    "--track-account",
                    "\"1.2.3\"",
                    "--extended-history-by-account",
                    "\"1.2.4\"",
                    "--extended-history-by-registrar",
                    "\"1.2.5\"",
                ],
            ))
            .unwrap();
        assert_eq!(plugin.max_ops_per_account(), 5);
        assert_eq!(plugin.extended_max_ops_per_account(), 5, "raised to the max");
        assert_eq!(plugin.max_ops_per_acc_by_min_blocks(), 5, "raised to the max");
        assert_eq!(plugin.min_blocks_to_keep(), 7);
        assert!(plugin.partial_operations());
        assert_eq!(
            plugin.tracked_accounts(),
            BTreeSet::from([AccountId::new(3).unwrap()])
        );
        assert_eq!(
            plugin.extended_history_accounts(),
            &BTreeSet::from([AccountId::new(4).unwrap()])
        );
        assert_eq!(
            plugin.extended_history_registrars(),
            &BTreeSet::from([AccountId::new(5).unwrap()])
        );
    }

    #[test]
    fn biggest_number_to_remove_is_saturating() {
        assert_eq!(get_biggest_number_to_remove(10u64, 3), 7);
        assert_eq!(get_biggest_number_to_remove(3u64, 3), 0);
        assert_eq!(get_biggest_number_to_remove(2u64, 3), 0);
        assert_eq!(get_biggest_number_to_remove(10u32, 30_000), 0);
    }

    #[test]
    fn a_block_links_operations_to_impacted_accounts() {
        let app = test_app();
        make_account(&app, 0);
        make_account(&app, 1);
        let mut plugin = started(&app);
        let block = SignedBlock::default();
        let hist = vec![Some(transfer(0, 1, 1))];
        app.with_chain_database_mut(|db| plugin.update_account_histories_with(db, &block, &hist))
            .unwrap()
            .unwrap();

        app.with_chain_database(|db| {
            let op_hist = db.get_index_type::<OperationHistoryIndex>().unwrap();
            assert_eq!(op_hist.indices().len(), 1);
            let operation_id = OperationHistoryId::from_object_id(
                op_hist.indices().primary_ids_in_order()[0],
            )
            .unwrap();

            let index = db.get_index_type::<AccountHistoryIndex>().unwrap();
            assert_eq!(index.indices().len(), 2);
            let entries: Vec<_> = index
                .indices()
                .by_seq
                .iter()
                .map(|(_, id)| index.indices().get(*id).unwrap().clone())
                .collect();
            assert!(entries.iter().all(|entry| entry.operation_id == operation_id));
            for instance in [0u64, 1] {
                let stats = db.get_account_stats_by_owner(AccountId::new(instance).unwrap());
                assert_eq!(stats.total_ops, 1);
                assert_eq!(stats.removed_ops, 0);
            }
        })
        .unwrap();
    }

    #[test]
    fn tracked_accounts_limit_the_history() {
        let app = test_app();
        make_account(&app, 0);
        make_account(&app, 1);
        let mut plugin = started_with(&app, &["prog", "--track-account", "\"1.2.1\""]);
        let block = SignedBlock::default();
        let hist = vec![Some(transfer(0, 1, 1))];
        app.with_chain_database_mut(|db| plugin.update_account_histories_with(db, &block, &hist))
            .unwrap()
            .unwrap();

        app.with_chain_database(|db| {
            let index = db.get_index_type::<AccountHistoryIndex>().unwrap();
            let entries: Vec<_> = index
                .indices()
                .by_seq
                .iter()
                .map(|(_, id)| index.indices().get(*id).unwrap().clone())
                .collect();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].account, AccountId::new(1).unwrap());
            assert_eq!(
                db.get_account_stats_by_owner(AccountId::new(0).unwrap())
                    .total_ops,
                0
            );
        })
        .unwrap();
    }

    #[test]
    fn max_ops_per_account_trims_old_entries() {
        let app = test_app();
        make_account(&app, 0);
        make_account(&app, 1);
        let mut plugin = started_with(
            &app,
            &[
                "prog",
                "--max-ops-per-account",
                "2",
                "--max-ops-per-acc-by-min-blocks",
                "2",
            ],
        );
        let block = SignedBlock::default();
        let hist: Vec<_> = (0..5)
            .map(|index| {
                let mut op = transfer(0, 1, 1);
                // The by_block index is unique over the block position.
                op.trx_in_block = index as u16;
                Some(op)
            })
            .collect();
        app.with_chain_database_mut(|db| plugin.update_account_histories_with(db, &block, &hist))
            .unwrap()
            .unwrap();

        app.with_chain_database(|db| {
            for instance in [0u64, 1] {
                let account = AccountId::new(instance).unwrap();
                let stats = db.get_account_stats_by_owner(account);
                assert_eq!(stats.total_ops, 5);
                // Entries in the latest blocks are capped by the block rule.
                assert_eq!(stats.removed_ops, 3);
            }
            let index = db.get_index_type::<AccountHistoryIndex>().unwrap();
            assert_eq!(index.indices().len(), 4, "two entries per account");
        })
        .unwrap();
    }

    #[test]
    fn exceeded_accounts_are_created_and_removed() {
        let app = test_app();
        let account = make_account(&app, 0);
        let mut plugin = started_with(
            &app,
            &[
                "prog",
                "--max-ops-per-account",
                "2",
                "--max-ops-per-acc-by-min-blocks",
                "5",
            ],
        );
        let stats_id = app
            .with_chain_database_mut(|db| {
                for index in 0..10u16 {
                    let op_id = db
                        .create::<OperationHistoryObject, _>(|h: &mut OperationHistoryObject| {
                            h.block_num = 5;
                            h.trx_in_block = index;
                        })
                        .unwrap();
                    db.create::<AccountHistoryObject, _>(|obj: &mut AccountHistoryObject| {
                        obj.account = account;
                        obj.operation_id = OperationHistoryId::from_object_id(op_id).unwrap();
                        obj.sequence = u64::from(index) + 1;
                    })
                    .unwrap();
                }
                let stats_id = chain_types::impl_ids::AccountStatisticsId::new(0)
                    .unwrap()
                    .to_object_id();
                db.modify::<AccountStatisticsObject, _>(stats_id, |stats| {
                    stats.total_ops = 10;
                    stats.most_recent_op = AccountHistoryId::new(9).unwrap();
                })
                .unwrap();
                stats_id
            })
            .unwrap();

        app.with_chain_database_mut(|db| {
            plugin.remove_old_histories_by_account(db, account, None)
        })
        .unwrap()
        .unwrap();
        app.with_chain_database(|db| {
            let stats = db.get::<AccountStatisticsObject>(stats_id).unwrap();
            assert_eq!(stats.removed_ops, 5);
            let index = db.get_index_type::<AccountHistoryIndex>().unwrap();
            assert_eq!(index.indices().len(), 5);
            let exa = db.get_index_type::<ExceededAccountIndex>().unwrap();
            assert_eq!(exa.indices().len(), 1);
            let entry = exa.indices().by_account.iter().next().unwrap().1;
            assert_eq!(exa.indices().get(*entry).unwrap().block_num, 5);
        })
        .unwrap();

        // Once the removal point reaches the exceeded block, the next pass
        // removes the rest and the record.
        plugin.latest_block_number_to_remove = 5;
        app.with_chain_database_mut(|db| plugin.remove_old_histories(db))
            .unwrap()
            .unwrap();
        app.with_chain_database(|db| {
            let exa = db.get_index_type::<ExceededAccountIndex>().unwrap();
            assert_eq!(exa.indices().len(), 0, "no longer exceeded");
            let index = db.get_index_type::<AccountHistoryIndex>().unwrap();
            assert_eq!(index.indices().len(), 2);
        })
        .unwrap();
    }

    #[test]
    fn partial_operations_skip_unreferenced_history() {
        let app = test_app();
        make_account(&app, 0);
        let mut plugin = started_with(
            &app,
            &[
                "prog",
                "--partial-operations",
                "true",
                "--max-ops-per-account",
                "0",
            ],
        );
        let block = SignedBlock::default();
        let hist = vec![Some(transfer(0, 0, 1)), Some(transfer(0, 0, 1))];
        app.with_chain_database_mut(|db| plugin.update_account_histories_with(db, &block, &hist))
            .unwrap()
            .unwrap();

        app.with_chain_database(|db| {
            let index = db.get_index_type::<OperationHistoryIndex>().unwrap();
            assert_eq!(index.indices().len(), 0, "no operation history is kept");
            // Each skipped operation burned one id.
            assert_eq!(db.get_index(1, 11).unwrap().get_next_id().instance(), 2);
        })
        .unwrap();
    }

    #[test]
    fn unreferenced_operation_history_is_removed() {
        let app = test_app();
        let plugin = started_with(&app, &["prog", "--partial-operations", "true"]);

        let op_id = app
            .with_chain_database_mut(|db| db.create::<OperationHistoryObject, _>(|_| {}).unwrap())
            .unwrap();
        let op = app
            .with_chain_database(|db| db.get::<OperationHistoryObject>(op_id).unwrap().clone())
            .unwrap();
        app.with_chain_database_mut(|db| plugin.check_and_remove_op_history_obj(db, &op))
            .unwrap()
            .unwrap();
        app.with_chain_database(|db| assert!(db.find_object(op_id).is_none()))
            .unwrap();

        // With a reference from an account history entry it stays.
        let op_id = app
            .with_chain_database_mut(|db| db.create::<OperationHistoryObject, _>(|_| {}).unwrap())
            .unwrap();
        let op = app
            .with_chain_database(|db| db.get::<OperationHistoryObject>(op_id).unwrap().clone())
            .unwrap();
        app.with_chain_database_mut(|db| {
            db.create::<AccountHistoryObject, _>(|obj: &mut AccountHistoryObject| {
                obj.operation_id = OperationHistoryId::from_object_id(op_id).unwrap();
            })
            .unwrap();
        })
        .unwrap();
        app.with_chain_database_mut(|db| plugin.check_and_remove_op_history_obj(db, &op))
            .unwrap()
            .unwrap();
        app.with_chain_database(|db| assert!(db.find_object(op_id).is_some()))
            .unwrap();
    }

    #[test]
    fn extended_history_raises_the_limit() {
        let app = test_app();
        make_account(&app, 0);
        make_account(&app, 1);
        make_account(&app, 2);
        app.with_chain_database_mut(|db| {
            db.modify::<AccountObject, _>(
                AccountId::new(0).unwrap().to_object_id(),
                |account| account.registrar = AccountId::new(9).unwrap(),
            )
            .unwrap();
        })
        .unwrap();

        let plugin = started_with(
            &app,
            &[
                "prog",
                "--max-ops-per-account",
                "5",
                "--extended-max-ops-per-account",
                "9",
                "--extended-history-by-account",
                "\"1.2.1\"",
                "--extended-history-by-registrar",
                "\"1.2.9\"",
            ],
        );
        app.with_chain_database(|db| {
            // Registrar 1.2.9 is in the extended list.
            assert_eq!(
                plugin.get_max_ops_to_keep(db, AccountId::new(0).unwrap()).unwrap(),
                9
            );
            // Account 1.2.1 is in the extended account list.
            assert_eq!(
                plugin.get_max_ops_to_keep(db, AccountId::new(1).unwrap()).unwrap(),
                9
            );
            // Account 1.2.2 is neither.
            assert_eq!(
                plugin.get_max_ops_to_keep(db, AccountId::new(2).unwrap()).unwrap(),
                5
            );
        })
        .unwrap();
    }

    #[test]
    fn create_operation_history_copies_the_fields() {
        let app = test_app();
        let _plugin = started(&app);
        let source = transfer(0, 1, 42);
        let (created, stored) = app
            .with_chain_database_mut(|db| {
                let created = AccountHistoryPlugin::create_operation_history(db, &source).unwrap();
                let stored = db.get::<OperationHistoryObject>(created.base.id).unwrap().clone();
                (created, stored)
            })
            .unwrap();
        assert_eq!(created, stored);
        assert_eq!(created.block_num, 42);
        assert_eq!(created.op, source.op);
        assert_eq!(created.base.id, stored.base.id);
    }

    #[test]
    fn on_applied_block_reads_the_database() {
        let app = test_app();
        let mut plugin = started(&app);
        let block = SignedBlock::default();
        plugin.on_applied_block(&block).unwrap();
        assert_eq!(plugin.latest_block_number_to_remove(), 0);
    }
}

