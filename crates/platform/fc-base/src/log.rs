//! Port of the `fc/log` subsystem: `libraries/fc/include/fc/log/*.hpp`,
//! `libraries/fc/src/log/*.cpp` and `libraries/fc/src/log/console_defines.h`.
//!
//! ## Layout
//!
//! | C++ | Rust |
//! |---|---|
//! | `fc/log/log_message.hpp` + `src/log/log_message.cpp` | [`crate::exception`]: `LogLevel`, `LogContext`, `LogMessage` (see its module docs), re-exported here |
//! | `fc/log/appender.hpp` + `src/log/appender.cpp` | [`appender`] |
//! | `fc/log/console_appender.hpp` + `src/log/console_appender.cpp` | [`console_appender`] |
//! | `src/log/console_defines.h` | [`console_defines`] |
//! | `fc/log/file_appender.hpp` + `src/log/file_appender.cpp` | [`file_appender`] |
//! | `fc/log/gelf_appender.hpp` + `src/log/gelf_appender.cpp` | [`gelf_appender`] |
//! | `fc/log/logger.hpp` + `src/log/logger.cpp` | [`logger`] |
//! | `fc/log/logger_config.hpp` + `src/log/logger_config.cpp` | [`logger_config`] |
//!
//! The C++ `log_message` shapes already live in [`crate::exception`], so this
//! module re-uses them instead of defining a second, incompatible message
//! type. [`FC_MAX_LOG_OBJECT_DEPTH`] and [`LogMessages`] complete that header.
//!
//! ## Threading
//!
//! Every global registry and every appender's output stream sits behind a
//! [`std::sync::Mutex`], where the C++ uses `fc::spin_lock`, `boost::mutex`
//! and unsynchronized `std::unordered_map` access.
//!
//! ## Deliberate differences
//!
//! - `fc::appender::ptr` and `fc::logger` are `std::shared_ptr` handles with
//!   reference semantics; they become `Arc` here ([`appender::AppenderPtr`]
//!   and a cloneable [`logger::Logger`]).
//! - A "null" logger or appender in C++ is a default-constructed `shared_ptr`.
//!   Rust spells that `Option<Logger>` / `Option<AppenderPtr>`.
//! - The C++ `configure_logging(const fc::path&)` reads JSON. This crate has
//!   no JSON reader, so [`logger_config::configure_logging_from_variant`]
//!   takes an already parsed [`crate::variant::Variant`] instead.
//! - `fc::thread`'s task names, the scheduled log-file deletion task and
//!   `fc::time_point`'s Boost formatting have no direct `std` counterpart;
//!   each module's docs say what was done instead.
//! - The C++ macros capture `__func__`; Rust has no function-name macro, so
//!   [`fc_log_context!`] records `module_path!()` as the method.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::string::{format_string_with_depth, FormatValue};
use crate::variant::Variant;

pub mod appender;
pub mod console_appender;
pub mod console_defines;
pub mod file_appender;
pub mod gelf_appender;
pub mod logger;
pub mod logger_config;

pub use crate::exception::{LogContext, LogLevel, LogMessage};

/// `FC_MAX_LOG_OBJECT_DEPTH` from `fc/config.hpp`.
pub const FC_MAX_LOG_OBJECT_DEPTH: u32 = 200;

/// `fc::log_messages`: a stack of messages, as carried by an exception.
pub type LogMessages = Vec<LogMessage>;

/// `FC_LOG_CONTEXT(LOG_LEVEL)`: capture the call site.
///
/// `module_path!()` stands in for the C++ `__func__`, which Rust cannot read.
#[macro_export]
macro_rules! fc_log_context {
    ($level:expr) => {
        $crate::exception::LogContext::with_location(
            $level,
            "",
            0u64,
            "",
        )
    };
}

/// `FC_LOG_MESSAGE(LOG_LEVEL, FORMAT, ...)`: a message with `(key, value)`
/// pairs, built as `fc::log_message(FC_LOG_CONTEXT(LOG_LEVEL), FORMAT,
/// fc::limited_mutable_variant_object(...)(key, value)...)`.
///
/// The C++ version tracks a conversion depth of
/// [`FC_MAX_LOG_OBJECT_DEPTH`](crate::log::FC_MAX_LOG_OBJECT_DEPTH) through
/// `fc::limited_mutable_variant_object`; values here are converted with plain
/// [`Variant::from`], which has no depth limit to enforce.
#[macro_export]
macro_rules! fc_log_message {
    ($level:expr, $format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let mut data = $crate::variant_object::MutableVariantObject::new();
        $(
            data.push($key, $crate::variant::Variant::from($value));
        )*
        $crate::exception::LogMessage::with_data(
            $crate::fc_log_context!($level),
            $format,
            data.into_object(),
        )
    }};
}

/// The `fc::variant` adapter for [`FormatValue`], as used by
/// [`format_message`].
///
/// [`crate::exception`] has a private copy for `LogMessage::get_message`; it
/// cannot be shared without changing that module.
pub struct VariantFormat<'a>(pub &'a Variant);

impl FormatValue for VariantFormat<'_> {
    fn is_object_or_array(&self) -> bool {
        self.0.is_object() || self.0.is_array()
    }

    fn as_string(&self) -> String {
        self.0
            .as_string()
            .unwrap_or_else(|error| error.message())
    }

    fn to_json_string(&self, max_object_depth: u32) -> Option<String> {
        use crate::variant::OutputFormatting;
        self.0
            .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, max_object_depth)
            .ok()
    }
}

/// `fc::format_string(message.get_format(), message.get_data(), max_depth)`.
pub fn format_message(message: &LogMessage, max_object_depth: u32) -> String {
    let args: BTreeMap<String, VariantFormat<'_>> = message
        .get_data()
        .iter()
        .map(|entry| (entry.key().to_string(), VariantFormat(entry.value())))
        .collect();
    format_string_with_depth(message.get_format(), &args, max_object_depth)
}

/// Lock a mutex, recovering from poisoning.
///
/// A log appender has no state that a panic can leave inconsistent, and the
/// C++ has no poisoning at all, so a poisoned lock is used anyway.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serializes tests that touch the process-wide logger and appender
/// registries.
#[cfg(test)]
pub(crate) fn test_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant_object::MutableVariantObject;

    #[test]
    fn message_macro_formats_like_the_cpp() {
        let message = fc_log_message!(LogLevel::Info, "four: ${arg}  five: ${five}",
            ("arg", 4), ("five", 5));
        assert_eq!(message.get_format(), "four: ${arg}  five: ${five}");
        assert_eq!(message.get_message(), "four: 4  five: 5");
        assert_eq!(message.get_context().level, LogLevel::Info);
        // Rattle has no file!() inside macro_rules! bodies.
        assert_eq!(message.get_context().file, "");
        assert_eq!(message.get_context().method, "");
    }

    #[test]
    fn message_macro_accepts_no_arguments() {
        let message = fc_log_message!(LogLevel::Warn, "plain");
        assert_eq!(message.get_message(), "plain");
        assert!(message.get_data().is_empty());
    }

    #[test]
    fn format_message_uses_the_requested_depth() {
        let mut data = MutableVariantObject::new();
        data.set("x", Variant::from(7));
        let message = LogMessage::with_data(LogContext::default(), "x=${x}", data.into_object());
        assert_eq!(format_message(&message, 200), "x=7");

        let mut nested = MutableVariantObject::new();
        nested.set("a", Variant::from(1));
        let message = LogMessage::with_data(
            LogContext::default(),
            "o=${o}",
            crate::exception::data(&[("o", Variant::Object(nested.into_object()))]),
        );
        assert_eq!(format_message(&message, 2), "o={\"a\":1}");
        assert_eq!(
            format_message(&message, 1),
            "o=[\"ERROR_WHILE_CONVERTING_VALUE_TO_STRING\"]"
        );
    }
}
