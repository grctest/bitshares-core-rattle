//! Port of `libraries/fc/include/fc/optional.hpp`.
//!
//! `fc::optional<T>` is a hand-rolled `boost::optional`-alike: a nullable
//! stack value with `valid()`, `operator*`, `operator->`, `reset()` and
//! assignment from any convertible value. The C++ stores the value in an
//! aligned byte buffer and tracks validity in a separate flag; here the buffer
//! is a plain [`Option<T>`], which has the same observable semantics.
//!
//! Differences forced by Rust:
//!
//! - `operator*`/`operator->` assert `_valid` in C++ (and are undefined
//!   behaviour in release builds). [`Optional`] implements [`Deref`] and
//!   [`DerefMut`], which panic with a message when the value is invalid.
//! - The implicit converting constructors and assignment operators become
//!   [`From`] implementations plus [`Optional::set`].
//! - C++ compares `optional<T>` with any `U` through a free template. Because
//!   of coherence, [`PartialEq`] is implemented only for `Optional<T>` and for
//!   `Optional<T> == T`; [`Optional::contains`] covers the general case.
//! - Moves are ordinary Rust moves: a moved-from `Optional` is simply gone,
//!   and [`Optional::take`] is the explicit way to leave one invalid.

use std::fmt;
use std::hash::Hash;
use std::ops::{Deref, DerefMut, Not};

/// The message of the C++ `assert(_valid)`.
const INVALID_DEREF: &str = "assertion `_valid' failed: optional has no value";

/// `fc::optional<T>`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Optional<T> {
    value: Option<T>,
}

impl<T> Default for Optional<T> {
    /// The default constructor, without requiring `T: Default`.
    fn default() -> Self {
        Optional::new()
    }
}

impl<T> Optional<T> {
    /// The default constructor: an invalid optional.
    pub fn new() -> Self {
        Optional { value: None }
    }

    /// An optional that holds `value`.
    pub fn from_value(value: T) -> Self {
        Optional { value: Some(value) }
    }

    /// `valid()`.
    pub fn valid(&self) -> bool {
        self.value.is_some()
    }

    /// `valid()` under a Rust-style name.
    pub fn is_valid(&self) -> bool {
        self.valid()
    }

    /// `valid()` under the `Option` name.
    pub fn is_some(&self) -> bool {
        self.value.is_some()
    }

    /// `!valid()`.
    pub fn is_none(&self) -> bool {
        self.value.is_none()
    }

    /// `operator bool()`: C++ makes it explicit, so it is a method here.
    pub fn to_bool(&self) -> bool {
        self.valid()
    }

    /// `operator*` without the panic: the stored value, if any.
    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// The mutable `operator*`: the stored value, if any.
    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    /// Convert to the Rust spelling.
    pub fn as_option(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// Convert to the Rust spelling.
    pub fn as_option_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    /// Consume the optional and return the Rust spelling.
    pub fn into_option(self) -> Option<T> {
        self.value
    }

    /// Wrap the Rust spelling.
    pub fn from_option(value: Option<T>) -> Self {
        Optional { value }
    }

    /// `reset()`: drop the value, if any, and become invalid.
    pub fn reset(&mut self) {
        self.value = None;
    }

    /// `operator=(std::nullptr_t)`.
    pub fn clear(&mut self) {
        self.reset();
    }

    /// `operator=(U&&)`: replace the contents with `value`.
    pub fn set(&mut self, value: T) {
        self.value = Some(value);
    }

    /// `operator=(U&&)` that also returns the previous value.
    pub fn replace(&mut self, value: T) -> Option<T> {
        self.value.replace(value)
    }

    /// Move the value out, leaving the optional invalid (as a C++ move does).
    pub fn take(&mut self) -> Option<T> {
        self.value.take()
    }

    /// `operator*`, panicking when invalid.
    pub fn unwrap(self) -> T {
        match self.value {
            Some(value) => value,
            None => panic!("{INVALID_DEREF}"),
        }
    }

    /// `operator*`, panicking with `message` when invalid.
    pub fn expect(self, message: &str) -> T {
        match self.value {
            Some(value) => value,
            None => panic!("{message}"),
        }
    }

    /// `operator*` with a fallback.
    pub fn unwrap_or(self, default: T) -> T {
        self.value.unwrap_or(default)
    }

    /// `operator*` with a lazily computed fallback.
    pub fn unwrap_or_else<F: FnOnce() -> T>(self, f: F) -> T {
        self.value.unwrap_or_else(f)
    }

    /// Convert to a `Result`, as the C++ callers of `*vo` effectively assume.
    pub fn ok_or<E>(self, error: E) -> Result<T, E> {
        self.value.ok_or(error)
    }

    /// `map` over the contained value, keeping invalidity.
    pub fn map<U, F: FnOnce(T) -> U>(self, f: F) -> Optional<U> {
        Optional {
            value: self.value.map(f),
        }
    }

    /// Chain a fallible conversion that itself returns an optional.
    pub fn and_then<U, F: FnOnce(T) -> Optional<U>>(self, f: F) -> Optional<U> {
        match self.value {
            Some(value) => f(value),
            None => Optional::new(),
        }
    }

    /// Keep the value only if it satisfies `predicate`.
    pub fn filter<P: FnOnce(&T) -> bool>(self, predicate: P) -> Optional<T> {
        Optional {
            value: self.value.filter(predicate),
        }
    }

    /// `self` if valid, otherwise `other`.
    pub fn or(self, other: Optional<T>) -> Optional<T> {
        if self.valid() {
            self
        } else {
            other
        }
    }

    /// `self` if valid, otherwise the optional that `f` returns.
    pub fn or_else<F: FnOnce() -> Optional<T>>(self, f: F) -> Optional<T> {
        if self.valid() {
            self
        } else {
            f()
        }
    }

    /// The C++ `operator==(const optional<T>&, const U&)` for one `U`.
    pub fn contains<U>(&self, value: &U) -> bool
    where
        T: PartialEq<U>,
    {
        match &self.value {
            Some(inner) => inner == value,
            None => false,
        }
    }

    /// The C++ `operator!=(const optional<T>&, const U&)` for one `U`.
    pub fn differs<U>(&self, value: &U) -> bool
    where
        T: PartialEq<U>,
    {
        match &self.value {
            Some(inner) => inner != value,
            None => true,
        }
    }
}

impl<T> Deref for Optional<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.get().unwrap_or_else(|| panic!("{INVALID_DEREF}"))
    }
}

impl<T> DerefMut for Optional<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.get_mut().unwrap_or_else(|| panic!("{INVALID_DEREF}"))
    }
}

impl<T> Not for Optional<T> {
    type Output = bool;

    fn not(self) -> bool {
        self.is_none()
    }
}

impl<T> Not for &Optional<T> {
    type Output = bool;

    fn not(self) -> bool {
        self.is_none()
    }
}

impl<T> From<Option<T>> for Optional<T> {
    fn from(value: Option<T>) -> Self {
        Optional { value }
    }
}

impl<T> From<Optional<T>> for Option<T> {
    fn from(value: Optional<T>) -> Self {
        value.value
    }
}

impl<T> From<T> for Optional<T> {
    fn from(value: T) -> Self {
        Optional::from_value(value)
    }
}

impl<T: PartialEq> PartialEq<T> for Optional<T> {
    fn eq(&self, other: &T) -> bool {
        self.contains(other)
    }
}

impl<T: fmt::Display> fmt::Display for Optional<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.value {
            Some(value) => value.fmt(f),
            None => f.write_str("<invalid optional>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_invalid() {
        let value: Optional<u32> = Optional::new();
        assert!(!value.valid());
        assert!(!value.is_valid());
        assert!(value.is_none());
        assert!(!value.is_some());
        assert!(!value.to_bool());
        assert_eq!(value.get(), None);
        assert_eq!(value.as_option(), None);
        assert_eq!(value.into_option(), None);
    }

    #[test]
    fn from_value_is_valid() {
        let value = Optional::from_value(42u32);
        assert!(value.valid());
        assert!(value.is_some());
        assert_eq!(value.get(), Some(&42));
        assert_eq!(value.as_option(), Some(&42));
        assert_eq!(value.into_option(), Some(42));
    }

    #[test]
    fn deref_returns_the_value() {
        let value = Optional::from_value(String::from("hello"));
        assert_eq!(&*value, "hello");
        assert_eq!(value.len(), 5);
    }

    #[test]
    #[should_panic(expected = "optional has no value")]
    fn deref_of_invalid_panics() {
        let value: Optional<u8> = Optional::new();
        let _ = *value;
    }

    #[test]
    fn set_reset_and_replace() {
        let mut value: Optional<u32> = Optional::new();
        value.set(7);
        assert!(value.valid());
        assert_eq!(value.replace(9), Some(7));
        assert_eq!(*value, 9);
        value.reset();
        assert!(!value.valid());
        assert_eq!(value.replace(11), None);
        assert_eq!(*value, 11);
        value.clear();
        assert!(!value.valid());
    }

    #[test]
    fn take_leaves_the_optional_invalid() {
        let mut value = Optional::from_value(vec![1, 2, 3]);
        assert_eq!(value.take(), Some(vec![1, 2, 3]));
        assert!(!value.valid());
        assert_eq!(value.take(), None);
    }

    #[test]
    fn map_and_then_filter() {
        let value = Optional::from_value(4u32);
        assert_eq!(value.map(|v| v * 2), Optional::from_value(8u32));
        let value = Optional::from_value(4u32);
        assert_eq!(
            value.and_then(|v| if v % 2 == 0 { Optional::from_value(v + 1) } else { Optional::new() }),
            Optional::from_value(5u32)
        );
        let value = Optional::from_value(4u32);
        assert_eq!(value.filter(|v| *v > 10), Optional::<u32>::new());
        let value: Optional<u32> = Optional::new();
        assert_eq!(value.map(|v| v * 2), Optional::<u32>::new());
    }

    #[test]
    fn or_and_or_else() {
        let none: Optional<u8> = Optional::new();
        let some = Optional::from_value(3u8);
        assert_eq!(none.clone().or(some.clone()), some);
        assert_eq!(some.clone().or(none.clone()), some);
        assert_eq!(none.clone().or_else(|| Optional::from_value(8)), Optional::from_value(8u8));
        assert_eq!(some.clone().or_else(|| Optional::from_value(8)), some);
    }

    #[test]
    fn comparisons_follow_the_cpp_operators() {
        let none: Optional<u8> = Optional::new();
        let one = Optional::from_value(1u8);
        let two = Optional::from_value(2u8);
        // optional == optional
        assert!(none == Optional::<u8>::new());
        assert!(one == Optional::from_value(1u8));
        assert!(none != one);
        // operator<: two valid values compare, otherwise invalid < valid.
        assert!(none < one);
        assert!(!(one < none));
        assert!(!(none < Optional::<u8>::new()));
        assert!(one < two);
        // The C++ free operator==/!= with a plain value.
        assert!(one == 1u8);
        assert!(!(one == 2u8));
        assert!(one != 2u8);
        assert!(none != 1u8);
        assert!(one.contains(&1u8));
        assert!(none.differs(&1u8));
    }

    #[test]
    fn option_round_trip() {
        let optional: Optional<u16> = Optional::from(Some(5u16));
        assert_eq!(optional.into_option(), Some(5u16));
        let option: Option<u16> = Optional::from_value(6u16).into();
        assert_eq!(option, Some(6u16));
        let empty: Optional<u16> = Optional::from(None::<u16>);
        assert!(!empty.valid());
    }

    #[test]
    fn from_value_like_cpp_converting_constructor() {
        let value: Optional<String> = Optional::from(String::from("text"));
        assert_eq!(value.as_option(), Some(&String::from("text")));
    }
}
