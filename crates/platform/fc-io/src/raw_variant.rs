//! Port of `libraries/fc/include/fc/io/raw_variant.hpp`.
//!
//! `fc::variant` is a dynamically typed value: null, int64, uint64, double,
//! bool, string, array or object. The raw format writes one type-tag byte and
//! then the payload:
//!
//! | Tag | Type | Payload |
//! |---|---|---|
//! | 0 | null | nothing |
//! | 1 | int64 | `i64` |
//! | 2 | uint64 | `u64` |
//! | 3 | double | not supported by the raw format |
//! | 4 | bool | `bool` |
//! | 5 | string | `String` |
//! | 6 | array | `Vec<Variant>` |
//! | 7 | object | varint count, then key/value pairs |
//! | 8 | blob | not supported by the raw format |
//!
//! [`Variant`] and [`VariantObject`] model the parts of `fc::variant` and
//! `fc::variant_object` that this format can carry. `VariantObject` keeps
//! insertion order, like the C++ `variant_object` (a vector of entries), and a
//! duplicate key replaces the earlier value in place.

use crate::raw_fwd::{check_depth, prealloc_capacity, Error, Pack, Unpack};
use crate::varint::UnsignedInt;
use std::io::{Read, Write};

/// `fc::variant::type_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VariantType {
    Null = 0,
    Int64 = 1,
    Uint64 = 2,
    Double = 3,
    Bool = 4,
    String = 5,
    Array = 6,
    Object = 7,
    Blob = 8,
}

impl VariantType {
    /// The tag byte, or `None` if no variant type has it.
    pub fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(VariantType::Null),
            1 => Some(VariantType::Int64),
            2 => Some(VariantType::Uint64),
            3 => Some(VariantType::Double),
            4 => Some(VariantType::Bool),
            5 => Some(VariantType::String),
            6 => Some(VariantType::Array),
            7 => Some(VariantType::Object),
            8 => Some(VariantType::Blob),
            _ => None,
        }
    }

    pub fn tag(self) -> u8 {
        self as u8
    }
}

/// `fc::variant`: a dynamically typed value.
#[derive(Debug, Clone, PartialEq)]
pub enum Variant {
    Null,
    Int64(i64),
    Uint64(u64),
    Double(f64),
    Bool(bool),
    String(String),
    Array(Vec<Variant>),
    Object(VariantObject),
    Blob(Vec<u8>),
}

impl Variant {
    pub fn type_id(&self) -> VariantType {
        match self {
            Variant::Null => VariantType::Null,
            Variant::Int64(_) => VariantType::Int64,
            Variant::Uint64(_) => VariantType::Uint64,
            Variant::Double(_) => VariantType::Double,
            Variant::Bool(_) => VariantType::Bool,
            Variant::String(_) => VariantType::String,
            Variant::Array(_) => VariantType::Array,
            Variant::Object(_) => VariantType::Object,
            Variant::Blob(_) => VariantType::Blob,
        }
    }
}

impl From<i64> for Variant {
    fn from(value: i64) -> Self {
        Variant::Int64(value)
    }
}

impl From<u64> for Variant {
    fn from(value: u64) -> Self {
        Variant::Uint64(value)
    }
}

impl From<bool> for Variant {
    fn from(value: bool) -> Self {
        Variant::Bool(value)
    }
}

impl From<String> for Variant {
    fn from(value: String) -> Self {
        Variant::String(value)
    }
}

impl From<&str> for Variant {
    fn from(value: &str) -> Self {
        Variant::String(value.to_string())
    }
}

impl From<Vec<Variant>> for Variant {
    fn from(value: Vec<Variant>) -> Self {
        Variant::Array(value)
    }
}

impl From<VariantObject> for Variant {
    fn from(value: VariantObject) -> Self {
        Variant::Object(value)
    }
}

/// `fc::variant_object`: an ordered list of key/value pairs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VariantObject {
    entries: Vec<(String, Variant)>,
}

impl VariantObject {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert, replacing the value of an existing key in its original place.
    /// The C++ `mutable_variant_object::set` does the same.
    pub fn set(&mut self, key: String, value: Variant) {
        match self.entries.iter_mut().find(|(name, _)| *name == key) {
            Some((_, slot)) => *slot = value,
            None => self.entries.push((key, value)),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Variant> {
        self.entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[(String, Variant)] {
        &self.entries
    }

    pub fn into_entries(self) -> Vec<(String, Variant)> {
        self.entries
    }
}

impl From<Vec<(String, Variant)>> for VariantObject {
    fn from(entries: Vec<(String, Variant)>) -> Self {
        let mut object = VariantObject::new();
        for (key, value) in entries {
            object.set(key, value);
        }
        object
    }
}

impl FromIterator<(String, Variant)> for VariantObject {
    fn from_iter<T: IntoIterator<Item = (String, Variant)>>(iter: T) -> Self {
        let mut object = VariantObject::new();
        for (key, value) in iter {
            object.set(key, value);
        }
        object
    }
}

impl Pack for VariantObject {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        UnsignedInt(self.entries.len() as u64).pack(stream, child)?;
        for (key, value) in &self.entries {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl Unpack for VariantObject {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut object = VariantObject {
            entries: Vec::with_capacity(prealloc_capacity(size)),
        };
        for _ in 0..size {
            let key = String::unpack(stream, child)?;
            let value = Variant::unpack(stream, child)?;
            object.set(key, value);
        }
        Ok(object)
    }
}

impl Pack for Variant {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        self.type_id().tag().pack(stream, child)?;
        match self {
            Variant::Null => Ok(()),
            Variant::Int64(value) => value.pack(stream, child),
            Variant::Uint64(value) => value.pack(stream, child),
            Variant::Double(_) => Err(Error::DoubleNotSupported),
            Variant::Bool(value) => value.pack(stream, child),
            Variant::String(value) => value.pack(stream, child),
            Variant::Array(value) => value.pack(stream, child),
            Variant::Object(value) => value.pack(stream, child),
            // The C++ visitor has no blob handler and throws
            // "Invalid Type / Corrupted Memory".
            Variant::Blob(_) => Err(Error::InvalidVariant),
        }
    }
}

impl Unpack for Variant {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        let tag = u8::unpack(stream, child)?;
        match VariantType::from_tag(tag) {
            Some(VariantType::Null) => Ok(Variant::Null),
            Some(VariantType::Int64) => Ok(Variant::Int64(i64::unpack(stream, child)?)),
            Some(VariantType::Uint64) => Ok(Variant::Uint64(u64::unpack(stream, child)?)),
            Some(VariantType::Double) => Err(Error::DoubleNotSupported),
            Some(VariantType::Bool) => Ok(Variant::Bool(bool::unpack(stream, child)?)),
            Some(VariantType::String) => Ok(Variant::String(String::unpack(stream, child)?)),
            Some(VariantType::Array) => Ok(Variant::Array(Vec::unpack(stream, child)?)),
            Some(VariantType::Object) => Ok(Variant::Object(VariantObject::unpack(stream, child)?)),
            Some(VariantType::Blob) => Err(Error::UnknownVariantType(tag)),
            None => Err(Error::UnknownVariantType(tag)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::{pack, pack_size, unpack, MAX_PACK_DEPTH};
    use crate::raw_fwd::MAX_ARRAY_ALLOC_SIZE;
    use crate::raw::Bytes;

    fn round_trip(value: Variant) {
        let bytes = pack(&value).unwrap();
        assert_eq!(pack_size(&value).unwrap(), bytes.len());
        assert_eq!(unpack::<Variant>(&bytes).unwrap(), value);
    }

    #[test]
    fn each_supported_kind_round_trips() {
        round_trip(Variant::Null);
        round_trip(Variant::Int64(-5));
        round_trip(Variant::Uint64(u64::MAX));
        round_trip(Variant::Bool(true));
        round_trip(Variant::String(String::from("hé")));
        round_trip(Variant::Array(vec![
            Variant::Null,
            Variant::Int64(1),
            Variant::Array(Vec::new()),
        ]));
        round_trip(Variant::Object(
            vec![
                (String::from("a"), Variant::Uint64(1)),
                (String::from("b"), Variant::Null),
            ]
            .into(),
        ));
    }

    #[test]
    fn tags_are_single_bytes() {
        assert_eq!(pack(&Variant::Null).unwrap(), vec![0]);
        assert_eq!(pack(&Variant::Int64(1)).unwrap(), vec![1, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(pack(&Variant::Bool(false)).unwrap(), vec![4, 0]);
        assert_eq!(pack(&Variant::String(String::from("a"))).unwrap(), vec![5, 1, b'a']);
    }

    #[test]
    fn objects_keep_order_and_replace_duplicate_keys() {
        let mut object = VariantObject::new();
        object.set(String::from("b"), Variant::Int64(1));
        object.set(String::from("a"), Variant::Int64(2));
        object.set(String::from("b"), Variant::Int64(3));
        assert_eq!(object.len(), 2);
        assert_eq!(object.get("b"), Some(&Variant::Int64(3)));
        assert_eq!(object.entries()[0].0, "b");
        assert_eq!(object.entries()[1].0, "a");

        // An encoded object with the same key twice keeps one entry.
        let bytes = pack(&Variant::Object(object)).unwrap();
        let back = unpack::<Variant>(&bytes).unwrap();
        match back {
            Variant::Object(object) => {
                assert_eq!(object.len(), 2);
                assert_eq!(object.get("b"), Some(&Variant::Int64(3)));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn unsupported_kinds_and_tags_are_errors() {
        assert!(matches!(
            pack(&Variant::Double(1.5)),
            Err(Error::DoubleNotSupported)
        ));
        assert!(matches!(
            pack(&Variant::Blob(vec![1, 2])),
            Err(Error::InvalidVariant)
        ));
        assert!(matches!(
            unpack::<Variant>(&[3]),
            Err(Error::DoubleNotSupported)
        ));
        assert!(matches!(
            unpack::<Variant>(&[8]),
            Err(Error::UnknownVariantType(8))
        ));
        assert!(matches!(
            unpack::<Variant>(&[9]),
            Err(Error::UnknownVariantType(9))
        ));
    }

    #[test]
    fn depth_is_limited() {
        assert!(matches!(
            crate::raw::pack_with_depth(&Variant::Null, 1),
            Err(Error::MaxDepth)
        ));
        assert!(crate::raw::pack_with_depth(&Variant::Null, 2).is_ok());
        assert_eq!(MAX_PACK_DEPTH, 1000);
    }

    #[test]
    fn blob_bytes_are_length_prefixed_and_capped() {
        let blob = Bytes(vec![0xff, 0x00]);
        let bytes = pack(&blob).unwrap();
        assert_eq!(bytes, vec![2, 0xff, 0x00]);
        assert_eq!(unpack::<Bytes>(&bytes).unwrap(), blob);

        let mut oversized = Vec::new();
        crate::raw::pack_to(&mut oversized, &UnsignedInt(MAX_ARRAY_ALLOC_SIZE)).unwrap();
        assert!(unpack::<Bytes>(&oversized).is_err());
    }
}
