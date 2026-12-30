//! Port of
//! `libraries/plugins/custom_operations/include/graphene/custom_operations/custom_objects.hpp`.
//!
//! The plugin owns one object type in its own space: [`AccountStorageObject`]
//! stores a JSON value under an `(account, catalog, key)` triple. The C++
//! declares five secondary boost indices beside the primary one; here each
//! becomes a field of [`AccountStorageIndices`], with the composite keys as
//! tuples.

use db_core::generic_index::ById;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use fc_io::raw_variant::{Variant as RawVariant, VariantObject as RawVariantObject};
use protocol::types::ids::AccountId;
use protocol::types::object_id::{ObjectIdKind, ObjectIdType, TypedObjectId};

/// `fc::variant` as a database field: JSON through [`Variant`], and the
/// `fc::raw` dynamic-value encoding through [`RawVariant`].
///
/// `fc-io` has its own dynamic value for the raw encoding, separate from
/// `fc-base`'s JSON value, so a stored `optional<variant>` needs this small
/// bridge. The C++ has one `fc::variant` for both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredVariant(pub Variant);

impl StoredVariant {
    /// The JSON value.
    pub fn value(&self) -> &Variant {
        &self.0
    }
}

impl ToVariant for StoredVariant {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        self.0.to_variant(max_depth)
    }
}

impl FromVariant for StoredVariant {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        Ok(StoredVariant(Variant::from_variant(value, max_depth)?))
    }
}

impl Pack for StoredVariant {
    fn pack<W: std::io::Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        to_raw_variant(&self.0).pack(stream, depth)
    }
}

impl Unpack for StoredVariant {
    fn unpack<R: std::io::Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(StoredVariant(from_raw_variant(RawVariant::unpack(
            stream, depth,
        )?)))
    }
}

/// The `fc-base` JSON value as the `fc-io` raw value.
fn to_raw_variant(value: &Variant) -> RawVariant {
    match value {
        Variant::Null => RawVariant::Null,
        Variant::Int64(value) => RawVariant::Int64(*value),
        Variant::Uint64(value) => RawVariant::Uint64(*value),
        Variant::Double(value) => RawVariant::Double(*value),
        Variant::Bool(value) => RawVariant::Bool(*value),
        Variant::String(value) => RawVariant::String(value.clone()),
        Variant::Array(items) => {
            RawVariant::Array(items.iter().map(to_raw_variant).collect())
        }
        Variant::Object(object) => {
            let mut raw = RawVariantObject::new();
            for entry in object.entries() {
                raw.set(entry.key().to_string(), to_raw_variant(entry.value()));
            }
            RawVariant::Object(raw)
        }
        Variant::Blob(bytes) => RawVariant::Blob(bytes.as_slice().to_vec()),
    }
}

/// The `fc-io` raw value as the `fc-base` JSON value.
fn from_raw_variant(value: RawVariant) -> Variant {
    match value {
        RawVariant::Null => Variant::Null,
        RawVariant::Int64(value) => Variant::Int64(value),
        RawVariant::Uint64(value) => Variant::Uint64(value),
        RawVariant::Double(value) => Variant::Double(value),
        RawVariant::Bool(value) => Variant::Bool(value),
        RawVariant::String(value) => Variant::String(value),
        RawVariant::Array(items) => {
            Variant::Array(items.into_iter().map(from_raw_variant).collect())
        }
        RawVariant::Object(object) => {
            let mut json = MutableVariantObject::new();
            for (key, value) in object.entries() {
                json.set(key.clone(), from_raw_variant(value.clone()));
            }
            Variant::Object(json.into_object())
        }
        RawVariant::Blob(bytes) => Variant::Blob(fc_base::variant::Blob::from_bytes(bytes)),
    }
}

/// `CUSTOM_OPERATIONS_SPACE_ID`: the plugin's object space.
pub const CUSTOM_OPERATIONS_SPACE_ID: u8 = 7;

/// `CUSTOM_OPERATIONS_MAX_KEY_SIZE`: the longest catalog or key, in bytes.
pub const CUSTOM_OPERATIONS_MAX_KEY_SIZE: usize = 200;

/// `custom_operations_object_types::account_map`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountStorageKind;

impl ObjectIdKind for AccountStorageKind {
    const SPACE: u8 = CUSTOM_OPERATIONS_SPACE_ID;
    const TYPE: u8 = 0;
    const NAME: &'static str = "account_storage";
}

/// `account_storage_id_type`.
pub type AccountStorageId = TypedObjectId<AccountStorageKind>;

chain_core::chain_object! {
    /// `account_storage_object`: one stored key of an account's catalog.
    pub struct AccountStorageObject: AccountStorageKind {
        account: AccountId,
        catalog: String,
        key: String,
        value: Option<StoredVariant>,
    }
}

/// The composite key of `by_account_catalog_key`.
pub type AccountCatalogKey = (AccountId, String, String);
/// The composite key of `by_account_catalog`.
pub type AccountCatalogIdKey = (AccountId, String, ObjectIdType);
/// The composite key of `by_account`.
pub type AccountIdKey = (AccountId, ObjectIdType);
/// The composite key of `by_catalog_key`.
pub type CatalogKeyIdKey = (String, String, ObjectIdType);
/// The composite key of `by_catalog`.
pub type CatalogIdKey = (String, ObjectIdType);

chain_core::index_spec!(
    ByAccountCatalogKey for AccountStorageObject: AccountCatalogKey,
    OrderedUnique,
    "by_account_catalog_key",
    |o| (o.account, o.catalog.clone(), o.key.clone())
);

chain_core::index_spec!(
    ByAccountCatalog for AccountStorageObject: AccountCatalogIdKey,
    OrderedUnique,
    "by_account_catalog",
    |o| (o.account, o.catalog.clone(), o.base.id)
);

chain_core::index_spec!(
    ByAccount for AccountStorageObject: AccountIdKey,
    OrderedUnique,
    "by_account",
    |o| (o.account, o.base.id)
);

chain_core::index_spec!(
    ByCatalogKey for AccountStorageObject: CatalogKeyIdKey,
    OrderedUnique,
    "by_catalog_key",
    |o| (o.catalog.clone(), o.key.clone(), o.base.id)
);

chain_core::index_spec!(
    ByCatalog for AccountStorageObject: CatalogIdKey,
    OrderedUnique,
    "by_catalog",
    |o| (o.catalog.clone(), o.base.id)
);

db_core::multi_index! {
    /// `account_storage_multi_idx_type`.
    pub struct AccountStorageIndices for AccountStorageObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account_catalog_key: ordered_unique<AccountCatalogKey> = ByAccountCatalogKey,
        by_account_catalog: ordered_unique<AccountCatalogIdKey> = ByAccountCatalog,
        by_account: ordered_unique<AccountIdKey> = ByAccount,
        by_catalog_key: ordered_unique<CatalogKeyIdKey> = ByCatalogKey,
        by_catalog: ordered_unique<CatalogIdKey> = ByCatalog,
    }
}

/// `account_storage_index`.
db_core::concrete_generic_index!(AccountStorageIndex, AccountStorageObject, AccountStorageIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use db_core::generic_index::MultiIndex;

    #[test]
    fn the_object_has_space_seven_type_zero() {
        let object = AccountStorageObject::default();
        assert_eq!(object.base.id.to_string(), "7.0.0");
        assert_eq!(AccountStorageKind::SPACE, 7);
        assert_eq!(AccountStorageKind::TYPE, 0);
        assert_eq!(AccountStorageId::new(3).unwrap().to_string(), "7.0.3");
    }

    #[test]
    fn every_secondary_index_is_built_from_its_key() {
        let account = AccountId::new(1).unwrap();
        let mut object = AccountStorageObject::default();
        object.base.id = ObjectIdType::new(7, 0, 4).unwrap();
        object.account = account;
        object.catalog = "catalog".to_string();
        object.key = "key".to_string();

        let mut indices = AccountStorageIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();

        assert_eq!(
            indices
                .by_account_catalog_key
                .find(&(account, "catalog".to_string(), "key".to_string()))
                .copied(),
            Some(id)
        );
        assert_eq!(
            indices
                .by_account_catalog
                .find(&(account, "catalog".to_string(), id))
                .copied(),
            Some(id)
        );
        assert_eq!(indices.by_account.find(&(account, id)).copied(), Some(id));
        assert_eq!(
            indices
                .by_catalog_key
                .find(&("catalog".to_string(), "key".to_string(), id))
                .copied(),
            Some(id)
        );
        assert_eq!(
            indices.by_catalog.find(&("catalog".to_string(), id)).copied(),
            Some(id)
        );

        // The (account, catalog, key) index is unique.
        let mut duplicate = object;
        duplicate.base.id = ObjectIdType::new(7, 0, 5).unwrap();
        assert!(indices.insert_object(duplicate).is_err());
    }
}
