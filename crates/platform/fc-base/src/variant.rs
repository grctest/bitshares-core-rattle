//! Port of `libraries/fc/include/fc/variant.hpp` and
//! `libraries/fc/src/variant.cpp`.
//!
//! `fc::variant` is the dynamically typed value that the rest of fc uses for
//! reflection, JSON and configuration. The C++ class stores one of nine kinds
//! in a hand-managed union; here it is a Rust enum:
//!
//! | C++ `type_id` | [`Variant`] |
//! |---|---|
//! | `null_type` (0) | `Null` |
//! | `int64_type` (1) | `Int64(i64)` |
//! | `uint64_type` (2) | `Uint64(u64)` |
//! | `double_type` (3) | `Double(f64)` |
//! | `bool_type` (4) | `Bool(bool)` |
//! | `string_type` (5) | `String(String)` |
//! | `array_type` (6) | `Array(Vec<Variant>)` |
//! | `object_type` (7) | `Object(VariantObject)` |
//! | `blob_type` (8) | `Blob(Blob)` |
//!
//! `fc::blob` is a `std::vector<char>` in C++; [`Blob`] holds `Vec<u8>`,
//! because Rust's `u8` is the natural byte type and `char` is not a byte.
//!
//! ## Errors
//!
//! The C++ throws `fc::bad_cast_exception`, `fc::key_not_found_exception`,
//! `fc::parse_error_exception`, `fc::assert_exception` and
//! `fc::invalid_arg_exception`. They all become [`VariantError`], whose cases
//! stay distinguishable (and which wraps [`ParseError`] for the string
//! parsers). `as_*` and `get_*` return `Result`; the JSON writer returns
//! `Result` too.
//!
//! ## Deliberate differences
//!
//! - The C++ overload set is replaced by [`From`] implementations for the
//!   constructors and by the depth-aware [`ToVariant`]/[`FromVariant`] traits
//!   for the templated conversions. `max_depth` is checked exactly where the
//!   C++ templates check it.
//! - The C++ `operator==`, `!=`, `<`, `>` and `<=` can throw inside a boolean
//!   operator. [`Variant::try_eq`], [`Variant::try_ne`],
//!   [`Variant::less_than`], [`Variant::greater_than`] and
//!   [`Variant::less_or_equal`] keep the exact behaviour, while the Rust
//!   [`PartialEq`]/[`PartialOrd`] impls cannot return an error: they treat a
//!   failing conversion as "not equal" and "unordered". Note that the C++
//!   equality is deliberately odd: two nulls are neither equal nor unequal,
//!   and two booleans are never equal.
//! - The C++ arithmetic operators index a freshly reserved-but-empty vector
//!   (`result[i] = ..`), decrement an index that starts at zero in
//!   `operator-`, and `string - string` calls itself through the implicit
//!   `variant` conversion until the stack overflows. These are undefined
//!   behaviour or bugs, not semantics; the port implements the evident intent
//!   (element-wise arrays, concatenation only for `+`) and returns
//!   [`VariantError::InvalidOperation`] for string subtraction.
//! - Signed overflow in the C++ arithmetic is undefined; the port wraps, as
//!   the x86-64 target does in practice, and reports division overflow.
//! - Numeric casts from `double` are undefined in C++ when out of range. The
//!   Rust dialect saturates and maps NaN to zero, which this port uses and
//!   documents.
//! - `as_blob()` on a number reads the union's raw 8 bytes in C++, including
//!   uninitialized bytes for `bool`. The port returns the value's little-endian
//!   bytes for numbers and a single byte for `bool`.
//! - The `wchar_t` constructors are not ported: Rust text is UTF-8, and the
//!   C++ ones only truncate each wide character to a byte.
//! - The C++ free `to_variant(bool)` stores `uint64_t(var)`, while the
//!   `variant(bool)` constructor stores `bool_type`. One Rust [`ToVariant`]
//!   trait covers both, and it keeps the constructor's [`Variant::Bool`], so
//!   `to_variant(true)` is a bool variant rather than a uint64 one.
//! - `base64_encode`/`base64_decode` live in `fc-crypto`, which this crate
//!   cannot depend on. The minimal copy needed by `as_string`/`as_blob` is
//!   private here and should be replaced when `fc-crypto` is ported.
//! - `fc::json` lives in `fc-io`. The subset needed for a variant's string form
//!   and pretty printing is ported here, including the exact escaping table
//!   and the pretty-printer state machine.
//! - The C++ free arithmetic and comparison operators cannot be Rust operator
//!   traits, because they report errors and Rust's traits cannot. They are the
//!   `Result`-returning methods [`Variant::add`], [`Variant::sub`],
//!   [`Variant::mul`], [`Variant::div`], [`Variant::not`],
//!   [`Variant::less_than`], [`Variant::greater_than`] and
//!   [`Variant::less_or_equal`]; `PartialEq` and `PartialOrd` are best-effort
//!   wrappers documented on their impls.
//!
//! ## Deferred conversions
//!
//! `variant.hpp` also has templates for types that this crate cannot name yet.
//! They are left out rather than faked:
//!
//! - `std::map`, `std::multimap`, `std::unordered_map`, `std::set`,
//!   `std::unordered_set` and `std::deque`: [`Vec<T>`] is ported; the rest wait
//!   for the collection mapping decision (`BTreeMap`/`HashMap`/`VecDeque`).
//! - `std::shared_ptr`, `std::unique_ptr`, `safe<T>`, `static_variant<T...>`
//!   and `boost::multi_index_container`: they belong to `fc/reflect`,
//!   `fc/static_variant.hpp`, `fc/safe.hpp` and Boost, which no fc-base module
//!   provides yet.
//! - `uint128_t`, `time_point`, `time_point_sec`, `microseconds` and the
//!   `std::array<char, N>` hex conversions: they need `fc/uint128.hpp`,
//!   `fc/time.hpp` and `fc/crypto/hex.hpp` from other fc modules.
//! - `std::vector<char>` is a hex string in C++ while `std::vector<uint8_t>` is
//!   an array. Rust's `Vec<u8>` conflates them; the generic [`Vec<T>`]
//!   conversion yields an array, and hex encoding awaits `fc-crypto`.
//!
//! The `std::pair` conversion is ported as the tuple conversion below.

use crate::optional::Optional;
use crate::string::{
    to_double, to_int64, to_string_f64, to_string_i64, to_string_u64, to_uint64, ParseError,
};
use crate::variant_object::{MutableVariantObject, VariantObject};
use std::cmp::Ordering;
use std::error::Error;
use std::fmt;

/// `fc::variants`, a JSON array's contents.
pub type Variants = Vec<Variant>;

/// `fc::ovariant`, `optional<variant>`.
pub type OVariant = Optional<Variant>;

/// The default depth used by `fc::json`, `DEFAULT_MAX_RECURSION_DEPTH`.
pub const DEFAULT_MAX_RECURSION_DEPTH: u32 = 200;

/// `fc::variant::type_id`, without relying on the C++ memory layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VariantType {
    /// `null_type`
    Null,
    /// `int64_type`
    Int64,
    /// `uint64_type`
    Uint64,
    /// `double_type`
    Double,
    /// `bool_type`
    Bool,
    /// `string_type`
    String,
    /// `array_type`
    Array,
    /// `object_type`
    Object,
    /// `blob_type`
    Blob,
}

impl VariantType {
    /// The numeric `type_id` of the C++ enum.
    pub fn type_id(self) -> u8 {
        match self {
            VariantType::Null => 0,
            VariantType::Int64 => 1,
            VariantType::Uint64 => 2,
            VariantType::Double => 3,
            VariantType::Bool => 4,
            VariantType::String => 5,
            VariantType::Array => 6,
            VariantType::Object => 7,
            VariantType::Blob => 8,
        }
    }

    /// The C++ enumerator name, which is what `FC_REFLECT_ENUM` prints.
    pub fn name(self) -> &'static str {
        match self {
            VariantType::Null => "null_type",
            VariantType::Int64 => "int64_type",
            VariantType::Uint64 => "uint64_type",
            VariantType::Double => "double_type",
            VariantType::Bool => "bool_type",
            VariantType::String => "string_type",
            VariantType::Array => "array_type",
            VariantType::Object => "object_type",
            VariantType::Blob => "blob_type",
        }
    }
}

impl fmt::Display for VariantType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `fc::blob`: a byte vector.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Blob {
    /// The bytes, `std::vector<char>` in C++.
    pub data: Vec<u8>,
}

impl Blob {
    /// An empty blob.
    pub fn new() -> Self {
        Blob { data: Vec::new() }
    }

    /// A blob holding `data`.
    pub fn from_bytes(data: impl Into<Vec<u8>>) -> Self {
        Blob {
            data: data.into(),
        }
    }

    /// The bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    /// `data.size()`.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// `data.empty()`.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

impl From<Vec<u8>> for Blob {
    fn from(data: Vec<u8>) -> Self {
        Blob { data }
    }
}

impl From<&[u8]> for Blob {
    fn from(data: &[u8]) -> Self {
        Blob {
            data: data.to_vec(),
        }
    }
}

impl AsRef<[u8]> for Blob {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

/// `fc::variant`.
#[derive(Clone, Debug)]
pub enum Variant {
    /// `null_type`
    Null,
    /// `int64_type`
    Int64(i64),
    /// `uint64_type`
    Uint64(u64),
    /// `double_type`
    Double(f64),
    /// `bool_type`
    Bool(bool),
    /// `string_type`
    String(String),
    /// `array_type`
    Array(Variants),
    /// `object_type`
    Object(VariantObject),
    /// `blob_type`
    Blob(Blob),
}

impl Default for Variant {
    fn default() -> Self {
        Variant::Null
    }
}

impl Variant {
    /// The default constructor: a null variant.
    pub fn null() -> Self {
        Variant::Null
    }

    /// A signed integer, as `variant(int64_t)`.
    pub fn int64(value: i64) -> Self {
        Variant::Int64(value)
    }

    /// An unsigned integer, as `variant(uint64_t)`.
    pub fn uint64(value: u64) -> Self {
        Variant::Uint64(value)
    }

    /// A floating-point value, as `variant(double)`.
    pub fn double(value: f64) -> Self {
        Variant::Double(value)
    }

    /// A boolean, as `variant(bool)`.
    pub fn bool(value: bool) -> Self {
        Variant::Bool(value)
    }

    /// A UTF-8 string.
    pub fn string(value: impl Into<String>) -> Self {
        Variant::String(value.into())
    }

    /// An array.
    pub fn array(value: Variants) -> Self {
        Variant::Array(value)
    }

    /// An object.
    pub fn object(value: VariantObject) -> Self {
        Variant::Object(value)
    }

    /// A blob.
    pub fn blob(value: Blob) -> Self {
        Variant::Blob(value)
    }

    /// `get_type()`.
    pub fn get_type(&self) -> VariantType {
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

    /// `is_null()`.
    pub fn is_null(&self) -> bool {
        matches!(self, Variant::Null)
    }

    /// `is_string()`.
    pub fn is_string(&self) -> bool {
        matches!(self, Variant::String(_))
    }

    /// `is_bool()`.
    pub fn is_bool(&self) -> bool {
        matches!(self, Variant::Bool(_))
    }

    /// `is_int64()`.
    pub fn is_int64(&self) -> bool {
        matches!(self, Variant::Int64(_))
    }

    /// `is_uint64()`.
    pub fn is_uint64(&self) -> bool {
        matches!(self, Variant::Uint64(_))
    }

    /// `is_double()`.
    pub fn is_double(&self) -> bool {
        matches!(self, Variant::Double(_))
    }

    /// `is_object()`.
    pub fn is_object(&self) -> bool {
        matches!(self, Variant::Object(_))
    }

    /// `is_array()`.
    pub fn is_array(&self) -> bool {
        matches!(self, Variant::Array(_))
    }

    /// `is_blob()`.
    pub fn is_blob(&self) -> bool {
        matches!(self, Variant::Blob(_))
    }

    /// `is_numeric()`: int64, uint64, double or bool.
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            Variant::Int64(_) | Variant::Uint64(_) | Variant::Double(_) | Variant::Bool(_)
        )
    }

    /// `is_integer()`: int64, uint64 or bool.
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Variant::Int64(_) | Variant::Uint64(_) | Variant::Bool(_)
        )
    }

    /// `as_int64()`.
    pub fn as_int64(&self) -> Result<i64, VariantError> {
        match self {
            Variant::String(text) => to_int64(text).map_err(VariantError::Parse),
            // The C++ cast is undefined out of range; the dialect saturates.
            Variant::Double(value) => Ok(*value as i64),
            Variant::Int64(value) => Ok(*value),
            Variant::Uint64(value) => Ok(*value as i64),
            Variant::Bool(value) => Ok(if *value { 1 } else { 0 }),
            Variant::Null => Ok(0),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "int64",
            }),
        }
    }

    /// `as_uint64()`.
    pub fn as_uint64(&self) -> Result<u64, VariantError> {
        match self {
            Variant::String(text) => to_uint64(text).map_err(VariantError::Parse),
            // The C++ cast is undefined out of range; the dialect saturates.
            Variant::Double(value) => Ok(*value as u64),
            Variant::Int64(value) => Ok(*value as u64),
            Variant::Uint64(value) => Ok(*value),
            Variant::Bool(value) => Ok(if *value { 1 } else { 0 }),
            Variant::Null => Ok(0),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "uint64",
            }),
        }
    }

    /// `as_double()`.
    pub fn as_double(&self) -> Result<f64, VariantError> {
        match self {
            Variant::String(text) => to_double(text).map_err(VariantError::Parse),
            Variant::Double(value) => Ok(*value),
            Variant::Int64(value) => Ok(*value as f64),
            Variant::Uint64(value) => Ok(*value as f64),
            Variant::Bool(value) => Ok(if *value { 1.0 } else { 0.0 }),
            Variant::Null => Ok(0.0),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "double",
            }),
        }
    }

    /// `as_bool()`.
    pub fn as_bool(&self) -> Result<bool, VariantError> {
        match self {
            Variant::String(text) => match text.as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                other => Err(VariantError::BoolFromString(other.to_string())),
            },
            Variant::Double(value) => Ok(*value != 0.0),
            Variant::Int64(value) => Ok(*value != 0),
            Variant::Uint64(value) => Ok(*value != 0),
            Variant::Bool(value) => Ok(*value),
            Variant::Null => Ok(false),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "bool",
            }),
        }
    }

    /// `as_string()`: convert scalars, reject arrays and objects.
    pub fn as_string(&self) -> Result<String, VariantError> {
        match self {
            Variant::String(text) => Ok(text.clone()),
            Variant::Double(value) => Ok(to_string_f64(*value)),
            Variant::Int64(value) => Ok(to_string_i64(*value)),
            Variant::Uint64(value) => Ok(to_string_u64(*value)),
            Variant::Bool(value) => Ok(if *value { "true" } else { "false" }.to_string()),
            Variant::Blob(blob) => {
                if blob.data.is_empty() {
                    Ok(String::new())
                } else {
                    // The C++ appends one more '=' even though base64_encode
                    // already pads; as_blob stops at the first '=', so the
                    // round trip still works.
                    Ok(base64_encode(&blob.data) + "=")
                }
            }
            Variant::Null => Ok(String::new()),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "string",
            }),
        }
    }

    /// `get_string()`.
    pub fn get_string(&self) -> Result<&str, VariantError> {
        match self {
            Variant::String(text) => Ok(text),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "string",
            }),
        }
    }

    /// `get_array()`.
    pub fn get_array(&self) -> Result<&Variants, VariantError> {
        match self {
            Variant::Array(items) => Ok(items),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Array",
            }),
        }
    }

    /// The mutable `get_array()`.
    pub fn get_array_mut(&mut self) -> Result<&mut Variants, VariantError> {
        match self {
            Variant::Array(items) => Ok(items),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Array",
            }),
        }
    }

    /// `get_object()`.
    pub fn get_object(&self) -> Result<&VariantObject, VariantError> {
        match self {
            Variant::Object(object) => Ok(object),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Object",
            }),
        }
    }

    /// The mutable `get_object()`.
    pub fn get_object_mut(&mut self) -> Result<&mut VariantObject, VariantError> {
        match self {
            Variant::Object(object) => Ok(object),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Object",
            }),
        }
    }

    /// `get_blob()`.
    pub fn get_blob(&self) -> Result<&Blob, VariantError> {
        match self {
            Variant::Blob(blob) => Ok(blob),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Blob",
            }),
        }
    }

    /// The mutable `get_blob()`.
    pub fn get_blob_mut(&mut self) -> Result<&mut Blob, VariantError> {
        match self {
            Variant::Blob(blob) => Ok(blob),
            other => Err(VariantError::BadCast {
                from: other.get_type(),
                to: "Blob",
            }),
        }
    }

    /// `as_blob()`.
    pub fn as_blob(&self) -> Result<Blob, VariantError> {
        match self {
            Variant::Null => Ok(Blob::new()),
            Variant::Blob(blob) => Ok(blob.clone()),
            Variant::String(text) => {
                if text.is_empty() {
                    Ok(Blob::new())
                } else if text.ends_with('=') {
                    Ok(Blob::from_bytes(base64_decode(text)))
                } else {
                    Ok(Blob::from_bytes(text.as_bytes().to_vec()))
                }
            }
            Variant::Object(_) | Variant::Array(_) => Err(VariantError::BadCast {
                from: self.get_type(),
                to: "Blob",
            }),
            // The C++ returns the raw bytes of the union's 8-byte `_data`.
            // For numbers that is the little-endian value on x86-64; for a
            // bool the other seven bytes are uninitialized, so only the
            // initialized byte is returned here.
            Variant::Int64(value) => Ok(Blob::from_bytes(value.to_le_bytes().to_vec())),
            Variant::Uint64(value) => Ok(Blob::from_bytes(value.to_le_bytes().to_vec())),
            Variant::Double(value) => {
                Ok(Blob::from_bytes(value.to_bits().to_le_bytes().to_vec()))
            }
            Variant::Bool(value) => Ok(Blob::from_bytes(vec![if *value { 1 } else { 0 }])),
        }
    }

    /// `operator[](const char*) const`.
    pub fn index_key(&self, key: &str) -> Result<&Variant, VariantError> {
        self.get_object()?.index(key)
    }

    /// `operator[](size_t) const`.
    ///
    /// The C++ has no bounds check (it is undefined behaviour); the port
    /// returns [`VariantError::IndexOutOfBounds`] instead.
    pub fn index_pos(&self, position: usize) -> Result<&Variant, VariantError> {
        let items = self.get_array()?;
        items
            .get(position)
            .ok_or(VariantError::IndexOutOfBounds {
                index: position,
                len: items.len(),
            })
    }

    /// `size()`: the length of the array, with the C++ cast error otherwise.
    pub fn size(&self) -> Result<usize, VariantError> {
        Ok(self.get_array()?.len())
    }

    /// `clear()`: become null.
    pub fn clear(&mut self) {
        *self = Variant::Null;
    }

    /// `visit(visitor)`. The C++ visitor has no blob overload, so visiting a
    /// blob reports the same "Invalid Type / Corrupted Memory" error.
    pub fn visit(&self, visitor: &dyn Visitor) -> Result<(), VariantError> {
        match self {
            Variant::Null => visitor.handle_null(),
            Variant::Int64(value) => visitor.handle_int64(*value),
            Variant::Uint64(value) => visitor.handle_uint64(*value),
            Variant::Double(value) => visitor.handle_double(*value),
            Variant::Bool(value) => visitor.handle_bool(*value),
            Variant::String(value) => visitor.handle_string(value),
            Variant::Array(value) => visitor.handle_array(value),
            Variant::Object(value) => visitor.handle_object(value),
            Variant::Blob(_) => return Err(VariantError::InvalidType(VariantType::Blob)),
        }
        Ok(())
    }

    /// Structural equality, including arrays, objects and blobs. This is a
    /// Rust-side helper: the C++ `operator==` never compares those kinds.
    pub fn identical(&self, other: &Variant) -> bool {
        match (self, other) {
            (Variant::Null, Variant::Null) => true,
            (Variant::Int64(a), Variant::Int64(b)) => a == b,
            (Variant::Uint64(a), Variant::Uint64(b)) => a == b,
            (Variant::Double(a), Variant::Double(b)) => a == b,
            (Variant::Bool(a), Variant::Bool(b)) => a == b,
            (Variant::String(a), Variant::String(b)) => a == b,
            (Variant::Blob(a), Variant::Blob(b)) => a == b,
            (Variant::Array(a), Variant::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.identical(y))
            }
            (Variant::Object(a), Variant::Object(b)) => {
                a.size() == b.size()
                    && a.iter().zip(b.iter()).all(|(x, y)| {
                        x.key() == y.key() && x.value().identical(y.value())
                    })
            }
            _ => false,
        }
    }

    /// The C++ `operator==` without the throw.
    pub fn try_eq(&self, other: &Variant) -> Result<bool, VariantError> {
        if self.is_string() || other.is_string() {
            return Ok(self.as_string()? == other.as_string()?);
        }
        if self.is_double() || other.is_double() {
            return Ok(self.as_double()? == other.as_double()?);
        }
        if self.is_int64() || other.is_int64() {
            return Ok(self.as_int64()? == other.as_int64()?);
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(self.as_uint64()? == other.as_uint64()?);
        }
        Ok(false)
    }

    /// The C++ `operator!=` without the throw. Note that it returns `false`
    /// when no conversion applies, exactly like the C++.
    pub fn try_ne(&self, other: &Variant) -> Result<bool, VariantError> {
        if self.is_string() || other.is_string() {
            return Ok(self.as_string()? != other.as_string()?);
        }
        if self.is_double() || other.is_double() {
            return Ok(self.as_double()? != other.as_double()?);
        }
        if self.is_int64() || other.is_int64() {
            return Ok(self.as_int64()? != other.as_int64()?);
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(self.as_uint64()? != other.as_uint64()?);
        }
        Ok(false)
    }

    /// The C++ `operator <` without the throw.
    pub fn less_than(&self, other: &Variant) -> Result<bool, VariantError> {
        if self.is_string() || other.is_string() {
            return Ok(self.as_string()? < other.as_string()?);
        }
        if self.is_double() || other.is_double() {
            return Ok(self.as_double()? < other.as_double()?);
        }
        if self.is_int64() || other.is_int64() {
            return Ok(self.as_int64()? < other.as_int64()?);
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(self.as_uint64()? < other.as_uint64()?);
        }
        Err(VariantError::InvalidOperation {
            operation: "<",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// The C++ `operator >` without the throw.
    pub fn greater_than(&self, other: &Variant) -> Result<bool, VariantError> {
        if self.is_string() || other.is_string() {
            return Ok(self.as_string()? > other.as_string()?);
        }
        if self.is_double() || other.is_double() {
            return Ok(self.as_double()? > other.as_double()?);
        }
        if self.is_int64() || other.is_int64() {
            return Ok(self.as_int64()? > other.as_int64()?);
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(self.as_uint64()? > other.as_uint64()?);
        }
        Err(VariantError::InvalidOperation {
            operation: ">",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// The C++ `operator <=` without the throw.
    pub fn less_or_equal(&self, other: &Variant) -> Result<bool, VariantError> {
        if self.is_string() || other.is_string() {
            return Ok(self.as_string()? <= other.as_string()?);
        }
        if self.is_double() || other.is_double() {
            return Ok(self.as_double()? <= other.as_double()?);
        }
        if self.is_int64() || other.is_int64() {
            return Ok(self.as_int64()? <= other.as_int64()?);
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(self.as_uint64()? <= other.as_uint64()?);
        }
        Err(VariantError::InvalidOperation {
            operation: "<=",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// The C++ `operator!`.
    pub fn not(&self) -> Result<bool, VariantError> {
        Ok(!self.as_bool()?)
    }

    /// `operator +`.
    pub fn add(&self, other: &Variant) -> Result<Variant, VariantError> {
        if let (Variant::Array(left), Variant::Array(right)) = (self, other) {
            return Ok(Variant::Array(array_operation(left, right, Variant::add)?));
        }
        if self.is_string() || other.is_string() {
            let mut text = self.as_string()?;
            text.push_str(&other.as_string()?);
            return Ok(Variant::String(text));
        }
        if self.is_double() || other.is_double() {
            return Ok(Variant::Double(self.as_double()? + other.as_double()?));
        }
        if self.is_int64() || other.is_int64() {
            return Ok(Variant::Int64(
                self.as_int64()?.wrapping_add(other.as_int64()?),
            ));
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(Variant::Uint64(
                self.as_uint64()?.wrapping_add(other.as_uint64()?),
            ));
        }
        Err(VariantError::InvalidOperation {
            operation: "+",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// `operator -`.
    ///
    /// The C++ string branch calls itself forever; the port reports an
    /// invalid operation instead.
    pub fn sub(&self, other: &Variant) -> Result<Variant, VariantError> {
        if let (Variant::Array(left), Variant::Array(right)) = (self, other) {
            return Ok(Variant::Array(array_operation(left, right, Variant::sub)?));
        }
        if self.is_string() || other.is_string() {
            return Err(VariantError::InvalidOperation {
                operation: "-",
                left: self.get_type(),
                right: other.get_type(),
            });
        }
        if self.is_double() || other.is_double() {
            return Ok(Variant::Double(self.as_double()? - other.as_double()?));
        }
        if self.is_int64() || other.is_int64() {
            return Ok(Variant::Int64(
                self.as_int64()?.wrapping_sub(other.as_int64()?),
            ));
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(Variant::Uint64(
                self.as_uint64()?.wrapping_sub(other.as_uint64()?),
            ));
        }
        Err(VariantError::InvalidOperation {
            operation: "-",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// `operator *`.
    pub fn mul(&self, other: &Variant) -> Result<Variant, VariantError> {
        if self.is_double() || other.is_double() {
            return Ok(Variant::Double(self.as_double()? * other.as_double()?));
        }
        if self.is_int64() || other.is_int64() {
            return Ok(Variant::Int64(
                self.as_int64()?.wrapping_mul(other.as_int64()?),
            ));
        }
        if self.is_uint64() || other.is_uint64() {
            return Ok(Variant::Uint64(
                self.as_uint64()?.wrapping_mul(other.as_uint64()?),
            ));
        }
        if let (Variant::Array(left), Variant::Array(right)) = (self, other) {
            return Ok(Variant::Array(array_operation(left, right, Variant::mul)?));
        }
        Err(VariantError::InvalidOperation {
            operation: "*",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// `operator /`.
    pub fn div(&self, other: &Variant) -> Result<Variant, VariantError> {
        if self.is_double() || other.is_double() {
            let denominator = other.as_double()?;
            if denominator == 0.0 {
                return Err(VariantError::DivisionByZero);
            }
            return Ok(Variant::Double(self.as_double()? / denominator));
        }
        if self.is_int64() || other.is_int64() {
            let denominator = other.as_int64()?;
            if denominator == 0 {
                return Err(VariantError::DivisionByZero);
            }
            return self
                .as_int64()?
                .checked_div(denominator)
                .map(Variant::Int64)
                .ok_or(VariantError::DivisionOverflow);
        }
        if self.is_uint64() || other.is_uint64() {
            let denominator = other.as_uint64()?;
            if denominator == 0 {
                return Err(VariantError::DivisionByZero);
            }
            return Ok(Variant::Uint64(self.as_uint64()? / denominator));
        }
        if let (Variant::Array(left), Variant::Array(right)) = (self, other) {
            return Ok(Variant::Array(array_operation(left, right, Variant::div)?));
        }
        Err(VariantError::InvalidOperation {
            operation: "/",
            left: self.get_type(),
            right: other.get_type(),
        })
    }

    /// Convert `self` with the depth-aware [`FromVariant`] trait.
    pub fn as_value<T: FromVariant>(&self, max_depth: u32) -> Result<T, VariantError> {
        T::from_variant(self, max_depth)
    }

    /// Build a variant from a value with the depth-aware [`ToVariant`] trait.
    pub fn from_value<T: ToVariant + ?Sized>(
        value: &T,
        max_depth: u32,
    ) -> Result<Variant, VariantError> {
        value.to_variant(max_depth)
    }

    /// `fc::json::to_string` for this variant.
    pub fn to_json_string(
        &self,
        format: OutputFormatting,
        max_depth: u32,
    ) -> Result<String, VariantError> {
        let mut out = String::new();
        write_json(&mut out, self, format, max_depth)?;
        Ok(out)
    }

    /// `fc::json::to_pretty_string` for this variant.
    pub fn to_pretty_json_string(
        &self,
        format: OutputFormatting,
        max_depth: u32,
    ) -> Result<String, VariantError> {
        Ok(pretty_print_json(
            &self.to_json_string(format, max_depth)?,
            2,
        ))
    }
}

impl PartialEq for Variant {
    /// The C++ `operator==`, except that a conversion error counts as
    /// `false` because `PartialEq` cannot return it. [`Variant::try_eq`] keeps
    /// the error.
    fn eq(&self, other: &Self) -> bool {
        self.try_eq(other).unwrap_or(false)
    }

    // Rattle's `PartialEq::ne` is final (`!eq`), so C++ `operator!=` parity
    // is exposed by `try_ne` instead of an override here.
}

impl PartialOrd for Variant {
    /// The C++ `operator <`/`operator >`, with `None` where the C++ throws.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self.less_than(other), self.greater_than(other)) {
            (Ok(true), _) => Some(Ordering::Less),
            (_, Ok(true)) => Some(Ordering::Greater),
            (Ok(false), Ok(false)) => Some(Ordering::Equal),
            _ => None,
        }
    }
}

/// `fc::variant::visitor`.
pub trait Visitor {
    /// `handle()`: a null variant.
    fn handle_null(&self);
    /// `handle(const int64_t&)`.
    fn handle_int64(&self, value: i64);
    /// `handle(const uint64_t&)`.
    fn handle_uint64(&self, value: u64);
    /// `handle(const double&)`.
    fn handle_double(&self, value: f64);
    /// `handle(const bool&)`.
    fn handle_bool(&self, value: bool);
    /// `handle(const std::string&)`.
    fn handle_string(&self, value: &str);
    /// `handle(const variant_object&)`.
    fn handle_object(&self, value: &VariantObject);
    /// `handle(const variants&)`.
    fn handle_array(&self, value: &[Variant]);
}

/// A failed variant operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantError {
    /// `bad_cast_exception`: the variant is not of the requested kind.
    BadCast {
        /// The actual kind.
        from: VariantType,
        /// The requested kind, as the C++ message names it.
        to: &'static str,
    },
    /// `key_not_found_exception`.
    KeyNotFound {
        /// The missing key.
        key: String,
    },
    /// An array index that the C++ would read out of bounds.
    IndexOutOfBounds {
        /// The requested index.
        index: usize,
        /// The array's length.
        len: usize,
    },
    /// `_FC_ASSERT(max_depth > 0, "Recursion depth exceeded!")`.
    RecursionDepthExceeded,
    /// A `fc::parse_error_exception` from `to_int64`, `to_uint64` or
    /// `to_double`.
    Parse(ParseError),
    /// A string that is not `"true"` or `"false"` converted to `bool`.
    BoolFromString(String),
    /// `FC_ASSERT(denom != 0, "Division by zero")`.
    DivisionByZero,
    /// `i64::MIN / -1`, which the C++ leaves undefined.
    DivisionOverflow,
    /// No operand pair matched an arithmetic or comparison operator.
    InvalidOperation {
        /// The operator, such as `"+"`.
        operation: &'static str,
        /// The left operand's kind.
        left: VariantType,
        /// The right operand's kind.
        right: VariantType,
    },
    /// `visit` on a kind the C++ visitor has no overload for (a blob).
    InvalidType(VariantType),
}

impl VariantError {
    /// The message of the C++ exception.
    pub fn message(&self) -> String {
        match self {
            VariantError::BadCast { from, to } => format!("Invalid cast from {from} to {to}"),
            VariantError::KeyNotFound { key } => format!("Key {key}"),
            VariantError::IndexOutOfBounds { index, len } => {
                format!("Index {index} out of bounds for array of length {len}")
            }
            VariantError::RecursionDepthExceeded => "Recursion depth exceeded!".to_string(),
            VariantError::Parse(error) => error.message().to_string(),
            VariantError::BoolFromString(value) => format!(
                "Cannot convert string to bool (only \"true\" or \"false\" can be converted): {value}"
            ),
            VariantError::DivisionByZero => "Division by zero".to_string(),
            VariantError::DivisionOverflow => "Division overflow".to_string(),
            VariantError::InvalidOperation {
                operation,
                left,
                right,
            } => format!("invalid operation {left} {operation} {right}"),
            VariantError::InvalidType(kind) => {
                format!("Invalid Type / Corrupted Memory: {kind}")
            }
        }
    }
}

impl fmt::Display for VariantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl Error for VariantError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            VariantError::Parse(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ParseError> for VariantError {
    fn from(error: ParseError) -> Self {
        VariantError::Parse(error)
    }
}

fn array_operation<F>(
    left: &[Variant],
    right: &[Variant],
    mut operation: F,
) -> Result<Variants, VariantError>
where
    F: FnMut(&Variant, &Variant) -> Result<Variant, VariantError>,
{
    let length = left.len().max(right.len());
    let mut result = Vec::with_capacity(length);
    for index in 0..length {
        match (left.get(index), right.get(index)) {
            (Some(a), Some(b)) => result.push(operation(a, b)?),
            (Some(a), None) => result.push(a.clone()),
            (None, Some(b)) => result.push(b.clone()),
            (None, None) => unreachable!(),
        }
    }
    Ok(result)
}

/// The C++ `FC_ASSERT(max_depth > 0, "Recursion depth exceeded!")`.
pub fn check_max_depth(max_depth: u32) -> Result<(), VariantError> {
    if max_depth == 0 {
        Err(VariantError::RecursionDepthExceeded)
    } else {
        Ok(())
    }
}

/// `fc::to_variant`: the depth-aware conversion into a [`Variant`].
pub trait ToVariant {
    /// Convert, checking `max_depth` where the C++ template does.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError>;
}

/// `fc::from_variant`: the depth-aware conversion out of a [`Variant`].
pub trait FromVariant: Sized {
    /// Convert, checking `max_depth` where the C++ template does.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError>;
}

/// The free function `fc::to_variant`.
pub fn to_variant<T: ToVariant + ?Sized>(
    value: &T,
    max_depth: u32,
) -> Result<Variant, VariantError> {
    value.to_variant(max_depth)
}

/// The free function `fc::from_variant`.
pub fn from_variant<T: FromVariant>(
    value: &Variant,
    max_depth: u32,
) -> Result<T, VariantError> {
    T::from_variant(value, max_depth)
}

impl ToVariant for Variant {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(self.clone())
    }
}

impl FromVariant for Variant {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        Ok(value.clone())
    }
}

macro_rules! impl_to_variant_signed {
    ($($ty:ty),* $(,)?) => {
        $(
            impl ToVariant for $ty {
                fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
                    Ok(Variant::Int64(*self as i64))
                }
            }
        )*
    };
}

macro_rules! impl_to_variant_unsigned {
    ($($ty:ty),* $(,)?) => {
        $(
            impl ToVariant for $ty {
                fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
                    Ok(Variant::Uint64(*self as u64))
                }
            }
        )*
    };
}

impl_to_variant_signed!(i8, i16, i32, i64);
impl_to_variant_unsigned!(u8, u16, u32, u64);

impl ToVariant for f32 {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Double(*self as f64))
    }
}

impl ToVariant for f64 {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Double(*self))
    }
}

impl ToVariant for bool {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Bool(*self))
    }
}

impl ToVariant for String {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.clone()))
    }
}

impl ToVariant for &str {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String((*self).to_string()))
    }
}

impl ToVariant for Blob {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Blob(self.clone()))
    }
}

impl ToVariant for VariantObject {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Object(self.clone()))
    }
}

impl ToVariant for MutableVariantObject {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Object(VariantObject::from(self)))
    }
}

impl<T: ToVariant> ToVariant for Vec<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut items = Vec::with_capacity(self.len());
        for item in self {
            items.push(item.to_variant(max_depth - 1)?);
        }
        Ok(Variant::Array(items))
    }
}

impl<T: ToVariant> ToVariant for Option<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        match self {
            Some(value) => value.to_variant(max_depth - 1),
            None => Ok(Variant::Null),
        }
    }
}

impl<T: ToVariant> ToVariant for Optional<T> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        match self.as_option() {
            Some(value) => value.to_variant(max_depth - 1),
            None => Ok(Variant::Null),
        }
    }
}

impl<A: ToVariant, B: ToVariant> ToVariant for (A, B) {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        Ok(Variant::Array(vec![
            self.0.to_variant(max_depth - 1)?,
            self.1.to_variant(max_depth - 1)?,
        ]))
    }
}

macro_rules! impl_from_variant_number {
    ($($ty:ty => $convert:ident),* $(,)?) => {
        $(
            impl FromVariant for $ty {
                fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
                    Ok(value.$convert()? as $ty)
                }
            }
        )*
    };
}

impl_from_variant_number!(
    i8 => as_int64,
    i16 => as_int64,
    i32 => as_int64,
    i64 => as_int64,
    u8 => as_uint64,
    u16 => as_uint64,
    u32 => as_uint64,
    u64 => as_uint64,
    f32 => as_double,
    f64 => as_double,
);

impl FromVariant for bool {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.as_bool()
    }
}

impl FromVariant for String {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.as_string()
    }
}

impl FromVariant for Blob {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.as_blob()
    }
}

impl FromVariant for VariantObject {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        Ok(value.get_object()?.clone())
    }
}

impl FromVariant for MutableVariantObject {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        Ok(MutableVariantObject::from(value.get_object()?))
    }
}

impl<T: FromVariant> FromVariant for Vec<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let items = value.get_array()?;
        let mut converted = Vec::with_capacity(items.len());
        for item in items {
            converted.push(T::from_variant(item, max_depth - 1)?);
        }
        Ok(converted)
    }
}

impl<T: FromVariant> FromVariant for Option<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if value.is_null() {
            Ok(None)
        } else {
            check_max_depth(max_depth)?;
            Ok(Some(T::from_variant(value, max_depth - 1)?))
        }
    }
}

impl<T: FromVariant> FromVariant for Optional<T> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if value.is_null() {
            Ok(Optional::new())
        } else {
            check_max_depth(max_depth)?;
            Ok(Optional::from_value(T::from_variant(
                value,
                max_depth - 1,
            )?))
        }
    }
}

impl<A: FromVariant + Default, B: FromVariant + Default> FromVariant for (A, B) {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let items = value.get_array()?;
        // The C++ pair conversion only assigns the elements that are present.
        let mut first = A::default();
        let mut second = B::default();
        if let Some(item) = items.first() {
            first = A::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = items.get(1) {
            second = B::from_variant(item, max_depth - 1)?;
        }
        Ok((first, second))
    }
}

macro_rules! impl_from_signed {
    ($($ty:ty),* $(,)?) => {
        $(
            impl From<$ty> for Variant {
                fn from(value: $ty) -> Self {
                    Variant::Int64(value as i64)
                }
            }
        )*
    };
}

macro_rules! impl_from_unsigned {
    ($($ty:ty),* $(,)?) => {
        $(
            impl From<$ty> for Variant {
                fn from(value: $ty) -> Self {
                    Variant::Uint64(value as u64)
                }
            }
        )*
    };
}

impl_from_signed!(i8, i16, i32, i64);
impl_from_unsigned!(u8, u16, u32, u64);

impl From<f32> for Variant {
    fn from(value: f32) -> Self {
        Variant::Double(value as f64)
    }
}

impl From<f64> for Variant {
    fn from(value: f64) -> Self {
        Variant::Double(value)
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

impl From<&String> for Variant {
    fn from(value: &String) -> Self {
        Variant::String(value.clone())
    }
}

impl From<Blob> for Variant {
    fn from(value: Blob) -> Self {
        Variant::Blob(value)
    }
}

impl From<VariantObject> for Variant {
    fn from(value: VariantObject) -> Self {
        Variant::Object(value)
    }
}

impl From<MutableVariantObject> for Variant {
    fn from(value: MutableVariantObject) -> Self {
        Variant::Object(VariantObject::from(value))
    }
}

impl<T: Into<Variant>> From<Vec<T>> for Variant {
    fn from(value: Vec<T>) -> Self {
        Variant::Array(value.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Variant>> From<Option<T>> for Variant {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(value) => value.into(),
            None => Variant::Null,
        }
    }
}

impl<T: Into<Variant>> From<Optional<T>> for Variant {
    fn from(value: Optional<T>) -> Self {
        match value.into_option() {
            Some(value) => value.into(),
            None => Variant::Null,
        }
    }
}

impl From<&Variant> for Variant {
    fn from(value: &Variant) -> Self {
        value.clone()
    }
}

/// How a variant is written as JSON, `fc::json::output_formatting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormatting {
    /// `stringify_large_ints_and_doubles`: quote doubles and integers that do
    /// not fit in 32 bits.
    StringifyLargeIntsAndDoubles,
    /// `legacy_generator`: write numbers unquoted.
    LegacyGenerator,
}

/// `fc::json`'s `escape_string`: the C++ escaping table, including its choice
/// to leave bytes above 0x1f (and 0x7f) alone.
pub fn escape_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{0}'..='\u{1f}' => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            _ => out.push(character),
        }
    }
    out.push('"');
    out
}

fn write_json(
    out: &mut String,
    value: &Variant,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), VariantError> {
    check_max_depth(max_depth)?;
    match value {
        Variant::Null => out.push_str("null"),
        Variant::Int64(number) => {
            let stringify = format == OutputFormatting::StringifyLargeIntsAndDoubles
                && (*number > i32::MAX as i64 || *number < i32::MIN as i64);
            if stringify {
                out.push('"');
                out.push_str(&value.as_string()?);
                out.push('"');
            } else {
                out.push_str(&number.to_string());
            }
        }
        Variant::Uint64(number) => {
            let stringify = format == OutputFormatting::StringifyLargeIntsAndDoubles
                && *number > 0xffff_ffff;
            if stringify {
                out.push('"');
                out.push_str(&value.as_string()?);
                out.push('"');
            } else {
                out.push_str(&number.to_string());
            }
        }
        Variant::Double(_) => {
            let text = value.as_string()?;
            if format == OutputFormatting::StringifyLargeIntsAndDoubles {
                out.push('"');
                out.push_str(&text);
                out.push('"');
            } else {
                out.push_str(&text);
            }
        }
        Variant::Bool(_) => out.push_str(&value.as_string()?),
        Variant::String(text) => out.push_str(&escape_string(text)),
        Variant::Blob(_) => out.push_str(&escape_string(&value.as_string()?)),
        Variant::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(out, item, format, max_depth - 1)?;
            }
            out.push(']');
        }
        Variant::Object(object) => {
            out.push('{');
            for (index, entry) in object.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&escape_string(entry.key()));
                out.push(':');
                write_json(out, entry.value(), format, max_depth - 1)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn push_indent(out: &mut Vec<u8>, level: i32, indent: u8) {
    if level > 0 {
        for _ in 0..(level as usize * indent as usize) {
            out.push(b' ');
        }
    }
}

/// `fc::json`'s local `pretty_print`: re-indent compact JSON by `indent`
/// spaces per level. It is a textual pass, exactly like the C++.
pub fn pretty_print_json(text: &str, indent: u8) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() + 16);
    let mut level: i32 = 0;
    let mut first = false;
    let mut quote = false;
    let mut escape = false;
    for index in 0..bytes.len() {
        let byte = bytes[index];
        match byte {
            b'\\' => {
                if !escape {
                    if quote {
                        escape = true;
                    }
                } else {
                    escape = false;
                }
                out.push(byte);
            }
            b':' => {
                out.push(b':');
                if !quote {
                    out.push(b' ');
                }
            }
            b'"' => {
                if first {
                    out.push(b'\n');
                    push_indent(&mut out, level, indent);
                    first = false;
                }
                if !escape {
                    quote = !quote;
                }
                escape = false;
                out.push(b'"');
            }
            b'{' | b'[' => {
                out.push(byte);
                if !quote {
                    level += 1;
                    first = true;
                } else {
                    escape = false;
                }
            }
            b'}' | b']' => {
                if !quote {
                    if index > 0 && bytes[index - 1] != b'[' && bytes[index - 1] != b'{' {
                        out.push(b'\n');
                    }
                    level -= 1;
                    if !first {
                        push_indent(&mut out, level, indent);
                    }
                    first = false;
                    out.push(byte);
                } else {
                    escape = false;
                    out.push(byte);
                }
            }
            b',' => {
                out.push(b',');
                if !quote {
                    first = true;
                } else {
                    escape = false;
                }
            }
            b'n' => {
                if quote && escape {
                    escape = false;
                }
                if first {
                    out.push(b'\n');
                    push_indent(&mut out, level, indent);
                    first = false;
                }
                out.push(byte);
            }
            _ => {
                if first {
                    out.push(b'\n');
                    push_indent(&mut out, level, indent);
                    first = false;
                }
                out.push(byte);
            }
        }
    }
    String::from_utf8(out).expect("pretty JSON stays valid UTF-8")
}

// ---------------------------------------------------------------------------
// base64, a temporary local copy of `libraries/fc/src/crypto/base64.cpp`.

const BASE64_CHARS: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_index(byte: u8) -> Option<u8> {
    BASE64_CHARS.iter().position(|&c| c == byte).map(|i| i as u8)
}

fn is_base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/'
}

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let a = bytes[index];
        let b = bytes[index + 1];
        let c = bytes[index + 2];
        out.push(BASE64_CHARS[(a >> 2) as usize] as char);
        out.push(BASE64_CHARS[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        out.push(BASE64_CHARS[(((b & 0x0f) << 2) | (c >> 6)) as usize] as char);
        out.push(BASE64_CHARS[(c & 0x3f) as usize] as char);
        index += 3;
    }
    let remaining = bytes.len() - index;
    if remaining > 0 {
        let a = bytes[index];
        let b = if remaining > 1 { bytes[index + 1] } else { 0 };
        out.push(BASE64_CHARS[(a >> 2) as usize] as char);
        out.push(BASE64_CHARS[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        if remaining > 1 {
            out.push(BASE64_CHARS[((b & 0x0f) << 2) as usize] as char);
            out.push('=');
        } else {
            out.push('=');
            out.push('=');
        }
    }
    out
}

fn base64_decode(encoded: &str) -> Vec<u8> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::new();
    let mut quad = [0u8; 4];
    let mut triple = [0u8; 3];
    let mut count = 0;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if byte == b'=' || !is_base64(byte) {
            break;
        }
        quad[count] = byte;
        count += 1;
        if count == 4 {
            for slot in quad.iter_mut() {
                *slot = base64_index(*slot).unwrap_or(0);
            }
            triple[0] = (quad[0] << 2) | ((quad[1] & 0x30) >> 4);
            triple[1] = ((quad[1] & 0x0f) << 4) | ((quad[2] & 0x3c) >> 2);
            triple[2] = ((quad[2] & 0x03) << 6) | quad[3];
            out.extend_from_slice(&triple);
            count = 0;
        }
    }
    if count != 0 {
        for slot in quad.iter_mut().skip(count) {
            *slot = 0;
        }
        for slot in quad.iter_mut() {
            // The C++ maps missing characters through find(), which gives
            // npos; as an unsigned char that is 255. It only affects the
            // last output byte, which is never emitted.
            *slot = base64_index(*slot).unwrap_or(255);
        }
        triple[0] = (quad[0] << 2) | ((quad[1] & 0x30) >> 4);
        triple[1] = ((quad[1] & 0x0f) << 4) | ((quad[2] & 0x3c) >> 2);
        triple[2] = ((quad[2] & 0x03) << 6) | quad[3];
        for byte in triple.iter().take(count.saturating_sub(1)) {
            out.push(*byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn object_of(pairs: &[(&str, Variant)]) -> VariantObject {
        let mut object = MutableVariantObject::new();
        for (key, value) in pairs {
            object.push(*key, value.clone());
        }
        VariantObject::from(object)
    }

    /// `Variant`'s `PartialEq` is the odd C++ one, so structural assertions
    /// use `identical` instead of `assert_eq!`.
    fn assert_same(actual: &Variant, expected: &Variant) {
        assert!(
            actual.identical(expected),
            "expected {expected:?}, got {actual:?}"
        );
    }

    fn assert_variant(actual: Result<Variant, VariantError>, expected: &Variant) {
        match actual {
            Ok(value) => assert_same(&value, expected),
            Err(error) => panic!("expected {expected:?}, got error {error:?}"),
        }
    }

    #[test]
    fn constructs_every_kind() {
        assert!(matches!(Variant::null(), Variant::Null));
        assert!(matches!(Variant::int64(-3), Variant::Int64(-3)));
        assert!(matches!(Variant::uint64(3), Variant::Uint64(3)));
        assert!(matches!(Variant::double(1.5), Variant::Double(v) if v == 1.5));
        assert!(matches!(Variant::bool(true), Variant::Bool(true)));
        assert!(matches!(Variant::string("x"), Variant::String(s) if s == "x"));
        assert!(matches!(Variant::array(vec![Variant::Null]), Variant::Array(_)));
        assert!(matches!(Variant::object(VariantObject::new()), Variant::Object(_)));
        assert!(matches!(Variant::blob(Blob::new()), Variant::Blob(_)));
        assert!(matches!(Variant::default(), Variant::Null));
    }

    #[test]
    fn type_predicates() {
        let values = [
            Variant::Null,
            Variant::Int64(1),
            Variant::Uint64(1),
            Variant::Double(1.0),
            Variant::Bool(true),
            Variant::String("s".to_string()),
            Variant::Array(vec![]),
            Variant::Object(VariantObject::new()),
            Variant::Blob(Blob::new()),
        ];
        let expected = [
            VariantType::Null,
            VariantType::Int64,
            VariantType::Uint64,
            VariantType::Double,
            VariantType::Bool,
            VariantType::String,
            VariantType::Array,
            VariantType::Object,
            VariantType::Blob,
        ];
        for (value, kind) in values.iter().zip(expected) {
            assert_eq!(value.get_type(), kind);
            assert_eq!(kind.type_id(), value.get_type().type_id());
        }
        assert!(Variant::Null.is_null());
        assert!(Variant::String("".into()).is_string());
        assert!(Variant::Bool(false).is_bool());
        assert!(Variant::Int64(0).is_int64());
        assert!(Variant::Uint64(0).is_uint64());
        assert!(Variant::Double(0.0).is_double());
        assert!(Variant::Object(VariantObject::new()).is_object());
        assert!(Variant::Array(vec![]).is_array());
        assert!(Variant::Blob(Blob::new()).is_blob());
        assert!(Variant::Int64(1).is_numeric());
        assert!(Variant::Bool(true).is_numeric());
        assert!(!Variant::String("".into()).is_numeric());
        assert!(Variant::Uint64(1).is_integer());
        assert!(Variant::Bool(true).is_integer());
        assert!(!Variant::Double(1.0).is_integer());
        assert_eq!(VariantType::Object.name(), "object_type");
        assert_eq!(VariantType::Blob.to_string(), "blob_type");
    }

    #[test]
    fn as_int64_conversions() {
        assert_eq!(Variant::Int64(-5).as_int64(), Ok(-5));
        assert_eq!(Variant::Uint64(u64::MAX).as_int64(), Ok(-1));
        assert_eq!(Variant::Double(3.9).as_int64(), Ok(3));
        assert_eq!(Variant::Double(-3.9).as_int64(), Ok(-3));
        assert_eq!(Variant::Bool(true).as_int64(), Ok(1));
        assert_eq!(Variant::Bool(false).as_int64(), Ok(0));
        assert_eq!(Variant::Null.as_int64(), Ok(0));
        assert_eq!(Variant::String("42".into()).as_int64(), Ok(42));
        assert_eq!(Variant::String("-1".into()).as_int64(), Ok(-1));
        // The dialect saturates where the C++ cast is undefined.
        assert_eq!(Variant::Double(1e300).as_int64(), Ok(i64::MAX));
        assert_eq!(Variant::Double(-1e300).as_int64(), Ok(i64::MIN));
        assert_eq!(Variant::Double(f64::NAN).as_int64(), Ok(0));
    }

    #[test]
    fn as_uint64_conversions() {
        assert_eq!(Variant::Uint64(5).as_uint64(), Ok(5));
        assert_eq!(Variant::Int64(-1).as_uint64(), Ok(u64::MAX));
        assert_eq!(Variant::Double(3.9).as_uint64(), Ok(3));
        assert_eq!(Variant::Bool(true).as_uint64(), Ok(1));
        assert_eq!(Variant::Null.as_uint64(), Ok(0));
        assert_eq!(Variant::String("42".into()).as_uint64(), Ok(42));
        // The stream negates an unsigned value modulo 2^64.
        assert_eq!(Variant::String("-1".into()).as_uint64(), Ok(u64::MAX));
        // The dialect saturates where the C++ cast is undefined.
        assert_eq!(Variant::Double(-1.0).as_uint64(), Ok(0));
        assert_eq!(Variant::Double(1e300).as_uint64(), Ok(u64::MAX));
    }

    #[test]
    fn as_double_conversions() {
        assert_eq!(Variant::Double(1.25).as_double(), Ok(1.25));
        assert_eq!(Variant::Int64(3).as_double(), Ok(3.0));
        assert_eq!(Variant::Uint64(4).as_double(), Ok(4.0));
        assert_eq!(Variant::Bool(true).as_double(), Ok(1.0));
        assert_eq!(Variant::Null.as_double(), Ok(0.0));
        assert_eq!(Variant::String("2.5".into()).as_double(), Ok(2.5));
    }

    #[test]
    fn as_bool_conversions() {
        assert_eq!(Variant::Bool(true).as_bool(), Ok(true));
        assert_eq!(Variant::Int64(0).as_bool(), Ok(false));
        assert_eq!(Variant::Int64(-2).as_bool(), Ok(true));
        assert_eq!(Variant::Uint64(0).as_bool(), Ok(false));
        assert_eq!(Variant::Double(0.0).as_bool(), Ok(false));
        assert_eq!(Variant::Double(-0.0).as_bool(), Ok(false));
        assert_eq!(Variant::Double(0.5).as_bool(), Ok(true));
        assert_eq!(Variant::Null.as_bool(), Ok(false));
        assert_eq!(Variant::String("true".into()).as_bool(), Ok(true));
        assert_eq!(Variant::String("false".into()).as_bool(), Ok(false));
        assert_eq!(
            Variant::String("yes".into()).as_bool(),
            Err(VariantError::BoolFromString("yes".to_string()))
        );
    }

    #[test]
    fn as_string_conversions() {
        assert_eq!(Variant::String("text".into()).as_string(), Ok("text".to_string()));
        assert_eq!(Variant::Int64(-2).as_string(), Ok("-2".to_string()));
        assert_eq!(Variant::Uint64(2).as_string(), Ok("2".to_string()));
        assert_eq!(Variant::Bool(false).as_string(), Ok("false".to_string()));
        assert_eq!(Variant::Null.as_string(), Ok(String::new()));
        assert_eq!(Variant::Double(1.5).as_string(), Ok("1.50000000000000000".to_string()));
        assert_eq!(
            Variant::Array(vec![]).as_string(),
            Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "string"
            })
        );
        assert_eq!(
            Variant::Object(VariantObject::new()).as_string(),
            Err(VariantError::BadCast {
                from: VariantType::Object,
                to: "string"
            })
        );
    }

    #[test]
    fn bad_casts_are_distinguishable() {
        assert_eq!(
            Variant::Array(vec![]).as_int64(),
            Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "int64"
            })
        );
        assert_eq!(
            Variant::Object(VariantObject::new()).as_uint64(),
            Err(VariantError::BadCast {
                from: VariantType::Object,
                to: "uint64"
            })
        );
        assert_eq!(
            Variant::Blob(Blob::new()).as_bool(),
            Err(VariantError::BadCast {
                from: VariantType::Blob,
                to: "bool"
            })
        );
        assert_eq!(
            Variant::Int64(1).get_string(),
            Err(VariantError::BadCast {
                from: VariantType::Int64,
                to: "string"
            })
        );
        assert_eq!(
            Variant::Int64(1).get_array(),
            Err(VariantError::BadCast {
                from: VariantType::Int64,
                to: "Array"
            })
        );
        assert!(matches!(
            Variant::Array(vec![]).get_object(),
            Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "Object"
            })
        ));
        assert_eq!(
            Variant::String("x".into()).get_blob(),
            Err(VariantError::BadCast {
                from: VariantType::String,
                to: "Blob"
            })
        );
        assert_eq!(
            Variant::Blob(Blob::new()).as_int64().unwrap_err().message(),
            "Invalid cast from blob_type to int64"
        );
        let parse = Variant::String("nope".into()).as_int64().unwrap_err();
        assert!(matches!(parse, VariantError::Parse(ParseError::Int64)));
        assert_eq!(parse.message(), "Couldn't parse int64_t");
    }

    #[test]
    fn numeric_conversions_truncate_and_wrap() {
        let value = Variant::Uint64(300);
        assert_eq!(u8::from_variant(&value, 1), Ok(44));
        assert_eq!(i8::from_variant(&value, 1), Ok(44));
        let negative = Variant::Int64(-1);
        assert_eq!(u8::from_variant(&negative, 1), Ok(255));
        assert_eq!(u16::from_variant(&negative, 1), Ok(65535));
        assert_eq!(i8::from_variant(&Variant::Int64(130), 1), Ok(-126));
        assert_eq!(
            u64::from_variant(&Variant::String("-1".into()), 1),
            Ok(u64::MAX)
        );
        assert_eq!(
            i64::from_variant(&Variant::Uint64(u64::MAX), 1),
            Ok(-1)
        );
        assert_eq!(f32::from_variant(&Variant::Double(1.5), 1), Ok(1.5));
        assert_eq!(
            Variant::String("9223372036854775808".into()).as_int64(),
            Err(VariantError::Parse(ParseError::Int64))
        );
        assert_eq!(
            Variant::String("18446744073709551616".into()).as_uint64(),
            Err(VariantError::Parse(ParseError::Uint64))
        );
        assert_eq!(
            Variant::String("abc".into()).as_double(),
            Err(VariantError::Parse(ParseError::Double))
        );
    }

    #[test]
    fn nested_arrays_and_objects() {
        let inner = Variant::Array(vec![Variant::Uint64(1), Variant::String("two".into())]);
        let object = object_of(&[("inner", inner), ("flag", Variant::Bool(true))]);
        let root = Variant::Array(vec![Variant::Object(object), Variant::Null]);

        assert_eq!(root.size(), Ok(2));
        let first = root.index_pos(0).unwrap();
        assert!(first.is_object());
        assert_eq!(
            first.index_key("inner").unwrap().index_pos(1).unwrap(),
            &Variant::String("two".into())
        );
        assert!(first.index_key("flag").unwrap().identical(&Variant::Bool(true)));

        let mut root = root;
        if let Ok(items) = root.get_array_mut() {
            items.push(Variant::Int64(3));
        }
        assert_eq!(root.size(), Ok(3));
        let mut object = root.index_pos(0).unwrap().clone();
        if let Ok(map) = object.get_object_mut() {
            let mut mutable = MutableVariantObject::from(&*map);
            mutable.set("extra", Variant::Double(2.0));
            *map = VariantObject::from(mutable);
        }
        assert_eq!(object.index_key("extra"), Ok(&Variant::Double(2.0)));
    }

    #[test]
    fn index_and_size_errors() {
        let array = Variant::Array(vec![Variant::Null]);
        assert_eq!(
            array.index_pos(1),
            Err(VariantError::IndexOutOfBounds { index: 1, len: 1 })
        );
        assert_eq!(
            array.index_key("k"),
            Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "Object"
            })
        );
        let object = Variant::Object(object_of(&[("a", Variant::Uint64(1))]));
        assert_eq!(
            object.index_key("b"),
            Err(VariantError::KeyNotFound {
                key: "b".to_string()
            })
        );
        assert_eq!(object.size(), Err(VariantError::BadCast {
            from: VariantType::Object,
            to: "Array"
        }));
    }

    #[test]
    fn clear_becomes_null() {
        let mut value = Variant::String("x".into());
        value.clear();
        assert!(value.is_null());
    }

    #[test]
    fn equality_follows_the_cpp_operators() {
        // No operand is a string, double, int64 or uint64: both are false.
        assert!(!(Variant::Null == Variant::Null));
        assert_eq!(Variant::Null.try_ne(&Variant::Null), Ok(false));
        assert!(!(Variant::Bool(true) == Variant::Bool(true)));
        assert_eq!(Variant::Bool(true).try_ne(&Variant::Bool(true)), Ok(false));
        assert!(!(Variant::Array(vec![]) == Variant::Array(vec![])));
        // A string converts the other side.
        assert!(Variant::String("1".into()) == Variant::Int64(1));
        assert!(Variant::String("1.00000000000000000".into()) == Variant::Double(1.0));
        // int64 wins over uint64.
        assert!(Variant::Int64(-1) == Variant::Uint64(u64::MAX));
        // double wins over int64.
        assert!(Variant::Double(1.0) == Variant::Int64(1));
        assert_eq!(
            Variant::String("x".into()).try_eq(&Variant::Array(vec![])),
            Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "string"
            })
        );
    }

    #[test]
    fn ordering_methods_follow_the_cpp_operators() {
        assert_eq!(Variant::Int64(1).less_than(&Variant::Int64(2)), Ok(true));
        assert_eq!(Variant::Int64(2).less_than(&Variant::Int64(1)), Ok(false));
        assert_eq!(
            Variant::String("a".into()).less_than(&Variant::Double(1.0)),
            Ok(false)
        );
        assert_eq!(Variant::Uint64(2).greater_than(&Variant::Int64(1)), Ok(true));
        assert_eq!(
            Variant::Uint64(2).less_or_equal(&Variant::Int64(2)),
            Ok(true)
        );
        assert_eq!(
            Variant::Bool(true).less_than(&Variant::Bool(false)),
            Err(VariantError::InvalidOperation {
                operation: "<",
                left: VariantType::Bool,
                right: VariantType::Bool
            })
        );
        assert_eq!(
            Variant::Bool(true).partial_cmp(&Variant::Bool(false)),
            None
        );
        assert_eq!(
            Variant::Int64(1).partial_cmp(&Variant::Int64(2)),
            Some(Ordering::Less)
        );
    }

    #[test]
    fn arithmetic_on_numbers_and_arrays() {
        assert_eq!(Variant::Int64(2).add(&Variant::Int64(3)), Ok(Variant::Int64(5)));
        assert_eq!(Variant::Uint64(2).add(&Variant::Int64(3)), Ok(Variant::Int64(5)));
        assert_eq!(
            Variant::Double(1.5).add(&Variant::Int64(2)),
            Ok(Variant::Double(3.5))
        );
        assert_eq!(
            Variant::String("a".into()).add(&Variant::String("b".into())),
            Ok(Variant::String("ab".into()))
        );
        assert_eq!(
            Variant::Int64(5).sub(&Variant::Uint64(2)),
            Ok(Variant::Int64(3))
        );
        assert_eq!(
            Variant::Int64(5).mul(&Variant::Int64(2)),
            Ok(Variant::Int64(10))
        );
        assert_eq!(
            Variant::Int64(7).div(&Variant::Int64(2)),
            Ok(Variant::Int64(3))
        );
        assert_eq!(
            Variant::Uint64(7).div(&Variant::Uint64(2)),
            Ok(Variant::Uint64(3))
        );
        // Signed arithmetic wraps instead of overflowing.
        assert_eq!(
            Variant::Int64(i64::MAX).add(&Variant::Int64(1)),
            Ok(Variant::Int64(i64::MIN))
        );
        let left = Variant::Array(vec![Variant::Int64(1), Variant::Int64(2)]);
        let right = Variant::Array(vec![Variant::Int64(10)]);
        assert_variant(
            left.add(&right),
            &Variant::Array(vec![Variant::Int64(11), Variant::Int64(2)]),
        );
        assert_variant(
            left.sub(&right),
            &Variant::Array(vec![Variant::Int64(-9), Variant::Int64(2)]),
        );
        assert_variant(
            left.mul(&right),
            &Variant::Array(vec![Variant::Int64(10), Variant::Int64(2)]),
        );
        assert_variant(
            left.div(&right),
            &Variant::Array(vec![Variant::Int64(0), Variant::Int64(2)]),
        );
    }

    #[test]
    fn arithmetic_errors() {
        assert_eq!(
            Variant::Int64(1).div(&Variant::Int64(0)),
            Err(VariantError::DivisionByZero)
        );
        assert_eq!(
            Variant::Double(1.0).div(&Variant::Double(0.0)),
            Err(VariantError::DivisionByZero)
        );
        assert_eq!(
            Variant::Int64(i64::MIN).div(&Variant::Int64(-1)),
            Err(VariantError::DivisionOverflow)
        );
        assert_eq!(
            Variant::Bool(true).add(&Variant::Bool(true)),
            Err(VariantError::InvalidOperation {
                operation: "+",
                left: VariantType::Bool,
                right: VariantType::Bool
            })
        );
        // The C++ recurses forever here; the port reports an error.
        assert_eq!(
            Variant::String("a".into()).sub(&Variant::String("b".into())),
            Err(VariantError::InvalidOperation {
                operation: "-",
                left: VariantType::String,
                right: VariantType::String
            })
        );
        assert_eq!(Variant::Bool(true).not(), Ok(false));
    }

    struct RecordingVisitor {
        seen: RefCell<Vec<String>>,
    }

    impl Visitor for RecordingVisitor {
        fn handle_null(&self) {
            self.seen.borrow_mut().push("null".to_string());
        }
        fn handle_int64(&self, value: i64) {
            self.seen.borrow_mut().push(format!("i64:{value}"));
        }
        fn handle_uint64(&self, value: u64) {
            self.seen.borrow_mut().push(format!("u64:{value}"));
        }
        fn handle_double(&self, value: f64) {
            self.seen.borrow_mut().push(format!("f64:{value}"));
        }
        fn handle_bool(&self, value: bool) {
            self.seen.borrow_mut().push(format!("bool:{value}"));
        }
        fn handle_string(&self, value: &str) {
            self.seen.borrow_mut().push(format!("str:{value}"));
        }
        fn handle_object(&self, value: &VariantObject) {
            self.seen.borrow_mut().push(format!("obj:{}", value.size()));
        }
        fn handle_array(&self, value: &[Variant]) {
            self.seen.borrow_mut().push(format!("arr:{}", value.len()));
        }
    }

    #[test]
    fn visitor_sees_each_kind() {
        let values = [
            Variant::Null,
            Variant::Int64(-1),
            Variant::Uint64(2),
            Variant::Double(1.5),
            Variant::Bool(true),
            Variant::String("s".into()),
            Variant::Object(object_of(&[("k", Variant::Null)])),
            Variant::Array(vec![Variant::Null, Variant::Null]),
        ];
        let visitor = RecordingVisitor {
            seen: RefCell::new(Vec::new()),
        };
        for value in &values {
            value.visit(&visitor).unwrap();
        }
        assert_eq!(
            *visitor.seen.borrow(),
            vec![
                "null",
                "i64:-1",
                "u64:2",
                "f64:1.5",
                "bool:true",
                "str:s",
                "obj:1",
                "arr:2",
            ]
        );
        assert_eq!(
            Variant::Blob(Blob::new()).visit(&visitor),
            Err(VariantError::InvalidType(VariantType::Blob))
        );
    }

    #[test]
    fn string_escaping() {
        assert_eq!(escape_string("plain"), "\"plain\"");
        assert_eq!(escape_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(escape_string("a\\b"), "\"a\\\\b\"");
        assert_eq!(escape_string("a\nb"), "\"a\\nb\"");
        assert_eq!(escape_string("a\tb"), "\"a\\tb\"");
        assert_eq!(escape_string("a\rb"), "\"a\\rb\"");
        assert_eq!(escape_string("a\u{8}b"), "\"a\\bb\"");
        assert_eq!(escape_string("a\u{c}b"), "\"a\\fb\"");
        assert_eq!(escape_string("a\u{1}b"), "\"a\\u0001b\"");
        assert_eq!(escape_string("a\u{1f}b"), "\"a\\u001fb\"");
        // DEL and non-ASCII bytes are printed as they are.
        assert_eq!(escape_string("a\u{7f}b"), "\"a\u{7f}b\"");
        assert_eq!(escape_string("héllo"), "\"héllo\"");
        assert_eq!(escape_string(""), "\"\"");
    }

    #[test]
    fn json_output_formatting() {
        let large = Variant::Int64(i64::from(i32::MAX) + 1);
        let small = Variant::Int64(i32::MIN as i64);
        let negative = Variant::Int64(i64::from(i32::MIN) - 1);
        let unsigned_large = Variant::Uint64(0x1_0000_0000);
        let unsigned_small = Variant::Uint64(0xffff_ffff);
        assert_eq!(
            large
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "\"2147483648\""
        );
        assert_eq!(
            small
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "-2147483648"
        );
        assert_eq!(
            negative
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "\"-2147483649\""
        );
        assert_eq!(
            unsigned_large
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "\"4294967296\""
        );
        assert_eq!(
            unsigned_small
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "4294967295"
        );
        assert_eq!(
            Variant::Double(1.5)
                .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 10)
                .unwrap(),
            "\"1.50000000000000000\""
        );
        assert_eq!(
            Variant::Double(1.5)
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "1.50000000000000000"
        );
        assert_eq!(
            large
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "2147483648"
        );
        assert_eq!(
            Variant::Null
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "null"
        );
        assert_eq!(
            Variant::Bool(true)
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "true"
        );
    }

    #[test]
    fn json_arrays_and_objects() {
        let value = Variant::Array(vec![
            Variant::Object(object_of(&[
                ("a", Variant::Int64(1)),
                ("b", Variant::String("x\"y".into())),
            ])),
            Variant::Null,
        ]);
        assert_eq!(
            value
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "[{\"a\":1,\"b\":\"x\\\"y\"},null]"
        );
    }

    #[test]
    fn json_pretty_printing() {
        let value = Variant::Object(object_of(&[
            (
                "a",
                Variant::Array(vec![Variant::Int64(1), Variant::Int64(2)]),
            ),
            ("b", Variant::String("x".into())),
        ]));
        assert_eq!(
            value
                .to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "{\"a\":[1,2],\"b\":\"x\"}"
        );
        assert_eq!(
            value
                .to_pretty_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": \"x\"\n}"
        );
        assert_eq!(
            Variant::Array(vec![])
                .to_pretty_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "[]"
        );
        assert_eq!(
            Variant::Object(VariantObject::new())
                .to_pretty_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "{}"
        );
    }

    #[test]
    fn json_depth_limit() {
        let nested = Variant::Array(vec![Variant::Array(vec![Variant::Int64(1)])]);
        assert_eq!(
            nested.to_json_string(OutputFormatting::LegacyGenerator, 1),
            Err(VariantError::RecursionDepthExceeded)
        );
        assert_eq!(
            nested.to_json_string(OutputFormatting::LegacyGenerator, 2),
            Err(VariantError::RecursionDepthExceeded)
        );
        assert_eq!(
            nested
                .to_json_string(OutputFormatting::LegacyGenerator, 3)
                .unwrap(),
            "[[1]]"
        );
    }

    #[test]
    fn blob_handling() {
        let blob = Variant::Blob(Blob::from_bytes(vec![b'a']));
        assert_eq!(blob.as_string(), Ok("YQ===".to_string()));
        assert_eq!(
            Variant::Blob(Blob::from_bytes(vec![b'a', b'b'])).as_string(),
            Ok("YWI==".to_string())
        );
        assert_eq!(
            Variant::Blob(Blob::from_bytes(b"abc".to_vec())).as_string(),
            Ok("YWJj=".to_string())
        );
        assert_eq!(Variant::Blob(Blob::new()).as_string(), Ok(String::new()));
        // Strings that end in '=' are base64-decoded; others are raw bytes.
        assert_eq!(
            Variant::String("YQ===".into()).as_blob(),
            Ok(Blob::from_bytes(vec![b'a']))
        );
        assert_eq!(
            Variant::String("YWJj=".into()).as_blob(),
            Ok(Blob::from_bytes(b"abc".to_vec()))
        );
        assert_eq!(
            Variant::String("YWJj".into()).as_blob(),
            Ok(Blob::from_bytes(b"YWJj".to_vec()))
        );
        // Without a trailing '=', a string is taken as raw bytes.
        assert_eq!(
            Variant::String("!!!".into()).as_blob(),
            Ok(Blob::from_bytes(b"!!!".to_vec()))
        );
        // With one, base64 decoding stops at the first non-base64 byte.
        assert_eq!(
            Variant::String("!!=".into()).as_blob(),
            Ok(Blob::new())
        );
        assert_eq!(Variant::Null.as_blob(), Ok(Blob::new()));
        assert_eq!(
            Variant::Object(VariantObject::new()).as_blob(),
            Err(VariantError::BadCast {
                from: VariantType::Object,
                to: "Blob"
            })
        );
        // Numbers expose their union bytes: little-endian on x86-64.
        assert_eq!(
            Variant::Int64(1).as_blob(),
            Ok(Blob::from_bytes(vec![1, 0, 0, 0, 0, 0, 0, 0]))
        );
        assert_eq!(
            Variant::Uint64(0x0102).as_blob(),
            Ok(Blob::from_bytes(vec![2, 1, 0, 0, 0, 0, 0, 0]))
        );
        assert_eq!(
            Variant::Double(1.0).as_blob(),
            Ok(Blob::from_bytes(1.0f64.to_bits().to_le_bytes().to_vec()))
        );
        // Only the initialized byte of the C++ union is well-defined.
        assert_eq!(Variant::Bool(true).as_blob(), Ok(Blob::from_bytes(vec![1])));
        // The JSON form is the escaped base64 string.
        assert_eq!(
            blob.to_json_string(OutputFormatting::LegacyGenerator, 10)
                .unwrap(),
            "\"YQ===\""
        );
        let mut mutable = Variant::Blob(Blob::new());
        mutable
            .get_blob_mut()
            .unwrap()
            .data
            .extend_from_slice(b"abc");
        assert_eq!(mutable.as_string(), Ok("YWJj=".to_string()));
    }

    #[test]
    fn optional_and_vector_conversions() {
        let some: Optional<u64> = Optional::from_value(7);
        assert_eq!(some.to_variant(1), Ok(Variant::Uint64(7)));
        let none: Optional<u64> = Optional::new();
        assert_variant(none.to_variant(1), &Variant::Null);
        assert_eq!(
            none.to_variant(0),
            Err(VariantError::RecursionDepthExceeded)
        );
        let variant = Variant::Uint64(9);
        let round_trip: Optional<u64> = Optional::from_variant(&variant, 1).unwrap();
        assert_eq!(round_trip, Optional::from_value(9));
        let empty: Optional<u64> = Optional::from_variant(&Variant::Null, 0).unwrap();
        assert!(!empty.valid());
        assert_eq!(
            Optional::<u64>::from_variant(&variant, 0),
            Err(VariantError::RecursionDepthExceeded)
        );

        let items = vec![1u64, 2, 3];
        assert_variant(
            items.to_variant(2),
            &Variant::Array(vec![
                Variant::Uint64(1),
                Variant::Uint64(2),
                Variant::Uint64(3),
            ]),
        );
        assert_eq!(
            items.to_variant(0),
            Err(VariantError::RecursionDepthExceeded)
        );
        let nested = vec![vec![1u64]];
        assert_eq!(
            nested.to_variant(1),
            Err(VariantError::RecursionDepthExceeded)
        );
        assert!(nested.to_variant(2).is_ok());
        let converted: Vec<u64> = Vec::from_variant(&items.to_variant(2).unwrap(), 2).unwrap();
        assert_eq!(converted, items);

        // std::pair is a Rust tuple; missing elements keep their defaults.
        let pair = (String::from("k"), 3u64);
        let pair_variant = pair.to_variant(2).unwrap();
        assert_same(
            &pair_variant,
            &Variant::Array(vec![Variant::String("k".into()), Variant::Uint64(3)]),
        );
        let back: (String, u64) = FromVariant::from_variant(&pair_variant, 2).unwrap();
        assert_eq!(back, pair);
        let short = Variant::Array(vec![Variant::String("only".into())]);
        let back: (String, u64) = FromVariant::from_variant(&short, 2).unwrap();
        assert_eq!(back, (String::from("only"), 0));
    }

    #[test]
    fn from_implementations_cover_the_cpp_overloads() {
        assert_eq!(Variant::from(1i8), Variant::Int64(1));
        assert_eq!(Variant::from(1i16), Variant::Int64(1));
        assert_eq!(Variant::from(1i32), Variant::Int64(1));
        assert_eq!(Variant::from(1i64), Variant::Int64(1));
        assert_eq!(Variant::from(1u8), Variant::Uint64(1));
        assert_eq!(Variant::from(1u16), Variant::Uint64(1));
        assert_eq!(Variant::from(1u32), Variant::Uint64(1));
        assert_eq!(Variant::from(1u64), Variant::Uint64(1));
        assert_eq!(Variant::from(1.5f32), Variant::Double(1.5));
        assert_eq!(Variant::from(1.5f64), Variant::Double(1.5));
        assert_same(&Variant::from(true), &Variant::Bool(true));
        assert_eq!(Variant::from("x"), Variant::String("x".into()));
        assert_eq!(Variant::from(String::from("x")), Variant::String("x".into()));
        assert_same(
            &Variant::from(vec![1u64, 2]),
            &Variant::Array(vec![Variant::Uint64(1), Variant::Uint64(2)]),
        );
        assert_eq!(Variant::from(Some(1u64)), Variant::Uint64(1));
        assert_same(&Variant::from(None::<u64>), &Variant::Null);
        assert_eq!(
            Variant::from(Optional::from_value(1u64)),
            Variant::Uint64(1)
        );
        assert_same(&Variant::from(Optional::<u64>::new()), &Variant::Null);
        let original = Variant::String("x".into());
        assert_eq!(Variant::from(&original), original);
    }
}
