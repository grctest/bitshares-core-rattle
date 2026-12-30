//! Port of `libraries/fc/include/fc/io/raw.hpp`, the `fc::raw` binary format.
//!
//! This is the wire format of BitShares. Every value is a little-endian byte
//! sequence:
//!
//! | Type | Bytes |
//! |---|---|
//! | `u8`, `i8` | one byte |
//! | `u16`, `i16`, `u32`, `i32`, `u64`, `i64` | the little-endian integer |
//! | `u128` (`uint128_t`) | the high 64 bits, then the low 64 bits, each little-endian |
//! | `bool` | `0` or `1` |
//! | `UnsignedInt` (`unsigned_int`) | LEB128: 7 bits per byte, the high bit continues |
//! | `String`, `Bytes` (`std::string`, `std::vector<char>`) | varint length, then the bytes |
//! | `Vec<T>`, `VecDeque<T>`, sets, maps | varint length, then each element or pair |
//! | `Option<T>` | `0`, or `1` then the value |
//! | `(A, B)` | the first field, then the second |
//! | `[T; N]` | the `N` elements with no length |
//! | `Box<T>`, `Rc<T>`, `Arc<T>` | the pointee, with no tag |
//! | `Variant` | one type-tag byte, then the payload |
//!
//! # Traits instead of reflection
//!
//! The C++ code is a pile of overloads plus a reflection visitor for structs.
//! Here [`Pack`] and [`Unpack`] are implemented per type, by hand:
//!
//! - a struct calls its fields in declaration order, which is the wire order;
//! - an enum with a tag implements [`StaticVariant`] and is written with
//!   [`pack_static_variant`]/[`unpack_static_variant`];
//! - an enum wrapped like `fc::enum_type` uses
//!   [`EnumType`](crate::enum_type::EnumType).
//!
//! Every composite implementation begins with [`check_depth`] and passes the
//! child depth on. See the [`raw_fwd`](crate::raw_fwd) module for a worked
//! example.
//!
//! # Limits and errors
//!
//! The C++ `FC_ASSERT`s and exceptions become [`Error`] values:
//! `FC_PACK_MAX_DEPTH` becomes [`MAX_PACK_DEPTH`], a string or byte blob is
//! capped by `MAX_ARRAY_ALLOC_SIZE`, and containers reserve at most
//! `FC_MAX_PREALLOC_SIZE` elements up front.
//!
//! # Not ported
//!
//! - `fc::exception`, `fc::log_message`, `fc::path`, `fc::time_point`,
//!   `fc::time_point_sec` and `fc::microseconds`: those types belong to other
//!   crates that are not migrated yet. Their wire forms are plain integers
//!   (`u32` seconds, `u64` microseconds, `i64` for `microseconds::count`), which
//!   this module already packs.
//! - `fc::safe<T>`, `fc::fwd<T, S, Align>` and `std::shared_ptr<const T>`:
//!   ownership adapters. `Box`, `Rc` and `Arc` cover the pointer case.
//! - `boost::endian::endian_buffer`: Rust has no matching type; the primitive
//!   integers already use the same little-endian order.
//! - `fc::sha224`, `fc::sha256`, `fc::sha512`, `fc::ripemd160`,
//!   `fc::ecc::public_key`, `fc::ecc::private_key` and `fc::ip::endpoint`:
//!   declared in `raw_fwd.hpp`, but their overloads live with those types in
//!   other fc headers and crates.
//! - `fc::variant`, `fc::variant_object`: see
//!   [`raw_variant`](crate::raw_variant).
//! - The empty-input shortcut of `unpack(const std::vector<char>&)`, which
//!   returns a default-constructed `T` without reading anything. Here empty
//!   input is ordinary truncated input.

use crate::datastream::{DataStream, SizeDataStream};
use crate::varint::UnsignedInt;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::Arc;

pub use crate::raw_fwd::{
    check_array_size, check_depth, prealloc_capacity, Error, Pack, Unpack, MAX_ARRAY_ALLOC_SIZE,
    MAX_PACK_DEPTH, MAX_PREALLOC_SIZE,
};

// The C++ `datastream` is the usual byte source and sink. These impls connect
// it to `std::io`, so `Pack` and `Unpack` can be written against the standard
// traits; the inherent methods keep their exact C++ error messages.

impl<B: AsRef<[u8]>> io::Read for DataStream<B> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        DataStream::read(self, buf)?;
        Ok(buf.len())
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> io::Write for DataStream<B> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        DataStream::write(self, buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl io::Write for SizeDataStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.skip(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

macro_rules! pack_primitive_int {
    ($($t:ty),* $(,)?) => {
        $(
            impl Pack for $t {
                fn pack<W: Write + ?Sized>(
                    &self,
                    stream: &mut W,
                    _depth: u32,
                ) -> Result<(), Error> {
                    stream.write_all(&self.to_le_bytes())?;
                    Ok(())
                }
            }

            impl Unpack for $t {
                fn unpack<R: Read + ?Sized>(
                    stream: &mut R,
                    _depth: u32,
                ) -> Result<Self, Error> {
                    let mut bytes = <$t>::default().to_le_bytes();
                    stream.read_exact(&mut bytes)?;
                    Ok(<$t>::from_le_bytes(bytes))
                }
            }
        )*
    };
}

pack_primitive_int!(u8, i8, u16, i16, u32, i32, u64, i64);

/// `uint128_t`: the C++ writes `uint128_hi64` first and `uint128_lo64` second,
/// each as a little-endian 64-bit word.
impl Pack for u128 {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        ((*self >> 64) as u64).pack(stream, depth)?;
        (*self as u64).pack(stream, depth)
    }
}

impl Unpack for u128 {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let high = u64::unpack(stream, depth)?;
        let low = u64::unpack(stream, depth)?;
        Ok(((high as u128) << 64) | (low as u128))
    }
}

impl Pack for bool {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        u8::pack(&(*self as u8), stream, child)
    }
}

impl Unpack for bool {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let byte = u8::unpack(stream, child)?;
        if byte & !1 == 0 {
            Ok(byte != 0)
        } else {
            Err(Error::InvalidBool(byte))
        }
    }
}

/// The LEB128 encoding of `unsigned_int`, including its overflow check.
impl Pack for UnsignedInt {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, _depth: u32) -> Result<(), Error> {
        let mut value = self.0;
        loop {
            let mut byte = (value as u8) & 0x7f;
            value >>= 7;
            if value > 0 {
                byte |= 0x80;
            }
            stream.write_all(&[byte])?;
            if value == 0 {
                return Ok(());
            }
        }
    }
}

impl Unpack for UnsignedInt {
    fn unpack<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<Self, Error> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte)?;
            let byte = byte[0];
            if shift >= 64 || (shift == 63 && byte > 1) {
                return Err(Error::Overflow);
            }
            value |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(UnsignedInt(value));
            }
        }
    }
}

fn pack_byte_string<W: Write + ?Sized>(
    bytes: &[u8],
    stream: &mut W,
    depth: u32,
) -> Result<(), Error> {
    check_depth(depth)?;
    UnsignedInt(bytes.len() as u64).pack(stream, depth.saturating_sub(1))?;
    stream.write_all(bytes)?;
    Ok(())
}

fn unpack_byte_string<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Vec<u8>, Error> {
    check_depth(depth)?;
    let size = UnsignedInt::unpack(stream, depth.saturating_sub(1))?.0;
    check_array_size(size)?;
    let mut bytes = vec![0u8; size as usize];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

impl Pack for str {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        pack_byte_string(self.as_bytes(), stream, depth)
    }
}

impl Pack for String {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        pack_byte_string(self.as_bytes(), stream, depth)
    }
}

impl Unpack for String {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        String::from_utf8(unpack_byte_string(stream, depth)?).map_err(|_| Error::InvalidUtf8)
    }
}

/// `std::vector<char>`: a length-prefixed blob capped by `MAX_ARRAY_ALLOC_SIZE`
/// when read.
///
/// `Vec<u8>` also implements [`Pack`]/[`Unpack`] through the generic vector,
/// which writes the same bytes but has no cap when reading. Use `Bytes` where
/// the C++ type was `std::vector<char>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(value: Bytes) -> Self {
        value.0
    }
}

impl Pack for Bytes {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        pack_byte_string(&self.0, stream, depth)
    }
}

impl Unpack for Bytes {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        Ok(Bytes(unpack_byte_string(stream, depth)?))
    }
}

impl<T: Pack> Pack for Vec<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for item in self {
            item.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<T: Unpack> Unpack for Vec<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = Vec::with_capacity(prealloc_capacity(size));
        for _ in 0..size {
            value.push(T::unpack(stream, child)?);
        }
        Ok(value)
    }
}

impl<T: Pack> Pack for VecDeque<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for item in self {
            item.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<T: Unpack> Unpack for VecDeque<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = VecDeque::with_capacity(prealloc_capacity(size));
        for _ in 0..size {
            value.push_back(T::unpack(stream, child)?);
        }
        Ok(value)
    }
}

impl<T: Pack> Pack for BTreeSet<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for item in self {
            item.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<T: Unpack + Ord> Unpack for BTreeSet<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = BTreeSet::new();
        for _ in 0..size {
            value.insert(T::unpack(stream, child)?);
        }
        Ok(value)
    }
}

/// `std::unordered_set`: the element order is the set's iteration order, which
/// is not specified. Implement [`Pack`] for a `BTreeSet` instead if the bytes
/// must be deterministic.
impl<T: Pack> Pack for HashSet<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for item in self {
            item.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<T: Unpack + Hash + Eq> Unpack for HashSet<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = HashSet::with_capacity(prealloc_capacity(size));
        for _ in 0..size {
            value.insert(T::unpack(stream, child)?);
        }
        Ok(value)
    }
}

impl<K: Pack, V: Pack> Pack for BTreeMap<K, V> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for (key, value) in self {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<K: Unpack + Ord, V: Unpack> Unpack for BTreeMap<K, V> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = BTreeMap::new();
        for _ in 0..size {
            let key = K::unpack(stream, child)?;
            let item = V::unpack(stream, child)?;
            // The C++ `insert` keeps the first value of a duplicate key.
            value.entry(key).or_insert(item);
        }
        Ok(value)
    }
}

/// `std::unordered_map`: the entry order is the map's iteration order, which
/// is not specified. Implement [`Pack`] for a `BTreeMap` instead if the bytes
/// must be deterministic.
impl<K: Pack, V: Pack> Pack for HashMap<K, V> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.len() as u64).pack(stream, child)?;
        for (key, value) in self {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<K: Unpack + Hash + Eq, V: Unpack> Unpack for HashMap<K, V> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut value = HashMap::with_capacity(prealloc_capacity(size));
        for _ in 0..size {
            let key = K::unpack(stream, child)?;
            let item = V::unpack(stream, child)?;
            value.entry(key).or_insert(item);
        }
        Ok(value)
    }
}

impl<T: Pack> Pack for Option<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        match self {
            None => false.pack(stream, child),
            Some(value) => {
                true.pack(stream, child)?;
                value.pack(stream, child)
            }
        }
    }
}

impl<T: Unpack> Unpack for Option<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        if bool::unpack(stream, child)? {
            Ok(Some(T::unpack(stream, child)?))
        } else {
            Ok(None)
        }
    }
}

impl<A: Pack, B: Pack> Pack for (A, B) {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        self.0.pack(stream, child)?;
        self.1.pack(stream, child)
    }
}

impl<A: Unpack, B: Unpack> Unpack for (A, B) {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        Ok((A::unpack(stream, child)?, B::unpack(stream, child)?))
    }
}

/// A fixed-size array: `N` elements with no length prefix.
///
/// This is the C++ `std::array<char, N>` / `std::array<unsigned char, N>`
/// encoding for `[u8; N]`, generalized to any element type.
impl<T: Pack, const N: usize> Pack for [T; N] {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        for item in self {
            item.pack(stream, depth)?;
        }
        Ok(())
    }
}

impl<T: Unpack, const N: usize> Unpack for [T; N] {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let mut values = Vec::with_capacity(N);
        for _ in 0..N {
            values.push(T::unpack(stream, depth)?);
        }
        match values.try_into() {
            Ok(array) => Ok(array),
            // The loop pushed exactly N elements.
            Err(_) => unreachable!("the vector has exactly N elements"),
        }
    }
}

macro_rules! pack_pointer {
    ($($pointer:ident),* $(,)?) => {
        $(
            impl<T: Pack + ?Sized> Pack for $pointer<T> {
                fn pack<W: Write + ?Sized>(
                    &self,
                    stream: &mut W,
                    depth: u32,
                ) -> Result<(), Error> {
                    let child = check_depth(depth)?;
                    (**self).pack(stream, child)
                }
            }

            impl<T: Unpack> Unpack for $pointer<T> {
                fn unpack<R: Read + ?Sized>(
                    stream: &mut R,
                    depth: u32,
                ) -> Result<Self, Error> {
                    let child = check_depth(depth)?;
                    Ok($pointer::new(T::unpack(stream, child)?))
                }
            }
        )*
    };
}

pack_pointer!(Box, Rc, Arc);

/// The hand-written equivalent of `fc::static_variant`.
///
/// The C++ code packs the index of the active type as an `unsigned_int`, then
/// the active value. A Rust enum cannot be packed generically, so it
/// implements this trait, and callers use [`pack_static_variant`] and
/// [`unpack_static_variant`]. `which` must return the same number that the
/// C++ type list gives the alternative, and `unpack_body` returns
/// [`Error::UnknownWhich`] for a tag that has no alternative.
pub trait StaticVariant: Sized {
    fn which(&self) -> u64;

    fn pack_body<W: Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), Error>;

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, Error>;
}

/// Pack a [`StaticVariant`]: the varint tag, then the active value.
pub fn pack_static_variant<W: Write + ?Sized, T: StaticVariant>(
    stream: &mut W,
    value: &T,
    depth: u32,
) -> Result<(), Error> {
    let child = check_depth(depth)?;
    UnsignedInt(value.which()).pack(stream, child)?;
    value.pack_body(stream, child)
}

/// Unpack a [`StaticVariant`], the inverse of [`pack_static_variant`].
pub fn unpack_static_variant<T: StaticVariant, R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<T, Error> {
    let child = check_depth(depth)?;
    let which = UnsignedInt::unpack(stream, child)?.0;
    T::unpack_body(which, stream, child)
}

// Entry points, the free functions at the bottom of raw.hpp.

/// Pack into a new buffer, using the two-pass size computation of the C++
/// `pack(const T&)`.
pub fn pack<T: Pack + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    pack_with_depth(value, MAX_PACK_DEPTH)
}

/// [`pack`] with an explicit starting depth.
pub fn pack_with_depth<T: Pack + ?Sized>(value: &T, depth: u32) -> Result<Vec<u8>, Error> {
    let child = check_depth(depth)?;
    let size = pack_size_with_depth(value, child)?;
    let mut buffer = vec![0u8; size];
    {
        let mut stream = DataStream::new(&mut buffer[..]);
        value.pack(&mut stream, child)?;
    }
    Ok(buffer)
}

/// The size-of pass: how many bytes [`pack`] would write.
pub fn pack_size<T: Pack + ?Sized>(value: &T) -> Result<usize, Error> {
    pack_size_with_depth(value, MAX_PACK_DEPTH)
}

/// [`pack_size`] with an explicit starting depth.
pub fn pack_size_with_depth<T: Pack + ?Sized>(value: &T, depth: u32) -> Result<usize, Error> {
    let mut stream = SizeDataStream::new(0);
    value.pack(&mut stream, depth)?;
    Ok(stream.tellp())
}

/// Pack into an existing stream.
pub fn pack_to<W: Write + ?Sized, T: Pack + ?Sized>(
    stream: &mut W,
    value: &T,
) -> Result<(), Error> {
    let child = check_depth(MAX_PACK_DEPTH)?;
    value.pack(stream, child)
}

/// Unpack from a byte slice. Like the C++, bytes left over after the value are
/// ignored.
pub fn unpack<T: Unpack>(bytes: &[u8]) -> Result<T, Error> {
    unpack_with_depth(bytes, MAX_PACK_DEPTH)
}

/// [`unpack`] with an explicit starting depth.
pub fn unpack_with_depth<T: Unpack>(bytes: &[u8], depth: u32) -> Result<T, Error> {
    let child = check_depth(depth)?;
    let mut stream = bytes;
    T::unpack(&mut stream, child)
}

/// Unpack from an existing stream.
pub fn unpack_from<T: Unpack, R: Read + ?Sized>(stream: &mut R) -> Result<T, Error> {
    let child = check_depth(MAX_PACK_DEPTH)?;
    T::unpack(stream, child)
}

/// The C++ `unpack(Stream&, const T&, uint32_t)`: read a `T` and require it to
/// equal `expected`.
pub fn unpack_expect<T: Unpack + PartialEq, R: Read + ?Sized>(
    stream: &mut R,
    expected: &T,
    depth: u32,
) -> Result<(), Error> {
    let child = check_depth(depth)?;
    let value = T::unpack(stream, child)?;
    if value == *expected {
        Ok(())
    } else {
        Err(Error::ValueMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Debug;

    fn packed<T: Pack + ?Sized>(value: &T) -> Vec<u8> {
        pack(value).unwrap()
    }

    fn round_trip<T>(value: T)
    where
        T: Pack + Unpack + PartialEq + Debug,
    {
        let bytes = pack(&value).unwrap();
        assert_eq!(
            pack_size(&value).unwrap(),
            bytes.len(),
            "size pass for {value:?}"
        );
        let back: T = unpack(&bytes).unwrap();
        assert_eq!(back, value);
    }

    #[test]
    fn primitives_round_trip_at_their_boundaries() {
        round_trip(0u8);
        round_trip(1u8);
        round_trip(u8::MAX);
        round_trip(0i8);
        round_trip(i8::MIN);
        round_trip(i8::MAX);
        round_trip(0u16);
        round_trip(u16::MAX);
        round_trip(i16::MIN);
        round_trip(i16::MAX);
        round_trip(0u32);
        round_trip(u32::MAX);
        round_trip(i32::MIN);
        round_trip(i32::MAX);
        round_trip(0u64);
        round_trip(u64::MAX);
        round_trip(i64::MIN);
        round_trip(i64::MAX);
        round_trip(0u128);
        round_trip(u128::MAX);
        round_trip(false);
        round_trip(true);
    }

    #[test]
    fn integers_are_little_endian() {
        assert_eq!(packed(&0x1234u16), vec![0x34, 0x12]);
        assert_eq!(packed(&0x1234_5678u32), vec![0x78, 0x56, 0x34, 0x12]);
        assert_eq!(
            packed(&0x0102_0304_0506_0708u64),
            vec![8, 7, 6, 5, 4, 3, 2, 1]
        );
        assert_eq!(packed(&-2i32), vec![0xfe, 0xff, 0xff, 0xff]);
        assert_eq!(packed(&i16::MIN), vec![0x00, 0x80]);
        assert_eq!(packed(&i64::MIN), vec![0, 0, 0, 0, 0, 0, 0, 0x80]);
    }

    #[test]
    fn uint128_writes_the_high_word_first() {
        let mut expected = [0u8; 16];
        expected[8] = 1;
        assert_eq!(&packed(&1u128)[..], &expected[..]);

        let mut expected = [0u8; 16];
        expected[0] = 1;
        assert_eq!(&packed(&(1u128 << 64))[..], &expected[..]);
    }

    #[test]
    fn bool_is_one_byte() {
        assert_eq!(packed(&false), vec![0]);
        assert_eq!(packed(&true), vec![1]);
        assert!(matches!(unpack::<bool>(&[2]), Err(Error::InvalidBool(2))));
        assert!(matches!(unpack::<bool>(&[0xff]), Err(Error::InvalidBool(0xff))));
    }

    #[test]
    fn unsigned_int_uses_leb128() {
        let cases: &[(u64, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (300, &[0xac, 0x02]),
            (16383, &[0xff, 0x7f]),
            (16384, &[0x80, 0x80, 0x01]),
            (u32::MAX as u64, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
            (
                u64::MAX,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
            ),
        ];
        for &(value, bytes) in cases {
            assert_eq!(packed(&UnsignedInt(value)), bytes, "packing {value}");
            assert_eq!(unpack::<UnsignedInt>(bytes).unwrap(), UnsignedInt(value));
        }
    }

    #[test]
    fn unsigned_int_rejects_overflow_and_truncation() {
        let ten = [0xffu8; 10];
        assert!(matches!(unpack::<UnsignedInt>(&ten), Err(Error::Overflow)));
        let mut last_too_big = [0xffu8; 10];
        last_too_big[9] = 0x02;
        assert!(matches!(
            unpack::<UnsignedInt>(&last_too_big),
            Err(Error::Overflow)
        ));
        // The tenth byte may only contribute the final bit.
        let max = [
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01,
        ];
        assert_eq!(unpack::<UnsignedInt>(&max).unwrap(), UnsignedInt(u64::MAX));
        assert!(matches!(
            unpack::<UnsignedInt>(&[0x80]),
            Err(Error::Io(_))
        ));
    }

    #[test]
    fn strings_are_length_prefixed_bytes() {
        assert_eq!(packed(&String::new()), vec![0]);
        assert_eq!(packed(&String::from("abc")), vec![3, b'a', b'b', b'c']);
        assert_eq!(packed(&String::from("é")), vec![2, 0xc3, 0xa9]);
        round_trip(String::new());
        round_trip(String::from("héllo 日本語"));
    }

    #[test]
    fn invalid_utf8_is_an_error() {
        assert!(matches!(
            unpack::<String>(&[2, 0xff, 0xfe]),
            Err(Error::InvalidUtf8)
        ));
    }

    #[test]
    fn bytes_keep_non_utf8_data() {
        let blob = Bytes(vec![0xff, 0x00, 0x80]);
        assert_eq!(packed(&blob), vec![3, 0xff, 0x00, 0x80]);
        round_trip(blob);
        round_trip(Bytes::new());
    }

    #[test]
    fn containers_write_a_length_then_their_elements() {
        assert_eq!(packed(&vec![1u16, 2]), vec![2, 1, 0, 2, 0]);
        assert_eq!(packed(&None::<u8>), vec![0]);
        assert_eq!(packed(&Some(7u8)), vec![1, 7]);
        assert_eq!(packed(&(1u8, 2u16)), vec![1, 2, 0]);
        // A fixed array has no length prefix.
        assert_eq!(packed(&[1u8, 2, 3]), vec![1, 2, 3]);

        let mut map = BTreeMap::new();
        map.insert(String::from("a"), vec![1u8, 2]);
        map.insert(String::from("b"), Vec::new());
        assert_eq!(
            packed(&map),
            vec![2, 1, b'a', 2, 1, 2, 1, b'b', 0]
        );
    }

    #[test]
    fn nested_values_round_trip() {
        round_trip(vec![Some(vec![1u32, 2, 3]), None, Some(Vec::new())]);
        round_trip(Some(vec![String::from("x"), String::new()]));
        round_trip((1u8, (String::from("p"), vec![2u16])));
        round_trip(VecDeque::from([1u64, 2]));
        round_trip(BTreeSet::from([3u16, 1, 2]));
        round_trip(HashSet::from([String::from("a"), String::from("b")]));
        round_trip(HashMap::from([(1u8, String::from("one"))]));
        round_trip([0u8; 32]);
        round_trip(Box::new(9u32));
        round_trip(Rc::new(9u32));
        round_trip(Arc::new(9u32));
    }

    #[test]
    fn truncated_input_reports_unexpected_eof() {
        for bytes in [&[1u8, 2][..], &[][..]] {
            match unpack::<u32>(bytes) {
                Err(Error::Io(error)) => {
                    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof)
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
        assert!(matches!(unpack::<Vec<u32>>(&[3, 1, 0, 0, 0]), Err(Error::Io(_))));
    }

    #[test]
    fn oversized_lengths_are_rejected_before_allocating() {
        let mut bytes = Vec::new();
        pack_to(&mut bytes, &UnsignedInt(MAX_ARRAY_ALLOC_SIZE)).unwrap();
        assert!(matches!(
            unpack::<String>(&bytes),
            Err(Error::ArrayTooLarge { .. })
        ));
        assert!(matches!(
            unpack::<Bytes>(&bytes),
            Err(Error::ArrayTooLarge { .. })
        ));

        // One byte below the cap passes the check and then hits the missing
        // payload, so the length was the only thing rejected above.
        let mut bytes = Vec::new();
        pack_to(&mut bytes, &UnsignedInt(MAX_ARRAY_ALLOC_SIZE - 1)).unwrap();
        assert!(matches!(unpack::<String>(&bytes), Err(Error::Io(_))));
    }

    #[test]
    fn depth_zero_is_rejected_for_composites() {
        // A primitive is a leaf and ignores the depth when called directly.
        let mut out = Vec::new();
        1u32.pack(&mut out, 0).unwrap();
        assert_eq!(out, vec![1, 0, 0, 0]);
        // The entry point itself needs a depth, like the C++ pack(v, depth).
        assert!(pack_with_depth(&1u32, 1).is_ok());
        assert!(matches!(
            pack_with_depth(&vec![1u8], 0),
            Err(Error::MaxDepth)
        ));
        assert!(matches!(
            unpack_with_depth::<Vec<u8>>(&[1, 5], 0),
            Err(Error::MaxDepth)
        ));
        assert!(pack_with_depth(&vec![1u8], 2).is_ok());
    }

    #[derive(Debug, PartialEq)]
    struct Message {
        id: u32,
        name: String,
        tags: Vec<String>,
        flag: Option<bool>,
    }

    impl Pack for Message {
        fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
            let child = check_depth(depth)?;
            self.id.pack(stream, child)?;
            self.name.pack(stream, child)?;
            self.tags.pack(stream, child)?;
            self.flag.pack(stream, child)?;
            Ok(())
        }
    }

    impl Unpack for Message {
        fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
            let child = check_depth(depth)?;
            Ok(Message {
                id: Unpack::unpack(stream, child)?,
                name: Unpack::unpack(stream, child)?,
                tags: Unpack::unpack(stream, child)?,
                flag: Unpack::unpack(stream, child)?,
            })
        }
    }

    #[test]
    fn hand_written_struct_matches_the_size_pass() {
        let message = Message {
            id: 7,
            name: String::from("tést"),
            tags: vec![String::from("a"), String::from("bb")],
            flag: Some(true),
        };
        let bytes = pack(&message).unwrap();
        assert_eq!(pack_size(&message).unwrap(), bytes.len());
        assert_eq!(&bytes[..4], &[7, 0, 0, 0]);
        assert_eq!(unpack::<Message>(&bytes).unwrap(), message);
    }

    #[derive(Debug, PartialEq)]
    enum Shape {
        Circle(u32),
        Square { side: u16 },
    }

    impl StaticVariant for Shape {
        fn which(&self) -> u64 {
            match self {
                Shape::Circle(_) => 0,
                Shape::Square { .. } => 1,
            }
        }

        fn pack_body<W: Write + ?Sized>(
            &self,
            stream: &mut W,
            depth: u32,
        ) -> Result<(), Error> {
            match self {
                Shape::Circle(radius) => radius.pack(stream, depth),
                Shape::Square { side } => side.pack(stream, depth),
            }
        }

        fn unpack_body<R: Read + ?Sized>(
            which: u64,
            stream: &mut R,
            depth: u32,
        ) -> Result<Self, Error> {
            match which {
                0 => Ok(Shape::Circle(Unpack::unpack(stream, depth)?)),
                1 => Ok(Shape::Square {
                    side: Unpack::unpack(stream, depth)?,
                }),
                other => Err(Error::UnknownWhich(other)),
            }
        }
    }

    #[test]
    fn static_variant_writes_the_tag_then_the_value() {
        let mut buffer = [0u8; 8];
        {
            let mut stream = DataStream::new(&mut buffer[..]);
            pack_static_variant(&mut stream, &Shape::Circle(7), MAX_PACK_DEPTH).unwrap();
        }
        assert_eq!(&buffer[..5], &[0, 7, 0, 0, 0]);

        let mut stream = DataStream::new(&buffer[..5]);
        let shape: Shape = unpack_static_variant(&mut stream, MAX_PACK_DEPTH).unwrap();
        assert_eq!(shape, Shape::Circle(7));

        let bytes = [5u8];
        let mut stream = DataStream::new(&bytes[..]);
        assert!(matches!(
            unpack_static_variant::<Shape, _>(&mut stream, MAX_PACK_DEPTH),
            Err(Error::UnknownWhich(5))
        ));
    }

    #[test]
    fn packing_into_an_existing_stream_matches_pack() {
        let value = vec![String::from("a"), String::from("bc")];
        let mut bytes = vec![0xaa];
        pack_to(&mut bytes, &value).unwrap();
        assert_eq!(&bytes[1..], &pack(&value).unwrap()[..]);
    }

    #[test]
    fn unpack_ignores_trailing_bytes() {
        let bytes = [7u8, 0, 0, 0, 0xff, 0xff];
        assert_eq!(unpack::<u32>(&bytes).unwrap(), 7);
    }

    #[test]
    fn unpack_expect_checks_the_value() {
        let bytes = [7u8, 0, 0, 0];
        let mut stream = &bytes[..];
        unpack_expect(&mut stream, &7u32, MAX_PACK_DEPTH).unwrap();
        let mut stream = &bytes[..];
        assert!(matches!(
            unpack_expect(&mut stream, &8u32, MAX_PACK_DEPTH),
            Err(Error::ValueMismatch)
        ));
    }
}
