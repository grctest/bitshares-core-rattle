//! The `api_helper_indexes` plugin.
//!
//! Port of `api_helper_indexes` and `detail::api_helper_indexes_impl` from
//! `libraries/plugins/api_helper_indexes`.
//!
//! `plugin_startup` attaches the helper secondary indices to their primary
//! indices and fills them from the objects already in the database, in the C++
//! order: collateral, account members, proposal approvals, liquidity pools,
//! next object ids. The C++ connects `applied_block` to refresh the next-id
//! map; `chain-core` has no signal type yet, so the embedder calls
//! [`ApiHelperIndexesPlugin::on_applied_block`] instead (the same pattern as
//! `app-core`'s `network_broadcast_api::on_applied_block`).

use std::collections::BTreeSet;

use app_core::application::Application;
use app_core::config_util::OptionsMap;
use app_core::plugin::{AbstractPlugin, Plugin, PluginError};
use chain_core::account::{AccountIndex, AccountMemberIndex, AccountObject};
use chain_core::database::Database;
use chain_core::defi::LiquidityPoolIndex;
use chain_core::global::{ChainPropertyObject, ChainPropertySimpleIndex};
use chain_core::helpers::ShareType;
use chain_core::market::CallOrderIndex;
use chain_core::proposal::{ProposalIndex, RequiredApprovalIndex};
use db_core::index::{IndexError, SecondaryIndex};
use db_core::object_database::INDEX_SIZE;
use protocol::core::block::SignedBlock;
use protocol::types::ids::{AssetId, LiquidityPoolId};
use protocol::types::object_id::ObjectIdType;
use util_misc::program_options::OptionsDescription;

use crate::amount_in_collateral::AmountInCollateralIndex;
use crate::asset_in_liquidity_pools::AssetInLiquidityPoolsIndex;
use crate::error::ApiHelperIndexesError;
use crate::next_object_ids::NextObjectIdsIndex;

/// `ilog!` from `fc_base`, with the default logger looked up here: the
/// library's convenience macro names `fc_base::log::Logger`, which is not
/// re-exported.
macro_rules! ilog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_ilog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `dlog!` for the default logger.
macro_rules! dlog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_dlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// A database error as a plugin error. `app-core`'s [`PluginError`] has no
/// `From<IndexError>`, so each call site maps it with this.
fn index_error(error: IndexError) -> PluginError {
    PluginError::assert(error.to_string())
}

/// The plugin's state, the C++ `detail::api_helper_indexes_impl`.
///
/// The C++ impl only holds a reference to the plugin and its `database()`
/// forwarder; in Rust the database comes from the application handle, so the
/// impl's fields live directly on the plugin.
pub struct ApiHelperIndexesPlugin {
    base: Plugin,
    /// `bool _next_ids_map_initialized`: after the first applied block the
    /// next-id map is refreshed entry by entry instead of rebuilt.
    next_ids_map_initialized: bool,
}

impl ApiHelperIndexesPlugin {
    /// `api_helper_indexes(application& app)`.
    pub fn new(app: &Application) -> Self {
        ApiHelperIndexesPlugin {
            base: Plugin::new(app_core::plugin::ApplicationHandle::new(app)),
            next_ids_map_initialized: false,
        }
    }

    /// The wrapped `graphene::app::plugin` base.
    pub fn base(&self) -> &Plugin {
        &self.base
    }

    /// Whether the next-id map has been initialized by an applied block.
    pub fn next_ids_map_initialized(&self) -> bool {
        self.next_ids_map_initialized
    }

    /// The call orders, cloned so the database can be borrowed again.
    fn call_orders(db: &Database) -> Result<Vec<chain_core::market::CallOrderObject>, PluginError> {
        let index = db.get_index_type::<CallOrderIndex>().map_err(index_error)?;
        Ok(index
            .indices()
            .primary_ids_in_order()
            .into_iter()
            .filter_map(|id| index.indices().get(id).cloned())
            .collect())
    }

    fn accounts(db: &Database) -> Result<Vec<AccountObject>, PluginError> {
        let index = db.get_index_type::<AccountIndex>().map_err(index_error)?;
        Ok(index
            .indices()
            .primary_ids_in_order()
            .into_iter()
            .filter_map(|id| index.indices().get(id).cloned())
            .collect())
    }

    fn proposals(
        db: &Database,
    ) -> Result<Vec<chain_core::proposal::ProposalObject>, PluginError> {
        let index = db.get_index_type::<ProposalIndex>().map_err(index_error)?;
        Ok(index
            .indices()
            .primary_ids_in_order()
            .into_iter()
            .filter_map(|id| index.indices().get(id).cloned())
            .collect())
    }

    fn liquidity_pools(
        db: &Database,
    ) -> Result<Vec<chain_core::defi::LiquidityPoolObject>, PluginError> {
        let index = db.get_index_type::<LiquidityPoolIndex>().map_err(index_error)?;
        Ok(index
            .indices()
            .primary_ids_in_order()
            .into_iter()
            .filter_map(|id| index.indices().get(id).cloned())
            .collect())
    }

    /// The body of `plugin_startup`: attach and fill every helper index.
    fn start_indices(&mut self, db: &mut Database) -> Result<(), PluginError> {
        // amount_in_collateral_index on the call orders.
        let orders = Self::call_orders(db)?;
        {
            let index = db
                .add_secondary_index::<CallOrderIndex, AmountInCollateralIndex>()
                .map_err(index_error)?;
            for order in &orders {
                index.object_inserted(order).map_err(index_error)?;
            }
        }

        // account_member_index on the accounts.
        let accounts = Self::accounts(db)?;
        {
            let index = db
                .add_secondary_index::<AccountIndex, AccountMemberIndex>()
                .map_err(index_error)?;
            for account in &accounts {
                index.object_inserted(account).map_err(index_error)?;
            }
        }

        // required_approval_index on the proposals.
        let proposals = Self::proposals(db)?;
        {
            let index = db
                .add_secondary_index::<ProposalIndex, RequiredApprovalIndex>()
                .map_err(index_error)?;
            for proposal in &proposals {
                index.object_inserted(proposal).map_err(index_error)?;
            }
        }

        // asset_in_liquidity_pools_index on the liquidity pools.
        let pools = Self::liquidity_pools(db)?;
        {
            let index = db
                .add_secondary_index::<LiquidityPoolIndex, AssetInLiquidityPoolsIndex>()
                .map_err(index_error)?;
            for pool in &pools {
                index.object_inserted(pool).map_err(index_error)?;
            }
        }

        // next_object_ids_index on the chain property object index.
        db.add_secondary_index::<ChainPropertySimpleIndex, NextObjectIdsIndex>()
            .map_err(index_error)?;
        self.refresh_next_ids(db)?;
        Ok(())
    }

    /// `refresh_next_ids()`.
    ///
    /// After the first block, only the tracked entries are updated. Before
    /// that, every `(space, type)` pair below `_index_size` is probed once; a
    /// missing index is counted and skipped, as the C++ `catch` does.
    pub fn refresh_next_ids(&self, db: &Database) -> Result<(), PluginError> {
        let index = db
            .get_secondary_index::<NextObjectIdsIndex>()
            .map_err(index_error)?;
        if self.next_ids_map_initialized {
            for ((space, type_id), _) in index.entries() {
                let next_id = db.get_index(space, type_id).map_err(index_error)?.get_next_id();
                index.set(space, type_id, next_id);
            }
            return Ok(());
        }

        let mut count = 0u32;
        let mut failed_count = 0u32;
        for space in 0..INDEX_SIZE {
            for type_id in 0..INDEX_SIZE {
                match db.get_index(space, type_id) {
                    Ok(found) => {
                        index.set(space, type_id, found.get_next_id());
                        count += 1;
                    }
                    Err(_) => failed_count += 1,
                }
            }
        }
        dlog!(
            "${count} indexes detected, ${failed_count} not found",
            ("count", count),
            ("failed_count", failed_count)
        );
        Ok(())
    }

    /// The `applied_block` callback: refresh the next-id map, then switch to
    /// the incremental refresh.
    pub fn on_applied_block(&mut self, _block: &SignedBlock) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database(|db| self.refresh_next_ids(db))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))??;
        self.next_ids_map_initialized = true;
        Ok(())
    }

    /// `next_object_ids_index::get_next_id(space_id, type_id)`, as the
    /// database API calls it.
    pub fn get_next_object_id(
        &self,
        space_id: u8,
        type_id: u8,
    ) -> Result<ObjectIdType, ApiHelperIndexesError> {
        let app = self.base.app();
        let result = app.with_chain_database(|db| {
            let index = db.get_secondary_index::<NextObjectIdsIndex>()?;
            Ok(index.get_next_id(space_id, type_id)?)
        });
        helper_lookup(result)
    }

    /// `amount_in_collateral_index::get_amount_in_collateral(asset)`.
    pub fn get_amount_in_collateral(
        &self,
        asset: AssetId,
    ) -> Result<ShareType, ApiHelperIndexesError> {
        let app = self.base.app();
        let result = app.with_chain_database(|db| {
            let index = db.get_secondary_index::<AmountInCollateralIndex>()?;
            Ok(index.get_amount_in_collateral(asset))
        });
        helper_lookup(result)
    }

    /// `amount_in_collateral_index::get_backing_collateral(asset)`.
    pub fn get_backing_collateral(
        &self,
        asset: AssetId,
    ) -> Result<ShareType, ApiHelperIndexesError> {
        let app = self.base.app();
        let result = app.with_chain_database(|db| {
            let index = db.get_secondary_index::<AmountInCollateralIndex>()?;
            Ok(index.get_backing_collateral(asset))
        });
        helper_lookup(result)
    }

    /// `asset_in_liquidity_pools_index::get_liquidity_pools_by_asset(asset)`.
    pub fn get_liquidity_pools_by_asset(
        &self,
        asset: AssetId,
    ) -> Result<BTreeSet<LiquidityPoolId>, ApiHelperIndexesError> {
        let app = self.base.app();
        let result = app.with_chain_database(|db| {
            let index = db.get_secondary_index::<AssetInLiquidityPoolsIndex>()?;
            Ok(index.get_liquidity_pools_by_asset(asset))
        });
        helper_lookup(result)
    }
}

/// Unwrap a helper-index lookup: no database, or no registered index, means
/// the plugin has not started (the C++ checks its index pointers).
fn helper_lookup<T>(
    result: Option<Result<T, ApiHelperIndexesError>>,
) -> Result<T, ApiHelperIndexesError> {
    match result {
        Some(Ok(value)) => Ok(value),
        Some(Err(ApiHelperIndexesError::Index(IndexError::InvalidIndexType))) | None => {
            Err(ApiHelperIndexesError::PluginNotStarted)
        }
        Some(Err(error)) => Err(error),
    }
}

/// The hook `database_api::get_next_object_id` uses when this plugin is
/// enabled.
pub struct ApiHelperIndexesSource {
    app: Application,
}

impl ApiHelperIndexesSource {
    pub fn new(app: Application) -> Self {
        ApiHelperIndexesSource { app }
    }
}

impl app_core::database_api::ApiHelperIndexesSource for ApiHelperIndexesSource {
    fn get_next_object_id(
        &self,
        space_id: u8,
        type_id: u8,
    ) -> Result<ObjectIdType, app_core::database_api::ApiError> {
        let result = self.app.with_chain_database(|db| {
            let index = db
                .get_secondary_index::<NextObjectIdsIndex>()
                .map_err(ApiHelperIndexesError::Index)?;
            index.get_next_id(space_id, type_id)
        });
        match result {
            Some(Ok(id)) => Ok(id),
            Some(Err(error)) => Err(app_core::database_api::ApiError::assert(
                error.to_string(),
            )),
            None => Err(app_core::database_api::ApiError::assert(
                "chain database is not operational",
            )),
        }
    }
}

impl AbstractPlugin for ApiHelperIndexesPlugin {
    fn plugin_name(&self) -> String {
        "api_helper_indexes".to_string()
    }

    fn plugin_description(&self) -> String {
        "Provides some helper indexes used by various API calls".to_string()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    /// `plugin_initialize(options)`: nothing to do in the C++.
    fn plugin_initialize(&mut self, _options: &OptionsMap) -> Result<(), PluginError> {
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        ilog!("api_helper_indexes: plugin_startup() begin");
        let app = self.base.app();
        app.with_chain_database_mut(|db| self.start_indices(db))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))??;
        app.set_api_helper_indexes_source(std::rc::Rc::new(ApiHelperIndexesSource::new(
            app.clone(),
        )));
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

    /// `plugin_set_program_options(cli, cfg)`: no options in the C++.
    fn plugin_set_program_options(
        &self,
        _command_line_options: &mut OptionsDescription,
        _config_file_options: &mut OptionsDescription,
    ) {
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
    use chain_core::account::AccountObject;
    use chain_core::defi::LiquidityPoolObject;
    use chain_core::market::CallOrderObject;
    use chain_core::prelude::Index;
    use chain_core::proposal::ProposalObject;
    use protocol::asset::asset::{Asset, Price};

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn started_plugin() -> (Application, ApiHelperIndexesPlugin) {
        let app = Application::new();
        let mut plugin = ApiHelperIndexesPlugin::new(&app);
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
        (app, plugin)
    }

    fn make_call_order(
        app: &Application,
        collateral: ShareType,
        collateral_asset: u64,
        debt_asset: u64,
    ) {
        app.with_chain_database_mut(|db| {
            db.create::<CallOrderObject, _>(|order: &mut CallOrderObject| {
                order.collateral = collateral;
                order.call_price = Price::new(
                    Asset::new(1, asset(collateral_asset)),
                    Asset::new(1, asset(debt_asset)),
                );
            })
            .unwrap();
        })
        .unwrap();
    }

    fn make_pool(app: &Application, a: u64, b: u64) {
        app.with_chain_database_mut(|db| {
            let share = db
                .get_index_type::<LiquidityPoolIndex>()
                .unwrap()
                .get_next_id()
                .instance();
            db.create::<LiquidityPoolObject, _>(|pool: &mut LiquidityPoolObject| {
                pool.asset_a = asset(a);
                pool.asset_b = asset(b);
                pool.share_asset = asset(1000 + share);
            })
            .unwrap();
        })
        .unwrap();
    }

    #[test]
    fn plugin_metadata_and_no_options() {
        let app = Application::new();
        let plugin = ApiHelperIndexesPlugin::new(&app);
        assert_eq!(plugin.plugin_name(), "api_helper_indexes");
        assert_eq!(
            plugin.plugin_description(),
            "Provides some helper indexes used by various API calls"
        );
        let mut cli = OptionsDescription::new("cli");
        let mut cfg = OptionsDescription::new("cfg");
        plugin.plugin_set_program_options(&mut cli, &mut cfg);
        assert!(cli.options().is_empty());
        assert!(cfg.options().is_empty());
        assert!(plugin.plugin_dependencies().is_empty());
    }

    #[test]
    fn startup_registers_every_helper_index() {
        let (app, _plugin) = started_plugin();
        app.with_chain_database(|db| {
            assert!(db.get_secondary_index::<AmountInCollateralIndex>().is_ok());
            assert!(db.get_secondary_index::<AccountMemberIndex>().is_ok());
            assert!(db.get_secondary_index::<RequiredApprovalIndex>().is_ok());
            assert!(db.get_secondary_index::<AssetInLiquidityPoolsIndex>().is_ok());
            assert!(db.get_secondary_index::<NextObjectIdsIndex>().is_ok());
        })
        .unwrap();
    }

    #[test]
    fn collateral_totals_come_from_existing_orders() {
        let app = Application::new();
        make_call_order(&app, 100, 1, 2);
        make_call_order(&app, 40, 1, 3);
        let mut plugin = ApiHelperIndexesPlugin::new(&app);
        plugin.plugin_startup().unwrap();

        assert_eq!(plugin.get_amount_in_collateral(asset(1)).unwrap(), 140);
        assert_eq!(plugin.get_backing_collateral(asset(2)).unwrap(), 100);
        assert_eq!(plugin.get_backing_collateral(asset(3)).unwrap(), 40);
        assert_eq!(plugin.get_amount_in_collateral(asset(9)).unwrap(), 0);
    }

    #[test]
    fn liquidity_pools_map_assets_to_pools() {
        let app = Application::new();
        make_pool(&app, 1, 2);
        make_pool(&app, 2, 3);
        let mut plugin = ApiHelperIndexesPlugin::new(&app);
        plugin.plugin_startup().unwrap();

        let pools = plugin.get_liquidity_pools_by_asset(asset(2)).unwrap();
        assert_eq!(pools.len(), 2);
        assert!(pools.contains(&LiquidityPoolId::new(0).unwrap()));
        assert!(pools.contains(&LiquidityPoolId::new(1).unwrap()));
        assert!(plugin.get_liquidity_pools_by_asset(asset(9)).unwrap().is_empty());
    }

    #[test]
    fn next_ids_match_the_database_and_refresh_on_a_block() {
        let (app, mut plugin) = started_plugin();
        let asset_key = AssetId::new(0).unwrap().to_object_id();
        let (space, type_id) = (asset_key.space(), asset_key.type_());
        let expected = app
            .with_chain_database(|db| db.get_index(space, type_id).unwrap().get_next_id())
            .unwrap();
        assert_eq!(plugin.get_next_object_id(space, type_id).unwrap(), expected);
        assert!(!plugin.next_ids_map_initialized());

        // A new asset moves the asset index's next id.
        app.with_chain_database_mut(|db| {
            db.create::<chain_core::asset::AssetObject, _>(|asset: &mut chain_core::asset::AssetObject| {
                asset.symbol = format!("SYM{}", asset.base.id.instance());
            })
            .unwrap();
        })
        .unwrap();

        // Before the block callback, the map is stale (the C++ refreshes on
        // applied_block as well).
        assert_eq!(plugin.get_next_object_id(space, type_id).unwrap(), expected);

        plugin.on_applied_block(&SignedBlock::default()).unwrap();
        assert!(plugin.next_ids_map_initialized());
        let refreshed = app
            .with_chain_database(|db| db.get_index(space, type_id).unwrap().get_next_id())
            .unwrap();
        assert_eq!(plugin.get_next_object_id(space, type_id).unwrap(), refreshed);
        assert_ne!(refreshed, expected);

        // The initialized branch refreshes again without rescanning.
        app.with_chain_database_mut(|db| {
            db.create::<chain_core::asset::AssetObject, _>(|asset: &mut chain_core::asset::AssetObject| {
                asset.symbol = format!("SYM{}", asset.base.id.instance());
            })
            .unwrap();
        })
        .unwrap();
        plugin.on_applied_block(&SignedBlock::default()).unwrap();
        let refreshed_again = app
            .with_chain_database(|db| db.get_index(space, type_id).unwrap().get_next_id())
            .unwrap();
        assert_eq!(plugin.get_next_object_id(space, type_id).unwrap(), refreshed_again);
    }

    #[test]
    fn an_unknown_object_type_is_an_error() {
        let (_app, plugin) = started_plugin();
        assert!(matches!(
            plugin.get_next_object_id(9, 9),
            Err(ApiHelperIndexesError::ObjectTypeNotFound {
                space_id: 9,
                type_id: 9
            })
        ));
    }

    #[test]
    fn helpers_require_a_started_plugin() {
        let app = Application::new();
        let plugin = ApiHelperIndexesPlugin::new(&app);
        assert!(matches!(
            plugin.get_amount_in_collateral(asset(1)),
            Err(ApiHelperIndexesError::PluginNotStarted)
        ));
        assert!(matches!(
            plugin.get_liquidity_pools_by_asset(asset(1)),
            Err(ApiHelperIndexesError::PluginNotStarted)
        ));
    }

    #[test]
    fn account_members_and_proposal_approvals_are_filled() {
        let app = Application::new();
        app.with_chain_database_mut(|db| {
            db.create::<AccountObject, _>(|account: &mut AccountObject| {
                account.name = "alice".to_string();
            })
            .unwrap();
            db.create::<ProposalObject, _>(|_| {}).unwrap();
        })
        .unwrap();
        let mut plugin = ApiHelperIndexesPlugin::new(&app);
        plugin.plugin_startup().unwrap();

        app.with_chain_database(|db| {
            let members = db.get_secondary_index::<AccountMemberIndex>().unwrap();
            assert_eq!(members.account_to_account_memberships.len(), 0);
            let approvals = db.get_secondary_index::<RequiredApprovalIndex>().unwrap();
            assert!(approvals.account_to_proposals.is_empty());
        })
        .unwrap();
    }

    #[test]
    fn chain_property_index_is_registered() {
        let (app, _plugin) = started_plugin();
        app.with_chain_database(|db| {
            assert!(db
                .get_index_type::<ChainPropertySimpleIndex>()
                .is_ok());
            let index = db.get_secondary_index::<NextObjectIdsIndex>().unwrap();
            assert!(index.contains(2, 11), "chain property object type");
        })
        .unwrap();
    }
}
