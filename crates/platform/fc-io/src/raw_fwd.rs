//! Shared vocabulary of the `fc::raw` binary format.
//!
//! Port of the declarations in `libraries/fc/include/fc/io/raw_fwd.hpp`, plus
//! the limits from `libraries/fc/include/fc/config.hpp`:
//!
//! - [`MAX_PACK_DEPTH`] (`FC_PACK_MAX_DEPTH`) bounds how deeply [`Pack`] and
//!   [`Unpack`] recurse, so malformed input cannot exhaust the stack.
//! - [`MAX_PREALLOC_SIZE`] (`FC_MAX_PREALLOC_SIZE`) bounds how much a container
//!   reserves before the input has shown that it really holds that many
//!   elements.
//! - [`MAX_ARRAY_ALLOC_SIZE`] (`MAX_ARRAY_ALLOC_SIZE`) bounds the length of a
//!   byte blob or string that [`Unpack`] accepts.
//!
//! The C++ functions throw `fc::exception`s. Here they return [`Error`], and
//! the byte sinks and sources are `std::io::Write` and `std::io::Read`, so the
//! same code can pack into a [`DataStream`](crate::datastream::DataStream), a
//! `Vec<u8>` or a file.
//!
//! # Writing a protocol type
//!
//! The C++ original reflects over a struct's fields and packs them in
//! declaration order. Rattle has no procedural macros, so a type implements
//! the two traits by hand, and the order of the calls is the wire order:
//!
//! ```
//! use fc_io::raw_fwd::{check_depth, Error, Pack, Unpack};
//! use std::io::{Read, Write};
//!
//! #[derive(Debug, PartialEq)]
//! struct Header {
//!     version: u16,
//!     kind: u8,
//! }
//!
//! impl Pack for Header {
//!     fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
//!         let child = check_depth(depth)?;
//!         self.version.pack(stream, child)?;
//!         self.kind.pack(stream, child)?;
//!         Ok(())
//!     }
//! }
//!
//! impl Unpack for Header {
//!     fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
//!         let child = check_depth(depth)?;
//!         Ok(Header {
//!             version: Unpack::unpack(stream, child)?,
//!             kind: Unpack::unpack(stream, child)?,
//!         })
//!     }
//! }
//! ```
//!
//! Every composite implementation starts with [`check_depth`] and passes the
//! returned child depth to its fields, exactly like the `_max_depth - 1` of the
//! C++ code. Primitives ignore the depth. An enum with a tag implements
//! [`StaticVariant`](crate::raw::StaticVariant) instead, and
//! [`EnumType`](crate::enum_type::EnumType) covers C++'s `fc::enum_type`.
//!
//! The C++ code sometimes decrements twice for one value, because a visitor
//! object nests inside the overload (this happens for `fc::variant` and
//! `static_variant`). This port decrements once per composite, so a value that
//! sits exactly on the limit can be accepted where the C++ rejects it. The
//! limit still bounds the recursion.

use std::fmt;
use std::io;

/// `FC_PACK_MAX_DEPTH`: the default recursion limit of a pack or unpack.
pub const MAX_PACK_DEPTH: u32 = 1000;

/// `FC_MAX_PREALLOC_SIZE`: the most a container reserves up front.
pub const MAX_PREALLOC_SIZE: u64 = 256;

/// `MAX_ARRAY_ALLOC_SIZE`: the largest byte blob or string accepted.
pub const MAX_ARRAY_ALLOC_SIZE: u64 = 1024 * 1024 * 10;

/// The errors that the C++ code raises as `fc::exception`s.
#[derive(Debug)]
pub enum Error {
    /// The underlying stream failed (truncated input, full output buffer).
    Io(io::Error),
    /// `FC_ASSERT(_max_depth > 0)`: the value nests deeper than the limit.
    MaxDepth,
    /// `FC_THROW_EXCEPTION(overflow_exception, "Invalid packed unsigned_int!")`.
    Overflow,
    /// The bool encoding only allows 0 and 1.
    InvalidBool(u8),
    /// `FC_ASSERT(size.value < MAX_ARRAY_ALLOC_SIZE)`.
    ArrayTooLarge { size: u64, max: u64 },
    /// A string's bytes are not valid UTF-8. The C++ `std::string` holds any
    /// bytes; use [`Bytes`](crate::raw::Bytes) for those.
    InvalidUtf8,
    /// A variant tag that the raw format has no case for.
    UnknownVariantType(u8),
    /// `fc::variant` can hold a double, but the raw format cannot encode it.
    DoubleNotSupported,
    /// A `fc::variant` blob, which its visitor cannot pack.
    InvalidVariant,
    /// A static variant tag with no matching alternative.
    UnknownWhich(u64),
    /// The C++ `unpack(Stream&, const T&, uint32_t)`: the value that was read
    /// differs from the one that was expected.
    ValueMismatch,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::MaxDepth => f.write_str("maximum pack depth exceeded"),
            Error::Overflow => f.write_str("Invalid packed unsigned_int!"),
            Error::InvalidBool(byte) => write!(f, "invalid bool byte {byte}"),
            Error::ArrayTooLarge { size, max } => {
                write!(f, "array of {size} bytes is not below the maximum of {max}")
            }
            Error::InvalidUtf8 => f.write_str("string is not valid UTF-8"),
            Error::UnknownVariantType(tag) => write!(f, "Unknown Variant Type {tag}"),
            Error::DoubleNotSupported => {
                f.write_str("the raw variant format cannot hold a double")
            }
            Error::InvalidVariant => f.write_str("Invalid Type / Corrupted Memory"),
            Error::UnknownWhich(which) => write!(f, "unknown static variant tag {which}"),
            Error::ValueMismatch => f.write_str("unpacked value does not match the expected value"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

/// A value that the `fc::raw` format can write.
///
/// The method mirrors the C++ `pack(Stream&, const T&, uint32_t)` overloads.
/// Implementations for composites check the depth, then pass `depth - 1` to
/// everything they write.
pub trait Pack {
    fn pack<W: io::Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error>;
}

/// A value that the `fc::raw` format can read.
///
/// The method mirrors the C++ `unpack(Stream&, T&, uint32_t)` overloads.
pub trait Unpack: Sized {
    fn unpack<R: io::Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error>;
}

/// Check `depth`, and return the depth to pass to nested values.
///
/// This is the `FC_ASSERT(_max_depth > 0)` that the C++ overloads repeat:
/// `Err(Error::MaxDepth)` at zero, `Ok(depth - 1)` otherwise.
pub fn check_depth(depth: u32) -> Result<u32, Error> {
    if depth > 0 {
        Ok(depth - 1)
    } else {
        Err(Error::MaxDepth)
    }
}

/// Check a byte length against [`MAX_ARRAY_ALLOC_SIZE`].
///
/// The C++ assertion is `size < MAX_ARRAY_ALLOC_SIZE`, so exactly the maximum
/// is rejected.
pub fn check_array_size(size: u64) -> Result<(), Error> {
    if size < MAX_ARRAY_ALLOC_SIZE {
        Ok(())
    } else {
        Err(Error::ArrayTooLarge {
            size,
            max: MAX_ARRAY_ALLOC_SIZE,
        })
    }
}

/// The capacity that a container reserves for `size` elements: the size, but
/// no more than [`MAX_PREALLOC_SIZE`].
pub fn prealloc_capacity(size: u64) -> usize {
    size.min(MAX_PREALLOC_SIZE) as usize
}
