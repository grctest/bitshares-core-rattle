//! Port of `libraries/fc/include/fc/container/{flat.hpp,flat_fwd.hpp,zeroed_array.hpp}`.
//!
//! ## Flat containers
//!
//! `fc::flat_set` and `fc::flat_map` are aliases of Boost.Container's sorted,
//! contiguous containers. Rust's [`BTreeSet`]/[`BTreeMap`] are the closest
//! standard equivalents (sorted, ordered iteration), so:
//!
//! ```ignore
//! pub type FlatSet<T> = BTreeSet<T>;
//! pub type FlatMap<K, V> = BTreeMap<K, V>;
//! ```
//!
//! `flat_fwd.hpp` also declares the raw pack/unpack overloads and the
//! `boost::interprocess::vector` alias. Raw serialization needs `fc/io/raw`,
//! which this crate does not have, and the shared-memory allocator has no std
//! equivalent; both are deferred. The variant conversions of `flat.hpp` are
//! ported as [`FlatSet`]/[`FlatMap`] [`ToVariant`]/[`FromVariant`] impls and as
//! the free functions [`flat_set_to_variant`], [`flat_set_from_variant`],
//! [`flat_map_to_variant`] and [`flat_map_from_variant`]. They keep the C++
//! depth checks: `max_depth > 0`, then one level is consumed.
//!
//! ## Zeroed array
//!
//! `fc::zero_initialized_array<T, N>` is a `std::array<T, N>` whose default
//! constructor value-initializes, so the specialization for `unsigned char`
//! gives all zeros. [`ZeroInitializedArray`] keeps that behavior for every
//! `T: Default` (for `u8`, `Default` is zero), and keeps the `get_typename`,
//! variant and raw hooks that can be expressed here: the typename and variant
//! ones. The raw hooks wait for `fc/io/raw`. `std::tuple_size` has no Rust
//! counterpart; use [`ZeroInitializedArray::as_array`].

use crate::reflect::GetTypename;
use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut, Index, IndexMut};

/// `FC_PACK_MAX_DEPTH` from `fc/config.hpp`.
pub const FC_PACK_MAX_DEPTH: u32 = 1000;

/// `FC_MAX_PREALLOC_SIZE` from `fc/config.hpp`.
pub const FC_MAX_PREALLOC_SIZE: u64 = 256;

/// `fc::flat_set<T>`: a sorted set.
pub type FlatSet<T> = BTreeSet<T>;

/// `fc::flat_map<K, V>`: a sorted map.
pub type FlatMap<K, V> = BTreeMap<K, V>;

/// `to_variant(flat_set, variant, max_depth)`.
pub fn flat_set_to_variant<T: ToVariant>(
    value: &FlatSet<T>,
    max_depth: u32,
) -> Result<Variant, VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let depth = max_depth - 1;
    let mut items = Vec::with_capacity(value.len());
    for item in value {
        items.push(item.to_variant(depth)?);
    }
    Ok(Variant::Array(items))
}

/// `from_variant(variant, flat_set, max_depth)`.
pub fn flat_set_from_variant<T: FromVariant + Ord>(
    value: &Variant,
    max_depth: u32,
) -> Result<FlatSet<T>, VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let depth = max_depth - 1;
    let array = value.get_array()?;
    let mut result = FlatSet::new();
    for item in array {
        result.insert(T::from_variant(item, depth)?);
    }
    Ok(result)
}

/// `to_variant(flat_map, variant, max_depth)`.
pub fn flat_map_to_variant<K: ToVariant, V: ToVariant>(
    value: &FlatMap<K, V>,
    max_depth: u32,
) -> Result<Variant, VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let depth = max_depth - 1;
    let mut items = Vec::with_capacity(value.len());
    for (key, item) in value {
        // The C++ packs `std::pair<K, V>`; the ported pair conversion is a
        // two-element array.
        items.push(Variant::Array(vec![
            key.to_variant(depth)?,
            item.to_variant(depth)?,
        ]));
    }
    Ok(Variant::Array(items))
}

/// `from_variant(variant, flat_map, max_depth)`.
pub fn flat_map_from_variant<K: FromVariant + Ord + Default, V: FromVariant + Default>(
    value: &Variant,
    max_depth: u32,
) -> Result<FlatMap<K, V>, VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let depth = max_depth - 1;
    let array = value.get_array()?;
    let mut result = FlatMap::new();
    for item in array {
        let (key, value) = <(K, V)>::from_variant(item, depth)?;
        result.insert(key, value);
    }
    Ok(result)
}

impl<T: ToVariant> ToVariant for FlatSet<T> {
    /// `to_variant(flat_set)`, keeping the depth check.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        flat_set_to_variant(self, max_depth)
    }
}

impl<T: FromVariant + Ord> FromVariant for FlatSet<T> {
    /// `from_variant(flat_set)`, keeping the depth check.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        flat_set_from_variant(value, max_depth)
    }
}

impl<K: ToVariant, V: ToVariant> ToVariant for FlatMap<K, V> {
    /// `to_variant(flat_map)`, keeping the depth check.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        flat_map_to_variant(self, max_depth)
    }
}

impl<K: FromVariant + Ord + Default, V: FromVariant + Default> FromVariant for FlatMap<K, V> {
    /// `from_variant(flat_map)`, keeping the depth check.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        flat_map_from_variant(value, max_depth)
    }
}

/// `fc::zero_initialized_array<T, N>`: a fixed array whose default value has
/// every element default-initialized (zero for `unsigned char`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ZeroInitializedArray<T, const N: usize>([T; N]);

impl<T: Default, const N: usize> Default for ZeroInitializedArray<T, N> {
    /// The C++ default constructor `std::array<T, N>()`, which
    /// value-initializes every element.
    fn default() -> Self {
        ZeroInitializedArray(std::array::from_fn(|_| T::default()))
    }
}

impl<T, const N: usize> ZeroInitializedArray<T, N> {
    /// Wrap an existing array.
    pub fn new(array: [T; N]) -> Self {
        ZeroInitializedArray(array)
    }

    /// The underlying `std::array`.
    pub fn as_array(&self) -> &[T; N] {
        &self.0
    }

    /// The underlying `std::array`, mutably.
    pub fn as_array_mut(&mut self) -> &mut [T; N] {
        &mut self.0
    }

    /// Consume the wrapper.
    pub fn into_array(self) -> [T; N] {
        self.0
    }
}

impl<T, const N: usize> Deref for ZeroInitializedArray<T, N> {
    type Target = [T; N];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T, const N: usize> DerefMut for ZeroInitializedArray<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T, const N: usize> AsRef<[T]> for ZeroInitializedArray<T, N> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}

impl<T, const N: usize> AsMut<[T]> for ZeroInitializedArray<T, N> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}

impl<T, const N: usize> Index<usize> for ZeroInitializedArray<T, N> {
    type Output = T;

    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}

impl<T, const N: usize> IndexMut<usize> for ZeroInitializedArray<T, N> {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.0[index]
    }
}

impl<T, const N: usize> From<[T; N]> for ZeroInitializedArray<T, N> {
    fn from(array: [T; N]) -> Self {
        ZeroInitializedArray(array)
    }
}

impl<T, const N: usize> From<ZeroInitializedArray<T, N>> for [T; N] {
    fn from(value: ZeroInitializedArray<T, N>) -> Self {
        value.0
    }
}

impl<T: GetTypename, const N: usize> GetTypename for ZeroInitializedArray<T, N> {
    /// `get_typename<zero_initialized_array<T,N>>::name()`.
    fn name() -> String {
        format!("zero_initialized_array<{},{}>", T::name(), N)
    }
}

impl<T: ToVariant, const N: usize> ToVariant for ZeroInitializedArray<T, N> {
    /// `to_variant` forwards to the underlying `std::array` conversion.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let mut items = Vec::with_capacity(N);
        for item in &self.0 {
            items.push(item.to_variant(depth)?);
        }
        Ok(Variant::Array(items))
    }
}

impl<T: FromVariant + Default, const N: usize> FromVariant for ZeroInitializedArray<T, N> {
    /// `from_variant` forwards to the underlying `std::array` conversion.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let array = value.get_array()?;
        let mut items: [T; N] = std::array::from_fn(|_| T::default());
        for (index, item) in array.iter().enumerate().take(N) {
            items[index] = T::from_variant(item, depth)?;
        }
        Ok(ZeroInitializedArray(items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_set_variant_round_trip() {
        let mut set = FlatSet::new();
        set.insert(3u32);
        set.insert(1);
        set.insert(2);
        let variant = set.to_variant(10).unwrap();
        assert_eq!(variant.get_array().unwrap().len(), 3);
        // The array is in sorted order.
        assert_eq!(variant.get_array().unwrap()[0].as_int64().unwrap(), 1);
        let restored = FlatSet::<u32>::from_variant(&variant, 10).unwrap();
        assert_eq!(restored, set);
        assert_eq!(
            set.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        assert_eq!(
            FlatSet::<u32>::from_variant(&variant, 0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    #[test]
    fn flat_map_variant_round_trip() {
        let mut map = FlatMap::new();
        map.insert("b".to_string(), 2u32);
        map.insert("a".to_string(), 1);
        let variant = map.to_variant(10).unwrap();
        assert_eq!(variant.get_array().unwrap().len(), 2);
        let restored = FlatMap::<String, u32>::from_variant(&variant, 10).unwrap();
        assert_eq!(restored, map);
        assert_eq!(
            map.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    #[test]
    fn flat_free_functions_match_the_impls() {
        let mut set = FlatSet::new();
        set.insert(7u8);
        let variant = flat_set_to_variant(&set, 3).unwrap();
        assert_eq!(flat_set_from_variant::<u8>(&variant, 3).unwrap(), set);

        let mut map = FlatMap::new();
        map.insert(1u8, "one".to_string());
        let variant = flat_map_to_variant(&map, 3).unwrap();
        assert_eq!(flat_map_from_variant::<u8, String>(&variant, 3).unwrap(), map);
    }

    #[test]
    fn zero_initialized_array_defaults_to_zero() {
        let array = ZeroInitializedArray::<u8, 4>::default();
        assert_eq!(array.as_array(), &[0, 0, 0, 0]);
        assert_eq!(array[2], 0);
        assert_eq!(array.as_ref(), &[0u8, 0, 0, 0]);

        let array = ZeroInitializedArray::<u16, 2>::default();
        assert_eq!(array.into_array(), [0u16, 0]);
    }

    #[test]
    fn zero_initialized_array_behaves_like_an_array() {
        let mut array = ZeroInitializedArray::from([1u8, 2, 3]);
        assert_eq!(array.len(), 3);
        assert_eq!(array[1], 2);
        array[1] = 9;
        assert_eq!(array.as_array(), &[1, 9, 3]);
        let plain: [u8; 3] = array.into();
        assert_eq!(plain, [1, 9, 3]);
    }

    #[test]
    fn zero_initialized_array_typename_and_variant() {
        assert_eq!(
            ZeroInitializedArray::<u8, 32>::name(),
            "zero_initialized_array<uint8_t,32>"
        );
        let array = ZeroInitializedArray::from([1u8, 2]);
        let variant = array.to_variant(5).unwrap();
        assert_eq!(variant.get_array().unwrap().len(), 2);
        let restored = ZeroInitializedArray::<u8, 2>::from_variant(&variant, 5).unwrap();
        assert_eq!(restored, array);
        // A short array keeps the default for the missing tail.
        let short = Variant::Array(vec![Variant::Int64(7)]);
        let restored = ZeroInitializedArray::<u8, 3>::from_variant(&short, 5).unwrap();
        assert_eq!(restored.as_array(), &[7, 0, 0]);
        assert_eq!(
            array.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }
}
