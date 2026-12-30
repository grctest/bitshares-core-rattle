//! Port of `libraries/fc/include/fc/log/logger.hpp` and
//! `libraries/fc/src/log/logger.cpp`.
//!
//! A [`Logger`] is a named, cloneable handle to shared state: a level, an
//! optional parent, an additivity flag and a list of
//! [`AppenderPtr`](crate::log::appender::AppenderPtr)s. Clones see each
//! other's changes, like copies of the C++ `shared_ptr` handle.
//!
//! A logger accepts a level `e` when `e >= own_level`; the C++ enum order is
//! `all, debug, info, warn, error, off`. Logging itself does not filter:
//! [`Logger::is_enabled`] is what the `fc_dlog!`-style macros check first,
//! exactly as in C++.
//!
//! ## Deliberate differences
//!
//! - The C++ `logger()` default constructor and `logger(std::nullptr_t)`
//!   become [`Logger::new`] and `Option<Logger>` respectively.
//! - `logger::get()`'s default argument becomes an explicit name;
//!   [`Logger::default_logger`] is `get("default")`.
//! - The C++ `logger::impl::_enabled` flag is never read. It is kept as
//!   [`Logger::enabled`] for fidelity but does not gate logging.
//! - The `idump`/`wdump`/`edump` macros take `(key, value)` pairs instead of a
//!   Boost.Preprocessor sequence. Their `try`/`catch` fallback has no Rust
//!   equivalent, so a value that cannot be converted is a compile error.
//! - `FC_DISABLE_LOGGING` is a C preprocessor switch; this port has no
//!   build-time feature to turn the macros into no-ops.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::exception::{LogLevel, LogMessage};
use crate::log::appender::AppenderPtr;

/// The name `logger::get()` uses by default.
pub const DEFAULT_LOGGER_NAME: &str = "default";

/// The name `ulog` uses.
pub const USER_LOGGER_NAME: &str = "user";

struct LoggerImpl {
    name: String,
    parent: Option<Logger>,
    enabled: bool,
    additivity: bool,
    level: LogLevel,
    appenders: Vec<AppenderPtr>,
}

/// `fc::logger`: a shared handle.
#[derive(Clone)]
pub struct Logger {
    inner: Arc<Mutex<LoggerImpl>>,
}

impl Logger {
    /// `logger()`: an unnamed logger at `warn`.
    pub fn new() -> Self {
        Logger {
            inner: Arc::new(Mutex::new(LoggerImpl {
                name: String::new(),
                parent: None,
                enabled: true,
                additivity: false,
                level: LogLevel::Warn,
                appenders: Vec::new(),
            })),
        }
    }

    /// `logger(const string& name, const logger& parent)`.
    pub fn with_parent(name: &str, parent: &Logger) -> Self {
        let logger = Logger::new();
        logger.set_name(name);
        logger.set_parent(parent);
        logger
    }

    /// `logger::get(name)`: the process-wide logger for `name`, created on
    /// first use. The default logging configuration is installed first.
    pub fn get(name: &str) -> Logger {
        crate::log::logger_config::ensure_default_config();
        Logger::get_raw(name)
    }

    /// The registry lookup without installing the default configuration.
    pub(crate) fn get_raw(name: &str) -> Logger {
        let mut map = crate::log::lock(logger_map());
        if let Some(logger) = map.get(name) {
            return logger.clone();
        }
        let logger = Logger::new();
        logger.set_name(name);
        map.insert(name.to_string(), logger.clone());
        logger
    }

    /// `logger::get()` with its default argument.
    pub fn default_logger() -> Logger {
        Logger::get(DEFAULT_LOGGER_NAME)
    }

    /// `set_log_level`.
    pub fn set_log_level(&self, level: LogLevel) -> &Self {
        crate::log::lock(&self.inner).level = level;
        self
    }

    /// `get_log_level`.
    pub fn get_log_level(&self) -> LogLevel {
        crate::log::lock(&self.inner).level
    }

    /// `set_parent`.
    pub fn set_parent(&self, parent: &Logger) -> &Self {
        crate::log::lock(&self.inner).parent = Some(parent.clone());
        self
    }

    /// `get_parent`, `None` for the C++ null logger.
    pub fn get_parent(&self) -> Option<Logger> {
        crate::log::lock(&self.inner).parent.clone()
    }

    /// `set_name`.
    pub fn set_name(&self, name: &str) -> &Self {
        crate::log::lock(&self.inner).name = name.to_string();
        self
    }

    /// `name()`.
    pub fn name(&self) -> String {
        crate::log::lock(&self.inner).name.clone()
    }

    /// `add_appender`.
    pub fn add_appender(&self, appender: AppenderPtr) {
        crate::log::lock(&self.inner).appenders.push(appender);
    }

    /// `get_appenders`.
    pub fn get_appenders(&self) -> Vec<AppenderPtr> {
        crate::log::lock(&self.inner).appenders.clone()
    }

    /// `remove_appender`: removes the first appender that is the same object,
    /// like `std::find` + `erase` in C++.
    pub fn remove_appender(&self, appender: &AppenderPtr) {
        let mut inner = crate::log::lock(&self.inner);
        if let Some(position) = inner
            .appenders
            .iter()
            .position(|existing| Arc::ptr_eq(existing, appender))
        {
            inner.appenders.remove(position);
        }
    }

    /// `is_enabled(e)`: `e >= level`.
    pub fn is_enabled(&self, level: LogLevel) -> bool {
        level >= crate::log::lock(&self.inner).level
    }

    /// The C++ `_enabled` flag, which (also in C++) is not used for
    /// filtering.
    pub fn enabled(&self) -> bool {
        crate::log::lock(&self.inner).enabled
    }

    /// Set the C++ `_enabled` flag.
    pub fn set_enabled(&self, enabled: bool) -> &Self {
        crate::log::lock(&self.inner).enabled = enabled;
        self
    }

    /// `additivity`, the `_additivity` flag.
    pub fn additivity(&self) -> bool {
        crate::log::lock(&self.inner).additivity
    }

    /// Set the C++ `_additivity` flag.
    pub fn set_additivity(&self, additivity: bool) -> &Self {
        crate::log::lock(&self.inner).additivity = additivity;
        self
    }

    /// `void log(log_message m)`: append this logger's name to the context,
    /// hand the message to every appender and, with additivity, to the
    /// parent.
    pub fn log(&self, message: LogMessage) {
        let (name, appenders, additivity, parent) = {
            let inner = crate::log::lock(&self.inner);
            (
                inner.name.clone(),
                inner.appenders.clone(),
                inner.additivity,
                inner.parent.clone(),
            )
        };
        let mut context = message.get_context().clone();
        context.append_context(&name);
        let decorated =
            LogMessage::with_data(context, message.get_format(), message.get_data().clone());
        for appender in &appenders {
            appender.log(&decorated);
        }
        if additivity {
            if let Some(parent) = parent {
                parent.log(decorated);
            }
        }
    }
}

impl Default for Logger {
    fn default() -> Self {
        Logger::new()
    }
}

fn logger_map() -> &'static Mutex<BTreeMap<String, Logger>> {
    static MAP: OnceLock<Mutex<BTreeMap<String, Logger>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Forget every registered logger, as `get_logger_map().clear()` does.
pub fn clear() {
    crate::log::lock(logger_map()).clear();
}

/// The names of the registered loggers.
pub fn names() -> Vec<String> {
    crate::log::lock(logger_map()).keys().cloned().collect()
}

/// `fc_dlog(LOGGER, FORMAT, ...)`.
#[macro_export]
macro_rules! fc_dlog {
    ($logger:expr, $format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        if $logger.is_enabled($crate::exception::LogLevel::Debug) {
            $logger.log($crate::fc_log_message!(
                $crate::exception::LogLevel::Debug, $format $(, ($key, $value))*
            ));
        }
    }};
}

/// `fc_ilog(LOGGER, FORMAT, ...)`.
#[macro_export]
macro_rules! fc_ilog {
    ($logger:expr, $format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        if $logger.is_enabled($crate::exception::LogLevel::Info) {
            $logger.log($crate::fc_log_message!(
                $crate::exception::LogLevel::Info, $format $(, ($key, $value))*
            ));
        }
    }};
}

/// `fc_wlog(LOGGER, FORMAT, ...)`.
#[macro_export]
macro_rules! fc_wlog {
    ($logger:expr, $format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        if $logger.is_enabled($crate::exception::LogLevel::Warn) {
            $logger.log($crate::fc_log_message!(
                $crate::exception::LogLevel::Warn, $format $(, ($key, $value))*
            ));
        }
    }};
}

/// `fc_elog(LOGGER, FORMAT, ...)`.
#[macro_export]
macro_rules! fc_elog {
    ($logger:expr, $format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        if $logger.is_enabled($crate::exception::LogLevel::Error) {
            $logger.log($crate::fc_log_message!(
                $crate::exception::LogLevel::Error, $format $(, ($key, $value))*
            ));
        }
    }};
}

/// `dlog(FORMAT, ...)`: the default logger at `debug`.
#[macro_export]
macro_rules! dlog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = $crate::log::Logger::get("default");
        $crate::fc_dlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `ulog(FORMAT, ...)`: the `user` logger, checked at `debug` as in C++.
#[macro_export]
macro_rules! ulog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = $crate::log::Logger::get("user");
        $crate::fc_dlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `ilog(FORMAT, ...)`: the default logger at `info`.
#[macro_export]
macro_rules! ilog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = $crate::log::Logger::get("default");
        $crate::fc_ilog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `wlog(FORMAT, ...)`: the default logger at `warn`.
#[macro_export]
macro_rules! wlog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = $crate::log::Logger::get("default");
        $crate::fc_wlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `elog(FORMAT, ...)`: the default logger at `error`.
#[macro_export]
macro_rules! elog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = $crate::log::Logger::get("default");
        $crate::fc_elog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `idump(SEQ)`: log each `(key, value)` pair as `key: ${key}` at `info`.
#[macro_export]
macro_rules! idump {
    ($(($key:expr, $value:expr)),* $(,)?) => {{
        $crate::ilog!(
            "dump",
            $(($key, $value)),*
        );
    }};
}

/// `wdump(SEQ)`: the `warn` variant of [`idump`].
#[macro_export]
macro_rules! wdump {
    ($(($key:expr, $value:expr)),* $(,)?) => {{
        $crate::wlog!(
            "dump",
            $(($key, $value)),*
        );
    }};
}

/// `edump(SEQ)`: the `error` variant of [`idump`].
#[macro_export]
macro_rules! edump {
    ($(($key:expr, $value:expr)),* $(,)?) => {{
        $crate::elog!(
            "dump",
            $(($key, $value)),*
        );
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::LogContext;
    use crate::log::appender::Appender;
    use std::collections::BTreeSet;

    /// An appender that records the messages it sees.
    #[derive(Clone, Default)]
    struct Capture {
        messages: Arc<Mutex<Vec<LogMessage>>>,
    }

    impl Capture {
        fn messages(&self) -> Vec<LogMessage> {
            crate::log::lock(&self.messages).clone()
        }
    }

    impl Appender for Capture {
        fn log(&self, message: &LogMessage) {
            crate::log::lock(&self.messages).push(message.clone());
        }
    }

    fn capture() -> (Capture, AppenderPtr) {
        let capture = Capture::default();
        (capture.clone(), Arc::new(capture) as AppenderPtr)
    }

    fn message(format: &str) -> LogMessage {
        LogMessage::with_data(LogContext::default(), format, crate::variant_object::VariantObject::new())
    }

    #[test]
    fn level_filtering() {
        let logger = Logger::new();
        assert_eq!(logger.get_log_level(), LogLevel::Warn);
        assert!(!logger.is_enabled(LogLevel::Debug));
        assert!(!logger.is_enabled(LogLevel::Info));
        assert!(logger.is_enabled(LogLevel::Warn));
        assert!(logger.is_enabled(LogLevel::Error));
        assert!(logger.is_enabled(LogLevel::Off));

        logger.set_log_level(LogLevel::All);
        assert!(logger.is_enabled(LogLevel::All));
        assert!(logger.is_enabled(LogLevel::Debug));

        logger.set_log_level(LogLevel::Off);
        assert!(!logger.is_enabled(LogLevel::Error));
        assert!(logger.is_enabled(LogLevel::Off));

        // The C++ `_enabled` flag does not filter.
        logger.set_log_level(LogLevel::Error).set_enabled(false);
        assert!(logger.is_enabled(LogLevel::Error));
        assert!(!logger.enabled());
    }

    #[test]
    fn appender_add_and_remove() {
        let logger = Logger::new();
        let (first_capture, first) = capture();
        let (second_capture, second) = capture();
        logger.add_appender(first.clone());
        logger.add_appender(second.clone());
        assert_eq!(logger.get_appenders().len(), 2);
        logger.log(message("hello"));
        assert_eq!(first_capture.messages().len(), 1);
        assert_eq!(second_capture.messages().len(), 1);

        logger.remove_appender(&first);
        assert_eq!(logger.get_appenders().len(), 1);
        logger.log(message("again"));
        assert_eq!(first_capture.messages().len(), 1);
        assert_eq!(second_capture.messages().len(), 2);

        // Removing an appender that is not there is a no-op.
        logger.remove_appender(&first);
        assert_eq!(logger.get_appenders().len(), 1);
    }

    #[test]
    fn log_appends_the_logger_name_and_walks_parents() {
        let parent = Logger::new();
        parent.set_name("parent");
        let child = Logger::with_parent("child", &parent);
        let (child_capture, child_appender) = capture();
        let (parent_capture, parent_appender) = capture();
        child.add_appender(child_appender);
        parent.add_appender(parent_appender);

        child.log(message("once"));
        assert_eq!(child_capture.messages().len(), 1);
        assert_eq!(parent_capture.messages().len(), 0);
        assert_eq!(child_capture.messages()[0].get_context().context, "child");

        child.set_additivity(true);
        child.log(message("twice"));
        let parent_messages = parent_capture.messages();
        assert_eq!(parent_messages.len(), 1);
        assert_eq!(parent_messages[0].get_context().context, "child -> parent");
        // The message itself is unchanged.
        assert_eq!(parent_messages[0].get_format(), "twice");
    }

    #[test]
    fn macros_check_the_level() {
        let logger = Logger::new();
        logger.set_log_level(LogLevel::Warn);
        let (capture, appender) = capture();
        logger.add_appender(appender);
        fc_dlog!(logger, "debug ${x}", ("x", 1));
        fc_ilog!(logger, "info");
        fc_wlog!(logger, "warn ${x}", ("x", 2));
        fc_elog!(logger, "error");
        let messages = capture.messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].get_message(), "warn 2");
        assert_eq!(messages[1].get_message(), "error");
        assert_eq!(messages[0].get_context().level, LogLevel::Warn);
    }

    #[test]
    fn registry_returns_shared_handles() {
        let _guard = crate::log::test_lock();
        let a = Logger::get("registry-test");
        a.set_log_level(LogLevel::Info);
        let b = Logger::get("registry-test");
        assert_eq!(b.get_log_level(), LogLevel::Info);
        b.set_name("registry-test-renamed");
        assert_eq!(a.name(), "registry-test-renamed");
        assert!(names().contains(&"registry-test".to_string()));
        assert_eq!(Logger::default_logger().name(), "default");
    }

    #[test]
    fn concurrent_logging_keeps_every_message() {
        let logger = Logger::new();
        logger.set_log_level(LogLevel::Debug);
        let (capture, appender) = capture();
        logger.add_appender(appender);
        let mut handles = Vec::new();
        for thread in 0..8 {
            let logger = logger.clone();
            handles.push(std::thread::spawn(move || {
                for index in 0..100 {
                    logger.log(LogMessage::with_data(
                        LogContext::default(),
                        format!("thread {thread} message {index}"),
                        crate::variant_object::VariantObject::new(),
                    ));
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let messages = capture.messages();
        assert_eq!(messages.len(), 800);
        let unique: BTreeSet<String> = messages.iter().map(|m| m.get_message()).collect();
        assert_eq!(unique.len(), 800);
        assert!(unique.contains("thread 7 message 99"));
    }
}
