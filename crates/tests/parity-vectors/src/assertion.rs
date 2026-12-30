//! The Boost.Test assertion helpers of `database_fixture.hpp`, as Rust
//! macros.
//!
//! The C++ macros wrap `BOOST_CHECK*` and `BOOST_REQUIRE*`. A Boost `CHECK`
//! records a failure and continues, while a `REQUIRE` aborts the test case.
//! A Rust `#[test]` has no non-fatal failure, so both kinds panic here and the
//! distinction is kept only in the names and the messages. Every macro
//! carries the file and line of its expansion, which is what
//! `GRAPHENE_REQUIRE_THROW` records in the C++.
//!
//! | C++ | Here |
//! |---|---|
//! | `BOOST_CHECK`, `BOOST_REQUIRE` | [`check!`], [`require!`] |
//! | `BOOST_CHECK_EQUAL`, `BOOST_REQUIRE_EQUAL` | [`check_eq!`], [`require_eq!`] |
//! | `BOOST_CHECK_LT` and friends | [`check_lt!`], [`check_le!`], [`check_gt!`], [`check_ge!`] |
//! | `BOOST_CHECK_THROW`, `BOOST_REQUIRE_THROW` | [`check_throw!`], [`require_throw!`] |
//! | `GRAPHENE_REQUIRE_THROW` | [`graphene_require_throw!`] |
//! | `BOOST_FAIL`, `BOOST_ERROR` | [`fail!`] |
//! | `REQUIRE_OP_VALIDATION_SUCCESS` | [`require_op_validation_success!`] |
//! | `REQUIRE_OP_VALIDATION_FAILURE` | [`require_op_validation_failure!`] |
//! | `REQUIRE_EXCEPTION_WITH_TEXT` | [`require_exception_with_text!`] |
//! | `REQUIRE_THROW_WITH_VALUE` | [`require_throw_with_value!`] |
//! | `RESET(v)` | [`reset!`] |
//!
//! "Throws" becomes "returns `Err`": the migration turns C++ exceptions into
//! `Result` values (see `chain_core::database::ChainError`), so the throw
//! macros match on `Err`.

/// Fail with a message, like `BOOST_FAIL`.
#[macro_export]
macro_rules! fail {
    ($($arg:tt)*) => {
        panic!("{}:{}: {}", file!(), line!(), format_args!($($arg)*))
    };
}

/// Like `BOOST_ERROR`: a failure without a value.
#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {
        $crate::fail!($($arg)*)
    };
}

/// Like `BOOST_CHECK`: assert a condition.
#[macro_export]
macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            $crate::fail!("check failed: {}", stringify!($condition));
        }
    };
    ($condition:expr, $($arg:tt)*) => {
        if !$condition {
            $crate::fail!("check failed: {}: {}", stringify!($condition), format_args!($($arg)*));
        }
    };
}

/// Like `BOOST_REQUIRE`: assert a condition (here the same as [`check!`]).
#[macro_export]
macro_rules! require {
    ($condition:expr) => {
        $crate::check!($condition)
    };
    ($condition:expr, $($arg:tt)*) => {
        $crate::check!($condition, $($arg)*)
    };
}

/// Like `BOOST_CHECK_EQUAL`.
#[macro_export]
macro_rules! check_eq {
    ($left:expr, $right:expr $(,)?) => {{
        let left = &$left;
        let right = &$right;
        if !(left == right) {
            $crate::fail!(
                "check equality failed: {} == {}: {:?} != {:?}",
                stringify!($left),
                stringify!($right),
                left,
                right
            );
        }
    }};
    ($left:expr, $right:expr, $($arg:tt)*) => {{
        let left = &$left;
        let right = &$right;
        if !(left == right) {
            $crate::fail!(
                "check equality failed: {} == {}: {:?} != {:?}: {}",
                stringify!($left),
                stringify!($right),
                left,
                right,
                format_args!($($arg)*)
            );
        }
    }};
}

/// Like `BOOST_REQUIRE_EQUAL`.
#[macro_export]
macro_rules! require_eq {
    ($left:expr, $right:expr $(,)?) => {
        $crate::check_eq!($left, $right)
    };
    ($left:expr, $right:expr, $($arg:tt)*) => {
        $crate::check_eq!($left, $right, $($arg)*)
    };
}

/// Like `BOOST_CHECK_LT`.
#[macro_export]
macro_rules! check_lt {
    ($left:expr, $right:expr) => {{
        let left = &$left;
        let right = &$right;
        if !(left < right) {
            $crate::fail!("check failed: {} < {}: {:?} !< {:?}", stringify!($left), stringify!($right), left, right);
        }
    }};
}

/// Like `BOOST_CHECK_LE`.
#[macro_export]
macro_rules! check_le {
    ($left:expr, $right:expr) => {{
        let left = &$left;
        let right = &$right;
        if !(left <= right) {
            $crate::fail!("check failed: {} <= {}: {:?} !<= {:?}", stringify!($left), stringify!($right), left, right);
        }
    }};
}

/// Like `BOOST_CHECK_GT`.
#[macro_export]
macro_rules! check_gt {
    ($left:expr, $right:expr) => {{
        let left = &$left;
        let right = &$right;
        if !(left > right) {
            $crate::fail!("check failed: {} > {}: {:?} !> {:?}", stringify!($left), stringify!($right), left, right);
        }
    }};
}

/// Like `BOOST_CHECK_GE`.
#[macro_export]
macro_rules! check_ge {
    ($left:expr, $right:expr) => {{
        let left = &$left;
        let right = &$right;
        if !(left >= right) {
            $crate::fail!("check failed: {} >= {}: {:?} !>= {:?}", stringify!($left), stringify!($right), left, right);
        }
    }};
}

/// Like `BOOST_CHECK_THROW`: the expression must return `Err`.
#[macro_export]
macro_rules! check_throw {
    ($expr:expr) => {{
        match $expr {
            Err(_) => {}
            Ok(_) => $crate::fail!("expected an error from {}", stringify!($expr)),
        }
    }};
    ($expr:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {{
        match $expr {
            Err($pattern) $(if $guard)? => {}
            #[allow(unreachable_patterns)]
            Err(other) => $crate::fail!(
                "expected {} from {}, got error {:?}",
                stringify!($pattern),
                stringify!($expr),
                other
            ),
            Ok(_) => $crate::fail!(
                "expected {} from {}, got a value",
                stringify!($pattern),
                stringify!($expr)
            ),
        }
    }};
}

/// Like `BOOST_REQUIRE_THROW`.
#[macro_export]
macro_rules! require_throw {
    ($expr:expr $(,)?) => {
        $crate::check_throw!($expr)
    };
    ($expr:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {
        $crate::check_throw!($expr, $pattern $(if $guard)?)
    };
}

/// Like `GRAPHENE_REQUIRE_THROW`: a [`require_throw!`] that names the source
/// location, as the C++ records it in `fc::enable_record_assert_trip`.
#[macro_export]
macro_rules! graphene_require_throw {
    ($expr:expr $(,)?) => {{
        let result = $expr;
        $crate::require_throw!(result)
    }};
    ($expr:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {{
        let result = $expr;
        $crate::require_throw!(result, $pattern $(if $guard)?)
    }};
}

/// Like `REQUIRE_OP_VALIDATION_SUCCESS(op, field, value)`: set a field, check
/// that the operation validates, and restore it.
#[macro_export]
macro_rules! require_op_validation_success {
    ($op:expr, $field:ident, $value:expr) => {{
        let op = &mut $op;
        let temp = op.$field.clone();
        op.$field = $value;
        if let Err(error) = op.validate() {
            $crate::fail!(
                "expected {}.{} = {:?} to validate, got {:?}",
                stringify!($op),
                stringify!($field),
                op.$field,
                error
            );
        }
        op.$field = temp;
    }};
}

/// Like `REQUIRE_OP_VALIDATION_FAILURE_2(op, field, value, exc_type)`.
#[macro_export]
macro_rules! require_op_validation_failure_2 {
    ($op:expr, $field:ident, $value:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {{
        let op = &mut $op;
        let temp = op.$field.clone();
        op.$field = $value;
        let result = op.validate();
        op.$field = temp;
        $crate::require_throw!(result, $pattern $(if $guard)?)
    }};
}

/// Like `REQUIRE_OP_VALIDATION_FAILURE(op, field, value)`.
#[macro_export]
macro_rules! require_op_validation_failure {
    ($op:expr, $field:ident, $value:expr $(,)?) => {
        $crate::require_op_validation_failure_2!($op, $field, $value, _)
    };
}

/// Like `REQUIRE_EXCEPTION_WITH_TEXT(op, exc_text)`: the expression must
/// return `Err` whose `Display` text contains the expected text.
#[macro_export]
macro_rules! require_exception_with_text {
    ($expr:expr, $text:expr $(,)?) => {{
        match $expr {
            Err(error) => {
                let message = format!("{error}");
                if !message.contains($text) {
                    $crate::fail!(
                        "expected an exception containing {:?}, got {:?}",
                        $text,
                        message
                    );
                }
            }
            Ok(_) => $crate::fail!(
                "expected an exception with {:?} but none was returned",
                $text
            ),
        }
    }};
}

/// Like `REQUIRE_THROW_WITH_VALUE_2(op, field, value, exc_type)`.
///
/// The C++ macro writes the modified operation into `trx.operations.back()`
/// and pushes the transaction. A Rust operation is an enum, so the caller
/// passes the wrapper as a path, such as `Operation::AccountCreate`:
///
/// ```ignore
/// require_throw_with_value!(fixture, op, amount, bad_amount, Operation::Transfer);
/// ```
#[macro_export]
macro_rules! require_throw_with_value_2 {
    ($fixture:expr, $op:expr, $($field:ident).+, $value:expr, $wrap:path, $pattern:pat $(if $guard:expr)? $(,)?) => {{
        let fixture = &mut $fixture;
        let mut op = $op.clone();
        op.$($field).+ = $value;
        let mutated = op.clone();
        *fixture
            .trx
            .operations
            .last_mut()
            .expect("an operation is pending in the fixture transaction") = $wrap(mutated);
        $crate::require_throw!(fixture.push_transaction(), $pattern $(if $guard)?)
    }};
}

/// Like `REQUIRE_THROW_WITH_VALUE(op, field, value)`.
#[macro_export]
macro_rules! require_throw_with_value {
    ($fixture:expr, $op:expr, $($field:ident).+, $value:expr, $wrap:path $(,)?) => {
        $crate::require_throw_with_value_2!($fixture, $op, $($field).+, $value, $wrap, _)
    };
}

/// Like `RESET(v)`: assign the default value.
#[macro_export]
macro_rules! reset {
    ($value:expr) => {
        $value = ::core::default::Default::default()
    };
}

#[cfg(test)]
mod tests {
    use protocol::asset::asset::{Asset, ShareType};
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::{AccountId, AssetId};

    fn transfer() -> TransferOperation {
        TransferOperation {
            from: AccountId::new(1).unwrap(),
            to: AccountId::new(2).unwrap(),
            amount: Asset::new(1, AssetId::default()),
            ..TransferOperation::default()
        }
    }

    #[test]
    fn check_and_equality() {
        check!(1 + 1 == 2);
        check_eq!(2 + 2, 4);
        check_lt!(1, 2);
        check_le!(2, 2);
        check_gt!(3, 2);
        check_ge!(3, 3);
        let mut value = 5u32;
        let _ = value;
        reset!(value);
        assert_eq!(value, 0);
    }

    #[test]
    fn throw_macros_match_results() {
        let err: Result<u32, String> = Err("boom".to_string());
        require_throw!(err.clone());
        check_throw!(err.clone(), message if message == "boom");
        require_exception_with_text!(err, "boo");
    }

    #[test]
    #[should_panic]
    fn require_throw_panics_on_ok() {
        let ok: Result<u32, String> = Ok(1);
        require_throw!(ok);
    }

    #[test]
    #[should_panic]
    fn check_throw_panics_on_wrong_message() {
        let err: Result<u32, String> = Err("boom".to_string());
        check_throw!(err, message if message == "other");
    }

    #[test]
    #[should_panic]
    fn require_exception_with_text_panics_on_ok() {
        let ok: Result<u32, String> = Ok(1);
        require_exception_with_text!(ok, "boom");
    }

    #[test]
    fn validation_macros_restore_the_field() {
        let mut op = transfer();
        require_op_validation_success!(op, amount, Asset::new(2, AssetId::default()));
        assert_eq!(op.amount, Asset::new(1, AssetId::default()));
        require_op_validation_failure!(op, amount, Asset::new(0, AssetId::default()));
        assert_eq!(op.amount, Asset::new(1, AssetId::default()));
        require_op_validation_failure_2!(op, amount, Asset::new(0, AssetId::default()), _);
    }

    #[test]
    fn a_negative_transfer_amount_is_rejected() {
        // Just to use ShareType and show the operation's own validation.
        let _: ShareType = ShareType::new(1);
        let mut op = transfer();
        op.amount = Asset::new(-1, AssetId::default());
        assert!(op.validate().is_err());
    }
}
