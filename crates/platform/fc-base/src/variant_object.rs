//! Port of `libraries/fc/include/fc/variant_object.hpp` and
//! `libraries/fc/src/variant_object.cpp`.
//!
//! `fc::variant_object` is an insertion-ordered dictionary of
//! [`Variant`] values, and `fc::mutable_variant_object` is its writable
//! companion. Keys may repeat: `set` replaces the first match while
//! `operator()(key, value)` appends without looking, and lookup always finds
//! the first entry.
//!
//! The C++ `variant_object` keeps its entries behind a
//! `std::shared_ptr<std::vector<entry>>` and copies on write. Here the entries
//! are an owned `Vec<Entry>`, so a clone is a deep copy. Copy-on-write was an
//! optimization with no observable effect through this API, and Rust's
//! ownership rules give the same results.
//!
//! `operator[]` on a missing key throws `key_not_found_exception` in C++; it is
//! [`VariantObject::index`] here, returning
//! [`VariantError::KeyNotFound`](crate::variant::VariantError::KeyNotFound).
//! The mutable `operator[]` inserts a null value, as in C++, and is
//! [`MutableVariantObject::index_mut`].
//!
//! `fc::limited_mutable_variant_object` catches conversion failures at a
//! depth limit. Its constructor's `FC_ASSERT` becomes a `Result`, and its
//! depth counter saturates instead of wrapping when the limit is zero (the
//! value is never read in that case).

use std::slice;

use crate::variant::{OutputFormatting, Variant, VariantError};

/// `fc::variant_object::entry`, one key/value pair.
#[derive(Clone, Debug)]
pub struct Entry {
    key: String,
    value: Variant,
}

impl Entry {
    /// `entry(string k, variant v)`.
    pub fn new(key: impl Into<String>, value: Variant) -> Self {
        Entry {
            key: key.into(),
            value,
        }
    }

    /// `key()`.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// `value() const`.
    pub fn value(&self) -> &Variant {
        &self.value
    }

    /// The non-const `value()`.
    pub fn value_mut(&mut self) -> &mut Variant {
        &mut self.value
    }

    /// `set(variant v)`: replace the value.
    pub fn set(&mut self, value: Variant) {
        self.value = value;
    }
}

impl Default for Entry {
    fn default() -> Self {
        Entry::new(String::new(), Variant::Null)
    }
}

/// `fc::variant_object`: an order-preserving, read-only dictionary.
#[derive(Clone, Debug, Default)]
pub struct VariantObject {
    entries: Vec<Entry>,
}

impl VariantObject {
    /// The default constructor: an empty object.
    pub fn new() -> Self {
        VariantObject {
            entries: Vec::new(),
        }
    }

    /// `variant_object(string key, variant val)`.
    pub fn with(key: impl Into<String>, value: Variant) -> Self {
        VariantObject {
            entries: vec![Entry::new(key, value)],
        }
    }

    /// Build from already-ordered entries.
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        VariantObject { entries }
    }

    /// `begin()`/`end()`: the entries in insertion order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The C++ `const_iterator` pair.
    pub fn iter(&self) -> slice::Iter<'_, Entry> {
        self.entries.iter()
    }

    /// `find(key)`, returning the first matching entry.
    pub fn find(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.key == key)
    }

    /// The value of the first entry named `key`.
    pub fn get(&self, key: &str) -> Option<&Variant> {
        self.find(key).map(Entry::value)
    }

    /// `operator[](key) const`: the first value, or a key-not-found error.
    pub fn index(&self, key: &str) -> Result<&Variant, VariantError> {
        self.get(key).ok_or_else(|| VariantError::KeyNotFound {
            key: key.to_string(),
        })
    }

    /// `size()`.
    pub fn size(&self) -> usize {
        self.entries.len()
    }

    /// `size() == 0`.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `contains(key)`.
    pub fn contains(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// The entries as a [`Variant::Object`], for JSON serialization.
    pub fn as_variant(&self) -> Variant {
        Variant::Object(self.clone())
    }

    /// `fc::json::to_string` for this object.
    pub fn to_json_string(
        &self,
        format: OutputFormatting,
        max_depth: u32,
    ) -> Result<String, VariantError> {
        self.as_variant().to_json_string(format, max_depth)
    }

    /// `fc::json::to_pretty_string` for this object.
    pub fn to_pretty_json_string(
        &self,
        format: OutputFormatting,
        max_depth: u32,
    ) -> Result<String, VariantError> {
        self.as_variant().to_pretty_json_string(format, max_depth)
    }
}

impl<'a> IntoIterator for &'a VariantObject {
    type Item = &'a Entry;
    type IntoIter = slice::Iter<'a, Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl From<MutableVariantObject> for VariantObject {
    fn from(value: MutableVariantObject) -> Self {
        VariantObject {
            entries: value.entries,
        }
    }
}

impl From<&MutableVariantObject> for VariantObject {
    fn from(value: &MutableVariantObject) -> Self {
        VariantObject {
            entries: value.entries.clone(),
        }
    }
}

/// `fc::mutable_variant_object`: the writable companion of [`VariantObject`].
#[derive(Clone, Debug, Default)]
pub struct MutableVariantObject {
    entries: Vec<Entry>,
}

impl MutableVariantObject {
    /// An empty object.
    pub fn new() -> Self {
        MutableVariantObject {
            entries: Vec::new(),
        }
    }

    /// `mutable_variant_object(string key, variant val)`.
    pub fn with(key: impl Into<String>, value: Variant) -> Self {
        MutableVariantObject {
            entries: vec![Entry::new(key, value)],
        }
    }

    /// Build from already-ordered entries.
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        MutableVariantObject { entries }
    }

    /// The entries in insertion order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The C++ `begin()`/`end()` on a const object.
    pub fn iter(&self) -> slice::Iter<'_, Entry> {
        self.entries.iter()
    }

    /// The C++ `begin()`/`end()` on a mutable object.
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, Entry> {
        self.entries.iter_mut()
    }

    /// `find(key) const`, the first matching entry.
    pub fn find(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.key == key)
    }

    /// The mutable `find(key)`.
    pub fn find_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.key == key)
    }

    /// The value of the first entry named `key`.
    pub fn get(&self, key: &str) -> Option<&Variant> {
        self.find(key).map(Entry::value)
    }

    /// `operator[](key) const`.
    pub fn index(&self, key: &str) -> Result<&Variant, VariantError> {
        self.get(key).ok_or_else(|| VariantError::KeyNotFound {
            key: key.to_string(),
        })
    }

    /// The non-const `operator[](key)`: insert a null value if absent.
    pub fn index_mut(&mut self, key: &str) -> &mut Variant {
        let position = self.entries.iter().position(|entry| entry.key == key);
        let position = match position {
            Some(position) => position,
            None => {
                self.entries.push(Entry::new(key, Variant::Null));
                self.entries.len() - 1
            }
        };
        self.entries[position].value_mut()
    }

    /// `size()`.
    pub fn size(&self) -> usize {
        self.entries.len()
    }

    /// `size() == 0`.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `contains(key)`.
    pub fn contains(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// `reserve(s)`.
    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }

    /// `erase(key)`: remove the first entry named `key`, if any.
    pub fn erase(&mut self, key: &str) {
        if let Some(position) = self.entries.iter().position(|entry| entry.key == key) {
            self.entries.remove(position);
        }
    }

    /// `set(key, var)`: replace the first match, or append.
    pub fn set(&mut self, key: impl Into<String>, value: Variant) -> &mut Self {
        let key = key.into();
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.key == key) {
            entry.set(value);
        } else {
            self.entries.push(Entry::new(key, value));
        }
        self
    }

    /// `operator()(key, var)`: append without checking for duplicates.
    pub fn push(&mut self, key: impl Into<String>, value: Variant) -> &mut Self {
        self.entries.push(Entry::new(key, value));
        self
    }

    /// `operator()(const variant_object&)`: copy every entry in with `set`.
    pub fn extend_from_object(&mut self, other: &VariantObject) -> &mut Self {
        for entry in other.entries() {
            self.set(entry.key().to_string(), entry.value().clone());
        }
        self
    }

    /// `operator()(const mutable_variant_object&)`.
    pub fn extend_from_mutable(&mut self, other: &MutableVariantObject) -> &mut Self {
        // Snapshot `other` first so `self.extend_from_mutable(self)` is neither
        // an aliasing borrow nor a mutation during iteration. The C++ guards
        // that case with an early return; setting each existing key to its own
        // value leaves the object unchanged, which is the same result.
        let entries: Vec<Entry> = other.entries().to_vec();
        for entry in entries {
            self.set(entry.key().to_string(), entry.value().clone());
        }
        self
    }

    /// The entries as a [`Variant::Object`].
    pub fn as_variant(&self) -> Variant {
        Variant::Object(VariantObject::from(self))
    }

    /// Convert into the immutable object.
    pub fn into_object(self) -> VariantObject {
        VariantObject::from(self)
    }
}

impl<'a> IntoIterator for &'a MutableVariantObject {
    type Item = &'a Entry;
    type IntoIter = slice::Iter<'a, Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl<'a> IntoIterator for &'a mut MutableVariantObject {
    type Item = &'a mut Entry;
    type IntoIter = slice::IterMut<'a, Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter_mut()
    }
}

impl From<VariantObject> for MutableVariantObject {
    fn from(value: VariantObject) -> Self {
        MutableVariantObject {
            entries: value.entries,
        }
    }
}

impl From<&VariantObject> for MutableVariantObject {
    fn from(value: &VariantObject) -> Self {
        MutableVariantObject {
            entries: value.entries.clone(),
        }
    }
}

/// The entry appended when a conversion reaches the depth limit.
pub const DEPTH_LIMIT_MESSAGE: &str = "[ERROR: Recusion depth exceeded!]";
/// The entry appended when a conversion fails and exceptions are skipped.
pub const CONVERSION_ERROR_MESSAGE: &str =
    "[ERROR: Caught exception while converting data to variant]";
/// The entry appended when copying a `variant_object` fails.
pub const OBJECT_ERROR_MESSAGE: &str =
    "[ERROR: Caught exception in operator()( const variant_object& ).]";

/// `fc::limited_mutable_variant_object`.
///
/// The C++ constructor asserts `max_depth > 0` unless it is skipping
/// exceptions; [`LimitedMutableVariantObject::new`] returns that error
/// instead.
#[derive(Clone, Debug)]
pub struct LimitedMutableVariantObject {
    object: MutableVariantObject,
    max_depth: u32,
    reached_depth_limit: bool,
    skip_on_exception: bool,
}

impl LimitedMutableVariantObject {
    /// `limited_mutable_variant_object(uint32_t max_depth, bool skip)`.
    pub fn new(max_depth: u32, skip_on_exception: bool) -> Result<Self, VariantError> {
        let reached_depth_limit = max_depth == 0;
        let mut object = MutableVariantObject::new();
        if !skip_on_exception {
            if max_depth == 0 {
                return Err(VariantError::RecursionDepthExceeded);
            }
        } else if max_depth == 0 {
            object.set("__err_msg", Variant::String(DEPTH_LIMIT_MESSAGE.to_string()));
        }
        Ok(LimitedMutableVariantObject {
            object,
            // The C++ computes `m - 1`, which wraps when `m` is zero; the
            // wrapped value is never read because every method returns early.
            max_depth: max_depth.saturating_sub(1),
            reached_depth_limit,
            skip_on_exception,
        })
    }

    /// The wrapped mutable object.
    pub fn object(&self) -> &MutableVariantObject {
        &self.object
    }

    /// Consume the wrapper.
    pub fn into_object(self) -> MutableVariantObject {
        self.object
    }

    /// `reached_depth_limit`.
    pub fn reached_depth_limit(&self) -> bool {
        self.reached_depth_limit
    }

    /// `skip_on_exception`.
    pub fn skip_on_exception(&self) -> bool {
        self.skip_on_exception
    }

    /// `operator()(key, value)`: convert with the stored depth, catching
    /// errors when `skip_on_exception` is set.
    pub fn set_value<T>(&mut self, key: impl Into<String>, value: &T) -> Result<&mut Self, VariantError>
    where
        T: crate::variant::ToVariant + ?Sized,
    {
        if self.reached_depth_limit {
            return Ok(self);
        }
        match value.to_variant(self.max_depth) {
            Ok(converted) => {
                self.object.set(key, converted);
                Ok(self)
            }
            Err(error) => {
                if self.skip_on_exception {
                    self.object.set(
                        key,
                        Variant::String(CONVERSION_ERROR_MESSAGE.to_string()),
                    );
                    Ok(self)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// `operator()(const variant_object& vo)`.
    pub fn extend_from_object(&mut self, other: &VariantObject) -> Result<&mut Self, VariantError> {
        if self.reached_depth_limit {
            return Ok(self);
        }
        self.object.extend_from_object(other);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant::DEFAULT_MAX_RECURSION_DEPTH;

    fn object_with_three_entries() -> VariantObject {
        let mut mutable = MutableVariantObject::new();
        mutable.push("b", Variant::Uint64(2));
        mutable.push("a", Variant::String("first".to_string()));
        mutable.push("c", Variant::Bool(true));
        VariantObject::from(mutable)
    }

    #[test]
    fn entry_accessors() {
        let mut entry = Entry::new("key", Variant::Int64(1));
        assert_eq!(entry.key(), "key");
        assert_eq!(entry.value(), &Variant::Int64(1));
        *entry.value_mut() = Variant::Int64(2);
        assert_eq!(entry.value(), &Variant::Int64(2));
        entry.set(Variant::String("three".to_string()));
        assert_eq!(entry.value(), &Variant::String("three".to_string()));
        let default = Entry::default();
        assert_eq!(default.key(), "");
        assert!(matches!(default.value(), Variant::Null));
    }

    #[test]
    fn preserves_insertion_order() {
        let object = object_with_three_entries();
        let keys: Vec<&str> = object.iter().map(Entry::key).collect();
        assert_eq!(keys, vec!["b", "a", "c"]);
        assert_eq!(object.size(), 3);
        assert!(!object.is_empty());
    }

    #[test]
    fn lookup_returns_first_match() {
        let mut mutable = MutableVariantObject::new();
        mutable.push("dup", Variant::Uint64(1));
        mutable.push("dup", Variant::Uint64(2));
        let object = VariantObject::from(mutable);
        assert_eq!(object.find("dup").map(Entry::value), Some(&Variant::Uint64(1)));
        assert_eq!(object.get("dup"), Some(&Variant::Uint64(1)));
        assert_eq!(object.index("dup"), Ok(&Variant::Uint64(1)));
        assert!(object.contains("dup"));
        assert!(!object.contains("missing"));
    }

    #[test]
    fn missing_key_is_an_error() {
        let object = VariantObject::new();
        assert_eq!(
            object.index("nope"),
            Err(VariantError::KeyNotFound {
                key: "nope".to_string()
            })
        );
        let mutable = MutableVariantObject::new();
        assert_eq!(
            mutable.index("nope"),
            Err(VariantError::KeyNotFound {
                key: "nope".to_string()
            })
        );
    }

    #[test]
    fn mutable_index_inserts_a_null() {
        let mut object = MutableVariantObject::new();
        assert!(matches!(object.index_mut("new"), Variant::Null));
        assert_eq!(object.size(), 1);
        *object.index_mut("new") = Variant::Uint64(9);
        assert_eq!(object.get("new"), Some(&Variant::Uint64(9)));
        assert_eq!(object.size(), 1);
    }

    #[test]
    fn set_replaces_first_and_push_appends() {
        let mut object = MutableVariantObject::new();
        object.push("k", Variant::Uint64(1));
        object.push("k", Variant::Uint64(2));
        object.set("k", Variant::Uint64(3));
        assert_eq!(object.size(), 2);
        let values: Vec<&Variant> = object.iter().map(Entry::value).collect();
        assert_eq!(values, vec![&Variant::Uint64(3), &Variant::Uint64(2)]);
        object.set("other", Variant::Uint64(4));
        assert_eq!(object.size(), 3);
        assert_eq!(object.get("other"), Some(&Variant::Uint64(4)));
    }

    #[test]
    fn erase_removes_the_first_match() {
        let mut object = MutableVariantObject::new();
        object.push("k", Variant::Uint64(1));
        object.push("k", Variant::Uint64(2));
        object.erase("k");
        assert_eq!(object.size(), 1);
        assert_eq!(object.get("k"), Some(&Variant::Uint64(2)));
        object.erase("missing");
        assert_eq!(object.size(), 1);
    }

    #[test]
    fn reserve_keeps_contents() {
        let mut object = MutableVariantObject::new();
        object.set("a", Variant::Bool(true));
        object.reserve(32);
        assert_eq!(object.size(), 1);
        assert!(matches!(object.get("a"), Some(Variant::Bool(true))));
    }

    #[test]
    fn conversions_between_the_two_objects() {
        let object = object_with_three_entries();
        let mutable = MutableVariantObject::from(&object);
        assert_eq!(mutable.size(), 3);
        let mutable = MutableVariantObject::from(object.clone());
        let round_trip = VariantObject::from(mutable);
        assert_eq!(round_trip.size(), 3);
        let keys: Vec<&str> = round_trip.iter().map(Entry::key).collect();
        assert_eq!(keys, vec!["b", "a", "c"]);
    }

    #[test]
    fn extend_from_objects() {
        let first = object_with_three_entries();
        let mut second = MutableVariantObject::new();
        second.push("a", Variant::String("replaced".to_string()));
        second.extend_from_object(&first);
        assert_eq!(second.get("a"), Some(&Variant::String("first".to_string())));
        assert_eq!(second.size(), 3);

        let mut third = MutableVariantObject::new();
        third.extend_from_mutable(&second);
        assert_eq!(third.size(), 3);
        // Extending with itself is a no-op, as the C++ checks.
        third.extend_from_mutable(&third.clone());
        assert_eq!(third.size(), 3);
    }

    #[test]
    fn iterators_see_mutations() {
        let mut object = MutableVariantObject::new();
        object.push("a", Variant::Uint64(1));
        for entry in &mut object {
            entry.set(Variant::Uint64(2));
        }
        assert_eq!(object.get("a"), Some(&Variant::Uint64(2)));
        let immutable = VariantObject::from(object);
        let collected: Vec<&Variant> = (&immutable).into_iter().map(Entry::value).collect();
        assert_eq!(collected, vec![&Variant::Uint64(2)]);
    }

    #[test]
    fn pretty_printing_delegates_to_variant() {
        let object = object_with_three_entries();
        let compact = object
            .to_json_string(
                OutputFormatting::LegacyGenerator,
                DEFAULT_MAX_RECURSION_DEPTH,
            )
            .unwrap();
        assert_eq!(compact, r#"{"b":2,"a":"first","c":true}"#);
        let pretty = object
            .to_pretty_json_string(
                OutputFormatting::LegacyGenerator,
                DEFAULT_MAX_RECURSION_DEPTH,
            )
            .unwrap();
        assert_eq!(
            pretty,
            "{\n  \"b\": 2,\n  \"a\": \"first\",\n  \"c\": true\n}"
        );
    }

    #[test]
    fn limited_object_checks_depth() {
        assert_eq!(
            LimitedMutableVariantObject::new(0, false).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        let mut limited = LimitedMutableVariantObject::new(0, true).unwrap();
        assert!(limited.reached_depth_limit());
        assert_eq!(
            limited.object().get("__err_msg"),
            Some(&Variant::String(DEPTH_LIMIT_MESSAGE.to_string()))
        );
        limited.set_value("ignored", &1u64).unwrap();
        assert_eq!(limited.object().size(), 1);

        let mut limited = LimitedMutableVariantObject::new(2, false).unwrap();
        assert!(!limited.reached_depth_limit());
        limited.set_value("k", &1u64).unwrap();
        assert_eq!(limited.object().get("k"), Some(&Variant::Uint64(1)));
        let object = limited.into_object();
        assert_eq!(object.size(), 1);
    }
}
