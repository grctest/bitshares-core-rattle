//! The generic index: the port of `generic_index` on top of an explicit
//! multi-index container.
//!
//! Port of `libraries/db/include/graphene/db/generic_index.hpp`.
//!
//! # Replacing `boost::multi_index`
//!
//! A `boost::multi_index_container<T, indexed_by<...>>` keeps one set of
//! objects and several indices over them. Every index has a key extractor, a
//! comparator or hash, and a uniqueness rule; the first index also fixes the
//! iteration order of the container. The port keeps the same shape with
//! ordinary standard-library collections:
//!
//! | `boost::multi_index` | Here | Iteration order |
//! |---|---|---|
//! | `ordered_unique<tag, key>` | [`OrderedUnique`] over `BTreeMap<K, Id>` | ascending key |
//! | `ordered_non_unique<tag, key>` | [`OrderedNonUnique`] over `BTreeMap<K, Vec<Id>>` | ascending key, then insertion order within a key |
//! | `hashed_unique<tag, key>` | [`HashedUnique`] over `HashMap<K, Id>` | unspecified (as boost's hashed indices) |
//! | `hashed_non_unique<tag, key>` | [`HashedNonUnique`] over `HashMap<K, Vec<Id>>` | unspecified |
//! | `composite_key<...>` | a tuple or a `derive(Ord, Hash)` struct | lexicographic by `Ord` |
//! | `composite_key_compare<...>` | a custom `Ord` on that key type | as the comparator says |
//! | `member<...>`/`mem_fun<...>` | [`IndexSpec::extract`] | |
//! | `tag<by_x>` | the field name `by_x` | |
//!
//! The C++ objects live inside the container; here the container owns a
//! `BTreeMap<ObjectIdType, T>` and every index stores only ids. The first
//! declared index is the primary one: it must be unique, and it decides the
//! iteration order exactly as the first index of `indexed_by` does.
//!
//! # Declaring an index
//!
//! [`multi_index!`] declares the container; [`IndexSpec`] describes one key
//! extractor:
//!
//! ```ignore
//! pub struct ByName;
//! impl IndexSpec<Account> for ByName {
//!     type Key = String;
//!     const NAME: &'static str = "by_name";
//!     const KIND: IndexKind = IndexKind::OrderedUnique;
//!     fn extract(account: &Account) -> String { account.name.clone() }
//! }
//!
//! multi_index! {
//!     pub struct AccountIndices for Account {
//!         by_id: ordered_unique<ObjectIdType> = ById,
//!         by_name: ordered_unique<String> = ByName,
//!         by_owner: ordered_non_unique<AccountId> = ByOwner,
//!     }
//! }
//! ```
//!
//! # Differences from the C++
//!
//! - `modify` runs the callback on a copy and swaps it in only when every
//!   index accepts the new keys. The C++ (through `boost::multi_index`)
//!   restores the old element when an index constraint fails, but leaves it
//!   modified when the callback itself throws ("object may be corrupted" in
//!   its log message). The port keeps the element unchanged in both cases.
//! - A callback that changes the object id is rejected with
//!   [`IndexError::IdChanged`]; C++ lets the primary index relocate it (the
//!   `direct_index` secondary asserts instead).
//! - `insert`/`create` return the new id instead of `const object&`.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::path::Path;

use fc_io::raw_fwd::{Pack, Unpack, MAX_PACK_DEPTH};
use protocol::types::object_id::ObjectIdType;

use crate::index::{Index, IndexError, IndexTypeInfo, SecondaryIndex, OBJECT_VERSION};
use crate::object::{Object, ObjectType};

/// How one index treats duplicate keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    /// `ordered_unique`.
    OrderedUnique,
    /// `ordered_non_unique`.
    OrderedNonUnique,
    /// `hashed_unique`.
    HashedUnique,
    /// `hashed_non_unique`.
    HashedNonUnique,
}

/// One boost-style index: a key extractor, a name and a uniqueness rule.
///
/// Implement this for a zero-sized marker type per index, as in the module
/// documentation. `Key` is the key type of the index, including composite
/// keys (a tuple or a struct with the wanted `Ord`/`Hash`).
pub trait IndexSpec<T> {
    /// The key type.
    type Key: Clone + Eq + Ord + Hash;

    /// The boost tag name, such as `"by_name"`.
    const NAME: &'static str;

    /// The boost index kind.
    const KIND: IndexKind;

    /// Extract the key from an object (`member`/`mem_fun`/`composite_key`).
    fn extract(object: &T) -> Self::Key;
}

/// The first index of almost every BitShares object: `by_id` over
/// `object::id`, `ordered_unique`.
pub struct ById;

impl<T: Object> IndexSpec<T> for ById {
    type Key = ObjectIdType;
    const NAME: &'static str = "by_id";
    const KIND: IndexKind = IndexKind::OrderedUnique;

    fn extract(object: &T) -> ObjectIdType {
        object.id()
    }
}

/// The operations every explicit index provides.
///
/// The `check_*` methods validate an operation without changing anything, so
/// a container can validate all of its indices before committing any of them.
pub trait IndexStore {
    /// The index key.
    type Key: Clone + Eq + Ord + Hash;
    /// The id stored under a key.
    type Id: Clone + Eq + Ord + Hash;

    /// Whether `insert(key, id)` is allowed.
    fn check_insert(&self, key: &Self::Key, id: &Self::Id) -> Result<(), IndexError>;

    /// Insert, rejecting a duplicate key or entry.
    fn insert(&mut self, key: Self::Key, id: Self::Id) -> Result<(), IndexError>;

    /// Whether replacing `old` with `new` for `id` is allowed.
    fn check_replace(
        &self,
        old: &Self::Key,
        new: &Self::Key,
        id: &Self::Id,
    ) -> Result<(), IndexError>;

    /// Remove the entry, rejecting a key that does not belong to `id`.
    fn remove(&mut self, key: &Self::Key, id: &Self::Id) -> Result<(), IndexError>;

    /// Every id in this index's iteration order.
    fn ids_in_order(&self) -> Vec<Self::Id>;

    /// The number of entries.
    fn len(&self) -> usize;

    /// Whether the index is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remove every entry.
    fn clear(&mut self);
}

/// `ordered_unique`: one id per key, ascending key order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedUnique<K, Id> {
    map: BTreeMap<K, Id>,
}

impl<K, Id> Default for OrderedUnique<K, Id> {
    fn default() -> Self {
        Self {
            map: BTreeMap::new(),
        }
    }
}

impl<K: Ord, Id> OrderedUnique<K, Id> {
    /// The id for `key`.
    pub fn find(&self, key: &K) -> Option<&Id> {
        self.map.get(key)
    }

    /// Whether the key exists.
    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// Iterate in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &Id)> {
        self.map.iter()
    }

    /// Iterate keys in key order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.map.keys()
    }

    /// Iterate a key range.
    pub fn range<R: std::ops::RangeBounds<K>>(&self, range: R) -> impl Iterator<Item = (&K, &Id)> {
        self.map.range(range)
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<K, Id> IndexStore for OrderedUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    type Key = K;
    type Id = Id;

    fn check_insert(&self, key: &K, _id: &Id) -> Result<(), IndexError> {
        if self.map.contains_key(key) {
            return Err(IndexError::DuplicateKey);
        }
        Ok(())
    }

    fn insert(&mut self, key: K, id: Id) -> Result<(), IndexError> {
        match self.map.entry(key) {
            std::collections::btree_map::Entry::Occupied(_) => Err(IndexError::DuplicateKey),
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(id);
                Ok(())
            }
        }
    }

    fn check_replace(&self, old: &K, new: &K, _id: &Id) -> Result<(), IndexError> {
        if old == new || !self.map.contains_key(new) {
            Ok(())
        } else {
            Err(IndexError::DuplicateKey)
        }
    }

    fn remove(&mut self, key: &K, id: &Id) -> Result<(), IndexError> {
        match self.map.get(key) {
            Some(existing) if existing == id => {
                self.map.remove(key);
                Ok(())
            }
            Some(_) => Err(IndexError::KeyMismatch),
            None => Err(IndexError::KeyMismatch),
        }
    }

    fn ids_in_order(&self) -> Vec<Id> {
        self.map.values().cloned().collect()
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn clear(&mut self) {
        self.map.clear();
    }
}

/// The store kinds whose key is unique.
pub trait UniqueIndexStore: IndexStore {
    /// The id for `key`, for a primary index.
    fn unique_find(&self, key: &Self::Key) -> Option<&Self::Id>;
}

impl<K, Id> UniqueIndexStore for OrderedUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    fn unique_find(&self, key: &K) -> Option<&Id> {
        self.map.get(key)
    }
}

/// `ordered_non_unique`: many ids per key, ascending key order, and
/// insertion order within one key (as boost's ordered indices).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedNonUnique<K, Id> {
    map: BTreeMap<K, Vec<Id>>,
}

impl<K, Id> Default for OrderedNonUnique<K, Id> {
    fn default() -> Self {
        Self {
            map: BTreeMap::new(),
        }
    }
}

impl<K: Ord, Id> OrderedNonUnique<K, Id> {
    /// The ids for `key` (`equal_range`).
    pub fn find(&self, key: &K) -> Option<&[Id]> {
        self.map.get(key).map(|bucket| bucket.as_slice())
    }

    /// Whether the key exists.
    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// Iterate keys and their buckets in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &[Id])> {
        self.map.iter().map(|(key, bucket)| (key, bucket.as_slice()))
    }

    /// Iterate a key range.
    pub fn range<R: std::ops::RangeBounds<K>>(
        &self,
        range: R,
    ) -> impl Iterator<Item = (&K, &[Id])> {
        self.map
            .range(range)
            .map(|(key, bucket)| (key, bucket.as_slice()))
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<K, Id> IndexStore for OrderedNonUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    type Key = K;
    type Id = Id;

    fn check_insert(&self, key: &K, id: &Id) -> Result<(), IndexError> {
        match self.map.get(key) {
            Some(bucket) if bucket.contains(id) => Err(IndexError::DuplicateEntry),
            _ => Ok(()),
        }
    }

    fn insert(&mut self, key: K, id: Id) -> Result<(), IndexError> {
        let bucket = self.map.entry(key).or_default();
        if bucket.contains(&id) {
            return Err(IndexError::DuplicateEntry);
        }
        bucket.push(id);
        Ok(())
    }

    fn check_replace(&self, old: &K, new: &K, id: &Id) -> Result<(), IndexError> {
        if old == new {
            return Ok(());
        }
        match self.map.get(new) {
            Some(bucket) if bucket.contains(id) => Err(IndexError::DuplicateEntry),
            _ => Ok(()),
        }
    }

    fn remove(&mut self, key: &K, id: &Id) -> Result<(), IndexError> {
        let bucket = self.map.get_mut(key).ok_or(IndexError::KeyMismatch)?;
        let position = bucket
            .iter()
            .position(|entry| entry == id)
            .ok_or(IndexError::KeyMismatch)?;
        bucket.remove(position);
        if bucket.is_empty() {
            self.map.remove(key);
        }
        Ok(())
    }

    fn ids_in_order(&self) -> Vec<Id> {
        self.map
            .values()
            .flat_map(|bucket| bucket.iter().cloned())
            .collect()
    }

    fn len(&self) -> usize {
        OrderedNonUnique::len(self)
    }

    fn clear(&mut self) {
        self.map.clear();
    }
}

/// `hashed_unique`: one id per key, unspecified iteration order.
#[derive(Clone, Debug)]
pub struct HashedUnique<K, Id> {
    map: HashMap<K, Id>,
}

impl<K, Id> Default for HashedUnique<K, Id> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, Id> HashedUnique<K, Id> {
    /// The id for `key`.
    pub fn find(&self, key: &K) -> Option<&Id> {
        self.map.get(key)
    }

    /// Whether the key exists.
    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// Iterate in the hash map's order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &Id)> {
        self.map.iter()
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<K, Id> IndexStore for HashedUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    type Key = K;
    type Id = Id;

    fn check_insert(&self, key: &K, _id: &Id) -> Result<(), IndexError> {
        if self.map.contains_key(key) {
            return Err(IndexError::DuplicateKey);
        }
        Ok(())
    }

    fn insert(&mut self, key: K, id: Id) -> Result<(), IndexError> {
        match self.map.entry(key) {
            std::collections::hash_map::Entry::Occupied(_) => Err(IndexError::DuplicateKey),
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(id);
                Ok(())
            }
        }
    }

    fn check_replace(&self, old: &K, new: &K, _id: &Id) -> Result<(), IndexError> {
        if old == new || !self.map.contains_key(new) {
            Ok(())
        } else {
            Err(IndexError::DuplicateKey)
        }
    }

    fn remove(&mut self, key: &K, id: &Id) -> Result<(), IndexError> {
        match self.map.get(key) {
            Some(existing) if existing == id => {
                self.map.remove(key);
                Ok(())
            }
            _ => Err(IndexError::KeyMismatch),
        }
    }

    fn ids_in_order(&self) -> Vec<Id> {
        self.map.values().cloned().collect()
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn clear(&mut self) {
        self.map.clear();
    }
}

impl<K, Id> UniqueIndexStore for HashedUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    fn unique_find(&self, key: &K) -> Option<&Id> {
        self.map.get(key)
    }
}

/// `hashed_non_unique`: many ids per key, unspecified iteration order.
#[derive(Clone, Debug)]
pub struct HashedNonUnique<K, Id> {
    map: HashMap<K, Vec<Id>>,
}

impl<K, Id> Default for HashedNonUnique<K, Id> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, Id> HashedNonUnique<K, Id> {
    /// The ids for `key`.
    pub fn find(&self, key: &K) -> Option<&[Id]> {
        self.map.get(key).map(|bucket| bucket.as_slice())
    }

    /// Whether the key exists.
    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// Iterate keys and their buckets in the hash map's order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &[Id])> {
        self.map.iter().map(|(key, bucket)| (key, bucket.as_slice()))
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<K, Id> IndexStore for HashedNonUnique<K, Id>
where
    K: Clone + Eq + Ord + Hash,
    Id: Clone + Eq + Ord + Hash,
{
    type Key = K;
    type Id = Id;

    fn check_insert(&self, key: &K, id: &Id) -> Result<(), IndexError> {
        match self.map.get(key) {
            Some(bucket) if bucket.contains(id) => Err(IndexError::DuplicateEntry),
            _ => Ok(()),
        }
    }

    fn insert(&mut self, key: K, id: Id) -> Result<(), IndexError> {
        let bucket = self.map.entry(key).or_default();
        if bucket.contains(&id) {
            return Err(IndexError::DuplicateEntry);
        }
        bucket.push(id);
        Ok(())
    }

    fn check_replace(&self, old: &K, new: &K, id: &Id) -> Result<(), IndexError> {
        if old == new {
            return Ok(());
        }
        match self.map.get(new) {
            Some(bucket) if bucket.contains(id) => Err(IndexError::DuplicateEntry),
            _ => Ok(()),
        }
    }

    fn remove(&mut self, key: &K, id: &Id) -> Result<(), IndexError> {
        let bucket = self.map.get_mut(key).ok_or(IndexError::KeyMismatch)?;
        let position = bucket
            .iter()
            .position(|entry| entry == id)
            .ok_or(IndexError::KeyMismatch)?;
        bucket.remove(position);
        if bucket.is_empty() {
            self.map.remove(key);
        }
        Ok(())
    }

    fn ids_in_order(&self) -> Vec<Id> {
        self.map
            .values()
            .flat_map(|bucket| bucket.iter().cloned())
            .collect()
    }

    fn len(&self) -> usize {
        HashedNonUnique::len(self)
    }

    fn clear(&mut self) {
        self.map.clear();
    }
}

/// A declared multi-index container over `T`.
///
/// [`multi_index!`] implements this trait; [`GenericIndex`] is built on it.
pub trait MultiIndex<T: Object> {
    /// The object with `id`.
    fn get(&self, id: ObjectIdType) -> Option<&T>;

    /// The primary index's lookup by its key (which is an object id type).
    fn primary_find(&self, key: &ObjectIdType) -> Option<ObjectIdType>;

    /// The ids in primary-index iteration order.
    fn primary_ids_in_order(&self) -> Vec<ObjectIdType>;

    /// Insert an object, rejecting duplicates in any index.
    fn insert_object(&mut self, obj: T) -> Result<ObjectIdType, IndexError>;

    /// Replace an object's value, re-keying every index.
    fn replace_object(&mut self, obj: T) -> Result<(), IndexError>;

    /// Remove an object.
    fn remove_object(&mut self, id: ObjectIdType) -> Result<T, IndexError>;

    /// The number of objects.
    fn len(&self) -> usize;

    /// Whether the container is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Visit every object in primary-index order.
    fn for_each_in_order(&self, visit: &mut dyn FnMut(&T)) {
        for id in self.primary_ids_in_order() {
            if let Some(object) = self.get(id) {
                visit(object);
            }
        }
    }
}

/// The store type of one index kind.
#[macro_export]
#[doc(hidden)]
macro_rules! index_store_type {
    (ordered_unique, $key:ty) => {
        $crate::generic_index::OrderedUnique<$key, $crate::object::ObjectIdType>
    };
    (ordered_non_unique, $key:ty) => {
        $crate::generic_index::OrderedNonUnique<$key, $crate::object::ObjectIdType>
    };
    (hashed_unique, $key:ty) => {
        $crate::generic_index::HashedUnique<$key, $crate::object::ObjectIdType>
    };
    (hashed_non_unique, $key:ty) => {
        $crate::generic_index::HashedNonUnique<$key, $crate::object::ObjectIdType>
    };
}

/// Declare a multi-index container for an object type.
///
/// ```ignore
/// multi_index! {
///     pub struct AccountIndices for Account {
///         by_id: ordered_unique<ObjectIdType> = ById,
///         by_name: ordered_unique<String> = ByName,
///         by_owner: ordered_non_unique<AccountId> = ByOwner,
///     }
/// }
/// ```
///
/// The first index is the primary index; it must be `ordered_unique` or
/// `hashed_unique`. Each field is public, so `indices.by_name.find(&key)` is
/// the port of `indices.get<by_name>().find(key)`.
#[macro_export]
macro_rules! multi_index {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident for $obj:ty {
            $(#[$first_meta:meta])*
            $first:ident : $first_kind:ident < $first_key:ty > = $first_spec:ty
            $(
                , $(#[$idx_meta:meta])*
                $idx:ident : $kind:ident < $key:ty > = $spec:ty
            )* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            objects: ::std::collections::BTreeMap<$crate::object::ObjectIdType, $obj>,
            $(#[$first_meta])*
            pub $first: $crate::index_store_type!($first_kind, $first_key),
            $(
                $(#[$idx_meta])*
                pub $idx: $crate::index_store_type!($kind, $key),
            )*
        }

        impl ::core::default::Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl $name {
            /// An empty container.
            pub fn new() -> Self {
                Self {
                    objects: ::std::collections::BTreeMap::new(),
                    $first: ::core::default::Default::default(),
                    $($idx: ::core::default::Default::default()),*
                }
            }

            /// The number of objects.
            pub fn len(&self) -> usize {
                self.objects.len()
            }

            /// Whether the container is empty.
            pub fn is_empty(&self) -> bool {
                self.objects.is_empty()
            }

            /// The object with `id`.
            pub fn get(&self, id: $crate::object::ObjectIdType) -> ::core::option::Option<&$obj> {
                self.objects.get(&id)
            }

            /// Whether the object exists.
            pub fn contains(&self, id: $crate::object::ObjectIdType) -> bool {
                self.objects.contains_key(&id)
            }

            /// The ids in primary-index order.
            pub fn primary_ids_in_order(&self) -> ::std::vec::Vec<$crate::object::ObjectIdType> {
                #[allow(unused_imports)]
                use $crate::generic_index::IndexStore as _;
                self.$first.ids_in_order()
            }

            /// Visit every object in primary-index order.
            pub fn for_each_in_order(&self, visit: &mut dyn ::core::ops::FnMut(&$obj)) {
                for id in self.primary_ids_in_order() {
                    if let ::core::option::Option::Some(object) = self.objects.get(&id) {
                        visit(object);
                    }
                }
            }
        }

        impl $crate::generic_index::MultiIndex<$obj> for $name {
            fn get(
                &self,
                id: $crate::object::ObjectIdType,
            ) -> ::core::option::Option<&$obj> {
                self.objects.get(&id)
            }

            fn primary_find(
                &self,
                key: &$crate::object::ObjectIdType,
            ) -> ::core::option::Option<$crate::object::ObjectIdType> {
                #[allow(unused_imports)]
                use $crate::generic_index::UniqueIndexStore as _;
                self.$first.unique_find(key).copied()
            }

            fn primary_ids_in_order(&self) -> ::std::vec::Vec<$crate::object::ObjectIdType> {
                #[allow(unused_imports)]
                use $crate::generic_index::IndexStore as _;
                self.$first.ids_in_order()
            }

            fn insert_object(
                &mut self,
                obj: $obj,
            ) -> ::core::result::Result<$crate::object::ObjectIdType, $crate::index::IndexError> {
                #[allow(unused_imports)]
                use $crate::generic_index::IndexStore as _;
                let id = $crate::object::Object::id(&obj);
                if self.objects.contains_key(&id) {
                    return ::core::result::Result::Err(
                        $crate::index::IndexError::DuplicateObject(id),
                    );
                }
                {
                    let key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                    self.$first.check_insert(&key, &id)?;
                }
                $(
                    {
                        let key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                        self.$idx.check_insert(&key, &id)?;
                    }
                )*
                {
                    let key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                    self.$first
                        .insert(key, id)
                        .expect("the insert was validated");
                }
                $(
                    {
                        let key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                        self.$idx
                            .insert(key, id)
                            .expect("the insert was validated");
                    }
                )*
                self.objects.insert(id, obj);
                ::core::result::Result::Ok(id)
            }

            fn replace_object(
                &mut self,
                obj: $obj,
            ) -> ::core::result::Result<(), $crate::index::IndexError> {
                #[allow(unused_imports)]
                use $crate::generic_index::IndexStore as _;
                let id = $crate::object::Object::id(&obj);
                let old = self
                    .objects
                    .get(&id)
                    .ok_or($crate::index::IndexError::NotFound(id))?;
                {
                    let old_key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(old);
                    let new_key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                    self.$first.check_replace(&old_key, &new_key, &id)?;
                }
                $(
                    {
                        let old_key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(old);
                        let new_key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                        self.$idx.check_replace(&old_key, &new_key, &id)?;
                    }
                )*
                {
                    let old_key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(old);
                    self.$first
                        .remove(&old_key, &id)
                        .expect("the index is consistent");
                    let new_key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                    self.$first
                        .insert(new_key, id)
                        .expect("the replace was validated");
                }
                $(
                    {
                        let old_key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(old);
                        self.$idx
                            .remove(&old_key, &id)
                            .expect("the index is consistent");
                        let new_key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(&obj);
                        self.$idx
                            .insert(new_key, id)
                            .expect("the replace was validated");
                    }
                )*
                self.objects.insert(id, obj);
                ::core::result::Result::Ok(())
            }

            fn remove_object(
                &mut self,
                id: $crate::object::ObjectIdType,
            ) -> ::core::result::Result<$obj, $crate::index::IndexError> {
                #[allow(unused_imports)]
                use $crate::generic_index::IndexStore as _;
                let object = self
                    .objects
                    .get(&id)
                    .ok_or($crate::index::IndexError::NotFound(id))?;
                {
                    let key = <$first_spec as $crate::generic_index::IndexSpec<$obj>>::extract(object);
                    self.$first
                        .remove(&key, &id)
                        .expect("the index is consistent");
                }
                $(
                    {
                        let key = <$spec as $crate::generic_index::IndexSpec<$obj>>::extract(object);
                        self.$idx
                            .remove(&key, &id)
                            .expect("the index is consistent");
                    }
                )*
                ::core::result::Result::Ok(
                    self.objects.remove(&id).expect("the object exists"),
                )
            }

            fn len(&self) -> usize {
                self.objects.len()
            }
        }
    };
}

/// The port of `generic_index<ObjectType, MultiIndexType>`.
///
/// It owns the declared multi-index container and the index's next-id
/// counter. The observers and secondary indices live in
/// [`PrimaryIndex`](crate::index::PrimaryIndex), as they do in
/// `base_primary_index`.
pub struct GenericIndex<T: Object + ObjectType, C: MultiIndex<T>> {
    indices: C,
    next_id: ObjectIdType,
    direct: Option<crate::index::DirectIndex<T>>,
}

impl<T: Object + ObjectType, C: MultiIndex<T> + Default + ::std::any::Any> GenericIndex<T, C> {
    /// An empty index whose next id is `space.type.0`.
    pub fn new() -> Self {
        Self {
            indices: C::default(),
            next_id: ObjectIdType::new(T::object_space_id(), T::object_type_id(), 0)
                .expect("space and type ids fit an object id"),
            direct: None,
        }
    }

    /// An empty index with the `direct_index` secondary of
    /// `primary_index<Derived, DirectBits>`.
    pub fn with_direct(chunkbits: u8) -> Result<Self, IndexError> {
        let mut index = Self::new();
        index.direct = Some(crate::index::DirectIndex::new(chunkbits)?);
        Ok(index)
    }

    /// The multi-index container.
    pub fn indices(&self) -> &C {
        &self.indices
    }

    /// The multi-index container, mutably.
    pub fn indices_mut(&mut self) -> &mut C {
        &mut self.indices
    }

    /// The direct index, when the index was built with one.
    pub fn direct_index(&self) -> Option<&crate::index::DirectIndex<T>> {
        self.direct.as_ref()
    }

    /// Run `notify` on the direct index, if there is one, with the stored
    /// object. This is the `secondary_index` notification that C++ does in
    /// `primary_index`; the direct index lives here because it is tied to
    /// `T`.
    fn notify_direct(
        &mut self,
        id: ObjectIdType,
        notify: &mut dyn FnMut(
            &mut crate::index::DirectIndex<T>,
            &dyn Object,
        ) -> Result<(), IndexError>,
    ) -> Result<(), IndexError> {
        let Self { direct, indices, .. } = self;
        if let Some(direct) = direct {
            let object = indices.get(id).ok_or(IndexError::NotFound(id))?;
            notify(direct, object)?;
        }
        Ok(())
    }
}

impl<T: Object + ObjectType, C: MultiIndex<T> + Default + ::std::any::Any> Default for GenericIndex<T, C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, C> IndexTypeInfo for GenericIndex<T, C>
where
    T: Object + ObjectType,
    C: MultiIndex<T>,
{
    fn space_id() -> u8 {
        T::object_space_id()
    }

    fn type_id() -> u8 {
        T::object_type_id()
    }
}

impl<T, C> GenericIndex<T, C>
where
    T: Object + ObjectType + Default + Unpack + Clone + 'static,
    C: MultiIndex<T> + Default + 'static + ::std::any::Any,
{
    pub fn object_space_id(&self) -> u8 {
        T::object_space_id()
    }

    pub fn object_type_id(&self) -> u8 {
        T::object_type_id()
    }

    pub fn get_next_id(&self) -> ObjectIdType {
        self.next_id
    }

    pub fn use_next_id(&mut self) {
        // C++ does `++_next_id.number`, which carries into the type and space.
        self.next_id.number = self.next_id.number.wrapping_add(1);
    }

    pub fn set_next_id(&mut self, id: ObjectIdType) {
        self.next_id = id;
    }

    pub fn load(&mut self, data: &[u8]) -> Result<ObjectIdType, IndexError> {
        let object: T = fc_io::raw::unpack(data)?;
        let id = self.indices.insert_object(object)?;
        self.notify_direct(id, &mut |direct, object| direct.object_inserted(object))?;
        Ok(id)
    }

    pub fn insert(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
        let id = obj.id();
        let object = obj
            .into_any()
            .downcast::<T>()
            .map_err(|_| IndexError::WrongObjectType)?;
        self.indices.insert_object(*object).map_err(|error| match error {
            IndexError::DuplicateKey
            | IndexError::DuplicateEntry
            | IndexError::DuplicateObject(_) => IndexError::InsertUniqueness,
            other => other,
        })?;
        self.notify_direct(id, &mut |direct, object| direct.object_inserted(object))?;
        Ok(id)
    }

    pub fn create(
        &mut self,
        constructor: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<ObjectIdType, IndexError> {
        let id = self.get_next_id();
        let mut item = T::default();
        item.set_id(id);
        constructor(&mut item);
        item.set_id(id);
        self.indices
            .insert_object(item)
            .map_err(|error| match error {
                IndexError::DuplicateKey
                | IndexError::DuplicateEntry
                | IndexError::DuplicateObject(_) => IndexError::CreateUniqueness,
                other => other,
            })?;
        self.notify_direct(id, &mut |direct, object| direct.object_inserted(object))?;
        self.use_next_id();
        Ok(id)
    }

    pub fn open(
        &mut self,
        path: &Path,
        on_load: &mut dyn FnMut(&dyn Object) -> Result<(), IndexError>,
    ) -> Result<(), IndexError> {
        if !path.exists() {
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        let mut cursor: &[u8] = &bytes;
        self.next_id = ObjectIdType::unpack(&mut cursor, MAX_PACK_DEPTH)?;
        let version: [u8; 32] = Unpack::unpack(&mut cursor, MAX_PACK_DEPTH)?;
        if version != OBJECT_VERSION {
            return Err(IndexError::IncompatibleVersion);
        }
        while !cursor.is_empty() {
            let blob: Vec<u8> = Unpack::unpack(&mut cursor, MAX_PACK_DEPTH)?;
            let object: T = fc_io::raw::unpack(&blob)?;
            let id = self.indices.insert_object(object)?;
            self.notify_direct(id, &mut |direct, object| direct.object_inserted(object))?;
            let object = self.indices.get(id).expect("just inserted");
            on_load(object)?;
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), IndexError> {
        let mut bytes = Vec::new();
        self.next_id.pack(&mut bytes, MAX_PACK_DEPTH)?;
        OBJECT_VERSION.pack(&mut bytes, MAX_PACK_DEPTH)?;
        for id in self.indices.primary_ids_in_order() {
            let object = self.indices.get(id).expect("the index is consistent");
            let blob = object.pack()?;
            blob.pack(&mut bytes, MAX_PACK_DEPTH)?;
        }
        std::fs::write(path, bytes)?;
        Ok(())
    }

    pub fn find(&self, id: ObjectIdType) -> Option<&dyn Object> {
        if let Some(direct) = &self.direct {
            // primary_index::find with DirectBits > 0 goes through the direct
            // index. Its space/type assertion cannot fail for an id that the
            // database routed here, so an error is reported as "not found".
            match direct.find(id) {
                Ok(Some(found)) => return self.indices.get(found).map(|obj| obj as &dyn Object),
                Ok(None) | Err(_) => return None,
            }
        }
        let found = self.indices.primary_find(&id)?;
        self.indices.get(found).map(|obj| obj as &dyn Object)
    }

    pub fn get(&self, id: ObjectIdType) -> Result<&dyn Object, IndexError> {
        self.find(id).ok_or(IndexError::NotFound(id))
    }

    pub fn modify(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError> {
        self.notify_direct(id, &mut |direct, object| direct.about_to_modify(object))?;
        let current = self
            .indices
            .get(id)
            .ok_or(IndexError::NotFound(id))?
            .clone();
        let mut updated = current;
        modify(&mut updated);
        if updated.id() != id {
            return Err(IndexError::IdChanged {
                expected: id,
                found: updated.id(),
            });
        }
        self.indices.replace_object(updated).map_err(|error| match error {
            IndexError::DuplicateKey | IndexError::DuplicateEntry => IndexError::ModifyUniqueness,
            other => other,
        })?;
        self.notify_direct(id, &mut |direct, object| direct.object_modified(object))
    }

    pub fn remove(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
        self.notify_direct(id, &mut |direct, object| direct.object_removed(object))?;
        self.indices.remove_object(id).map(|_| ())
    }

    pub fn inspect_all_objects(&self, inspector: &mut dyn FnMut(&dyn Object)) {
        self.indices.for_each_in_order(&mut |object| inspector(object));
    }

    pub fn object_from_variant(
        &mut self,
        var: &fc_base::variant::Variant,
        obj: &mut dyn Object,
        max_depth: u32,
    ) -> Result<(), IndexError> {
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        let id = obj.id();
        obj.from_variant(var, max_depth)?;
        obj.set_id(id);
        Ok(())
    }

    pub fn object_default(&mut self, obj: &mut dyn Object) -> Result<(), IndexError> {
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        let id = obj.id();
        obj.reset_default();
        obj.set_id(id);
        Ok(())
    }

}


/// `sparse_index<T>`: the preferred index for objects that are referenced only
/// by id and may be deleted.
///
/// It is [`GenericIndex`] over a container with just the `by_id`
/// `ordered_unique` index.
pub struct SparseIndices<T: Object> {
    objects: BTreeMap<ObjectIdType, T>,
    by_id: OrderedUnique<ObjectIdType, ObjectIdType>,
}

impl<T: Object> Default for SparseIndices<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Object> SparseIndices<T> {
    /// An empty container.
    pub fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            by_id: OrderedUnique::default(),
        }
    }

    /// The `by_id` index.
    pub fn by_id(&self) -> &OrderedUnique<ObjectIdType, ObjectIdType> {
        &self.by_id
    }
}

impl<T: Object> MultiIndex<T> for SparseIndices<T> {
    fn get(&self, id: ObjectIdType) -> Option<&T> {
        self.objects.get(&id)
    }

    fn primary_find(&self, key: &ObjectIdType) -> Option<ObjectIdType> {
        self.by_id.unique_find(key).copied()
    }

    fn primary_ids_in_order(&self) -> Vec<ObjectIdType> {
        self.by_id.ids_in_order()
    }

    fn insert_object(&mut self, obj: T) -> Result<ObjectIdType, IndexError> {
        let id = obj.id();
        if self.objects.contains_key(&id) {
            return Err(IndexError::DuplicateObject(id));
        }
        self.by_id.insert(id, id)?;
        self.objects.insert(id, obj);
        Ok(id)
    }

    fn replace_object(&mut self, obj: T) -> Result<(), IndexError> {
        let id = obj.id();
        if !self.objects.contains_key(&id) {
            return Err(IndexError::NotFound(id));
        }
        self.objects.insert(id, obj);
        Ok(())
    }

    fn remove_object(&mut self, id: ObjectIdType) -> Result<T, IndexError> {
        let object = self.objects.remove(&id).ok_or(IndexError::NotFound(id))?;
        self.by_id.remove(&id, &id)?;
        Ok(object)
    }

    fn len(&self) -> usize {
        self.objects.len()
    }
}

/// `sparse_index<T>`.
pub type SparseIndex<T> = GenericIndex<T, SparseIndices<T>>;

/// Test index declarations shared by this crate's test modules.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::object::test_support::TestObject;

    /// Ordered unique key on `value`.
    pub struct ByValue;
    impl IndexSpec<TestObject> for ByValue {
        type Key = u64;
        const NAME: &'static str = "by_value";
        const KIND: IndexKind = IndexKind::OrderedNonUnique;
        fn extract(object: &TestObject) -> u64 {
            object.value
        }
    }

    /// Hashed unique key on `owner`.
    pub struct ByOwner;
    impl IndexSpec<TestObject> for ByOwner {
        type Key = u64;
        const NAME: &'static str = "by_owner";
        const KIND: IndexKind = IndexKind::HashedUnique;
        fn extract(object: &TestObject) -> u64 {
            object.owner
        }
    }

    /// Hashed non-unique key on `tag`.
    pub struct ByTag;
    impl IndexSpec<TestObject> for ByTag {
        type Key = u64;
        const NAME: &'static str = "by_tag";
        const KIND: IndexKind = IndexKind::HashedNonUnique;
        fn extract(object: &TestObject) -> u64 {
            object.tag
        }
    }

    /// A composite key with a descending component, like
    /// `composite_key_compare<std::less<asset_id_type>, std::greater<share_type>>`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct CompositeKey {
        pub asset: u64,
        pub balance: std::cmp::Reverse<u64>,
    }

    /// Ordered unique composite key.
    pub struct ByComposite;
    impl IndexSpec<TestObject> for ByComposite {
        type Key = CompositeKey;
        const NAME: &'static str = "by_composite";
        const KIND: IndexKind = IndexKind::OrderedUnique;
        fn extract(object: &TestObject) -> CompositeKey {
            CompositeKey {
                asset: object.value % 3,
                balance: std::cmp::Reverse(object.value),
            }
        }
    }

    crate::multi_index! {
        /// The indices of [`TestObject`].
        pub struct TestIndices for TestObject {
            by_id: ordered_unique<ObjectIdType> = ById,
            by_value: ordered_non_unique<u64> = ByValue,
            by_owner: hashed_unique<u64> = ByOwner,
            by_tag: hashed_non_unique<u64> = ByTag,
            by_composite: ordered_unique<CompositeKey> = ByComposite,
        }
    }

    /// The generic index used by the database tests.
    crate::concrete_generic_index!(TestIndex, TestObject, TestIndices);

    /// A test object with the given fields.
    pub fn object(instance: u64, value: u64, owner: u64, tag: u64) -> TestObject {
        let mut object = TestObject::default();
        object.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        object.value = value;
        object.owner = owner;
        object.tag = tag;
        object
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::object::test_support::TestObject;
    use fc_base::variant::ToVariant;

    #[test]
    fn ordered_unique_insert_find_remove() {
        let mut index = OrderedUnique::<u64, ObjectIdType>::default();
        let id = ObjectIdType::new(1, 2, 0).unwrap();
        index.check_insert(&7, &id).unwrap();
        index.insert(7, id).unwrap();
        assert_eq!(index.find(&7), Some(&id));
        assert!(matches!(
            index.insert(7, ObjectIdType::new(1, 2, 1).unwrap()),
            Err(IndexError::DuplicateKey)
        ));
        index.remove(&7, &id).unwrap();
        assert_eq!(index.find(&7), None);
        assert!(index.is_empty());
    }

    #[test]
    fn ordered_non_unique_keeps_insertion_order() {
        let mut index = OrderedNonUnique::<u64, ObjectIdType>::default();
        let a = ObjectIdType::new(1, 2, 5).unwrap();
        let b = ObjectIdType::new(1, 2, 3).unwrap();
        let c = ObjectIdType::new(1, 2, 9).unwrap();
        index.insert(2, a).unwrap();
        index.insert(2, b).unwrap();
        index.insert(1, c).unwrap();
        assert_eq!(index.find(&2).unwrap(), &[a, b]);
        assert_eq!(index.ids_in_order(), vec![c, a, b], "key order, then insertion");
        index.remove(&2, &a).unwrap();
        assert_eq!(index.find(&2).unwrap(), &[b]);
        index.remove(&2, &b).unwrap();
        assert_eq!(index.find(&2), None);
    }

    #[test]
    fn hashed_unique_and_non_unique() {
        let mut unique = HashedUnique::<u64, ObjectIdType>::default();
        let id = ObjectIdType::new(1, 2, 0).unwrap();
        unique.insert(3, id).unwrap();
        assert_eq!(unique.find(&3), Some(&id));
        assert!(matches!(
            unique.insert(3, ObjectIdType::new(1, 2, 1).unwrap()),
            Err(IndexError::DuplicateKey)
        ));

        let mut non_unique = HashedNonUnique::<u64, ObjectIdType>::default();
        let other = ObjectIdType::new(1, 2, 1).unwrap();
        non_unique.insert(3, id).unwrap();
        non_unique.insert(3, other).unwrap();
        assert_eq!(non_unique.find(&3).unwrap(), &[id, other]);
        assert!(matches!(
            non_unique.insert(3, id),
            Err(IndexError::DuplicateEntry)
        ));
    }

    #[test]
    fn every_index_kind_replaces_keys() {
        let id = ObjectIdType::new(1, 2, 0).unwrap();
        let other = ObjectIdType::new(1, 2, 1).unwrap();

        let mut unique = OrderedUnique::<u64, ObjectIdType>::default();
        unique.insert(1, id).unwrap();
        unique.insert(2, other).unwrap();
        unique.check_replace(&1, &3, &id).unwrap();
        assert!(matches!(
            unique.check_replace(&1, &2, &id),
            Err(IndexError::DuplicateKey)
        ));
        unique.remove(&1, &id).unwrap();
        unique.insert(3, id).unwrap();
        assert_eq!(unique.find(&3), Some(&id));

        let mut non_unique = OrderedNonUnique::<u64, ObjectIdType>::default();
        non_unique.insert(1, id).unwrap();
        non_unique.insert(2, other).unwrap();
        non_unique.check_replace(&1, &3, &id).unwrap();
        non_unique.remove(&1, &id).unwrap();
        non_unique.insert(3, id).unwrap();
        assert_eq!(non_unique.find(&3), Some(&[id][..]));

        let mut hashed = HashedUnique::<u64, ObjectIdType>::default();
        hashed.insert(1, id).unwrap();
        hashed.insert(2, other).unwrap();
        hashed.check_replace(&1, &3, &id).unwrap();
        assert!(matches!(
            hashed.check_replace(&1, &2, &id),
            Err(IndexError::DuplicateKey)
        ));
        hashed.remove(&1, &id).unwrap();
        hashed.insert(3, id).unwrap();
        assert_eq!(hashed.find(&3), Some(&id));

        let mut hashed_non_unique = HashedNonUnique::<u64, ObjectIdType>::default();
        hashed_non_unique.insert(1, id).unwrap();
        hashed_non_unique.insert(2, other).unwrap();
        hashed_non_unique.check_replace(&1, &3, &id).unwrap();
        hashed_non_unique.remove(&1, &id).unwrap();
        hashed_non_unique.insert(3, id).unwrap();
        assert_eq!(hashed_non_unique.find(&3), Some(&[id][..]));
    }

    #[test]
    fn composite_key_orders_by_its_ord() {
        let mut index = OrderedUnique::<CompositeKey, ObjectIdType>::default();
        let id = ObjectIdType::new(1, 2, 0).unwrap();
        let key = |asset, balance| CompositeKey {
            asset,
            balance: std::cmp::Reverse(balance),
        };
        index.insert(key(1, 10), id).unwrap();
        index.insert(key(1, 20), ObjectIdType::new(1, 2, 1).unwrap()).unwrap();
        index.insert(key(1, 5), ObjectIdType::new(1, 2, 2).unwrap()).unwrap();
        let keys: Vec<_> = index.keys().copied().collect();
        assert_eq!(
            keys,
            vec![key(1, 20), key(1, 10), key(1, 5)],
            "the balance component descends"
        );
    }

    #[test]
    fn container_insert_find_modify_remove() {
        let mut indices = TestIndices::new();
        let id = indices.insert_object(object(0, 10, 100, 1)).unwrap();
        assert_eq!(id.to_string(), "1.2.0");
        assert!(indices.contains(id));
        assert!(!indices.contains(ObjectIdType::new(1, 2, 9).unwrap()));
        assert_eq!(indices.get(id).unwrap().value, 10);
        assert_eq!(indices.by_value.find(&10).unwrap(), &[id]);
        assert_eq!(indices.by_owner.find(&100), Some(&id));
        assert_eq!(indices.by_tag.find(&1).unwrap(), &[id]);

        indices.replace_object(object(0, 20, 200, 2)).unwrap();
        assert_eq!(indices.get(id).unwrap().value, 20);
        assert!(indices.by_value.find(&10).is_none());
        assert_eq!(indices.by_value.find(&20).unwrap(), &[id]);
        assert_eq!(indices.by_owner.find(&200), Some(&id));

        indices.remove_object(id).unwrap();
        assert!(indices.is_empty());
        assert!(indices.by_value.is_empty());
        assert!(indices.by_owner.is_empty());
        assert!(indices.by_tag.is_empty());
    }

    #[test]
    fn container_rejects_duplicates_in_every_index_kind() {
        let mut indices = TestIndices::new();
        indices.insert_object(object(0, 1, 10, 1)).unwrap();

        // Primary duplicate.
        assert!(matches!(
            indices.insert_object(object(0, 2, 11, 2)),
            Err(IndexError::DuplicateObject(_))
        ));
        // ordered_unique composite duplicate: same value gives the same key.
        let mut duplicate = object(1, 1, 12, 3);
        duplicate.value = 1;
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
        // hashed_unique owner.
        assert!(matches!(
            indices.insert_object(object(2, 2, 10, 4)),
            Err(IndexError::DuplicateKey)
        ));
        // hashed_non_unique tag is allowed to repeat.
        indices.insert_object(object(3, 2, 13, 1)).unwrap();
        assert_eq!(indices.by_tag.find(&1).unwrap().len(), 2);
        // The unique composite key still rejects a repeated value.
        assert!(matches!(
            indices.insert_object(object(4, 1, 14, 5)),
            Err(IndexError::DuplicateKey)
        ));
        indices.insert_object(object(5, 4, 15, 5)).unwrap();
        assert_eq!(
            indices.by_value.find(&4).unwrap(),
            &[ObjectIdType::new(1, 2, 5).unwrap()]
        );
    }

    #[test]
    fn primary_iteration_is_ordered_by_the_first_index() {
        let mut indices = TestIndices::new();
        for instance in [4, 2, 9, 1] {
            indices
                .insert_object(object(instance, instance, instance, instance))
                .unwrap();
        }
        let ids: Vec<_> = indices.primary_ids_in_order();
        assert_eq!(
            ids.iter().map(|id| id.instance()).collect::<Vec<_>>(),
            vec![1, 2, 4, 9]
        );
        let mut visited = Vec::new();
        indices.for_each_in_order(&mut |obj| visited.push(obj.id().instance()));
        assert_eq!(visited, vec![1, 2, 4, 9]);
    }

    #[test]
    fn generic_index_allocates_ids_and_keeps_them_on_failure() {
        let mut index = TestIndex::new();
        assert_eq!(index.get_next_id().to_string(), "1.2.0");

        let first = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 1;
                obj.owner = 1;
            })
            .unwrap();
        assert_eq!(first.to_string(), "1.2.0");
        assert_eq!(index.get_next_id().to_string(), "1.2.1");

        // A uniqueness violation does not consume the next id.
        let failed = index.create(&mut |obj| {
            let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
            obj.value = 2;
            obj.owner = 1;
        });
        assert!(matches!(failed, Err(IndexError::CreateUniqueness)));
        assert_eq!(index.get_next_id().to_string(), "1.2.1");

        let second = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 2;
                obj.owner = 2;
            })
            .unwrap();
        assert_eq!(second.to_string(), "1.2.1");
    }

    #[test]
    fn generic_index_modify_and_remove() {
        let mut index = TestIndex::new();
        let id = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 3;
                obj.owner = 30;
                obj.tag = 300;
            })
            .unwrap();

        index
            .modify(id, &mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 4;
                obj.owner = 40;
            })
            .unwrap();
        let object = index.get(id).unwrap();
        let object = object.as_any().downcast_ref::<TestObject>().unwrap();
        assert_eq!((object.value, object.owner), (4, 40));
        assert_eq!(index.indices().by_value.find(&4).unwrap(), &[id]);
        assert!(index.indices().by_value.find(&3).is_none());

        // Changing the id is rejected.
        assert!(matches!(
            index.modify(id, &mut |obj| {
                obj.set_id(ObjectIdType::new(1, 2, 99).unwrap());
            }),
            Err(IndexError::IdChanged { .. })
        ));

        // A uniqueness violation leaves the object unchanged.
        let other = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.owner = 41;
            })
            .unwrap();
        assert!(matches!(
            index.modify(other, &mut |obj| {
                obj.as_any_mut().downcast_mut::<TestObject>().unwrap().owner = 40;
            }),
            Err(IndexError::ModifyUniqueness)
        ));
        assert_eq!(
            index
                .get(other)
                .unwrap()
                .as_any()
                .downcast_ref::<TestObject>()
                .unwrap()
                .owner,
            41
        );

        index.remove(id).unwrap();
        assert!(index.find(id).is_none());
        assert!(index.indices().by_owner.find(&40).is_none());
    }

    #[test]
    #[ignore = "Rattle panics abort the process instead of unwinding; the host test checks unwind recovery"]
    fn generic_index_callbacks_that_throw_leave_the_object_alone() {
        let mut index = TestIndex::new();
        let id = index.create(&mut |_| {}).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = index.modify(id, &mut |_| panic!("expected"));
        }));
        assert!(result.is_err());
        assert!(index.find(id).is_some());
    }

    #[test]
    fn generic_index_pack_round_trip_and_next_id() {
        let mut index = TestIndex::new();
        let id = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 5;
                obj.owner = 6;
            })
            .unwrap();
        let bytes = index.get(id).unwrap().pack().unwrap();
        let mut other = TestIndex::new();
        let loaded = other.load(&bytes).unwrap();
        assert_eq!(loaded, id);
    }

    #[test]
    fn object_default_and_variant_keep_the_id() {
        let mut index = TestIndex::new();
        let id = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 5;
                obj.owner = 6;
            })
            .unwrap();
        let stored = index.get(id).unwrap();
        let variant = stored.to_variant(crate::object::MAX_NESTING).unwrap();

        let mut object = index.get(id).unwrap().clone_object();
        index.object_default(&mut *object).unwrap();
        assert_eq!(object.id(), id);
        assert_eq!(
            object.as_any().downcast_ref::<TestObject>().unwrap().value,
            0
        );

        index
            .object_from_variant(&variant, &mut *object, crate::object::MAX_NESTING)
            .unwrap();
        assert_eq!(object.id(), id);
        assert_eq!(
            object.as_any().downcast_ref::<TestObject>().unwrap().value,
            5
        );
    }

    #[test]
    fn sparse_index_insert_find_remove() {
        let mut index: SparseIndex<TestObject> = SparseIndex::new();
        let id = index
            .create(&mut |obj| {
                obj.as_any_mut().downcast_mut::<TestObject>().unwrap().value = 1;
            })
            .unwrap();
        assert_eq!(index.get(id).unwrap().as_any().downcast_ref::<TestObject>().unwrap().value, 1);
        assert_eq!(index.indices().by_id().find(&id), Some(&id));
        assert!(matches!(
            index.insert(Box::new({
                let mut obj = TestObject::default();
                obj.base.id = id;
                obj
            })),
            Err(IndexError::InsertUniqueness)
        ));
        index.remove(id).unwrap();
        assert!(index.find(id).is_none());
        assert!(index.indices().by_id().is_empty());
    }

    #[test]
    fn save_and_open_round_trip() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "db-core-generic-index-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.bin");

        let mut index = TestIndex::new();
        for (value, owner) in [(2, 20), (1, 10), (3, 30)] {
            index
                .create(&mut |obj| {
                    let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                    obj.value = value;
                    obj.owner = owner;
                })
                .unwrap();
        }
        index.save(&path).unwrap();
        let next = index.get_next_id();

        let mut reopened = TestIndex::new();
        let mut loaded = Vec::new();
        reopened
            .open(&path, &mut |obj| {
                loaded.push(obj.id());
                Ok(())
            })
            .unwrap();
        assert_eq!(reopened.get_next_id(), next);
        assert_eq!(loaded.len(), 3);
        assert_eq!(
            reopened.indices().primary_ids_in_order(),
            index.indices().primary_ids_in_order()
        );

        // A wrong version is refused.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[8] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();
        let mut bad = TestIndex::new();
        assert!(matches!(
            bad.open(&path, &mut |_| Ok(())),
            Err(IndexError::IncompatibleVersion)
        ));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

