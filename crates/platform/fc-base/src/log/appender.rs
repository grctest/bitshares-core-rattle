//! Port of `libraries/fc/include/fc/log/appender.hpp` and
//! `libraries/fc/src/log/appender.cpp`.
//!
//! `fc::appender` is an abstract sink for [`LogMessage`]s, created by name and
//! type from a [`Variant`] argument object. The C++ keeps two process-wide
//! maps, one of factories by type and one of live appenders by name, guarded
//! by a spin lock; here they are [`std::sync::Mutex`]es.
//!
//! `fc::appender::ptr` is a `std::shared_ptr`; [`AppenderPtr`] is an
//! [`std::sync::Arc`] of the [`Appender`] trait object. The C++ template
//! `register_appender<T>` becomes [`register_appender_type`], which needs
//! [`FromLogVariant`] to build `T` from its argument object.
//!
//! ## Deliberate differences
//!
//! - `appender::get` returns [`Option`]. The C++ uses `map[s]`, which inserts
//!   a null pointer for an unknown name; the port does not mutate the map.
//! - `appender::create` returns `Ok(None)` for an unknown type (the C++
//!   returns a null pointer) and `Err` when a factory rejects its arguments
//!   (the C++ throws).
//! - The three built-in factories are registered lazily on first use instead
//!   of by static initializers.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use crate::exception::LogMessage;
use crate::variant::{Variant, VariantError};

/// A failure while building or configuring a log appender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogError {
    /// A `fc::variant` conversion failed.
    Variant(VariantError),
    /// An I/O operation failed.
    Io {
        /// The file involved, when there is one.
        path: Option<String>,
        /// The operating system's message.
        message: String,
    },
    /// A configuration value is not usable.
    InvalidConfig(String),
}

impl LogError {
    /// An I/O error for `path`.
    pub fn io(path: &std::path::Path, error: std::io::Error) -> Self {
        LogError::Io {
            path: Some(path.display().to_string()),
            message: error.to_string(),
        }
    }

    /// The C++ `exception::to_string()` equivalent.
    pub fn message(&self) -> String {
        match self {
            LogError::Variant(error) => error.message(),
            LogError::Io { path, message } => match path {
                Some(path) => format!("{message}: {path}"),
                None => message.clone(),
            },
            LogError::InvalidConfig(message) => message.clone(),
        }
    }
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for LogError {}

impl From<VariantError> for LogError {
    fn from(error: VariantError) -> Self {
        LogError::Variant(error)
    }
}

impl From<std::io::Error> for LogError {
    fn from(error: std::io::Error) -> Self {
        LogError::Io {
            path: None,
            message: error.to_string(),
        }
    }
}

/// `fc::appender`: a destination for log messages.
///
/// `Send + Sync` because a logger shares its appenders between threads.
pub trait Appender: Send + Sync {
    /// `virtual void log(const log_message&)`.
    fn log(&self, message: &LogMessage);
}

/// `fc::appender::ptr`.
pub type AppenderPtr = Arc<dyn Appender>;

/// `fc::appender_factory`: builds an appender from its configuration.
pub trait AppenderFactory: Send + Sync {
    /// `virtual std::shared_ptr<appender> create(const variant& args)`.
    fn create(&self, args: &Variant) -> Result<AppenderPtr, LogError>;
}

impl<F> AppenderFactory for F
where
    F: Fn(&Variant) -> Result<AppenderPtr, LogError> + Send + Sync,
{
    fn create(&self, args: &Variant) -> Result<AppenderPtr, LogError> {
        self(args)
    }
}

/// A type that can be built from an appender configuration object.
///
/// This is the bound of the C++ `register_appender<T>` template.
pub trait FromLogVariant: Sized {
    /// Build from the `args` of an appender configuration.
    fn from_log_variant(args: &Variant) -> Result<Self, LogError>;
}

type FactoryMap = BTreeMap<String, Arc<dyn AppenderFactory>>;
type AppenderMap = BTreeMap<String, AppenderPtr>;

fn factory_map() -> &'static Mutex<FactoryMap> {
    static MAP: OnceLock<Mutex<FactoryMap>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn appender_map() -> &'static Mutex<AppenderMap> {
    static MAP: OnceLock<Mutex<AppenderMap>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// The factory for `T`, as `detail::appender_factory_impl<T>`.
fn factory_for<T>() -> Arc<dyn AppenderFactory>
where
    T: Appender + FromLogVariant + 'static,
{
    Arc::new(|args: &Variant| -> Result<AppenderPtr, LogError> {
        Ok(Arc::new(T::from_log_variant(args)?) as AppenderPtr)
    })
}

/// Register the console, file and GELF factories, as the static initializers
/// in `appender.cpp` do.
fn register_builtin_factories() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let mut factories = crate::log::lock(factory_map());
        factories.insert(
            "console".to_string(),
            factory_for::<crate::log::console_appender::ConsoleAppender>(),
        );
        factories.insert(
            "file".to_string(),
            factory_for::<crate::log::file_appender::FileAppender>(),
        );
        factories.insert(
            "gelf".to_string(),
            factory_for::<crate::log::gelf_appender::GelfAppender>(),
        );
    });
}

/// `appender::register_appender(type, factory)`.
///
/// Returns `true` after replacing any previous factory for `type`, like the
/// C++ `operator[]` assignment.
pub fn register_appender(type_name: &str, factory: Arc<dyn AppenderFactory>) -> bool {
    crate::log::lock(factory_map()).insert(type_name.to_string(), factory);
    true
}

/// The `register_appender<T>(type)` template.
pub fn register_appender_type<T>(type_name: &str) -> bool
where
    T: Appender + FromLogVariant + 'static,
{
    register_appender(type_name, factory_for::<T>())
}

/// `appender::get(name)`: the appender registered under `name`.
pub fn get(name: &str) -> Option<AppenderPtr> {
    crate::log::lock(appender_map()).get(name).cloned()
}

/// `appender::create(name, type, args)`: build an appender and register it
/// under `name`.
///
/// `Ok(None)` means the type has no factory, which is the C++ null pointer.
pub fn create(
    name: &str,
    type_name: &str,
    args: &Variant,
) -> Result<Option<AppenderPtr>, LogError> {
    register_builtin_factories();
    let factory = crate::log::lock(factory_map()).get(type_name).cloned();
    let Some(factory) = factory else {
        return Ok(None);
    };
    let appender = factory.create(args)?;
    crate::log::lock(appender_map()).insert(name.to_string(), appender.clone());
    Ok(Some(appender))
}

/// Forget every named appender, as `get_appender_map().clear()` does.
pub fn clear() {
    crate::log::lock(appender_map()).clear();
}

/// The names of the registered appender types.
pub fn types() -> Vec<String> {
    register_builtin_factories();
    crate::log::lock(factory_map()).keys().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An appender that counts the messages it sees.
    struct Counting(Arc<Mutex<usize>>);

    impl Appender for Counting {
        fn log(&self, _message: &LogMessage) {
            *crate::log::lock(&self.0) += 1;
        }
    }

    #[test]
    fn builtin_types_are_registered() {
        let types = types();
        assert!(types.contains(&"console".to_string()));
        assert!(types.contains(&"file".to_string()));
        assert!(types.contains(&"gelf".to_string()));
    }

    #[test]
    fn create_get_and_replace() {
        let _guard = crate::log::test_lock();
        let counter = Arc::new(Mutex::new(0usize));
        let counter_for_factory = counter.clone();
        register_appender(
            "counting-test",
            Arc::new(move |_args: &Variant| {
                Ok(Arc::new(Counting(counter_for_factory.clone())) as AppenderPtr)
            }),
        );
        let created = create("named-test", "counting-test", &Variant::Null)
            .unwrap()
            .expect("factory is registered");
        created.log(&LogMessage::new());
        assert_eq!(*crate::log::lock(&counter), 1);

        let fetched = get("named-test").expect("created appender is registered");
        assert!(Arc::ptr_eq(&created, &fetched));

        // An unknown type is a null pointer in C++, `None` here.
        assert!(create("other-test", "no-such-type", &Variant::Null)
            .unwrap()
            .is_none());
        assert!(get("other-test").is_none());
        assert!(get("never-registered").is_none());
    }

    #[test]
    fn factory_errors_are_reported() {
        let _guard = crate::log::test_lock();
        register_appender(
            "failing-test",
            Arc::new(|_args: &Variant| -> Result<AppenderPtr, LogError> {
                Err(LogError::InvalidConfig("bad arguments".to_string()))
            }),
        );
        let error = match create("failing", "failing-test", &Variant::Null) {
            Err(error) => error,
            Ok(_) => panic!("the factory must fail"),
        };
        assert_eq!(error, LogError::InvalidConfig("bad arguments".to_string()));
        assert_eq!(error.to_string(), "bad arguments");
        assert!(get("failing").is_none());
    }

    #[test]
    fn error_messages_match_the_cpp_style() {
        let variant = VariantError::KeyNotFound {
            key: "k".to_string(),
        };
        let error = LogError::from(variant);
        assert!(error.message().contains("k"));
        let io = LogError::io(
            std::path::Path::new("/tmp/x.log"),
            std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        );
        assert_eq!(io.to_string(), "missing: /tmp/x.log");
    }
}
