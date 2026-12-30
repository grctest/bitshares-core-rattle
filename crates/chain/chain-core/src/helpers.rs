//! Small value wrappers for C++ types that the workspace does not have yet.
//!
//! Each one keeps the C++ wire form and variant form; none is a new protocol
//! concept.

use std::io::{Read, Write};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_io::varint::UnsignedInt;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};

/// `fc::time_point_sec` with its `fc::raw` encoding.
///
/// `fc-base` has the value type, but the raw encoding lives with the protocol
/// types; `protocol-auth`'s compatibility module carries it until `fc-base`
/// owns it. Re-exported so the object fields use one type.
pub use protocol::auth::compat::TimePointSec;

/// `graphene::protocol::share_type`, an `fc::safe<int64_t>`.
///
/// Object fields store the plain 64-bit value: `fc::safe` is not ported with its
/// serialization, and the wire and JSON forms of the two are identical. Use the
/// checked arithmetic in `protocol::asset::asset` when a computation needs it.
pub type ShareType = i64;

/// `fc::uint128_t`: a 128-bit unsigned integer.
///
/// On the wire it is 16 little-endian bytes; in JSON it is a decimal string
/// (the C++ `to_variant` uses `boost::lexical_cast<std::string>`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uint128(pub u128);

impl Uint128 {
    pub fn new(value: u128) -> Self {
        Uint128(value)
    }

    pub fn value(self) -> u128 {
        self.0
    }
}

impl From<u128> for Uint128 {
    fn from(value: u128) -> Self {
        Uint128(value)
    }
}

impl From<Uint128> for u128 {
    fn from(value: Uint128) -> Self {
        value.0
    }
}

impl Pack for Uint128 {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.0.pack(stream, child)
    }
}

impl Unpack for Uint128 {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Uint128(u128::unpack(stream, child)?))
    }
}

impl ToVariant for Uint128 {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.0.to_string()))
    }
}

impl FromVariant for Uint128 {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        match value {
            Variant::String(text) => text.parse::<u128>().map(Uint128).map_err(|_| {
                VariantError::BadCast {
                    from: VariantType::String,
                    to: "uint128_t",
                }
            }),
            Variant::Uint64(number) => Ok(Uint128(*number as u128)),
            Variant::Int64(number) if *number >= 0 => Ok(Uint128(*number as u128)),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "uint128_t",
            }),
        }
    }
}

/// `fc::unsigned_int`: a LEB128 variable-length integer.
///
/// Its raw form is LEB128 and its JSON form is an ordinary number, so this
/// newtype only adds the variant conversion that `fc_io::varint::UnsignedInt`
/// does not have yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnsignedIntValue(pub u64);

impl UnsignedIntValue {
    pub fn new(value: u64) -> Self {
        UnsignedIntValue(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

impl From<u64> for UnsignedIntValue {
    fn from(value: u64) -> Self {
        UnsignedIntValue(value)
    }
}

impl From<UnsignedIntValue> for u64 {
    fn from(value: UnsignedIntValue) -> Self {
        value.0
    }
}

impl Pack for UnsignedIntValue {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.0).pack(stream, child)
    }
}

impl Unpack for UnsignedIntValue {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(UnsignedIntValue(UnsignedInt::unpack(stream, child)?.0))
    }
}

impl ToVariant for UnsignedIntValue {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Uint64(self.0))
    }
}

impl FromVariant for UnsignedIntValue {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        Ok(UnsignedIntValue(value.as_uint64()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn uint128_is_little_endian_and_a_decimal_string() {
        let value = Uint128::new(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
        let bytes = pack(&value).unwrap();
        let mut expected = ((value.0 >> 64) as u64).to_le_bytes().to_vec();
        expected.extend_from_slice(&(value.0 as u64).to_le_bytes());
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<Uint128>(&bytes).unwrap(), value);

        let variant = value.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), value.0.to_string());
        assert_eq!(Uint128::from_variant(&variant, 1).unwrap(), value);
        assert_eq!(
            Uint128::from_variant(&Variant::Uint64(7), 1).unwrap(),
            Uint128(7)
        );
    }

    #[test]
    fn unsigned_int_value_is_leb128_and_a_number() {
        let value = UnsignedIntValue::new(300);
        let bytes = pack(&value).unwrap();
        assert_eq!(bytes, vec![0xac, 0x02]);
        assert_eq!(unpack::<UnsignedIntValue>(&bytes).unwrap(), value);

        let variant = value.to_variant(1).unwrap();
        assert_eq!(variant.as_uint64().unwrap(), 300);
        assert_eq!(UnsignedIntValue::from_variant(&variant, 1).unwrap(), value);
    }
}
