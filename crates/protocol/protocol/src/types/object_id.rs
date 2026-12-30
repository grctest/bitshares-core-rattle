//! Object identifiers, ported from
//! `libraries/protocol/include/graphene/protocol/object_id.hpp`.
//!
//! An id packs a space (8 bits), a type (8 bits) and an instance (48 bits)
//! into a `u64`: `space.type.instance`, such as `1.2.17`.
//!
//! The C++ uses a template `object_id<Space, Type>` for the typed form. This
//! port uses a marker trait plus [`TypedObjectId`], which keeps the same
//! static space/type information without const generics.

use std::fmt;
use std::io::{Read, Write};
use std::marker::PhantomData;

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use fc_io::varint::UnsignedInt;

/// Why an object id could not be built or parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectIdError {
    MissingFirstDot,
    MissingSpace,
    MissingSecondDot,
    MissingType,
    InvalidNumber,
    SpaceOverflow(u64),
    TypeOverflow(u64),
    InstanceOverflow(u64),
    SpaceTypeMismatch { expected: u16, found: u16 },
}

impl fmt::Display for ObjectIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ObjectIdError::MissingFirstDot => write!(f, "missing the first dot"),
            ObjectIdError::MissingSpace => write!(f, "missing the space part"),
            ObjectIdError::MissingSecondDot => write!(f, "missing the second dot"),
            ObjectIdError::MissingType => write!(f, "missing the type part"),
            ObjectIdError::InvalidNumber => write!(f, "invalid number"),
            ObjectIdError::SpaceOverflow(n) => write!(f, "space overflow: {n}"),
            ObjectIdError::TypeOverflow(n) => write!(f, "type overflow: {n}"),
            ObjectIdError::InstanceOverflow(n) => write!(f, "instance overflow: {n}"),
            ObjectIdError::SpaceTypeMismatch { expected, found } => {
                write!(f, "space or type mismatch: expected {expected}, found {found}")
            }
        }
    }
}

/// Parse a decimal `u64` with no sign, whitespace or separators.
fn parse_u64(text: &str) -> Result<u64, ObjectIdError> {
    if text.is_empty() {
        return Err(ObjectIdError::InvalidNumber);
    }
    let mut value = 0u64;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return Err(ObjectIdError::InvalidNumber);
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add((byte - b'0') as u64))
            .ok_or(ObjectIdError::InvalidNumber)?;
    }
    Ok(value)
}

/// The generic packed id, equivalent to C++ `object_id_type`.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectIdType {
    pub number: u64,
}

impl ObjectIdType {
    pub const INSTANCE_BITS: u8 = 48;
    pub const TYPE_AND_INSTANCE_BITS: u8 = 56;
    pub const ONE_BYTE_MASK: u64 = 0x00ff;
    pub const MAX_INSTANCE: u64 = 0x0000_ffff_ffff_ffff;

    /// Build from the three parts. The instance must fit in 48 bits.
    pub fn new(space: u8, type_: u8, instance: u64) -> Result<Self, ObjectIdError> {
        if instance >> Self::INSTANCE_BITS != 0 {
            return Err(ObjectIdError::InstanceOverflow(instance));
        }
        Ok(Self {
            number: ((space as u64) << Self::TYPE_AND_INSTANCE_BITS)
                | ((type_ as u64) << Self::INSTANCE_BITS)
                | instance,
        })
    }

    pub fn space(&self) -> u8 {
        (self.number >> Self::TYPE_AND_INSTANCE_BITS) as u8
    }

    pub fn type_(&self) -> u8 {
        ((self.number >> Self::INSTANCE_BITS) & Self::ONE_BYTE_MASK) as u8
    }

    pub fn space_type(&self) -> u16 {
        (self.number >> Self::INSTANCE_BITS) as u16
    }

    pub fn instance(&self) -> u64 {
        self.number & Self::MAX_INSTANCE
    }

    pub fn is_null(&self) -> bool {
        self.number == 0
    }

    /// Space 0 holds ids relative to the current object.
    pub fn is_relative(&self) -> bool {
        self.space() == 0
    }

    pub fn parse(text: &str) -> Result<Self, ObjectIdError> {
        let first = text.find('.').ok_or(ObjectIdError::MissingFirstDot)?;
        if first == 0 {
            return Err(ObjectIdError::MissingSpace);
        }
        let second = text[first + 1..]
            .find('.')
            .map(|at| at + first + 1)
            .ok_or(ObjectIdError::MissingSecondDot)?;
        if second == first + 1 {
            return Err(ObjectIdError::MissingType);
        }
        let space = parse_u64(&text[..first])?;
        if space > Self::ONE_BYTE_MASK {
            return Err(ObjectIdError::SpaceOverflow(space));
        }
        let type_ = parse_u64(&text[first + 1..second])?;
        if type_ > Self::ONE_BYTE_MASK {
            return Err(ObjectIdError::TypeOverflow(type_));
        }
        let instance = parse_u64(&text[second + 1..])?;
        Self::new(space as u8, type_ as u8, instance)
    }
}

impl fmt::Display for ObjectIdType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.space(), self.type_(), self.instance())
    }
}

impl fmt::Debug for ObjectIdType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjectIdType({self})")
    }
}

/// Static space/type information for a typed id.
pub trait ObjectIdKind {    const SPACE: u8;
    const TYPE: u8;
    const NAME: &'static str;

    fn space_type() -> u16 {
        ((Self::SPACE as u16) << 8) | Self::TYPE as u16
    }
}

/// A typed id, equivalent to C++ `object_id<Space, Type>`.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypedObjectId<K: ObjectIdKind> {
    pub instance: u64,
    pub kind: PhantomData<K>,
}

impl<K: ObjectIdKind> TypedObjectId<K> {
    pub fn new(instance: u64) -> Result<Self, ObjectIdError> {
        if instance >> ObjectIdType::INSTANCE_BITS != 0 {
            return Err(ObjectIdError::InstanceOverflow(instance));
        }
        Ok(Self {
            instance,
            kind: PhantomData,
        })
    }

    /// Convert from the generic id, checking the space and type.
    pub fn from_object_id(id: ObjectIdType) -> Result<Self, ObjectIdError> {
        if id.space_type() != K::space_type() {
            return Err(ObjectIdError::SpaceTypeMismatch {
                expected: K::space_type(),
                found: id.space_type(),
            });
        }
        Self::new(id.instance())
    }

    pub fn to_object_id(&self) -> ObjectIdType {
        ObjectIdType {
            number: ((K::SPACE as u64) << ObjectIdType::TYPE_AND_INSTANCE_BITS)
                | ((K::TYPE as u64) << ObjectIdType::INSTANCE_BITS)
                | self.instance,
        }
    }

    pub fn parse(text: &str) -> Result<Self, ObjectIdError> {
        Self::from_object_id(ObjectIdType::parse(text)?)
    }
}

impl<K: ObjectIdKind> fmt::Display for TypedObjectId<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", K::SPACE, K::TYPE, self.instance)
    }
}

impl<K: ObjectIdKind> fmt::Debug for TypedObjectId<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", K::NAME, self)
    }
}

// Wire format. The C++ reflects `object_id_type` over its `number` (a plain
// uint64_t, so 8 little-endian bytes) and a typed `object_id` over its
// `instance` (an `fc::unsigned_int`, so LEB128).

impl Pack for ObjectIdType {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.number.pack(stream, depth)
    }
}

impl Unpack for ObjectIdType {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(Self {
            number: u64::unpack(stream, depth)?,
        })
    }
}

impl<K: ObjectIdKind> Pack for TypedObjectId<K> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        UnsignedInt(self.instance).pack(stream, depth)
    }
}

impl<K: ObjectIdKind> Unpack for TypedObjectId<K> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let instance = UnsignedInt::unpack(stream, depth)?.0;
        // `Overflow` is the closest wire-format error: the instance does not
        // fit the 48 bits that an object id has.
        Self::new(instance).map_err(|_| PackError::Overflow)
    }
}

// Variant (JSON) form: the C++ writes the dotted string for both forms.

impl ToVariant for ObjectIdType {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.to_string().as_str()))
    }
}

impl FromVariant for ObjectIdType {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::parse(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "object_id_type",
        })
    }
}

impl<K: ObjectIdKind> ToVariant for TypedObjectId<K> {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.to_string().as_str()))
    }
}

impl<K: ObjectIdKind> FromVariant for TypedObjectId<K> {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        Self::parse(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: K::NAME,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    struct AccountKind;
    impl ObjectIdKind for AccountKind {
        const SPACE: u8 = 1;
        const TYPE: u8 = 2;
        const NAME: &'static str = "account";
    }
    type AccountId = TypedObjectId<AccountKind>;

    #[test]
    fn parts_round_trip() {
        let id = ObjectIdType::new(1, 2, 12345).unwrap();
        assert_eq!(id.space(), 1);
        assert_eq!(id.type_(), 2);
        assert_eq!(id.instance(), 12345);
        assert_eq!(id.space_type(), 0x0102);
        assert_eq!(id.to_string(), "1.2.12345");
        assert_eq!(id.number, (1 << 56) | (2 << 48) | 12345);
    }

    #[test]
    fn boundaries() {
        let max = ObjectIdType::new(255, 255, ObjectIdType::MAX_INSTANCE).unwrap();
        assert_eq!(max.to_string(), "255.255.281474976710655");
        assert!(ObjectIdType::new(1, 2, ObjectIdType::MAX_INSTANCE + 1).is_err());
        assert!(ObjectIdType::default().is_null());
        assert!(!max.is_null());
        assert!(ObjectIdType::new(0, 7, 1).unwrap().is_relative());
        assert!(!ObjectIdType::new(1, 7, 1).unwrap().is_relative());
    }

    #[test]
    fn parses_and_rejects() {
        assert_eq!(
            ObjectIdType::parse("1.2.0").unwrap(),
            ObjectIdType::new(1, 2, 0).unwrap()
        );
        assert_eq!(
            ObjectIdType::parse("2.18.42").unwrap().to_string(),
            "2.18.42"
        );
        assert_eq!(ObjectIdType::parse("1.2"), Err(ObjectIdError::MissingSecondDot));
        assert_eq!(ObjectIdType::parse(".2.3"), Err(ObjectIdError::MissingSpace));
        assert_eq!(ObjectIdType::parse("1.2.3.4"), Err(ObjectIdError::InvalidNumber));
        assert_eq!(ObjectIdType::parse("1..3"), Err(ObjectIdError::MissingType));
        assert_eq!(ObjectIdType::parse("256.1.0"), Err(ObjectIdError::SpaceOverflow(256)));
        assert_eq!(ObjectIdType::parse("1.256.0"), Err(ObjectIdError::TypeOverflow(256)));
        assert_eq!(
            ObjectIdType::parse("1.2.281474976710656"),
            Err(ObjectIdError::InstanceOverflow(281474976710656))
        );
        assert_eq!(ObjectIdType::parse("1.2.-1"), Err(ObjectIdError::InvalidNumber));
    }

    #[test]
    fn typed_ids_check_space_and_type() {
        let account = AccountId::new(17).unwrap();
        assert_eq!(account.instance, 17);
        assert_eq!(account.to_object_id().to_string(), "1.2.17");
        assert_eq!(AccountId::parse("1.2.17"), Ok(account));
        assert_eq!(
            AccountId::parse("1.3.17"),
            Err(ObjectIdError::SpaceTypeMismatch {
                expected: 0x0102,
                found: 0x0103
            })
        );
        assert!(AccountId::new(ObjectIdType::MAX_INSTANCE + 1).is_err());
        assert_eq!(format!("{:?}", account), "account(1.2.17)");
    }

    #[test]
    fn wire_format_matches_cpp() {
        use fc_io::raw::{pack, unpack};

        // object_id_type reflects `number`, a uint64_t: 8 little-endian bytes.
        let id = ObjectIdType::new(1, 2, 0x0102_0304_05).unwrap();
        let bytes = pack(&id).unwrap();
        assert_eq!(bytes, id.number.to_le_bytes().to_vec());
        assert_eq!(unpack::<ObjectIdType>(&bytes).unwrap(), id);

        // A typed object_id reflects `instance`, an fc::unsigned_int: LEB128.
        let account = AccountId::new(300).unwrap();
        let bytes = pack(&account).unwrap();
        assert_eq!(bytes, vec![0xac, 0x02]);
        assert_eq!(unpack::<AccountId>(&bytes).unwrap(), account);

        // 2^48 does not fit an object id's instance.
        let too_big = vec![0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x40];
        assert!(unpack::<AccountId>(&too_big).is_err());
    }

    #[test]
    fn variant_is_the_dotted_string() {
        use fc_base::variant::to_variant;

        let id = ObjectIdType::new(2, 18, 42).unwrap();
        let variant = to_variant(&id, 1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "2.18.42");
        assert_eq!(ObjectIdType::from_variant(&variant, 1).unwrap(), id);

        let account = AccountId::new(7).unwrap();
        let variant = to_variant(&account, 1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "1.2.7");
        assert_eq!(AccountId::from_variant(&variant, 1).unwrap(), account);

        let wrong = to_variant(&crate::types::ids::AssetId::new(7).unwrap(), 1).unwrap();
        assert!(AccountId::from_variant(&wrong, 1).is_err());
    }

    #[test]
    fn ordering_follows_the_packed_number() {        let a = ObjectIdType::new(1, 2, 1).unwrap();
        let b = ObjectIdType::new(1, 2, 2).unwrap();
        let c = ObjectIdType::new(1, 3, 0).unwrap();
        assert!(a < b);
        assert!(b < c);
        let mut ids = [c, a, b];
        ids.sort();
        assert_eq!(ids, [a, b, c]);
    }
}
