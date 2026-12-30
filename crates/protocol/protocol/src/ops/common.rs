//! Helpers shared by the operation modules.
//!
//! The C++ operations all inherit `base_operation` (`operations.cpp`) and are
//! declared with `FC_REFLECT` plus an external-serialization macro. This
//! module ports the pieces of that machinery that the payloads need:
//!
//! - [`assert_with`] for `FC_ASSERT`.
//! - [`calculate_data_fee`] for `base_operation::calculate_data_fee`.
//! - [`CharVector`] for `std::vector<char>` (a hex string in JSON).
//! - [`impl_hash_type!`] for the fixed-size fc hash values.
//! - [`impl_op_codec!`], the manual equivalent of `FC_REFLECT` (no procedural
//!   macros): field order is the wire order, and the JSON object uses the
//!   same field names.
//! - [`impl_static_variant!`] for `fc::static_variant`.
//! - [`extension_value!`] for the `T` of `graphene::protocol::extension<T>`.
//!
//! `base_operation` itself belongs to `protocol-core`; this crate needs only
//! the data-fee helper, which is taken from `protocol-auth`'s `compat` module
//! until `protocol-core` ports it.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::VariantError;
use fc_io::raw::Bytes;
use fc_io::raw_fwd::Error as PackError;

pub use crate::asset::asset::{Asset, ShareType};
pub use crate::asset::ext::{Extension, ExtensionValue, Extensions};
pub use crate::auth::compat::{FlatSet, PublicKey, TimePointSec, calculate_data_fee};

/// `FC_ASSERT(condition, message)`: an assert exception when it fails.
pub fn assert_with(condition: bool, message: impl Into<String>) -> Result<(), Exception> {
    if condition {
        Ok(())
    } else {
        Err(assert_exception(message))
    }
}

/// The `fc::assert_exception` that an `FC_ASSERT` throws.
pub fn assert_exception(message: impl Into<String>) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// The exception a serialization failure raises.
pub fn pack_error(error: fc_io::raw_fwd::Error) -> Exception {
    Exception::from_error(&error)
}

/// `fc::raw::pack_size(value)` as the byte count that a data fee uses.
pub fn pack_size_of<T: fc_io::raw_fwd::Pack + ?Sized>(value: &T) -> Result<u64, Exception> {
    fc_io::raw::pack_size(value)
        .map(|size| size as u64)
        .map_err(pack_error)
}

/// `safe<T>` arithmetic failure as the `fc::overflow_exception` it raises.
pub fn safe_error(error: fc_base::safe::SafeError) -> Exception {
    error.to_exception()
}

/// The authority hooks of `base_operation`, as used by
/// `operation_get_required_authorities` in `operations.cpp`.
///
/// The generic rule is that the fee payer must authorize actively. An
/// operation overrides a method when it needs more (custom operations add
/// their required auths, balance claims add a one-of key authority).
pub trait OperationAuth {
    /// Every operation's `fee_payer()`.
    fn fee_payer(&self) -> crate::types::ids::AccountId;

    /// The active authorities, fee payer included.
    fn get_required_active_authorities(
        &self,
        active: &mut FlatSet<crate::types::ids::AccountId>,
    ) {
        active.insert(self.fee_payer());
    }

    /// The owner authorities; none by default.
    fn get_required_owner_authorities(
        &self,
        _owner: &mut FlatSet<crate::types::ids::AccountId>,
    ) {
    }

    /// Extra authorities; none by default.
    fn get_required_authorities(&self, _other: &mut Vec<crate::auth::authority::Authority>) {}

    /// `operation_get_required_authorities`: the fee payer is always active,
    /// then the operation's own authorities. The ignore flag only affects
    /// custom operations, which override this.
    fn collect_required_authorities(
        &self,
        active: &mut FlatSet<crate::types::ids::AccountId>,
        owner: &mut FlatSet<crate::types::ids::AccountId>,
        other: &mut Vec<crate::auth::authority::Authority>,
        _ignore_custom_operation_required_auths: bool,
    ) {
        active.insert(self.fee_payer());
        self.get_required_active_authorities(active);
        self.get_required_owner_authorities(owner);
        self.get_required_authorities(other);
    }
}

/// Implement [`OperationAuth`] with the default behaviour for operations that
/// already have an inherent `fee_payer()`.
#[macro_export]
macro_rules! impl_operation_auth {
    ($($ty:ty),* $(,)?) => {
        $(
            impl $crate::ops::common::OperationAuth for $ty {
                fn fee_payer(&self) -> crate::types::ids::AccountId {
                    <$ty>::fee_payer(self)
                }
            }
        )*
    };
}

/// `fc::to_hex`: lowercase hexadecimal.
///
/// `fc-crypto` has the port, but it is not a dependency of this crate, so the
/// two short functions that the variant conversions need live here.
pub fn to_hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &byte in data {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// One hexadecimal digit.
fn from_hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `fc::from_hex`: decode as much of `text` as fits in `out`.
///
/// A trailing half byte is written with its low nibble zero, like the C++.
/// Returns the number of bytes written, or `None` for an invalid digit.
pub fn from_hex(text: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut written = 0;
    let mut index = 0;
    while index < text.len() && written < out.len() {
        let mut byte = from_hex_digit(text[index])? << 4;
        index += 1;
        if index < text.len() {
            byte |= from_hex_digit(text[index])?;
            index += 1;
        }
        out[written] = byte;
        written += 1;
    }
    Some(written)
}

/// `std::vector<char>`: the byte vector that fc writes as a hex string.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CharVector(pub Vec<u8>);

impl CharVector {
    pub fn new() -> Self {
        CharVector(Vec::new())
    }

    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        CharVector(bytes.into())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for CharVector {
    fn from(value: Vec<u8>) -> Self {
        CharVector(value)
    }
}

impl From<Bytes> for CharVector {
    fn from(value: Bytes) -> Self {
        CharVector(value.0)
    }
}

impl From<CharVector> for Vec<u8> {
    fn from(value: CharVector) -> Self {
        value.0
    }
}

impl fc_io::raw_fwd::Pack for CharVector {
    fn pack<W: Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        fc_io::raw_fwd::Pack::pack(&Bytes(self.0.clone()), stream, depth)
    }
}

impl fc_io::raw_fwd::Unpack for CharVector {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(CharVector(Bytes::unpack(stream, depth)?.0))
    }
}

impl fc_base::variant::ToVariant for CharVector {
    fn to_variant(&self, _max_depth: u32) -> Result<fc_base::variant::Variant, VariantError> {
        Ok(fc_base::variant::Variant::String(to_hex(&self.0)))
    }
}

impl fc_base::variant::FromVariant for CharVector {
    fn from_variant(
        value: &fc_base::variant::Variant,
        _max_depth: u32,
    ) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        // `from_variant(vector<char>)`: the length is the text length over
        // two, and a trailing half byte is ignored.
        let mut bytes = vec![0u8; text.len() / 2];
        if !bytes.is_empty() {
            let written = from_hex(text.as_bytes(), &mut bytes).ok_or(VariantError::BadCast {
                from: fc_base::variant::VariantType::String,
                to: "vector<char>",
            })?;
            if written != bytes.len() {
                return Err(VariantError::BadCast {
                    from: fc_base::variant::VariantType::String,
                    to: "vector<char>",
                });
            }
        }
        Ok(CharVector(bytes))
    }
}

/// Define a fixed-size hash value (an fc crypto hash) with its fc wire format
/// (the raw bytes) and its variant form (a hex string).
///
/// `from_variant` follows the fc conversion: decode as much hex as fits, then
/// zero-fill the rest; bytes beyond the size are dropped.
#[macro_export]
macro_rules! impl_hash_type {
    ($name:ident, $size:expr) => {
        #[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub [u8; $size]);

        impl $name {
            pub const SIZE: usize = $size;

            pub fn new(bytes: [u8; $size]) -> Self {
                $name(bytes)
            }

            pub fn data(&self) -> &[u8; $size] {
                &self.0
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "Hash({})", $crate::ops::common::to_hex(&self.0))
            }
        }

        impl ::fc_io::raw_fwd::Pack for $name {
            fn pack<W: std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), ::fc_io::raw_fwd::Error> {
                ::fc_io::raw_fwd::Pack::pack(&self.0, stream, depth)
            }
        }

        impl ::fc_io::raw_fwd::Unpack for $name {
            fn unpack<R: std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, ::fc_io::raw_fwd::Error> {
                Ok($name(::fc_io::raw_fwd::Unpack::unpack(stream, depth)?))
            }
        }

        impl ::fc_base::variant::ToVariant for $name {
            fn to_variant(
                &self,
                _max_depth: u32,
            ) -> std::result::Result<
                ::fc_base::variant::Variant,
                ::fc_base::variant::VariantError,
            > {
                std::result::Result::Ok(::fc_base::variant::Variant::String(
                    $crate::ops::common::to_hex(&self.0),
                ))
            }
        }

        impl ::fc_base::variant::FromVariant for $name {
            fn from_variant(
                value: &::fc_base::variant::Variant,
                _max_depth: u32,
            ) -> std::result::Result<
                Self,
                ::fc_base::variant::VariantError,
            > {
                let text = ::fc_base::variant::Variant::as_string(value)?;
                // fc decodes the whole hex string into a vector first, then
                // copies as much as fits and zero-fills the rest.
                let mut decoded = vec![0u8; text.len() / 2];
                if !decoded.is_empty() {
                    $crate::ops::common::from_hex(text.as_bytes(), &mut decoded).ok_or(
                        ::fc_base::variant::VariantError::BadCast {
                            from: ::fc_base::variant::VariantType::String,
                            to: stringify!($name),
                        },
                    )?;
                }
                let mut bytes = [0u8; $size];
                let copied = std::cmp::min($size, decoded.len());
                bytes[..copied].copy_from_slice(&decoded[..copied]);
                std::result::Result::Ok($name(bytes))
            }
        }
    };
}

/// Define `Pack`, `Unpack`, `ToVariant` and `FromVariant` for a struct, in the
/// field order given (the `FC_REFLECT` order, which is the wire order).
///
/// Each field may carry a codec kind:
///
/// - no kind: the field implements the four traits itself;
/// - `share`: an `fc::safe<int64_t>` (`share_type`);
/// - `varuint`: an `fc::unsigned_int`;
/// - `opt_share`: an `optional<share_type>`;
/// - `shared`: a `std::shared_ptr<T>` (`Option<T>` here).
///
/// The type must implement `Default`; `FromVariant` assigns only the members
/// that are present, like the fc reflection visitor.
#[macro_export]
macro_rules! impl_op_codec {
    ($ty:ty { $($field:ident $(: $kind:ident)?),* $(,)? }) => {
        impl ::fc_io::raw_fwd::Pack for $ty {
            #[allow(unused_variables)]
            fn pack<W: std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                $(
                    $crate::impl_op_codec!(@pack self.$field, stream, child $(, $kind)?);
                )*
                std::result::Result::Ok(())
            }
        }

        impl ::fc_io::raw_fwd::Unpack for $ty {
            #[allow(unused_variables)]
            fn unpack<R: std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                std::result::Result::Ok(Self {
                    $(
                        $field: $crate::impl_op_codec!(@unpack stream, child $(, $kind)?),
                    )*
                    ..<Self as std::default::Default>::default()
                })
            }
        }

        impl ::fc_base::variant::ToVariant for $ty {
            #[allow(unused_variables)]
            fn to_variant(
                &self,
                max_depth: u32,
            ) -> std::result::Result<
                ::fc_base::variant::Variant,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                let depth = max_depth - 1;
                #[allow(unused_mut)]
                let mut object = ::fc_base::variant_object::MutableVariantObject::new();
                $(
                    object.push(
                        stringify!($field),
                        $crate::impl_op_codec!(@variant self.$field, depth $(, $kind)?),
                    );
                )*
                std::result::Result::Ok(::fc_base::variant::Variant::Object(
                    object.into_object(),
                ))
            }
        }

        impl ::fc_base::variant::FromVariant for $ty {
            #[allow(unused_variables)]
            fn from_variant(
                value: &::fc_base::variant::Variant,
                max_depth: u32,
            ) -> std::result::Result<
                Self,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                let depth = max_depth - 1;
                let object = ::fc_base::variant::Variant::get_object(value)?;
                #[allow(unused_mut)]
                let mut result = <Self as std::default::Default>::default();
                $(
                    if let std::option::Option::Some(item) = object.get(stringify!($field)) {
                        result.$field =
                            $crate::impl_op_codec!(@from_variant item, depth $(, $kind)?);
                    }
                )*
                std::result::Result::Ok(result)
            }
        }
    };

    (@pack $field:expr, $stream:expr, $depth:expr) => {
        ::fc_io::raw_fwd::Pack::pack(&$field, $stream, $depth)?
    };
    (@pack $field:expr, $stream:expr, $depth:expr, share) => {
        ::fc_io::raw_fwd::Pack::pack(&$field.get(), $stream, $depth)?
    };
    (@pack $field:expr, $stream:expr, $depth:expr, varuint) => {
        ::fc_io::raw_fwd::Pack::pack(&$field, $stream, $depth)?
    };
    (@pack $field:expr, $stream:expr, $depth:expr, opt_share) => {
        match &$field {
            std::option::Option::Some(value) => {
                ::fc_io::raw_fwd::Pack::pack(&true, $stream, $depth)?;
                ::fc_io::raw_fwd::Pack::pack(&value.get(), $stream, $depth)?;
            }
            std::option::Option::None => {
                ::fc_io::raw_fwd::Pack::pack(&false, $stream, $depth)?;
            }
        }
    };
    (@pack $field:expr, $stream:expr, $depth:expr, shared) => {
        match &$field {
            std::option::Option::Some(value) => {
                ::fc_io::raw_fwd::Pack::pack(value, $stream, $depth)?;
            }
            // The C++ dereferences the pointer without checking it.
            std::option::Option::None => {
                return std::result::Result::Err(::fc_io::raw_fwd::Error::MaxDepth);
            }
        }
    };

    (@unpack $stream:expr, $depth:expr) => {
        ::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?
    };
    (@unpack $stream:expr, $depth:expr, share) => {
        ::fc_base::safe::Safe::new(::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?)
    };
    (@unpack $stream:expr, $depth:expr, varuint) => {
        ::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?
    };
    (@unpack $stream:expr, $depth:expr, opt_share) => {
        {
            let present: bool = ::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?;
            if present {
                std::option::Option::Some(::fc_base::safe::Safe::new(
                    ::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?,
                ))
            } else {
                std::option::Option::None
            }
        }
    };
    (@unpack $stream:expr, $depth:expr, shared) => {
        std::option::Option::Some(::fc_io::raw_fwd::Unpack::unpack($stream, $depth)?)
    };

    (@variant $field:expr, $depth:expr) => {
        ::fc_base::variant::ToVariant::to_variant(&$field, $depth)?
    };
    (@variant $field:expr, $depth:expr, share) => {
        ::fc_base::variant::ToVariant::to_variant(&$field.get(), $depth)?
    };
    (@variant $field:expr, $depth:expr, varuint) => {
        ::fc_base::variant::Variant::Uint64($field.0)
    };
    (@variant $field:expr, $depth:expr, opt_share) => {
        match &$field {
            std::option::Option::Some(value) => {
                ::fc_base::variant::check_max_depth($depth)?;
                ::fc_base::variant::Variant::Int64(value.get())
            }
            std::option::Option::None => ::fc_base::variant::Variant::Null,
        }
    };
    (@variant $field:expr, $depth:expr, shared) => {
        match &$field {
            std::option::Option::Some(value) => {
                ::fc_base::variant::check_max_depth($depth)?;
                ::fc_base::variant::ToVariant::to_variant(value, $depth - 1)?
            }
            std::option::Option::None => ::fc_base::variant::Variant::Null,
        }
    };

    (@from_variant $value:expr, $depth:expr) => {
        ::fc_base::variant::FromVariant::from_variant($value, $depth)?
    };
    (@from_variant $value:expr, $depth:expr, share) => {
        ::fc_base::safe::Safe::new(::fc_base::variant::Variant::as_int64($value)?)
    };
    (@from_variant $value:expr, $depth:expr, varuint) => {
        ::fc_io::varint::UnsignedInt(::fc_base::variant::Variant::as_uint64($value)?)
    };
    (@from_variant $value:expr, $depth:expr, opt_share) => {
        if ::fc_base::variant::Variant::is_null($value) {
            std::option::Option::None
        } else {
            ::fc_base::variant::check_max_depth($depth)?;
            std::option::Option::Some(::fc_base::safe::Safe::new(
                ::fc_base::variant::Variant::as_int64($value)?,
            ))
        }
    };
    (@from_variant $value:expr, $depth:expr, shared) => {
        if ::fc_base::variant::Variant::is_null($value) {
            std::option::Option::None
        } else {
            ::fc_base::variant::check_max_depth($depth)?;
            std::option::Option::Some(
                ::fc_base::variant::FromVariant::from_variant($value, $depth - 1)?,
            )
        }
    };
}

/// Define an `fc::static_variant`: an enum with one payload per alternative,
/// its tag order, and the four serialization traits.
///
/// `$default` is the alternative that a default value uses (the C++ default
/// constructor picks the first one).
#[macro_export]
macro_rules! impl_static_variant {
    ($name:ident, $default:ident { $($variant:ident => $tag:expr => $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum $name {
            $($variant($ty)),*
        }

        impl std::default::Default for $name {
            fn default() -> Self {
                $name::$default(std::default::Default::default())
            }
        }

        impl $name {
            /// `which()`: the alternative's index.
            pub fn which(&self) -> u64 {
                match self {
                    $($name::$variant(_) => $tag,)*
                }
            }

            /// `static_variant::count()`.
            pub fn count() -> usize {
                [$(stringify!($variant)),*].len()
            }
        }

        impl ::fc_io::raw_fwd::Pack for $name {
            fn pack<W: std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                ::fc_io::raw_fwd::Pack::pack(
                    &::fc_io::varint::UnsignedInt(self.which()),
                    stream,
                    child,
                )?;
                match self {
                    $($name::$variant(value) => {
                        ::fc_io::raw_fwd::Pack::pack(value, stream, child)
                    })*
                }
            }
        }

        impl ::fc_io::raw_fwd::Unpack for $name {
            fn unpack<R: std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, ::fc_io::raw_fwd::Error> {
                let child = ::fc_io::raw_fwd::check_depth(depth)?;
                let which = ::fc_io::varint::UnsignedInt::unpack(stream, child)?.0;
                match which {
                    $($tag => std::result::Result::Ok($name::$variant(
                        ::fc_io::raw_fwd::Unpack::unpack(stream, child)?,
                    )),)*
                    other => std::result::Result::Err(
                        ::fc_io::raw_fwd::Error::UnknownWhich(other),
                    ),
                }
            }
        }

        impl ::fc_base::variant::ToVariant for $name {
            fn to_variant(
                &self,
                max_depth: u32,
            ) -> std::result::Result<
                ::fc_base::variant::Variant,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                let body = match self {
                    $($name::$variant(value) => {
                        ::fc_base::variant::ToVariant::to_variant(value, max_depth - 1)?
                    })*
                };
                std::result::Result::Ok(::fc_base::variant::Variant::Array(vec![
                    ::fc_base::variant::Variant::Int64(self.which() as i64),
                    body,
                ]))
            }
        }

        impl ::fc_base::variant::FromVariant for $name {
            fn from_variant(
                value: &::fc_base::variant::Variant,
                max_depth: u32,
            ) -> std::result::Result<
                Self,
                ::fc_base::variant::VariantError,
            > {
                ::fc_base::variant::check_max_depth(max_depth)?;
                let array = ::fc_base::variant::Variant::get_array(value)?;
                if array.len() < 2 {
                    return std::result::Result::Ok(std::default::Default::default());
                }
                let which = ::fc_base::variant::Variant::as_uint64(&array[0])?;
                match which {
                    $($tag => std::result::Result::Ok($name::$variant(
                        ::fc_base::variant::FromVariant::from_variant(&array[1], max_depth - 1)?,
                    )),)*
                    other => std::result::Result::Err(
                        ::fc_base::variant::VariantError::IndexOutOfBounds {
                            index: other as usize,
                            len: <$name>::count(),
                        },
                    ),
                }
            }
        }
    };
}

/// Define `ExtensionValue` for a struct whose members are all `Option<T>`.
///
/// This mirrors the `extension_value!` macro of `protocol-asset`, which is
/// private to that crate.
#[macro_export]
macro_rules! extension_value {
    ($ty:ty, $($index:expr => $field:ident),* $(,)?) => {
        impl crate::asset::ext::ExtensionValue for $ty {
            const FIELD_NAMES: &'static [&'static str] = &[$(stringify!($field)),*];

            fn field_is_valid(&self, index: usize) -> bool {
                match index {
                    $($index => self.$field.is_some(),)*
                    _ => false,
                }
            }

            fn field_pack<W: std::io::Write + ?Sized>(
                &self,
                index: usize,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), ::fc_io::raw_fwd::Error> {
                match index {
                    $($index => {
                        if let std::option::Option::Some(value) = &self.$field {
                            ::fc_io::raw_fwd::Pack::pack(
                                &::fc_io::varint::UnsignedInt($index as u64),
                                stream,
                                depth,
                            )?;
                            ::fc_io::raw_fwd::Pack::pack(value, stream, depth)?;
                        }
                    })*
                    _ => {}
                }
                std::result::Result::Ok(())
            }

            fn field_unpack<R: std::io::Read + ?Sized>(
                &mut self,
                index: usize,
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<(), ::fc_io::raw_fwd::Error> {
                match index {
                    $($index => {
                        self.$field = std::option::Option::Some(
                            ::fc_io::raw_fwd::Unpack::unpack(stream, depth)?,
                        );
                    })*
                    _ => {}
                }
                std::result::Result::Ok(())
            }

            fn field_to_variant(
                &self,
                index: usize,
                max_depth: u32,
            ) -> std::result::Result<
                std::option::Option<::fc_base::variant::Variant>,
                ::fc_base::variant::VariantError,
            > {
                match index {
                    $($index => ::fc_base::variant::ToVariant::to_variant(
                        &self.$field,
                        max_depth,
                    ).map(std::option::Option::Some),)*
                    _ => std::result::Result::Ok(std::option::Option::None),
                }
            }

            fn field_from_variant(
                &mut self,
                index: usize,
                value: &::fc_base::variant::Variant,
                max_depth: u32,
            ) -> std::result::Result<(), ::fc_base::variant::VariantError> {
                match index {
                    $($index => {
                        self.$field = std::option::Option::Some(
                            ::fc_base::variant::FromVariant::from_variant(value, max_depth)?,
                        );
                    })*
                    _ => {}
                }
                std::result::Result::Ok(())
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::{FromVariant, ToVariant, Variant};
    use fc_io::raw::{pack, unpack};

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct Sample {
        first: u16,
        second: Asset,
        third: Option<u8>,
    }

    impl_op_codec!(Sample {
        first,
        second,
        third,
    });

    #[test]
    fn codec_round_trips_and_matches_the_field_order() {
        let value = Sample {
            first: 0x0201,
            second: Asset::new(5, crate::types::ids::AssetId::new(3).unwrap()),
            third: Some(9),
        };
        let bytes = pack(&value).unwrap();
        let mut expected = vec![0x01, 0x02];
        expected.extend_from_slice(&5i64.to_le_bytes());
        expected.push(3);
        expected.push(1);
        expected.push(9);
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<Sample>(&bytes).unwrap(), value);

        let variant = value.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 3);
        assert_eq!(Sample::from_variant(&variant, 20).unwrap(), value);

        // Missing members keep their defaults.
        let empty = Variant::Object(fc_base::variant_object::VariantObject::new());
        assert_eq!(Sample::from_variant(&empty, 20).unwrap(), Sample::default());
    }

    #[test]
    fn char_vector_is_hex_in_json() {
        let value = CharVector(vec![0x00, 0xab, 0xff]);
        assert_eq!(value.to_variant(1).unwrap().as_string().unwrap(), "00abff");
        assert_eq!(
            CharVector::from_variant(&Variant::String("00abff".to_string()), 1).unwrap(),
            value
        );
        // A trailing half byte is ignored, and the length is text length / 2.
        assert_eq!(
            CharVector::from_variant(&Variant::String("abc".to_string()), 1).unwrap(),
            CharVector(vec![0xab])
        );
        assert_eq!(pack(&value).unwrap(), vec![3, 0x00, 0xab, 0xff]);
    }
}
