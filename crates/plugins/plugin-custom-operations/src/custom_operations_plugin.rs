//! Port of
//! `libraries/plugins/custom_operations/include/graphene/custom_operations/custom_operations_plugin.hpp`
//! and `custom_operations_plugin.cpp`.
//!
//! The plugin registers [`AccountStorageIndex`] with the chain database and,
//! after every applied block past `custom-operations-start-block`, unpacks the
//! `data` of each applied `custom_operation` as a [`CustomPluginOperation`],
//! validates it and applies it with [`CustomGenericEvaluator`]. Failures are
//! logged and skipped, as in the C++.
//!
//! The C++ connects the database's `applied_block` signal. This crate has no
//! signal type: the database records its notifications, and
//! [`CustomOperationsPlugin::process_notifications`] drains them (or a caller
//! with the block in hand uses
//! [`CustomOperationsPlugin::on_applied_block`]).

use std::any::Any;
use std::rc::Rc;

use app_core::application::Application;
use app_core::config_util::{add_option, OptionsMap};
use app_core::plugin::{AbstractPlugin, ApplicationHandle, Plugin, PluginError};
use chain_core::database::Database;
use chain_core::db_notify::Notification;
use fc_base::variant::ToVariant;
use fc_io::raw::unpack;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use util_misc::program_options::{OptionSpec, OptionsDescription};

use crate::custom_evaluators::CustomGenericEvaluator;
use crate::custom_objects::AccountStorageIndex;
use crate::custom_operations::{CustomPluginOperation, Error};

/// The C++ default of `custom-operations-start-block`.
pub const DEFAULT_START_BLOCK: u32 = 45_000_000;

/// The plugin's private state, `detail::custom_operations_plugin_impl`.
#[derive(Debug, Default)]
pub struct CustomOperationsPluginImpl {
    /// `_start_block`: process only blocks at or after this number.
    pub start_block: u32,
}

/// `custom_operations_plugin`.
pub struct CustomOperationsPlugin {
    base: Plugin,
    my: CustomOperationsPluginImpl,
}

impl CustomOperationsPlugin {
    /// `custom_operations_plugin(application& app)`.
    pub fn new(app: &Application) -> Self {
        CustomOperationsPlugin {
            base: Plugin::new(ApplicationHandle::new(app)),
            my: CustomOperationsPluginImpl {
                start_block: DEFAULT_START_BLOCK,
            },
        }
    }

    /// The configured start block.
    pub fn start_block(&self) -> u32 {
        self.my.start_block
    }

    /// `onBlock()`: process the applied operations of the current block.
    ///
    /// Returns how many custom operations were applied successfully. A
    /// failure while unpacking, validating or applying one is logged and the
    /// loop continues, as the C++ `catch (fc::exception&)` does.
    pub fn on_block(&mut self, db: &mut Database) -> usize {
        // The C++ iterates the database's applied operations in place; the
        // Rust list is cloned so the database can be mutated meanwhile.
        let operations = db.get_applied_operations_for_signal().to_vec();
        let mut applied = 0;
        for operation in operations {
            let Some(operation) = operation else { continue };
            let Operation::Custom(custom_op) = &operation.op else {
                continue;
            };
            if custom_op.data.0.is_empty() {
                continue;
            }
            let result = unpack::<CustomPluginOperation>(&custom_op.data.0)
                .map_err(Error::from)
                .and_then(|unpacked| match unpacked {
                    CustomPluginOperation::AccountStorageMap(op) => {
                        op.validate()?;
                        let mut evaluator =
                            CustomGenericEvaluator::new(db, custom_op.payer);
                        evaluator.do_apply(&op)
                    }
                });
            match result {
                Ok(_) => applied += 1,
                Err(error) => {
                    let op_text = operation
                        .op
                        .to_variant(chain_types_max_depth())
                        .ok()
                        .and_then(|variant| fc_io::json::to_string(&variant).ok())
                        .unwrap_or_default();
                    eprintln!(
                        "Custom operations plugin serializing error: {error} in operation: {op_text}"
                    );
                }
            }
        }
        applied
    }

    /// The `applied_block` callback: process only blocks at or after the
    /// configured start block.
    pub fn on_applied_block(&mut self, db: &mut Database, block: &SignedBlock) -> usize {
        if block.header.block_num() >= self.my.start_block {
            self.on_block(db)
        } else {
            0
        }
    }

    /// Drain the database's recorded notifications, processing applied blocks.
    ///
    /// Stands in for the C++ signal connection.
    pub fn process_notifications(&mut self, db: &mut Database) -> usize {
        let notifications = db.take_notifications();
        let mut applied = 0;
        for notification in notifications {
            if let Notification::AppliedBlock(block) = notification {
                applied += self.on_applied_block(db, &block);
            }
        }
        applied
    }
}

/// `GRAPHENE_MAX_NESTED_OBJECTS` for the operation JSON log text.
fn chain_types_max_depth() -> u32 {
    chain_types::config::MAX_NESTED_OBJECTS as u32
}

impl AbstractPlugin for CustomOperationsPlugin {
    fn plugin_name(&self) -> String {
        "custom_operations".to_string()
    }

    fn plugin_description(&self) -> String {
        "Stores arbitrary data for accounts by creating specially crafted custom operations."
            .to_string()
    }

    fn app(&self) -> Application {
        self.base.app()
    }

    fn plugin_set_program_options(
        &self,
        command_line_options: &mut OptionsDescription,
        config_file_options: &mut OptionsDescription,
    ) {
        let cli = OptionsDescription::default().add_option(
            OptionSpec::value("custom-operations-start-block")
                .default_value("45000000")
                .describe(
                    "Start processing custom operations transactions with the plugin only after this block",
                ),
        );
        for option in cli.options() {
            add_option(command_line_options, option.clone());
            add_option(config_file_options, option.clone());
        }
    }

    fn plugin_initialize(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        self.base
            .app()
            .with_chain_database_mut(|db| db.add_index::<AccountStorageIndex>().map(|_| ()))
            .ok_or_else(|| PluginError::assert("chain database is not operational"))?
            .map_err(|error| {
                PluginError::assert(format!(
                    "unable to add the custom operations index: {error}"
                ))
            })?;

        if let Some(value) = options.get::<u32>("custom-operations-start-block")? {
            self.my.start_block = value;
        }
        let app = self.base.app();
        app.set_custom_operations_api_source(Rc::new(
            crate::storage_api::CustomOperationsApiSourceImpl::new(app.clone()),
        ));
        Ok(())
    }

    fn plugin_startup(&mut self) -> Result<(), PluginError> {
        eprintln!("custom_operations: plugin_startup() begin");
        Ok(())
    }

    fn on_notifications(&mut self, notifications: &[Notification]) -> Result<(), PluginError> {
        let app = self.base.app();
        app.with_chain_database_mut(|db| {
            for notification in notifications {
                if let Notification::AppliedBlock(block) = notification {
                    self.on_applied_block(db, block);
                }
            }
            Ok::<(), PluginError>(())
        })
        .ok_or_else(|| PluginError::assert("chain database is not operational"))?
    }

    fn plugin_dependencies(&self) -> &'static [&'static str] {
        // The C++ plugin needs the application's database, which is always
        // present; it enables no other plugin itself.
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

    use app_core::application::Application;
    use chain_core::prelude::FlatSet;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::common::CharVector;
    use protocol::ops::transfer::CustomOperation;
    use protocol::types::hash_types::BlockIdType;
    use protocol::types::ids::AccountId;
    use util_misc::program_options::parse_command_line;

    use crate::custom_objects::AccountStorageObject;
    use crate::custom_operations::{AccountStorageMap, CustomPluginOperation};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "plugin-custom-operations-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn storage_operation(catalog: &str) -> AccountStorageMap {
        let mut key_values = protocol::auth::compat::FlatMap::new();
        key_values.insert("k".to_string(), Some("{\"v\":1}".to_string()));
        AccountStorageMap {
            remove: false,
            catalog: catalog.to_string(),
            key_values,
        }
    }

    fn custom_operation(payload: &AccountStorageMap) -> Operation {
        let packed = fc_io::raw::pack(&CustomPluginOperation::AccountStorageMap(
            payload.clone(),
        ))
        .unwrap();
        Operation::Custom(CustomOperation {
            fee: Asset::default(),
            payer: AccountId::new(1).unwrap(),
            required_auths: FlatSet::new(),
            id: 0,
            data: CharVector(packed),
        })
    }

    fn options_from(arguments: &[&str], description: &OptionsDescription) -> OptionsMap {
        let args: Vec<String> = arguments.iter().map(|arg| arg.to_string()).collect();
        let parsed = parse_command_line(&args, description).unwrap();
        OptionsMap::with_command_line(parsed)
    }

    #[test]
    fn option_registration_keeps_the_cpp_default() {
        let app = Application::new();
        let plugin = CustomOperationsPlugin::new(&app);
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut cfg);

        for description in [&cli, &cfg] {
            let option = description
                .options()
                .iter()
                .find(|option| option.name() == "custom-operations-start-block")
                .expect("the plugin option is registered");
            assert_eq!(option.default_value_text(), Some("45000000"));
            assert!(option.takes_value());
        }
    }

    #[test]
    fn initialize_reads_the_start_block() {
        let app = Application::new();
        let mut plugin = CustomOperationsPlugin::new(&app);
        assert_eq!(plugin.start_block(), DEFAULT_START_BLOCK);

        let mut cli = OptionsDescription::default();
        plugin.plugin_set_program_options(&mut cli, &mut OptionsDescription::default());
        let options = options_from(
            &["witness_node", "--custom-operations-start-block", "123"],
            &cli,
        );
        plugin.plugin_initialize(&options).unwrap();
        assert_eq!(plugin.start_block(), 123);
    }

    #[test]
    fn lifecycle_registers_the_index_and_runs_in_order() {
        let dir = temp_dir("lifecycle");
        let app = Application::new();
        app.set_genesis_loader(Box::new(|_| Ok(())));
        app.register_plugin(Box::new(CustomOperationsPlugin::new(&app)), true)
            .unwrap();

        app.initialize(&dir, OptionsMap::new()).unwrap();
        assert!(app.with_chain_database(|db| {
            db.get_index(
                crate::custom_objects::CUSTOM_OPERATIONS_SPACE_ID,
                0,
            )
            .is_ok()
        }).unwrap());

        app.startup().unwrap();
        assert!(app.is_plugin_enabled("custom_operations"));
        let api = app_core::api::CustomOperationsApi::new(&app);
        assert!(api
            .get_storage_info(None, None, None, None, None)
            .unwrap()
            .is_empty());
        app.shutdown().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dispatch_applies_a_custom_operation_from_the_applied_operations() {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        db.push_applied_operation(&custom_operation(&storage_operation("cat")), false);

        let app = Application::new();
        let mut plugin = CustomOperationsPlugin::new(&app);
        let applied = plugin.on_block(&mut db);
        assert_eq!(applied, 1);

        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        let stored: Vec<&AccountStorageObject> = index
            .indices()
            .primary_ids_in_order()
            .iter()
            .map(|id| index.indices().get(*id).unwrap())
            .collect();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].catalog, "cat");
        assert_eq!(stored[0].key, "k");
    }

    #[test]
    fn dispatch_skips_unrelated_and_broken_operations() {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        // A non-custom operation.
        db.push_applied_operation(&Operation::default(), false);
        // A custom operation with empty data.
        db.push_applied_operation(
            &Operation::Custom(CustomOperation {
                fee: Asset::default(),
                payer: AccountId::new(1).unwrap(),
                required_auths: FlatSet::new(),
                id: 0,
                data: CharVector(Vec::new()),
            }),
            false,
        );
        // A custom operation whose data is not a plugin operation.
        db.push_applied_operation(
            &Operation::Custom(CustomOperation {
                fee: Asset::default(),
                payer: AccountId::new(1).unwrap(),
                required_auths: FlatSet::new(),
                id: 0,
                data: CharVector(vec![7]),
            }),
            false,
        );

        let app = Application::new();
        let mut plugin = CustomOperationsPlugin::new(&app);
        assert_eq!(plugin.on_block(&mut db), 0);
        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        assert!(index.indices().is_empty());
    }

    #[test]
    fn the_start_block_gates_processing() {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        db.push_applied_operation(&custom_operation(&storage_operation("cat")), false);

        // A block number below the start block is ignored.
        let app = Application::new();
        let mut plugin = CustomOperationsPlugin::new(&app);
        plugin.my.start_block = 5;
        let block = SignedBlock::default(); // block 1
        assert_eq!(plugin.on_applied_block(&mut db, &block), 0);
        assert!(db
            .get_index_type::<AccountStorageIndex>()
            .unwrap()
            .indices()
            .is_empty());

        // At the start block it runs.
        let mut previous = [0u8; 20];
        previous[..4].copy_from_slice(&4u32.to_be_bytes());
        let mut block = SignedBlock::default();
        block.header.header.previous = BlockIdType::from_bytes(previous);
        assert_eq!(block.header.block_num(), 5);
        assert_eq!(plugin.on_applied_block(&mut db, &block), 1);
    }

    #[test]
    fn notifications_are_drained_through_the_plugin() {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        db.push_applied_operation(&custom_operation(&storage_operation("cat")), false);
        db.notify_applied_block(&SignedBlock::default());

        let app = Application::new();
        let mut plugin = CustomOperationsPlugin::new(&app);
        plugin.my.start_block = 0;
        assert_eq!(plugin.process_notifications(&mut db), 1);
        // The queue is empty afterwards.
        assert_eq!(plugin.process_notifications(&mut db), 0);
    }
}
