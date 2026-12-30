//! Port of `libraries/fc/include/fc/log/file_appender.hpp` and
//! `libraries/fc/src/log/file_appender.cpp`.
//!
//! The appender writes one line per message to a file, optionally rotating it
//! on a fixed interval:
//!
//! ```text
//! <ISO timestamp> <thread:task:-21> <method:-20> ] <message>\t\t\t<file>:<line>
//! ```
//!
//! Rotation keeps the configured `filename` as a hard link to the current
//! `filename.YYYYMMDDTHHMMSS` file, and deletes old files of that shape.
//!
//! ## Deliberate differences
//!
//! - `fc::path` becomes [`std::path::PathBuf`], and `fc::ofstream` becomes
//!   [`std::fs::File`] behind a mutex.
//! - The C++ schedules a recurring `delete_files` task on the `fc::thread`
//!   pool. Rust's standard library has no such scheduler, so old files are
//!   pruned when the appender is created (as the C++ constructor does) and
//!   [`FileAppender::delete_files`] can be called again by the host.
//! - The C++ asserts on a bad rotation configuration; this port returns
//!   [`LogError::InvalidConfig`].
//! - A file that cannot be opened is reported on standard error and logging
//!   continues without output, as in the C++ constructor.
//! - When the application has installed its `io-threads` worker dispatcher,
//!   [`FileAppender::log`] queues the formatted line and lets a worker perform
//!   the file write and rotation, preserving FIFO order through a shared
//!   queue. Without a dispatcher the write happens synchronously. [`flush`]
//!   and dropping the appender drain the queue first.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::exception::LogMessage;
use crate::log::appender::{Appender, FromLogVariant, LogError};
use crate::time::{Microseconds, TimePoint, TimePointSec};
use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use crate::variant_object::MutableVariantObject;

/// The `file_appender::config` default format string.
pub const DEFAULT_FORMAT: &str =
    "${timestamp} ${thread_name} ${context} ${file}:${line} ${method} ${level}]  ${message}";

/// `file_appender::config`.
#[derive(Clone, Debug)]
pub struct FileAppenderConfig {
    /// The format string. Unused by [`FileAppender::log`], as in C++.
    pub format: String,
    /// The file (or, when rotating, the link to the current file).
    pub filename: PathBuf,
    /// Flush after every message.
    pub flush: bool,
    /// Rotate into timestamped files.
    pub rotate: bool,
    /// How long each rotated file covers.
    pub rotation_interval: Microseconds,
    /// How long rotated files are kept.
    pub rotation_limit: Microseconds,
    /// Depth limit when a message argument is serialized to JSON.
    pub max_object_depth: u32,
}

impl FileAppenderConfig {
    /// `config(const fc::path& p = "log.txt")`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        FileAppenderConfig {
            format: DEFAULT_FORMAT.to_string(),
            filename: path.into(),
            flush: true,
            rotate: false,
            rotation_interval: Microseconds::new(0),
            rotation_limit: Microseconds::new(0),
            max_object_depth: crate::log::FC_MAX_LOG_OBJECT_DEPTH,
        }
    }
}

impl Default for FileAppenderConfig {
    fn default() -> Self {
        FileAppenderConfig::new("log.txt")
    }
}

impl FromVariant for FileAppenderConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = FileAppenderConfig::default();
        if let Some(item) = object.get("format") {
            config.format = item.as_string()?;
        }
        if let Some(item) = object.get("filename") {
            config.filename = PathBuf::from(item.as_string()?);
        }
        if let Some(item) = object.get("flush") {
            config.flush = bool::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("rotate") {
            config.rotate = bool::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("rotation_interval") {
            config.rotation_interval = Microseconds::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("rotation_limit") {
            config.rotation_limit = Microseconds::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("max_object_depth") {
            config.max_object_depth = u32::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for FileAppenderConfig {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("format", Variant::from(&self.format))
            .set(
                "filename",
                Variant::String(self.filename.to_string_lossy().into_owned()),
            )
            .set("flush", Variant::from(self.flush))
            .set("rotate", Variant::from(self.rotate))
            .set(
                "rotation_interval",
                self.rotation_interval.to_variant(max_depth)?,
            )
            .set(
                "rotation_limit",
                self.rotation_limit.to_variant(max_depth)?,
            )
            .set("max_object_depth", Variant::from(self.max_object_depth));
        Ok(Variant::Object(object.into_object()))
    }
}

struct FileAppenderState {
    config: FileAppenderConfig,
    out: Option<File>,
    interval_seconds: i64,
    current_file_number: i64,
    next_file_time: i64,
}

struct PendingLine {
    line: String,
    file: String,
    line_number: u64,
}

/// `file_appender`.
pub struct FileAppender {
    state: Arc<Mutex<FileAppenderState>>,
    pending: Arc<Mutex<VecDeque<PendingLine>>>,
}

impl FileAppender {
    /// `file_appender(const config&)`.
    pub fn from_config(config: FileAppenderConfig) -> Result<Self, LogError> {
        let interval_seconds = config.rotation_interval.to_seconds();
        if config.rotate {
            if interval_seconds < 1 {
                return Err(LogError::InvalidConfig(
                    "file_appender rotation_interval must be at least one second".to_string(),
                ));
            }
            if config.rotation_limit.to_seconds() < interval_seconds {
                return Err(LogError::InvalidConfig(
                    "file_appender rotation_limit must be at least rotation_interval"
                        .to_string(),
                ));
            }
        }
        if let Some(parent) = config.filename.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| LogError::io(parent, error))?;
            }
        }
        let mut state = FileAppenderState {
            config,
            out: None,
            interval_seconds,
            current_file_number: 0,
            next_file_time: 0,
        };
        if state.config.rotate {
            state.rotate_files(true);
            state.delete_files();
        } else {
            match OpenOptions::new()
                .create(true)
                .append(true)
                .open(&state.config.filename)
            {
                Ok(file) => state.out = Some(file),
                Err(error) => eprintln!(
                    "error opening log file: {}: {error}",
                    state.config.filename.display()
                ),
            }
        }
        Ok(FileAppender {
            state: Arc::new(Mutex::new(state)),
            pending: Arc::new(Mutex::new(VecDeque::new())),
        })
    }

    /// `file_appender(const variant& args)`.
    pub fn from_variant(args: &Variant) -> Result<Self, LogError> {
        let config = <FileAppenderConfig as FromVariant>::from_variant(
            args,
            crate::log::FC_MAX_LOG_OBJECT_DEPTH,
        )?;
        FileAppender::from_config(config)
    }

    /// The configuration this appender was built with.
    pub fn config(&self) -> FileAppenderConfig {
        crate::log::lock(&self.state).config.clone()
    }

    /// Flush the current file, after draining any queued worker writes.
    pub fn flush(&self) {
        let mut state = crate::log::lock(&self.state);
        state.write_pending(&self.pending);
        if let Some(out) = state.out.as_mut() {
            let _ = out.flush();
        }
    }

    /// Prune rotated files that are older than the limit.
    pub fn delete_files(&self) {
        crate::log::lock(&self.state).delete_files();
    }

    /// `void log(const log_message& m)`.
    pub fn log(&self, message: &LogMessage) {
        let line = {
            let state = crate::log::lock(&self.state);
            format_line(&state.config, message)
        };
        let context = message.get_context();
        {
            let mut pending = crate::log::lock(&self.pending);
            pending.push_back(PendingLine {
                line,
                file: context.file.clone(),
                line_number: context.line,
            });
        }
        let state = Arc::clone(&self.state);
        let pending = Arc::clone(&self.pending);
        let job = move || {
            let mut state = crate::log::lock(&state);
            state.write_pending(&pending);
        };
        if !crate::async_job::post_job(Box::new(job)) {
            let mut state = crate::log::lock(&self.state);
            state.write_pending(&self.pending);
        }
    }
}

impl Drop for FileAppender {
    fn drop(&mut self) {
        let mut state = crate::log::lock(&self.state);
        state.write_pending(&self.pending);
    }
}

impl Appender for FileAppender {
    fn log(&self, message: &LogMessage) {
        FileAppender::log(self, message);
    }
}

impl FromLogVariant for FileAppender {
    fn from_log_variant(args: &Variant) -> Result<Self, LogError> {
        FileAppender::from_variant(args)
    }
}

fn format_line(config: &FileAppenderConfig, message: &LogMessage) -> String {
    let context = message.get_context();
    let timestamp = TimePoint::new(Microseconds::new(context.timestamp));
    let thread_task = format!(
        "{}:{}",
        truncate_bytes(&context.thread_name, 9),
        context.task_name
    );
    let mut line = String::new();
    line.push_str(&format!("{timestamp} "));
    line.push_str(&format!("{thread_task:>21} "));
    if !context.method.is_empty() {
        line.push_str(&format!("{:>20} ", truncate_bytes(strip_scopes(&context.method), 20)));
    }
    line.push_str("] ");
    line.push_str(&crate::log::format_message(
        message,
        config.max_object_depth,
    ));
    line
}

impl FileAppenderState {
    fn write_pending(&mut self, pending: &Mutex<VecDeque<PendingLine>>) {
        let lines: Vec<PendingLine> = {
            let mut queue = crate::log::lock(pending);
            queue.drain(..).collect()
        };
        for entry in lines {
            self.rotate_files(false);
            let flush = self.config.flush;
            if let Some(out) = self.out.as_mut() {
                let _ = writeln!(
                    out,
                    "{}\t\t\t{}:{}",
                    entry.line, entry.file, entry.line_number
                );
                if flush {
                    let _ = out.flush();
                }
            }
        }
    }

    fn rotate_files(&mut self, initializing: bool) {
        if !self.config.rotate {
            return;
        }
        let now = TimePoint::now().sec_since_epoch() as i64;
        if now < self.next_file_time {
            return;
        }
        let new_file_number = now / self.interval_seconds;
        if initializing {
            self.current_file_number = new_file_number;
        } else {
            if self.current_file_number >= new_file_number {
                return;
            }
            self.current_file_number = new_file_number;
        }
        let start_time = new_file_number.wrapping_mul(self.interval_seconds);
        self.next_file_time = start_time.wrapping_add(self.interval_seconds);
        let timestamp_string =
            TimePointSec::new(start_time as u32).to_non_delimited_iso_string();
        let link_filename = self.config.filename.clone();
        let log_filename = link_filename
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(format!(
                "{}.{}",
                link_filename
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("log.txt"),
                timestamp_string
            ));
        if let Some(out) = self.out.as_mut() {
            let _ = out.flush();
        }
        self.out = None;
        let _ = fs::remove_file(&link_filename);
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_filename)
        {
            Ok(file) => self.out = Some(file),
            Err(error) => eprintln!(
                "error opening log file: {}: {error}",
                log_filename.display()
            ),
        }
        if let Err(error) = fs::hard_link(&log_filename, &link_filename) {
            eprintln!(
                "error creating hard link {}: {error}",
                link_filename.display()
            );
        }
    }

    fn delete_files(&mut self) {
        if !self.config.rotate {
            return;
        }
        let start_time = self
            .current_file_number
            .wrapping_mul(self.interval_seconds);
        let limit_time =
            TimePoint::now().sec_since_epoch() as i64 - self.config.rotation_limit.to_seconds();
        let link_filename = self.config.filename.clone();
        let Some(file_name) = link_filename.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let directory = link_filename.parent().unwrap_or_else(|| Path::new(""));
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        // YYYYMMDDTHHMMSS
        const TIMESTAMP_LENGTH: usize = 15;
        for entry in entries.flatten() {
            let current_filename = entry.file_name();
            let Some(current_filename) = current_filename.to_str() else {
                continue;
            };
            if !current_filename.starts_with(file_name)
                || current_filename.len() <= file_name.len() + 1
            {
                continue;
            }
            let timestamp_start = file_name.len() + 1;
            let timestamp_end = timestamp_start + TIMESTAMP_LENGTH;
            if current_filename.len() < timestamp_end {
                continue;
            }
            let timestamp_str = &current_filename[timestamp_start..timestamp_end];
            if let Ok(timestamp) = TimePointSec::from_iso_string(timestamp_str) {
                let timestamp = timestamp.sec_since_epoch() as i64;
                let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                if timestamp < start_time && (timestamp < limit_time || size == 0) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

/// `std::string::substr(0, limit)` without splitting a UTF-8 character.
fn truncate_bytes(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Strip everything up to and including the last `:` of a method name.
fn strip_scopes(method: &str) -> &str {
    match method.rfind(':') {
        Some(position) => &method[position + 1..],
        None => method,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::{LogContext, LogLevel};
    use crate::time::seconds;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_path(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join("fc-base-log-tests");
        fs::create_dir_all(&directory).unwrap();
        directory.join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn message() -> LogMessage {
        let context = LogContext {
            level: LogLevel::Info,
            file: "file.cpp".to_string(),
            line: 42,
            method: "scope::method".to_string(),
            thread_name: "thread".to_string(),
            task_name: "task".to_string(),
            timestamp: 1_600_000_000_000_000,
            ..LogContext::default()
        };
        LogMessage::with_data(
            context,
            "value ${x}",
            crate::exception::data(&[("x", Variant::from(9))]),
        )
    }

    #[test]
    fn log_offloads_file_writes_and_preserves_order() {
        struct ClearDispatcher;
        impl Drop for ClearDispatcher {
            fn drop(&mut self) {
                crate::async_job::clear_job_dispatcher();
            }
        }

        let _guard = crate::log::test_lock();
        let _clear = ClearDispatcher;
        let jobs: Arc<Mutex<Vec<crate::async_job::Job>>> =
            Arc::new(Mutex::new(Vec::new()));
        let queued = Arc::clone(&jobs);
        crate::async_job::set_job_dispatcher(move |job| {
            queued.lock().unwrap().push(job);
        });

        let path = temp_path("async");
        let appender = FileAppender::from_config(FileAppenderConfig::new(&path)).unwrap();
        appender.log(&message());
        appender.log(&message());
        // The caller only queues the work; the file is still empty.
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        let pending: Vec<_> = jobs.lock().unwrap().drain(..).collect();
        assert_eq!(pending.len(), 2);
        // Running the queued jobs in reverse still writes in log order
        // because both drain the shared FIFO queue.
        for job in pending.into_iter().rev() {
            job();
        }
        let written = fs::read_to_string(&path).unwrap();
        assert_eq!(written.lines().count(), 2);
        assert!(written.lines().all(|line| line.contains("value 9")));
        drop(appender);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn writes_lines_to_a_file() {
        let _guard = crate::log::test_lock();
        let path = temp_path("file");
        let appender = FileAppender::from_config(FileAppenderConfig::new(&path)).unwrap();
        appender.log(&message());
        appender.log(&message());
        drop(appender);
        let written = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("2020-09-13T12:26:40 "));
        assert!(lines[0].contains("] value 9\t\t\tfile.cpp:42"));
        assert!(lines[0].contains("method"));
        assert!(lines[0].contains("thread:task"));
    }

    #[test]
    fn appends_to_an_existing_file() {
        let _guard = crate::log::test_lock();
        let path = temp_path("append");
        fs::write(&path, "first\n").unwrap();
        let appender = FileAppender::from_config(FileAppenderConfig::new(&path)).unwrap();
        appender.log(&message());
        drop(appender);
        let written = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(written.starts_with("first\n"));
        assert_eq!(written.lines().count(), 2);
    }

    #[test]
    fn rotation_creates_a_timestamped_file_and_link() {
        let _guard = crate::log::test_lock();
        let link = temp_path("rotate");
        let config = FileAppenderConfig {
            filename: link.clone(),
            rotate: true,
            rotation_interval: seconds(1),
            rotation_limit: seconds(60),
            ..FileAppenderConfig::default()
        };
        let appender = FileAppender::from_config(config).unwrap();
        appender.log(&message());
        drop(appender);
        let written = fs::read_to_string(&link).unwrap();
        assert!(written.contains("value 9"));
        let prefix = link.file_name().unwrap().to_str().unwrap().to_string();
        let directory = link.parent().unwrap();
        let rotated: Vec<PathBuf> = fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.starts_with(&prefix) && name.len() > prefix.len())
                    .unwrap_or(false)
            })
            .collect();
        assert!(!rotated.is_empty());
        fs::remove_file(&link).unwrap();
        for path in rotated {
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn invalid_rotation_config_is_rejected() {
        let _guard = crate::log::test_lock();
        let config = FileAppenderConfig {
            filename: temp_path("invalid"),
            rotate: true,
            rotation_interval: Microseconds::new(0),
            rotation_limit: Microseconds::new(0),
            ..FileAppenderConfig::default()
        };
        let error = match FileAppender::from_config(config) {
            Err(error) => error,
            Ok(_) => panic!("rotation without an interval must be rejected"),
        };
        assert!(matches!(error, LogError::InvalidConfig(_)));
        assert!(error.to_string().contains("rotation_interval"));
    }

    #[test]
    fn config_from_variant_and_back() {
        let _guard = crate::log::test_lock();
        let mut object = MutableVariantObject::new();
        object
            .set("filename", Variant::from("/tmp/a.log"))
            .set("flush", Variant::from(false))
            .set("rotate", Variant::from(true))
            .set("rotation_interval", Variant::from(1_000_000i64))
            .set("rotation_limit", Variant::from(60_000_000i64))
            .set("max_object_depth", Variant::from(3));
        let args = Variant::Object(object.into_object());
        let config = <FileAppenderConfig as FromVariant>::from_variant(&args, 200).unwrap();
        assert_eq!(config.filename, PathBuf::from("/tmp/a.log"));
        assert!(!config.flush);
        assert!(config.rotate);
        assert_eq!(config.rotation_interval.count(), 1_000_000);
        assert_eq!(config.rotation_limit.count(), 60_000_000);
        assert_eq!(config.max_object_depth, 3);
        assert_eq!(config.format, DEFAULT_FORMAT);

        let round_trip = config.to_variant(200).unwrap();
        let restored =
            <FileAppenderConfig as FromVariant>::from_variant(&round_trip, 200).unwrap();
        assert_eq!(restored.filename, config.filename);
        assert_eq!(restored.rotation_limit.count(), 60_000_000);
    }
}
