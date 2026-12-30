//! Port of `libraries/fc/include/fc/io/json.hpp` and
//! `libraries/fc/src/io/json.cpp`.
//!
//! `fc::json` is the JSON reader/writer of fc, and its parser is deliberately
//! lenient: trailing commas, repeated commas, unquoted values that start with
//! a letter (which become strings), and numbers followed by letters (which
//! become the whole token as a string). This port keeps that grammar exactly,
//! including its odd corners:
//!
//! - Only the escapes `\t`, `\n`, `\r` and `\\` are translated. Every other
//!   escape yields the escaped character itself, so `\"` is `"`, `\/` is `/`
//!   and `\u0041` is the text `u0041`.
//! - Positive integers are `uint64`, negative ones `int64`, and a token with
//!   a `.` is a `double`. A token with an exponent (`1e5`) is a *string*,
//!   because `e` is a letter and ends the numeric scan.
//! - An object or array accepts `[,]`, `[1,]` and `{"a":1,}`.
//! - A NUL byte is an error in [`ParseType::Legacy`] and the end of the value
//!   in [`ParseType::BrokenNul`]; a `0x04` byte (or a `0xff` byte, which the
//!   C++ `signed char` sees as `EOF`) is an end-of-file error.
//!
//! The relaxed parser of `json_relaxed.hpp` is in [`crate::json_relaxed`]; it
//! is used by [`variants_from_string`], exactly as in the C++.
//!
//! ## Errors
//!
//! The C++ throws `fc::parse_error_exception`, `fc::eof_exception`,
//! `fc::assert_exception`, `fc::invalid_arg_exception` and `std::ios_base::
//! failure`. They all become [`Error`], whose cases stay distinguishable.
//!
//! The C++ wraps errors with `FC_RETHROW_EXCEPTIONS`/`FC_CAPTURE_AND_RETHROW`,
//! which appends logging context and a stack trace. This port keeps the
//! message of the throw site and leaves out the context and the trace, since
//! neither is reproducible. Where the C++ converts an end-of-file error into a
//! parse error (`objectFromStreamBase`), the port keeps the inner message:
//! `Unexpected EOF: <inner>`.
//!
//! Single-character arguments are formatted the way `fc::variant` formats
//! them in the C++ message: a `signed char` (or `char`, which promotes to
//! `int`) is an integer, so `Unexpected char '125'` is a `}`. Arguments that
//! are C++ strings are printed as text.
//!
//! Strings are byte strings in C++ and UTF-8 in Rust; text read from the
//! stream is converted with `from_utf8_lossy`, so valid UTF-8 is unchanged and
//! invalid bytes become U+FFFD. The rest of the crate follows the same rule.

use crate::buffered_iostream::BufferedIStream;
use crate::fstream::{IFStream, OFStream};
use crate::iostream::{IStream, OStream};
use crate::sstream::StringStream;
use fc_base::string::{to_double, to_int64, to_uint64, ParseError};
use fc_base::variant::{
    escape_string, pretty_print_json, FromVariant, OutputFormatting, ToVariant, Variant,
    VariantError, Variants, DEFAULT_MAX_RECURSION_DEPTH,
};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use std::fmt;
use std::io;
use std::path::Path;

/// `fc::json::parse_type`.
///
/// The exotic parsers (`strict_parser`, `relaxed_parser`,
/// `legacy_parser_with_string_doubles`) only exist in the C++ when
/// `WITH_EXOTIC_JSON_PARSERS` is defined, which this build does not do. The
/// relaxed parser is still ported, in [`crate::json_relaxed`], because
/// [`variants_from_string`] uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseType {
    /// `legacy_parser` (0).
    Legacy,
    /// `broken_nul_parser` (4): a NUL byte reads as a null variant.
    BrokenNul,
}

impl ParseType {
    /// The numeric value of the C++ enumerator.
    pub fn value(self) -> u32 {
        match self {
            ParseType::Legacy => 0,
            ParseType::BrokenNul => 4,
        }
    }
}

impl Default for ParseType {
    fn default() -> Self {
        ParseType::Legacy
    }
}

/// A failed JSON operation.
#[derive(Clone, Debug)]
pub enum Error {
    /// `fc::parse_error_exception`.
    Parse(String),
    /// `fc::eof_exception`.
    Eof(String),
    /// `fc::assert_exception`, from `FC_ASSERT`.
    Assert(String),
    /// `fc::invalid_arg_exception`.
    InvalidArgument(String),
    /// A stream or file error, `std::ios_base::failure` in C++.
    Io {
        /// The Rust error kind.
        kind: io::ErrorKind,
        /// The message of the original error.
        message: String,
    },
    /// A failure from `fc::variant`.
    Variant(VariantError),
}

impl Error {
    /// The message, without the tag that names the C++ exception class.
    pub fn message(&self) -> String {
        match self {
            Error::Parse(message)
            | Error::Eof(message)
            | Error::Assert(message)
            | Error::InvalidArgument(message) => message.clone(),
            Error::Io { message, .. } => message.clone(),
            Error::Variant(error) => error.message(),
        }
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Error::Parse(a), Error::Parse(b)) => a == b,
            (Error::Eof(a), Error::Eof(b)) => a == b,
            (Error::Assert(a), Error::Assert(b)) => a == b,
            (Error::InvalidArgument(a), Error::InvalidArgument(b)) => a == b,
            (
                Error::Io {
                    kind: kind_a,
                    message: message_a,
                },
                Error::Io {
                    kind: kind_b,
                    message: message_b,
                },
            ) => kind_a == kind_b && message_a == message_b,
            (Error::Variant(a), Error::Variant(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Variant(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            // The C++ stream throws eof_exception at end of file.
            Error::Eof(error.to_string())
        } else {
            Error::Io {
                kind: error.kind(),
                message: error.to_string(),
            }
        }
    }
}

impl From<VariantError> for Error {
    fn from(error: VariantError) -> Self {
        Error::Variant(error)
    }
}

impl From<ParseError> for Error {
    fn from(error: ParseError) -> Self {
        Error::Parse(error.message().to_string())
    }
}

/// A stream the parser can look at without consuming: the C++ `T& in` that
/// offers `peek()` and `get()`.
pub trait PeekStream: IStream {
    /// The next byte without consuming it.
    fn peek_byte(&mut self) -> io::Result<u8>;
}

impl<I: IStream> PeekStream for BufferedIStream<I> {
    fn peek_byte(&mut self) -> io::Result<u8> {
        self.peek()
    }
}

impl PeekStream for StringStream {
    fn peek_byte(&mut self) -> io::Result<u8> {
        self.peek()
    }
}

fn peek<I: PeekStream + ?Sized>(input: &mut I) -> Result<u8, Error> {
    Ok(input.peek_byte()?)
}

fn get<I: PeekStream + ?Sized>(input: &mut I) -> Result<u8, Error> {
    Ok(input.get()?)
}

fn parse_error(message: impl Into<String>) -> Error {
    Error::Parse(message.into())
}

fn eof_error(message: impl Into<String>) -> Error {
    Error::Eof(message.into())
}

/// A C++ `std::string` of one byte, as Rust text.
fn char_text(byte: u8) -> String {
    String::from_utf8_lossy(&[byte]).into_owned()
}

/// A C++ `char`/`signed char` message argument: `fc::variant` stores it as an
/// integer, so it prints as a number.
fn char_number(byte: u8) -> i32 {
    (byte as i8) as i32
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The C++ `skip_white_space`: space, tab, newline and carriage return.
pub(crate) fn skip_white_space<I: PeekStream + ?Sized>(
    input: &mut I,
) -> Result<bool, Error> {
    let mut skipped = false;
    loop {
        match peek(input)? {
            b' ' | b'\t' | b'\n' | b'\r' => {
                skipped = true;
                get(input)?;
            }
            _ => return Ok(skipped),
        }
    }
}

/// The C++ `parseEscape`: only `t`, `n`, `r` and `\\` are special.
pub(crate) fn parse_escape<I: PeekStream + ?Sized>(
    input: &mut I,
) -> Result<u8, Error> {
    if peek(input)? == b'\\' {
        get(input)?;
        let c = peek(input)?;
        match c {
            b't' | b'n' | b'r' | b'\\' => {
                get(input)?;
                Ok(match c {
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'r' => b'\r',
                    _ => b'\\',
                })
            }
            other => {
                get(input)?;
                Ok(other)
            }
        }
    } else {
        Err(parse_error("Expected '\\'"))
    }
}

/// The legacy `stringFromStream`: read a double-quoted string.
pub(crate) fn string_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
) -> Result<String, Error> {
    let mut token: Vec<u8> = Vec::new();
    let c = peek(input)?;
    if c != b'"' {
        return Err(parse_error(format!(
            "Expected '\"' but read '{}'",
            char_text(c)
        )));
    }
    get(input)?;
    loop {
        let c = peek(input)?;
        match c {
            b'\\' => token.push(parse_escape(input)?),
            0x04 => {
                return Err(parse_error(format!(
                    "EOF before closing '\"' in string '{}'",
                    lossy(&token)
                )))
            }
            b'"' => {
                get(input)?;
                return Ok(lossy(&token));
            }
            other => {
                token.push(other);
                get(input)?;
            }
        }
    }
}

/// The legacy `stringFromToken`: an unquoted run of letters, digits and
/// `_-. :/`, stopping before anything else.
pub(crate) fn string_from_token<I: PeekStream + ?Sized>(
    input: &mut I,
) -> Result<String, Error> {
    let mut token: Vec<u8> = Vec::new();
    loop {
        let c = match peek(input) {
            Ok(c) => c,
            Err(Error::Eof(_)) | Err(Error::Io { .. }) => return Ok(lossy(&token)),
            Err(error) => return Err(error),
        };
        match c {
            b'\\' => token.push(parse_escape(input)?),
            b'\t' | b' ' | 0 | b'\n' => {
                get(input)?;
                return Ok(lossy(&token));
            }
            _ => {
                if c.is_ascii_alphanumeric()
                    || matches!(c, b'_' | b'-' | b'.' | b':' | b'/')
                {
                    token.push(c);
                    get(input)?;
                } else {
                    return Ok(lossy(&token));
                }
            }
        }
    }
}

/// `format_string`'s rendering of a variant argument: containers as JSON,
/// scalars as their string form.
fn render_variant(value: &Variant) -> String {
    if value.is_object() || value.is_array() {
        match to_string_with(
            value,
            OutputFormatting::StringifyLargeIntsAndDoubles,
            DEFAULT_MAX_RECURSION_DEPTH,
        ) {
            Ok(text) => text,
            Err(_) => "[\"ERROR_WHILE_CONVERTING_VALUE_TO_STRING\"]".to_string(),
        }
    } else {
        value.as_string().unwrap_or_default()
    }
}

/// The C++ `objectFromStreamBase`: the shared object grammar of both parsers.
pub(crate) fn object_from_stream_base<I, K, V>(
    input: &mut I,
    mut get_key: K,
    mut get_value: V,
) -> Result<VariantObject, Error>
where
    I: PeekStream,
    K: FnMut(&mut I) -> Result<String, Error>,
    V: FnMut(&mut I) -> Result<Variant, Error>,
{
    let mut object = MutableVariantObject::new();
    let result = (|| -> Result<(), Error> {
        let c = peek(input)?;
        if c != b'{' {
            return Err(parse_error(format!(
                "Expected '{{', but read '{}'",
                char_text(c)
            )));
        }
        get(input)?;
        while peek(input)? != b'}' {
            if peek(input)? == b',' {
                get(input)?;
                continue;
            }
            if skip_white_space(input)? {
                continue;
            }
            let key = get_key(input)?;
            skip_white_space(input)?;
            if peek(input)? != b':' {
                return Err(parse_error(format!("Expected ':' after key \"{}\"", key)));
            }
            get(input)?;
            let value = get_value(input)?;
            object.push(key, value);
        }
        if peek(input)? == b'}' {
            get(input)?;
            return Ok(());
        }
        Err(parse_error(format!(
            "Expected '}}' after {}",
            render_variant(&object.as_variant())
        )))
    })();
    match result {
        Err(Error::Eof(message)) => Err(parse_error(format!("Unexpected EOF: {message}"))),
        Err(Error::Io { message, .. }) => {
            Err(parse_error(format!("Unexpected EOF: {message}")))
        }
        Err(error) => Err(error),
        Ok(()) => Ok(object.into_object()),
    }
}

/// The C++ `arrayFromStreamBase`: the shared array grammar of both parsers.
pub(crate) fn array_from_stream_base<I, V>(
    input: &mut I,
    mut get_value: V,
) -> Result<Variants, Error>
where
    I: PeekStream,
    V: FnMut(&mut I) -> Result<Variant, Error>,
{
    let mut array: Variants = Vec::new();
    if peek(input)? != b'[' {
        return Err(parse_error("Expected '['"));
    }
    get(input)?;
    while peek(input)? != b']' {
        if peek(input)? == b',' {
            get(input)?;
            continue;
        }
        if skip_white_space(input)? {
            continue;
        }
        array.push(get_value(input)?);
    }
    if peek(input)? != b']' {
        return Err(parse_error(format!(
            "Expected ']' after parsing {}",
            render_variant(&Variant::Array(array.clone()))
        )));
    }
    get(input)?;
    Ok(array)
}

fn object_from_stream<I: PeekStream>(
    input: &mut I,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<VariantObject, Error> {
    object_from_stream_base(
        input,
        string_from_stream,
        |input| variant_from_stream(input, parse_type, max_depth),
    )
}

fn array_from_stream<I: PeekStream>(
    input: &mut I,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<Variants, Error> {
    array_from_stream_base(input, |input| {
        variant_from_stream(input, parse_type, max_depth)
    })
}

fn number_from_stream<I: PeekStream>(input: &mut I) -> Result<Variant, Error> {
    let mut text = String::new();
    let mut dot = false;
    let mut negative = false;
    if peek(input)? == b'-' {
        negative = true;
        text.push(get(input)? as char);
    }
    let mut done = false;
    while !done {
        let c = match peek(input) {
            Ok(c) => c,
            Err(Error::Eof(_)) | Err(Error::Io { .. }) => break,
            Err(error) => return Err(error),
        };
        // The C++ loop condition is `while ((c = in.peek()) && !done)`, so a
        // NUL byte also ends it, without being consumed.
        if c == 0 {
            break;
        }
        match c {
            b'.' => {
                if dot {
                    return Err(parse_error(
                        "Can't parse a number with two decimal places",
                    ));
                }
                dot = true;
                text.push(get(input)? as char);
            }
            b'0'..=b'9' => text.push(get(input)? as char),
            _ => {
                if c.is_ascii_alphanumeric() {
                    text.push_str(&string_from_token(input)?);
                    return Ok(Variant::String(text));
                }
                done = true;
            }
        }
    }
    if text == "-." || text == "." || text == "-" {
        return Err(parse_error(format!(
            "Can't parse token \"{}\" as a JSON numeric constant",
            text
        )));
    }
    if dot {
        return Ok(Variant::Double(to_double(&text)?));
    }
    if negative {
        return Ok(Variant::Int64(to_int64(&text)?));
    }
    Ok(Variant::Uint64(to_uint64(&text)?))
}

fn token_from_stream<I: PeekStream>(input: &mut I) -> Result<Variant, Error> {
    let mut text = String::new();
    let mut received_eof = false;
    loop {
        let c = match peek(input) {
            Ok(c) => c,
            Err(Error::Eof(_)) | Err(Error::Io { .. }) => {
                received_eof = true;
                break;
            }
            Err(error) => return Err(error),
        };
        if c == 0 {
            break;
        }
        match c {
            b'n' | b'u' | b'l' | b't' | b'r' | b'e' | b'f' | b'a' | b's' => {
                text.push(get(input)? as char)
            }
            _ => break,
        }
    }
    match text.as_str() {
        "null" => Ok(Variant::Null),
        "true" => Ok(Variant::Bool(true)),
        "false" => Ok(Variant::Bool(false)),
        _ => {
            if received_eof {
                if text.is_empty() {
                    Err(eof_error("Unexpected EOF"))
                } else {
                    Ok(Variant::String(text))
                }
            } else {
                // A partial or malformed token is an unquoted string.
                text.push_str(&string_from_token(input)?);
                Ok(Variant::String(text))
            }
        }
    }
}

fn unexpected_char<I: PeekStream + ?Sized>(
    input: &mut I,
    c: u8,
) -> Result<Variant, Error> {
    let token = string_from_token(input)?;
    Err(parse_error(format!(
        "Unexpected char '{}' in \"{}\"",
        char_number(c),
        token
    )))
}

fn variant_from_stream<I: PeekStream>(
    input: &mut I,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<Variant, Error> {
    if max_depth == 0 {
        return Err(parse_error("Too many nested items in JSON input!"));
    }
    skip_white_space(input)?;
    let c = peek(input)?;
    match c {
        b'"' => Ok(Variant::String(string_from_stream(input)?)),
        b'{' => Ok(Variant::Object(object_from_stream(
            input,
            parse_type,
            max_depth - 1,
        )?)),
        b'[' => Ok(Variant::Array(array_from_stream(
            input,
            parse_type,
            max_depth - 1,
        )?)),
        b'-' | b'.' | b'0'..=b'9' => number_from_stream(input),
        b'n' | b't' | b'f' => token_from_stream(input),
        0x04 => Err(eof_error("unexpected end of file")),
        // `signed char c = in.peek()` makes the byte 0xff equal to EOF (-1).
        0xff => Err(eof_error("unexpected end of file")),
        0 => {
            if parse_type == ParseType::BrokenNul {
                Ok(Variant::Null)
            } else {
                unexpected_char(input, c)
            }
        }
        _ => unexpected_char(input, c),
    }
}

/// Parse one JSON value from text, with the C++ defaults: the legacy parser
/// and a depth of [`DEFAULT_MAX_RECURSION_DEPTH`].
pub fn from_string(input: &str) -> Result<Variant, Error> {
    from_string_with(input, ParseType::Legacy, DEFAULT_MAX_RECURSION_DEPTH)
}

/// `fc::json::from_string(str, ptype, max_depth)`.
pub fn from_string_with(
    input: &str,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<Variant, Error> {
    let mut stream = BufferedIStream::new(StringStream::from_string(input));
    from_stream_with(&mut stream, parse_type, max_depth)
}

/// Parse one JSON value from a stream, with the C++ defaults.
pub fn from_stream<I: PeekStream>(input: &mut I) -> Result<Variant, Error> {
    from_stream_with(input, ParseType::Legacy, DEFAULT_MAX_RECURSION_DEPTH)
}

/// `fc::json::from_stream(buffered_istream&, ptype, max_depth)`.
pub fn from_stream_with<I: PeekStream>(
    input: &mut I,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<Variant, Error> {
    variant_from_stream(input, parse_type, max_depth)
}

/// Parse a sequence of relaxed JSON values, as `fc::json::variants_from_string`
/// with the default depth.
pub fn variants_from_string(input: &str) -> Result<Variants, Error> {
    variants_from_string_with(input, DEFAULT_MAX_RECURSION_DEPTH)
}

/// `fc::json::variants_from_string(str, ptype, max_depth)`.
///
/// The C++ ignores `ptype` and always uses the relaxed parser, so there is no
/// parser-type argument here.
pub fn variants_from_string_with(
    input: &str,
    max_depth: u32,
) -> Result<Variants, Error> {
    let mut stream = StringStream::from_string(input);
    let mut result = Vec::new();
    loop {
        match crate::json_relaxed::variant_from_stream(&mut stream, false, max_depth) {
            Ok(value) => result.push(value),
            Err(Error::Eof(_)) => return Ok(result),
            Err(error) => return Err(error),
        }
    }
}

/// `fc::json::is_valid`: false for empty input, an error for malformed input,
/// and true only when the value is followed by end of file.
pub fn is_valid(input: &str) -> Result<bool, Error> {
    is_valid_with(input, ParseType::Legacy, DEFAULT_MAX_RECURSION_DEPTH)
}

/// `fc::json::is_valid(str, ptype, max_depth)`.
pub fn is_valid_with(
    input: &str,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<bool, Error> {
    if input.is_empty() {
        return Ok(false);
    }
    let mut stream = BufferedIStream::new(StringStream::from_string(input));
    from_stream_with(&mut stream, parse_type, max_depth)?;
    match stream.peek() {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Write `text` as a quoted, escaped JSON string.
pub fn to_stream_string<O: OStream + ?Sized>(
    out: &mut O,
    text: &str,
) -> Result<(), Error> {
    out.write(escape_string(text).as_bytes())?;
    Ok(())
}

/// Write one variant as JSON, with the C++ depth check.
pub fn to_stream<O: OStream + ?Sized>(
    out: &mut O,
    value: &Variant,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), Error> {
    if max_depth == 0 {
        return Err(Error::Assert("Too many nested objects!".to_string()));
    }
    match value {
        Variant::Null => write_text(out, "null"),
        Variant::Int64(number) => {
            if format == OutputFormatting::StringifyLargeIntsAndDoubles
                && (*number > i32::MAX as i64 || *number < i32::MIN as i64)
            {
                write_text(out, &format!("\"{}\"", value.as_string()?))
            } else {
                write_text(out, &number.to_string())
            }
        }
        Variant::Uint64(number) => {
            if format == OutputFormatting::StringifyLargeIntsAndDoubles
                && *number > 0xffff_ffff
            {
                write_text(out, &format!("\"{}\"", value.as_string()?))
            } else {
                write_text(out, &number.to_string())
            }
        }
        Variant::Double(_) => {
            let text = value.as_string()?;
            if format == OutputFormatting::StringifyLargeIntsAndDoubles {
                write_text(out, &format!("\"{}\"", text))
            } else {
                write_text(out, &text)
            }
        }
        Variant::Bool(_) => write_text(out, &value.as_string()?),
        Variant::String(text) => to_stream_string(out, text),
        Variant::Blob(_) => to_stream_string(out, &value.as_string()?),
        Variant::Array(values) => {
            to_stream_variants(out, values, format, max_depth - 1)
        }
        Variant::Object(object) => {
            to_stream_object(out, object, format, max_depth - 1)
        }
    }
}

/// The C++ `to_stream(os, const variants&, format, max_depth)`.
pub fn to_stream_variants<O: OStream + ?Sized>(
    out: &mut O,
    values: &Variants,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), Error> {
    write_text(out, "[")?;
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            write_text(out, ",")?;
        }
        to_stream(out, value, format, max_depth)?;
    }
    write_text(out, "]")
}

/// The C++ `to_stream(os, const variant_object&, format, max_depth)`.
pub fn to_stream_object<O: OStream + ?Sized>(
    out: &mut O,
    object: &VariantObject,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), Error> {
    write_text(out, "{")?;
    for (index, entry) in object.iter().enumerate() {
        if index > 0 {
            write_text(out, ",")?;
        }
        out.write(escape_string(entry.key()).as_bytes())?;
        write_text(out, ":")?;
        to_stream(out, entry.value(), format, max_depth)?;
    }
    write_text(out, "}")
}

fn write_text<O: OStream + ?Sized>(out: &mut O, text: &str) -> Result<(), Error> {
    out.write(text.as_bytes())?;
    Ok(())
}

/// `fc::json::to_string` with the C++ defaults.
pub fn to_string(value: &Variant) -> Result<String, Error> {
    to_string_with(
        value,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        DEFAULT_MAX_RECURSION_DEPTH,
    )
}

/// `fc::json::to_string(v, format, max_depth)`.
pub fn to_string_with(
    value: &Variant,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<String, Error> {
    let mut out: Vec<u8> = Vec::new();
    to_stream(&mut out, value, format, max_depth)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// `fc::json::to_pretty_string` with the C++ defaults.
pub fn to_pretty_string(value: &Variant) -> Result<String, Error> {
    to_pretty_string_with(
        value,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        DEFAULT_MAX_RECURSION_DEPTH,
    )
}

/// `fc::json::to_pretty_string(v, format, max_depth)`: the compact form,
/// re-indented by [`pretty_print`].
pub fn to_pretty_string_with(
    value: &Variant,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<String, Error> {
    Ok(pretty_print(&to_string_with(value, format, max_depth)?, 2))
}

/// The C++ `pretty_print`: a textual pass over compact JSON.
///
/// The implementation is shared with `fc-base`, which already ported it for
/// `fc::variant`.
pub fn pretty_print(text: &str, indent: u8) -> String {
    pretty_print_json(text, indent)
}

/// `fc::json::save_to_file` with the C++ defaults: pretty output.
pub fn save_to_file(
    value: &Variant,
    path: impl AsRef<Path>,
) -> Result<(), Error> {
    save_to_file_with(
        value,
        path,
        true,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        DEFAULT_MAX_RECURSION_DEPTH,
    )
}

/// `fc::json::save_to_file(v, path, pretty, format, max_depth)`.
pub fn save_to_file_with(
    value: &Variant,
    path: impl AsRef<Path>,
    pretty: bool,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), Error> {
    let mut out = OFStream::new();
    out.open(path)?;
    if pretty {
        let text = to_pretty_string_with(value, format, max_depth)?;
        out.write(text.as_bytes())?;
    } else {
        to_stream(&mut out, value, format, max_depth)?;
    }
    out.flush()?;
    Ok(())
}

/// `fc::json::from_file` with the C++ defaults.
pub fn from_file(path: impl AsRef<Path>) -> Result<Variant, Error> {
    from_file_with(path, ParseType::Legacy, DEFAULT_MAX_RECURSION_DEPTH)
}

/// `fc::json::from_file(path, ptype, max_depth)`.
pub fn from_file_with(
    path: impl AsRef<Path>,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<Variant, Error> {
    let mut file = IFStream::new();
    file.open(path)?;
    let mut stream = BufferedIStream::new(file);
    from_stream_with(&mut stream, parse_type, max_depth)
}

/// The templated `json::to_string<T>`: convert with [`ToVariant`], then write.
pub fn to_string_of<T: ToVariant + ?Sized>(
    value: &T,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<String, Error> {
    let variant = value.to_variant(max_depth)?;
    to_string_with(&variant, format, max_depth)
}

/// The templated `json::to_pretty_string<T>`.
pub fn to_pretty_string_of<T: ToVariant + ?Sized>(
    value: &T,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<String, Error> {
    let variant = value.to_variant(max_depth)?;
    to_pretty_string_with(&variant, format, max_depth)
}

/// The templated `json::save_to_file<T>`.
pub fn save_value_to_file<T: ToVariant + ?Sized>(
    value: &T,
    path: impl AsRef<Path>,
    pretty: bool,
    format: OutputFormatting,
    max_depth: u32,
) -> Result<(), Error> {
    let variant = value.to_variant(max_depth)?;
    save_to_file_with(&variant, path, pretty, format, max_depth)
}

/// The templated `json::from_file<T>`: parse, then convert with [`FromVariant`].
pub fn from_file_as<T: FromVariant>(
    path: impl AsRef<Path>,
    parse_type: ParseType,
    max_depth: u32,
) -> Result<T, Error> {
    let value = from_file_with(path, parse_type, max_depth)?;
    Ok(T::from_variant(&value, max_depth)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fstream::read_file_contents;
    use std::env;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn parse(input: &str) -> Variant {
        from_string(input).unwrap()
    }

    /// `Variant`'s `PartialEq` is the C++ `operator==`, which never equates
    /// nulls, arrays or objects; tests compare structurally instead.
    fn assert_same(actual: Variant, expected: Variant) {
        assert!(
            actual.identical(&expected),
            "left: {actual:?}\nright: {expected:?}"
        );
    }

    fn object(entries: &[(&str, Variant)]) -> Variant {
        let mut mutable = MutableVariantObject::new();
        for (key, value) in entries {
            mutable.push(*key, value.clone());
        }
        Variant::Object(mutable.into_object())
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!(
            "fc-io-json-{}-{}-{}",
            std::process::id(),
            unique,
            name
        ))
    }

    #[test]
    fn parses_every_value_kind() {
        assert_same(parse("null"), Variant::Null);
        assert_same(parse("true"), Variant::Bool(true));
        assert_same(parse("false"), Variant::Bool(false));
        assert_same(parse("\"text\""), Variant::String("text".to_string()));
        assert_same(parse("42"), Variant::Uint64(42));
        assert_same(parse("-42"), Variant::Int64(-42));
        assert_same(parse("1.5"), Variant::Double(1.5));
        assert_same(parse("[]"), Variant::Array(Vec::new()));
        assert_same(parse("{}"), object(&[]));
    }

    #[test]
    fn parses_nested_structures() {
        let value = parse(r#"{"a":[1,true,null,{"b":"c"}],"d":{"e":-2}}"#);
        let expected = object(&[
            (
                "a",
                Variant::Array(vec![
                    Variant::Uint64(1),
                    Variant::Bool(true),
                    Variant::Null,
                    object(&[("b", Variant::String("c".to_string()))]),
                ]),
            ),
            ("d", object(&[("e", Variant::Int64(-2))])),
        ]);
        assert!(value.identical(&expected), "{value:?}");
    }

    #[test]
    fn parses_escapes_and_unicode() {
        assert_same(
            parse(r#""a\nb\tc\rd\\e\"""#),
            Variant::String("a\nb\tc\rd\\e\"".to_string()),
        );
        // Only t, n, r and \\ are special; the rest yields the raw character.
        assert_same(parse(r#""\/""#), Variant::String("/".to_string()));
        assert_same(parse(r#""\u0041""#), Variant::String("u0041".to_string()));
        assert_same(
            parse("\"héllo ☃\""),
            Variant::String("héllo ☃".to_string()),
        );
        // Raw control characters are kept in strings.
        assert_same(parse("\"a\nb\""), Variant::String("a\nb".to_string()));
    }

    #[test]
    fn accepts_the_lenient_cpp_grammar() {
        // Trailing and repeated commas.
        assert_same(parse("[1,]"), Variant::Array(vec![Variant::Uint64(1)]));
        assert_same(
            parse("[,1,,2,]"),
            Variant::Array(vec![Variant::Uint64(1), Variant::Uint64(2)]),
        );
        assert_same(parse(r#"{"a":1,}"#), object(&[("a", Variant::Uint64(1))]));
        assert_same(parse("{,}"), object(&[]));
        // A number followed by a letter is the whole token as a string.
        assert_same(parse("123abc"), Variant::String("123abc".to_string()));
        assert_same(parse("0x10"), Variant::String("0x10".to_string()));
        // An exponent is a letter, so it ends the numeric scan.
        assert_same(parse("1e5"), Variant::String("1e5".to_string()));
        // A partial word is a string too.
        assert_same(parse("tru"), Variant::String("tru".to_string()));
        assert_same(parse("nulx"), Variant::String("nulx".to_string()));
        // A complete word returns before the extra text.
        assert_same(parse("truex"), Variant::Bool(true));
        assert_same(parse("nullz"), Variant::Null);
    }

    #[test]
    fn number_edge_cases() {
        assert_same(parse("18446744073709551615"), Variant::Uint64(u64::MAX));
        assert_same(parse("-9223372036854775808"), Variant::Int64(i64::MIN));
        assert_same(parse("-0"), Variant::Int64(0));
        assert_same(parse(".5"), Variant::Double(0.5));
        assert_same(parse("-.5"), Variant::Double(-0.5));
        assert_same(parse("0.1"), Variant::Double(0.1));
        assert_same(parse("0"), Variant::Uint64(0));
        // Overflow is reported by the fc conversion, as in C++.
        assert_eq!(
            from_string("18446744073709551616").unwrap_err(),
            Error::Parse("Couldn't parse uint64_t".to_string())
        );
        assert_eq!(
            from_string("-9223372036854775809").unwrap_err(),
            Error::Parse("Couldn't parse int64_t".to_string())
        );
    }

    #[test]
    fn malformed_inputs_report_the_cpp_messages() {
        assert_eq!(from_string("").unwrap_err(), Error::Eof("stringstream".to_string()));
        assert_eq!(
            from_string("{").unwrap_err(),
            Error::Parse("Unexpected EOF: stringstream".to_string())
        );
        assert_eq!(from_string("[").unwrap_err(), Error::Eof("stringstream".to_string()));
        assert_eq!(
            from_string("\"abc").unwrap_err(),
            Error::Eof("stringstream".to_string())
        );
        assert_eq!(
            from_string("{\"a\":1").unwrap_err(),
            Error::Parse("Unexpected EOF: stringstream".to_string())
        );
        assert_eq!(
            from_string("1.2.3").unwrap_err(),
            Error::Parse("Can't parse a number with two decimal places".to_string())
        );
        assert_eq!(
            from_string(".").unwrap_err(),
            Error::Parse("Can't parse token \".\" as a JSON numeric constant".to_string())
        );
        assert_eq!(
            from_string("-").unwrap_err(),
            Error::Parse("Can't parse token \"-\" as a JSON numeric constant".to_string())
        );
        assert_eq!(
            from_string("{a:1}").unwrap_err(),
            Error::Parse("Expected '\"' but read 'a'".to_string())
        );
        assert_eq!(
            from_string("{\"a\" 1}").unwrap_err(),
            Error::Parse("Expected ':' after key \"a\"".to_string())
        );
        // A signed char prints as its integer value.
        assert_eq!(
            from_string("}").unwrap_err(),
            Error::Parse("Unexpected char '125' in \"\"".to_string())
        );
        assert_eq!(
            from_string("[").unwrap_err(),
            Error::Eof("stringstream".to_string())
        );
    }

    #[test]
    fn nul_and_caret_d_handling() {
        let text = "\0";
        assert_eq!(
            from_string_with(text, ParseType::Legacy, 200).unwrap_err(),
            Error::Parse("Unexpected char '0' in \"\"".to_string())
        );
        assert_same(
            from_string_with(text, ParseType::BrokenNul, 200).unwrap(),
            Variant::Null,
        );
        assert_eq!(
            from_string("\u{4}").unwrap_err(),
            Error::Eof("unexpected end of file".to_string())
        );
        // 0xff is EOF to the C++ signed char. A Rust `str` cannot hold that
        // byte, so feed the stream raw bytes.
        let mut stream = BufferedIStream::new(StringStream::from_bytes(&[0xff]));
        assert_eq!(
            from_stream_with(&mut stream, ParseType::Legacy, 200).unwrap_err(),
            Error::Eof("unexpected end of file".to_string())
        );
    }

    #[test]
    fn depth_limits_match_the_cpp() {
        let ten = "[[[[[[[[[[]]]]]]]]]]";
        assert!(from_string(ten).is_ok());
        assert_eq!(
            from_string_with(ten, ParseType::Legacy, 9).unwrap_err(),
            Error::Parse("Too many nested items in JSON input!".to_string())
        );
        // Scalars count as a level too, so a flat object needs two.
        assert!(from_string_with("{\"a\":1}", ParseType::Legacy, 1).is_err());
        assert!(from_string_with("{\"a\":1}", ParseType::Legacy, 2).is_ok());
        assert!(from_string_with("null", ParseType::Legacy, 1).is_ok());
        assert!(from_string_with("null", ParseType::Legacy, 0).is_err());
    }

    #[test]
    fn writes_every_value_kind() {
        assert_eq!(to_string(&Variant::Null).unwrap(), "null");
        assert_eq!(to_string(&Variant::Bool(true)).unwrap(), "true");
        assert_eq!(to_string(&Variant::Bool(false)).unwrap(), "false");
        assert_eq!(
            to_string(&Variant::String("x".to_string())).unwrap(),
            "\"x\""
        );
        assert_eq!(to_string(&Variant::Uint64(7)).unwrap(), "7");
        assert_eq!(to_string(&Variant::Int64(-7)).unwrap(), "-7");
        assert_eq!(
            to_string(&object(&[("k", Variant::Uint64(1))])).unwrap(),
            "{\"k\":1}"
        );
        assert_eq!(
            to_string(&Variant::Array(vec![Variant::Uint64(1), Variant::Null])).unwrap(),
            "[1,null]"
        );
    }

    #[test]
    fn writes_numbers_like_the_cpp() {
        let stringify = OutputFormatting::StringifyLargeIntsAndDoubles;
        let legacy = OutputFormatting::LegacyGenerator;
        assert_eq!(to_string_with(&Variant::Int64(7), stringify, 200).unwrap(), "7");
        assert_eq!(
            to_string_with(&Variant::Int64(i32::MAX as i64), stringify, 200).unwrap(),
            "2147483647"
        );
        assert_eq!(
            to_string_with(&Variant::Int64(i32::MAX as i64 + 1), stringify, 200).unwrap(),
            "\"2147483648\""
        );
        assert_eq!(
            to_string_with(&Variant::Int64(i32::MIN as i64), stringify, 200).unwrap(),
            "-2147483648"
        );
        assert_eq!(
            to_string_with(&Variant::Int64(i32::MIN as i64 - 1), stringify, 200).unwrap(),
            "\"-2147483649\""
        );
        assert_eq!(
            to_string_with(&Variant::Int64(i64::MAX), stringify, 200).unwrap(),
            format!("\"{}\"", i64::MAX)
        );
        assert_eq!(
            to_string_with(&Variant::Int64(i64::MAX), legacy, 200).unwrap(),
            i64::MAX.to_string()
        );
        assert_eq!(
            to_string_with(&Variant::Uint64(0xffff_ffff), stringify, 200).unwrap(),
            "4294967295"
        );
        assert_eq!(
            to_string_with(&Variant::Uint64(0x1_0000_0000), stringify, 200).unwrap(),
            "\"4294967296\""
        );
        assert_eq!(
            to_string_with(&Variant::Uint64(u64::MAX), legacy, 200).unwrap(),
            u64::MAX.to_string()
        );
        assert_eq!(
            to_string_with(&Variant::Double(0.5), stringify, 200).unwrap(),
            "\"0.50000000000000000\""
        );
        assert_eq!(
            to_string_with(&Variant::Double(0.5), legacy, 200).unwrap(),
            "0.50000000000000000"
        );
    }

    #[test]
    fn writes_escaped_strings() {
        let text = "a\"b\\c\n\t\r\u{8}\u{c}\u{1}";
        assert_eq!(
            to_string(&Variant::String(text.to_string())).unwrap(),
            "\"a\\\"b\\\\c\\n\\t\\r\\b\\f\\u0001\""
        );
        // Non-ASCII text stays as UTF-8.
        assert_eq!(
            to_string(&Variant::String("héllo".to_string())).unwrap(),
            "\"héllo\""
        );
    }

    #[test]
    fn writer_depth_limit_is_an_assert() {
        let ten = "[[[[[[[[[[]]]]]]]]]]";
        let value = parse(ten);
        assert_eq!(
            to_string_with(&value, OutputFormatting::StringifyLargeIntsAndDoubles, 9)
                .unwrap_err(),
            Error::Assert("Too many nested objects!".to_string())
        );
        assert_eq!(to_string(&value).unwrap(), ten);
    }

    #[test]
    fn pretty_prints_like_the_cpp() {
        let value = parse(r#"{"a":[1,2],"b":{}}"#);
        assert_eq!(
            to_pretty_string(&value).unwrap(),
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {}\n}"
        );
        assert_eq!(to_pretty_string(&Variant::Null).unwrap(), "null");
    }

    #[test]
    fn is_valid_requires_a_complete_parse_and_eof() {
        assert!(!is_valid("").unwrap());
        assert!(is_valid("null").unwrap());
        assert!(!is_valid("null ").unwrap());
        assert!(is_valid("[]").unwrap());
        assert!(is_valid("{}").unwrap());
        assert!(!is_valid("{}x").unwrap());
        assert!(is_valid("123").unwrap());
        assert!(is_valid("nul").unwrap());
        assert!(is_valid("[").is_err());
    }

    #[test]
    fn round_trips_through_the_writer() {
        let text = r#"{"a":[1,-2,true,null,"s",1.25],"b":{}}"#;
        let value = parse(text);
        let written =
            to_string_with(&value, OutputFormatting::LegacyGenerator, 200).unwrap();
        let again = parse(&written);
        assert!(value.identical(&again), "{written}");
    }

    #[test]
    fn variants_from_string_reads_a_sequence() {
        let values = variants_from_string("1 2 null \"x\"").unwrap();
        let expected = vec![
            Variant::Uint64(1),
            Variant::Uint64(2),
            Variant::Null,
            Variant::String("x".to_string()),
        ];
        assert_eq!(values.len(), expected.len());
        for (value, wanted) in values.iter().zip(expected.iter()) {
            assert!(value.identical(wanted), "{value:?} != {wanted:?}");
        }
        assert!(variants_from_string("").unwrap().is_empty());
        // The relaxed parser does not skip comments, so `//` is a word.
        let values = variants_from_string("// hi").unwrap();
        assert_eq!(values.len(), 2);
        assert!(values[0].identical(&Variant::String("//".to_string())));
        assert!(values[1].identical(&Variant::String("hi".to_string())));
    }

    #[test]
    fn saves_and_loads_files() {
        let path = temp_path("save");
        let value = parse(r#"{"a":[1,2,3],"b":"x"}"#);
        save_to_file_with(
            &value,
            &path,
            false,
            OutputFormatting::StringifyLargeIntsAndDoubles,
            200,
        )
        .unwrap();
        assert!(from_file(&path).unwrap().identical(&value));

        save_to_file(&value, &path).unwrap();
        let pretty = read_file_contents(&path).unwrap();
        assert!(pretty.contains('\n'));
        assert!(from_file(&path).unwrap().identical(&value));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn generic_wrappers_convert_with_fc_base() {
        assert_eq!(
            to_string_of(
                &vec![1u64, 2u64],
                OutputFormatting::LegacyGenerator,
                200
            )
            .unwrap(),
            "[1,2]"
        );
        let path = temp_path("generic");
        save_value_to_file(
            &vec![1u64, 2u64],
            &path,
            false,
            OutputFormatting::LegacyGenerator,
            200,
        )
        .unwrap();
        let back: Vec<u64> = from_file_as(&path, ParseType::Legacy, 200).unwrap();
        assert_eq!(back, vec![1, 2]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_is_an_error() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert!(from_file(&path).is_err());
    }
}
