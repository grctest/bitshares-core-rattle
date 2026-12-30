//! Shared protocol compatibility types used by `protocol-auth` and the
//! crates built on it.
//!
//! Each item is a faithful, self-contained counterpart of a C++ type from
//! `libraries/protocol` or `libraries/fc`: the layout, wire format and variant
//! form follow the C++ exactly. The curve operations live in
//! `platform-crypto` and are used by `protocol`'s transaction/block/confidential
//! modules.
//!
//! | Item | C++ original |
//! |---|---|
//! | [`PublicKey`] | `graphene::protocol::public_key_type` (`types.hpp`/`types.cpp`) |
//! | [`Asset`] | `graphene::protocol::asset` (`asset.hpp`) |
//! | [`TimePointSec`] | `fc::time_point_sec` raw serialization |
//! | [`Hash256`] | `fc::sha256` as a value |
//! | [`VoidT`], [`FutureExtensions`], [`Extensions`] | `void_t`, `future_extensions`, `extensions_type` (`base.hpp`) |
//! | [`Extension`] | `graphene::protocol::extension<T>` (`ext.hpp`) |
//! | [`FlatMap`], [`FlatSet`], [`SortKey`] | `fc::flat_map`, `fc::flat_set` and their comparators |
//!
//! `PublicKey` holds the 33-byte compressed key data like the C++
//! `public_key_type::key_data`; `platform_crypto::ecc` supplies curve
//! validation/signing/recovery for callers that need a curve point. Its
//! ordering *is* the C++ ordering, which is by `address(key)` and not by the
//! key bytes (see [`PublicKey`]).

use std::cmp::Ordering;
use std::fmt;
use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::time::TimePointSec as FcTimePointSec;
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::MutableVariantObject;
use fc_crypto::base58;
use fc_crypto::hex;
use fc_io::raw_fwd::{check_array_size, check_depth, Error as PackError, Pack, Unpack};
use fc_io::varint::UnsignedInt;
use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::sha512::Sha512;
use crate::types::config::{ADDRESS_PREFIX, MAX_SHARE_SUPPLY};
use crate::types::ids::AssetId;
use crate::types::object_id::{ObjectIdKind, TypedObjectId};

/// `graphene::protocol::share_type`, an `fc::safe<int64_t>` on the wire.
///
/// Arithmetic that the C++ performs in `fc::safe` is checked here with
/// `checked_*` and reported as an [`ExceptionKind::Overflow`] exception.
pub type ShareType = i64;

/// `graphene::protocol::weight_type`.
pub type WeightType = u16;

/// `FC_ASSERT(condition, message)`.
pub fn assert_with(condition: bool, message: impl Into<String>) -> Result<(), Exception> {
    if condition {
        Ok(())
    } else {
        Err(Exception::with_message(ExceptionKind::Assert, message))
    }
}

/// `fc::variant(optional<T>, max_depth)`: assert, then convert the inner
/// value one level deeper.
pub fn optional_to_variant<T: ToVariant>(
    value: &Option<T>,
    max_depth: u32,
) -> Result<Option<Variant>, VariantError> {
    match value {
        Some(inner) => {
            check_max_depth(max_depth)?;
            Ok(Some(inner.to_variant(max_depth - 1)?))
        }
        None => Ok(None),
    }
}

/// The `fc::from_variant` of an `optional<T>`: null is an invalid optional.
pub fn optional_from_variant<T: FromVariant>(
    value: &Variant,
    max_depth: u32,
) -> Result<Option<T>, VariantError> {
    if value.is_null() {
        Ok(None)
    } else {
        check_max_depth(max_depth)?;
        Ok(Some(T::from_variant(value, max_depth - 1)?))
    }
}

/// `base_operation::calculate_data_fee`, from `operations.cpp`.
///
/// `(uint128(bytes) * price_per_kbyte) / 1024`, asserted to fit
/// `GRAPHENE_MAX_SHARE_SUPPLY`. The intermediate product is 128-bit, exactly
/// like the C++ `fc::uint128_t`.
pub fn calculate_data_fee(bytes: u64, price_per_kbyte: u64) -> Result<u64, Exception> {
    let result = (bytes as u128 * price_per_kbyte as u128) / 1024;
    if result > MAX_SHARE_SUPPLY as u128 {
        return Err(Exception::with_message(
            ExceptionKind::Assert,
            "data fee exceeds the maximum share supply",
        ));
    }
    Ok(result as u64)
}

/// `fc::raw`'s `std::vector<char>`: a varint length and then the bytes.
///
/// Unlike a generic `Vec<T>`, the C++ caps the length at
/// `MAX_ARRAY_ALLOC_SIZE` when reading, so this helper does too.
pub fn pack_char_vector<W: Write + ?Sized>(
    bytes: &[u8],
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    UnsignedInt(bytes.len() as u64).pack(stream, child)?;
    stream.write_all(bytes).map_err(PackError::Io)
}

/// The inverse of [`pack_char_vector`].
pub fn unpack_char_vector<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<Vec<u8>, PackError> {
    let child = check_depth(depth)?;
    let size = UnsignedInt::unpack(stream, child)?.0;
    check_array_size(size)?;
    let mut bytes = vec![0u8; size as usize];
    stream.read_exact(&mut bytes).map_err(PackError::Io)?;
    Ok(bytes)
}

/// The comparator a `flat_map`/`flat_set` key uses in the C++.
///
/// `protocol-types`' object ids do not implement `Ord` (their `PhantomData`
/// marker kinds would have to be `Ord`), and several C++ types order by
/// something other than their natural field order, so sorted containers here
/// take this explicit comparator.
pub trait SortKey {
    fn sort_cmp(&self, other: &Self) -> Ordering;
}

/// `object_id`'s `operator<`: the packed space/type/instance number.
impl<K: ObjectIdKind> SortKey for TypedObjectId<K> {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.to_object_id().number.cmp(&other.to_object_id().number)
    }
}

impl SortKey for FutureExtensions {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.which().cmp(&other.which())
    }
}

impl SortKey for u16 {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for u32 {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for bool {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for i64 {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for String {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for TimePointSec {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.sec_since_epoch().cmp(&other.sec_since_epoch())
    }
}

impl SortKey for Hash256 {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        // fc compares sha256 with memcmp over its bytes.
        self.0.cmp(&other.0)
    }
}

impl SortKey for PublicKey {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl SortKey for crate::types::address::Address {
    fn sort_cmp(&self, other: &Self) -> Ordering {
        // fc compares ripemd160 with memcmp over its bytes.
        self.addr.cmp(&other.addr)
    }
}

/// `boost::container::flat_set`: a sorted vector.
///
/// The ordering is [`SortKey::sort_cmp`], which matches the C++ comparator;
/// inserting a value that compares equal keeps the existing one, like
/// `flat_set::insert`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatSet<T> {
    entries: Vec<T>,
}

impl<T> Default for FlatSet<T> {
    fn default() -> Self {
        FlatSet {
            entries: Vec::new(),
        }
    }
}

impl<T: SortKey> FlatSet<T> {
    pub fn new() -> Self {
        FlatSet::default()
    }

    pub fn insert(&mut self, value: T) {
        match self
            .entries
            .binary_search_by(|entry| entry.sort_cmp(&value))
        {
            // flat_set::insert does not replace an equivalent element.
            Ok(_) => {}
            Err(position) => self.entries.insert(position, value),
        }
    }

    pub fn contains(&self, value: &T) -> bool {
        self.entries
            .binary_search_by(|entry| entry.sort_cmp(value))
            .is_ok()
    }

    pub fn remove(&mut self, value: &T) -> bool {
        match self
            .entries
            .binary_search_by(|entry| entry.sort_cmp(value))
        {
            Ok(position) => {
                self.entries.remove(position);
                true
            }
            Err(_) => false,
        }
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.entries.iter()
    }

    pub fn as_slice(&self) -> &[T] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }
}

impl<T: SortKey> FromIterator<T> for FlatSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut set = FlatSet::new();
        for value in iter {
            set.insert(value);
        }
        set
    }
}

impl<T: SortKey> Extend<T> for FlatSet<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for value in iter {
            self.insert(value);
        }
    }
}

impl<'a, T> IntoIterator for &'a FlatSet<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl<T: Pack> Pack for FlatSet<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.entries.len() as u64).pack(stream, child)?;
        for entry in &self.entries {
            entry.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<T: Unpack + SortKey> Unpack for FlatSet<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut set = FlatSet::new();
        set.reserve(size.min(fc_io::raw_fwd::MAX_PREALLOC_SIZE) as usize);
        for _ in 0..size {
            set.insert(T::unpack(stream, child)?);
        }
        Ok(set)
    }
}

impl<T: ToVariant> ToVariant for FlatSet<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut items = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            items.push(entry.to_variant(child)?);
        }
        Ok(Variant::Array(items))
    }
}

impl<T: FromVariant + SortKey> FromVariant for FlatSet<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let items = value.get_array()?;
        let mut set = FlatSet::new();
        for item in items {
            set.insert(T::from_variant(item, child)?);
        }
        Ok(set)
    }
}

/// `boost::container::flat_map`: a sorted vector of pairs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> Default for FlatMap<K, V> {
    fn default() -> Self {
        FlatMap {
            entries: Vec::new(),
        }
    }
}

impl<K: SortKey, V> FlatMap<K, V> {
    pub fn new() -> Self {
        FlatMap::default()
    }

    pub fn insert(&mut self, key: K, value: V) {
        match self
            .entries
            .binary_search_by(|(entry, _)| entry.sort_cmp(&key))
        {
            // flat_map::insert keeps the existing value.
            Ok(_) => {}
            Err(position) => self.entries.insert(position, (key, value)),
        }
    }

    /// `operator[](key) = value`: replace an existing value, unlike
    /// [`FlatMap::insert`].
    pub fn set(&mut self, key: K, value: V) {
        match self
            .entries
            .binary_search_by(|(entry, _)| entry.sort_cmp(&key))
        {
            Ok(position) => self.entries[position].1 = value,
            Err(position) => self.entries.insert(position, (key, value)),
        }
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries
            .binary_search_by(|(entry, _)| entry.sort_cmp(key))
            .ok()
            .map(|position| &self.entries[position].1)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self
            .entries
            .binary_search_by(|(entry, _)| entry.sort_cmp(key))
        {
            Ok(position) => Some(&mut self.entries[position].1),
            Err(_) => None,
        }
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        match self
            .entries
            .binary_search_by(|(entry, _)| entry.sort_cmp(key))
        {
            Ok(position) => Some(self.entries.remove(position).1),
            Err(_) => None,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    pub fn as_slice(&self) -> &[(K, V)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }
}

impl<K: SortKey, V> FromIterator<(K, V)> for FlatMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = FlatMap::new();
        for (key, value) in iter {
            map.insert(key, value);
        }
        map
    }
}

impl<K: Pack, V: Pack> Pack for FlatMap<K, V> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.entries.len() as u64).pack(stream, child)?;
        for (key, value) in &self.entries {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<K: Unpack + SortKey, V: Unpack> Unpack for FlatMap<K, V> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut map = FlatMap::new();
        map.reserve(size.min(fc_io::raw_fwd::MAX_PREALLOC_SIZE) as usize);
        for _ in 0..size {
            let key = K::unpack(stream, child)?;
            let value = V::unpack(stream, child)?;
            map.insert(key, value);
        }
        Ok(map)
    }
}

impl<K: ToVariant, V: ToVariant> ToVariant for FlatMap<K, V> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        // std::map converts each pair at max_depth - 1 and each element of
        // the pair at max_depth - 2.
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let mut items = Vec::with_capacity(self.entries.len());
        for (key, value) in &self.entries {
            items.push(Variant::Array(vec![
                key.to_variant(element_depth)?,
                value.to_variant(element_depth)?,
            ]));
        }
        Ok(Variant::Array(items))
    }
}

impl<K: FromVariant + SortKey, V: FromVariant> FromVariant for FlatMap<K, V> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let items = value.get_array()?;
        let mut map = FlatMap::new();
        for item in items {
            let pair = item.get_array()?;
            if pair.len() < 2 {
                return Err(VariantError::IndexOutOfBounds {
                    index: 1,
                    len: pair.len(),
                });
            }
            let key = K::from_variant(&pair[0], element_depth)?;
            let value = V::from_variant(&pair[1], element_depth)?;
            map.insert(key, value);
        }
        Ok(map)
    }
}

/// `fc::time_point_sec` with its `fc::raw` encoding.
///
/// `fc-base` already has the value type and its variant conversion, but the
/// `fc::raw` overload lives in `fc/io/raw.hpp`, which is `fc-io`'s. Neither
/// crate can implement the other's trait for it, so this newtype carries the
/// wire form (a little-endian `uint32_t` of seconds) until one of them does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimePointSec(pub FcTimePointSec);

impl TimePointSec {
    pub fn new(seconds: u32) -> Self {
        TimePointSec(FcTimePointSec::new(seconds))
    }

    pub fn sec_since_epoch(self) -> u32 {
        self.0.sec_since_epoch()
    }
}

impl From<FcTimePointSec> for TimePointSec {
    fn from(value: FcTimePointSec) -> Self {
        TimePointSec(value)
    }
}

impl From<TimePointSec> for FcTimePointSec {
    fn from(value: TimePointSec) -> Self {
        value.0
    }
}

impl Pack for TimePointSec {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.sec_since_epoch().pack(stream, child)
    }
}

impl Unpack for TimePointSec {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TimePointSec(FcTimePointSec::new(u32::unpack(
            stream, child,
        )?)))
    }
}

impl ToVariant for TimePointSec {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        self.0.to_variant(max_depth)
    }
}

impl FromVariant for TimePointSec {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        FcTimePointSec::from_variant(value)
            .map(TimePointSec)
            .map_err(|_| VariantError::BadCast {
                from: VariantType::String,
                to: "time_point_sec",
            })
    }
}

/// `fc::sha256` as a value: 32 bytes, packed in memory order and written as
/// lowercase hex in JSON.
///
/// `fc-base` has no `sha256` value type; `platform-crypto` has the hasher
/// ([`Sha256`](platform_crypto::sha256::Sha256)), not the value.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash256(pub [u8; 32]);

impl Hash256 {
    pub const SIZE: usize = 32;

    pub fn new(bytes: [u8; 32]) -> Self {
        Hash256(bytes)
    }

    pub fn data(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash256({})", hex::to_hex(&self.0))
    }
}

impl fmt::Display for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::to_hex(&self.0))
    }
}

impl Pack for Hash256 {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.0.pack(stream, depth)
    }
}

impl Unpack for Hash256 {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(Hash256(<[u8; 32]>::unpack(stream, depth)?))
    }
}

impl ToVariant for Hash256 {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(hex::to_hex(&self.0)))
    }
}

impl FromVariant for Hash256 {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let mut bytes = [0u8; 32];
        let text = value.as_string()?;
        if !text.is_empty() {
            hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| VariantError::BadCast {
                from: VariantType::String,
                to: "sha256",
            })?;
        }
        Ok(Hash256(bytes))
    }
}

/// The size of `fc::ecc::public_key_data`: a compressed secp256k1 point.
pub const PUBLIC_KEY_DATA_SIZE: usize = 33;

/// `graphene::protocol::public_key_type` from `types.hpp`/`types.cpp`.
///
/// The wrapped bytes are the compressed public key, like the C++
/// `key_data`; base58, wire, variant and ordering forms match the C++.
/// Curve operations and validation use `platform-crypto::ecc`.
///
/// The ordering deserves a note: the C++ `operator<` compares
/// `address(p1) < address(p2)`, where `address(key)` is
/// `ripemd160(sha512(key_data))`, *not* the key bytes. `flat_map` sorts key
/// authorities with it, so the order changes the serialized bytes. This port
/// does the same, with a final tie-break on the key bytes: the C++ loses one of
/// two keys whose address hashes collide, while a `BTreeMap` must keep its
/// ordering a total order.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey {
    pub key_data: [u8; PUBLIC_KEY_DATA_SIZE],
}

impl PublicKey {
    pub fn new(key_data: [u8; PUBLIC_KEY_DATA_SIZE]) -> Self {
        PublicKey { key_data }
    }

    /// `fc::zero_initialized_array`'s default: all zero bytes.
    pub fn zero() -> Self {
        PublicKey {
            key_data: [0; PUBLIC_KEY_DATA_SIZE],
        }
    }

    /// The address of this key: `ripemd160(sha512(key_data))`.
    pub fn address_hash(&self) -> [u8; 20] {
        Ripemd160::digest(&Sha512::digest(&self.key_data))
    }

    /// `address(public_key_type)`, the 20-byte hash.
    pub fn to_address(&self) -> crate::types::address::Address {
        crate::types::address::Address::from_hash(self.address_hash())
    }

    /// The 4-byte checksum used by the text form:
    /// the first four bytes of `ripemd160(key_data)` read as a little-endian
    /// `uint32_t` (the C++ `_hash[0].value()`).
    fn text_checksum(&self) -> u32 {
        let digest = Ripemd160::digest(&self.key_data);
        u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
    }

    /// `public_key_type(const std::string& base58str)`.
    pub fn from_base58(text: &str) -> Result<Self, Exception> {
        let prefix = ADDRESS_PREFIX;
        if text.len() <= prefix.len() {
            return Err(Exception::with_message(
                ExceptionKind::Assert,
                "public key string is shorter than the address prefix",
            ));
        }
        if !text.starts_with(prefix) {
            return Err(Exception::with_message(
                ExceptionKind::Assert,
                "public key has the wrong address prefix",
            ));
        }
        let binary = base58::from_base58(&text[prefix.len()..]).map_err(|error| {
            Exception::with_message(ExceptionKind::Assert, format!("invalid public key: {error}"))
        })?;
        if binary.len() < PUBLIC_KEY_DATA_SIZE + 4 {
            return Err(Exception::with_message(
                ExceptionKind::Assert,
                "public key payload is too short",
            ));
        }
        let mut key_data = [0u8; PUBLIC_KEY_DATA_SIZE];
        key_data.copy_from_slice(&binary[..PUBLIC_KEY_DATA_SIZE]);
        let check = u32::from_le_bytes([
            binary[PUBLIC_KEY_DATA_SIZE],
            binary[PUBLIC_KEY_DATA_SIZE + 1],
            binary[PUBLIC_KEY_DATA_SIZE + 2],
            binary[PUBLIC_KEY_DATA_SIZE + 3],
        ]);
        let key = PublicKey { key_data };
        if key.text_checksum() != check {
            return Err(Exception::with_message(
                ExceptionKind::Assert,
                "public key checksum mismatch",
            ));
        }
        Ok(key)
    }

    /// `operator std::string()`: prefix + base58(key_data || check).
    pub fn to_base58(&self) -> String {
        let mut binary = [0u8; PUBLIC_KEY_DATA_SIZE + 4];
        binary[..PUBLIC_KEY_DATA_SIZE].copy_from_slice(&self.key_data);
        binary[PUBLIC_KEY_DATA_SIZE..].copy_from_slice(&self.text_checksum().to_le_bytes());
        format!("{}{}", ADDRESS_PREFIX, base58::to_base58(&binary))
    }
}

impl Default for PublicKey {
    fn default() -> Self {
        PublicKey::zero()
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base58())
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.to_base58())
    }
}

impl PartialOrd for PublicKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PublicKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.address_hash()
            .cmp(&other.address_hash())
            .then_with(|| self.key_data.cmp(&other.key_data))
    }
}

impl Pack for PublicKey {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.key_data.pack(stream, child)
    }
}

impl Unpack for PublicKey {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(PublicKey {
            key_data: <[u8; PUBLIC_KEY_DATA_SIZE]>::unpack(stream, child)?,
        })
    }
}

impl ToVariant for PublicKey {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.to_base58()))
    }
}

impl FromVariant for PublicKey {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::from_base58(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "public_key_type",
        })
    }
}

/// `graphene::protocol::asset` from `asset.hpp`: an amount and its asset id.
///
/// This is the two-field value type only. `protocol-asset` will own the full
/// type (arithmetic with prices, precision scaling); the operations here only
/// need the fee and amount fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asset {
    pub amount: ShareType,
    pub asset_id: AssetId,
}

impl Asset {
    pub fn new(amount: ShareType, asset_id: AssetId) -> Self {
        Asset { amount, asset_id }
    }

    /// `operator +=`: asserts that the assets match, then adds.
    pub fn checked_add(self, other: Asset) -> Result<Asset, Exception> {
        assert_with(self.asset_id == other.asset_id, "asset ids do not match")?;
        let amount = self
            .amount
            .checked_add(other.amount)
            .ok_or_else(|| Exception::from_kind(ExceptionKind::Overflow))?;
        Ok(Asset {
            amount,
            asset_id: self.asset_id,
        })
    }

    /// `operator -=`.
    pub fn checked_sub(self, other: Asset) -> Result<Asset, Exception> {
        assert_with(self.asset_id == other.asset_id, "asset ids do not match")?;
        let amount = self
            .amount
            .checked_sub(other.amount)
            .ok_or_else(|| Exception::from_kind(ExceptionKind::Overflow))?;
        Ok(Asset {
            amount,
            asset_id: self.asset_id,
        })
    }
}

/// `operator<`: the C++ compares only amounts, and asserts the same asset.
/// Different assets have no order ([`None`]), where the C++ throws.
impl PartialOrd for Asset {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self.asset_id == other.asset_id {
            Some(self.amount.cmp(&other.amount))
        } else {
            None
        }
    }
}

impl Pack for Asset {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.amount.pack(stream, child)?;
        self.asset_id.pack(stream, child)
    }
}

impl Unpack for Asset {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Asset {
            amount: Unpack::unpack(stream, child)?,
            asset_id: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Asset {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object
            .set("amount", self.amount.to_variant(max_depth - 1)?)
            .set("asset_id", self.asset_id.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for Asset {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut asset = Asset::default();
        if let Some(amount) = object.get("amount") {
            asset.amount = i64::from_variant(amount, max_depth - 1)?;
        }
        if let Some(asset_id) = object.get("asset_id") {
            asset.asset_id = AssetId::from_variant(asset_id, max_depth - 1)?;
        }
        Ok(asset)
    }
}

/// `graphene::protocol::void_t`: an empty reflected struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoidT;

impl Pack for VoidT {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for VoidT {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(VoidT)
    }
}

impl ToVariant for VoidT {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(MutableVariantObject::new().as_variant())
    }
}

impl FromVariant for VoidT {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.get_object()?;
        Ok(VoidT)
    }
}

/// `graphene::protocol::future_extensions`, a `static_variant<void_t>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FutureExtensions {
    Void(VoidT),
}

impl Default for FutureExtensions {
    fn default() -> Self {
        FutureExtensions::Void(VoidT)
    }
}

impl FutureExtensions {
    pub fn which(&self) -> u64 {
        match self {
            FutureExtensions::Void(_) => 0,
        }
    }
}

/// `static_variant`'s ordering compares only the type tag.
impl PartialOrd for FutureExtensions {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FutureExtensions {
    fn cmp(&self, other: &Self) -> Ordering {
        self.which().cmp(&other.which())
    }
}

impl fc_io::raw::StaticVariant for FutureExtensions {
    fn which(&self) -> u64 {
        FutureExtensions::which(self)
    }

    fn pack_body<W: Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        match self {
            FutureExtensions::Void(value) => value.pack(stream, depth),
        }
    }

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, PackError> {
        match which {
            0 => Ok(FutureExtensions::Void(Unpack::unpack(stream, depth)?)),
            other => Err(PackError::UnknownWhich(other)),
        }
    }
}

impl Pack for FutureExtensions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        fc_io::raw::pack_static_variant(stream, self, depth)
    }
}

impl Unpack for FutureExtensions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        fc_io::raw::unpack_static_variant(stream, depth)
    }
}

impl ToVariant for FutureExtensions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let body = match self {
            FutureExtensions::Void(value) => value.to_variant(max_depth - 1)?,
        };
        Ok(Variant::Array(vec![Variant::Uint64(self.which()), body]))
    }
}

impl FromVariant for FutureExtensions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let items = value.get_array()?;
        // The C++ leaves the default value when the array is too short.
        if items.len() < 2 {
            return Ok(FutureExtensions::default());
        }
        let which = items[0].as_uint64()?;
        match which {
            0 => Ok(FutureExtensions::Void(VoidT::from_variant(
                &items[1],
                max_depth - 1,
            )?)),
            _ => Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "static_variant",
            }),
        }
    }
}

/// `graphene::protocol::extensions_type`: the flat set of
/// [`FutureExtensions`].
pub type Extensions = FlatSet<FutureExtensions>;

/// `graphene::protocol::extension<T>` from `ext.hpp`.
///
/// The C++ value holds one struct of `optional` members. Only the members that
/// are set are serialized, each preceded by its member index; the count comes
/// first. `T` describes its members through [`ExtensionValue`], since Rattle
/// has no reflection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extension<T: ExtensionValue> {
    pub value: T,
}

/// The reflected fields of an [`Extension`] payload.
pub trait ExtensionValue: Default + Clone + PartialEq {
    /// The field names, in declaration order.
    const FIELD_NAMES: &'static [&'static str];

    fn field_count() -> usize {
        Self::FIELD_NAMES.len()
    }

    /// Whether the member at `index` is valid (`optional::valid`).
    fn field_is_set(&self, index: usize) -> bool;

    /// Pack the member at `index`; only called when it is set.
    fn pack_field<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError>;

    /// Unpack the member at `index` into `self`.
    fn unpack_field<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError>;

    /// `(value.*member).reset()`.
    fn reset_field(&mut self, index: usize);

    /// The variant of the member at `index`, if it is set.
    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError>;

    /// Assign the member at `index` from a variant.
    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError>;
}

impl<T: ExtensionValue> Pack for Extension<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        // `ext.hpp`: assert, decrement, pack the count, then decrement again
        // for the members.
        let child = check_depth(depth)?;
        let mut count = 0u64;
        for index in 0..T::field_count() {
            if self.value.field_is_set(index) {
                count += 1;
            }
        }
        UnsignedInt(count).pack(stream, child)?;
        let inner = check_depth(child)?;
        for index in 0..T::field_count() {
            if self.value.field_is_set(index) {
                UnsignedInt(index as u64).pack(stream, child)?;
                self.value.pack_field(index, stream, inner)?;
            }
        }
        Ok(())
    }
}

impl<T: ExtensionValue> Unpack for Extension<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let mut count_left = UnsignedInt::unpack(stream, child)?.0;
        let mut next_which = if count_left > 0 {
            UnsignedInt::unpack(stream, child)?.0
        } else {
            0
        };
        let inner = check_depth(child)?;
        let mut value = T::default();
        for index in 0..T::field_count() {
            if count_left > 0 && next_which == index as u64 {
                value.unpack_field(index, stream, inner)?;
                count_left -= 1;
                if count_left > 0 {
                    next_which = UnsignedInt::unpack(stream, child)?.0;
                }
            } else {
                value.reset_field(index);
            }
        }
        if count_left != 0 {
            // `FC_ASSERT(vtor.count_left == 0)`: an unrecognized extension.
            return Err(PackError::UnknownWhich(next_which));
        }
        Ok(Extension { value })
    }
}

impl<T: ExtensionValue> ToVariant for Extension<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        for index in 0..T::field_count() {
            if let Some(value) = self.value.field_to_variant(index, max_depth - 1)? {
                object.set(T::FIELD_NAMES[index], value);
            }
        }
        Ok(object.as_variant())
    }
}

impl<T: ExtensionValue> FromVariant for Extension<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let mut extension = Extension::<T>::default();
        if value.is_null() {
            return Ok(extension);
        }
        if let Ok(array) = value.get_array() {
            // The C++ accepts only an empty array here.
            if array.is_empty() {
                return Ok(extension);
            }
            return Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "extension",
            });
        }
        let object = value.get_object()?;
        let mut count_left = object.size();
        for index in 0..T::field_count() {
            if let Some(field) = object.get(T::FIELD_NAMES[index]) {
                extension
                    .value
                    .field_from_variant(index, field, max_depth - 1)?;
                count_left -= 1;
            }
        }
        if count_left != 0 {
            // `FC_ASSERT(vtor.count_left == 0)`: an unrecognized extension.
            return Err(VariantError::BadCast {
                from: VariantType::Object,
                to: "extension",
            });
        }
        Ok(extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_fee_uses_128_bit_arithmetic() {
        // (1024 * 100000) / 1024 = 100000
        assert_eq!(calculate_data_fee(1024, 100_000).unwrap(), 100_000);
        assert_eq!(calculate_data_fee(0, 100_000).unwrap(), 0);
        assert_eq!(calculate_data_fee(1, 1).unwrap(), 0);
        // A huge product would overflow u64 before the division.
        assert_eq!(
            calculate_data_fee(u64::MAX, u64::MAX).unwrap_err().kind(),
            ExceptionKind::Assert
        );
    }

    #[test]
    fn public_key_text_form_round_trips() {
        let mut key_data = [0u8; PUBLIC_KEY_DATA_SIZE];
        key_data[0] = 0x02;
        key_data[32] = 0x07;
        let key = PublicKey::new(key_data);
        let text = key.to_base58();
        assert!(text.starts_with(ADDRESS_PREFIX));
        assert_eq!(PublicKey::from_base58(&text).unwrap(), key);

        let variant = key.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), text);
        assert_eq!(PublicKey::from_variant(&variant, 1).unwrap(), key);
    }

    #[test]
    fn public_key_rejects_a_bad_checksum() {
        let key = PublicKey::new([3u8; PUBLIC_KEY_DATA_SIZE]);
        let text = key.to_base58();
        let mut binary = base58::from_base58(&text[ADDRESS_PREFIX.len()..]).unwrap();
        let last = binary.len() - 1;
        binary[last] ^= 0xff;
        let broken = format!("{ADDRESS_PREFIX}{}", base58::to_base58(&binary));
        assert!(PublicKey::from_base58(&broken).is_err());
        assert!(PublicKey::from_base58("PTSabc").is_err());
    }

    #[test]
    fn public_key_converts_to_an_address() {
        let key = PublicKey::new([4u8; PUBLIC_KEY_DATA_SIZE]);
        assert_eq!(key.to_address().addr, key.address_hash());
    }

    #[test]
    fn public_key_orders_by_address_hash() {
        let a = PublicKey::new([1u8; PUBLIC_KEY_DATA_SIZE]);
        let b = PublicKey::new([2u8; PUBLIC_KEY_DATA_SIZE]);
        let expected = a.address_hash().cmp(&b.address_hash());
        assert_eq!(a.cmp(&b), expected);
        assert_ne!(a.cmp(&b), Ordering::Equal);
    }

    #[test]
    fn asset_wire_and_variant() {
        use fc_io::raw::{pack, unpack};

        let asset = Asset::new(1234, AssetId::new(7).unwrap());
        let bytes = pack(&asset).unwrap();
        let mut expected = 1234i64.to_le_bytes().to_vec();
        expected.push(7); // object id instance, LEB128
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<Asset>(&bytes).unwrap(), asset);

        let variant = asset.to_variant(1).unwrap();
        assert_eq!(Asset::from_variant(&variant, 1).unwrap(), asset);
        // Missing fields keep their defaults, like fc's reflection visitor.
        let empty = MutableVariantObject::new().as_variant();
        assert_eq!(Asset::from_variant(&empty, 1).unwrap(), Asset::default());
    }

    #[test]
    fn hash256_is_hex_in_json_and_raw_on_the_wire() {
        use fc_io::raw::{pack, unpack};

        let hash = Hash256::new([0xab; 32]);
        assert_eq!(hash.to_string(), "ab".repeat(32));
        assert_eq!(pack(&hash).unwrap(), [0xab; 32].to_vec());
        assert_eq!(unpack::<Hash256>(&[0xab; 32]).unwrap(), hash);
        let variant = hash.to_variant(1).unwrap();
        assert_eq!(Hash256::from_variant(&variant, 1).unwrap(), hash);
    }

    #[test]
    fn time_point_sec_is_a_little_endian_u32() {
        use fc_io::raw::{pack, unpack};

        let time = TimePointSec::new(0x0102_0304);
        assert_eq!(pack(&time).unwrap(), vec![4, 3, 2, 1]);
        assert_eq!(unpack::<TimePointSec>(&[4, 3, 2, 1]).unwrap(), time);
        assert_eq!(
            time.to_variant(1).unwrap().as_string().unwrap(),
            "1970-07-15T16:57:40"
        );
    }

    #[test]
    fn future_extensions_encode_a_tag_then_nothing() {
        use fc_io::raw::{pack, unpack};

        let extensions: Extensions = [FutureExtensions::Void(VoidT)].into_iter().collect();
        assert_eq!(pack(&extensions).unwrap(), vec![1, 0]);
        assert_eq!(unpack::<Extensions>(&[1, 0]).unwrap(), extensions);
        assert_eq!(unpack::<Extensions>(&[0]).unwrap(), Extensions::new());
        assert!(unpack::<Extensions>(&[1, 3]).is_err());
    }

    #[test]
    fn void_t_variant_is_an_empty_object() {
        // Variant equality only compares convertible scalars, so an object
        // is compared with `identical`.
        assert!(VoidT
            .to_variant(1)
            .unwrap()
            .identical(&MutableVariantObject::new().as_variant()));
        assert!(VoidT::from_variant(&Variant::Null, 1).is_err());
    }

    #[test]
    fn flat_set_sorts_with_its_key_and_keeps_the_first() {
        let mut set = FlatSet::new();
        for value in [5u16, 1, 3, 3] {
            set.insert(value);
        }
        assert_eq!(set.as_slice(), &[1, 3, 5]);
        assert!(set.contains(&3));
        assert!(!set.contains(&4));
        assert!(set.remove(&3));
        assert!(!set.remove(&3));
        assert_eq!(set.as_slice(), &[1, 5]);
    }

    #[test]
    fn flat_map_sorts_with_its_key_and_keeps_the_first() {
        use crate::types::ids::AccountId;

        let mut map = FlatMap::new();
        map.insert(AccountId::new(9).unwrap(), 1u16);
        map.insert(AccountId::new(2).unwrap(), 2);
        map.insert(AccountId::new(9).unwrap(), 3);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&AccountId::new(9).unwrap()), Some(&1));
        assert_eq!(map.get(&AccountId::new(2).unwrap()), Some(&2));
        let keys: Vec<u64> = map.keys().map(|key| key.instance).collect();
        assert_eq!(keys, vec![2, 9]);
    }

    #[test]
    fn flat_containers_round_trip() {
        use fc_io::raw::{pack, unpack};
        use crate::types::ids::AccountId;

        let set: FlatSet<u16> = [3u16, 1, 2].into_iter().collect();
        let bytes = pack(&set).unwrap();
        assert_eq!(bytes, vec![3, 1, 0, 2, 0, 3, 0]);
        assert_eq!(unpack::<FlatSet<u16>>(&bytes).unwrap(), set);

        let map: FlatMap<AccountId, u16> =
            [(AccountId::new(2).unwrap(), 7u16)].into_iter().collect();
        let bytes = pack(&map).unwrap();
        assert_eq!(bytes, vec![1, 2, 7, 0]);
        assert_eq!(unpack::<FlatMap<AccountId, u16>>(&bytes).unwrap(), map);

        let variant = map.to_variant(2).unwrap();
        assert_eq!(
            FlatMap::<AccountId, u16>::from_variant(&variant, 2).unwrap(),
            map
        );
    }
}
