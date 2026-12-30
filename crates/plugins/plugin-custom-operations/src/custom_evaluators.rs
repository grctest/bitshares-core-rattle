//! Port of
//! `libraries/plugins/custom_operations/include/graphene/custom_operations/custom_evaluators.hpp`
//! and `custom_evaluators.cpp`.
//!
//! [`CustomGenericEvaluator`] applies one [`AccountStorageMap`] to the
//! plugin's object index: it removes entries, or creates and updates them,
//! returning the ids of the objects it touched.

use chain_core::database::Database;
use fc_io::json;
use protocol::types::ids::AccountId;
use protocol::types::object_id::ObjectIdType;

use crate::custom_objects::{
    AccountStorageIndex, AccountStorageObject, StoredVariant, CUSTOM_OPERATIONS_MAX_KEY_SIZE,
};
use crate::custom_operations::{AccountStorageMap, Error};

/// `custom_generic_evaluator`: the storage evaluator for one account.
///
/// The C++ keeps a `database*`; the Rust port borrows the database for the
/// evaluator's lifetime.
pub struct CustomGenericEvaluator<'a> {
    /// The database the operation is applied to.
    pub db: &'a mut Database,
    /// The account whose storage is written.
    pub account: AccountId,
}

impl<'a> CustomGenericEvaluator<'a> {
    /// `custom_generic_evaluator(db, account)`.
    pub fn new(db: &'a mut Database, account: AccountId) -> Self {
        CustomGenericEvaluator { db, account }
    }

    /// The id of the stored entry with this catalog and key, if it exists.
    fn find(&self, catalog: &str, key: &str) -> Result<Option<ObjectIdType>, Error> {
        let index = self.db.get_index_type::<AccountStorageIndex>()?;
        Ok(index
            .indices()
            .by_account_catalog_key
            .find(&(self.account, catalog.to_string(), key.to_string()))
            .copied())
    }

    /// `do_apply(op)`: apply the storage operation, returning the ids of the
    /// created, modified or removed objects.
    ///
    /// A key longer than [`CUSTOM_OPERATIONS_MAX_KEY_SIZE`] is skipped with a
    /// warning, as is an entry whose JSON value does not parse. The C++
    /// catches `fc::parse_error_exception` around its create/modify; the port
    /// parses first so a failure leaves the object untouched.
    pub fn do_apply(&mut self, op: &AccountStorageMap) -> Result<Vec<ObjectIdType>, Error> {
        let mut results = Vec::with_capacity(op.key_values.len());

        if op.remove {
            for (key, _) in op.key_values.iter() {
                if let Some(id) = self.find(&op.catalog, key)? {
                    results.push(id);
                    self.db.remove(id)?;
                }
            }
        } else {
            for (key, value) in op.key_values.iter() {
                if key.len() > CUSTOM_OPERATIONS_MAX_KEY_SIZE {
                    eprintln!(
                        "Key can't be bigger than {CUSTOM_OPERATIONS_MAX_KEY_SIZE} characters"
                    );
                    continue;
                }
                let existing = self.find(&op.catalog, key)?;
                let parsed = match value {
                    Some(text) => match json::from_string(text) {
                        Ok(parsed) => Some(StoredVariant(parsed)),
                        // The C++ catches the parse error and logs it.
                        Err(json::Error::Parse(message)) => {
                            eprintln!("{message}");
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    },
                    None => None,
                };
                let account = self.account;
                let catalog = op.catalog.clone();
                let key = key.clone();
                match existing {
                    None => {
                        let id = self.db.create::<AccountStorageObject, _>(|aso| {
                            aso.account = account;
                            aso.catalog = catalog;
                            aso.key = key;
                            aso.value = parsed;
                        })?;
                        results.push(id);
                    }
                    Some(id) => {
                        self.db.modify::<AccountStorageObject, _>(id, |aso| {
                            aso.value = parsed;
                        })?;
                        results.push(id);
                    }
                }
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::auth::compat::FlatMap;

    fn operation(
        catalog: &str,
        remove: bool,
        entries: &[(&str, Option<&str>)],
    ) -> AccountStorageMap {
        let mut key_values = FlatMap::new();
        for (key, value) in entries {
            key_values.insert(key.to_string(), value.map(str::to_string));
        }
        AccountStorageMap {
            remove,
            catalog: catalog.to_string(),
            key_values,
        }
    }

    fn database_with_storage() -> Database {
        let mut db = Database::new();
        db.add_index::<AccountStorageIndex>().unwrap();
        db
    }

    #[test]
    fn insert_update_and_remove() {
        let mut db = database_with_storage();
        let account = AccountId::new(1).unwrap();

        // Insert two entries.
        let mut evaluator = CustomGenericEvaluator::new(&mut db, account);
        let ids = evaluator
            .do_apply(&operation(
                "cat",
                false,
                &[("a", Some("{\"x\":1}")), ("b", None)],
            ))
            .unwrap();
        assert_eq!(ids.len(), 2);

        // They are stored under the account and catalog.
        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        let a = index
            .indices()
            .by_account_catalog_key
            .find(&(account, "cat".to_string(), "a".to_string()))
            .copied()
            .unwrap();
        assert_eq!(a, ids[0]);
        let stored = index.indices().get(a).unwrap();
        assert_eq!(
            stored.value.as_ref().unwrap().value().get_object().unwrap().get("x").unwrap().as_int64().unwrap(),
            1
        );

        // Updating an existing key keeps the id.
        let mut evaluator = CustomGenericEvaluator::new(&mut db, account);
        let updated = evaluator
            .do_apply(&operation("cat", false, &[("a", Some("{\"x\":2}"))]))
            .unwrap();
        assert_eq!(updated, vec![a]);
        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        assert_eq!(
            index.indices().get(a).unwrap().value.as_ref().unwrap().value().get_object().unwrap().get("x").unwrap().as_int64().unwrap(),
            2
        );

        // Removing deletes the entry and reports its id.
        let mut evaluator = CustomGenericEvaluator::new(&mut db, account);
        let removed = evaluator
            .do_apply(&operation("cat", true, &[("a", None)]))
            .unwrap();
        assert_eq!(removed, vec![a]);
        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        assert!(index.indices().get(a).is_none());
    }

    #[test]
    fn a_long_key_and_a_bad_value_are_skipped() {
        let mut db = database_with_storage();
        let account = AccountId::new(2).unwrap();
        let long_key = "k".repeat(CUSTOM_OPERATIONS_MAX_KEY_SIZE + 1);

        let mut evaluator = CustomGenericEvaluator::new(&mut db, account);
        let ids = evaluator
            .do_apply(&operation(
                "cat",
                false,
                &[(long_key.as_str(), None), ("bad", Some("{not json"))],
            ))
            .unwrap();
        assert!(ids.is_empty());
        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        assert!(index.indices().is_empty());
    }

    #[test]
    fn entries_are_scoped_by_account() {
        let mut db = database_with_storage();
        let alice = AccountId::new(3).unwrap();
        let bob = AccountId::new(4).unwrap();

        let mut evaluator = CustomGenericEvaluator::new(&mut db, alice);
        evaluator
            .do_apply(&operation("cat", false, &[("k", None)]))
            .unwrap();

        // Bob has no entry with the same catalog and key.
        let mut evaluator = CustomGenericEvaluator::new(&mut db, bob);
        let ids = evaluator
            .do_apply(&operation("cat", true, &[("k", None)]))
            .unwrap();
        assert!(ids.is_empty());

        let index = db.get_index_type::<AccountStorageIndex>().unwrap();
        assert!(index
            .indices()
            .by_account_catalog_key
            .find(&(alice, "cat".to_string(), "k".to_string()))
            .is_some());
    }
}
