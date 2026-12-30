//! Port of
//! `libraries/plugins/es_objects/include/graphene/es_objects/es_objects.hpp`
//! and `es_objects.cpp`.
//!
//! The plugin subscribes to the database's object notifications and writes the
//! affected objects to Elasticsearch: a bulk request whose header names the
//! index and whose body is the adapted object JSON plus `object_id`,
//! `block_time` and `block_number`. On startup it can copy the whole object
//! database, and on shutdown it flushes the pending bulk lines.
//!
//! The C++ connects `new_objects`, `changed_objects` and `removed_objects`.
//! This crate has no signal type: the database records its notifications, and
//! [`EsObjectsPlugin::process_notifications`] drains them. The methods that the
//! callbacks ran are public, so a caller can also index ids directly.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::account::{AccountBalanceObject, AccountObject};
use chain_core::asset::{AssetBitassetDataObject, AssetObject};
use chain_core::database::Database;
use chain_core::db_notify::Notification;
use chain_core::governance::BudgetRecordObject;
use chain_core::market::LimitOrderObject;
use chain_core::prelude::{Object, ObjectIdType, ObjectType, ToVariant};
use chain_core::proposal::ProposalObject;
use chain_types::config::MAX_NESTED_OBJECTS;
use chain_types::impl_ids::{AccountBalanceKind, AssetBitassetDataKind, BudgetRecordKind};
use fc_base::time::{seconds, TimePoint};
use fc_base::variant::{OutputFormatting, Variant};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use platform_thread::parallel::WorkerPool;
use protocol::types::ids::{AccountKind, AssetKind, LimitOrderKind, ProposalKind};
use protocol::types::object_id::ObjectIdKind;
use util_elasticsearch_client::elasticsearch::{
    create_bulk, EsClient, EsDataAdaptor,
};
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::plugin_options::{ObjectOptions, PluginOptions};

/// `GRAPHENE_NET_MAX_NESTED_OBJECTS` for object variant conversions.
const NET_MAX_NESTED_OBJECTS: u32 = MAX_NESTED_OBJECTS as u32;

/// `action_type` of the object notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionType {
    /// `new_objects`.
    Insertion,
    /// `changed_objects`.
    Update,
    /// `removed_objects`.
    Deletion,
}

/// One indexed object family, keyed by its object space/type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    /// `1.2.x`, `account_object`.
    Account,
    /// `2.5.x`, `account_balance_object`.
    Balance,
    /// `1.3.x`, `asset_object`.
    Asset,
    /// `2.4.x`, `asset_bitasset_data_object`.
    Bitasset,
    /// `1.7.x`, `limit_order_object`.
    LimitOrder,
    /// `1.10.x`, `proposal_object`.
    Proposal,
    /// `2.13.x`, `budget_record_object`.
    Budget,
}

impl ObjectKind {
    /// The kind for a packed space/type, as the C++ map lookup.
    pub fn from_space_type(space_type: u16) -> Option<ObjectKind> {
        match space_type {
            t if t == AccountKind::space_type() => Some(ObjectKind::Account),
            t if t == AccountBalanceKind::space_type() => Some(ObjectKind::Balance),
            t if t == AssetKind::space_type() => Some(ObjectKind::Asset),
            t if t == AssetBitassetDataKind::space_type() => Some(ObjectKind::Bitasset),
            t if t == LimitOrderKind::space_type() => Some(ObjectKind::LimitOrder),
            t if t == ProposalKind::space_type() => Some(ObjectKind::Proposal),
            t if t == BudgetRecordKind::space_type() => Some(ObjectKind::Budget),
            _ => None,
        }
    }

    /// The option of this object family.
    pub fn options(self, options: &PluginOptions) -> &ObjectOptions {
        match self {
            ObjectKind::Account => &options.accounts,
            ObjectKind::Balance => &options.balances,
            ObjectKind::Asset => &options.assets,
            ObjectKind::Bitasset => &options.asset_bitasset,
            ObjectKind::LimitOrder => &options.limit_orders,
            ObjectKind::Proposal => &options.proposals,
            ObjectKind::Budget => &options.budget,
        }
    }
}

type BulkCompletion = (Result<bool, String>, Vec<String>, usize);

struct PendingBulk {
    lines: Vec<String>,
    approximate_size: usize,
}

/// `detail::es_objects_plugin_impl`: the indexing state.
pub struct EsObjectsPluginImpl {
    /// The parsed options.
    pub options: PluginOptions,
    /// `limit_documents`: the bulk size of the current mode.
    pub limit_documents: u32,
    /// Documents sent in the current sync batch.
    pub docs_sent_batch: u64,
    /// Documents sent since the plugin started.
    pub docs_sent_total: u64,
    /// The Elasticsearch client, set by `init_program_options`.
    pub es: Option<EsClient>,
    /// Pending bulk lines: an index/delete header and its document.
    pub bulk_lines: Vec<String>,
    /// The approximate byte size of `bulk_lines`.
    pub approximate_bulk_size: usize,
    /// The head block number of the block being indexed.
    pub block_number: u32,
    /// The head block time of the block being indexed.
    pub block_time: fc_base::time::TimePointSec,
    /// Whether Elasticsearch is version 7 or above.
    pub is_es_version_7_or_above: bool,
    /// Next document count at which to log (the C++ static).
    pub next_log_count: u64,
    /// Next time at which to log (the C++ static).
    pub next_log_time: TimePoint,
    /// The application's `io-threads` pool, when configured.
    io_pool: Option<Arc<WorkerPool>>,
    /// The one bulk request currently running on a worker.
    bulk_in_flight: Option<mpsc::Receiver<BulkCompletion>>,
    /// Bulk batches queued behind the in-flight request, in order.
    queued_bulks: VecDeque<PendingBulk>,
}

impl Default for EsObjectsPluginImpl {
    fn default() -> Self {
        let options = PluginOptions::default();
        EsObjectsPluginImpl {
            limit_documents: options.bulk_replay,
            options,
            docs_sent_batch: 0,
            docs_sent_total: 0,
            es: None,
            bulk_lines: Vec::new(),
            approximate_bulk_size: 0,
            block_number: 0,
            block_time: fc_base::time::TimePointSec::default(),
            is_es_version_7_or_above: true,
            next_log_count: 20_000,
            next_log_time: TimePoint::now() + seconds(3_600),
            io_pool: None,
            bulk_in_flight: None,
            queued_bulks: VecDeque::new(),
        }
    }
}

impl EsObjectsPluginImpl {
    /// An implementation with the C++ defaults.
    pub fn new() -> Self {
        Self::default()
    }

    fn es(&self) -> Result<&EsClient, PluginError> {
        self.es
            .as_ref()
            .ok_or_else(|| PluginError::assert("the Elasticsearch client is not initialized"))
    }

    fn index_error(error: chain_core::prelude::IndexError) -> PluginError {
        PluginError::assert(format!("{error}"))
    }

    /// `prepareTemplate(object, opt)`: append the bulk header and document of
    /// one object.
    pub fn prepare_template<T: Object + ToVariant>(
        &mut self,
        object: &T,
        opt: &ObjectOptions,
    ) -> Result<(), PluginError> {
        let mut bulk_header = MutableVariantObject::new();
        bulk_header.set(
            "_index",
            Variant::String(format!("{}{}", self.options.index_prefix, opt.index_name)),
        );
        if !self.is_es_version_7_or_above {
            bulk_header.set("_type", Variant::String("_doc".to_string()));
        }
        if !opt.store_updates {
            bulk_header.set("_id", Variant::String(object.id().to_string()));
        }

        let object_variant = object.to_variant(NET_MAX_NESTED_OBJECTS)?;
        let adapted = EsDataAdaptor::adapt(
            object_variant.get_object()?,
            self.options.max_mapping_depth,
        )
        .map_err(|error| PluginError::assert(format!("{error}")))?;
        let mut document = MutableVariantObject::from(adapted.get_object()?);
        document.set("object_id", Variant::String(object.id().to_string()));
        document.set("block_time", self.block_time.to_variant(NET_MAX_NESTED_OBJECTS)?);
        document.set("block_number", Variant::Uint64(self.block_number as u64));

        let data = json::to_string_with(
            &document.as_variant(),
            OutputFormatting::LegacyGenerator,
            NET_MAX_NESTED_OBJECTS,
        )?;
        let prepared = create_bulk(&bulk_header, data)
            .map_err(|error| PluginError::assert(format!("{error}")))?;
        self.bulk_lines.extend(prepared);
        self.approximate_bulk_size += self.bulk_lines.last().map(String::len).unwrap_or(0);
        self.send_bulk_if_ready(false)
    }

    /// `send_bulk_if_ready(force)`: send the pending lines when forced, when
    /// the count limit is reached, or when the request is large enough.
    pub fn send_bulk_if_ready(&mut self, force: bool) -> Result<(), PluginError> {
        if self.bulk_lines.is_empty() {
            return Ok(());
        }
        if !force
            && self.bulk_lines.len() < self.limit_documents as usize
            && self.approximate_bulk_size < EsClient::REQUEST_SIZE_THRESHOLD
        {
            return Ok(());
        }
        const LOG_COUNT_THRESHOLD: u64 = 20_000; // lines
        const LOG_TIME_THRESHOLD: i64 = 3_600; // seconds
        self.docs_sent_batch += self.bulk_lines.len() as u64;
        self.docs_sent_total += self.bulk_lines.len() as u64;
        let log_by_next = self.docs_sent_total >= self.next_log_count
            || TimePoint::now() >= self.next_log_time;
        if log_by_next || self.limit_documents == self.options.bulk_replay || force {
            eprintln!(
                "Sending {} lines of bulk data to ElasticSearch at block {}, this batch {}, total {}, approximate size {}",
                self.bulk_lines.len(),
                self.block_number,
                self.docs_sent_batch,
                self.docs_sent_total,
                self.approximate_bulk_size
            );
            self.next_log_count = self.docs_sent_total + LOG_COUNT_THRESHOLD;
            self.next_log_time = TimePoint::now() + seconds(LOG_TIME_THRESHOLD);
        }
        let client = self.es()?.clone();
        let lines = std::mem::take(&mut self.bulk_lines);
        let approximate_size = self.approximate_bulk_size;
        self.approximate_bulk_size = 0;
        if self.io_pool.is_some() {
            self.queued_bulks.push_back(PendingBulk {
                lines,
                approximate_size,
            });
            self.dispatch_queued_bulk()?;
            self.bulk_lines.reserve(self.limit_documents as usize);
            return Ok(());
        }
        let sent = match client.send_bulk(&lines) {
            Ok(sent) => sent,
            Err(error) => {
                self.bulk_lines = lines;
                self.approximate_bulk_size = approximate_size;
                return Err(PluginError::assert(format!("{error}")));
            }
        };
        if !sent {
            self.bulk_lines = lines;
            self.approximate_bulk_size = approximate_size;
            Self::report_failed_lines(&self.bulk_lines);
            return Err(PluginError::assert(
                "Error populating ES database, we are going to keep trying.",
            ));
        }
        self.bulk_lines.reserve(self.limit_documents as usize);
        Ok(())
    }

    fn report_failed_lines(lines: &[String]) {
        eprintln!(
            "Error sending {} lines of bulk data to ElasticSearch, the first lines are:",
            lines.len()
        );
        for line in lines.iter().take(10) {
            eprintln!("{line}");
        }
    }

    fn dispatch_queued_bulk(&mut self) -> Result<(), PluginError> {
        if self.bulk_in_flight.is_some() {
            return Ok(());
        }
        let Some(batch) = self.queued_bulks.pop_front() else {
            return Ok(());
        };
        let Some(pool) = self.io_pool.clone() else {
            self.queued_bulks.push_front(batch);
            return Ok(());
        };
        let client = self.es()?.clone();
        let (sender, receiver) = mpsc::channel();
        pool.post(move || {
            let result = client.send_bulk(&batch.lines).map_err(|error| error.to_string());
            let _ = sender.send((result, batch.lines, batch.approximate_size));
        });
        self.bulk_in_flight = Some(receiver);
        Ok(())
    }

    /// Drain one completed asynchronous bulk request, if any.
    pub fn drain_bulk_completions(&mut self) -> Result<(), PluginError> {
        let Some(receiver) = self.bulk_in_flight.as_ref() else {
            return Ok(());
        };
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => Ok(()),
            Err(TryRecvError::Disconnected) => {
                self.bulk_in_flight = None;
                Err(PluginError::assert("Elasticsearch bulk worker stopped"))
            }
            Ok((result, lines, approximate_size)) => {
                self.bulk_in_flight = None;
                match result {
                    Ok(true) => self.dispatch_queued_bulk(),
                    Ok(false) => {
                        Self::report_failed_lines(&lines);
                        self.queued_bulks.push_front(PendingBulk {
                            lines,
                            approximate_size,
                        });
                        Err(PluginError::assert(
                            "Error populating ES database, we are going to keep trying.",
                        ))
                    }
                    Err(error) => {
                        self.queued_bulks.push_front(PendingBulk {
                            lines,
                            approximate_size,
                        });
                        Err(PluginError::assert(format!(
                            "Error populating ES database, we are going to keep trying: {error}"
                        )))
                    }
                }
            }
        }
    }

    /// Wait for the in-flight batch and every queued batch during shutdown.
    pub fn finish_pending_bulks(&mut self) -> Result<(), PluginError> {
        let mut first_error: Option<PluginError> = None;
        loop {
            if let Some(receiver) = self.bulk_in_flight.take() {
                match receiver.recv() {
                    Ok((Ok(true), _, _)) => {}
                    Ok((Ok(false), lines, approximate_size)) => {
                        self.queued_bulks.push_front(PendingBulk {
                            lines,
                            approximate_size,
                        });
                        if first_error.is_none() {
                            first_error = Some(PluginError::assert(
                                "Error populating ES database, we are going to keep trying.",
                            ));
                        }
                        break;
                    }
                    Ok((Err(error), lines, approximate_size)) => {
                        self.queued_bulks.push_front(PendingBulk {
                            lines,
                            approximate_size,
                        });
                        if first_error.is_none() {
                            first_error = Some(PluginError::assert(format!(
                                "Error populating ES database, we are going to keep trying: {error}"
                            )));
                        }
                        break;
                    }
                    Err(_) => {
                        if first_error.is_none() {
                            first_error = Some(PluginError::assert(
                                "Elasticsearch bulk worker stopped",
                            ));
                        }
                        break;
                    }
                }
            }
            if self.queued_bulks.is_empty() {
                break;
            }
            if let Err(error) = self.dispatch_queued_bulk() {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                break;
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// `delete_from_database(id, opt)`: append a bulk delete line.
    pub fn delete_from_database(
        &mut self,
        id: ObjectIdType,
        opt: &ObjectOptions,
    ) -> Result<(), PluginError> {
        if opt.no_delete {
            return Ok(());
        }
        let mut delete_line = MutableVariantObject::new();
        delete_line.set("_id", Variant::String(id.to_string()));
        delete_line.set(
            "_index",
            Variant::String(format!("{}{}", self.options.index_prefix, opt.index_name)),
        );
        if !self.is_es_version_7_or_above {
            delete_line.set("_type", Variant::String("_doc".to_string()));
        }
        let mut final_delete_line = MutableVariantObject::new();
        final_delete_line.set("delete", delete_line.as_variant());
        self.bulk_lines
            .push(json::to_string(&final_delete_line.as_variant())?);
        self.approximate_bulk_size += self.bulk_lines.last().map(String::len).unwrap_or(0);
        self.send_bulk_if_ready(false)
    }

    /// `delete_all_from_database(opt)`: empty one index, keeping its mapping.
    pub fn delete_all_from_database(&self, opt: &ObjectOptions) -> Result<(), PluginError> {
        self.es()?.query(
            &format!(
                "{}{}/_delete_by_query",
                self.options.index_prefix, opt.index_name
            ),
            r#"{"query":{"match_all":{}}}"#,
        );
        Ok(())
    }

    /// `index_database(ids, action)`: index the ids of one notification.
    pub fn index_database(
        &mut self,
        db: &Database,
        ids: &[ObjectIdType],
        action: ActionType,
    ) -> Result<(), PluginError> {
        self.block_number = db.head_block_num();
        if self.block_number <= self.options.start_es_after_block {
            return Ok(());
        }
        self.block_time = db.head_block_time().into();

        // Check whether we are in replay or in sync, and size the bulk
        // accordingly.
        let age = TimePoint::now() - self.block_time.to_time_point();
        if age < seconds(30) {
            self.limit_documents = self.options.bulk_sync;
        } else {
            self.limit_documents = self.options.bulk_replay;
        }
        self.bulk_lines.reserve(self.limit_documents as usize);

        for id in ids {
            let Some(kind) = ObjectKind::from_space_type(id.space_type()) else {
                continue;
            };
            let opt = kind.options(&self.options).clone();
            if !opt.enabled {
                continue;
            }
            if action == ActionType::Deletion {
                self.delete_from_database(*id, &opt)?;
            } else {
                match kind {
                    ObjectKind::Account => {
                        let object = db.get::<AccountObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::Balance => {
                        let object =
                            db.get::<AccountBalanceObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::Asset => {
                        let object = db.get::<AssetObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::Bitasset => {
                        let object =
                            db.get::<AssetBitassetDataObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::LimitOrder => {
                        let object =
                            db.get::<LimitOrderObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::Proposal => {
                        let object = db.get::<ProposalObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                    ObjectKind::Budget => {
                        let object =
                            db.get::<BudgetRecordObject>(*id).map_err(Self::index_error)?;
                        self.prepare_template(object, &opt)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Load one object family into Elasticsearch (`data_loader::load`).
    fn load<T: Object + ObjectType + ToVariant>(
        &mut self,
        db: &Database,
        kind: ObjectKind,
        force_delete: bool,
    ) -> Result<(), PluginError> {
        let opt = kind.options(&self.options).clone();
        if !opt.enabled {
            return Ok(());
        }
        // If no_delete or store_updates is true, do not delete.
        if force_delete || !(opt.no_delete || opt.store_updates) {
            eprintln!(
                "Deleting all data in index {}{}",
                self.options.index_prefix, opt.index_name
            );
            self.delete_all_from_database(&opt)?;
        }
        eprintln!(
            "Loading data into index {}{}",
            self.options.index_prefix, opt.index_name
        );
        let index = db
            .get_index(T::object_space_id(), T::object_type_id())
            .map_err(Self::index_error)?;
        let mut first_error: Option<PluginError> = None;
        {
            let me: &mut EsObjectsPluginImpl = self;
            let opt_ref = &opt;
            index.inspect_all_objects(&mut |object| {
                if first_error.is_some() {
                    return;
                }
                if let Some(concrete) = object.as_any().downcast_ref::<T>() {
                    if let Err(error) = me.prepare_template(concrete, opt_ref) {
                        first_error = Some(error);
                    }
                }
            });
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        self.send_bulk_if_ready(true)?;
        self.docs_sent_batch = 0;
        Ok(())
    }

    /// `sync_db(delete_before_load)`: copy the whole object database.
    pub fn sync_db(&mut self, db: &Database, delete_before_load: bool) -> Result<(), PluginError> {
        eprintln!("elasticsearch OBJECTS: loading data from the object database (chain state)");
        self.block_number = db.head_block_num();
        self.block_time = db.head_block_time().into();

        self.load::<AccountObject>(db, ObjectKind::Account, delete_before_load)?;
        self.load::<AssetObject>(db, ObjectKind::Asset, delete_before_load)?;
        self.load::<AssetBitassetDataObject>(db, ObjectKind::Bitasset, delete_before_load)?;
        self.load::<AccountBalanceObject>(db, ObjectKind::Balance, delete_before_load)?;
        self.load::<ProposalObject>(db, ObjectKind::Proposal, delete_before_load)?;
        self.load::<LimitOrderObject>(db, ObjectKind::LimitOrder, delete_before_load)?;
        self.load::<BudgetRecordObject>(db, ObjectKind::Budget, delete_before_load)?;

        eprintln!(
            "elasticsearch OBJECTS: done loading data from the object database (chain state)"
        );
        Ok(())
    }

    /// Drain the database's recorded object notifications.
    pub fn process_notifications(&mut self, db: &mut Database) -> Result<(), PluginError> {
        let notifications = db.take_notifications();
        self.process_notification_slice(db, &notifications)
    }

    /// Process an already-drained notification slice.
    pub fn process_notification_slice(
        &mut self,
        db: &Database,
        notifications: &[Notification],
    ) -> Result<(), PluginError> {
        for notification in notifications {
            match notification {
                Notification::NewObjects(ids, _) => {
                    self.index_database(db, ids, ActionType::Insertion)?;
                }
                Notification::ChangedObjects(ids, _) => {
                    self.index_database(db, ids, ActionType::Update)?;
                }
                Notification::RemovedObjects(ids, _) => {
                    self.index_database(db, ids, ActionType::Deletion)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `init_program_options(options)`: parse, connect, check the version.
    pub fn init_program_options(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.options.init(options)?;
        self.limit_documents = self.options.bulk_replay;
        let client = EsClient::new(&self.options.elasticsearch_url, &self.options.auth);
        if !client.check_status() {
            return Err(PluginError::assert(format!(
                "ES database is not up in url {}",
                self.options.elasticsearch_url
            )));
        }
        self.is_es_version_7_or_above = client.check_version_7_or_above();
        self.es = Some(client);
        Ok(())
    }
}

/// `es_objects_plugin`.
pub struct EsObjectsPlugin {
    base: Plugin,
    /// The plugin's indexing state.
    pub my: EsObjectsPluginImpl,
}

impl EsObjectsPlugin {
    /// `es_objects_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        EsObjectsPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            my: EsObjectsPluginImpl::new(),
        }
    }
}

impl AbstractPlugin for EsObjectsPlugin {
    fn plugin_name(&self) -> String {
        "es_objects".to_string()
    }

    fn plugin_description(&self) -> String {
        "Stores blockchain objects in ES database. Experimental.".to_string()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let cli = OptionsDescription::default()
            .add_option(
                OptionSpec::value("es-objects-elasticsearch-url")
                    .describe("Elasticsearch node url(http://localhost:9200/)"),
            )
            .add_option(
                OptionSpec::value("es-objects-auth")
                    .describe("Basic auth username:password('')"),
            )
            .add_option(
                OptionSpec::value("es-objects-bulk-replay")
                    .describe("Number of bulk documents to index on replay(10000)"),
            )
            .add_option(
                OptionSpec::value("es-objects-bulk-sync").describe(
                    "Number of bulk documents to index on a synchronized chain(100)",
                ),
            )
            .add_option(
                OptionSpec::value("es-objects-proposals")
                    .describe("Store proposal objects (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-proposals-store-updates")
                    .describe("Store all updates to the proposal objects (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-proposals-no-delete").describe(
                    "Do not delete a proposal from ES even if it is deleted from chain state. \
                     It is implicitly true and can not be set to false if \
                     es-objects-proposals-store-updates is true. (true)",
                ),
            )
            .add_option(
                OptionSpec::value("es-objects-accounts").describe("Store account objects (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-accounts-store-updates")
                    .describe("Store all updates to the account objects (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-assets").describe("Store asset objects (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-assets-store-updates")
                    .describe("Store all updates to the asset objects (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-balances")
                    .describe("Store account balances (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-balances-store-updates")
                    .describe("Store all updates to the account balances (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-limit-orders")
                    .describe("Store limit order objects (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-limit-orders-store-updates")
                    .describe("Store all updates to the limit orders (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-limit-orders-no-delete").describe(
                    "Do not delete a limit order object from ES even if it is deleted from chain \
                     state. It is implicitly true and can not be set to false if \
                     es-objects-limit-orders-store-updates is true. (false)",
                ),
            )
            .add_option(
                OptionSpec::value("es-objects-asset-bitasset")
                    .describe("Store bitasset data, including price feeds (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-asset-bitasset-store-updates")
                    .describe("Store all updates to the bitasset data (false)"),
            )
            .add_option(
                OptionSpec::value("es-objects-budget-records").describe("Store budget records (true)"),
            )
            .add_option(
                OptionSpec::value("es-objects-index-prefix")
                    .describe("Add a prefix to the index(objects-)"),
            )
            .add_option(
                OptionSpec::value("es-objects-max-mapping-depth").describe(
                    "Can not exceed the maximum index mapping depth (index.mapping.depth.limit) \
                     setting in ES, and need to be even smaller to not trigger the \
                     index.mapping.total_fields.limit error (10)",
                ),
            )
            .add_option(
                OptionSpec::value("es-objects-keep-only-current").describe(
                    "Deprecated. Please use the store-updates or no-delete options. Keep only \
                     current state of the objects(true)",
                ),
            )
            .add_option(
                OptionSpec::value("es-objects-start-es-after-block")
                    .describe("Start doing ES job after block(0)"),
            )
            .add_option(
                OptionSpec::value("es-objects-sync-db-on-startup").describe(
                    "Copy all applicable objects from the object database (chain state) to ES on \
                     program startup (false)",
                ),
            );
        for option in cli.options() {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option.clone());
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.my.init_program_options(options)?;
        self.my.io_pool = self.base.app().io_pool();
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        let my = &mut self.my;
        self.base.database(|db| {
            if db.head_block_num() == 0 {
                my.sync_db(db, true)
            } else if my.options.sync_db_on_startup {
                my.sync_db(db, false)
            } else {
                Ok(())
            }
        })?
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        // Flush, then wait for any asynchronous batches to complete.
        self.my.send_bulk_if_ready(true)?;
        self.my.finish_pending_bulks()
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database(|db| self.my.process_notification_slice(db, notifications))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))?
    }

    fn on_tick(&mut self) -> Result<(), PluginError> {
        self.my.drain_bulk_completions()
    }

    fn plugin_dependencies(&self) -> &'static [&'static str] {
        &[]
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

    use std::io::Write;
    use std::thread;

    use app_core::config_util::OptionsMap;
    use chain_core::global::DynamicGlobalPropertyObject;
    use platform_net::http::{Connection, Request};
    use platform_net::ip::Endpoint;
    use platform_net::tcp_socket::TcpServer;
    use util_misc::program_options::parse_command_line;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "plugin-es-objects-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn loopback(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    fn reply(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// Serve one connection per reply, returning the port and the requests.
    fn serve(replies: Vec<String>) -> (u16, thread::JoinHandle<Vec<Request>>) {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut connection = Connection::new();
                server.accept(connection.get_socket()).unwrap();
                requests.push(connection.read_request().unwrap());
                connection
                    .get_socket()
                    .write_all(reply.as_bytes())
                    .unwrap();
                connection.get_socket().flush().unwrap();
            }
            requests
        });
        (port, handle)
    }

    fn option_description(plugin: &EsObjectsPlugin) -> OptionsDescription {
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        cli
    }

    #[test]
    fn option_registration_matches_the_cpp() {
        let app = Application::new();
        let plugin = EsObjectsPlugin::new(&app);
        let cli = option_description(&plugin);
        let names: Vec<&str> = cli.options().iter().map(|option| option.name()).collect();
        for expected in [
            "es-objects-elasticsearch-url",
            "es-objects-auth",
            "es-objects-bulk-replay",
            "es-objects-bulk-sync",
            "es-objects-proposals",
            "es-objects-proposals-store-updates",
            "es-objects-proposals-no-delete",
            "es-objects-accounts",
            "es-objects-accounts-store-updates",
            "es-objects-assets",
            "es-objects-assets-store-updates",
            "es-objects-balances",
            "es-objects-balances-store-updates",
            "es-objects-limit-orders",
            "es-objects-limit-orders-store-updates",
            "es-objects-limit-orders-no-delete",
            "es-objects-asset-bitasset",
            "es-objects-asset-bitasset-store-updates",
            "es-objects-budget-records",
            "es-objects-index-prefix",
            "es-objects-max-mapping-depth",
            "es-objects-keep-only-current",
            "es-objects-start-es-after-block",
            "es-objects-sync-db-on-startup",
        ] {
            assert!(names.contains(&expected), "{expected} should be registered");
        }
    }

    fn asset_object() -> AssetObject {
        AssetObject {
            symbol: "USD".to_string(),
            precision: 4,
            ..AssetObject::default()
        }
    }

    #[test]
    fn an_indexed_document_has_the_cpp_shape() {
        let mut my = EsObjectsPluginImpl::new();
        my.block_number = 42;
        my.block_time = fc_base::time::TimePointSec::new(1_600_000_000);
        let opt = ObjectOptions::new(true, false, true, "asset");
        my.prepare_template(&asset_object(), &opt).unwrap();

        // One bulk pair: the index header and the document.
        assert_eq!(my.bulk_lines.len(), 2);
        let header = json::from_string(&my.bulk_lines[0]).unwrap();
        let index = header.index_key("index").unwrap();
        assert_eq!(
            index.index_key("_index").unwrap().as_string().unwrap(),
            "objects-asset"
        );
        assert_eq!(index.index_key("_id").unwrap().as_string().unwrap(), "1.3.0");
        assert!(index.index_key("_type").is_err()); // ES 7: no type

        let document = json::from_string(&my.bulk_lines[1]).unwrap();
        assert_eq!(document.index_key("symbol").unwrap().as_string().unwrap(), "USD");
        assert_eq!(document.index_key("object_id").unwrap().as_string().unwrap(), "1.3.0");
        assert_eq!(document.index_key("block_number").unwrap().as_uint64().unwrap(), 42);
        assert_eq!(
            document.index_key("block_time").unwrap().as_string().unwrap(),
            fc_base::time::TimePointSec::new(1_600_000_000).to_iso_string()
        );
    }

    #[test]
    fn store_updates_omits_the_id_and_es6_keeps_the_type() {
        let mut my = EsObjectsPluginImpl::new();
        my.is_es_version_7_or_above = false;
        let opt = ObjectOptions::new(true, true, true, "asset");
        my.prepare_template(&asset_object(), &opt).unwrap();
        let header = json::from_string(&my.bulk_lines[0]).unwrap();
        let index = header.index_key("index").unwrap();
        assert!(index.index_key("_id").is_err());
        assert_eq!(index.index_key("_type").unwrap().as_string().unwrap(), "_doc");
    }

    #[test]
    fn a_delete_line_matches_the_cpp() {
        let mut my = EsObjectsPluginImpl::new();
        my.options.index_prefix = "objects-".to_string();
        let opt = ObjectOptions::new(true, false, false, "limitorder");
        my.delete_from_database(ObjectIdType::new(1, 7, 3).unwrap(), &opt)
            .unwrap();
        let line = json::from_string(&my.bulk_lines[0]).unwrap();
        let delete = line.index_key("delete").unwrap();
        assert_eq!(delete.index_key("_id").unwrap().as_string().unwrap(), "1.7.3");
        assert_eq!(
            delete.index_key("_index").unwrap().as_string().unwrap(),
            "objects-limitorder"
        );

        // no_delete suppresses the line.
        let opt = ObjectOptions::new(true, false, true, "limitorder");
        my.delete_from_database(ObjectIdType::new(1, 7, 4).unwrap(), &opt)
            .unwrap();
        assert_eq!(my.bulk_lines.len(), 1);
    }

    #[test]
    fn send_bulk_if_ready_posts_the_lines() {
        let body = r#"{"took":1,"errors":false,"items":[]}"#;
        let (port, handle) = serve(vec![reply(200, body)]);
        let mut my = EsObjectsPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        my.limit_documents = 1;
        my.bulk_lines = vec![
            r#"{"index":{"_index":"objects-asset"}}"#.to_string(),
            r#"{"symbol":"USD"}"#.to_string(),
        ];
        my.send_bulk_if_ready(false).unwrap();
        assert!(my.bulk_lines.is_empty());
        assert_eq!(my.approximate_bulk_size, 0);
        assert_eq!(my.docs_sent_total, 2);

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/_bulk");
        assert_eq!(
            String::from_utf8_lossy(&requests[0].body).into_owned(),
            "{\"index\":{\"_index\":\"objects-asset\"}}\n{\"symbol\":\"USD\"}\n"
        );
    }

    #[test]
    fn send_bulk_if_ready_offloads_http_and_driver_ticks_continue() {
        let body = r#"{"took":1,"errors":false,"items":[]}"#;
        let (port, handle) = serve(vec![reply(200, body)]);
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

        let mut my = EsObjectsPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        my.io_pool = Some(Arc::clone(&pool));
        my.limit_documents = 1;
        my.bulk_lines = vec![
            r#"{"index":{"_index":"objects-asset"}}"#.to_string(),
            r#"{"symbol":"USD"}"#.to_string(),
        ];

        let started = std::time::Instant::now();
        my.send_bulk_if_ready(false).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(my.bulk_lines.is_empty());
        assert!(my.bulk_in_flight.is_some());
        assert_eq!(my.docs_sent_total, 2);
        let tick_started = std::time::Instant::now();
        my.drain_bulk_completions().unwrap();
        assert!(tick_started.elapsed() < std::time::Duration::from_millis(200));
        assert!(my.bulk_in_flight.is_some());

        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while my.bulk_in_flight.is_some() {
            my.drain_bulk_completions().unwrap();
            assert!(std::time::Instant::now() < deadline, "bulk worker did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(my.queued_bulks.is_empty());

        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/_bulk");
        assert!(String::from_utf8_lossy(&requests[0].body).contains("\"symbol\":\"USD\""));
    }

    #[test]
    fn a_failed_bulk_send_is_a_plugin_error() {
        let (port, handle) = serve(vec![reply(200, r#"{"errors":true}"#)]);
        let mut my = EsObjectsPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        my.bulk_lines = vec!["{}".to_string()];
        let error = my.send_bulk_if_ready(true).unwrap_err();
        assert!(matches!(error, PluginError::Assert(_)));
        // The lines are kept for the next try.
        assert_eq!(my.bulk_lines.len(), 1);
        handle.join().unwrap();
    }

    #[test]
    fn notifications_index_objects() {
        let mut db = Database::new();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.head_block_number = 10;
        })
        .unwrap();
        let session = db.start_undo_session(false);
        let mut created = asset_object();
        created.base.id = ObjectIdType::new(1, 3, 0).unwrap();
        let id = db.insert(Box::new(created)).unwrap();
        db.notify_changed_objects();

        let mut my = EsObjectsPluginImpl::new();
        my.process_notifications(&mut db).unwrap();
        assert_eq!(my.bulk_lines.len(), 2);
        assert!(my.bulk_lines[0].contains("\"objects-asset\""));
        assert!(my.bulk_lines[0].contains(&id.to_string()));

        db.undo_session(session).unwrap();
    }

    #[test]
    fn sync_db_loads_the_object_database() {
        let (port, handle) = serve(vec![reply(200, r#"{"took":1,"errors":false,"items":[]}"#)]);
        let mut db = Database::new();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.head_block_number = 10;
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "USD".to_string())
            .unwrap();

        let mut my = EsObjectsPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        // Everything is kept and nothing is deleted, so no delete-by-query.
        my.sync_db(&db, false).unwrap();
        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/_bulk");
        let body = String::from_utf8_lossy(&requests[0].body).into_owned();
        assert!(body.contains("\"objects-asset\""), "{body}");
        assert!(body.contains("\"symbol\":\"USD\""), "{body}");
    }

    #[test]
    fn lifecycle_initializes_starts_and_flushes() {
        // check_status GET _nodes, get_version GET /.
        let (port, handle) = serve(vec![
            reply(200, "{}"),
            reply(200, r#"{"version":{"number":"7.10.2"}}"#),
        ]);
        let dir = temp_dir("lifecycle");
        let app = Application::new();
        // A database at block 5: startup has nothing to sync, so the only
        // requests are the initialization probes.
        app.set_genesis_loader(Box::new(|db| {
            use chain_core::asset::{AssetDynamicDataObject, AssetObject};
            use chain_core::global::{
                ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
            };
            use chain_core::governance::WitnessScheduleObject;
            db.create::<GlobalPropertyObject, _>(|_| {})?;
            db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
                dynamic.head_block_number = 5;
            })?;
            db.create::<AssetObject, _>(|_| {})?;
            db.create::<AssetDynamicDataObject, _>(|_| {})?;
            db.create::<ChainPropertyObject, _>(|_| {})?;
            db.create::<WitnessScheduleObject, _>(|_| {})?;
            Ok(())
        }));
        app.register_plugin(Box::new(EsObjectsPlugin::new(&app)), true)
            .unwrap();

        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let args: Vec<String> = [
            "witness_node",
            "--es-objects-elasticsearch-url",
            &format!("http://127.0.0.1:{port}/"),
        ]
        .iter()
        .map(|argument| argument.to_string())
        .collect();
        let parsed = parse_command_line(&args, &cli).unwrap();
        let options = OptionsMap::with_command_line(parsed);

        app.initialize(&dir, options).unwrap();
        app.startup().unwrap();
        app.shutdown().unwrap();

        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/_nodes");
        assert_eq!(requests[1].path, "/");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreachable_elasticsearch_fails_initialization() {
        let app = Application::new();
        let mut plugin = EsObjectsPlugin::new(&app);
        // A port with no listener.
        let port = {
            let mut server = TcpServer::new();
            server.listen_endpoint(loopback(0)).unwrap();
            server.get_port().unwrap()
        };
        let cli = option_description(&plugin);
        let args: Vec<String> = [
            "witness_node",
            "--es-objects-elasticsearch-url",
            &format!("http://127.0.0.1:{port}/"),
        ]
        .iter()
        .map(|argument| argument.to_string())
        .collect();
        let parsed = parse_command_line(&args, &cli).unwrap();
        let options = OptionsMap::with_command_line(parsed);
        let error = plugin.plugin_initialize(&options).unwrap_err();
        assert!(matches!(error, PluginError::Assert(_)));
    }
}
