//! Port of `libraries/fc/include/fc/safe.hpp`.
//!
//! `fc::safe<T>` is a wrapper around an integral `T` whose arithmetic checks
//! for overflow, underflow and division by zero, throwing
//! `fc::overflow_exception`, `fc::underflow_exception` or
//! `fc::divide_by_zero_exception`. This port keeps the same checks and the
//! same classification:
//!
//! - a result above `T::MAX` is an overflow;
//! - a result below `T::MIN` is an underflow;
//! - `x / 0` and `x % 0` are divide-by-zero errors;
//! - `T::MIN / -1` and `T::MIN % -1` are overflows;
//! - negating a non-zero unsigned value is an underflow.
//!
//! ## Rust mapping
//!
//! - The C++ constructors and assignment from any integral `V` become
//!   [`Safe::try_from_int`] (the checked form) and `From<T>` (same type).
//!   The C++ throws, so the checked form returns [`SafeError`] and the
//!   operator forms panic with its message.
//! - The operators are the usual Rust traits ([`std::ops::Add`] and
//!   friends), which panic on error exactly where C++ throws. Use the
//!   `checked_*` methods when the error should be handled.
//! - `operator++`/`--` become [`Safe::increment`]/[`Safe::decrement`] and
//!   [`Safe::checked_inc`]/[`Safe::checked_dec`].
//! - The C++ friend comparisons with a bare `T` become [`PartialEq<T>`] and
//!   [`PartialOrd<T>`] for `Safe<T>`; `T == Safe<T>` cannot be a Rust impl
//!   (the orphan rule), so [`Safe::eq_value`] and friends cover it.
//! - `FC_REFLECT_TEMPLATE(safe<T>, (value))` belongs to [`crate::reflect`];
//!   [`Safe::value`] exposes the reflected field.

use crate::exception::{Exception, ExceptionKind};
use std::fmt;
use std::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Rem, RemAssign, Sub, SubAssign};

/// An integer type that [`Safe`] can wrap.
///
/// Implemented for every primitive integer. The methods give the operations
/// that the generic arithmetic needs without an external numeric crate.
pub trait SafeInt:
    Copy + fmt::Debug + fmt::Display + PartialEq + Eq + PartialOrd + Ord + 'static
{
    /// Whether the type is signed.
    const SIGNED: bool;
    /// The minimum value as `i128`.
    const MIN_I128: i128;
    /// The maximum value as `i128`.
    const MAX_I128: i128;
    /// The maximum value as `u128`.
    const MAX_U128: u128;

    /// Widen to `i128` (exact for all supported types).
    fn to_i128(self) -> i128;
    /// Widen to `u128` (exact for all supported types).
    fn to_u128(self) -> u128;
    /// Narrow from `i128`; the caller has already checked the range.
    fn from_i128(value: i128) -> Self;
    /// Narrow from `u128`; the caller has already checked the range.
    fn from_u128(value: u128) -> Self;
    /// The value zero.
    fn zero() -> Self;
    /// The value one.
    fn one() -> Self;
}

macro_rules! impl_safe_int_signed {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl SafeInt for $ty {
                const SIGNED: bool = true;
                const MIN_I128: i128 = <$ty>::MIN as i128;
                const MAX_I128: i128 = <$ty>::MAX as i128;
                const MAX_U128: u128 = <$ty>::MAX as u128;

                fn to_i128(self) -> i128 {
                    self as i128
                }
                fn to_u128(self) -> u128 {
                    self as u128
                }
                fn from_i128(value: i128) -> Self {
                    value as $ty
                }
                fn from_u128(value: u128) -> Self {
                    value as $ty
                }
                fn zero() -> Self {
                    0
                }
                fn one() -> Self {
                    1
                }
            }
        )+
    };
}

macro_rules! impl_safe_int_unsigned {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl SafeInt for $ty {
                const SIGNED: bool = false;
                const MIN_I128: i128 = 0;
                const MAX_I128: i128 = <$ty>::MAX as i128;
                const MAX_U128: u128 = <$ty>::MAX as u128;

                fn to_i128(self) -> i128 {
                    self as i128
                }
                fn to_u128(self) -> u128 {
                    self as u128
                }
                fn from_i128(value: i128) -> Self {
                    value as $ty
                }
                fn from_u128(value: u128) -> Self {
                    value as $ty
                }
                fn zero() -> Self {
                    0
                }
                fn one() -> Self {
                    1
                }
            }
        )+
    };
}

impl_safe_int_signed!(i8, i16, i32, i64, i128, isize);
impl_safe_int_unsigned!(u8, u16, u32, u64, u128, usize);

/// A failed checked operation, the Rust form of the exceptions thrown by
/// `fc::safe<T>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SafeError {
    /// `fc::overflow_exception`.
    Overflow {
        /// The operation that failed, such as `"+"`.
        operation: &'static str,
    },
    /// `fc::underflow_exception`.
    Underflow {
        /// The operation that failed.
        operation: &'static str,
    },
    /// `fc::divide_by_zero_exception`.
    DivideByZero {
        /// The operation that failed, `"/"` or `"%"`.
        operation: &'static str,
    },
}

impl SafeError {
    /// The C++ exception class behind this error.
    pub fn kind(&self) -> ExceptionKind {
        match self {
            SafeError::Overflow { .. } => ExceptionKind::Overflow,
            SafeError::Underflow { .. } => ExceptionKind::Underflow,
            SafeError::DivideByZero { .. } => ExceptionKind::DivideByZero,
        }
    }

    /// The C++ exception's `what` text.
    pub fn message(&self) -> &'static str {
        self.kind().what()
    }

    /// The C++ exception code.
    pub fn code(&self) -> i64 {
        self.kind().code()
    }

    /// The equivalent [`Exception`]. The C++ captured the operands in the log
    /// data; that data is not kept here, so only the class and message are.
    pub fn to_exception(&self) -> Exception {
        Exception::from_kind(self.kind())
    }
}

impl fmt::Display for SafeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for SafeError {}

impl From<SafeError> for Exception {
    fn from(error: SafeError) -> Self {
        error.to_exception()
    }
}

/// `fc::safe<T>`: an integer whose arithmetic is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Safe<T: SafeInt> {
    value: T,
}

impl<T: SafeInt> Safe<T> {
    /// Wrap a value of the same type, the C++ `safe(T)` with no check needed.
    pub fn new(value: T) -> Self {
        Safe { value }
    }

    /// The C++ converting constructor `safe(V)`: check that `V` fits in `T`.
    pub fn try_from_int<V: SafeInt>(value: V) -> Result<Self, SafeError> {
        Ok(Safe {
            value: check::<T, V>(value)?,
        })
    }

    /// The stored value.
    pub fn get(self) -> T {
        self.value
    }

    /// The stored value, by reference.
    pub fn value(&self) -> T {
        self.value
    }

    /// Consume the wrapper.
    pub fn into_inner(self) -> T {
        self.value
    }

    /// `safe<T>::min()`.
    pub fn min() -> Self {
        Safe {
            value: T::from_i128(T::MIN_I128),
        }
    }

    /// `safe<T>::max()`.
    pub fn max() -> Self {
        Safe {
            value: T::from_i128(T::MAX_I128),
        }
    }

    /// Checked `+`.
    pub fn checked_add(self, other: Self) -> Result<Self, SafeError> {
        if T::SIGNED {
            let a = self.value.to_i128();
            let b = other.value.to_i128();
            let result = match a.checked_add(b) {
                Some(result) => result,
                None => {
                    return Err(if b >= 0 {
                        SafeError::Overflow { operation: "+" }
                    } else {
                        SafeError::Underflow { operation: "+" }
                    })
                }
            };
            range_check::<T>(result, "+")
        } else {
            let a = self.value.to_u128();
            let b = other.value.to_u128();
            match a.checked_add(b) {
                Some(result) if result <= T::MAX_U128 => {
                    Ok(Safe::new(T::from_u128(result)))
                }
                _ => Err(SafeError::Overflow { operation: "+" }),
            }
        }
    }

    /// Checked `-`.
    pub fn checked_sub(self, other: Self) -> Result<Self, SafeError> {
        if T::SIGNED {
            let a = self.value.to_i128();
            let b = other.value.to_i128();
            let result = match a.checked_sub(b) {
                Some(result) => result,
                None => {
                    return Err(if b >= 0 {
                        SafeError::Underflow { operation: "-" }
                    } else {
                        SafeError::Overflow { operation: "-" }
                    })
                }
            };
            range_check::<T>(result, "-")
        } else {
            let a = self.value.to_u128();
            let b = other.value.to_u128();
            if b > a {
                return Err(SafeError::Underflow { operation: "-" });
            }
            Ok(Safe::new(T::from_u128(a - b)))
        }
    }

    /// Checked `*`.
    pub fn checked_mul(self, other: Self) -> Result<Self, SafeError> {
        if T::SIGNED {
            let a = self.value.to_i128();
            let b = other.value.to_i128();
            let result = match a.checked_mul(b) {
                Some(result) => result,
                None => {
                    return Err(if (a >= 0) == (b >= 0) {
                        SafeError::Overflow { operation: "*" }
                    } else {
                        SafeError::Underflow { operation: "*" }
                    })
                }
            };
            range_check::<T>(result, "*")
        } else {
            let a = self.value.to_u128();
            let b = other.value.to_u128();
            match a.checked_mul(b) {
                Some(result) if result <= T::MAX_U128 => {
                    Ok(Safe::new(T::from_u128(result)))
                }
                _ => Err(SafeError::Overflow { operation: "*" }),
            }
        }
    }

    /// Checked `/`.
    pub fn checked_div(self, other: Self) -> Result<Self, SafeError> {
        if other.value == T::zero() {
            return Err(SafeError::DivideByZero { operation: "/" });
        }
        if T::SIGNED {
            let a = self.value.to_i128();
            let b = other.value.to_i128();
            if a == T::MIN_I128 && b == -1 {
                return Err(SafeError::Overflow { operation: "/" });
            }
            Ok(Safe::new(T::from_i128(a / b)))
        } else {
            Ok(Safe::new(T::from_u128(
                self.value.to_u128() / other.value.to_u128(),
            )))
        }
    }

    /// Checked `%`.
    pub fn checked_rem(self, other: Self) -> Result<Self, SafeError> {
        if other.value == T::zero() {
            return Err(SafeError::DivideByZero { operation: "%" });
        }
        if T::SIGNED {
            let a = self.value.to_i128();
            let b = other.value.to_i128();
            if a == T::MIN_I128 && b == -1 {
                return Err(SafeError::Overflow { operation: "%" });
            }
            Ok(Safe::new(T::from_i128(a % b)))
        } else {
            Ok(Safe::new(T::from_u128(
                self.value.to_u128() % other.value.to_u128(),
            )))
        }
    }

    /// Checked unary `-`.
    pub fn checked_neg(self) -> Result<Self, SafeError> {
        if T::SIGNED {
            if self.value.to_i128() == T::MIN_I128 {
                return Err(SafeError::Overflow { operation: "-" });
            }
            Ok(Safe {
                value: T::from_i128(-self.value.to_i128()),
            })
        } else if self.value != T::zero() {
            Err(SafeError::Underflow { operation: "-" })
        } else {
            Ok(Safe::new(T::zero()))
        }
    }

    /// The value after `++`, checked.
    pub fn checked_inc(self) -> Result<Self, SafeError> {
        self.checked_add(Safe::new(T::one()))
    }

    /// The value after `--`, checked.
    pub fn checked_dec(self) -> Result<Self, SafeError> {
        self.checked_sub(Safe::new(T::one()))
    }

    /// `operator++`.
    pub fn increment(&mut self) -> Result<(), SafeError> {
        *self = self.checked_inc()?;
        Ok(())
    }

    /// `operator--`.
    pub fn decrement(&mut self) -> Result<(), SafeError> {
        *self = self.checked_dec()?;
        Ok(())
    }

    /// The C++ `operator==(const safe&, T)`.
    pub fn eq_value(&self, value: T) -> bool {
        self.value == value
    }

    /// The C++ `operator!=(const safe&, T)`.
    pub fn ne_value(&self, value: T) -> bool {
        self.value != value
    }

    /// The C++ `operator<(const safe&, T)`.
    pub fn lt_value(&self, value: T) -> bool {
        self.value < value
    }

    /// The C++ `operator<=(const safe&, T)`.
    pub fn le_value(&self, value: T) -> bool {
        self.value <= value
    }

    /// The C++ `operator>(const safe&, T)`.
    pub fn gt_value(&self, value: T) -> bool {
        self.value > value
    }

    /// The C++ `operator>=(const safe&, T)`.
    pub fn ge_value(&self, value: T) -> bool {
        self.value >= value
    }

    /// The C++ `operator==(T, const safe&)`.
    pub fn value_eq(value: T, other: &Self) -> bool {
        value == other.value
    }

    /// The C++ `operator<(T, const safe&)`.
    pub fn value_lt(value: T, other: &Self) -> bool {
        value < other.value
    }

    /// The C++ `operator>(T, const safe&)`.
    pub fn value_gt(value: T, other: &Self) -> bool {
        value > other.value
    }
}

impl<T: SafeInt> Default for Safe<T> {
    /// `safe()`: the value is zero.
    fn default() -> Self {
        Safe::new(T::zero())
    }
}

impl<T: SafeInt> fmt::Display for Safe<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        std::fmt::Display::fmt(&self.value, f)
    }
}

impl<T: SafeInt> From<T> for Safe<T> {
    fn from(value: T) -> Self {
        Safe::new(value)
    }
}

impl<T: SafeInt> PartialEq<T> for Safe<T> {
    fn eq(&self, other: &T) -> bool {
        self.value == *other
    }
}

impl<T: SafeInt> PartialOrd<T> for Safe<T> {
    fn partial_cmp(&self, other: &T) -> Option<std::cmp::Ordering> {
        Some(self.value.cmp(other))
    }
}

/// The range check shared by `+`, `-` and `*`.
fn range_check<T: SafeInt>(value: i128, operation: &'static str) -> Result<Safe<T>, SafeError> {
    if T::SIGNED {
        if value > T::MAX_I128 {
            return Err(SafeError::Overflow { operation });
        }
        if value < T::MIN_I128 {
            return Err(SafeError::Underflow { operation });
        }
    } else if value < 0 {
        return Err(SafeError::Underflow { operation });
    } else if value as u128 > T::MAX_U128 {
        return Err(SafeError::Overflow { operation });
    }
    Ok(Safe::new(T::from_i128(value)))
}

/// The four-way check of the C++ converting constructor.
fn check<T: SafeInt, V: SafeInt>(value: V) -> Result<T, SafeError> {
    if T::SIGNED {
        if V::SIGNED {
            let value = value.to_i128();
            if value > T::MAX_I128 {
                return Err(SafeError::Overflow { operation: "check" });
            }
            if value < T::MIN_I128 {
                return Err(SafeError::Underflow { operation: "check" });
            }
            Ok(T::from_i128(value))
        } else {
            let value = value.to_u128();
            if value > T::MAX_U128 {
                return Err(SafeError::Overflow { operation: "check" });
            }
            Ok(T::from_u128(value))
        }
    } else if V::SIGNED {
        let value = value.to_i128();
        if value < 0 {
            return Err(SafeError::Underflow { operation: "check" });
        }
        if value as u128 > T::MAX_U128 {
            return Err(SafeError::Overflow { operation: "check" });
        }
        Ok(T::from_i128(value))
    } else {
        let value = value.to_u128();
        if value > T::MAX_U128 {
            return Err(SafeError::Overflow { operation: "check" });
        }
        Ok(T::from_u128(value))
    }
}

macro_rules! impl_safe_operator {
    ($trait:ident, $method:ident, $assign_trait:ident, $assign_method:ident, $checked:ident) => {
        impl<T: SafeInt> $trait for Safe<T> {
            type Output = Safe<T>;

            fn $method(self, other: Self) -> Self::Output {
                self.$checked(other)
                    .unwrap_or_else(|error| panic!("{}", error))
            }
        }

        impl<T: SafeInt> $assign_trait for Safe<T> {
            fn $assign_method(&mut self, other: Self) {
                *self = (*self).$checked(other)
                    .unwrap_or_else(|error| panic!("{}", error));
            }
        }
    };
}

impl_safe_operator!(Add, add, AddAssign, add_assign, checked_add);
impl_safe_operator!(Sub, sub, SubAssign, sub_assign, checked_sub);
impl_safe_operator!(Mul, mul, MulAssign, mul_assign, checked_mul);
impl_safe_operator!(Div, div, DivAssign, div_assign, checked_div);
impl_safe_operator!(Rem, rem, RemAssign, rem_assign, checked_rem);

impl<T: SafeInt> Neg for Safe<T> {
    type Output = Safe<T>;

    fn neg(self) -> Self::Output {
        self.checked_neg()
            .unwrap_or_else(|error| panic!("{}", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construction_checks_the_cpp_four_ways() {
        assert_eq!(Safe::<u8>::try_from_int(255u16).unwrap().get(), 255);
        assert_eq!(
            Safe::<u8>::try_from_int(256u16).unwrap_err(),
            SafeError::Overflow { operation: "check" }
        );
        assert_eq!(
            Safe::<u8>::try_from_int(-1i8).unwrap_err(),
            SafeError::Underflow { operation: "check" }
        );
        assert_eq!(Safe::<i8>::try_from_int(-128i16).unwrap().get(), -128);
        assert_eq!(
            Safe::<i8>::try_from_int(128u16).unwrap_err(),
            SafeError::Overflow { operation: "check" }
        );
        assert_eq!(
            Safe::<i8>::try_from_int(-129i16).unwrap_err(),
            SafeError::Underflow { operation: "check" }
        );
        assert_eq!(
            Safe::<u64>::try_from_int(-1i32).unwrap_err(),
            SafeError::Underflow { operation: "check" }
        );
        assert_eq!(
            Safe::<i64>::try_from_int(u64::MAX).unwrap_err(),
            SafeError::Overflow { operation: "check" }
        );
        assert_eq!(Safe::<u128>::try_from_int(u128::MAX).unwrap().get(), u128::MAX);
        assert_eq!(
            Safe::<i128>::try_from_int(u128::MAX).unwrap_err(),
            SafeError::Overflow { operation: "check" }
        );
        assert_eq!(Safe::<u8>::default(), Safe::new(0));
        assert_eq!(Safe::<u8>::min(), Safe::new(0));
        assert_eq!(Safe::<u8>::max(), Safe::new(255));
        assert_eq!(Safe::<i8>::min(), Safe::new(-128));
    }

    #[test]
    fn addition_overflow_and_underflow() {
        let max = Safe::new(255u8);
        assert_eq!(
            max.checked_add(Safe::new(1)).unwrap_err(),
            SafeError::Overflow { operation: "+" }
        );
        let min = Safe::new(-128i8);
        assert_eq!(
            min.checked_add(Safe::new(-1)).unwrap_err(),
            SafeError::Underflow { operation: "+" }
        );
        assert_eq!(
            Safe::new(127i8).checked_add(Safe::new(1)).unwrap_err(),
            SafeError::Overflow { operation: "+" }
        );
        assert_eq!(Safe::new(2u8).checked_add(Safe::new(3)).unwrap().get(), 5);
        assert_eq!(Safe::new(-2i8).checked_add(Safe::new(3)).unwrap().get(), 1);
        // i128 boundary
        assert_eq!(
            Safe::new(i128::MAX).checked_add(Safe::new(1)).unwrap_err(),
            SafeError::Overflow { operation: "+" }
        );
        assert_eq!(
            Safe::new(i128::MIN).checked_add(Safe::new(-1)).unwrap_err(),
            SafeError::Underflow { operation: "+" }
        );
    }

    #[test]
    fn subtraction_overflow_and_underflow() {
        assert_eq!(
            Safe::new(0u8).checked_sub(Safe::new(1)).unwrap_err(),
            SafeError::Underflow { operation: "-" }
        );
        assert_eq!(
            Safe::new(-128i8).checked_sub(Safe::new(1)).unwrap_err(),
            SafeError::Underflow { operation: "-" }
        );
        assert_eq!(
            Safe::new(127i8).checked_sub(Safe::new(-1)).unwrap_err(),
            SafeError::Overflow { operation: "-" }
        );
        assert_eq!(Safe::new(10u8).checked_sub(Safe::new(3)).unwrap().get(), 7);
        assert_eq!(Safe::new(3i8).checked_sub(Safe::new(5)).unwrap().get(), -2);
        assert_eq!(
            Safe::new(i128::MIN).checked_sub(Safe::new(1)).unwrap_err(),
            SafeError::Underflow { operation: "-" }
        );
        assert_eq!(
            Safe::new(i128::MAX).checked_sub(Safe::new(-1)).unwrap_err(),
            SafeError::Overflow { operation: "-" }
        );
    }

    #[test]
    fn multiplication_overflow_and_underflow() {
        assert_eq!(
            Safe::new(16u8).checked_mul(Safe::new(16)).unwrap_err(),
            SafeError::Overflow { operation: "*" }
        );
        assert_eq!(
            Safe::new(-128i8).checked_mul(Safe::new(2)).unwrap_err(),
            SafeError::Underflow { operation: "*" }
        );
        assert_eq!(
            Safe::new(127i8).checked_mul(Safe::new(2)).unwrap_err(),
            SafeError::Overflow { operation: "*" }
        );
        assert_eq!(
            Safe::new(-128i8).checked_mul(Safe::new(-1)).unwrap_err(),
            SafeError::Overflow { operation: "*" }
        );
        assert_eq!(Safe::new(6u8).checked_mul(Safe::new(7)).unwrap().get(), 42);
        assert_eq!(Safe::new(-6i8).checked_mul(Safe::new(7)).unwrap().get(), -42);
        assert_eq!(
            Safe::new(i128::MAX).checked_mul(Safe::new(2)).unwrap_err(),
            SafeError::Overflow { operation: "*" }
        );
        assert_eq!(
            Safe::new(i128::MIN).checked_mul(Safe::new(2)).unwrap_err(),
            SafeError::Underflow { operation: "*" }
        );
    }

    #[test]
    fn division_and_remainder() {
        assert_eq!(
            Safe::new(1u8).checked_div(Safe::new(0)).unwrap_err(),
            SafeError::DivideByZero { operation: "/" }
        );
        assert_eq!(
            Safe::new(1i8).checked_rem(Safe::new(0)).unwrap_err(),
            SafeError::DivideByZero { operation: "%" }
        );
        assert_eq!(
            Safe::new(i8::MIN).checked_div(Safe::new(-1)).unwrap_err(),
            SafeError::Overflow { operation: "/" }
        );
        assert_eq!(
            Safe::new(i8::MIN).checked_rem(Safe::new(-1)).unwrap_err(),
            SafeError::Overflow { operation: "%" }
        );
        assert_eq!(Safe::new(7u8).checked_div(Safe::new(2)).unwrap().get(), 3);
        assert_eq!(Safe::new(-7i8).checked_div(Safe::new(2)).unwrap().get(), -3);
        assert_eq!(Safe::new(-7i8).checked_rem(Safe::new(2)).unwrap().get(), -1);
    }

    #[test]
    fn negation() {
        assert_eq!(Safe::new(5i8).checked_neg().unwrap().get(), -5);
        assert_eq!(
            Safe::new(i8::MIN).checked_neg().unwrap_err(),
            SafeError::Overflow { operation: "-" }
        );
        assert_eq!(Safe::new(0u8).checked_neg().unwrap().get(), 0);
        assert_eq!(
            Safe::new(1u8).checked_neg().unwrap_err(),
            SafeError::Underflow { operation: "-" }
        );
        assert_eq!((-Safe::new(3i16)).get(), -3);
    }

    #[test]
    fn increments_and_decrements() {
        let mut value = Safe::new(1u8);
        value.increment().unwrap();
        assert_eq!(value.get(), 2);
        value.decrement().unwrap();
        assert_eq!(value.get(), 1);
        assert_eq!(Safe::new(255u8).increment().unwrap_err(), SafeError::Overflow { operation: "+" });
        assert_eq!(Safe::new(0u8).decrement().unwrap_err(), SafeError::Underflow { operation: "-" });
        assert_eq!(Safe::new(2i8).checked_inc().unwrap().get(), 3);
        assert_eq!(Safe::new(2i8).checked_dec().unwrap().get(), 1);
    }

    #[test]
    fn assignment_operators() {
        let mut value = Safe::new(10u8);
        value += Safe::new(5);
        value -= Safe::new(3);
        value *= Safe::new(2);
        value /= Safe::new(4);
        value %= Safe::new(5);
        assert_eq!(value.get(), 1);
    }

    #[test]
    #[should_panic]
    fn operators_panic_like_the_cpp_throw() {
        let _ = Safe::new(255u8) + Safe::new(1);
    }

    #[test]
    #[should_panic]
    fn division_by_zero_panics_like_the_cpp_throw() {
        let _ = Safe::new(1u8) / Safe::new(0);
    }

    #[test]
    fn comparisons_with_values() {
        let value = Safe::new(5u8);
        assert!(value == 5u8);
        assert!(value != 6u8);
        assert!(value < 6u8);
        assert!(value <= 5u8);
        assert!(value > 4u8);
        assert!(value >= 5u8);
        assert!(value.eq_value(5));
        assert!(value.ne_value(4));
        assert!(value.lt_value(6));
        assert!(value.le_value(5));
        assert!(value.gt_value(4));
        assert!(value.ge_value(5));
        assert!(Safe::value_eq(5u8, &value));
        assert!(Safe::value_lt(4u8, &value));
        assert!(Safe::value_gt(6u8, &value));
        assert!(Safe::new(1u8) < Safe::new(2u8));
    }

    #[test]
    fn errors_reach_the_exception_module() {
        let error = Safe::new(255u8).checked_add(Safe::new(1)).unwrap_err();
        assert_eq!(error.code(), 19);
        assert_eq!(error.kind(), ExceptionKind::Overflow);
        assert_eq!(error.message(), "Integer Overflow");
        assert_eq!(error.to_string(), "Integer Overflow");
        assert_eq!(error.to_exception().name(), "overflow_exception");
        let error = Safe::new(1u8).checked_div(Safe::new(0)).unwrap_err();
        assert_eq!(error.code(), 21);
        assert_eq!(error.message(), "Integer Divide By Zero");
        let error = Safe::new(0u8).checked_sub(Safe::new(1)).unwrap_err();
        assert_eq!(error.code(), 20);
        assert_eq!(error.message(), "Integer Underflow");
    }
}
