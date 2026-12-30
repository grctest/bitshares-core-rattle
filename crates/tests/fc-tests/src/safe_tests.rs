//! Port of `libraries/fc/tests/safe_tests.cpp`.
//!
//! Boost suite `fc`, case `safe_test`: construction checks, arithmetic,
//! division, remainder, negation, increment/decrement and comparisons of
//! `fc::safe<T>`.
//!
//! The C++ throws `fc::overflow_exception`, `fc::underflow_exception` and
//! `fc::divide_by_zero_exception`; the port's [`Safe`] returns a
//! [`SafeError`], whose [`kind`](SafeError::kind) is checked against the same
//! exception class [`ExceptionKind`]. The C++ mixed operators (`int op
//! safe<T>`, `safe<T> op int`) exist only as `safe<T> op int` in the port, so
//! each such check is written in the direction the port provides.

use fc_base::exception::ExceptionKind;
use fc_base::safe::{Safe, SafeError, SafeInt};

fn expect_err<T: SafeInt>(result: Result<Safe<T>, SafeError>, kind: ExceptionKind) {
    let error = result.err().expect("expected an error");
    assert_eq!(error.kind(), kind);
}

fn expect_unit_err(result: Result<(), SafeError>, kind: ExceptionKind) {
    let error = result.err().expect("expected an error");
    assert_eq!(error.kind(), kind);
}

#[test]
fn safe_test() {
    assert_eq!(Safe::new(-128i8).value(), -128);
    assert_eq!(Safe::new(0i8).value(), 0);
    assert_eq!(Safe::new(127i8).value(), 127);

    assert_eq!(Safe::new(0u8).value(), 0u8);
    assert_eq!(Safe::new(255u8).value(), 255u8);

    expect_err(Safe::<i8>::try_from_int(128i32), ExceptionKind::Overflow);
    expect_err(Safe::<i8>::try_from_int(128i16), ExceptionKind::Overflow);

    expect_err(Safe::<i8>::try_from_int(-129i32), ExceptionKind::Underflow);
    expect_err(Safe::<i8>::try_from_int(-129i16), ExceptionKind::Underflow);

    assert_eq!(Safe::<i8>::try_from_int(127u16).unwrap().value(), 127);

    expect_err(Safe::<i8>::try_from_int(128u16), ExceptionKind::Overflow);

    expect_err(Safe::<u16>::try_from_int(-1i32), ExceptionKind::Underflow);
    expect_err(Safe::<u16>::try_from_int(-1i16), ExceptionKind::Underflow);

    assert_eq!(Safe::<u8>::try_from_int(255u16).unwrap().value(), 255u8);

    expect_err(Safe::<u8>::try_from_int(256i16), ExceptionKind::Overflow);
    expect_err(Safe::<u8>::try_from_int(256u16), ExceptionKind::Overflow);

    expect_err(Safe::<u16>::try_from_int(u32::MAX), ExceptionKind::Overflow);

    assert_eq!(Safe::<i8>::min().value(), -128);
    assert_eq!(Safe::<i8>::max().value(), 127);

    assert_eq!(Safe::<u8>::min().value(), 0u8);
    assert_eq!(Safe::<u8>::max().value(), 255u8);

    assert_eq!(Safe::new(100i8).checked_add(Safe::new(27i8)).unwrap().value(), 127);
    assert_eq!(Safe::new(-100i8).checked_add(Safe::new(-28i8)).unwrap().value(), -128);

    expect_err(Safe::new(100i8).checked_add(Safe::new(28i8)), ExceptionKind::Overflow);
    // The C++ also checks `safe(100) + 28` and `100 + safe(28)`; the port has
    // one operator, so both are this same checked call.
    expect_err(Safe::new(100i8).checked_add(Safe::new(28i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(100i8).checked_add(Safe::new(28i8)), ExceptionKind::Overflow);

    expect_err(Safe::new(-100i8).checked_add(Safe::new(-29i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-100i8).checked_add(Safe::new(-29i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-100i8).checked_add(Safe::new(-29i8)), ExceptionKind::Underflow);

    assert_eq!(Safe::new(100i8).checked_sub(Safe::new(-27i8)).unwrap().value(), 127);
    assert_eq!(Safe::new(-100i8).checked_sub(Safe::new(28i8)).unwrap().value(), -128);

    expect_err(Safe::new(100i8).checked_sub(Safe::new(-28i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(100i8).checked_sub(Safe::new(-28i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(100i8).checked_sub(Safe::new(-28i8)), ExceptionKind::Overflow);

    expect_err(Safe::new(-100i8).checked_sub(Safe::new(29i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-100i8).checked_sub(Safe::new(29i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-100i8).checked_sub(Safe::new(29i8)), ExceptionKind::Underflow);

    assert_eq!(Safe::new(10i8).checked_mul(Safe::new(11i8)).unwrap().value(), 110);
    assert_eq!(Safe::new(-10i8).checked_mul(Safe::new(-11i8)).unwrap().value(), 110);
    assert_eq!(Safe::new(-2i8).checked_mul(Safe::new(64i8)).unwrap().value(), -128);
    assert_eq!(Safe::new(2i8).checked_mul(Safe::new(-64i8)).unwrap().value(), -128);

    assert_eq!(Safe::new(0i8).checked_mul(Safe::new(0i8)).unwrap().value(), 0);
    assert_eq!(Safe::new(0i8).checked_mul(Safe::new(127i8)).unwrap().value(), 0);
    assert_eq!(Safe::new(0i8).checked_mul(Safe::new(-128i8)).unwrap().value(), 0);
    assert_eq!(Safe::new(127i8).checked_mul(Safe::new(0i8)).unwrap().value(), 0);
    assert_eq!(Safe::new(-128i8).checked_mul(Safe::new(0i8)).unwrap().value(), 0);

    expect_err(Safe::new(100i8).checked_mul(Safe::new(2i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(100i8).checked_mul(Safe::new(2i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(2i8).checked_mul(Safe::new(100i8)), ExceptionKind::Overflow);

    expect_err(Safe::new(100i8).checked_mul(Safe::new(-2i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(2i8).checked_mul(Safe::new(-100i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(2i8).checked_mul(Safe::new(-100i8)), ExceptionKind::Underflow);

    expect_err(Safe::new(-100i8).checked_mul(Safe::new(-2i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(-2i8).checked_mul(Safe::new(-100i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(-2i8).checked_mul(Safe::new(-100i8)), ExceptionKind::Overflow);

    expect_err(Safe::new(-128i8).checked_mul(Safe::new(-1i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(-1i8).checked_mul(Safe::new(-128i8)), ExceptionKind::Overflow);
    expect_err(Safe::new(-1i8).checked_mul(Safe::new(-128i8)), ExceptionKind::Overflow);

    expect_err(Safe::new(-100i8).checked_mul(Safe::new(2i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-2i8).checked_mul(Safe::new(100i8)), ExceptionKind::Underflow);
    expect_err(Safe::new(-2i8).checked_mul(Safe::new(100i8)), ExceptionKind::Underflow);

    assert_eq!(Safe::new(100i8).checked_div(Safe::new(11i8)).unwrap().value(), 100i8 / 11);
    assert_eq!(Safe::new(-100i8).checked_div(Safe::new(-11i8)).unwrap().value(), (-100i8) / (-11));
    assert_eq!(Safe::new(100i8).checked_div(Safe::new(-11i8)).unwrap().value(), 100i8 / (-11));
    assert_eq!(Safe::new(-100i8).checked_div(Safe::new(11i8)).unwrap().value(), (-100i8) / 11);

    assert_eq!(Safe::new(-127i8).checked_div(Safe::new(-1i8)).unwrap().value(), (-127i8) / (-1));
    assert_eq!(Safe::new(-128i8).checked_div(Safe::new(-3i8)).unwrap().value(), (-128i8) / (-3));

    expect_err(Safe::new(0i8).checked_div(Safe::new(0i8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(127i8).checked_div(Safe::new(0i8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(-128i8).checked_div(Safe::new(0i8)), ExceptionKind::DivideByZero);

    expect_err(Safe::new(-128i8).checked_div(Safe::new(-1i8)), ExceptionKind::Overflow);

    assert_eq!(Safe::new(100u8).checked_div(Safe::new(11u8)).unwrap().value(), 100u8 / 11);
    assert_eq!(Safe::new(0u8).checked_div(Safe::new(255u8)).unwrap().value(), 0u8);

    expect_err(Safe::new(0u8).checked_div(Safe::new(0u8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(128u8).checked_div(Safe::new(0u8)), ExceptionKind::DivideByZero);

    assert_eq!(Safe::new(100i8).checked_rem(Safe::new(11i8)).unwrap().value(), 100i8 % 11);
    assert_eq!(Safe::new(-100i8).checked_rem(Safe::new(-11i8)).unwrap().value(), (-100i8) % (-11));
    assert_eq!(Safe::new(100i8).checked_rem(Safe::new(-11i8)).unwrap().value(), 100i8 % (-11));
    assert_eq!(Safe::new(-100i8).checked_rem(Safe::new(11i8)).unwrap().value(), (-100i8) % 11);

    assert_eq!(Safe::new(-127i8).checked_rem(Safe::new(-1i8)).unwrap().value(), (-127i8) % (-1));
    assert_eq!(Safe::new(-128i8).checked_rem(Safe::new(-3i8)).unwrap().value(), (-128i8) % (-3));

    expect_err(Safe::new(0i8).checked_rem(Safe::new(0i8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(127i8).checked_rem(Safe::new(0i8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(-128i8).checked_rem(Safe::new(0i8)), ExceptionKind::DivideByZero);

    expect_err(Safe::new(-128i8).checked_rem(Safe::new(-1i8)), ExceptionKind::Overflow);

    assert_eq!(Safe::new(100u8).checked_rem(Safe::new(11u8)).unwrap().value(), 100u8 % 11);
    assert_eq!(Safe::new(0u8).checked_rem(Safe::new(255u8)).unwrap().value(), 0u8);

    expect_err(Safe::new(0u8).checked_rem(Safe::new(0u8)), ExceptionKind::DivideByZero);
    expect_err(Safe::new(128u8).checked_rem(Safe::new(0u8)), ExceptionKind::DivideByZero);

    // BOOST_CHECK( -100 == -safe<int8_t>( 100 ) );
    assert_eq!(-Safe::new(100i8), Safe::new(-100i8));
    assert_eq!((-Safe::new(100i8)).value(), -100i8);
    // BOOST_CHECK( safe<int8_t>( 0 ) == -safe<int8_t>( 0 ) );
    assert_eq!((-Safe::new(0i8)).value(), 0i8);
    // BOOST_CHECK( 100 == -safe<int8_t>( -100 ) );
    assert_eq!((-Safe::new(-100i8)).value(), 100i8);
    expect_err(Safe::new(-128i8).checked_neg(), ExceptionKind::Overflow);

    // BOOST_CHECK( safe<uint8_t>( 0 ) == -safe<uint8_t>( 0 ) );
    assert_eq!((-Safe::new(0u8)).value(), 0u8);
    expect_err(Safe::new(1u8).checked_neg(), ExceptionKind::Underflow);

    let mut si = Safe::new(0i8);

    si = si.checked_add(Safe::new(1i8)).unwrap();
    assert_eq!(si.value(), 1);
    si.increment().unwrap();
    assert_eq!(si.value(), 2);
    let post = si.value();
    si.increment().unwrap();
    assert_eq!(post, 2);
    assert_eq!(si.value(), 3);

    si = si.checked_mul(Safe::new(5i8)).unwrap();
    assert_eq!(si.value(), 15);

    si = si.checked_div(Safe::new(2i8)).unwrap();
    assert_eq!(si.value(), 7);

    si = si.checked_rem(Safe::new(4i8)).unwrap();
    assert_eq!(si.value(), 3);

    si = si.checked_sub(Safe::new(1i8)).unwrap();
    assert_eq!(si.value(), 2);
    si.decrement().unwrap();
    assert_eq!(si.value(), 1);
    let post = si.value();
    si.decrement().unwrap();
    assert_eq!(post, 1);
    assert_eq!(si.value(), 0);

    si = Safe::new(127i8);

    expect_err(si.checked_add(Safe::new(1i8)), ExceptionKind::Overflow);
    expect_unit_err(si.increment(), ExceptionKind::Overflow);
    expect_unit_err(si.increment(), ExceptionKind::Overflow);
    expect_err(si.checked_mul(Safe::new(2i8)), ExceptionKind::Overflow);
    expect_err(si.checked_mul(Safe::new(-2i8)), ExceptionKind::Underflow);
    assert_eq!(si.value(), 127);

    si = Safe::new(-128i8);

    expect_err(si.checked_sub(Safe::new(1i8)), ExceptionKind::Underflow);
    expect_unit_err(si.decrement(), ExceptionKind::Underflow);
    expect_unit_err(si.decrement(), ExceptionKind::Underflow);
    expect_err(si.checked_mul(Safe::new(-1i8)), ExceptionKind::Overflow);
    expect_err(si.checked_div(Safe::new(-1i8)), ExceptionKind::Overflow);
    expect_err(si.checked_rem(Safe::new(-1i8)), ExceptionKind::Overflow);
    expect_err(si.checked_div(Safe::new(0i8)), ExceptionKind::DivideByZero);
    expect_err(si.checked_rem(Safe::new(0i8)), ExceptionKind::DivideByZero);
    assert_eq!(si.value(), -128);

    let mut su = Safe::new(0u8);

    su = su.checked_add(Safe::new(1u8)).unwrap();
    assert_eq!(su.value(), 1u8);
    su.increment().unwrap();
    assert_eq!(su.value(), 2u8);
    let post = su.value();
    su.increment().unwrap();
    assert_eq!(post, 2u8);
    assert_eq!(su.value(), 3u8);

    su = su.checked_mul(Safe::new(5u8)).unwrap();
    assert_eq!(su.value(), 15u8);

    su = su.checked_div(Safe::new(2u8)).unwrap();
    assert_eq!(su.value(), 7u8);

    su = su.checked_rem(Safe::new(4u8)).unwrap();
    assert_eq!(su.value(), 3u8);

    su = su.checked_sub(Safe::new(1u8)).unwrap();
    assert_eq!(su.value(), 2u8);
    su.decrement().unwrap();
    assert_eq!(su.value(), 1u8);
    let post = su.value();
    su.decrement().unwrap();
    assert_eq!(post, 1u8);
    assert_eq!(su.value(), 0u8);

    expect_err(su.checked_sub(Safe::new(1u8)), ExceptionKind::Underflow);
    expect_unit_err(su.decrement(), ExceptionKind::Underflow);
    expect_unit_err(su.decrement(), ExceptionKind::Underflow);
    assert_eq!(su.value(), 0u8);

    su = Safe::new(255u8);

    expect_err(su.checked_add(Safe::new(1u8)), ExceptionKind::Overflow);
    expect_unit_err(su.increment(), ExceptionKind::Overflow);
    expect_unit_err(su.increment(), ExceptionKind::Overflow);
    expect_err(su.checked_mul(Safe::new(2u8)), ExceptionKind::Overflow);
    // su *= (-2) converts -2 through safe's checking constructor.
    expect_err(Safe::<u8>::try_from_int(-2i32), ExceptionKind::Underflow);
    expect_err(su.checked_div(Safe::new(0u8)), ExceptionKind::DivideByZero);
    expect_err(su.checked_rem(Safe::new(0u8)), ExceptionKind::DivideByZero);
    assert_eq!(su.value(), 255u8);

    assert!(Safe::new(1i8) != Safe::new(2i8));
    // The C++ writes `1 != safe(2)`; only `safe != int` exists here.
    assert!(Safe::new(2i8) != 1i8);
    assert!(Safe::new(1i8) != 2i8);

    assert!(Safe::new(1i8) <= Safe::new(2i8));
    // The C++ writes `1 <= safe(2)`; only `safe <= int` exists here.
    assert!(Safe::new(1i8) <= 2i8);
    assert!(Safe::new(1i8) <= 2i8);

    assert!(Safe::new(1i8) < Safe::new(2i8));
    assert!(Safe::new(1i8) < 2i8);
    assert!(Safe::new(1i8) < 2i8);

    assert!(Safe::new(3i8) >= Safe::new(2i8));
    assert!(Safe::new(3i8) >= 2i8);
    assert!(Safe::new(3i8) >= 2i8);

    assert!(Safe::new(3i8) > Safe::new(2i8));
    assert!(Safe::new(3i8) > 2i8);
    assert!(Safe::new(3i8) > 2i8);
}
