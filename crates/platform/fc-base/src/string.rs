//! Port of `libraries/fc/src/string.cpp` and `libraries/fc/include/fc/string.hpp`.
//!
//! `fc::string` is `std::string`, so text is `&str`/`String` here. The C++
//! functions throw `fc::parse_error_exception` on bad input; these return
//! `Result<_, ParseError>`, whose `Display` repeats the C++ message.
//!
//! `format_string` needs `fc::variant_object`, `fc::variant` and `fc::json`,
//! none of which exist in this crate yet. Its algorithm is kept over the
//! [`FormatValue`] trait so that `fc::variant` can implement it later; the
//! JSON branch is the documented TODO.

use std::collections::BTreeMap;
use std::fmt;

/// `fc::ostring`, which the header defines as `fc::optional<std::string>`.
pub type OString = Option<String>;

// `fc::string` is `std::string`, so no alias is needed: `String` is the same
// type. The header's `to_string(size_t)` overload exists only on Apple and
// OpenBSD; the target here is x86_64 Linux, where `size_t` is `u64` and the
// `uint64_t` overload covers it.

/// A failed conversion. One variant per message that the C++
/// `parse_error_exception` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// `"Couldn't parse int64_t"`
    Int64,
    /// `"Couldn't parse uint64_t"`
    Uint64,
    /// `"Couldn't parse double"`
    Double,
    /// `"Couldn't parse size"`
    Size,
}

impl ParseError {
    /// The message of the C++ exception.
    pub fn message(self) -> &'static str {
        match self {
            ParseError::Int64 => "Couldn't parse int64_t",
            ParseError::Uint64 => "Couldn't parse uint64_t",
            ParseError::Double => "Couldn't parse double",
            ParseError::Size => "Couldn't parse size",
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ParseError {}

/// The C++ `isspace` in the "C" locale, which is what the default `std::locale`
/// gives `std::istream` and `boost::algorithm::trim`.
fn is_space(byte: u8) -> bool {
    byte == b' ' || byte == b'\t' || byte == b'\n' || byte == 0x0b || byte == 0x0c || byte == b'\r'
}

/// The C++ `isdigit` in the "C" locale.
fn is_digit(byte: u8) -> bool {
    byte >= b'0' && byte <= b'9'
}

/// What `std::string::c_str()` shows: the text up to the first NUL.
///
/// The C++ parsers below pass `i.c_str()` to Boost, so an embedded NUL ends
/// the parsed text.
fn c_str_prefix(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0 {
            return &text[..i];
        }
        i += 1;
    }
    text
}

/// Split off leading spaces, a sign and digits, as `operator>>` does for an
/// integer in base 10. Returns the sign and the digits, or `None`.
///
/// The stream has to reach the end of the text: Boost's `lexical_cast` rejects
/// anything left over, and that includes trailing whitespace.
fn scan_integer(text: &str) -> Option<(bool, &[u8])> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_space(bytes[i]) {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let start = i;
    while i < bytes.len() && is_digit(bytes[i]) {
        i += 1;
    }
    if i == start || i != bytes.len() {
        return None;
    }
    Some((negative, &bytes[start..i]))
}

/// The magnitude of decimal digits, saturating above `limit`.
///
/// Returns `(magnitude, overflowed)`.
fn accumulate_digits(digits: &[u8], limit: u128) -> (u128, bool) {
    let mut magnitude: u128 = 0;
    let mut overflow = false;
    let mut i = 0;
    while i < digits.len() {
        if !overflow {
            // `magnitude` is at most `limit` (below 2^64) before this step, so
            // the u128 arithmetic cannot overflow.
            magnitude = magnitude * 10 + (digits[i] - b'0') as u128;
            if magnitude > limit {
                overflow = true;
            }
        }
        i += 1;
    }
    (magnitude, overflow)
}

/// `fc::to_int64`: `boost::lexical_cast<int64_t>(i.c_str())`.
pub fn to_int64(text: &str) -> Result<i64, ParseError> {
    let (negative, digits) = match scan_integer(c_str_prefix(text)) {
        Some(parts) => parts,
        None => return Err(ParseError::Int64),
    };
    // The signed extraction allows one more for the most negative value.
    let limit: u128 = if negative { 1u128 << 63 } else { (1u128 << 63) - 1 };
    let (magnitude, overflow) = accumulate_digits(digits, limit);
    if overflow {
        return Err(ParseError::Int64);
    }
    if negative {
        // `magnitude` is at most 2^63, so this also builds i64::MIN.
        Ok((magnitude as i64).wrapping_neg())
    } else {
        Ok(magnitude as i64)
    }
}

/// `fc::to_uint64`: `boost::lexical_cast<uint64_t>(i.c_str())`.
///
/// As in C++, a minus sign negates the parsed magnitude modulo 2^64:
/// `"-1"` is `u64::MAX`.
pub fn to_uint64(text: &str) -> Result<u64, ParseError> {
    let (negative, digits) = match scan_integer(c_str_prefix(text)) {
        Some(parts) => parts,
        None => return Err(ParseError::Uint64),
    };
    let (magnitude, overflow) = accumulate_digits(digits, u64::MAX as u128);
    if overflow {
        return Err(ParseError::Uint64);
    }
    let value = magnitude as u64;
    if negative {
        Ok(value.wrapping_neg())
    } else {
        Ok(value)
    }
}

/// `fc::to_double`: `boost::lexical_cast<double>(i.c_str())`.
///
/// The stream accepts a sign, digits with an optional point and an optional
/// decimal exponent, and nothing else: in particular it rejects `inf`, `nan`
/// and hexadecimal floats, and it rejects trailing text. A value too large for
/// `f64` fails the stream, while one that underflows to zero is accepted.
pub fn to_double(text: &str) -> Result<f64, ParseError> {
    let text = c_str_prefix(text);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_space(bytes[i]) {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < bytes.len() && is_digit(bytes[i]) {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && is_digit(bytes[i]) {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return Err(ParseError::Double);
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let mut exponent_digits = 0;
        while i < bytes.len() && is_digit(bytes[i]) {
            i += 1;
            exponent_digits += 1;
        }
        if exponent_digits == 0 {
            return Err(ParseError::Double);
        }
    }
    if i != bytes.len() {
        return Err(ParseError::Double);
    }
    let value: f64 = match text[start..].parse() {
        Ok(value) => value,
        Err(_) => return Err(ParseError::Double),
    };
    // The C++ stream sets failbit on overflow. Infinity cannot be written by
    // the accepted syntax otherwise.
    if value.is_infinite() {
        return Err(ParseError::Double);
    }
    Ok(value)
}

/// `fc::to_string(double)`: fixed notation with `digits10 + 2` = 17 decimals.
pub fn to_string_f64(value: f64) -> String {
    // The C++ stream prints "nan" and "-nan"; Rust spells it "NaN".
    if value.is_nan() {
        return if value.is_sign_negative() {
            "-nan".to_string()
        } else {
            "nan".to_string()
        };
    }
    format!("{:.17}", value)
}

/// `fc::to_string(uint64_t)`.
pub fn to_string_u64(value: u64) -> String {
    value.to_string()
}

/// `fc::to_string(int64_t)`.
pub fn to_string_i64(value: i64) -> String {
    value.to_string()
}

/// `fc::to_string(uint16_t)`.
pub fn to_string_u16(value: u16) -> String {
    value.to_string()
}

/// `fc::to_string(int32_t)`, which the header inlines as `to_string(int64_t)`.
pub fn to_string_i32(value: i32) -> String {
    to_string_i64(value as i64)
}

/// `fc::to_string(uint32_t)`, which the header inlines as `to_string(uint64_t)`.
pub fn to_string_u32(value: u32) -> String {
    to_string_u64(value as u64)
}

/// `fc::to_pretty_string`: the decimal digits of `value`, grouped by three
/// with commas (the `comma_numpunct` facet in `string.cpp`).
pub fn to_pretty_string(value: i64) -> String {
    let text = to_string_i64(value);
    let (sign, digits) = if text.starts_with('-') {
        ("-", &text[1..])
    } else {
        ("", text.as_str())
    };
    let mut out = String::new();
    out.push_str(sign);
    let mut i = 0;
    while i < digits.len() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push_str(&digits[i..i + 1]);
        i += 1;
    }
    out
}

/// `fc::trim`: `boost::algorithm::trim_copy`.
///
/// Only the six "C"-locale whitespace bytes are trimmed; Rust's `trim` also
/// trims Unicode whitespace, which the C++ version does not.
pub fn trim(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0;
    while start < bytes.len() && is_space(bytes[start]) {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && is_space(bytes[end - 1]) {
        end -= 1;
    }
    &text[start..end]
}

/// `fc::to_lower`: `boost::algorithm::to_lower` in the "C" locale, so only
/// ASCII `A`-`Z` change.
pub fn to_lower(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `fc::trim_and_normalize_spaces`: trim, then replace `"  "` with `" "` until
/// none is left, which collapses every run of spaces to one.
pub fn trim_and_normalize_spaces(text: &str) -> String {
    let trimmed = trim(text);
    let mut out = String::new();
    let mut previous_was_space = false;
    for c in trimmed.chars() {
        if c == ' ' {
            if !previous_was_space {
                out.push(' ');
            }
            previous_was_space = true;
        } else {
            out.push(c);
            previous_was_space = false;
        }
    }
    out
}

/// `fc::parse_size`: a size with an optional multiplicative suffix.
///
/// `M` is 1024*1024 bytes, `MB` is 1000*1000 and `MiB` is 1024*1024; the letter
/// is one of `KMGTPEZY`, in either case. The C++ code multiplies at most eight
/// times by 1024 (or 1000), so `"1Y"` wraps around to 0 in 64-bit arithmetic.
pub fn parse_size(text: &str) -> Result<u64, ParseError> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut suffix_start = n;
    let mut i = 0;
    while i < n {
        if !is_digit(bytes[i]) {
            suffix_start = i;
            break;
        }
        i += 1;
    }
    let number = match to_uint64(&text[..suffix_start]) {
        Ok(number) => number,
        Err(_) => return Err(ParseError::Size),
    };
    // FC_ASSERT( n - suffix_start <= 3 );
    if n - suffix_start > 3 {
        return Err(ParseError::Size);
    }

    let mut multiplier: u64 = 1;
    let mut thousand: u64 = 1024;

    if suffix_start == n {
        return Ok(number);
    } else if suffix_start == n - 1 {
        // A one-letter suffix: binary multiples.
    } else if suffix_start == n - 2 {
        // "KB": decimal multiples.
        let second = bytes[suffix_start + 1];
        if second != b'b' && second != b'B' {
            return Err(ParseError::Size);
        }
        thousand = 1000;
    } else if suffix_start == n - 3 {
        // "KiB": binary multiples.
        let second = bytes[suffix_start + 1];
        let third = bytes[suffix_start + 2];
        if second != b'i' && second != b'I' {
            return Err(ParseError::Size);
        }
        if third != b'b' && third != b'B' {
            return Err(ParseError::Size);
        }
    }

    // The C++ switch falls through, so 'Y' multiplies eight times down to 'K'.
    let rank: u32 = match bytes[suffix_start] {
        b'k' | b'K' => 1,
        b'm' | b'M' => 2,
        b'g' | b'G' => 3,
        b't' | b'T' => 4,
        b'p' | b'P' => 5,
        b'e' | b'E' => 6,
        b'z' | b'Z' => 7,
        b'y' | b'Y' => 8,
        _ => return Err(ParseError::Size),
    };
    let mut step = 0;
    while step < rank {
        multiplier = multiplier.wrapping_mul(thousand);
        step += 1;
    }
    Ok(number.wrapping_mul(multiplier))
}

/// The part of `fc::variant` that `format_string` uses.
pub trait FormatValue {
    /// `variant::is_object() || variant::is_array()`.
    fn is_object_or_array(&self) -> bool;

    /// `variant::as_string()`.
    fn as_string(&self) -> String;

    /// `json::to_string(value, json::stringify_large_ints_and_doubles, max_object_depth)`.
    ///
    /// `None` stands for the `fc::assert_exception` that the C++ code catches.
    fn to_json_string(&self, max_object_depth: u32) -> Option<String>;
}

impl FormatValue for String {
    fn is_object_or_array(&self) -> bool {
        false
    }

    fn as_string(&self) -> String {
        self.clone()
    }

    fn to_json_string(&self, _max_object_depth: u32) -> Option<String> {
        // TODO: serialize like fc::json once fc::variant is ported. A plain
        // string never reaches this: is_object_or_array is false.
        None
    }
}

impl<'a> FormatValue for &'a str {
    fn is_object_or_array(&self) -> bool {
        false
    }

    fn as_string(&self) -> String {
        (*self).to_string()
    }

    fn to_json_string(&self, _max_object_depth: u32) -> Option<String> {
        // TODO: as for String.
        None
    }
}

/// The default `max_object_depth` of the C++ declaration.
pub const DEFAULT_MAX_OBJECT_DEPTH: u32 = 200;

/// `fc::format_string` with the C++ default depth.
pub fn format_string<V: FormatValue>(format: &str, args: &BTreeMap<String, V>) -> String {
    format_string_with_depth(format, args, DEFAULT_MAX_OBJECT_DEPTH)
}

/// `fc::format_string`: replace `${key}` with the argument's text.
///
/// The `$`-handling is the C++ loop, quirks included: a `$` not followed by
/// `{` is copied and scanning continues after it, an unclosed `${` is copied
/// without its `$`, an unknown key is left as `${key}`, and a trailing `$` is
/// kept.
///
/// `fc::variant_object` keeps insertion order, but this loop only ever looks a
/// key up, so a `BTreeMap` stands in.
pub fn format_string_with_depth<V: FormatValue>(
    format: &str,
    args: &BTreeMap<String, V>,
    max_object_depth: u32,
) -> String {
    let bytes = format.as_bytes();
    let mut out = String::new();
    let mut prev = 0;
    let mut next = find_byte(b'$', bytes, 0);
    while prev < format.len() {
        let stop = match next {
            Some(index) => index,
            None => format.len(),
        };
        out.push_str(&format[prev..stop]);

        // if we got to the end, return it.
        let dollar = match next {
            Some(index) => index,
            None => return out,
        };
        if dollar == format.len() {
            return out;
        }

        // if we are not at the end, then update the start
        prev = dollar + 1;

        // std::string::operator[](size()) is the terminal NUL.
        let after = if prev < bytes.len() { bytes[prev] } else { 0 };
        if after == b'{' {
            next = find_byte(b'}', bytes, prev);
            if let Some(close) = next {
                let key = &format[prev + 1..close];
                match args.get(key) {
                    Some(value) => {
                        if value.is_object_or_array() {
                            match value.to_json_string(max_object_depth) {
                                Some(text) => out.push_str(text.as_str()),
                                None => out.push_str("[\"ERROR_WHILE_CONVERTING_VALUE_TO_STRING\"]"),
                            }
                        } else {
                            let text = value.as_string();
                            out.push_str(text.as_str());
                        }
                    }
                    None => {
                        out.push_str("${");
                        out.push_str(key);
                        out.push('}');
                    }
                }
                prev = close + 1;
            }
        } else {
            out.push('$');
        }
        next = find_byte(b'$', bytes, prev);
    }
    out
}

/// The index of `byte` in `haystack`, at or after `from`.
fn find_byte(byte: u8, haystack: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < haystack.len() {
        if haystack[i] == byte {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for pair in pairs {
            map.insert(pair.0.to_string(), pair.1.to_string());
        }
        map
    }

    #[test]
    fn pretty_string_groups_by_three() {
        assert_eq!(to_pretty_string(0), "0");
        assert_eq!(to_pretty_string(1), "1");
        assert_eq!(to_pretty_string(-1), "-1");
        assert_eq!(to_pretty_string(999), "999");
        assert_eq!(to_pretty_string(1000), "1,000");
        assert_eq!(to_pretty_string(-1000), "-1,000");
        assert_eq!(to_pretty_string(1234567), "1,234,567");
        assert_eq!(to_pretty_string(i64::MIN), "-9,223,372,036,854,775,808");
        assert_eq!(to_pretty_string(i64::MAX), "9,223,372,036,854,775,807");
    }

    #[test]
    fn int64_follows_stream_extraction() {
        assert_eq!(to_int64("123"), Ok(123));
        assert_eq!(to_int64(" 123"), Ok(123));
        assert_eq!(to_int64("+5"), Ok(5));
        assert_eq!(to_int64("-5"), Ok(-5));
        assert_eq!(to_int64("007"), Ok(7));
        assert_eq!(to_int64("-9223372036854775808"), Ok(i64::MIN));
        assert_eq!(to_int64("9223372036854775807"), Ok(i64::MAX));
        // Trailing anything, including a space, is left over.
        assert_eq!(to_int64("123 "), Err(ParseError::Int64));
        assert_eq!(to_int64("0x10"), Err(ParseError::Int64));
        assert_eq!(to_int64(""), Err(ParseError::Int64));
        assert_eq!(to_int64("abc"), Err(ParseError::Int64));
        assert_eq!(to_int64("--5"), Err(ParseError::Int64));
        assert_eq!(to_int64("+-5"), Err(ParseError::Int64));
        assert_eq!(to_int64("-9223372036854775809"), Err(ParseError::Int64));
        assert_eq!(to_int64("999999999999999999999"), Err(ParseError::Int64));
        // The C++ passes i.c_str(), so an embedded NUL ends the text.
        assert_eq!(to_int64("12\0junk"), Ok(12));
    }

    #[test]
    fn uint64_follows_stream_extraction() {
        assert_eq!(to_uint64("18446744073709551615"), Ok(u64::MAX));
        assert_eq!(to_uint64("+7"), Ok(7));
        assert_eq!(to_uint64("-0"), Ok(0));
        // The stream negates an unsigned value modulo 2^64.
        assert_eq!(to_uint64("-1"), Ok(u64::MAX));
        assert_eq!(to_uint64("-18446744073709551615"), Ok(1));
        assert_eq!(to_uint64("-9223372036854775808"), Ok(9223372036854775808));
        assert_eq!(to_uint64("-18446744073709551616"), Err(ParseError::Uint64));
        assert_eq!(to_uint64("18446744073709551616"), Err(ParseError::Uint64));
        assert_eq!(to_uint64("1 "), Err(ParseError::Uint64));
        assert_eq!(to_uint64(""), Err(ParseError::Uint64));
        assert_eq!(to_uint64("1\0x"), Ok(1));
    }

    #[test]
    fn double_follows_stream_extraction() {
        assert_eq!(to_double("1."), Ok(1.0));
        assert_eq!(to_double(".5"), Ok(0.5));
        assert_eq!(to_double("-.5"), Ok(-0.5));
        assert_eq!(to_double("1.e5"), Ok(100000.0));
        assert_eq!(to_double("1.E+5"), Ok(100000.0));
        assert_eq!(to_double("+.5e-3"), Ok(0.0005));
        assert_eq!(to_double(" 1.5"), Ok(1.5));
        assert_eq!(to_double("1e-999"), Ok(0.0));
        assert_eq!(to_double("5e-324"), Ok(5e-324));
        assert_eq!(to_double("1.5\0x"), Ok(1.5));
        // The C++ stream rejects inf/nan names and hexadecimal floats.
        assert_eq!(to_double("inf"), Err(ParseError::Double));
        assert_eq!(to_double("infinity"), Err(ParseError::Double));
        assert_eq!(to_double("nan"), Err(ParseError::Double));
        assert_eq!(to_double("0x1p3"), Err(ParseError::Double));
        assert_eq!(to_double("0x10"), Err(ParseError::Double));
        // Overflow fails the stream; underflow does not.
        assert_eq!(to_double("1e999"), Err(ParseError::Double));
        assert_eq!(to_double("-1e999"), Err(ParseError::Double));
        assert_eq!(to_double("1.8e308"), Err(ParseError::Double));
        assert_eq!(to_double("1.5 "), Err(ParseError::Double));
        assert_eq!(to_double("1.5x"), Err(ParseError::Double));
        assert_eq!(to_double("1e"), Err(ParseError::Double));
        assert_eq!(to_double("1e+"), Err(ParseError::Double));
        assert_eq!(to_double("."), Err(ParseError::Double));
        assert_eq!(to_double("e5"), Err(ParseError::Double));
        assert_eq!(to_double(""), Err(ParseError::Double));
    }

    #[test]
    fn double_to_string_is_fixed_with_17_places() {
        assert_eq!(to_string_f64(1.5), "1.50000000000000000");
        assert_eq!(to_string_f64(0.1), "0.10000000000000001");
        assert_eq!(to_string_f64(-0.0), "-0.00000000000000000");
        assert_eq!(to_string_f64(1e-300), "0.00000000000000000");
        assert_eq!(to_string_f64(f64::INFINITY), "inf");
        assert_eq!(to_string_f64(f64::NEG_INFINITY), "-inf");
        // The C++ stream spells these "nan" and "-nan", not Rust's "NaN".
        assert_eq!(to_string_f64(f64::NAN), "nan");
        assert_eq!(to_string_f64(-f64::NAN), "-nan");
    }

    #[test]
    fn integer_to_strings() {
        assert_eq!(to_string_u64(u64::MAX), "18446744073709551615");
        assert_eq!(to_string_i64(i64::MIN), "-9223372036854775808");
        assert_eq!(to_string_u16(65535), "65535");
        assert_eq!(to_string_i32(-7), "-7");
        assert_eq!(to_string_u32(7), "7");
    }

    #[test]
    fn trim_uses_c_locale_space() {
        assert_eq!(trim("  hello  "), "hello");
        assert_eq!(trim(" \t\r\n\x0b\x0c hello \t\r\n"), "hello");
        assert_eq!(trim("\u{a0}hello\u{a0}"), "\u{a0}hello\u{a0}");
        assert_eq!(trim(""), "");
        assert_eq!(trim("   "), "");
    }

    #[test]
    fn lower_only_changes_ascii() {
        assert_eq!(to_lower("AbC"), "abc");
        assert_eq!(to_lower("ÉAb"), "Éab");
        assert_eq!(to_lower(""), "");
    }

    #[test]
    fn normalizes_spaces() {
        assert_eq!(trim_and_normalize_spaces("  a   b  "), "a b");
        assert_eq!(trim_and_normalize_spaces("a  \t  b"), "a \t b");
        assert_eq!(trim_and_normalize_spaces("a    b"), "a b");
        assert_eq!(trim_and_normalize_spaces("   "), "");
        assert_eq!(trim_and_normalize_spaces("ab"), "ab");
    }

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("0"), Ok(0));
        assert_eq!(parse_size("12"), Ok(12));
        assert_eq!(parse_size("1K"), Ok(1024));
        assert_eq!(parse_size("1k"), Ok(1024));
        assert_eq!(parse_size("1KB"), Ok(1000));
        assert_eq!(parse_size("1kB"), Ok(1000));
        assert_eq!(parse_size("1KiB"), Ok(1024));
        assert_eq!(parse_size("1kib"), Ok(1024));
        assert_eq!(parse_size("1M"), Ok(1024 * 1024));
        assert_eq!(parse_size("1MB"), Ok(1000 * 1000));
        assert_eq!(parse_size("1MiB"), Ok(1024 * 1024));
        assert_eq!(parse_size("1234KB"), Ok(1234 * 1000));
        // The switch falls through: 'Y' multiplies eight times, and 1024^8
        // wraps to zero in 64 bits.
        assert_eq!(parse_size("1Y"), Ok(0));
        // 1000^8 = 10^24, taken modulo 2^64.
        assert_eq!(parse_size("1YB"), Ok(2003764205206896640));
        assert_eq!(
            parse_size("18446744073709551615K"),
            Ok(18446744073709550592)
        );
        // Failures: no digits, a bad suffix, an unknown suffix, a long suffix.
        assert_eq!(parse_size(""), Err(ParseError::Size));
        assert_eq!(parse_size("K"), Err(ParseError::Size));
        assert_eq!(parse_size("1b"), Err(ParseError::Size));
        assert_eq!(parse_size("1x"), Err(ParseError::Size));
        assert_eq!(parse_size("1KiBB"), Err(ParseError::Size));
        assert_eq!(parse_size("1Kx"), Err(ParseError::Size));
        assert_eq!(parse_size("1Ki"), Err(ParseError::Size));
        assert_eq!(parse_size("99999999999999999999999K"), Err(ParseError::Size));
        assert_eq!(
            parse_size("18446744073709551616"),
            Err(ParseError::Size)
        );
    }

    #[test]
    fn formats_strings_like_the_cpp_loop() {
        let empty = args(&[]);
        assert_eq!(format_string("", &empty), "");
        assert_eq!(format_string("hello", &empty), "hello");
        assert_eq!(format_string("$", &empty), "$");
        assert_eq!(format_string("a$", &empty), "a$");
        assert_eq!(format_string("$x", &empty), "$x");
        assert_eq!(format_string("${a}", &args(&[("a", "x")])), "x");
        assert_eq!(format_string("${a}", &empty), "${a}");
        assert_eq!(format_string("${}", &empty), "${}");
        assert_eq!(format_string("a ${b} c", &args(&[("b", "B")])), "a B c");
        assert_eq!(
            format_string("${a}${b}", &args(&[("a", "1"), ("b", "2")])),
            "12"
        );
        // An unclosed "${" loses its '$'.
        assert_eq!(format_string("x${a", &empty), "x{a");
        // A '$' in a key is just part of the key.
        assert_eq!(format_string("${a$b}", &empty), "${a$b}");
        // "$${a}" copies the first '$' and then expands.
        assert_eq!(format_string("$${a}", &args(&[("a", "x")])), "$x");
        assert_eq!(format_string("a$b$c", &empty), "a$b$c");
        // The default-depth wrapper agrees.
        assert_eq!(format_string("${k}", &args(&[("k", "v")])), "v");
    }

    /// A value that stands in for an fc::variant holding an object.
    struct Object(&'static str);

    impl FormatValue for Object {
        fn is_object_or_array(&self) -> bool {
            true
        }
        fn as_string(&self) -> String {
            String::new()
        }
        fn to_json_string(&self, max_object_depth: u32) -> Option<String> {
            if max_object_depth == 0 {
                None
            } else {
                Some(self.0.to_string())
            }
        }
    }

    #[test]
    fn formats_containers_through_the_trait() {
        let mut map = BTreeMap::new();
        map.insert("o".to_string(), Object("{\"a\":1}"));
        assert_eq!(format_string("${o}", &map), "{\"a\":1}");
        assert_eq!(
            format_string_with_depth("${o}", &map, 0),
            "[\"ERROR_WHILE_CONVERTING_VALUE_TO_STRING\"]"
        );
    }
}
