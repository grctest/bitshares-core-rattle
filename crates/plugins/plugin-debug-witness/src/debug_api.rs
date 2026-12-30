//! Port of `libraries/plugins/debug_witness/include/graphene/debug_witness/debug_api.hpp`
//! and `debug_api.cpp`.
//!
//! [`DebugApi`] is the C++ `debug_api` with its `debug_api_impl` inlined (the
//! impl only held the application and forwarded):
//!
//! | C++ API method | Here |
//! |---|---|
//! | `debug_push_blocks(src_filename, count)` | [`DebugApi::debug_push_blocks`] |
//! | `debug_generate_blocks(debug_key, count)` | [`DebugApi::debug_generate_blocks`] |
//! | `debug_update_object(update)` | [`DebugApi::debug_update_object`] |
//! | `debug_stream_json_objects(filename)` | [`DebugApi::debug_stream_json_objects`] |
//! | `debug_stream_json_objects_flush()` | [`DebugApi::debug_stream_json_objects_flush`] |
//!
//! The C++ declares the API with
//! `FC_API(graphene::debug_witness::debug_api, (debug_push_blocks) ...)`, which
//! is [`DebugApi::api_methods`].
//!
//! ## Deliberate differences
//!
//! - `debug_api` is normally reached through `login_api::debug()` in
//!   `app-core`, but that method returns `NotImplemented` because the API type
//!   lives here; the embedder constructs [`DebugApi`] directly and registers it
//!   with its RPC layer. The plugin itself is registered through
//!   [`Application::register_plugin`].
//! - The C++ `debug_api_impl` stores `application&` and fetches the plugin
//!   with `get_plugin<debug_witness_plugin>("debug_witness")`; here the API
//!   stores an [`Application`] handle and does the same through
//!   [`Application::get_plugin`].
//! - Exceptions become [`DebugWitnessError`].

use std::path::Path;

use app_core::application::Application;
use app_core::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use app_core::database_api::ApiError;
use app_core::plugin::PluginPtr;
use chain_core::block_database::BlockDatabase;
use chain_core::database::Database;
use chain_core::governance::WitnessObject;
use chain_core::prelude::ToVariant;
use fc_base::variant::{FromVariant, Variant};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use platform_crypto::ecc::PrivateKey;
use protocol::types::public_key::PublicKeyType;
use util_misc::key_conversion::wif_to_key;

use crate::debug_witness::{DebugWitnessError, DebugWitnessPlugin};

/// The C++ `debug_api` name.
pub const API_NAME: &str = "debug_api";

/// `graphene::debug_witness::debug_api`.
pub struct DebugApi {
    app: Application,
}

impl DebugApi {
    /// `debug_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        DebugApi { app: app.clone() }
    }

    /// The application the API drives.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// The methods of the C++ `FC_API` declaration, in order.
    pub fn api_methods() -> &'static [&'static str] {
        &[
            "debug_push_blocks",
            "debug_generate_blocks",
            "debug_update_object",
            "debug_stream_json_objects",
            "debug_stream_json_objects_flush",
        ]
    }

    /// `get_plugin()`: the active `debug_witness` plugin.
    pub fn get_plugin(&self) -> Result<PluginPtr, DebugWitnessError> {
        self.app
            .get_plugin("debug_witness")
            .ok_or_else(|| DebugWitnessError::UnknownPlugin("debug_witness".to_string()))
    }

    /// Run `f` with the plugin's concrete type.
    fn with_plugin<R>(
        &self,
        f: impl FnOnce(&mut DebugWitnessPlugin) -> Result<R, DebugWitnessError>,
    ) -> Result<R, DebugWitnessError> {
        let plugin = self.get_plugin()?;
        let mut borrowed = plugin.borrow_mut();
        let plugin = borrowed
            .as_any_mut()
            .downcast_mut::<DebugWitnessPlugin>()
            .ok_or(DebugWitnessError::WrongPluginType("debug_witness"))?;
        f(plugin)
    }

    /// `debug_push_blocks(src_filename, count)`: push blocks from an existing
    /// block database.
    ///
    /// The C++ does nothing when `count` is zero or the path is not a
    /// directory. Blocks are pushed with `skip_nothing`; a block that fails to
    /// push is logged and the loop continues.
    pub fn debug_push_blocks(
        &self,
        src_filename: &str,
        count: u32,
    ) -> Result<(), DebugWitnessError> {
        if count == 0 {
            return Ok(());
        }
        let src_path = Path::new(src_filename);
        if !src_path.is_dir() {
            return Ok(());
        }
        fc_base::fc_ilog!(
            fc_base::log::logger::Logger::get("default"),
            "Loading ${n} from block_database ${fn}",
            ("n", count.to_string()),
            ("fn", src_filename.to_string())
        );
        let mut block_db = BlockDatabase::new();
        block_db.open(src_path)?;

        let result = self
            .app
            .with_chain_database_mut(|db| -> Result<(), DebugWitnessError> {
                let first_block = db.head_block_num() + 1;
                for i in 0..count {
                    let Some(block) = block_db.fetch_by_number(first_block + i) else {
                        fc_base::fc_wlog!(
                            fc_base::log::logger::Logger::get("default"),
                            "Block database ${fn} only contained ${i} of ${n} requested blocks",
                            ("i", i.to_string()),
                            ("n", count.to_string()),
                            ("fn", src_filename.to_string())
                        );
                        return Ok(());
                    };
                    match db.push_block(&block, Database::SKIP_NOTHING) {
                        Ok(_) => {}
                        Err(error) => {
                            fc_base::fc_elog!(
                                fc_base::log::logger::Logger::get("default"),
                                "Got exception pushing block ${bn} : ${bid} (${i} of ${n})",
                                ("bn", block.header.block_num().to_string()),
                                (
                                    "bid",
                                    block
                                        .header
                                        .id()
                                        .map(|id| id.to_string())
                                        .unwrap_or_default()
                                ),
                                ("i", i.to_string()),
                                ("n", count.to_string())
                            );
                            fc_base::fc_elog!(
                                fc_base::log::logger::Logger::get("default"),
                                "Exception backtrace: ${bt}",
                                ("bt", error.to_string())
                            );
                        }
                    }
                }
                fc_base::fc_ilog!(
                    fc_base::log::logger::Logger::get("default"),
                    "Completed loading block_database successfully"
                );
                Ok(())
            });
        match result {
            Some(result) => result,
            None => Err(DebugWitnessError::NoDatabase),
        }
    }

    /// `debug_generate_blocks(debug_key, count)`: generate blocks signed with
    /// the debug key, replacing the scheduled witness's key when needed.
    pub fn debug_generate_blocks(
        &self,
        debug_key: &str,
        count: u32,
    ) -> Result<(), DebugWitnessError> {
        if count == 0 {
            return Ok(());
        }

        let debug_private_key = wif_to_key(debug_key)
            .and_then(|secret| PrivateKey::from_bytes(&secret))
            .ok_or_else(|| DebugWitnessError::Assert("debug_private_key.valid()".to_string()))?;
        let debug_public_key = PublicKeyType::new(fc_crypto::ecc::PublicKeyData(
            debug_private_key.get_public_key().serialize(),
        ));
        let protocol_debug_key =
            protocol::core::transaction::PrivateKey(debug_private_key.get_secret());

        let result = self
            .app
            .with_chain_database_mut(|db| -> Result<(), DebugWitnessError> {
                for _ in 0..count {
                    let scheduled_witness = db.get_scheduled_witness(1)?;
                    let scheduled_time = db.get_slot_time(1)?;
                    let scheduled_key = db
                        .get::<WitnessObject>(scheduled_witness.to_object_id())?
                        .signing_key;
                    if scheduled_key.key_data != debug_public_key.key_data.0 {
                        fc_base::fc_ilog!(
                            fc_base::log::logger::Logger::get("default"),
                            "Modified key for witness ${w}",
                            ("w", scheduled_witness.to_string())
                        );
                        let mut update = MutableVariantObject::new();
                        update
                            .set("_action", fc_base::variant::Variant::from("update"))
                            .set(
                                "id",
                                scheduled_witness.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
                            )
                            .set(
                                "signing_key",
                                debug_public_key.to_variant(GRAPHENE_MAX_NESTED_OBJECTS)?,
                            );
                        db.debug_update(update.into_object())?;
                    }
                    db.generate_block(
                        scheduled_time,
                        scheduled_witness,
                        &protocol_debug_key,
                        Database::SKIP_NOTHING,
                    )?;
                }
                Ok(())
            });
        match result {
            Some(result) => result,
            None => Err(DebugWitnessError::NoDatabase),
        }
    }

    /// `debug_update_object(update)`: edit database objects through
    /// `database::debug_update`.
    pub fn debug_update_object(&self, update: VariantObject) -> Result<(), DebugWitnessError> {
        let result = self
            .app
            .with_chain_database_mut(|db| db.debug_update(update));
        match result {
            Some(result) => Ok(result?),
            None => Err(DebugWitnessError::NoDatabase),
        }
    }

    /// `debug_stream_json_objects(filename)`: start streaming object changes
    /// to a file.
    pub fn debug_stream_json_objects(&self, filename: &str) -> Result<(), DebugWitnessError> {
        self.with_plugin(|plugin| plugin.set_json_object_stream(Path::new(filename)))
    }

    /// `debug_stream_json_objects_flush()`.
    pub fn debug_stream_json_objects_flush(&self) -> Result<(), DebugWitnessError> {
        self.with_plugin(DebugWitnessPlugin::flush_json_object_stream)
    }

    /// `fc::api<debug_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, DebugWitnessError> {
        let string_arg = |value: Option<&Variant>| {
            String::from_variant(value.unwrap_or(&Variant::Null), GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(DebugWitnessError::Variant)
        };
        let u32_arg = |value: Option<&Variant>| -> Result<u32, DebugWitnessError> {
            let number = u64::from_variant(value.unwrap_or(&Variant::Null), GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(DebugWitnessError::Variant)?;
            u32::try_from(number)
                .map_err(|_| DebugWitnessError::Assert("count is out of range".to_string()))
        };

        match method {
            "debug_push_blocks" => {
                let filename = string_arg(args.first())?;
                let count = u32_arg(args.get(1))?;
                self.debug_push_blocks(&filename, count)?;
                Ok(Variant::Null)
            }
            "debug_generate_blocks" => {
                let debug_key = string_arg(args.first())?;
                let count = u32_arg(args.get(1))?;
                self.debug_generate_blocks(&debug_key, count)?;
                Ok(Variant::Null)
            }
            "debug_update_object" => {
                let update = VariantObject::from_variant(
                    args.first().unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(DebugWitnessError::Variant)?;
                self.debug_update_object(update)?;
                Ok(Variant::Null)
            }
            "debug_stream_json_objects" => {
                let filename = string_arg(args.first())?;
                self.debug_stream_json_objects(&filename)?;
                Ok(Variant::Null)
            }
            "debug_stream_json_objects_flush" => {
                self.debug_stream_json_objects_flush()?;
                Ok(Variant::Null)
            }
            other => Err(DebugWitnessError::Assert(format!("unknown method {other}"))),
        }
    }
}

impl app_core::api::DebugApiSource for DebugApi {
    fn call(&self, method: &str, args: &[Variant]) -> Result<Variant, ApiError> {
        self.call_method(method, args)
            .map_err(|error| ApiError::assert(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use app_core::plugin::PluginRegistry;

    use crate::debug_witness::DebugWitnessPlugin;

    fn application() -> Application {
        Application::new()
    }

    #[test]
    fn api_methods_match_the_fc_api_declaration() {
        assert_eq!(
            DebugApi::api_methods(),
            &[
                "debug_push_blocks",
                "debug_generate_blocks",
                "debug_update_object",
                "debug_stream_json_objects",
                "debug_stream_json_objects_flush",
            ]
        );
        assert_eq!(API_NAME, "debug_api");
    }

    #[test]
    fn get_plugin_requires_the_active_plugin() {
        let app = application();
        let api = DebugApi::new(&app);
        assert!(matches!(
            api.get_plugin(),
            Err(DebugWitnessError::UnknownPlugin(name)) if name == "debug_witness"
        ));
        let mut registry = PluginRegistry::new();
        let _ = &mut registry;
        // Register through the application so that the registry inside it is
        // used.
        app.register_plugin(
            Box::new(DebugWitnessPlugin::new(
                app_core::plugin::ApplicationHandle::new(&app),
            )),
            true,
        )
        .unwrap();
        assert!(api.get_plugin().is_ok());
    }

    #[test]
    fn count_zero_is_a_no_op() {
        let app = application();
        let api = DebugApi::new(&app);
        api.debug_push_blocks("unused", 0).unwrap();
        api.debug_generate_blocks("unused", 0).unwrap();
    }

    #[test]
    fn nonexistent_block_directory_is_a_no_op() {
        let app = application();
        let api = DebugApi::new(&app);
        api.debug_push_blocks("/nonexistent/blocks", 3).unwrap();
    }
}
