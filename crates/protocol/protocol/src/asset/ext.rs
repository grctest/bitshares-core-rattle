//! `extension<T>` and `extensions_type`, ported from
//! `libraries/protocol/include/graphene/protocol/ext.hpp` and `base.hpp`.
//!
//! `extension<T>` wraps a struct of `fc::optional` members. Its serialization
//! writes only the members that are set: an `unsigned_int` count, then for each
//! one an `unsigned_int` field index and the value. Its JSON form is an object
//! with only those members. `extensions_type` is a `flat_set` of the
//! `future_extensions` static variant; today the variant has one alternative,
//! `void_t`, so a set holds at most that one tag.
//!
//! ## Why this lives here
//!
//! `protocol-asset` is below `protocol-core` in the dependency order and its
//! operations need `extensions_type`; the module therefore lives here as the
//! single definition, and [`crate::core::base`] re-exports it as the canonical
//! `base.hpp` path. There is no duplicate definition.
//!
//! ## Wire format
//!
//! [`Extension::pack`] keeps the C++ depth check and field order, and unknown
//! field indices are rejected after the count, exactly like the C++
//! `count_left` assertion. [`Extensions`] packs a `flat_set` as a vector:
//! length, then each element (the static-variant tag; `void_t` has no body).

use std::collections::BTreeSet;
use std::io::{Read, Write};

use fc_base::variant::{
    FromVariant, ToVariant, Variant, VariantError, VariantType, check_max_depth,
};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;

/// Implement `Pack`, `Unpack`, `ToVariant` and `FromVariant` for a struct the
/// way `FC_REFLECT` plus the C++ serialization templates do: fields in the
/// order given, which is the wire order, and a variant object with the same
/// field names.
///
/// The type must implement `Default`, and every listed field must implement
/// the four traits.
#[macro_export]
macro_rules! impl_reflected {
    ($ty:ty { $($field:ident),* $(,)? }) => {
        impl ::fc_io::raw_fwd::Pack for $ty {
            #[allow(unused_variables)]
            fn pack<W: ::std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> ::core::result::Result<(), ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                $(
                    ::fc_io::raw_fwd::Pack::pack(&self.$field, stream, child)?;
                )*
                ::core::result::Result::Ok(())
            }
        }

        impl ::fc_io::raw_fwd::Unpack for $ty {
            #[allow(unused_variables)]
            fn unpack<R: ::std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> ::core::result::Result<Self, ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                ::core::result::Result::Ok(Self {
                    $(
                        $field: ::fc_io::raw_fwd::Unpack::unpack(stream, child)?,
                    )*
                })
            }
        }

        impl ::fc_base::variant::ToVariant for $ty {
            #[allow(unused_variables)]
            fn to_variant(
                &self,
                max_depth: u32,
            ) -> ::core::result::Result<
                ::fc_base::variant::Variant,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                #[allow(unused_mut)]
                let mut object = ::fc_base::variant_object::MutableVariantObject::new();
                $(
                    object.push(
                        stringify!($field),
                        ::fc_base::variant::ToVariant::to_variant(&self.$field, max_depth - 1)?,
                    );
                )*
                ::core::result::Result::Ok(::fc_base::variant::Variant::Object(
                    object.into_object(),
                ))
            }
        }

        impl ::fc_base::variant::FromVariant for $ty {
            #[allow(unused_variables)]
            fn from_variant(
                value: &::fc_base::variant::Variant,
                max_depth: u32,
            ) -> ::core::result::Result<
                Self,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                #[allow(unused_variables)]
                let object = ::fc_base::variant::Variant::get_object(value)?;
                #[allow(unused_mut)]
                let mut result = <Self as ::core::default::Default>::default();
                $(
                    if let ::core::option::Option::Some(item) =
                        object.get(stringify!($field))
                    {
                        result.$field = ::fc_base::variant::FromVariant::from_variant(
                            item,
                            max_depth - 1,
                        )?;
                    }
                )*
                ::core::result::Result::Ok(result)
            }
        }
    };
}

/// A struct with optional, reflected members, the `T` of `extension<T>`.
pub trait ExtensionValue: Default {
    /// The reflected member names, in declaration order (the field index is
    /// the position in this list).
    const FIELD_NAMES: &'static [&'static str];

    /// Whether the member at `index` is set.
    fn field_is_valid(&self, index: usize) -> bool;

    /// Pack the member at `index`, preceded by its field index, if it is set.
    fn field_pack<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError>;

    /// Unpack the member at `index`.
    fn field_unpack<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError>;

    /// The member at `index` as a variant, or `None` when it is not set.
    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError>;

    /// Set the member at `index` from a variant.
    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError>;
}

/// `graphene::protocol::extension<T>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extension<T: ExtensionValue> {
    /// The wrapped value.
    pub value: T,
}

impl<T: ExtensionValue> Extension<T> {
    /// An extension with every member unset.
    pub fn new() -> Self {
        Extension {
            value: T::default(),
        }
    }

    /// An extension holding `value`.
    pub fn with_value(value: T) -> Self {
        Extension { value }
    }
}

impl<T: ExtensionValue> Pack for Extension<T> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        let count = (0..T::FIELD_NAMES.len())
            .filter(|index| self.value.field_is_valid(*index))
            .count();
        UnsignedInt(count as u64).pack(stream, child)?;
        for index in 0..T::FIELD_NAMES.len() {
            self.value.field_pack(index, stream, child)?;
        }
        Ok(())
    }
}

impl<T: ExtensionValue> Unpack for Extension<T> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let count = UnsignedInt::unpack(stream, child)?.0;
        let mut value = T::default();
        for _ in 0..count {
            let which = UnsignedInt::unpack(stream, child)?.0;
            if which >= T::FIELD_NAMES.len() as u64 {
                // The C++ leaves `count_left` and throws after the visit.
                return Err(PackError::UnknownWhich(which));
            }
            value.field_unpack(which as usize, stream, child)?;
        }
        Ok(Extension { value })
    }
}

impl<T: ExtensionValue> ToVariant for Extension<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        for index in 0..T::FIELD_NAMES.len() {
            if !self.value.field_is_valid(index) {
                continue;
            }
            if let Some(value) = self.value.field_to_variant(index, max_depth - 1)? {
                object.push(T::FIELD_NAMES[index], value);
            }
        }
        Ok(Variant::Object(object.into_object()))
    }
}

impl<T: ExtensionValue> FromVariant for Extension<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        // The C++ accepts null and the empty array as "no extensions".
        if value.is_null() {
            return Ok(Extension::new());
        }
        if let Variant::Array(items) = value {
            if items.is_empty() {
                return Ok(Extension::new());
            }
        }
        let object = value.get_object()?;
        let mut result = T::default();
        let mut count_left = object.size();
        for entry in object.iter() {
            let key = entry.key();
            let item = entry.value();
            let index = T::FIELD_NAMES.iter().position(|name| *name == key).ok_or(
                VariantError::BadCast {
                    from: VariantType::Object,
                    to: "extension",
                },
            )?;
            result.field_from_variant(index, item, max_depth - 1)?;
            count_left -= 1;
        }
        if count_left != 0 {
            return Err(VariantError::BadCast {
                from: VariantType::Object,
                to: "extension",
            });
        }
        Ok(Extension { value: result })
    }
}

/// One alternative of `future_extensions`, the `static_variant<void_t>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum FutureExtension {
    /// `void_t`.
    #[default]
    Void,
}

impl FutureExtension {
    /// `which()`: the alternative's index.
    pub fn which(self) -> u64 {
        0
    }

    /// The number of alternatives, `future_extensions::count()`.
    pub fn count() -> usize {
        1
    }
}

/// `graphene::protocol::extensions_type`: `flat_set<future_extensions>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Extensions(pub BTreeSet<FutureExtension>);

impl Extensions {
    /// An empty set.
    pub fn new() -> Self {
        Extensions(BTreeSet::new())
    }

    /// Whether the set is empty, which is the usual value.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Pack for Extensions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.0.len() as u64).pack(stream, child)?;
        for item in &self.0 {
            UnsignedInt(item.which()).pack(stream, child)?;
            // void_t has no body.
        }
        Ok(())
    }
}

impl Unpack for Extensions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut set = BTreeSet::new();
        for _ in 0..size {
            let which = UnsignedInt::unpack(stream, child)?.0;
            match which {
                0 => set.insert(FutureExtension::Void),
                other => return Err(PackError::UnknownWhich(other)),
            };
        }
        Ok(Extensions(set))
    }
}

impl ToVariant for Extensions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut items = Vec::with_capacity(self.0.len());
        for item in &self.0 {
            // `static_variant::to_variant` is `[which, value]`, and `void_t`
            // reflects to an empty object.
            let body = fc_base::variant_object::VariantObject::new();
            items.push(Variant::Array(vec![
                // `static_variant::to_variant` stores `which()`, an int64_t.
                Variant::Int64(item.which() as i64),
                Variant::Object(body),
            ]));
        }
        Ok(Variant::Array(items))
    }
}

impl FromVariant for Extensions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let array = value.get_array()?;
        let mut set = BTreeSet::new();
        for item in array {
            let pair = item.get_array()?;
            if pair.len() < 2 {
                continue;
            }
            let which = pair[0].as_uint64()?;
            match which {
                0 => set.insert(FutureExtension::Void),
                other => {
                    return Err(VariantError::IndexOutOfBounds {
                        index: other as usize,
                        len: FutureExtension::count(),
                    });
                }
            };
        }
        Ok(Extensions(set))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    /// A test extension with two optional members.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct Sample {
        first: Option<u16>,
        second: Option<u8>,
    }

    impl ExtensionValue for Sample {
        const FIELD_NAMES: &'static [&'static str] = &["first", "second"];

        fn field_is_valid(&self, index: usize) -> bool {
            match index {
                0 => self.first.is_some(),
                1 => self.second.is_some(),
                _ => false,
            }
        }

        fn field_pack<W: Write + ?Sized>(
            &self,
            index: usize,
            stream: &mut W,
            depth: u32,
        ) -> Result<(), PackError> {
            match index {
                0 => {
                    if let Some(value) = self.first {
                        UnsignedInt(0).pack(stream, depth)?;
                        value.pack(stream, depth)?;
                    }
                }
                1 => {
                    if let Some(value) = self.second {
                        UnsignedInt(1).pack(stream, depth)?;
                        value.pack(stream, depth)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }

        fn field_unpack<R: Read + ?Sized>(
            &mut self,
            index: usize,
            stream: &mut R,
            depth: u32,
        ) -> Result<(), PackError> {
            match index {
                0 => self.first = Some(u16::unpack(stream, depth)?),
                1 => self.second = Some(u8::unpack(stream, depth)?),
                _ => {}
            }
            Ok(())
        }

        fn field_to_variant(
            &self,
            index: usize,
            max_depth: u32,
        ) -> Result<Option<Variant>, VariantError> {
            match index {
                0 => self.first.to_variant(max_depth).map(Some),
                1 => self.second.to_variant(max_depth).map(Some),
                _ => Ok(None),
            }
        }

        fn field_from_variant(
            &mut self,
            index: usize,
            value: &Variant,
            max_depth: u32,
        ) -> Result<(), VariantError> {
            match index {
                0 => self.first = Some(u16::from_variant(value, max_depth)?),
                1 => self.second = Some(u8::from_variant(value, max_depth)?),
                _ => {}
            }
            Ok(())
        }
    }

    #[test]
    fn empty_extension_is_one_zero_byte() {
        let value: Extension<Sample> = Extension::new();
        assert_eq!(pack(&value).unwrap(), vec![0]);
        assert_eq!(unpack::<Extension<Sample>>(&[0]).unwrap(), value);
    }

    #[test]
    fn set_members_pack_with_their_index() {
        let value = Extension::with_value(Sample {
            first: Some(0x0201),
            second: Some(3),
        });
        assert_eq!(pack(&value).unwrap(), vec![2, 0, 0x01, 0x02, 1, 3]);
        assert_eq!(
            unpack::<Extension<Sample>>(&[2, 0, 1, 2, 1, 3]).unwrap(),
            value
        );
    }

    #[test]
    fn unknown_field_index_is_rejected() {
        assert!(matches!(
            unpack::<Extension<Sample>>(&[1, 5, 0]),
            Err(PackError::UnknownWhich(5))
        ));
    }

    #[test]
    fn variant_is_an_object_of_set_members() {
        use fc_base::variant::to_variant;
        let value = Extension::with_value(Sample {
            first: Some(7),
            second: None,
        });
        let variant = to_variant(&value, 200).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 1);
        assert_eq!(object.index("first").unwrap().as_int64().unwrap(), 7);
        assert_eq!(
            Extension::<Sample>::from_variant(&variant, 200).unwrap(),
            value
        );
        assert_eq!(
            Extension::<Sample>::from_variant(&Variant::Null, 200).unwrap(),
            Extension::new()
        );
        assert_eq!(
            Extension::<Sample>::from_variant(&Variant::Array(Vec::new()), 200).unwrap(),
            Extension::new()
        );
        let unknown = Variant::Object(fc_base::variant_object::VariantObject::with(
            "zzz",
            Variant::Int64(1),
        ));
        assert!(Extension::<Sample>::from_variant(&unknown, 200).is_err());
    }

    #[test]
    fn extensions_type_round_trips() {
        let empty = Extensions::new();
        assert_eq!(pack(&empty).unwrap(), vec![0]);
        assert_eq!(unpack::<Extensions>(&[0]).unwrap(), empty);

        let mut set = BTreeSet::new();
        set.insert(FutureExtension::Void);
        let one = Extensions(set);
        assert_eq!(pack(&one).unwrap(), vec![1, 0]);
        assert_eq!(unpack::<Extensions>(&[1, 0]).unwrap(), one);
        assert!(matches!(
            unpack::<Extensions>(&[1, 1]),
            Err(PackError::UnknownWhich(1))
        ));

        use fc_base::variant::to_variant;
        let variant = to_variant(&one, 200).unwrap();
        assert!(variant.identical(&Variant::Array(vec![Variant::Array(vec![
            Variant::Int64(0),
            Variant::Object(fc_base::variant_object::VariantObject::new()),
        ])])));
        assert_eq!(Extensions::from_variant(&variant, 200).unwrap(), one);
    }
}
