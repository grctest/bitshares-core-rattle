//! Port of `libraries/fc/include/fc/io/varint.hpp` (the `unsigned_int` type).
//!
//! The C++ type is an implicit-converting wrapper around `uint64_t`. In Rattle
//! it is an explicit newtype with `From`/`Into` conversions, which keeps the
//! same values on the wire while making conversions visible.

use std::hash::Hash;

/// A variable-length unsigned integer, as encoded by `fc::raw`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnsignedInt(pub u64);

impl UnsignedInt {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for UnsignedInt {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<u32> for UnsignedInt {
    fn from(value: u32) -> Self {
        Self(value as u64)
    }
}

impl From<UnsignedInt> for u64 {
    fn from(value: UnsignedInt) -> Self {
        value.0
    }
}

impl PartialEq<u64> for UnsignedInt {
    fn eq(&self, other: &u64) -> bool {
        self.0 == *other
    }
}

impl PartialEq<UnsignedInt> for u64 {
    fn eq(&self, other: &UnsignedInt) -> bool {
        *self == other.0
    }
}

impl PartialOrd<u64> for UnsignedInt {
    fn partial_cmp(&self, other: &u64) -> Option<std::cmp::Ordering> {
        self.0.partial_cmp(other)
    }
}

impl PartialOrd<UnsignedInt> for u64 {
    fn partial_cmp(&self, other: &UnsignedInt) -> Option<std::cmp::Ordering> {
        self.partial_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn converts_and_compares() {
        let v = UnsignedInt::from(42u64);
        assert_eq!(u64::from(v), 42);
        assert_eq!(v, 42u64);
        assert_eq!(42u64, v);
        assert!(v < 43u64);
        assert!(UnsignedInt::from(1u32) < UnsignedInt::from(2u64));
    }

    #[test]
    fn hashes_like_the_value() {
        let mut map = HashMap::new();
        map.insert(UnsignedInt::from(7u64), "seven");
        assert_eq!(map.get(&UnsignedInt::from(7u64)), Some(&"seven"));
    }
}
