//! Port of `custom_operations_api::get_storage_info` from
//! `libraries/app/api.cpp`.
//!
//! The API class itself lives in `app-core`; this is the query it performs,
//! kept beside the index it reads (`account_storage_index` belongs to this
//! plugin). A caller with the database and the application options can run it
//! directly.
//!
//! The six index selections and their prefix bounds follow the C++ tuple
//! arguments of `database_api_helper::get_objects_by_x`:
//!
//! | account | catalog | key | index |
//! |---|---|---|---|
//! | yes | yes | yes | `by_account_catalog_key` |
//! | yes | yes | no | `by_account_catalog` |
//! | yes | no | no | `by_account` |
//! | no | yes | yes | `by_catalog_key` |
//! | no | yes | no | `by_catalog` |
//! | no | no | no | `by_id` |
//!
//! A key without a catalog is rejected, as in the C++ `FC_ASSERT`. One C++
//! quirk is kept: for `by_account_catalog_key` the `start_id` is not part of
//! the index key, so it does not restrict the range.

use app_core::api::CustomOperationsApiSource;
use app_core::application::{Application, ApplicationOptions};
use app_core::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use app_core::database_api::{ApiError, DatabaseApiHelper};
use app_core::plugin::PluginError;
use chain_core::database::Database;
use chain_core::prelude::AbstractObject;
use fc_base::variant::{ToVariant, Variant};
use protocol::types::object_id::ObjectIdType;

use crate::custom_objects::{AccountStorageId, AccountStorageIndex, AccountStorageObject};

/// `get_storage_info(account_name_or_id, catalog, key, limit, start_id)`.
#[allow(clippy::too_many_arguments)]
pub fn get_storage_info(
    db: &Database,
    options: &ApplicationOptions,
    account_name_or_id: Option<&str>,
    catalog: Option<&str>,
    key: Option<&str>,
    limit: Option<u32>,
    start_id: Option<AccountStorageId>,
) -> Result<Vec<AccountStorageObject>, PluginError> {
    let helper = DatabaseApiHelper::new(db, Some(options));
    let index = db
        .get_index_type::<AccountStorageIndex>()
        .map_err(|error| PluginError::assert(format!("{error}")))?;

    if let Some(account_name_or_id) = account_name_or_id {
        let account = helper
            .get_account_from_string(account_name_or_id, true)
            .map_err(|error| PluginError::assert(format!("{error}")))?
            .ok_or_else(|| PluginError::assert("no such account"))?;
        let account_id = account.get_id();
        if let Some(catalog) = catalog {
            if let Some(key) = key {
                return helper
                    .get_objects_by_x(
                        |options| options.api_limit_get_storage_info,
                        index,
                        limit,
                        start_id,
                        |indices| &indices.by_account_catalog_key,
                        // The C++ passes the start id as a fourth tuple
                        // element, which this three-part key ignores.
                        |_start| (account_id, catalog.to_string(), key.to_string()),
                        |value| {
                            value.0 == account_id
                                && value.1 == catalog
                                && value.2 == key
                        },
                    )
                    .map_err(|error| PluginError::assert(format!("{error}")));
            }
            return helper
                .get_objects_by_x(
                    |options| options.api_limit_get_storage_info,
                    index,
                    limit,
                    start_id,
                    |indices| &indices.by_account_catalog,
                    |start| (account_id, catalog.to_string(), start.to_object_id()),
                    |value| value.0 == account_id && value.1 == catalog,
                )
                .map_err(|error| PluginError::assert(format!("{error}")));
        }
        if key.is_some() {
            return Err(PluginError::assert(
                "Can not specify key if catalog is not specified",
            ));
        }
        return helper
            .get_objects_by_x(
                |options| options.api_limit_get_storage_info,
                index,
                limit,
                start_id,
                |indices| &indices.by_account,
                |start| (account_id, start.to_object_id()),
                |value| value.0 == account_id,
            )
            .map_err(|error| PluginError::assert(format!("{error}")));
    }

    if let Some(catalog) = catalog {
        if let Some(key) = key {
            return helper
                .get_objects_by_x(
                    |options| options.api_limit_get_storage_info,
                    index,
                    limit,
                    start_id,
                    |indices| &indices.by_catalog_key,
                    |start| (catalog.to_string(), key.to_string(), start.to_object_id()),
                    |value| value.0 == catalog && value.1 == key,
                )
                .map_err(|error| PluginError::assert(format!("{error}")));
        }
        return helper
            .get_objects_by_x(
                |options| options.api_limit_get_storage_info,
                index,
                limit,
                start_id,
                |indices| &indices.by_catalog,
                |start| (catalog.to_string(), start.to_object_id()),
                |value| value.0 == catalog,
            )
            .map_err(|error| PluginError::assert(format!("{error}")));
    }

    if key.is_some() {
        return Err(PluginError::assert(
            "Can not specify key if catalog is not specified",
        ));
    }
    helper
        .get_objects_by_x(
            |options| options.api_limit_get_storage_info,
            index,
            limit,
            start_id,
            |indices| &indices.by_id,
            |start| start.to_object_id(),
            |_| true,
        )
        .map_err(|error| PluginError::assert(format!("{error}")))
}

/// The application-level provider registered by the custom-operations plugin.
pub struct CustomOperationsApiSourceImpl {
    app: Application,
}

impl CustomOperationsApiSourceImpl {
    /// Build the provider for `app`.
    pub fn new(app: Application) -> Self {
        Self { app }
    }
}

impl CustomOperationsApiSource for CustomOperationsApiSourceImpl {
    fn get_storage_info(
        &self,
        account_name_or_id: Option<&str>,
        catalog: Option<&str>,
        key: Option<&str>,
        limit: Option<u32>,
        start_id: Option<ObjectIdType>,
    ) -> Result<Vec<Variant>, ApiError> {
        let start = match start_id {
            Some(id) => Some(
                AccountStorageId::from_object_id(id)
                    .map_err(|error| ApiError::assert(error.to_string()))?,
            ),
            None => None,
        };
        let options = self.app.get_options();
        self.app
            .with_chain_database(|db| {
                let objects = get_storage_info(
                    db,
                    &options,
                    account_name_or_id,
                    catalog,
                    key,
                    limit,
                    start,
                )
                .map_err(|error| ApiError::assert(error.to_string()))?;
                objects
                    .iter()
                    .map(|object| {
                        object
                            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                            .map_err(ApiError::Variant)
                    })
                    .collect()
            })
            .unwrap_or_else(|| Err(ApiError::assert("chain database is not operational")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chain_core::account::AccountObject;

    fn database() -> Database {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        db.create::<AccountObject, _>(|account| account.name = "alice".to_string())
            .unwrap();
        for (catalog, key) in [("cat", "a"), ("cat", "b"), ("other", "a")] {
            db.create::<AccountStorageObject, _>(|object| {
                object.account = protocol::types::ids::AccountId::new(0).unwrap();
                object.catalog = catalog.to_string();
                object.key = key.to_string();
                object.value = None;
            })
            .unwrap();
        }
        db
    }

    fn ids(objects: &[AccountStorageObject]) -> Vec<String> {
        objects.iter().map(|object| object.base.id.to_string()).collect()
    }

    #[test]
    fn queries_by_account_catalog_and_key() {
        let db = database();
        let options = ApplicationOptions::get_default();

        // Account, catalog and key: the exact object.
        let objects = get_storage_info(
            &db,
            &options,
            Some("1.2.0"),
            Some("cat"),
            Some("b"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(ids(&objects), vec!["7.0.1"]);

        // Account and catalog.
        let objects = get_storage_info(
            &db,
            &options,
            Some("alice"),
            Some("cat"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(ids(&objects), vec!["7.0.0", "7.0.1"]);

        // Account only.
        let objects = get_storage_info(&db, &options, Some("1.2.0"), None, None, None, None)
            .unwrap();
        assert_eq!(ids(&objects), vec!["7.0.0", "7.0.1", "7.0.2"]);
    }

    #[test]
    fn queries_by_catalog_and_key_without_account() {
        let db = database();
        let options = ApplicationOptions::get_default();

        let objects =
            get_storage_info(&db, &options, None, Some("cat"), Some("a"), None, None).unwrap();
        assert_eq!(ids(&objects), vec!["7.0.0"]);

        let objects = get_storage_info(&db, &options, None, Some("cat"), None, None, None).unwrap();
        assert_eq!(ids(&objects), vec!["7.0.0", "7.0.1"]);

        // Unconditionally, paged by id.
        let objects = get_storage_info(&db, &options, None, None, None, Some(2), None).unwrap();
        assert_eq!(ids(&objects), vec!["7.0.0", "7.0.1"]);
        let objects = get_storage_info(
            &db,
            &options,
            None,
            None,
            None,
            Some(2),
            Some(AccountStorageId::new(1).unwrap()),
        )
        .unwrap();
        assert_eq!(ids(&objects), vec!["7.0.1", "7.0.2"]);
    }

    #[test]
    fn a_key_without_a_catalog_is_rejected() {
        let db = database();
        let options = ApplicationOptions::get_default();
        let error = get_storage_info(&db, &options, None, None, Some("a"), None, None).unwrap_err();
        assert!(error.to_string().contains("Can not specify key"));
        let error =
            get_storage_info(&db, &options, Some("1.2.0"), None, Some("a"), None, None)
                .unwrap_err();
        assert!(error.to_string().contains("Can not specify key"));
    }

    #[test]
    fn the_limit_cannot_exceed_the_configured_one() {
        let db = database();
        let options = ApplicationOptions::get_default();
        let too_many = options.api_limit_get_storage_info + 1;
        let error =
            get_storage_info(&db, &options, None, None, None, Some(too_many), None).unwrap_err();
        assert!(error.to_string().contains("limit can not be greater"));
    }
}
