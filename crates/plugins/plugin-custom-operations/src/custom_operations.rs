//! Port of
//! `libraries/plugins/custom_operations/include/graphene/custom_operations/custom_operations.hpp`
//! and `custom_operations.cpp`.
//!
//! [`AccountStorageMap`] is the plugin's own operation payload: it stores or
//! removes `(key, optional JSON value)` pairs in one catalog of an account.
//! [`CustomPluginOperation`] is the C++ `static_variant` that a
//! `custom_operation`'s opaque `data` field unpacks to; it currently has the
//! one alternative, like the C++ typedef.
//!
//! The C++ throws `fc::exception`s; here they become [`Error`], keeping the
//! cases distinguishable.

use std::io::{Read, Write};

use fc_base::variant::{check_max_depth, FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use fc_io::varint::UnsignedInt;
use protocol::auth::compat::FlatMap;

use crate::custom_objects::CUSTOM_OPERATIONS_MAX_KEY_SIZE;

/// A failure of the custom operations plugin's operation handling.
#[derive(Debug)]
pub enum Error {
    /// An `FC_ASSERT` failure.
    Assert(String),
    /// An `fc::json` parse or serialization failure.
    Json(fc_io::json::Error),
    /// A variant conversion failure.
    Variant(VariantError),
    /// An `fc::raw` encoding failure.
    Pack(PackError),
    /// An object database failure.
    Index(db_core::index::IndexError),
    /// An I/O failure.
    Io(std::io::Error),
}

impl Error {
    /// A plain `FC_ASSERT` failure.
    pub fn assert(message: impl Into<String>) -> Self {
        Error::Assert(message.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Assert(message) => write!(f, "assert_exception: {message}"),
            Error::Json(error) => write!(f, "{error}"),
            Error::Variant(error) => write!(f, "{}", error.message()),
            Error::Pack(error) => write!(f, "pack error: {error:?}"),
            Error::Index(error) => write!(f, "index error: {error}"),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<fc_io::json::Error> for Error {
    fn from(error: fc_io::json::Error) -> Self {
        Error::Json(error)
    }
}

impl From<VariantError> for Error {
    fn from(error: VariantError) -> Self {
        Error::Variant(error)
    }
}

impl From<PackError> for Error {
    fn from(error: PackError) -> Self {
        Error::Pack(error)
    }
}

impl From<db_core::index::IndexError> for Error {
    fn from(error: db_core::index::IndexError) -> Self {
        Error::Index(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

/// `account_storage_map`: the payload of a storage custom operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountStorageMap {
    /// Whether the entries are removed instead of stored.
    pub remove: bool,
    /// The catalog the entries live in.
    pub catalog: String,
    /// The entries: a key and an optional JSON text value.
    pub key_values: FlatMap<String, Option<String>>,
}

impl AccountStorageMap {
    /// `validate()`: the catalog is non-empty and at most
    /// [`CUSTOM_OPERATIONS_MAX_KEY_SIZE`] bytes.
    ///
    /// The C++ assertion has no message; this one says which condition
    /// failed.
    pub fn validate(&self) -> Result<(), Error> {
        if self.catalog.len() > CUSTOM_OPERATIONS_MAX_KEY_SIZE || self.catalog.is_empty() {
            return Err(Error::assert(format!(
                "catalog length must be between 1 and {CUSTOM_OPERATIONS_MAX_KEY_SIZE}"
            )));
        }
        Ok(())
    }
}

impl Pack for AccountStorageMap {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.remove.pack(stream, child)?;
        self.catalog.pack(stream, child)?;
        // A flat_map packs like a vector: the size, then each pair.
        UnsignedInt(self.key_values.len() as u64).pack(stream, child)?;
        for (key, value) in self.key_values.iter() {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl Unpack for AccountStorageMap {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let remove = bool::unpack(stream, child)?;
        let catalog = String::unpack(stream, child)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut key_values = FlatMap::new();
        for _ in 0..size {
            let key = String::unpack(stream, child)?;
            let value = Option::<String>::unpack(stream, child)?;
            key_values.insert(key, value);
        }
        Ok(AccountStorageMap {
            remove,
            catalog,
            key_values,
        })
    }
}

impl ToVariant for AccountStorageMap {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("remove", self.remove.to_variant(child)?);
        object.set("catalog", self.catalog.to_variant(child)?);
        let mut entries = Vec::with_capacity(self.key_values.len());
        for (key, value) in self.key_values.iter() {
            entries.push(Variant::Array(vec![
                key.to_variant(child)?,
                value.to_variant(child)?,
            ]));
        }
        object.set("key_values", Variant::Array(entries));
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountStorageMap {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut result = AccountStorageMap::default();
        if let Some(item) = object.get("remove") {
            result.remove = bool::from_variant(item, child)?;
        }
        if let Some(item) = object.get("catalog") {
            result.catalog = String::from_variant(item, child)?;
        }
        if let Some(item) = object.get("key_values") {
            for pair in item.get_array()? {
                let (key, value) =
                    <(String, Option<String>)>::from_variant(pair, child)?;
                result.key_values.insert(key, value);
            }
        }
        Ok(result)
    }
}

protocol::impl_static_variant!(CustomPluginOperation, AccountStorageMap {
    AccountStorageMap => 0 => AccountStorageMap,
});

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn storage_map() -> AccountStorageMap {
        let mut key_values = FlatMap::new();
        key_values.insert("first".to_string(), Some("{\"a\":1}".to_string()));
        key_values.insert("second".to_string(), None);
        AccountStorageMap {
            remove: false,
            catalog: "my-catalog".to_string(),
            key_values,
        }
    }

    #[test]
    fn validate_keeps_the_cpp_length_bounds() {
        assert!(storage_map().validate().is_ok());
        // Exactly the maximum is accepted.
        let mut longest = storage_map();
        longest.catalog = "x".repeat(CUSTOM_OPERATIONS_MAX_KEY_SIZE);
        assert!(longest.validate().is_ok());
        // One more is rejected.
        longest.catalog = "x".repeat(CUSTOM_OPERATIONS_MAX_KEY_SIZE + 1);
        assert!(matches!(longest.validate(), Err(Error::Assert(_))));
        // An empty catalog is rejected.
        let mut empty = storage_map();
        empty.catalog.clear();
        assert!(matches!(empty.validate(), Err(Error::Assert(_))));
    }

    #[test]
    fn the_operation_round_trips_on_the_wire() {
        let op = storage_map();
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AccountStorageMap>(&bytes).unwrap(), op);
    }

    #[test]
    fn the_operation_has_the_reflected_json_shape() {
        let variant = storage_map().to_variant(10).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.get("remove").unwrap().as_bool().unwrap(), false);
        assert_eq!(object.get("catalog").unwrap().as_string().unwrap(), "my-catalog");
        let pairs = object.get("key_values").unwrap().get_array().unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].get_array().unwrap()[0].as_string().unwrap(), "first");
        assert_eq!(
            pairs[0].get_array().unwrap()[1].as_string().unwrap(),
            "{\"a\":1}"
        );
        assert!(pairs[1].get_array().unwrap()[1].is_null());

        let restored = AccountStorageMap::from_variant(&variant, 10).unwrap();
        assert_eq!(restored, storage_map());
    }

    #[test]
    fn the_static_variant_wraps_the_operation() {
        let op = CustomPluginOperation::AccountStorageMap(storage_map());
        assert_eq!(op.which(), 0);
        assert_eq!(CustomPluginOperation::count(), 1);
        let bytes = pack(&op).unwrap();
        // Tag 0 as an unsigned_int, then the payload.
        assert_eq!(bytes[0], 0);
        assert_eq!(unpack::<CustomPluginOperation>(&bytes).unwrap(), op);

        // An unknown alternative is a pack error, as fc reports it.
        assert!(matches!(
            unpack::<CustomPluginOperation>(&[1]),
            Err(PackError::UnknownWhich(1))
        ));

        let variant = op.to_variant(10).unwrap();
        assert_eq!(variant.get_array().unwrap()[0].as_uint64().unwrap(), 0);
        assert_eq!(
            CustomPluginOperation::from_variant(&variant, 10).unwrap(),
            op
        );
    }
}
