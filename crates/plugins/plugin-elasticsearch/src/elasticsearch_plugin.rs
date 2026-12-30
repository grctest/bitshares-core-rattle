//! Port of
//! `libraries/plugins/elasticsearch/include/graphene/elasticsearch/elasticsearch_plugin.hpp`
//! and `elasticsearch_plugin.cpp`.
//!
//! The plugin indexes the operation history of every applied block into
//! Elasticsearch under one index per month (`<prefix>YYYY-MM`) and answers
//! the history queries from it. [`ElasticsearchPluginImpl`] holds the state
//! and the indexing algorithm; [`ElasticsearchPlugin`] is the
//! `graphene::app::plugin` implementation.
//!
//! The C++ connects the database's `applied_block` signal at group 0. This
//! crate has no signal type: the database records its notifications, and
//! [`ElasticsearchPluginImpl::process_notifications`] drains them. The
//! indexing step itself, [`ElasticsearchPluginImpl::update_account_histories`],
//! is public so a caller with a block in hand can run it directly.
//!
//! The C++ keeps a `primary_index<operation_history_index>*`; the Rust port
//! looks the index up by type instead, since a stable pointer into the object
//! database cannot be stored.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::account::AccountStatisticsObject;
use chain_core::asset::AssetObject;
use chain_core::database::Database;
use chain_core::db_notify::Notification;
use chain_core::history::{
    AccountHistoryIndex, AccountHistoryObject, OperationHistoryIndex, OperationHistoryObject,
};
use chain_types::impl_ids::AccountHistoryId;
use chain_core::prelude::{FlatSet, Index, Object, ToVariant};
use chain_types::config::MAX_NESTED_OBJECTS;
use fc_base::time::{seconds, TimePoint, TimePointSec};
use fc_base::variant::{FromVariant, OutputFormatting, Variant};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use platform_thread::parallel::WorkerPool;
use protocol::asset::asset::Asset;
use protocol::auth::authority::Authority;
use protocol::core::base::OperationResult;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId, OperationHistoryId};
use protocol::types::object_id::ObjectIdType;
use util_elasticsearch_client::elasticsearch::{create_bulk, EsClient, EsDataAdaptor};
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::history_structs::{BlockStruct, BulkStruct, OperationHistoryStruct, VisitorStruct};
use crate::plugin_options::{ElasticsearchOptions, Mode};

/// `GRAPHENE_MAX_NESTED_OBJECTS`: the depth limit for variant conversions.
pub const MAX_DEPTH: u32 = MAX_NESTED_OBJECTS as u32;

/// `HARDFORK_CORE_265_TIME` (`CORE_265.hf`): account-create impacted accounts.
pub const HARDFORK_CORE_265_TIME: u32 = 1_641_909_720;

/// `generateIndexName(block_date, index_prefix)`: `<prefix>YYYY-MM`.
///
/// The C++ splits the ISO string on `-` and takes the year and month; a
/// malformed date is an error here instead of out-of-range access.
pub fn generate_index_name(
    block_date: TimePointSec,
    index_prefix: &str,
) -> Result<String, PluginError> {
    let block_date_string = block_date.to_iso_string();
    let parts: Vec<&str> = block_date_string.split('-').collect();
    if parts.len() < 2 {
        return Err(PluginError::assert(format!(
            "unable to build an index name from '{block_date_string}'"
        )));
    }
    Ok(format!("{}{}-{}", index_prefix, parts[0], parts[1]))
}

type BulkCompletion = (Result<bool, String>, Vec<String>, usize);

struct PendingBulk {
    lines: Vec<String>,
    approximate_size: usize,
}

/// The plugin's indexing state, `detail::elasticsearch_plugin_impl`.
pub struct ElasticsearchPluginImpl {
    /// The parsed options.
    pub options: ElasticsearchOptions,
    /// `limit_documents`: the bulk size of the current mode.
    pub limit_documents: u32,
    /// The Elasticsearch client, set by `init_program_options`.
    pub es: Option<EsClient>,
    /// Pending bulk lines.
    pub bulk_lines: Vec<String>,
    /// The approximate byte size of `bulk_lines`.
    pub approximate_bulk_size: usize,
    /// The document being assembled.
    pub bulk_line_struct: BulkStruct,
    /// The index of the current block's month.
    pub index_name: String,
    /// Whether blocks are arriving near real time.
    pub is_sync: bool,
    /// Whether Elasticsearch is version 7 or above.
    pub is_es_version_7_or_above: bool,
    /// The application's `io-threads` pool, when configured.
    io_pool: Option<Arc<WorkerPool>>,
    /// The one bulk request currently running on a worker.
    bulk_in_flight: Option<mpsc::Receiver<BulkCompletion>>,
    /// Bulk batches queued behind the in-flight request, in order.
    queued_bulks: VecDeque<PendingBulk>,
}

impl Default for ElasticsearchPluginImpl {
    fn default() -> Self {
        ElasticsearchPluginImpl {
            limit_documents: ElasticsearchOptions::default().bulk_replay,
            options: ElasticsearchOptions::default(),
            es: None,
            bulk_lines: Vec::new(),
            approximate_bulk_size: 0,
            bulk_line_struct: BulkStruct::default(),
            index_name: String::new(),
            is_sync: false,
            is_es_version_7_or_above: true,
            io_pool: None,
            bulk_in_flight: None,
            queued_bulks: VecDeque::new(),
        }
    }
}

impl ElasticsearchPluginImpl {
    /// An implementation with the C++ defaults.
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn es(&self) -> Result<&EsClient, PluginError> {
        self.es
            .as_ref()
            .ok_or_else(|| PluginError::assert("the Elasticsearch client is not initialized"))
    }

    fn index_error(error: chain_core::prelude::IndexError) -> PluginError {
        PluginError::assert(format!("{error}"))
    }

    fn es_error(error: util_elasticsearch_client::elasticsearch::Error) -> PluginError {
        PluginError::assert(format!("{error}"))
    }

    /// `checkState(block_time)`: choose the sync or replay bulk size.
    pub fn check_state(&mut self, block_time: TimePointSec) {
        if (TimePoint::now() - block_time) < seconds(30) {
            self.limit_documents = self.options.bulk_sync;
            self.is_sync = true;
        } else {
            self.limit_documents = self.options.bulk_replay;
            self.is_sync = false;
        }
        self.bulk_lines.reserve(self.limit_documents as usize);
    }

    /// `skip_oho_id()`: roll the current operation history id back on undo,
    /// or consume it.
    fn skip_oho_id(
        &mut self,
        db: &mut Database,
        is_first: &mut bool,
    ) -> Result<(), PluginError> {
        if *is_first && db.undo_db.enabled() {
            // This ensures that the current id is rolled back on undo.
            let created = db
                .create::<OperationHistoryObject, _>(|_| {})
                .map_err(Self::index_error)?;
            db.remove(created).map_err(Self::index_error)?;
            *is_first = false;
        } else {
            db.get_index_type_mut::<OperationHistoryIndex>()
                .map_err(Self::index_error)?
                .use_next_id();
        }
        Ok(())
    }

    /// `update_account_histories(block)`: index one applied block.
    pub fn update_account_histories(
        &mut self,
        db: &mut Database,
        block: &SignedBlock,
    ) -> Result<(), PluginError> {
        let block_time: TimePointSec = block.header.header.timestamp.into();
        self.check_state(block_time);
        self.index_name = generate_index_name(block_time, &self.options.index_prefix)?;

        let applied = db.get_applied_operations_for_signal().to_vec();
        let mut is_first = true;
        for applied_op in applied {
            let Some(source) = applied_op else {
                self.skip_oho_id(db, &mut is_first)?;
                continue;
            };
            is_first = false;

            let oho_id = db
                .create::<OperationHistoryObject, _>(|history| {
                    history.op = source.op.clone();
                    history.result = source.result.clone();
                    history.block_num = source.block_num;
                    history.trx_in_block = source.trx_in_block;
                    history.op_in_trx = source.op_in_trx;
                    history.virtual_op = source.virtual_op;
                    history.is_virtual = source.is_virtual;
                    history.block_time = source.block_time;
                })
                .map_err(Self::index_error)?;
            let oho = db
                .get::<OperationHistoryObject>(oho_id)
                .map_err(Self::index_error)?
                .clone();

            // Populate what we can before the impacted loop.
            if oho.block_num > self.options.start_es_after_block {
                self.bulk_line_struct.operation_type = oho.op.which() as i64;
                self.bulk_line_struct.operation_id_num = oho_id.instance();
                let mut operation_history =
                    std::mem::take(&mut self.bulk_line_struct.operation_history);
                self.do_operation_history(&oho, &mut operation_history)?;
                self.bulk_line_struct.operation_history = operation_history;
                let mut block_data = std::mem::take(&mut self.bulk_line_struct.block_data);
                self.do_block(oho.trx_in_block, block, &mut block_data)?;
                self.bulk_line_struct.block_data = block_data;
                if self.options.visitor {
                    if let Some(mut visitor) = self.bulk_line_struct.additional_data.take() {
                        self.do_visitor(db, &oho, &mut visitor)?;
                        self.bulk_line_struct.additional_data = Some(visitor);
                    }
                }
            }

            // The set of accounts this operation applies to.
            let mut impacted: FlatSet<AccountId> = FlatSet::new();
            let mut other: Vec<Authority> = Vec::new();
            let ignore_custom_op_reqd_auths =
                chain_core::hardfork::must_ignore_custom_op_reqd_auths(db.head_block_time());
            {
                let mut active = FlatSet::new();
                let mut owner = FlatSet::new();
                protocol::core::operations::operation_get_required_authorities(
                    &oho.op,
                    &mut active,
                    &mut owner,
                    &mut other,
                    ignore_custom_op_reqd_auths,
                );
                for account in active.iter().chain(owner.iter()) {
                    impacted.insert(*account);
                }
            }

            if matches!(oho.op, Operation::AccountCreate(_)) {
                if let OperationResult::ObjectId(id) = &oho.result {
                    impacted.insert(AccountId::from_object_id(*id).map_err(|error| {
                        PluginError::assert(format!("bad account create result: {error}"))
                    })?);
                }
            }

            // https://github.com/bitshares/bitshares-core/issues/265
            if block.header.header.timestamp.sec_since_epoch() >= HARDFORK_CORE_265_TIME
                || !matches!(oho.op, Operation::AccountCreate(_))
            {
                chain_core::db_notify::operation_get_impacted_accounts(
                    &oho.op,
                    &mut impacted,
                    ignore_custom_op_reqd_auths,
                );
            }

            if let OperationResult::Extendable(extension) = &oho.result {
                if let Some(accounts) = &extension.value.impacted_accounts {
                    for account in accounts.iter() {
                        impacted.insert(*account);
                    }
                }
            }

            for authority in &other {
                for (account, _) in authority.account_auths.iter() {
                    impacted.insert(*account);
                }
            }

            for account_id in impacted.iter().copied() {
                self.add_elasticsearch(db, account_id, oho_id, block.header.block_num())?;
            }
        }

        // Send at the end of the block when in sync, for a better real-time
        // client experience.
        if self.is_sync && !self.bulk_lines.is_empty() {
            self.send_bulk(block.header.block_num())?;
        }
        Ok(())
    }

    /// `send_bulk(block_num)`: post the pending lines and clear them.
    ///
    /// With an `io-threads` pool the HTTP request runs on a worker and
    /// completions are drained by [`Self::drain_bulk_completions`]; batches
    /// are serialized so Elasticsearch sees them in order. Without a pool the
    /// request stays synchronous as in the C++.
    pub fn send_bulk(&mut self, block_num: u32) -> Result<(), PluginError> {
        eprintln!(
            "Sending {} lines of bulk data to ElasticSearch at block {}, approximate size {}",
            self.bulk_lines.len(),
            block_num,
            self.approximate_bulk_size
        );
        let client = self.es()?.clone();
        let lines = std::mem::take(&mut self.bulk_lines);
        let approximate_size = self.approximate_bulk_size;
        self.approximate_bulk_size = 0;
        if self.io_pool.is_some() {
            self.queued_bulks.push_back(PendingBulk {
                lines,
                approximate_size,
            });
            if let Err(error) = self.dispatch_queued_bulk() {
                return Err(error);
            }
            self.bulk_lines.reserve(self.limit_documents as usize);
            return Ok(());
        }
        let sent = match client.send_bulk(&lines) {
            Ok(sent) => sent,
            Err(error) => {
                self.bulk_lines = lines;
                self.approximate_bulk_size = approximate_size;
                return Err(Self::es_error(error));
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

    /// Wait for the in-flight batch and every queued batch to finish during
    /// shutdown, preserving request order.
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

    /// `doOperationHistory(oho, os)`: fill the operation history document.
    pub fn do_operation_history(
        &mut self,
        oho: &OperationHistoryObject,
        os: &mut OperationHistoryStruct,
    ) -> Result<(), PluginError> {
        os.trx_in_block = oho.trx_in_block;
        os.op_in_trx = oho.op_in_trx;
        os.virtual_op = oho.virtual_op;
        os.is_virtual = oho.is_virtual;
        os.fee_payer = oho.op.fee_payer();

        if self.options.operation_string {
            os.op = json::to_string(&oho.op.to_variant(MAX_DEPTH)?)?;
        }
        os.operation_result = json::to_string(&oho.result.to_variant(MAX_DEPTH)?)?;

        if self.options.operation_object {
            const CURRENT_DEPTH: u16 = 2;
            let depth = self.options.max_mapping_depth.saturating_sub(CURRENT_DEPTH);

            // The operation body of the static variant.
            let op_variant = oho.op.to_variant(MAX_DEPTH)?;
            let op_body = op_variant
                .get_array()?
                .get(1)
                .ok_or_else(|| PluginError::assert("operation variant has no body"))?
                .get_object()?;
            os.op_object = EsDataAdaptor::adapt(op_body, depth).map_err(Self::es_error)?;

            // The result array of the static variant.
            let result_variant = oho.result.to_variant(MAX_DEPTH)?;
            os.operation_result_object =
                EsDataAdaptor::adapt_static_variant(result_variant.get_array()?, depth)
                    .map_err(Self::es_error)?;
        }
        Ok(())
    }

    /// `doBlock(trx_in_block, b, bs)`.
    pub fn do_block(
        &self,
        trx_in_block: u16,
        block: &SignedBlock,
        bs: &mut BlockStruct,
    ) -> Result<(), PluginError> {
        let mut trx_id = String::new();
        if (trx_in_block as usize) < block.transactions.len() {
            trx_id = block.transactions[trx_in_block as usize]
                .precomputable
                .id()
                .map_err(|error| PluginError::assert(format!("{error}")))?
                .to_string();
        }
        bs.block_num = block.header.block_num();
        bs.block_time = block.header.header.timestamp.into();
        bs.trx_id = trx_id;
        Ok(())
    }

    /// `doVisitor(oho, vs)`: fill the fee, transfer and fill sections.
    pub fn do_visitor(
        &mut self,
        db: &Database,
        oho: &OperationHistoryObject,
        vs: &mut VisitorStruct,
    ) -> Result<(), PluginError> {
        let mut fee_asset_id = AssetId::default();
        let mut fee_amount: i64 = 0;
        let mut transfer_asset_id = AssetId::default();
        let mut transfer_amount: i64 = 0;
        let mut transfer_from = AccountId::default();
        let mut transfer_to = AccountId::default();
        let mut fill_order_id = ObjectIdType::default();
        let mut fill_account_id = AccountId::default();
        let mut fill_pays_asset_id = AssetId::default();
        let mut fill_pays_amount: i64 = 0;
        let mut fill_receives_asset_id = AssetId::default();
        let mut fill_receives_amount: i64 = 0;
        let mut fill_fill_price = 0.0f64;
        let mut fill_is_maker = false;

        match &oho.op {
            Operation::Transfer(o) => {
                fee_asset_id = o.fee.asset_id;
                fee_amount = o.fee.amount.get();
                transfer_asset_id = o.amount.asset_id;
                transfer_amount = o.amount.amount.get();
                transfer_from = o.from;
                transfer_to = o.to;
            }
            Operation::FillOrder(o) => {
                fee_asset_id = o.fee.asset_id;
                fee_amount = o.fee.amount.get();
                fill_order_id = o.order_id;
                fill_account_id = o.account_id;
                fill_pays_asset_id = o.pays.asset_id;
                fill_pays_amount = o.pays.amount.get();
                fill_receives_asset_id = o.receives.asset_id;
                fill_receives_amount = o.receives.amount.get();
                fill_fill_price = o.fill_price.to_real();
                fill_is_maker = o.is_maker;
            }
            other => {
                // The C++ template visitor reads `o.fee` of every operation.
                let fee = operation_fee(other)?;
                fee_asset_id = fee.asset_id;
                fee_amount = fee.amount.get();
            }
        }

        let fee_asset = db
            .get::<AssetObject>(fee_asset_id.to_object_id())
            .map_err(Self::index_error)?;
        vs.fee_data.asset = fee_asset_id;
        vs.fee_data.asset_name = fee_asset.symbol.clone();
        vs.fee_data.amount = fee_amount;
        vs.fee_data.amount_units =
            fee_amount as f64 / scaled_precision(fee_asset.precision)? as f64;

        let transfer_asset = db
            .get::<AssetObject>(transfer_asset_id.to_object_id())
            .map_err(Self::index_error)?;
        vs.transfer_data.asset = transfer_asset_id;
        vs.transfer_data.asset_name = transfer_asset.symbol.clone();
        vs.transfer_data.amount = transfer_amount;
        vs.transfer_data.amount_units =
            transfer_amount as f64 / scaled_precision(transfer_asset.precision)? as f64;
        vs.transfer_data.from = transfer_from;
        vs.transfer_data.to = transfer_to;

        let fill_pays_asset = db
            .get::<AssetObject>(fill_pays_asset_id.to_object_id())
            .map_err(Self::index_error)?;
        let fill_receives_asset = db
            .get::<AssetObject>(fill_receives_asset_id.to_object_id())
            .map_err(Self::index_error)?;
        vs.fill_data.order_id = fill_order_id;
        vs.fill_data.account_id = fill_account_id;
        vs.fill_data.pays_asset_id = fill_pays_asset_id;
        vs.fill_data.pays_asset_name = fill_pays_asset.symbol.clone();
        vs.fill_data.pays_amount = fill_pays_amount;
        vs.fill_data.pays_amount_units =
            fill_pays_amount as f64 / scaled_precision(fill_pays_asset.precision)? as f64;
        vs.fill_data.receives_asset_id = fill_receives_asset_id;
        vs.fill_data.receives_asset_name = fill_receives_asset.symbol.clone();
        vs.fill_data.receives_amount = fill_receives_amount;
        vs.fill_data.receives_amount_units =
            fill_receives_amount as f64 / scaled_precision(fill_receives_asset.precision)? as f64;

        let fill_price = (fill_receives_amount as f64
            / scaled_precision(fill_receives_asset.precision)? as f64)
            / (fill_pays_amount as f64 / scaled_precision(fill_pays_asset.precision)? as f64);
        vs.fill_data.fill_price_units = fill_price;
        vs.fill_data.fill_price = fill_fill_price;
        vs.fill_data.is_maker = fill_is_maker;
        Ok(())
    }

    /// `add_elasticsearch(account_id, oho, block_number)`: append the account
    /// history entry and its bulk document.
    pub fn add_elasticsearch(
        &mut self,
        db: &mut Database,
        account_id: AccountId,
        oho_id: ObjectIdType,
        block_number: u32,
    ) -> Result<(), PluginError> {
        let (stats_id, total_ops, most_recent_op) = {
            let stats = db.get_account_stats_by_owner(account_id);
            (stats.base.id, stats.total_ops, stats.most_recent_op)
        };
        let operation_id = OperationHistoryId::from_object_id(oho_id)
            .map_err(|error| PluginError::assert(format!("{error}")))?;
        let sequence = total_ops + 1;

        let ath_id = db
            .create::<AccountHistoryObject, _>(|obj| {
                obj.operation_id = operation_id;
                obj.account = account_id;
                obj.sequence = sequence;
                obj.next = most_recent_op;
            })
            .map_err(Self::index_error)?;

        let ath_id_typed = AccountHistoryId::from_object_id(ath_id)
            .map_err(|error| PluginError::assert(format!("{error}")))?;
        db.modify::<AccountStatisticsObject, _>(stats_id, |obj| {
            obj.most_recent_op = ath_id_typed;
            obj.total_ops = sequence;
        })
        .map_err(Self::index_error)?;

        if block_number > self.options.start_es_after_block {
            self.bulk_line_struct.account_history = db
                .get::<AccountHistoryObject>(ath_id)
                .map_err(Self::index_error)?
                .clone();

            let bulk_line = json::to_string_with(
                &self.bulk_line_struct.to_variant(MAX_DEPTH)?,
                OutputFormatting::LegacyGenerator,
                MAX_DEPTH,
            )?;

            let mut bulk_header = MutableVariantObject::new();
            bulk_header.set("_index", Variant::String(self.index_name.clone()));
            if !self.is_es_version_7_or_above {
                bulk_header.set("_type", Variant::String("_doc".to_string()));
            }
            bulk_header.set("_id", Variant::String(ath_id.to_string()));
            let prepared = create_bulk(&bulk_header, bulk_line).map_err(Self::es_error)?;
            self.bulk_lines.extend(prepared);

            self.approximate_bulk_size +=
                self.bulk_lines.last().map(String::len).unwrap_or(0);

            if self.bulk_lines.len() >= self.limit_documents as usize
                || self.approximate_bulk_size >= EsClient::REQUEST_SIZE_THRESHOLD
            {
                self.send_bulk(block_number)?;
            }
        }
        self.clean_objects(db, ath_id, account_id)
    }

    /// `cleanObjects(ath, account_id)`: keep only the newest history entry of
    /// the account, and drop the operation it pointed to when nothing else
    /// references it.
    pub fn clean_objects(
        &mut self,
        db: &mut Database,
        ath_id: ObjectIdType,
        account_id: AccountId,
    ) -> Result<(), PluginError> {
        let (removed_history_id, remove_op_id, next_history_id) = {
            let index = db
                .get_index_type::<AccountHistoryIndex>()
                .map_err(Self::index_error)?;
            let by_seq = &index.indices().by_seq;
            let mut range = by_seq.range((account_id, 0u64)..);
            let Some((_, first_id)) = range.next() else {
                return Ok(());
            };
            let first_id = *first_id;
            let first = index
                .indices()
                .get(first_id)
                .expect("an indexed account history object");
            if first.account != account_id || first_id == ath_id {
                return Ok(());
            }
            let remove_op_id = first.operation_id;
            let next = range.next().map(|(_, id)| *id);
            (first_id, remove_op_id, next)
        };

        db.remove(removed_history_id).map_err(Self::index_error)?;

        // Modify the previous node's next pointer.
        if let Some(next_id) = next_history_id {
            let belongs = db
                .get::<AccountHistoryObject>(next_id)
                .map_err(Self::index_error)?
                .account
                == account_id;
            if belongs {
                db.modify::<AccountHistoryObject, _>(next_id, |obj| {
                    obj.next = AccountHistoryId::default();
                })
                .map_err(Self::index_error)?;
            }
        }

        // Do the same on the operation history object.
        let still_referenced = {
            let index = db
                .get_index_type::<AccountHistoryIndex>()
                .map_err(Self::index_error)?;
            index
                .indices()
                .by_opid
                .find(&remove_op_id)
                .map(|ids| !ids.is_empty())
                .unwrap_or(false)
        };
        if !still_referenced {
            db.remove(remove_op_id.to_object_id())
                .map_err(Self::index_error)?;
        }
        Ok(())
    }

    /// `init_program_options(options)`: parse, connect, check the version.
    pub fn init_program_options(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.options.init(options)?;
        self.limit_documents = self.options.bulk_replay;
        if self.options.visitor {
            self.bulk_line_struct.additional_data = Some(VisitorStruct::default());
        }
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

    /// Drain the database's recorded notifications.
    ///
    /// In `only_query` mode nothing is indexed, matching the C++ connection
    /// condition.
    pub fn process_notifications(&mut self, db: &mut Database) -> Result<(), PluginError> {
        let notifications = db.take_notifications();
        self.process_notification_slice(db, &notifications)
    }

    /// Process an already-drained notification slice.
    ///
    /// `Application::dispatch_notifications` drains the database once and
    /// hands the same slice to every active plugin, so each one sees the
    /// block.
    pub fn process_notification_slice(
        &mut self,
        db: &mut Database,
        notifications: &[Notification],
    ) -> Result<(), PluginError> {
        if self.options.elasticsearch_mode == Mode::OnlyQuery {
            return Ok(());
        }
        for notification in notifications {
            if let Notification::AppliedBlock(block) = notification {
                self.update_account_histories(db, block)?;
            }
        }
        Ok(())
    }
}

/// The `fee` of any operation, read through its variant form.
fn operation_fee(op: &Operation) -> Result<Asset, PluginError> {
    let variant = op.to_variant(MAX_DEPTH)?;
    let body = variant
        .get_array()?
        .get(1)
        .ok_or_else(|| PluginError::assert("operation variant has no body"))?;
    let fee = body.get_object()?.index("fee")?;
    Ok(Asset::from_variant(fee, MAX_DEPTH)?)
}

/// `asset::scaled_precision(precision).value`: ten to the precision.
fn scaled_precision(precision: u8) -> Result<i64, PluginError> {
    Asset::scaled_precision(precision)
        .map(|value| value.get())
        .map_err(|error| PluginError::assert(format!("{error}")))
}

/// `elasticsearch_plugin`.
pub struct ElasticsearchPlugin {
    base: Plugin,
    /// The plugin's indexing state.
    pub my: ElasticsearchPluginImpl,
}

impl ElasticsearchPlugin {
    /// `elasticsearch_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        ElasticsearchPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            my: ElasticsearchPluginImpl::new(),
        }
    }
}

impl AbstractPlugin for ElasticsearchPlugin {
    fn plugin_name(&self) -> String {
        "elasticsearch".to_string()
    }

    fn plugin_description(&self) -> String {
        "Stores account history data in elasticsearch database(EXPERIMENTAL).".to_string()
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
                OptionSpec::value("elasticsearch-node-url")
                    .describe("Elastic Search database node url(http://localhost:9200/)"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-basic-auth")
                    .describe("Pass basic auth to elasticsearch database('')"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-bulk-replay")
                    .describe("Number of bulk documents to index on replay(10000)"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-bulk-sync").describe(
                    "Number of bulk documents to index on a syncronied chain(100)",
                ),
            )
            .add_option(
                OptionSpec::value("elasticsearch-index-prefix")
                    .describe("Add a prefix to the index(bitshares-)"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-max-mapping-depth").describe(
                    "The maximum index mapping depth (index.mapping.depth.limit) setting in ES, \
                     should be >=2. (20)",
                ),
            )
            .add_option(
                OptionSpec::value("elasticsearch-start-es-after-block")
                    .describe("Start doing ES job after block(0)"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-visitor").describe(
                    "Use visitor to index additional data(slows down the replay(false))",
                ),
            )
            .add_option(
                OptionSpec::value("elasticsearch-operation-object")
                    .describe("Save operation as object(true)"),
            )
            .add_option(
                OptionSpec::value("elasticsearch-operation-string").describe(
                    "Save operation as string. Needed to serve history api calls(false)",
                ),
            )
            .add_option(OptionSpec::value("elasticsearch-mode").describe(
                "Mode of operation: only_save(0), only_query(1), all(2) - Default: 0",
            ));
        for option in cli.options() {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option.clone());
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.my.init_program_options(options)?;
        let app = self.base.app();
        self.my.io_pool = app.io_pool();
        app.with_chain_database_mut(|db| {
            db.add_index::<OperationHistoryIndex>()
                .map(|_| ())
                .map_err(ElasticsearchPluginImpl::index_error)?;
            db.add_index::<AccountHistoryIndex>()
                .map(|_| ())
                .map_err(ElasticsearchPluginImpl::index_error)
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))??;

        app.set_account_history_source(std::rc::Rc::new(
            crate::history_api::ElasticsearchHistorySource::new(app.clone()),
        ));
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        // Nothing to do.
        Ok(())
    }

    fn plugin_shutdown(&mut self) -> Result<(), PluginError> {
        self.my.finish_pending_bulks()
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| self.my.process_notification_slice(db, notifications))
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

    use chain_core::account::AccountObject;
    use chain_core::global::DynamicGlobalPropertyObject;
    use platform_net::http::{Connection, Request};
    use platform_net::ip::Endpoint;
    use platform_net::tcp_socket::TcpServer;
    use protocol::core::base::VoidResult;
    use protocol::ops::transfer::TransferOperation;
    use util_misc::program_options::parse_command_line;

    #[test]
    fn index_names_use_the_year_and_month() {
        let date = TimePointSec::new(1_589_673_600); // 2020-05-17
        assert_eq!(
            generate_index_name(date, "bitshares-").unwrap(),
            "bitshares-2020-05"
        );
        assert_eq!(generate_index_name(date, "").unwrap(), "2020-05");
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
                connection.get_socket().write_all(reply.as_bytes()).unwrap();
                connection.get_socket().flush().unwrap();
            }
            requests
        });
        (port, handle)
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "plugin-elasticsearch-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn option_registration_matches_the_cpp() {
        let app = Application::new();
        let plugin = ElasticsearchPlugin::new(&app);
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        for description in [&cli, &cfg] {
            let names: Vec<&str> =
                description.options().iter().map(|option| option.name()).collect();
            for expected in [
                "elasticsearch-node-url",
                "elasticsearch-basic-auth",
                "elasticsearch-bulk-replay",
                "elasticsearch-bulk-sync",
                "elasticsearch-index-prefix",
                "elasticsearch-max-mapping-depth",
                "elasticsearch-start-es-after-block",
                "elasticsearch-visitor",
                "elasticsearch-operation-object",
                "elasticsearch-operation-string",
                "elasticsearch-mode",
            ] {
                assert!(names.contains(&expected), "{expected} should be registered");
            }
        }
    }

    #[test]
    fn lifecycle_initializes_starts_and_shuts_down() {
        // check_status GET _nodes, get_version GET /.
        let (port, handle) = serve(vec![
            reply(200, "{}"),
            reply(200, r#"{"version":{"number":"7.10.2"}}"#),
        ]);
        let dir = temp_dir("lifecycle");
        let app = Application::new();
        app.set_genesis_loader(Box::new(|_| Ok(())));
        app.register_plugin(Box::new(ElasticsearchPlugin::new(&app)), true)
            .unwrap();

        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let args: Vec<String> = [
            "witness_node",
            "--elasticsearch-node-url",
            &format!("http://127.0.0.1:{port}/"),
        ]
        .iter()
        .map(|argument| argument.to_string())
        .collect();
        let parsed = parse_command_line(&args, &cli).unwrap();
        let options = OptionsMap::with_command_line(parsed);

        app.initialize(&dir, options).unwrap();
        // The plugin registered both history indexes.
        assert!(app
            .with_chain_database(|db| db
                .get_index_type::<OperationHistoryIndex>()
                .is_ok()
                && db.get_index_type::<AccountHistoryIndex>().is_ok())
            .unwrap());
        app.startup().unwrap();
        app.shutdown().unwrap();

        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/_nodes");
        assert_eq!(requests[1].path, "/");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A database with the core objects and one account.
    fn test_database() -> Database {
        let mut db = Database::new();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.head_block_number = 10;
            dynamic.time = chain_core::helpers::TimePointSec::new(1_600_000_000);
        })
        .unwrap();
        db.create::<AccountObject, _>(|account| {
            account.name = "alice".to_string();
        })
        .unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = AccountId::new(0).unwrap();
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = "USD".to_string();
            asset.precision = 4;
        })
        .unwrap();
        db.add_index::<OperationHistoryIndex>().unwrap();
        db.add_index::<AccountHistoryIndex>().unwrap();
        db
    }

    #[test]
    fn send_bulk_offloads_http_and_driver_ticks_continue() {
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

        let mut my = ElasticsearchPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        my.io_pool = Some(Arc::clone(&pool));
        my.bulk_lines = vec![
            r#"{"index":{"_index":"bitshares-2020-09","_id":"2.9.0"}}"#.to_string(),
            r#"{"operation_type":0}"#.to_string(),
        ];

        let started = std::time::Instant::now();
        my.send_bulk(10).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(my.bulk_lines.is_empty());
        assert!(my.bulk_in_flight.is_some());
        // The blocked worker has not even started the HTTP request.
        let tick_started = std::time::Instant::now();
        my.drain_bulk_completions().unwrap();
        assert!(tick_started.elapsed() < std::time::Duration::from_millis(200));
        assert!(my.bulk_in_flight.is_some());

        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while my.bulk_in_flight.is_some() {
            my.drain_bulk_completions().unwrap();
            assert!(std::time::Instant::now() < deadline, "bulk worker did not finish");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(my.queued_bulks.is_empty());

        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/_bulk");
        assert!(String::from_utf8_lossy(&requests[0].body).contains("\"operation_type\":0"));
    }

    #[test]
    fn the_visitor_extracts_transfer_and_fee_data() {
        let mut db = Database::new();
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = "USD".to_string();
            asset.precision = 4;
        })
        .unwrap();

        let account = AccountId::new(0).unwrap();
        let transfer = TransferOperation {
            fee: Asset::new(100, AssetId::new(0).unwrap()),
            from: account,
            to: account,
            amount: Asset::new(500, AssetId::new(0).unwrap()),
            ..TransferOperation::default()
        };
        let mut oho = OperationHistoryObject::default();
        oho.op = Operation::Transfer(transfer);

        let mut my = ElasticsearchPluginImpl::new();
        let mut visitor = VisitorStruct::default();
        my.do_visitor(&db, &oho, &mut visitor).unwrap();

        assert_eq!(visitor.fee_data.asset.to_string(), "1.3.0");
        assert_eq!(visitor.fee_data.asset_name, "USD");
        assert_eq!(visitor.fee_data.amount, 100);
        assert_eq!(visitor.fee_data.amount_units, 0.01);
        assert_eq!(visitor.transfer_data.amount, 500);
        assert_eq!(visitor.transfer_data.amount_units, 0.05);
        assert_eq!(visitor.transfer_data.from, account);
        assert_eq!(visitor.transfer_data.to, account);
    }

    #[test]
    fn update_account_histories_indexes_an_applied_block() {
        let mut db = test_database();
        db.current_block_num = 10;
        db.current_block_time = chain_core::helpers::TimePointSec::new(1_600_000_000);

        let account = AccountId::new(0).unwrap();
        let transfer = TransferOperation {
            fee: Asset::new(100, AssetId::new(0).unwrap()),
            from: account,
            to: account,
            amount: Asset::new(500, AssetId::new(0).unwrap()),
            ..TransferOperation::default()
        };
        db.push_applied_operation(&Operation::Transfer(transfer), false);
        let op_id = db.push_applied_operation(&Operation::default(), true);
        db.set_applied_operation_result(op_id, &OperationResult::Void(VoidResult));

        // An old block time selects replay mode, so no bulk is sent.
        let mut block = SignedBlock::default();
        block.header.header.timestamp = chain_core::helpers::TimePointSec::new(1_600_000_000);
        block.header.header.previous = {
            let mut bytes = [0u8; 20];
            bytes[..4].copy_from_slice(&9u32.to_be_bytes());
            protocol::types::hash_types::BlockIdType::from_bytes(bytes)
        };

        let mut my = ElasticsearchPluginImpl::new();
        my.update_account_histories(&mut db, &block).unwrap();

        // The newest account history entry is kept, and the operation
        // history it replaced was removed since nothing references it.
        assert_eq!(db.get_index_type::<OperationHistoryIndex>().unwrap().indices().len(), 1);
        assert_eq!(db.get_index_type::<AccountHistoryIndex>().unwrap().indices().len(), 1);
        let statistics = db.get_account_stats_by_owner(account);
        assert_eq!(statistics.total_ops, 2);
        assert_eq!(statistics.most_recent_op.to_string(), "2.9.1");

        // Two bulk documents: one for the transfer, one for the virtual op
        // that also impacted the account.
        assert_eq!(my.bulk_lines.len(), 4);
        let header = json::from_string(&my.bulk_lines[0]).unwrap();
        assert_eq!(
            header
                .index_key("index")
                .unwrap()
                .index_key("_index")
                .unwrap()
                .as_string()
                .unwrap(),
            "bitshares-2020-09"
        );
        assert_eq!(
            header
                .index_key("index")
                .unwrap()
                .index_key("_id")
                .unwrap()
                .as_string()
                .unwrap(),
            "2.9.0"
        );
        let document = json::from_string(&my.bulk_lines[1]).unwrap();
        assert_eq!(
            document
                .index_key("account_history")
                .unwrap()
                .index_key("operation_id")
                .unwrap()
                .as_string()
                .unwrap(),
            "1.11.0"
        );
        assert_eq!(
            document
                .index_key("operation_history")
                .unwrap()
                .index_key("fee_payer")
                .unwrap()
                .as_string()
                .unwrap(),
            "1.2.0"
        );
        assert_eq!(
            document.index_key("operation_type").unwrap().as_int64().unwrap(),
            0
        );
        assert_eq!(
            document
                .index_key("block_data")
                .unwrap()
                .index_key("block_num")
                .unwrap()
                .as_uint64()
                .unwrap(),
            10
        );
    }
}
