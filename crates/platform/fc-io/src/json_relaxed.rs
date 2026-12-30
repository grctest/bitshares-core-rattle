//! Port of `libraries/fc/include/fc/io/json_relaxed.hpp`.
//!
//! This is fc's relaxed JSON parser, and its strict mode. It shares the object
//! and array grammar with [`crate::json`] and extends the value grammar:
//!
//! - strings may be single-quoted, raw (`r".."` or `R'..'`, no escapes) or
//!   triple-quoted (the quote three times, so newlines are allowed);
//! - words may be unquoted, so `{a:1}` and `hello` parse;
//! - `null`, `true` and `false` are words, and any other word is a string;
//! - numbers may start with `+`, and `0x`, `0o` and `0b` prefixes are
//!   understood (see the quirks below);
//! - a comma before `]` or `}` is accepted, through the shared grammar.
//!
//! Comments are **not** skipped: `//` is just an unquoted word. That is what
//! the C++ does, so the port does the same.
//!
//! Quirks kept exactly:
//!
//! - A token containing `.` comes back as a *string* (`1.5` is `"1.5"`),
//!   because the C++ returns before converting it.
//! - Binary literals lose their first digit: `0b101` parses from index 3.
//! - Octal and hexadecimal literals parse from just after the prefix letter.
//! - Letter digits are accepted in any base: in base 10, `a` counts as 10.
//! - `parseInt` only looks at `token[0]` for the sign, so a signed literal is
//!   negated after the unsigned magnitude is parsed.
//!
//! [`strict`] mode turns the relaxed extensions into parse errors, as in the
//! C++ `json_relaxed::variant_from_stream<T, true>`. It is not reachable from
//! [`crate::json::ParseType`] in this build (`WITH_EXOTIC_JSON_PARSERS` is not
//! defined), but it is part of the source and is ported here.
//!
//! The error type is [`crate::json::Error`]; messages are the C++ format
//! strings, with the same integer formatting of single-character arguments.

use super::json::{
    array_from_stream_base, object_from_stream_base, parse_escape, skip_white_space,
    string_from_token, Error, PeekStream,
};
use super::sstream::StringStream;
use fc_base::string::to_double;
use fc_base::variant::{Variant, Variants};
use fc_base::variant_object::VariantObject;

/// A C++ `std::string` built from bytes, as Rust text.
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A C++ `char`/`signed char` message argument, which `fc::variant` stores as
/// an integer and prints as a number.
fn char_number(byte: u8) -> i32 {
    (byte as i8) as i32
}

fn parse_error(message: impl Into<String>) -> Error {
    Error::Parse(message.into())
}

fn eof_error(message: impl Into<String>) -> Error {
    Error::Eof(message.into())
}

/// The C++ `std::string::operator[](i)` at `i == size()`: the NUL terminator.
fn byte_at(bytes: &[u8], index: usize) -> u8 {
    if index < bytes.len() {
        bytes[index]
    } else {
        0
    }
}

/// The relaxed `tokenFromStream`: a run of letters, digits, `_-. +/` and
/// escapes, stopping before anything else.
pub fn token_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
) -> Result<String, Error> {
    let mut token: Vec<u8> = Vec::new();
    loop {
        let c = match input.peek_byte() {
            Ok(c) => c,
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(lossy(&token))
            }
            Err(error) => return Err(error.into()),
        };
        match c {
            b'\\' => token.push(parse_escape(input)?),
            b'\t' | b' ' | b',' | b':' | 0 | b'\n' | 0x04 => {
                let _ = input.get()?;
                return Ok(lossy(&token));
            }
            _ if c.is_ascii_alphanumeric()
                || matches!(c, b'_' | b'-' | b'.' | b'+' | b'/') =>
            {
                token.push(c);
                let _ = input.get()?;
            }
            _ => return Ok(lossy(&token)),
        }
    }
}

/// The relaxed `quoteStringFromStream`.
pub fn quote_string_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
    strict: bool,
    allow_escape: bool,
) -> Result<String, Error> {
    let mut token: Vec<u8> = Vec::new();
    let quote = input.get()?;
    match quote {
        b'\'' => {
            if strict {
                return Err(parse_error(
                    "expected: '\"' at beginning of string, got '''",
                ));
            }
        }
        b'"' => {}
        _ => {
            return Err(if strict {
                parse_error("expected: '\"' at beginning of string")
            } else {
                parse_error("expected: '\"' | ''' at beginning of string")
            });
        }
    }
    if input.peek_byte()? == quote {
        let _ = input.get()?;
        match input.peek_byte() {
            Ok(c) if c == quote => {}
            Ok(_) => return Ok(String::new()),
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(String::new())
            }
            Err(error) => return Err(error.into()),
        }
        if strict {
            return Err(parse_error("triple quote unsupported in strict mode"));
        }
        let _ = input.get()?;
        loop {
            let c = input.peek_byte()?;
            if c == quote {
                let _ = input.get()?;
                let c2 = input.peek_byte()?;
                if c2 == quote {
                    let _ = input.get()?;
                    let c3 = input.peek_byte()?;
                    if c3 == quote {
                        let _ = input.get()?;
                        return Ok(lossy(&token));
                    }
                    token.push(quote);
                    token.push(quote);
                    continue;
                }
                token.push(quote);
                continue;
            } else if c == 0x04 {
                return Err(parse_error(format!(
                    "unexpected EOF in string '{}'",
                    lossy(&token)
                )));
            } else if allow_escape && c == b'\\' {
                token.push(parse_escape(input)?);
            } else {
                let _ = input.get()?;
                token.push(c);
            }
        }
    }
    loop {
        let c = input.peek_byte()?;
        if c == quote {
            let _ = input.get()?;
            return Ok(lossy(&token));
        } else if c == 0x04 {
            return Err(parse_error(format!(
                "unexpected EOF in string '{}'",
                lossy(&token)
            )));
        } else if allow_escape && c == b'\\' {
            token.push(parse_escape(input)?);
        } else if c == b'\r' || c == b'\n' {
            return Err(parse_error(format!(
                "unexpected EOL in string '{}'",
                lossy(&token)
            )));
        } else {
            let _ = input.get()?;
            token.push(c);
        }
    }
}

/// The relaxed `stringFromStream`.
pub fn string_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
    strict: bool,
) -> Result<String, Error> {
    let c = input.peek_byte()?;
    match c {
        b'\'' => {
            if strict {
                return Err(parse_error(
                    "expected: '\"' at beginning of string, got '''",
                ));
            }
            quote_string_from_stream(input, strict, true)
        }
        b'"' => quote_string_from_stream(input, strict, true),
        b'r' | b'R' => {
            if c == b'r' && strict {
                return Err(parse_error("raw strings not supported in strict mode"));
            }
            let _ = input.get()?;
            let c2 = input.peek_byte()?;
            match c2 {
                b'"' | b'\'' => {
                    if strict {
                        return Err(parse_error(
                            "raw strings not supported in strict mode",
                        ));
                    }
                    quote_string_from_stream(input, strict, false)
                }
                _ => {
                    if strict {
                        return Err(parse_error(
                            "unquoted strings not supported in strict mode",
                        ));
                    }
                    let mut text = String::new();
                    text.push(c as char);
                    text.push_str(&token_from_stream(input)?);
                    Ok(text)
                }
            }
        }
        _ if c.is_ascii_alphanumeric()
            || matches!(c, b'_' | b'-' | b'.' | b'+' | b'/') =>
        {
            if strict {
                return Err(parse_error(
                    "unquoted strings not supported in strict mode",
                ));
            }
            token_from_stream(input)
        }
        _ => Err(parse_error("expected: string")),
    }
}

/// The C++ `CharValueTable`: a digit's value, or `0xff` if it is not one.
fn char_value(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'z' => c - b'a' + 10,
        b'A'..=b'Z' => c - b'A' + 10,
        _ => 0xff,
    }
}

/// The C++ `json_relaxed::parseInt<base>(token, start)`.
pub fn parse_int(token: &str, start: usize, base: u64) -> Result<Variant, Error> {
    let bytes = token.as_bytes();
    let n = bytes.len();
    let mut i = start;
    if i >= n {
        return Err(parse_error("zero-length integer"));
    }
    let mut value: u64 = 0;
    let max_before_mul = u64::MAX / base;
    loop {
        let c = bytes[i];
        let digit = char_value(c);
        if digit == 0xff {
            return Err(parse_error(format!(
                "illegal character {} in integer of base {}",
                char_number(c),
                base
            )));
        }
        if value > max_before_mul {
            return Err(parse_error("integer literal overflow"));
        }
        value *= base;
        let new_value = value.wrapping_add(digit as u64);
        if new_value < value {
            return Err(parse_error("integer literal overflow"));
        }
        value = new_value;
        i += 1;
        if i >= n {
            break;
        }
    }
    if bytes[0] == b'-' {
        let int64_max_plus_one = (i64::MAX as u64) + 1;
        if value > int64_max_plus_one {
            return Err(parse_error("negative integer literal overflow"));
        }
        if value == int64_max_plus_one {
            return Ok(Variant::Int64(i64::MIN));
        }
        return Ok(Variant::Int64(-(value as i64)));
    }
    Ok(Variant::Uint64(value))
}

fn maybe_parse_int(
    token: &str,
    start: usize,
    base: u64,
    strict: bool,
) -> Result<Variant, Error> {
    match parse_int(token, start, base) {
        Ok(value) => Ok(value),
        Err(error @ Error::Parse(_)) => {
            if strict {
                Err(error)
            } else {
                Ok(Variant::String(token.to_string()))
            }
        }
        Err(error) => Err(error),
    }
}

/// The C++ `json_relaxed::parseNumberOrStr<strict>`.
pub fn parse_number_or_str(token: &str, strict: bool) -> Result<Variant, Error> {
    let bytes = token.as_bytes();
    let n = bytes.len();
    if n == 0 {
        return Err(parse_error(
            "expected: non-empty token, got: empty token",
        ));
    }
    let mut i = 0usize;
    match bytes[0] {
        b'+' => {
            if strict {
                return Err(parse_error("unary + not supported in strict mode"));
            }
            i += 1;
        }
        b'-' => i += 1,
        _ => {}
    }
    let c = byte_at(bytes, i);
    i += 1;
    match c {
        b'0' => {
            if i >= n {
                return Ok(Variant::Uint64(0));
            }
            match bytes[i] {
                b'b' | b'B' => {
                    if strict {
                        return Err(parse_error(
                            "binary numeric literals not supported in strict mode",
                        ));
                    }
                    i += 1;
                    if i >= n {
                        return Err(parse_error("empty binary numeric literal"));
                    }
                    return maybe_parse_int(token, i + 1, 2, strict);
                }
                b'o' | b'O' => {
                    if strict {
                        return Err(parse_error(
                            "octal numeric literals not supported in strict mode",
                        ));
                    }
                    return maybe_parse_int(token, i + 1, 8, strict);
                }
                b'x' | b'X' => {
                    if strict {
                        return Err(parse_error(
                            "hex numeric literals not supported in strict mode",
                        ));
                    }
                    return maybe_parse_int(token, i + 1, 16, strict);
                }
                b'.' | b'e' | b'E' => {}
                _ => {
                    if strict {
                        return Err(parse_error(format!(
                            "expected '.'|'e'|'E' parsing number, got '{}'",
                            char_number(c)
                        )));
                    }
                }
            }
        }
        b'1'..=b'9' => {}
        b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-' | b'.' | b'+' | b'/' => {
            if strict {
                return Err(parse_error(format!(
                    "illegal character '{}' parsing number",
                    char_number(c)
                )));
            }
            return Ok(Variant::String(token.to_string()));
        }
        _ => {
            return Err(parse_error(format!(
                "illegal character '{}' in token",
                char_number(c)
            )))
        }
    }
    let start = i - 1;
    // The C++ `dot_ok` flag and its branch are unreachable: the '.' case
    // below returns first, exactly as here.
    loop {
        if i >= n {
            return parse_int(token, start, 10);
        }
        let c = bytes[i];
        i += 1;
        match c {
            b'0'..=b'9' => {}
            b'.' => {
                // The C++ returns here, before the dot_ok logic below.
                return Ok(Variant::String(token.to_string()));
            }
            b'e' | b'E' => {
                if i == n {
                    if strict {
                        return Err(parse_error(
                            "expected exponent after 'e'|'E' parsing number",
                        ));
                    }
                    return Ok(Variant::String(token.to_string()));
                }
                let c = bytes[i];
                i += 1;
                match c {
                    b'+' | b'-' => {
                        if i == n {
                            if strict {
                                return Err(parse_error("expected exponent"));
                            }
                            return Ok(Variant::String(token.to_string()));
                        }
                    }
                    b'0'..=b'9' => {}
                    b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'.' | b'/' => {
                        if strict {
                            return Err(parse_error(format!(
                                "illegal character '{}' in number",
                                char_number(c)
                            )));
                        }
                        return Ok(Variant::String(token.to_string()));
                    }
                    _ => {
                        return Err(parse_error(format!(
                            "illegal character '{}' in token",
                            char_number(c)
                        )))
                    }
                }
                loop {
                    if i == n {
                        break;
                    }
                    let c = bytes[i];
                    i += 1;
                    match c {
                        b'0'..=b'9' => {}
                        b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-' | b'.' | b'+'
                        | b'/' => {
                            if strict {
                                return Err(parse_error(format!(
                                    "illegal character '{}' in number",
                                    char_number(c)
                                )));
                            }
                            return Ok(Variant::String(token.to_string()));
                        }
                        _ => {}
                    }
                }
                return Ok(Variant::Double(to_double(token)?));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-' | b'+' | b'/' => {
                if strict {
                    return Err(parse_error(format!(
                        "illegal character '{}' parsing number",
                        char_number(c)
                    )));
                }
                return Ok(Variant::String(token.to_string()));
            }
            _ => {
                return Err(parse_error(format!(
                    "illegal character '{}' in number",
                    char_number(c)
                )))
            }
        }
    }
}

/// The relaxed `objectFromStream`.
pub fn object_from_stream<I: PeekStream>(
    input: &mut I,
    strict: bool,
    max_depth: u32,
) -> Result<VariantObject, Error> {
    object_from_stream_base(
        input,
        |input| string_from_stream(input, strict),
        |input| variant_from_stream(input, strict, max_depth),
    )
}

/// The relaxed `arrayFromStream`.
pub fn array_from_stream<I: PeekStream>(
    input: &mut I,
    strict: bool,
    max_depth: u32,
) -> Result<Variants, Error> {
    array_from_stream_base(input, |input| {
        variant_from_stream(input, strict, max_depth)
    })
}

/// The relaxed `numberFromStream`.
pub fn number_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
    strict: bool,
) -> Result<Variant, Error> {
    let token = token_from_stream(input)?;
    let result = parse_number_or_str(&token, strict)?;
    if strict && !(result.is_int64() || result.is_uint64() || result.is_double()) {
        return Err(parse_error("expected: number"));
    }
    Ok(result)
}

/// The relaxed `wordFromStream`.
pub fn word_from_stream<I: PeekStream + ?Sized>(
    input: &mut I,
    strict: bool,
) -> Result<Variant, Error> {
    let token = token_from_stream(input)?;
    if token.is_empty() {
        return Err(Error::Assert(String::new()));
    }
    match token.as_bytes()[0] {
        b'n' if token == "null" => return Ok(Variant::Null),
        b't' if token == "true" => return Ok(Variant::Bool(true)),
        b'f' if token == "false" => return Ok(Variant::Bool(false)),
        _ => {}
    }
    if !strict {
        Ok(Variant::String(token))
    } else {
        Err(parse_error("expected: null|true|false"))
    }
}

/// The relaxed `variant_from_stream`.
pub fn variant_from_stream<I: PeekStream>(
    input: &mut I,
    strict: bool,
    max_depth: u32,
) -> Result<Variant, Error> {
    if max_depth == 0 {
        return Err(parse_error("Too many nested items in JSON input!"));
    }
    skip_white_space(input)?;
    let c = input.peek_byte()?;
    match c {
        b'"' => Ok(Variant::String(string_from_stream(input, strict)?)),
        b'{' => Ok(Variant::Object(object_from_stream(
            input,
            strict,
            max_depth - 1,
        )?)),
        b'[' => Ok(Variant::Array(array_from_stream(
            input,
            strict,
            max_depth - 1,
        )?)),
        b'-' | b'+' | b'.' | b'0'..=b'9' => number_from_stream(input, strict),
        b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'/' => word_from_stream(input, strict),
        0x04 => Err(eof_error("unexpected end of file")),
        // `signed char c = in.peek()` makes the byte 0xff equal to EOF (-1).
        0xff => Err(eof_error("unexpected end of file")),
        _ => {
            let token = string_from_token(input)?;
            Err(parse_error(format!(
                "Unexpected char '{}' in \"{}\"",
                char_number(c),
                token
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relaxed(input: &str) -> Variant {
        variant_from_stream(&mut StringStream::from_string(input), false, 200).unwrap()
    }

    fn strict(input: &str) -> Result<Variant, Error> {
        variant_from_stream(&mut StringStream::from_string(input), true, 200)
    }

    /// `Variant`'s `PartialEq` is the C++ `operator==`, which never equates
    /// nulls, arrays or objects; tests compare structurally instead.
    fn assert_same(actual: Variant, expected: Variant) {
        assert!(
            actual.identical(&expected),
            "left: {actual:?}\nright: {expected:?}"
        );
    }

    #[test]
    fn unquoted_keys_and_words() {
        // The token reader consumes `:`, so an unquoted key needs a space
        // before its colon; this is the C++ behavior.
        assert!(variant_from_stream(
            &mut StringStream::from_string("{a:1}"),
            false,
            200
        )
        .is_err());
        let value = relaxed("{a :1, b :hello}");
        let object = value.get_object().unwrap();
        assert_eq!(object.get("a"), Some(&Variant::Uint64(1)));
        assert_eq!(
            object.get("b"),
            Some(&Variant::String("hello".to_string()))
        );
        assert_same(relaxed("hello"), Variant::String("hello".to_string()));
        assert_same(relaxed("null"), Variant::Null);
        assert_same(relaxed("true"), Variant::Bool(true));
        assert_same(relaxed("false"), Variant::Bool(false));
    }

    #[test]
    fn quoted_string_forms() {
        assert_same(relaxed("\"text\""), Variant::String("text".to_string()));
        // A single-quoted value is not reachable: variant_from_stream only
        // dispatches on '"', while the object key goes through
        // stringFromStream.
        assert!(variant_from_stream(
            &mut StringStream::from_string("'text'"),
            false,
            200
        )
        .is_err());
        // Keys may be single-quoted, raw or triple-quoted.
        let object = relaxed("{'k' :1}").get_object().unwrap().clone();
        assert_eq!(object.get("k"), Some(&Variant::Uint64(1)));
        let object = relaxed("{r\"k\" :1}").get_object().unwrap().clone();
        assert_eq!(object.get("k"), Some(&Variant::Uint64(1)));
        let object = relaxed("{\"\"\"k\"\"\" :1}").get_object().unwrap().clone();
        assert_eq!(object.get("k"), Some(&Variant::Uint64(1)));
        // A raw string keeps escapes literally, a normal one does not.
        let object = relaxed("{r\"a\\nb\" :1}").get_object().unwrap().clone();
        assert_eq!(
            object.get("a\\nb"),
            Some(&Variant::Uint64(1))
        );
        assert_same(relaxed("\"a\\nb\""), Variant::String("a\nb".to_string()));
        // Triple quotes allow a newline.
        let object = relaxed("{\"\"\"a\nb\"\"\" :1}").get_object().unwrap().clone();
        assert_eq!(object.get("a\nb"), Some(&Variant::Uint64(1)));
        // An empty string.
        assert_same(relaxed("\"\""), Variant::String(String::new()));
    }

    #[test]
    fn numbers_and_their_quirks() {
        assert_same(relaxed("42"), Variant::Uint64(42));
        assert_same(relaxed("+5"), Variant::Uint64(5));
        assert_same(relaxed("-12"), Variant::Int64(-12));
        assert_same(relaxed("0x1f"), Variant::Uint64(31));
        assert_same(relaxed("0o10"), Variant::Uint64(8));
        assert_same(relaxed("010"), Variant::Uint64(10));
        // The binary literal starts one character too late.
        assert_same(relaxed("0b101"), Variant::Uint64(1));
        assert_same(relaxed("0b11"), Variant::Uint64(1));
        // A dot ends the number scan and returns a string.
        assert_same(relaxed("1.5"), Variant::String("1.5".to_string()));
        // An exponent is a double.
        assert_same(relaxed("1e5"), Variant::Double(100000.0));
        assert_same(relaxed("1e-2"), Variant::Double(0.01));
    }

    #[test]
    fn trailing_commas_and_odd_arrays() {
        assert_same(
            relaxed("[1,2,]"),
            Variant::Array(vec![Variant::Uint64(1), Variant::Uint64(2)]),
        );
        assert_eq!(
            relaxed("{a :1,}").get_object().unwrap().get("a"),
            Some(&Variant::Uint64(1))
        );
        assert_same(relaxed("[]"), Variant::Array(Vec::new()));
    }

    #[test]
    fn strict_mode_rejects_the_extensions() {
        assert!(matches!(strict("'x'"), Err(Error::Parse(_))));
        assert!(matches!(strict("hello"), Err(Error::Parse(_))));
        assert!(matches!(strict("0x10"), Err(Error::Parse(_))));
        assert!(matches!(strict("+1"), Err(Error::Parse(_))));
        assert!(matches!(strict("r\"x\""), Err(Error::Parse(_))));
        assert_same(strict("null").unwrap(), Variant::Null);
        assert_same(strict("true").unwrap(), Variant::Bool(true));
        assert_same(strict("12").unwrap(), Variant::Uint64(12));
        assert_same(strict("-12").unwrap(), Variant::Int64(-12));
        assert_same(
            strict("[[1]]").unwrap(),
            Variant::Array(vec![Variant::Array(vec![Variant::Uint64(1)])]),
        );
        // A dot makes a string, which strict number parsing refuses.
        assert_eq!(
            strict("1.5"),
            Err(Error::Parse("expected: number".to_string()))
        );
    }

    #[test]
    fn malformed_strings_report_positions() {
        assert_eq!(
            variant_from_stream(&mut StringStream::from_string("\"a\nb\""), false, 200)
                .unwrap_err(),
            Error::Parse("unexpected EOL in string 'a'".to_string())
        );
        assert_eq!(
            variant_from_stream(&mut StringStream::from_string("\"abc"), false, 200)
                .unwrap_err(),
            Error::Eof("stringstream".to_string())
        );
        assert_eq!(
            variant_from_stream(&mut StringStream::from_string("1"), true, 0).unwrap_err(),
            Error::Parse("Too many nested items in JSON input!".to_string())
        );
    }

    #[test]
    fn parse_int_overflow_is_reported() {
        assert_eq!(parse_int("", 0, 10).unwrap_err(), Error::Parse("zero-length integer".to_string()));
        assert_eq!(
            parse_int("18446744073709551616", 0, 10).unwrap_err(),
            Error::Parse("integer literal overflow".to_string())
        );
        // `start` points after the sign; the sign itself is read from
        // token[0] at the end.
        assert_eq!(
            parse_int("-9223372036854775809", 1, 10).unwrap_err(),
            Error::Parse("negative integer literal overflow".to_string())
        );
        assert_eq!(
            parse_int("9223372036854775808", 0, 10).unwrap(),
            Variant::Uint64(9223372036854775808)
        );
        assert_same(
            parse_int("-9223372036854775808", 1, 10).unwrap(),
            Variant::Int64(i64::MIN),
        );
        // Letters are digits in every base: 'a' is 10 even in base 10.
        assert_eq!(parse_int("1a", 0, 10).unwrap(), Variant::Uint64(20));
    }
}
