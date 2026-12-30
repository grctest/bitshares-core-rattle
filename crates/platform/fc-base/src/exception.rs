//! Port of `libraries/fc/include/fc/exception/exception.hpp` and
//! `libraries/fc/src/exception.cpp`.
//!
//! The C++ exception hierarchy is a virtual-inheritance tree: `fc::exception`
//! at the root, one class per error code, and `unhandled_exception` for
//! third-party throws. Rust has no inheritance, so the tree becomes one
//! [`Exception`] value plus an [`ExceptionKind`] discriminant. A kind carries
//! the same code, C++ class name and default `what` text as its C++ class:
//!
//! | C++ class | [`ExceptionKind`] | code |
//! |---|---|---|
//! | `fc::exception` | `Exception` | 0 |
//! | `fc::unhandled_exception` | `Unhandled` | 1 |
//! | `fc::timeout_exception` | `Timeout` | 2 |
//! | ... | ... | ... |
//!
//! [`ExceptionKind::from_code`] is the port of the C++ `exception_factory`
//! registry: it restores the derived type from the serialized code.
//! `dynamic_rethrow_exception()` cannot rethrow as a different Rust type, so
//! it returns the exception with its kind restored instead; callers match on
//! [`Exception::kind`].
//!
//! ## Log messages
//!
//! `exception.hpp` includes `fc/log/logger.hpp`, but the logger is a separate
//! fc module that is not ported in this crate. The minimal shapes that the
//! exception code actually uses are reproduced here:
//! [`LogLevel`], [`LogContext`] and [`LogMessage`]. They keep the C++
//! `to_string()` formatting and `get_message()` (`fc::format_string` over the
//! message data). The timestamp is stored as microseconds since the epoch
//! (`time_point`'s count) rather than as `fc::time_point`, so that this module
//! does not depend on `fc/time.hpp`; JSON serialization writes that number
//! where the C++ writes an ISO string.
//!
//! ## Deliberate differences
//!
//! - `exception::to_string(log_level)` would shadow [`ToString::to_string`],
//!   so the port keeps `Display` as the C++ `to_string(log_level::info)`
//!   report and names the explicit forms [`Exception::to_string_with_level`]
//!   and [`Exception::to_detail_string`].
//! - `except_str()` needs `boost::current_exception_diagnostic_information`;
//!   Rust has no way to inspect the exception being caught, so it is not
//!   ported. `FC_LOG_AND_RETHROW` and the other catch macros have no Rust
//!   equivalent either: Rust propagates `Result` instead.
//! - `record_assert_trip` is ported with the same output; the global flag is
//!   [`ENABLE_RECORD_ASSERT_TRIP`], an atomic instead of a plain `bool`.
//! - The C++ `std::exception_ptr` inside `unhandled_exception` becomes an
//!   optional boxed [`Exception`] plus the text of a foreign error, because
//!   `std::exception_ptr` can hold any type and has no Rust equivalent.
//! - `to_variant`/`from_variant` are the [`ToVariant`]/[`FromVariant`] traits
//!   of [`crate::variant`].

use crate::string::{format_string, FormatValue};
use crate::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use crate::variant_object::{MutableVariantObject, VariantObject};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

/// `fc::unspecified_exception_code`: for exceptions we threw that don't have
/// an assigned code.
pub const UNSPECIFIED_EXCEPTION_CODE: i64 = 0;
/// `fc::unhandled_exception_code`: for unhandled 3rd party exceptions.
pub const UNHANDLED_EXCEPTION_CODE: i64 = 1;
/// `fc::timeout_exception_code`.
pub const TIMEOUT_EXCEPTION_CODE: i64 = 2;
/// `fc::file_not_found_exception_code`.
pub const FILE_NOT_FOUND_EXCEPTION_CODE: i64 = 3;
/// `fc::parse_error_exception_code`.
pub const PARSE_ERROR_EXCEPTION_CODE: i64 = 4;
/// `fc::invalid_arg_exception_code`.
pub const INVALID_ARG_EXCEPTION_CODE: i64 = 5;
/// `fc::key_not_found_exception_code`.
pub const KEY_NOT_FOUND_EXCEPTION_CODE: i64 = 6;
/// `fc::bad_cast_exception_code`.
pub const BAD_CAST_EXCEPTION_CODE: i64 = 7;
/// `fc::out_of_range_exception_code`.
pub const OUT_OF_RANGE_EXCEPTION_CODE: i64 = 8;
/// `fc::canceled_exception_code`.
pub const CANCELED_EXCEPTION_CODE: i64 = 9;
/// `fc::assert_exception_code`.
pub const ASSERT_EXCEPTION_CODE: i64 = 10;
/// `fc::eof_exception_code`.
pub const EOF_EXCEPTION_CODE: i64 = 11;
/// `fc::std_exception_code`.
pub const STD_EXCEPTION_CODE: i64 = 13;
/// `fc::invalid_operation_exception_code`.
pub const INVALID_OPERATION_EXCEPTION_CODE: i64 = 14;
/// `fc::unknown_host_exception_code`.
pub const UNKNOWN_HOST_EXCEPTION_CODE: i64 = 15;
/// `fc::null_optional_code`.
pub const NULL_OPTIONAL_CODE: i64 = 16;
/// `fc::aes_error_code`.
pub const AES_ERROR_CODE: i64 = 18;
/// `fc::overflow_code`.
pub const OVERFLOW_CODE: i64 = 19;
/// `fc::underflow_code`.
pub const UNDERFLOW_CODE: i64 = 20;
/// `fc::divide_by_zero_code`.
pub const DIVIDE_BY_ZERO_CODE: i64 = 21;
/// `fc::method_not_found_exception_code`.
pub const METHOD_NOT_FOUND_EXCEPTION_CODE: i64 = 22;

/// `fc::log_level`, a scoped enum in C++.
///
/// The numeric values are the C++ enumerators, so `from_value(value())`
/// round-trips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LogLevel {
    /// `log_level::all`.
    All,
    /// `log_level::debug`.
    Debug,
    /// `log_level::info`.
    Info,
    /// `log_level::warn`.
    Warn,
    /// `log_level::error`.
    Error,
    /// `log_level::off`, which is also the default-constructed value.
    #[default]
    Off,
}

impl LogLevel {
    /// The C++ `values` enumerator.
    pub const VALUES: [LogLevel; 6] = [
        LogLevel::All,
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
        LogLevel::Off,
    ];

    /// `operator int()`.
    pub fn value(self) -> i32 {
        match self {
            LogLevel::All => 0,
            LogLevel::Debug => 1,
            LogLevel::Info => 2,
            LogLevel::Warn => 3,
            LogLevel::Error => 4,
            LogLevel::Off => 5,
        }
    }

    /// `log_level(int v)`: any integer maps onto the enum, like the C++ cast.
    pub fn from_value(value: i32) -> Option<LogLevel> {
        LogLevel::VALUES.iter().copied().find(|level| level.value() == value)
    }

    /// The name used by the log-level variant conversion.
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::All => "all",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
            LogLevel::Off => "off",
        }
    }

    /// `from_variant(log_level)`: parse one of the names above.
    pub fn from_str(text: &str) -> Option<LogLevel> {
        LogLevel::VALUES
            .iter()
            .copied()
            .find(|level| level.as_str() == text)
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ToVariant for LogLevel {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.as_str().to_string()))
    }
}

impl FromVariant for LogLevel {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        LogLevel::from_str(&text).ok_or_else(|| VariantError::BadCast {
            from: VariantType::String,
            to: "log_level",
        })
    }
}

/// `fc::log_context`: where and when a log message was generated.
#[derive(Clone, Debug, Default)]
pub struct LogContext {
    /// `get_log_level()`.
    pub level: LogLevel,
    /// `get_file()`.
    pub file: String,
    /// `get_line_number()`.
    pub line: u64,
    /// `get_method()`.
    pub method: String,
    /// `get_thread_name()`.
    pub thread_name: String,
    /// `get_task_name()`.
    pub task_name: String,
    /// `get_host_name()`.
    pub hostname: String,
    /// `get_context()`.
    pub context: String,
    /// `get_timestamp()`, as microseconds since the Unix epoch.
    pub timestamp: i64,
}

impl LogContext {
    /// The default constructor.
    pub fn new() -> Self {
        LogContext::default()
    }

    /// `log_context(log_level, file, line, method)`.
    ///
    /// The file name is reduced to its base name, exactly like
    /// `fc::path(file).filename().generic_string()`.
    pub fn with_location(level: LogLevel, file: &str, line: u64, method: &str) -> Self {
        let file = std::path::Path::new(file)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        LogContext {
            level,
            file,
            line,
            method: method.to_string(),
            thread_name: std::thread::current()
                .name()
                .unwrap_or("")
                .to_string(),
            // fc::thread's current_task_desc() has no std counterpart.
            task_name: "?unnamed?".to_string(),
            timestamp: now_microseconds(),
            ..LogContext::default()
        }
    }

    /// `append_context(s)`: join with `" -> "`, as the C++ does.
    pub fn append_context(&mut self, context: &str) {
        if !self.context.is_empty() {
            self.context.push_str(" -> ");
        }
        self.context.push_str(context);
    }

    /// `log_context::to_string()`: `"thread  file:line method"`.
    pub fn to_string(&self) -> String {
        format!(
            "{}  {}:{} {}",
            self.thread_name, self.file, self.line, self.method
        )
    }
}

impl ToVariant for LogContext {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("level", self.level.to_variant(max_depth)?)
            .set("file", Variant::String(self.file.clone()))
            .set("line", Variant::Uint64(self.line))
            .set("method", Variant::String(self.method.clone()))
            .set("hostname", Variant::String(self.hostname.clone()))
            .set("thread_name", Variant::String(self.thread_name.clone()))
            // The C++ writes an ISO time_point string here.
            .set("timestamp", Variant::Int64(self.timestamp));
        if !self.context.is_empty() {
            object.set("context", Variant::String(self.context.clone()));
        }
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for LogContext {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut context = LogContext {
            level: LogLevel::from_variant(object.index("level")?, max_depth)?,
            file: object.index("file")?.as_string()?,
            line: object.index("line")?.as_uint64()?,
            method: object.index("method")?.as_string()?,
            hostname: object.index("hostname")?.as_string()?,
            thread_name: object.index("thread_name")?.as_string()?,
            timestamp: object.index("timestamp")?.as_int64()?,
            ..LogContext::default()
        };
        if let Some(task_name) = object.get("task_name") {
            context.task_name = task_name.as_string()?;
        }
        if let Some(inner) = object.get("context") {
            context.context = inner.as_string()?;
        }
        Ok(context)
    }
}

/// `fc::log_message`: a format string plus its named arguments.
#[derive(Clone, Debug, Default)]
pub struct LogMessage {
    context: LogContext,
    format: String,
    data: VariantObject,
}

impl LogMessage {
    /// `log_message()`.
    pub fn new() -> Self {
        LogMessage::default()
    }

    /// `log_message(log_context, format, variant_object)`.
    pub fn with_data(
        context: LogContext,
        format: impl Into<String>,
        data: VariantObject,
    ) -> Self {
        LogMessage {
            context,
            format: format.into(),
            data,
        }
    }

    /// `log_message(log_context, format)` with no arguments.
    pub fn with_format(context: LogContext, format: impl Into<String>) -> Self {
        LogMessage::with_data(context, format, VariantObject::new())
    }

    /// `get_context()`.
    pub fn get_context(&self) -> &LogContext {
        &self.context
    }

    /// `get_format()`.
    pub fn get_format(&self) -> &str {
        &self.format
    }

    /// `get_data()`.
    pub fn get_data(&self) -> &VariantObject {
        &self.data
    }

    /// `get_message()`: `fc::format_string(format, data)`.
    pub fn get_message(&self) -> String {
        let args: BTreeMap<String, VariantFormat<'_>> = self
            .data
            .iter()
            .map(|entry| (entry.key().to_string(), VariantFormat(entry.value())))
            .collect();
        format_string(&self.format, &args)
    }
}

/// The `fc::variant` adapter for [`crate::string::FormatValue`].
struct VariantFormat<'a>(&'a Variant);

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
            .to_json_string(
                OutputFormatting::StringifyLargeIntsAndDoubles,
                max_object_depth,
            )
            .ok()
    }
}

impl ToVariant for LogMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("context", self.context.to_variant(max_depth)?)
            .set("format", Variant::String(self.format.clone()))
            .set("data", self.data.to_variant(max_depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for LogMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        Ok(LogMessage {
            context: LogContext::from_variant(object.index("context")?, max_depth)?,
            format: object.index("format")?.as_string()?,
            data: VariantObject::from_variant(object.index("data")?, max_depth)?,
        })
    }
}

/// The C++ class behind a code, used for names, default messages and the
/// factory lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExceptionKind {
    /// `fc::exception`.
    Exception,
    /// `fc::unhandled_exception`.
    Unhandled,
    /// `fc::timeout_exception`.
    Timeout,
    /// `fc::file_not_found_exception`.
    FileNotFound,
    /// `fc::parse_error_exception`.
    ParseError,
    /// `fc::invalid_arg_exception`.
    InvalidArg,
    /// `fc::key_not_found_exception`.
    KeyNotFound,
    /// `fc::bad_cast_exception`.
    BadCast,
    /// `fc::out_of_range_exception`.
    OutOfRange,
    /// `fc::canceled_exception`.
    Canceled,
    /// `fc::assert_exception`.
    Assert,
    /// `fc::eof_exception`.
    Eof,
    /// `fc::invalid_operation_exception`.
    InvalidOperation,
    /// `fc::unknown_host_exception`.
    UnknownHost,
    /// `fc::null_optional`.
    NullOptional,
    /// `fc::aes_exception`.
    Aes,
    /// `fc::overflow_exception`.
    Overflow,
    /// `fc::underflow_exception`.
    Underflow,
    /// `fc::divide_by_zero_exception`.
    DivideByZero,
    /// `fc::method_not_found_exception`.
    MethodNotFound,
}

impl ExceptionKind {
    /// Every kind, in code order.
    pub const ALL: [ExceptionKind; 20] = [
        ExceptionKind::Exception,
        ExceptionKind::Unhandled,
        ExceptionKind::Timeout,
        ExceptionKind::FileNotFound,
        ExceptionKind::ParseError,
        ExceptionKind::InvalidArg,
        ExceptionKind::KeyNotFound,
        ExceptionKind::BadCast,
        ExceptionKind::OutOfRange,
        ExceptionKind::Canceled,
        ExceptionKind::Assert,
        ExceptionKind::Eof,
        ExceptionKind::InvalidOperation,
        ExceptionKind::UnknownHost,
        ExceptionKind::NullOptional,
        ExceptionKind::Aes,
        ExceptionKind::Overflow,
        ExceptionKind::Underflow,
        ExceptionKind::DivideByZero,
        ExceptionKind::MethodNotFound,
    ];

    /// The `code_value` of the C++ class.
    pub fn code(self) -> i64 {
        match self {
            ExceptionKind::Exception => UNSPECIFIED_EXCEPTION_CODE,
            ExceptionKind::Unhandled => UNHANDLED_EXCEPTION_CODE,
            ExceptionKind::Timeout => TIMEOUT_EXCEPTION_CODE,
            ExceptionKind::FileNotFound => FILE_NOT_FOUND_EXCEPTION_CODE,
            ExceptionKind::ParseError => PARSE_ERROR_EXCEPTION_CODE,
            ExceptionKind::InvalidArg => INVALID_ARG_EXCEPTION_CODE,
            ExceptionKind::KeyNotFound => KEY_NOT_FOUND_EXCEPTION_CODE,
            ExceptionKind::BadCast => BAD_CAST_EXCEPTION_CODE,
            ExceptionKind::OutOfRange => OUT_OF_RANGE_EXCEPTION_CODE,
            ExceptionKind::Canceled => CANCELED_EXCEPTION_CODE,
            ExceptionKind::Assert => ASSERT_EXCEPTION_CODE,
            ExceptionKind::Eof => EOF_EXCEPTION_CODE,
            ExceptionKind::InvalidOperation => INVALID_OPERATION_EXCEPTION_CODE,
            ExceptionKind::UnknownHost => UNKNOWN_HOST_EXCEPTION_CODE,
            ExceptionKind::NullOptional => NULL_OPTIONAL_CODE,
            ExceptionKind::Aes => AES_ERROR_CODE,
            ExceptionKind::Overflow => OVERFLOW_CODE,
            ExceptionKind::Underflow => UNDERFLOW_CODE,
            ExceptionKind::DivideByZero => DIVIDE_BY_ZERO_CODE,
            ExceptionKind::MethodNotFound => METHOD_NOT_FOUND_EXCEPTION_CODE,
        }
    }

    /// The C++ class name, as `BOOST_PP_STRINGIZE` produced it.
    pub fn name(self) -> &'static str {
        match self {
            ExceptionKind::Exception => "exception",
            ExceptionKind::Unhandled => "unhandled_exception",
            ExceptionKind::Timeout => "timeout_exception",
            ExceptionKind::FileNotFound => "file_not_found_exception",
            ExceptionKind::ParseError => "parse_error_exception",
            ExceptionKind::InvalidArg => "invalid_arg_exception",
            ExceptionKind::KeyNotFound => "key_not_found_exception",
            ExceptionKind::BadCast => "bad_cast_exception",
            ExceptionKind::OutOfRange => "out_of_range_exception",
            ExceptionKind::Canceled => "canceled_exception",
            ExceptionKind::Assert => "assert_exception",
            ExceptionKind::Eof => "eof_exception",
            ExceptionKind::InvalidOperation => "invalid_operation_exception",
            ExceptionKind::UnknownHost => "unknown_host_exception",
            ExceptionKind::NullOptional => "null_optional",
            ExceptionKind::Aes => "aes_exception",
            ExceptionKind::Overflow => "overflow_exception",
            ExceptionKind::Underflow => "underflow_exception",
            ExceptionKind::DivideByZero => "divide_by_zero_exception",
            ExceptionKind::MethodNotFound => "method_not_found_exception",
        }
    }

    /// The `what` text that `FC_IMPLEMENT_EXCEPTION` gave the C++ class.
    pub fn what(self) -> &'static str {
        match self {
            ExceptionKind::Exception | ExceptionKind::Unhandled => "unspecified",
            ExceptionKind::Timeout => "Timeout",
            ExceptionKind::FileNotFound => "File Not Found",
            ExceptionKind::ParseError => "Parse Error",
            ExceptionKind::InvalidArg => "Invalid Argument",
            ExceptionKind::KeyNotFound => "Key Not Found",
            ExceptionKind::BadCast => "Bad Cast",
            ExceptionKind::OutOfRange => "Out of Range",
            ExceptionKind::Canceled => "Canceled",
            ExceptionKind::Assert => "Assert Exception",
            ExceptionKind::Eof => "End Of File",
            ExceptionKind::InvalidOperation => "Invalid Operation",
            ExceptionKind::UnknownHost => "Unknown Host",
            ExceptionKind::NullOptional => "null optional",
            ExceptionKind::Aes => "AES error",
            ExceptionKind::Overflow => "Integer Overflow",
            ExceptionKind::Underflow => "Integer Underflow",
            ExceptionKind::DivideByZero => "Integer Divide By Zero",
            ExceptionKind::MethodNotFound => "Method Not Found",
        }
    }

    /// The `exception_factory` lookup: the kind registered for `code`.
    pub fn from_code(code: i64) -> Option<ExceptionKind> {
        ExceptionKind::ALL
            .iter()
            .copied()
            .find(|kind| kind.code() == code)
    }
}

/// `fc::exception`: a code, a name, a `what` text and a stack of log messages.
#[derive(Clone, Debug)]
pub struct Exception {
    code: i64,
    name: String,
    what: String,
    log: Vec<LogMessage>,
    inner: Option<Box<Exception>>,
    inner_message: Option<String>,
}

impl Exception {
    /// `exception()`: code 0, name `"exception"`, what `"unspecified"`.
    pub fn new() -> Self {
        Exception::with_details(
            UNSPECIFIED_EXCEPTION_CODE,
            "exception",
            "unspecified",
        )
    }

    /// `exception(int64_t code, name, what)`.
    pub fn with_details(
        code: i64,
        name: impl Into<String>,
        what: impl Into<String>,
    ) -> Self {
        Exception {
            code,
            name: name.into(),
            what: what.into(),
            log: Vec::new(),
            inner: None,
            inner_message: None,
        }
    }

    /// The value a C++ default constructor of `kind` would build.
    pub fn from_kind(kind: ExceptionKind) -> Self {
        Exception::with_details(kind.code(), kind.name(), kind.what())
    }

    /// Like [`Exception::from_kind`], with a custom `what` text.
    pub fn from_kind_with(kind: ExceptionKind, what: impl Into<String>) -> Self {
        Exception::with_details(kind.code(), kind.name(), what)
    }

    /// `EXCEPTION_TYPE(FC_LOG_MESSAGE(error, message))`: a log message whose
    /// format is `message` and whose data is empty.
    pub fn with_message(kind: ExceptionKind, message: impl Into<String>) -> Self {
        Exception::from_kind_with(kind, message.into())
    }

    /// `FC_THROW_EXCEPTION(kind, format, (key, value)...)`.
    pub fn with_format(
        kind: ExceptionKind,
        format: impl Into<String>,
        data: VariantObject,
    ) -> Self {
        let mut exception = Exception::from_kind(kind);
        exception
            .log
            .push(LogMessage::with_data(LogContext::default(), format, data));
        exception
    }

    /// The constructor that takes already-built log messages.
    pub fn with_log(kind: ExceptionKind, log: Vec<LogMessage>) -> Self {
        let mut exception = Exception::from_kind(kind);
        exception.log = log;
        exception
    }

    /// `unhandled_exception(log_message, std::exception_ptr)`.
    pub fn unhandled(log: Vec<LogMessage>, inner: Option<Exception>) -> Self {
        let mut exception = Exception::with_log(ExceptionKind::Unhandled, log);
        exception.inner = inner.map(Box::new);
        exception
    }

    /// Wrap a foreign error, keeping its text.
    pub fn from_error<E: std::error::Error>(error: &E) -> Self {
        let mut exception = Exception::from_kind(ExceptionKind::Exception);
        exception.inner_message = Some(error.to_string());
        exception
    }

    /// `code()`.
    pub fn code(&self) -> i64 {
        self.code
    }

    /// `name()`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `what()`.
    pub fn what(&self) -> &str {
        &self.what
    }

    /// The kind that this code denotes, if any.
    pub fn kind(&self) -> ExceptionKind {
        ExceptionKind::from_code(self.code).unwrap_or(ExceptionKind::Exception)
    }

    /// `is_type<Kind>()`: true when the code matches `kind`.
    pub fn is_kind(&self, kind: ExceptionKind) -> bool {
        self.code == kind.code()
    }

    /// `get_log()`.
    pub fn get_log(&self) -> &[LogMessage] {
        &self.log
    }

    /// `get_log()` mutably, for `from_variant`.
    pub fn get_log_mut(&mut self) -> &mut Vec<LogMessage> {
        &mut self.log
    }

    /// `append_log(m)`.
    pub fn append_log(&mut self, message: LogMessage) {
        self.log.push(message);
    }

    /// `unhandled_exception::get_inner_exception()`, limited to exceptions of
    /// this crate.
    pub fn get_inner_exception(&self) -> Option<&Exception> {
        self.inner.as_deref()
    }

    /// The text of a wrapped foreign error.
    pub fn get_inner_message(&self) -> Option<&str> {
        self.inner_message.as_deref()
    }

    /// `dynamic_copy_exception()`: the C++ returns a `shared_ptr`; a clone is
    /// the same value with Rust ownership.
    pub fn dynamic_copy_exception(&self) -> Exception {
        self.clone()
    }

    /// `dynamic_rethrow_exception()` without the throw: restore the derived
    /// kind from the code and return it. Callers match on [`Exception::kind`].
    pub fn dynamic_rethrow_exception(&self) -> Exception {
        let kind = self.kind();
        let mut restored = Exception::from_kind_with(kind, self.what.clone());
        restored.log = self.log.clone();
        restored.inner = self.inner.clone();
        restored.inner_message = self.inner_message.clone();
        restored
    }

    /// `exception::to_string(log_level)`: `what`, a colon, then each log
    /// message's format rendered against its data.
    pub fn to_string_with_level(&self, _level: LogLevel) -> String {
        let mut out = String::new();
        out.push_str(&self.what);
        out.push(':');
        for message in &self.log {
            if !message.get_format().is_empty() {
                out.push(' ');
                out.push_str(&message.get_message());
            }
        }
        out
    }

    /// `exception::to_string()` with the default `log_level::info`.
    pub fn message(&self) -> String {
        self.to_string_with_level(LogLevel::Info)
    }

    /// `exception::to_detail_string(log_level)`: the developer report with
    /// code, name, stack and contexts.
    pub fn to_detail_string_with_level(&self, _level: LogLevel) -> String {
        let mut out = String::new();
        match Variant::from(self.code).as_string() {
            Ok(text) => out.push_str(&text),
            Err(_) => out.push_str("<- exception in to_detail_string."),
        }
        out.push(' ');
        out.push_str(&self.name);
        out.push_str(": ");
        out.push_str(&self.what);
        out.push('\n');
        for (index, message) in self.log.iter().enumerate() {
            out.push_str(&message.get_message());
            out.push('\n');
            match message.get_data().to_variant(200) {
                Ok(data) => match data.to_json_string(
                    crate::variant::OutputFormatting::StringifyLargeIntsAndDoubles,
                    200,
                ) {
                    Ok(json) => {
                        out.push_str("    ");
                        out.push_str(&json);
                        out.push('\n');
                    }
                    Err(_) => out.push_str("ERROR: Failed to convert log data to string!\n"),
                },
                Err(_) => out.push_str("ERROR: Failed to convert log data to string!\n"),
            }
            out.push_str("    ");
            out.push_str(&message.get_context().to_string());
            if index + 1 != self.log.len() {
                out.push('\n');
            }
        }
        out
    }

    /// `to_detail_string()` with the default `log_level::all`.
    pub fn to_detail_string(&self) -> String {
        self.to_detail_string_with_level(LogLevel::All)
    }
}

impl Default for Exception {
    fn default() -> Self {
        Exception::new()
    }
}

impl fmt::Display for Exception {
    /// The C++ `to_string(log_level::info)` report.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Exception {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner.as_deref().map(|inner| inner as &dyn std::error::Error)
    }
}

impl ToVariant for Exception {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let mut stack = Vec::with_capacity(self.log.len());
        for message in &self.log {
            stack.push(message.to_variant(max_depth - 1)?);
        }
        let mut object = MutableVariantObject::new();
        object
            .set("code", Variant::Int64(self.code))
            .set("name", Variant::String(self.name.clone()))
            .set("message", Variant::String(self.what.clone()))
            .set("stack", Variant::Array(stack));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for Exception {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let object = value.get_object()?;
        let mut exception = Exception::new();
        if let Some(stack) = object.get("stack") {
            exception.log = Vec::<LogMessage>::from_variant(stack, max_depth - 1)?;
        }
        if let Some(code) = object.get("code") {
            exception.code = code.as_int64()?;
        }
        if let Some(name) = object.get("name") {
            exception.name = name.as_string()?;
        }
        if let Some(message) = object.get("message") {
            exception.what = message.as_string()?;
        }
        Ok(exception)
    }
}

/// The C++ `exception_factory`, without the static registry.
///
/// All kinds of this port are known up front, so [`ExceptionKind::from_code`]
/// is the lookup table. A factory can still be built when a caller wants to
/// restrict or extend the mapping.
#[derive(Clone, Debug, Default)]
pub struct ExceptionFactory {
    registered: BTreeMap<i64, ExceptionKind>,
}

impl ExceptionFactory {
    /// An empty factory.
    pub fn new() -> Self {
        ExceptionFactory::default()
    }

    /// A factory with every built-in kind registered.
    pub fn with_builtins() -> Self {
        let mut factory = ExceptionFactory::new();
        for kind in ExceptionKind::ALL {
            factory.register_exception(kind);
        }
        factory
    }

    /// `register_exception<T>()`, keeping the first registration for a code
    /// like the C++ `assert` does.
    pub fn register_exception(&mut self, kind: ExceptionKind) {
        self.registered.entry(kind.code()).or_insert(kind);
    }

    /// The registered kind for `code`.
    pub fn lookup(&self, code: i64) -> Option<ExceptionKind> {
        self.registered.get(&code).copied()
    }

    /// `rethrow(e)` without the throw: return the exception with its type
    /// restored, or `e` itself when the code is unknown.
    pub fn rethrow(&self, exception: &Exception) -> Exception {
        match self.lookup(exception.code()) {
            Some(kind) => {
                let mut restored = Exception::from_kind_with(kind, exception.what.clone());
                restored.log = exception.log.clone();
                restored.inner = exception.inner.clone();
                restored.inner_message = exception.inner_message.clone();
                restored
            }
            None => exception.clone(),
        }
    }
}

/// `fc::enable_record_assert_trip`.
pub static ENABLE_RECORD_ASSERT_TRIP: AtomicBool = AtomicBool::new(false);

/// The C++ global's value.
pub fn enable_record_assert_trip() -> bool {
    ENABLE_RECORD_ASSERT_TRIP.load(Ordering::Relaxed)
}

/// Set the C++ global.
pub fn set_enable_record_assert_trip(enabled: bool) {
    ENABLE_RECORD_ASSERT_TRIP.store(enabled, Ordering::Relaxed);
}

/// `fc::record_assert_trip(filename, lineno, expr)`: print the failed test as
/// JSON. The C++ catches its own `assert_exception` around the print; the
/// JSON writer here reports errors instead.
pub fn record_assert_trip(filename: &str, lineno: u32, expression: &str) {
    let mut object = MutableVariantObject::new();
    object
        .set("source_file", Variant::String(filename.to_string()))
        .set("source_lineno", Variant::Uint64(u64::from(lineno)))
        .set("expr", Variant::String(expression.to_string()));
    match Variant::Object(object.into_object())
        .to_json_string(crate::variant::OutputFormatting::StringifyLargeIntsAndDoubles, 200)
    {
        Ok(json) => println!("FC_ASSERT triggered:  {json}"),
        Err(_) => println!("ERROR: Failed to convert info to string?!"),
    }
}

/// `fc::throw_assertion_failure(message)` without the throw.
pub fn assertion_failure(message: &str) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// `fc::throw_bad_enum_cast(int64_t, const char*)` without the throw.
pub fn bad_enum_cast_index(index: i64, enumeration: &str) -> Exception {
    Exception::with_format(
        ExceptionKind::BadCast,
        "invalid index '${key}' in enum '${enum}'",
        data(&[("key", Variant::Int64(index)), ("enum", Variant::String(enumeration.to_string()))]),
    )
}

/// `fc::throw_bad_enum_cast(const char*, const char*)` without the throw.
pub fn bad_enum_cast_name(name: &str, enumeration: &str) -> Exception {
    Exception::with_format(
        ExceptionKind::BadCast,
        "invalid name '${key}' in enum '${enum}'",
        data(&[
            ("key", Variant::String(name.to_string())),
            ("enum", Variant::String(enumeration.to_string())),
        ]),
    )
}

/// `fc::assert_optional(is_valid)` without the throw: `true` when valid, a
/// `null_optional` error otherwise.
pub fn assert_optional(is_valid: bool) -> Result<bool, Exception> {
    if is_valid {
        Ok(true)
    } else {
        Err(Exception::from_kind(ExceptionKind::NullOptional))
    }
}

/// The helper that turns `(key, value)` pairs into a [`VariantObject`].
pub fn data(pairs: &[(&str, Variant)]) -> VariantObject {
    let mut object = MutableVariantObject::new();
    for (key, value) in pairs {
        object.push(*key, value.clone());
    }
    object.into_object()
}

/// Microseconds since the Unix epoch, the count of `fc::time_point::now()`.
fn now_microseconds() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_micros() as i64,
        Err(error) => -(error.duration().as_micros() as i64),
    }
}

/// `FC_ASSERT`: on a false condition, return an [`Exception`] from the
/// enclosing `Result`-returning function.
#[macro_export]
macro_rules! fc_assert {
    ($text:expr; $condition:expr) => {
        if !$condition {
            return Err($crate::exception::Exception::with_message(
                $crate::exception::ExceptionKind::Assert,
                $text,
            ));
        }
    };
    ($text:expr; $condition:expr, $($arg:tt)*) => {
        if !$condition {
            return Err($crate::exception::Exception::with_message(
                $crate::exception::ExceptionKind::Assert,
                format!("{}: {}", $text, format!($($arg)*)),
            ));
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_code(kind: ExceptionKind, code: i64) {
        assert_eq!(kind.code(), code);
        assert_eq!(ExceptionKind::from_code(code), Some(kind));
    }

    #[test]
    fn codes_match_the_cpp_enum() {
        assert_code(ExceptionKind::Exception, 0);
        assert_code(ExceptionKind::Unhandled, 1);
        assert_code(ExceptionKind::Timeout, 2);
        assert_code(ExceptionKind::FileNotFound, 3);
        assert_code(ExceptionKind::ParseError, 4);
        assert_code(ExceptionKind::InvalidArg, 5);
        assert_code(ExceptionKind::KeyNotFound, 6);
        assert_code(ExceptionKind::BadCast, 7);
        assert_code(ExceptionKind::OutOfRange, 8);
        assert_code(ExceptionKind::Canceled, 9);
        assert_code(ExceptionKind::Assert, 10);
        assert_code(ExceptionKind::Eof, 11);
        assert_code(ExceptionKind::InvalidOperation, 14);
        assert_code(ExceptionKind::UnknownHost, 15);
        assert_code(ExceptionKind::NullOptional, 16);
        assert_code(ExceptionKind::Aes, 18);
        assert_code(ExceptionKind::Overflow, 19);
        assert_code(ExceptionKind::Underflow, 20);
        assert_code(ExceptionKind::DivideByZero, 21);
        assert_code(ExceptionKind::MethodNotFound, 22);
        // 12 and 17 are skipped by the C++ enum.
        assert_eq!(ExceptionKind::from_code(12), None);
        assert_eq!(ExceptionKind::from_code(17), None);
        assert_eq!(STD_EXCEPTION_CODE, 13);
    }

    #[test]
    fn names_and_default_what_match_the_cpp_macros() {
        assert_eq!(ExceptionKind::Assert.name(), "assert_exception");
        assert_eq!(ExceptionKind::Assert.what(), "Assert Exception");
        assert_eq!(ExceptionKind::NullOptional.name(), "null_optional");
        assert_eq!(ExceptionKind::NullOptional.what(), "null optional");
        assert_eq!(ExceptionKind::DivideByZero.what(), "Integer Divide By Zero");
        assert_eq!(ExceptionKind::Exception.name(), "exception");
        assert_eq!(ExceptionKind::Exception.what(), "unspecified");
        assert_eq!(ExceptionKind::Unhandled.name(), "unhandled_exception");

        let exception = Exception::from_kind(ExceptionKind::Overflow);
        assert_eq!(exception.code(), 19);
        assert_eq!(exception.name(), "overflow_exception");
        assert_eq!(exception.what(), "Integer Overflow");
        assert_eq!(exception.kind(), ExceptionKind::Overflow);
    }

    #[test]
    fn to_string_formats_each_log_message() {
        let mut exception = Exception::from_kind(ExceptionKind::Assert);
        exception.append_log(LogMessage::with_data(
            LogContext::default(),
            "value ${x} is too big",
            data(&[("x", Variant::Int64(12))]),
        ));
        exception.append_log(LogMessage::with_data(
            LogContext::default(),
            "${a} != ${b}",
            data(&[
                ("a", Variant::String("left".to_string())),
                ("b", Variant::String("right".to_string())),
            ]),
        ));
        assert_eq!(
            exception.message(),
            "Assert Exception: value 12 is too big left != right"
        );
        // An empty format contributes nothing, but the colon is always there.
        let empty = Exception::from_kind(ExceptionKind::Timeout);
        assert_eq!(empty.message(), "Timeout:");
    }

    #[test]
    fn to_detail_string_has_the_cpp_layout() {
        let mut exception = Exception::with_details(7, "bad_cast_exception", "Bad Cast");
        exception.append_log(LogMessage::with_data(
            LogContext {
                file: "file.cpp".to_string(),
                line: 42,
                method: "f".to_string(),
                thread_name: "th".to_string(),
                ..LogContext::default()
            },
            "bad ${x}",
            data(&[("x", Variant::Int64(1))]),
        ));
        let detail = exception.to_detail_string();
        assert!(detail.starts_with("7 bad_cast_exception: Bad Cast\n"));
        assert!(detail.contains("bad 1\n"));
        assert!(detail.contains("    {\"x\":1}\n"));
        assert!(detail.ends_with("    th  file.cpp:42 f"));
        let second = Exception::from_kind(ExceptionKind::Eof);
        assert_eq!(second.to_detail_string(), "11 eof_exception: End Of File\n");
    }

    #[test]
    fn log_context_to_string_and_append() {
        let mut context = LogContext::with_location(LogLevel::Info, "/tmp/dir/file.cpp", 7, "main");
        assert_eq!(context.file, "file.cpp");
        assert_eq!(
            context.to_string(),
            format!(
                "{}  file.cpp:7 main",
                std::thread::current().name().unwrap_or("")
            )
        );
        context.append_context("outer");
        context.append_context("inner");
        assert_eq!(context.context, "outer -> inner");
    }

    #[test]
    fn log_level_values_match_the_cpp_enum() {
        assert_eq!(LogLevel::All.value(), 0);
        assert_eq!(LogLevel::Debug.value(), 1);
        assert_eq!(LogLevel::Info.value(), 2);
        assert_eq!(LogLevel::Warn.value(), 3);
        assert_eq!(LogLevel::Error.value(), 4);
        assert_eq!(LogLevel::Off.value(), 5);
        assert_eq!(LogLevel::default(), LogLevel::Off);
        assert_eq!(LogLevel::from_str("warn"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::from_str("nope"), None);
        assert_eq!(LogLevel::from_value(4), Some(LogLevel::Error));
        assert_eq!(LogLevel::from_value(9), None);
        assert_eq!(LogLevel::Info.to_string(), "info");
    }

    #[test]
    fn exception_variant_round_trip() {
        let mut exception = Exception::from_kind(ExceptionKind::KeyNotFound);
        exception.append_log(LogMessage::with_data(
            LogContext {
                level: LogLevel::Warn,
                file: "a.cpp".to_string(),
                line: 3,
                method: "m".to_string(),
                thread_name: "t".to_string(),
                task_name: "task".to_string(),
                hostname: "host".to_string(),
                context: "ctx".to_string(),
                timestamp: 1234,
            },
            "missing ${key}",
            data(&[("key", Variant::String("k".to_string()))]),
        ));
        let variant = exception.to_variant(200).unwrap();
        let restored = Exception::from_variant(&variant, 200).unwrap();
        assert_eq!(restored.code(), exception.code());
        assert_eq!(restored.name(), exception.name());
        assert_eq!(restored.what(), exception.what());
        assert_eq!(restored.get_log().len(), 1);
        assert_eq!(restored.get_log()[0].get_message(), "missing k");
        assert_eq!(restored.get_log()[0].get_context().timestamp, 1234);
        assert_eq!(restored.get_log()[0].get_context().context, "ctx");
        assert_eq!(restored.message(), exception.message());
    }

    #[test]
    fn variant_conversion_checks_depth() {
        let exception = Exception::from_kind(ExceptionKind::Assert);
        assert_eq!(
            exception.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
        let variant = Variant::Object(VariantObject::new());
        assert_eq!(
            Exception::from_variant(&variant, 0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    #[test]
    fn factory_restores_the_kind_by_code() {
        let factory = ExceptionFactory::with_builtins();
        let exception = Exception::with_details(10, "exception", "custom");
        let restored = factory.rethrow(&exception);
        assert_eq!(restored.kind(), ExceptionKind::Assert);
        assert_eq!(restored.what(), "custom");
        assert_eq!(restored.code(), 10);
        assert_eq!(ExceptionFactory::new().rethrow(&exception).name(), "exception");
    }

    #[test]
    fn bad_enum_cast_messages_match_the_cpp() {
        let by_index = bad_enum_cast_index(3, "my_enum");
        assert_eq!(by_index.code(), BAD_CAST_EXCEPTION_CODE);
        assert_eq!(
            by_index.message(),
            "Bad Cast: invalid index '3' in enum 'my_enum'"
        );
        let by_name = bad_enum_cast_name("x", "my_enum");
        assert_eq!(
            by_name.message(),
            "Bad Cast: invalid name 'x' in enum 'my_enum'"
        );
    }

    #[test]
    fn unhandled_and_optional_helpers() {
        let inner = Exception::from_kind(ExceptionKind::ParseError);
        let unhandled = Exception::unhandled(vec![LogMessage::new()], Some(inner.clone()));
        assert_eq!(unhandled.kind(), ExceptionKind::Unhandled);
        assert_eq!(unhandled.get_inner_exception().unwrap().kind(), ExceptionKind::ParseError);
        assert!(assert_optional(true).unwrap());
        assert_eq!(
            assert_optional(false).unwrap_err().kind(),
            ExceptionKind::NullOptional
        );
    }

    #[test]
    fn assert_macro_returns_an_exception() {
        fn fail() -> Result<(), Exception> {
            fc_assert!("1 + 1 == 3"; 1 + 1 == 3);
            Ok(())
        }
        fn fail_with() -> Result<(), Exception> {
            fc_assert!("1 + 1 == 3"; 1 + 1 == 3, "math is broken: {}", 4);
            Ok(())
        }
        fn pass() -> Result<(), Exception> {
            fc_assert!("1 + 1 == 2"; 1 + 1 == 2);
            Ok(())
        }
        assert_eq!(fail().unwrap_err().what(), "1 + 1 == 3");
        assert_eq!(
            fail_with().unwrap_err().what(),
            "1 + 1 == 3: math is broken: 4"
        );
        assert!(pass().is_ok());
    }

    #[test]
    fn record_assert_trip_flag() {
        set_enable_record_assert_trip(true);
        assert!(enable_record_assert_trip());
        set_enable_record_assert_trip(false);
        assert!(!enable_record_assert_trip());
    }
}
