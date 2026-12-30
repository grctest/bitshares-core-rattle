//! Port of `libraries/fc/include/fc/io/enum_type.hpp`.
//!
//! The C++ `fc::enum_type<IntType, EnumType>` wraps an enum so that it can be
//! serialized as an integer of a chosen width, but still converts implicitly
//! to the enum. Rust has no implicit conversions, so:
//!
//! - [`EnumType`] keeps both parameters (`EnumType<u8, MyEnum>`) and a public
//!   `value` field, as the C++ struct does;
//! - [`IntEnum`] is the conversion pair (`IntType -> EnumType` and back) that
//!   the C++ gets from `static_cast`. Implement it by hand for each enum;
//! - `From` covers construction, and `into_inner` / `into_int` take it apart.
//!
//! The `to_variant`/`from_variant` conversions of the C++ header belong to
//! `fc::variant`, which is not ported here; only the raw packing is.

use crate::raw_fwd::{check_depth, Error, Pack, Unpack};
use std::io::{Read, Write};
use std::marker::PhantomData;

/// The conversions between an enum and the integer that represents it on the
/// wire.
///
/// The C++ code casts with `static_cast`, which accepts any value. A Rust enum
/// can only hold valid variants, so `from_int` decides what to do with a value
/// that has no variant: return a fallback variant, add an `Unknown(IntType)`
/// variant, or panic. This is exactly the choice that the C++ leaves
/// undefined for an out-of-range tag.
pub trait IntEnum<I>: Sized {
    fn from_int(value: I) -> Self;
    fn to_int(&self) -> I;
}

/// `fc::enum_type<IntType, EnumType>`: an enum that packs as `IntType`.
///
/// `IntType` is a marker only; it is the type that [`IntEnum`] converts to.
/// `#[derive]` adds bounds on it, which every integer type satisfies.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnumType<I, E> {
    pub value: E,
    _int: PhantomData<I>,
}

impl<I, E> EnumType<I, E> {
    pub const fn new(value: E) -> Self {
        Self {
            value,
            _int: PhantomData,
        }
    }

    pub fn into_inner(self) -> E {
        self.value
    }
}

impl<I, E> From<E> for EnumType<I, E> {
    fn from(value: E) -> Self {
        Self::new(value)
    }
}

impl<I, E: IntEnum<I>> EnumType<I, E> {
    /// The C++ `explicit operator IntType()`.
    pub fn into_int(self) -> I {
        self.value.to_int()
    }
}

impl<I, E> Pack for EnumType<I, E>
where
    I: Pack,
    E: IntEnum<I>,
{
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        self.value.to_int().pack(stream, child)
    }
}

impl<I, E> Unpack for EnumType<I, E>
where
    I: Unpack,
    E: IntEnum<I>,
{
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        Ok(EnumType::new(E::from_int(I::unpack(stream, child)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::{pack, unpack};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    #[repr(u8)]
    enum Color {
        Red = 1,
        Green = 2,
        Blue = 3,
    }

    impl IntEnum<u8> for Color {
        fn from_int(value: u8) -> Self {
            match value {
                1 => Color::Red,
                2 => Color::Green,
                _ => Color::Blue,
            }
        }

        fn to_int(&self) -> u8 {
            *self as u8
        }
    }

    impl IntEnum<i32> for Color {
        fn from_int(value: i32) -> Self {
            match value {
                1 => Color::Red,
                2 => Color::Green,
                _ => Color::Blue,
            }
        }

        fn to_int(&self) -> i32 {
            *self as i32
        }
    }

    #[test]
    fn packs_as_the_integer_with_the_chosen_width() {
        let narrow: EnumType<u8, Color> = EnumType::new(Color::Green);
        assert_eq!(pack(&narrow).unwrap(), vec![2]);

        let wide: EnumType<i32, Color> = EnumType::new(Color::Green);
        assert_eq!(pack(&wide).unwrap(), vec![2, 0, 0, 0]);
    }

    #[test]
    fn round_trips_both_widths() {
        let narrow: EnumType<u8, Color> = unpack(&[3]).unwrap();
        assert_eq!(narrow.value, Color::Blue);
        assert_eq!(narrow.into_int(), 3);

        let wide: EnumType<i32, Color> = unpack(&[1, 0, 0, 0]).unwrap();
        assert_eq!(wide.value, Color::Red);
        assert_eq!(wide.into_inner(), Color::Red);
    }

    #[test]
    fn unknown_tags_follow_from_int() {
        let value: EnumType<u8, Color> = unpack(&[9]).unwrap();
        assert_eq!(value.value, Color::Blue);
    }

    #[test]
    fn conversions_and_ordering_work() {
        let value: EnumType<u8, Color> = Color::Green.into();
        assert_eq!(value, EnumType::new(Color::Green));
        let red: EnumType<u8, Color> = EnumType::new(Color::Red);
        let green: EnumType<u8, Color> = EnumType::new(Color::Green);
        assert!(red < green);

        let mut set = std::collections::BTreeSet::new();
        set.insert(EnumType::<u8, Color>::new(Color::Blue));
        set.insert(EnumType::<u8, Color>::new(Color::Red));
        assert_eq!(set.len(), 2);
    }
}
