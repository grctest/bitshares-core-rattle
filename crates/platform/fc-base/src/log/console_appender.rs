//! Port of `libraries/fc/include/fc/log/console_appender.hpp` and
//! `libraries/fc/src/log/console_appender.cpp`.
//!
//! The appender writes one line per message to standard error or standard
//! output. The line layout is the C++ one, built by hand in `log`:
//!
//! ```text
//! <ms within the hour>ms <thread:-10> <file:line :-30><method:-20> ] <message>
//! ```
//!
//! `config.format` is part of the C++ configuration struct but `log` never
//! reads it; this port keeps that. Colors are the ANSI sequences of
//! [`crate::log::console_defines`], and like the C++ they are only written
//! when the output is a terminal.
//!
//! ## Deliberate differences
//!
//! - The C++ writes `stream::std_error ? stderr : stdout`, testing the enum
//!   constant (always nonzero) instead of `my->cfg.stream`, so every console
//!   appender prints to stderr. This port honors the configured stream.
//! - `print` writes to an injectable [`std::io::Write`], so tests can capture
//!   the output in a file; the C++ is hard-wired to `FILE*`.
//! - `isatty` becomes [`std::io::IsTerminal`].
//! - `console_appender::configure` only exists through the constructors: an
//!   appender is shared immutably as an [`Arc`](std::sync::Arc) trait object,
//!   so it cannot be reconfigured after registration.
//!
//! The appender's configuration converts from [`Variant`] like the C++
//! `FC_REFLECT` does: absent members keep their defaults.

use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;

use crate::exception::{LogLevel, LogMessage};
use crate::log::appender::{Appender, FromLogVariant, LogError};
use crate::log::console_defines;
use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use crate::variant_object::MutableVariantObject;

/// `console_appender::color::type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    /// `red`.
    Red,
    /// `green`.
    Green,
    /// `brown`.
    Brown,
    /// `blue`.
    Blue,
    /// `magenta`.
    Magenta,
    /// `cyan`.
    Cyan,
    /// `white`.
    White,
    /// `console_default`.
    #[default]
    ConsoleDefault,
}

impl Color {
    /// Every color, in the C++ enumerator order.
    pub const ALL: [Color; 8] = [
        Color::Red,
        Color::Green,
        Color::Brown,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::White,
        Color::ConsoleDefault,
    ];

    /// The integer value of the C++ enumerator.
    pub fn value(self) -> i64 {
        match self {
            Color::Red => 0,
            Color::Green => 1,
            Color::Brown => 2,
            Color::Blue => 3,
            Color::Magenta => 4,
            Color::Cyan => 5,
            Color::White => 6,
            Color::ConsoleDefault => 7,
        }
    }

    /// The C++ cast from an integer, or `None` out of range.
    pub fn from_value(value: i64) -> Option<Color> {
        Color::ALL.iter().copied().find(|color| color.value() == value)
    }

    /// The `FC_REFLECT_ENUM` name.
    pub fn name(self) -> &'static str {
        match self {
            Color::Red => "red",
            Color::Green => "green",
            Color::Brown => "brown",
            Color::Blue => "blue",
            Color::Magenta => "magenta",
            Color::Cyan => "cyan",
            Color::White => "white",
            Color::ConsoleDefault => "console_default",
        }
    }

    /// Look a name up, as `from_string` does.
    pub fn from_name(text: &str) -> Option<Color> {
        Color::ALL.iter().copied().find(|color| color.name() == text)
    }

    /// `get_console_color`: the ANSI sequence for this color.
    pub fn ansi(self) -> &'static str {
        match self {
            Color::Red => console_defines::CONSOLE_RED,
            Color::Green => console_defines::CONSOLE_GREEN,
            Color::Brown => console_defines::CONSOLE_BROWN,
            Color::Blue => console_defines::CONSOLE_BLUE,
            Color::Magenta => console_defines::CONSOLE_MAGENTA,
            Color::Cyan => console_defines::CONSOLE_CYAN,
            Color::White => console_defines::CONSOLE_WHITE,
            Color::ConsoleDefault => console_defines::CONSOLE_DEFAULT,
        }
    }
}

impl FromVariant for Color {
    /// The C++ `if_enum`: a string is a name, anything else an integer.
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        if value.is_string() {
            let text = value.as_string()?;
            Color::from_name(&text).ok_or(VariantError::BadCast {
                from: crate::variant::VariantType::String,
                to: "console_appender::color",
            })
        } else {
            let number = value.as_int64()?;
            Color::from_value(number).ok_or(VariantError::BadCast {
                from: crate::variant::VariantType::Int64,
                to: "console_appender::color",
            })
        }
    }
}

impl ToVariant for Color {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.name()))
    }
}

/// `console_appender::stream::type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Stream {
    /// `std_out`.
    StdOut,
    /// `std_error`, the C++ default.
    #[default]
    StdError,
}

impl Stream {
    /// The integer value of the C++ enumerator.
    pub fn value(self) -> i64 {
        match self {
            Stream::StdOut => 0,
            Stream::StdError => 1,
        }
    }

    /// The C++ cast from an integer.
    pub fn from_value(value: i64) -> Option<Stream> {
        match value {
            0 => Some(Stream::StdOut),
            1 => Some(Stream::StdError),
            _ => None,
        }
    }

    /// The `FC_REFLECT_ENUM` name.
    pub fn name(self) -> &'static str {
        match self {
            Stream::StdOut => "std_out",
            Stream::StdError => "std_error",
        }
    }

    /// Look a name up.
    pub fn from_name(text: &str) -> Option<Stream> {
        match text {
            "std_out" => Some(Stream::StdOut),
            "std_error" => Some(Stream::StdError),
            _ => None,
        }
    }
}

impl FromVariant for Stream {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        if value.is_string() {
            let text = value.as_string()?;
            Stream::from_name(&text).ok_or(VariantError::BadCast {
                from: crate::variant::VariantType::String,
                to: "console_appender::stream",
            })
        } else {
            let number = value.as_int64()?;
            Stream::from_value(number).ok_or(VariantError::BadCast {
                from: crate::variant::VariantType::Int64,
                to: "console_appender::stream",
            })
        }
    }
}

impl ToVariant for Stream {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::from(self.name()))
    }
}

/// `console_appender::level_color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelColor {
    /// The level this color applies to.
    pub level: LogLevel,
    /// The color for that level.
    pub color: Color,
}

impl LevelColor {
    /// The C++ constructor with its defaults.
    pub fn new(level: LogLevel, color: Color) -> Self {
        LevelColor { level, color }
    }
}

impl Default for LevelColor {
    fn default() -> Self {
        LevelColor::new(LogLevel::All, Color::ConsoleDefault)
    }
}

impl FromVariant for LevelColor {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut result = LevelColor::default();
        if let Some(level) = object.get("level") {
            result.level = LogLevel::from_variant(level, max_depth)?;
        }
        if let Some(color) = object.get("color") {
            result.color = Color::from_variant(color, max_depth)?;
        }
        Ok(result)
    }
}

impl ToVariant for LevelColor {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("level", self.level.to_variant(max_depth)?)
            .set("color", self.color.to_variant(max_depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

/// The `console_appender::config` default format string.
pub const DEFAULT_FORMAT: &str =
    "${timestamp} ${thread_name} ${context} ${file}:${line} ${method} ${level}]  ${message}";

/// `console_appender::config`.
#[derive(Clone, Debug)]
pub struct ConsoleAppenderConfig {
    /// The format string. Unused by [`ConsoleAppender::log`], as in C++.
    pub format: String,
    /// Where the output goes.
    pub stream: Stream,
    /// Per-level colors.
    pub level_colors: Vec<LevelColor>,
    /// Depth limit when a message argument is serialized to JSON.
    pub max_object_depth: u32,
    /// Flush after every message.
    pub flush: bool,
}

impl Default for ConsoleAppenderConfig {
    fn default() -> Self {
        ConsoleAppenderConfig {
            format: DEFAULT_FORMAT.to_string(),
            stream: Stream::StdError,
            level_colors: Vec::new(),
            max_object_depth: crate::log::FC_MAX_LOG_OBJECT_DEPTH,
            flush: true,
        }
    }
}

impl FromVariant for ConsoleAppenderConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = ConsoleAppenderConfig::default();
        if let Some(item) = object.get("format") {
            config.format = item.as_string()?;
        }
        if let Some(item) = object.get("stream") {
            config.stream = Stream::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("level_colors") {
            config.level_colors = Vec::<LevelColor>::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("max_object_depth") {
            config.max_object_depth = u32::from_variant(item, max_depth)?;
        }
        if let Some(item) = object.get("flush") {
            config.flush = bool::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for ConsoleAppenderConfig {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("format", Variant::from(&self.format))
            .set("stream", self.stream.to_variant(max_depth)?)
            .set("level_colors", self.level_colors.to_variant(max_depth)?)
            .set("max_object_depth", Variant::from(self.max_object_depth))
            .set("flush", Variant::from(self.flush));
        Ok(Variant::Object(object.into_object()))
    }
}

/// `console_appender`.
pub struct ConsoleAppender {
    config: ConsoleAppenderConfig,
    level_colors: [Color; 6],
    output: Mutex<Box<dyn Write + Send>>,
    color: bool,
}

impl ConsoleAppender {
    /// `console_appender()`: default configuration on standard error.
    pub fn new() -> Self {
        ConsoleAppender::from_config(ConsoleAppenderConfig::default())
    }

    /// `console_appender(const config&)`: open the configured stream.
    pub fn from_config(config: ConsoleAppenderConfig) -> Self {
        let terminal = match config.stream {
            Stream::StdOut => io::stdout().is_terminal(),
            Stream::StdError => io::stderr().is_terminal(),
        };
        let output: Box<dyn Write + Send> = match config.stream {
            Stream::StdOut => Box::new(io::stdout()),
            Stream::StdError => Box::new(io::stderr()),
        };
        ConsoleAppender::with_writer_and_color(config, output, terminal)
    }

    /// Build with an explicit writer, without color.
    pub fn with_writer(config: ConsoleAppenderConfig, writer: Box<dyn Write + Send>) -> Self {
        ConsoleAppender::with_writer_and_color(config, writer, false)
    }

    /// Build with an explicit writer and color choice.
    pub fn with_writer_and_color(
        config: ConsoleAppenderConfig,
        writer: Box<dyn Write + Send>,
        color: bool,
    ) -> Self {
        let mut level_colors = [Color::ConsoleDefault; 6];
        for level_color in &config.level_colors {
            level_colors[level_color.level.value() as usize] = level_color.color;
        }
        ConsoleAppender {
            config,
            level_colors,
            output: Mutex::new(writer),
            color,
        }
    }

    /// `console_appender(const variant& args)`.
    pub fn from_variant(args: &Variant) -> Result<Self, LogError> {
        let config =
            <ConsoleAppenderConfig as FromVariant>::from_variant(args, crate::log::FC_MAX_LOG_OBJECT_DEPTH)?;
        Ok(ConsoleAppender::from_config(config))
    }

    /// The configuration this appender was built with.
    pub fn config(&self) -> &ConsoleAppenderConfig {
        &self.config
    }

    /// The formatted line, before the trailing newline.
    pub fn format(&self, message: &LogMessage) -> String {
        let context = message.get_context();
        let file_line = format!("{}:{} ", context.file, context.line);
        let mut line = String::new();
        let within_hour = context.timestamp % 3_600_000_000;
        line.push_str(&format!("{}ms ", within_hour / 1_000));
        line.push_str(&format!(
            "{:<10} ",
            truncate_bytes(&context.thread_name, 9)
        ));
        line.push_str(&format!("{file_line:<30}"));
        if !context.method.is_empty() {
            line.push_str(&format!(
                "{:<20} ",
                truncate_bytes(strip_scopes(&context.method), 20)
            ));
        }
        line.push_str("] ");
        line.push_str(&crate::log::format_message(
            message,
            self.config.max_object_depth,
        ));
        line
    }

    /// `print(text, color)`: write the text, colored on a terminal.
    pub fn print(&self, text: &str, text_color: Color) {
        let mut output = crate::log::lock(&self.output);
        self.write_colored(&mut *output, text, text_color);
        if self.config.flush {
            let _ = output.flush();
        }
    }

    /// `void log(const log_message& m)`.
    pub fn log(&self, message: &LogMessage) {
        let line = self.format(message);
        let color = self.level_colors[message.get_context().level.value() as usize];
        let mut output = crate::log::lock(&self.output);
        self.write_colored(&mut *output, &line, color);
        let _ = output.write_all(b"\n");
        if self.config.flush {
            let _ = output.flush();
        }
    }

    fn write_colored(&self, output: &mut dyn Write, text: &str, color: Color) {
        if self.color {
            let _ = write!(output, "\r{}", color.ansi());
        }
        let _ = output.write_all(text.as_bytes());
        if self.color {
            let _ = write!(output, "\r{}", console_defines::CONSOLE_DEFAULT);
        }
    }
}

impl Default for ConsoleAppender {
    fn default() -> Self {
        ConsoleAppender::new()
    }
}

impl Appender for ConsoleAppender {
    fn log(&self, message: &LogMessage) {
        ConsoleAppender::log(self, message);
    }
}

impl FromLogVariant for ConsoleAppender {
    fn from_log_variant(args: &Variant) -> Result<Self, LogError> {
        ConsoleAppender::from_variant(args)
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
    use crate::exception::{LogContext, LogMessage};
    use crate::log::appender;
    use std::fs::File;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_path(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join("fc-base-log-tests");
        std::fs::create_dir_all(&directory).unwrap();
        directory.join(format!(
            "{tag}-{}-{}.log",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn message(level: LogLevel) -> LogMessage {
        let context = LogContext {
            level,
            file: "a.cpp".to_string(),
            line: 7,
            method: "ns::run".to_string(),
            thread_name: "worker".to_string(),
            timestamp: 3_601_123_000,
            ..LogContext::default()
        };
        LogMessage::with_data(
            context,
            "hello ${x}",
            crate::exception::data(&[("x", Variant::from(1))]),
        )
    }

    #[test]
    fn format_matches_the_cpp_layout() {
        let appender = ConsoleAppender::with_writer(
            ConsoleAppenderConfig::default(),
            Box::new(io::sink()),
        );
        let line = appender.format(&message(LogLevel::Info));
        let expected = format!(
            "1123ms {:<10} {:<30}{:<20} ] hello 1",
            "worker", "a.cpp:7 ", "run"
        );
        assert_eq!(line, expected);
        // The millisecond field is the timestamp modulo one hour.
        assert_eq!(
            appender.format(&message(LogLevel::Info)).split('m').next(),
            Some("1123")
        );
    }

    #[test]
    fn long_names_are_truncated() {
        let appender = ConsoleAppender::with_writer(
            ConsoleAppenderConfig::default(),
            Box::new(io::sink()),
        );
        let original = message(LogLevel::Info);
        let context = LogContext {
            thread_name: "0123456789abc".to_string(),
            method: "a::b::cdefghijklmnopqrstuvwxyz".to_string(),
            ..original.get_context().clone()
        };
        let msg = LogMessage::with_data(context, original.get_format(), original.get_data().clone());
        let line = appender.format(&msg);
        assert!(line.starts_with("1123ms 012345678 "));
        assert!(line.contains("cdefghijklmnopqrstuv "));
        assert!(!line.contains("cdefghijklmnopqrstuvw"));
    }

    #[test]
    fn log_writes_to_the_writer() {
        let path = temp_path("console");
        let file = File::create(&path).unwrap();
        let appender = ConsoleAppender::with_writer(
            ConsoleAppenderConfig::default(),
            Box::new(file),
        );
        appender.log(&message(LogLevel::Error));
        appender.log(&message(LogLevel::Info));
        drop(appender);
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("] hello 1"));
        assert!(lines[1].ends_with("] hello 1"));
    }

    #[test]
    fn config_from_variant_keeps_defaults_for_missing_keys() {
        let mut object = MutableVariantObject::new();
        object
            .set("stream", Variant::from("std_out"))
            .set("flush", Variant::from(false))
            .set("max_object_depth", Variant::from(7));
        let args = Variant::Object(object.into_object());
        let config =
            <ConsoleAppenderConfig as FromVariant>::from_variant(&args, 200).unwrap();
        assert_eq!(config.stream, Stream::StdOut);
        assert!(!config.flush);
        assert_eq!(config.max_object_depth, 7);
        assert_eq!(config.format, DEFAULT_FORMAT);
        assert!(config.level_colors.is_empty());

        let default =
            <ConsoleAppenderConfig as FromVariant>::from_variant(&Variant::Object(
                crate::variant_object::VariantObject::new(),
            ), 200)
            .unwrap();
        assert_eq!(default.stream, Stream::StdError);
        assert!(default.flush);
    }

    #[test]
    fn level_colors_convert_both_ways() {
        let mut level_color = MutableVariantObject::new();
        level_color
            .set("level", Variant::from("warn"))
            .set("color", Variant::from("brown"));
        let mut object = MutableVariantObject::new();
        object.set(
            "level_colors",
            Variant::Array(vec![Variant::Object(level_color.into_object())]),
        );
        let args = Variant::Object(object.into_object());
        let config =
            <ConsoleAppenderConfig as FromVariant>::from_variant(&args, 200).unwrap();
        assert_eq!(
            config.level_colors,
            vec![LevelColor::new(LogLevel::Warn, Color::Brown)]
        );
        let appender =
            ConsoleAppender::with_writer(config.clone(), Box::new(io::sink()));
        assert_eq!(appender.level_colors[LogLevel::Warn.value() as usize], Color::Brown);
        assert_eq!(
            appender.level_colors[LogLevel::Info.value() as usize],
            Color::ConsoleDefault
        );

        let round_trip = config.to_variant(200).unwrap();
        let restored =
            <ConsoleAppenderConfig as FromVariant>::from_variant(&round_trip, 200).unwrap();
        assert_eq!(restored.level_colors, config.level_colors);
    }

    #[test]
    fn colors_and_streams_match_the_cpp_enums() {
        assert_eq!(Color::Red.value(), 0);
        assert_eq!(Color::ConsoleDefault.value(), 7);
        assert_eq!(Color::from_value(7), Some(Color::ConsoleDefault));
        assert_eq!(Color::from_value(8), None);
        assert_eq!(Color::from_name("cyan"), Some(Color::Cyan));
        assert_eq!(Color::from_name("nope"), None);
        assert_eq!(Color::Red.ansi(), "\x1b[31m");
        assert_eq!(Stream::StdOut.value(), 0);
        assert_eq!(Stream::StdError.value(), 1);
        assert_eq!(Stream::from_name("std_error"), Some(Stream::StdError));
        assert_eq!(Stream::from_value(2), None);

        let blue = <Color as FromVariant>::from_variant(&Variant::from(3), 1).unwrap();
        assert_eq!(blue, Color::Blue);
        let out = <Stream as FromVariant>::from_variant(&Variant::from(0), 1).unwrap();
        assert_eq!(out, Stream::StdOut);

        // Registering through the appender API builds the console appender.
        let _guard = crate::log::test_lock();
        appender::create(
            "console-test",
            "console",
            &Variant::Object(crate::variant_object::VariantObject::new()),
        )
        .expect("console factory accepts an empty args object")
        .expect("console factory exists");
        assert!(appender::get("console-test").is_some());
    }
}
