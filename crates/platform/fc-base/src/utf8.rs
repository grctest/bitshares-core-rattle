//! Port of `libraries/fc/src/utf8.cpp`, `libraries/fc/include/fc/utf8.hpp` and
//! the vendored utf8cpp headers `libraries/fc/src/utf8/{core,checked,unchecked}.h`.
//!
//! `fc::string` is `std::string` and `fc::wstring` is `std::wstring`. Here the
//! byte-oriented APIs take `&[u8]`, and the wide ones use `u32` code points:
//! on x86_64 Linux `wchar_t` is a signed 32-bit code point, and a negative
//! `wchar_t` converts to a `u32` above U+10FFFF, which is invalid either way.
//!
//! The acceptance rules of the C++ validator are kept exactly: overlong
//! sequences, surrogate code points, code points above U+10FFFF and truncated
//! sequences are rejected, and `find_invalid` reports the first byte of the
//! offending sequence.
//!
//! The C++ iterator classes (`utf8::iterator`, `utf8::unchecked::iterator`)
//! are not ported; slice indices replace them. The `unchecked` functions keep
//! the C++ habit of trusting their input, but where C++ reads out of bounds or
//! wraps an unsigned value Rust panics.

use std::fmt;

/// The byte order mark, `utf8::bom`.
pub const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// First UTF-16 lead (high) surrogate, `internal::LEAD_SURROGATE_MIN`.
pub const LEAD_SURROGATE_MIN: u32 = 0xd800;
/// Last UTF-16 lead surrogate, `internal::LEAD_SURROGATE_MAX`.
pub const LEAD_SURROGATE_MAX: u32 = 0xdbff;
/// First UTF-16 trail (low) surrogate, `internal::TRAIL_SURROGATE_MIN`.
pub const TRAIL_SURROGATE_MIN: u32 = 0xdc00;
/// Last UTF-16 trail surrogate, `internal::TRAIL_SURROGATE_MAX`.
pub const TRAIL_SURROGATE_MAX: u32 = 0xdfff;
/// `internal::LEAD_OFFSET`, that is `LEAD_SURROGATE_MIN - (0x10000 >> 10)`.
pub const LEAD_OFFSET: u32 = 0xd7c0;
/// The largest valid code point, `internal::CODE_POINT_MAX`.
pub const CODE_POINT_MAX: u32 = 0x0010ffff;

/// `internal::is_trail`: the octet is a continuation byte, `10xxxxxx`.
pub fn is_trail(octet: u8) -> bool {
    (octet >> 6) == 0x2
}

/// `internal::is_lead_surrogate`.
pub fn is_lead_surrogate(code_point: u32) -> bool {
    code_point >= LEAD_SURROGATE_MIN && code_point <= LEAD_SURROGATE_MAX
}

/// `internal::is_trail_surrogate`.
pub fn is_trail_surrogate(code_point: u32) -> bool {
    code_point >= TRAIL_SURROGATE_MIN && code_point <= TRAIL_SURROGATE_MAX
}

/// `internal::is_surrogate`.
pub fn is_surrogate(code_point: u32) -> bool {
    code_point >= LEAD_SURROGATE_MIN && code_point <= TRAIL_SURROGATE_MAX
}

/// `internal::is_code_point_valid`: at most U+10FFFF and not a surrogate.
pub fn is_code_point_valid(code_point: u32) -> bool {
    code_point <= CODE_POINT_MAX && !is_surrogate(code_point)
}

/// `internal::sequence_length`: how many octets a lead octet starts, or 0 if
/// it cannot start a sequence.
pub fn sequence_length(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if (lead >> 5) == 0x6 {
        2
    } else if (lead >> 4) == 0xe {
        3
    } else if (lead >> 3) == 0x1e {
        4
    } else {
        0
    }
}

/// `internal::is_overlong_sequence`: a code point written with more octets
/// than it needs.
pub fn is_overlong_sequence(code_point: u32, length: usize) -> bool {
    if code_point < 0x80 {
        length != 1
    } else if code_point < 0x800 {
        length != 2
    } else if code_point < 0x10000 {
        length != 3
    } else {
        false
    }
}

/// The result of validating one sequence, `internal::utf_error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UtfError {
    /// `UTF8_OK`
    Utf8Ok,
    /// `NOT_ENOUGH_ROOM`: the text ends inside the sequence.
    NotEnoughRoom,
    /// `INVALID_LEAD`: the first octet starts no sequence.
    InvalidLead,
    /// `INCOMPLETE_SEQUENCE`: a following octet is not a continuation byte.
    IncompleteSequence,
    /// `OVERLONG_SEQUENCE`
    OverlongSequence,
    /// `INVALID_CODE_POINT`: a surrogate or above U+10FFFF.
    InvalidCodePoint,
}

/// `internal::increase_safely`: step to the next octet, which has to be a
/// continuation byte.
fn increase_safely(index: &mut usize, bytes: &[u8]) -> UtfError {
    *index += 1;
    if *index == bytes.len() {
        return UtfError::NotEnoughRoom;
    }
    if !is_trail(bytes[*index]) {
        return UtfError::IncompleteSequence;
    }
    UtfError::Utf8Ok
}

/// `internal::get_sequence_1`.
fn get_sequence_1(index: &mut usize, bytes: &[u8], code_point: &mut u32) -> UtfError {
    if *index == bytes.len() {
        return UtfError::NotEnoughRoom;
    }
    *code_point = bytes[*index] as u32;
    UtfError::Utf8Ok
}

/// `internal::get_sequence_2`.
fn get_sequence_2(index: &mut usize, bytes: &[u8], code_point: &mut u32) -> UtfError {
    if *index == bytes.len() {
        return UtfError::NotEnoughRoom;
    }
    let lead = bytes[*index] as u32;

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    *code_point = ((lead << 6) & 0x7ff) + ((bytes[*index] as u32) & 0x3f);
    UtfError::Utf8Ok
}

/// `internal::get_sequence_3`.
fn get_sequence_3(index: &mut usize, bytes: &[u8], code_point: &mut u32) -> UtfError {
    if *index == bytes.len() {
        return UtfError::NotEnoughRoom;
    }
    let lead = bytes[*index] as u32;

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    let mut code = ((lead << 12) & 0xffff) + (((bytes[*index] as u32) << 6) & 0xfff);

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    code += (bytes[*index] as u32) & 0x3f;
    *code_point = code;
    UtfError::Utf8Ok
}

/// `internal::get_sequence_4`.
fn get_sequence_4(index: &mut usize, bytes: &[u8], code_point: &mut u32) -> UtfError {
    if *index == bytes.len() {
        return UtfError::NotEnoughRoom;
    }
    let lead = bytes[*index] as u32;

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    let mut code = ((lead << 18) & 0x1fffff) + (((bytes[*index] as u32) << 12) & 0x3ffff);

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    code += ((bytes[*index] as u32) << 6) & 0xfff;

    match increase_safely(index, bytes) {
        UtfError::Utf8Ok => {}
        other => return other,
    }

    code += (bytes[*index] as u32) & 0x3f;
    *code_point = code;
    UtfError::Utf8Ok
}

/// `internal::validate_next`: validate the sequence at `*index`.
///
/// On success `*index` moves past the sequence and `*code_point` holds it. On
/// failure `*index` is restored and `*code_point` is left untouched (the C++
/// original only writes it on success).
pub fn validate_next(index: &mut usize, bytes: &[u8], code_point: &mut u32) -> UtfError {
    let original = *index;
    if *index >= bytes.len() {
        // The C++ dereferences the end iterator here; with a std::string that
        // reads its terminating NUL and the result is NOT_ENOUGH_ROOM.
        return UtfError::NotEnoughRoom;
    }

    let mut code = 0u32;
    let length = sequence_length(bytes[*index]);
    let mut error = UtfError::Utf8Ok;
    match length {
        0 => return UtfError::InvalidLead,
        1 => error = get_sequence_1(index, bytes, &mut code),
        2 => error = get_sequence_2(index, bytes, &mut code),
        3 => error = get_sequence_3(index, bytes, &mut code),
        4 => error = get_sequence_4(index, bytes, &mut code),
        _ => {}
    }

    match error {
        UtfError::Utf8Ok => {
            if is_code_point_valid(code) {
                if !is_overlong_sequence(code, length) {
                    *code_point = code;
                    *index += 1;
                    return UtfError::Utf8Ok;
                } else {
                    error = UtfError::OverlongSequence;
                }
            } else {
                error = UtfError::InvalidCodePoint;
            }
        }
        _ => {}
    }

    // Failure branch: restore the original index.
    *index = original;
    error
}

/// `utf8::find_invalid`: the index of the first byte of the first invalid
/// sequence, or `None` if the text is valid UTF-8.
pub fn find_invalid(bytes: &[u8]) -> Option<usize> {
    let mut result = 0;
    while result < bytes.len() {
        let mut ignored = 0u32;
        match validate_next(&mut result, bytes, &mut ignored) {
            UtfError::Utf8Ok => {}
            _ => return Some(result),
        }
    }
    None
}

/// `utf8::is_valid`.
pub fn is_valid(bytes: &[u8]) -> bool {
    find_invalid(bytes).is_none()
}

/// `utf8::starts_with_bom`.
pub fn starts_with_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(&BOM[..])
}

/// `utf8::is_bom`, deprecated in the C++ library.
///
/// The C++ reads three bytes with no end check; here a shorter slice is simply
/// not a BOM.
pub fn is_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(&BOM[..])
}

/// The error that a `utf8` exception reports: `not_enough_room`,
/// `invalid_utf8`, `invalid_code_point` or `invalid_utf16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf8Error {
    /// `utf8::not_enough_room`
    NotEnoughRoom,
    /// `utf8::invalid_utf8(octet)`
    InvalidUtf8(u8),
    /// `utf8::invalid_code_point(code_point)`
    InvalidCodePoint(u32),
    /// `utf8::invalid_utf16(word)`
    InvalidUtf16(u16),
}

impl fmt::Display for Utf8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The what() strings of the C++ exceptions.
        match self {
            Utf8Error::NotEnoughRoom => f.write_str("Not enough space"),
            Utf8Error::InvalidUtf8(_) => f.write_str("Invalid UTF-8"),
            Utf8Error::InvalidCodePoint(_) => f.write_str("Invalid code point"),
            Utf8Error::InvalidUtf16(_) => f.write_str("Invalid UTF-16"),
        }
    }
}

impl std::error::Error for Utf8Error {}

/// The code point of a surrogate pair.
///
/// This is the C++ `(lead << 10) + trail + internal::SURROGATE_OFFSET`, which
/// wraps around `u32`, rewritten without the wrap: for every valid pair the
/// two give the same value.
fn combine_surrogates(lead: u32, trail: u32) -> u32 {
    0x10000 + ((lead - LEAD_SURROGATE_MIN) << 10) + (trail - TRAIL_SURROGATE_MIN)
}

/// `utf8::append`: write the UTF-8 form of `code_point`.
pub fn append(code_point: u32, out: &mut Vec<u8>) -> Result<(), Utf8Error> {
    if !is_code_point_valid(code_point) {
        return Err(Utf8Error::InvalidCodePoint(code_point));
    }
    if code_point < 0x80 {
        // one octet
        out.push(code_point as u8);
    } else if code_point < 0x800 {
        // two octets
        out.push(((code_point >> 6) | 0xc0) as u8);
        out.push(((code_point & 0x3f) | 0x80) as u8);
    } else if code_point < 0x10000 {
        // three octets
        out.push(((code_point >> 12) | 0xe0) as u8);
        out.push((((code_point >> 6) & 0x3f) | 0x80) as u8);
        out.push(((code_point & 0x3f) | 0x80) as u8);
    } else {
        // four octets
        out.push(((code_point >> 18) | 0xf0) as u8);
        out.push((((code_point >> 12) & 0x3f) | 0x80) as u8);
        out.push((((code_point >> 6) & 0x3f) | 0x80) as u8);
        out.push(((code_point & 0x3f) | 0x80) as u8);
    }
    Ok(())
}

/// `utf8::next`, with the range limited to `end`.
fn next_until(index: &mut usize, end: usize, bytes: &[u8]) -> Result<u32, Utf8Error> {
    let mut code_point = 0u32;
    match validate_next(index, &bytes[..end], &mut code_point) {
        UtfError::Utf8Ok => Ok(code_point),
        UtfError::NotEnoughRoom => Err(Utf8Error::NotEnoughRoom),
        UtfError::InvalidLead | UtfError::IncompleteSequence | UtfError::OverlongSequence => {
            // The C++ throws invalid_utf8(*it) with the index restored.
            Err(Utf8Error::InvalidUtf8(bytes[*index]))
        }
        UtfError::InvalidCodePoint => {
            // The C++ throws invalid_code_point(cp), but validate_next only
            // writes cp on success, so it is always 0 here. Kept as is.
            Err(Utf8Error::InvalidCodePoint(code_point))
        }
    }
}

/// `utf8::next`: the code point at `*index`, moving past it.
pub fn next(index: &mut usize, bytes: &[u8]) -> Result<u32, Utf8Error> {
    next_until(index, bytes.len(), bytes)
}

/// `utf8::peek_next`.
pub fn peek_next(index: usize, bytes: &[u8]) -> Result<u32, Utf8Error> {
    let mut it = index;
    next(&mut it, bytes)
}

/// `utf8::prior`: step back to the code point before `*index`, within a range
/// that starts at `start`.
pub fn prior(index: &mut usize, start: usize, bytes: &[u8]) -> Result<u32, Utf8Error> {
    // can't do much if it == start
    if *index == start {
        return Err(Utf8Error::NotEnoughRoom);
    }
    let end = *index;
    loop {
        *index -= 1;
        if !is_trail(bytes[*index]) {
            break;
        }
        if *index == start {
            // error - no lead byte in the sequence
            return Err(Utf8Error::InvalidUtf8(bytes[*index]));
        }
    }
    let mut it = *index;
    next_until(&mut it, end, bytes)
}

/// `utf8::previous`, deprecated in the C++ library.
///
/// Unlike `prior`, `*index` is left on the lead byte. The C++ has undefined
/// behavior at index 0; here that is `NotEnoughRoom`.
pub fn previous(index: &mut usize, pass_start: usize, bytes: &[u8]) -> Result<u32, Utf8Error> {
    if *index == 0 {
        return Err(Utf8Error::NotEnoughRoom);
    }
    let end = *index;
    loop {
        *index -= 1;
        if !is_trail(bytes[*index]) {
            break;
        }
        if *index == pass_start {
            // error - no lead byte in the sequence
            return Err(Utf8Error::InvalidUtf8(bytes[*index]));
        }
        if *index == 0 {
            return Err(Utf8Error::NotEnoughRoom);
        }
    }
    let mut it = *index;
    next_until(&mut it, end, bytes)
}

/// `utf8::advance`: move `n` code points forward.
pub fn advance(index: &mut usize, n: usize, end: usize, bytes: &[u8]) -> Result<(), Utf8Error> {
    let mut i = 0;
    while i < n {
        next_until(index, end, bytes)?;
        i += 1;
    }
    Ok(())
}

/// `utf8::distance`: the number of code points in `first..last`.
pub fn distance(first: &mut usize, last: usize, bytes: &[u8]) -> Result<usize, Utf8Error> {
    let mut count = 0;
    while *first < last {
        next_until(first, last, bytes)?;
        count += 1;
    }
    Ok(count)
}

/// `utf8::utf16to8`.
pub fn utf16_to_8(input: &[u16], out: &mut Vec<u8>) -> Result<(), Utf8Error> {
    let mut i = 0;
    while i < input.len() {
        let mut code_point = input[i] as u32;
        i += 1;
        // Take care of surrogate pairs first.
        if is_lead_surrogate(code_point) {
            if i < input.len() {
                let trail_surrogate = input[i] as u32;
                i += 1;
                if is_trail_surrogate(trail_surrogate) {
                    code_point = combine_surrogates(code_point, trail_surrogate);
                } else {
                    return Err(Utf8Error::InvalidUtf16(trail_surrogate as u16));
                }
            } else {
                return Err(Utf8Error::InvalidUtf16(code_point as u16));
            }
        } else if is_trail_surrogate(code_point) {
            // Lone trail surrogate.
            return Err(Utf8Error::InvalidUtf16(code_point as u16));
        }
        append(code_point, out)?;
    }
    Ok(())
}

/// `utf8::utf8to16`.
pub fn utf8_to_16(bytes: &[u8], out: &mut Vec<u16>) -> Result<(), Utf8Error> {
    let mut index = 0;
    while index < bytes.len() {
        let code_point = next(&mut index, bytes)?;
        if code_point > 0xffff {
            // make a surrogate pair
            out.push(((code_point >> 10) + LEAD_OFFSET) as u16);
            out.push(((code_point & 0x3ff) + TRAIL_SURROGATE_MIN) as u16);
        } else {
            out.push(code_point as u16);
        }
    }
    Ok(())
}

/// `utf8::utf32to8`.
pub fn utf32_to_8(input: &[u32], out: &mut Vec<u8>) -> Result<(), Utf8Error> {
    let mut i = 0;
    while i < input.len() {
        append(input[i], out)?;
        i += 1;
    }
    Ok(())
}

/// `utf8::utf8to32`.
pub fn utf8_to_32(bytes: &[u8], out: &mut Vec<u32>) -> Result<(), Utf8Error> {
    let mut index = 0;
    while index < bytes.len() {
        let code_point = next(&mut index, bytes)?;
        out.push(code_point);
    }
    Ok(())
}

/// `utf8::replace_invalid`: replace bad sequences with `replacement`.
///
/// As in the C++ template, a valid sequence is copied octet by octet into the
/// output, so an output of code points receives the octets' values.
pub fn replace_invalid(
    start: usize,
    end: usize,
    bytes: &[u8],
    out: &mut Vec<u8>,
    replacement: u32,
) -> Result<(), Utf8Error> {
    let mut start = start;
    while start < end {
        let sequence_start = start;
        let mut ignored = 0u32;
        match validate_next(&mut start, &bytes[..end], &mut ignored) {
            UtfError::Utf8Ok => {
                let mut it = sequence_start;
                while it != start {
                    out.push(bytes[it]);
                    it += 1;
                }
            }
            UtfError::NotEnoughRoom => return Err(Utf8Error::NotEnoughRoom),
            UtfError::InvalidLead => {
                append(replacement, out)?;
                start += 1;
            }
            UtfError::IncompleteSequence
            | UtfError::OverlongSequence
            | UtfError::InvalidCodePoint => {
                append(replacement, out)?;
                start += 1;
                // just one replacement mark for the sequence
                while start < end && is_trail(bytes[start]) {
                    start += 1;
                }
            }
        }
    }
    Ok(())
}

/// `utf8::replace_invalid` with the default U+FFFD replacement.
pub fn replace_invalid_default(
    start: usize,
    end: usize,
    bytes: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), Utf8Error> {
    replace_invalid(start, end, bytes, out, 0xfffd)
}

/// `fc::is_utf8`.
pub fn is_utf8(bytes: &[u8]) -> bool {
    is_valid(bytes)
}

/// A copy of the bytes; `slice::to_vec` is not in the Rattle library.
fn copy_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// `fc::prune_invalid_utf8`: drop invalid sequences, one byte at a time.
///
/// The C++ returns `std::string`; the result is always valid UTF-8 but the
/// input is not, so this returns bytes.
pub fn prune_invalid_utf8(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();

    let mut itr = match find_invalid(bytes) {
        Some(index) => index,
        None => return copy_bytes(bytes),
    };

    let mut i = 0;
    while i < itr {
        result.push(bytes[i]);
        i += 1;
    }
    while itr < bytes.len() {
        itr += 1;
        let start = itr;
        itr = match find_invalid(&bytes[start..]) {
            Some(index) => start + index,
            None => bytes.len(),
        };
        let mut i = start;
        while i < itr {
            result.push(bytes[i]);
            i += 1;
        }
    }
    result
}

/// `fc::decodeUtf8`: decode into wide code points.
///
/// What was decoded before an error stays in `storage`, as with the C++
/// back inserter.
pub fn decode_utf8(input: &[u8], storage: &mut Vec<u32>) -> Result<(), Utf8Error> {
    utf8_to_32(input, storage)
}

/// `fc::encodeUtf8`: encode wide code points.
///
/// What was encoded before an error stays in `storage`.
pub fn encode_utf8(input: &[u32], storage: &mut Vec<u8>) -> Result<(), Utf8Error> {
    utf32_to_8(input, storage)
}

/// The unchecked half of utf8cpp, which trusts that its input is valid UTF-8.
pub mod unchecked {
    use super::{
        combine_surrogates, is_lead_surrogate, is_trail, sequence_length, LEAD_OFFSET,
        TRAIL_SURROGATE_MIN,
    };

    /// `utf8::unchecked::append`: like [`super::append`] but it accepts any
    /// code point.
    pub fn append(code_point: u32, out: &mut Vec<u8>) {
        if code_point < 0x80 {
            // one octet
            out.push(code_point as u8);
        } else if code_point < 0x800 {
            // two octets
            out.push(((code_point >> 6) | 0xc0) as u8);
            out.push(((code_point & 0x3f) | 0x80) as u8);
        } else if code_point < 0x10000 {
            // three octets
            out.push(((code_point >> 12) | 0xe0) as u8);
            out.push((((code_point >> 6) & 0x3f) | 0x80) as u8);
            out.push(((code_point & 0x3f) | 0x80) as u8);
        } else {
            // four octets
            out.push(((code_point >> 18) | 0xf0) as u8);
            out.push((((code_point >> 12) & 0x3f) | 0x80) as u8);
            out.push((((code_point >> 6) & 0x3f) | 0x80) as u8);
            out.push(((code_point & 0x3f) | 0x80) as u8);
        }
    }

    /// `utf8::unchecked::next`.
    pub fn next(index: &mut usize, bytes: &[u8]) -> u32 {
        let mut code_point = bytes[*index] as u32;
        let length = sequence_length(bytes[*index]);
        match length {
            1 => {}
            2 => {
                *index += 1;
                code_point = ((code_point << 6) & 0x7ff) + ((bytes[*index] as u32) & 0x3f);
            }
            3 => {
                *index += 1;
                code_point =
                    ((code_point << 12) & 0xffff) + (((bytes[*index] as u32) << 6) & 0xfff);
                *index += 1;
                code_point += (bytes[*index] as u32) & 0x3f;
            }
            4 => {
                *index += 1;
                code_point =
                    ((code_point << 18) & 0x1fffff) + (((bytes[*index] as u32) << 12) & 0x3ffff);
                *index += 1;
                code_point += ((bytes[*index] as u32) << 6) & 0xfff;
                *index += 1;
                code_point += (bytes[*index] as u32) & 0x3f;
            }
            _ => {}
        }
        *index += 1;
        code_point
    }

    /// `utf8::unchecked::peek_next`.
    pub fn peek_next(index: usize, bytes: &[u8]) -> u32 {
        let mut it = index;
        next(&mut it, bytes)
    }

    /// `utf8::unchecked::prior`.
    pub fn prior(index: &mut usize, bytes: &[u8]) -> u32 {
        loop {
            if *index == 0 {
                // The C++ reads before the start of the text here.
                panic!("utf8::unchecked::prior ran past the start of the text");
            }
            *index -= 1;
            if !is_trail(bytes[*index]) {
                break;
            }
        }
        let mut temp = *index;
        next(&mut temp, bytes)
    }

    /// `utf8::unchecked::previous`, the same as `prior`.
    pub fn previous(index: &mut usize, bytes: &[u8]) -> u32 {
        prior(index, bytes)
    }

    /// `utf8::unchecked::advance`.
    pub fn advance(index: &mut usize, n: usize, bytes: &[u8]) {
        let mut i = 0;
        while i < n {
            next(index, bytes);
            i += 1;
        }
    }

    /// `utf8::unchecked::distance`.
    pub fn distance(first: &mut usize, last: usize, bytes: &[u8]) -> usize {
        let mut count = 0;
        while *first < last {
            next(first, bytes);
            count += 1;
        }
        count
    }

    /// `utf8::unchecked::utf16to8`.
    pub fn utf16_to_8(input: &[u16], out: &mut Vec<u8>) {
        let mut i = 0;
        while i < input.len() {
            let mut code_point = input[i] as u32;
            i += 1;
            // Take care of surrogate pairs first.
            if is_lead_surrogate(code_point) {
                // The C++ reads past the end when the lead is last.
                let trail_surrogate = input[i] as u32;
                i += 1;
                code_point = combine_surrogates(code_point, trail_surrogate);
            }
            append(code_point, out);
        }
    }

    /// `utf8::unchecked::utf8to16`.
    pub fn utf8_to_16(bytes: &[u8], out: &mut Vec<u16>) {
        let mut index = 0;
        while index < bytes.len() {
            let code_point = next(&mut index, bytes);
            if code_point > 0xffff {
                // make a surrogate pair
                out.push(((code_point >> 10) + LEAD_OFFSET) as u16);
                out.push(((code_point & 0x3ff) + TRAIL_SURROGATE_MIN) as u16);
            } else {
                out.push(code_point as u16);
            }
        }
    }

    /// `utf8::unchecked::utf32to8`.
    pub fn utf32_to_8(input: &[u32], out: &mut Vec<u8>) {
        let mut i = 0;
        while i < input.len() {
            append(input[i], out);
            i += 1;
        }
    }

    /// `utf8::unchecked::utf8to32`.
    pub fn utf8_to_32(bytes: &[u8], out: &mut Vec<u32>) {
        let mut index = 0;
        while index < bytes.len() {
            out.push(next(&mut index, bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the vector holds exactly the bytes.
    fn same(actual: Vec<u8>, expected: &[u8]) -> bool {
        if actual.len() != expected.len() {
            return false;
        }
        let mut i = 0;
        while i < expected.len() {
            if actual[i] != expected[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    // The byte strings of libraries/fc/tests/utf8_test.cpp, written in hex.
    const TEST_INVALID_1: &[u8] = &[0xfd, 0xb9, 0xb1, 0xa1, 0x81, 0x89, 0x01];
    const TEST_INVALID_2: &[u8] = &[0xf9, 0xb1, 0xa1, 0x81, 0x89, 0x01];
    const TEST_VALID_1: &[u8] = &[0xf1, 0xa1, 0x81, 0x89, 0x01];
    const TEST_VALID_2: &[u8] = &[0xf1, 0xa1, 0x81, 0x89];
    const TEST_INVALID_3: &[u8] = &[0xf1, 0xa1, 0x81];
    const TEST_INVALID_4: &[u8] = &[0xf1, 0xa1, 0x81, 0x01];
    const TEST_INVALID_5: &[u8] = &[0xf1, 0xa1];
    const TEST_INVALID_6: &[u8] = &[0xf1, 0xa1, 0x01];
    const TEST_INVALID_7: &[u8] = &[0xf1];
    const TEST_INVALID_8: &[u8] = &[0xf1, 0x01];
    const TEST_INVALID_9: &[u8] = &[0xed, 0xa4, 0x80];
    const TEST_INVALID_10: &[u8] = &[0xed, 0xa4, 0x80, 0x01];
    const TEST_INVALID_11: &[u8] = &[0xe0, 0x8c, 0x80];
    const TEST_INVALID_12: &[u8] = &[0xe0, 0x8c, 0x80, 0x01];

    #[test]
    fn fc_test_vectors() {
        assert!(is_utf8(TEST_VALID_1));
        assert!(is_utf8(TEST_VALID_2));
        assert!(!is_utf8(TEST_INVALID_1));
        assert!(!is_utf8(TEST_INVALID_2));
        assert!(!is_utf8(TEST_INVALID_3));
        assert!(!is_utf8(TEST_INVALID_4));
        assert!(!is_utf8(TEST_INVALID_5));
        assert!(!is_utf8(TEST_INVALID_6));
        assert!(!is_utf8(TEST_INVALID_7));
        assert!(!is_utf8(TEST_INVALID_8));
        assert!(!is_utf8(TEST_INVALID_9));
        assert!(!is_utf8(TEST_INVALID_10));
        assert!(!is_utf8(TEST_INVALID_11));
        assert!(!is_utf8(TEST_INVALID_12));
    }

    #[test]
    fn fc_test_decode_errors() {
        let mut decoded = Vec::new();
        assert_eq!(
            decode_utf8(TEST_INVALID_1, &mut decoded),
            Err(Utf8Error::InvalidUtf8(0xfd))
        );
        // validate_next does not write the code point on failure, so this is 0.
        assert_eq!(
            decode_utf8(TEST_INVALID_9, &mut decoded),
            Err(Utf8Error::InvalidCodePoint(0))
        );
        assert_eq!(
            decode_utf8(TEST_INVALID_11, &mut decoded),
            Err(Utf8Error::InvalidUtf8(0xe0))
        );
        assert_eq!(decoded, Vec::new());
        // The exception messages of the C++.
        assert_eq!(
            Utf8Error::InvalidUtf8(0xfd).to_string(),
            "Invalid UTF-8"
        );
        assert_eq!(
            Utf8Error::InvalidCodePoint(0).to_string(),
            "Invalid code point"
        );
        assert_eq!(Utf8Error::NotEnoughRoom.to_string(), "Not enough space");
        assert_eq!(Utf8Error::InvalidUtf16(0xd800).to_string(), "Invalid UTF-16");
    }

    #[test]
    fn decodes_what_was_encoded_before_an_error() {
        let mut decoded = Vec::new();
        assert_eq!(decode_utf8(b"ab\xff", &mut decoded), Err(Utf8Error::InvalidUtf8(0xff)));
        assert_eq!(decoded, vec![0x61, 0x62]);
    }

    #[test]
    fn wide_round_trip() {
        // The wstring of the C++ test: 0xFFFF down to 0xE000, 0xD7FF down to
        // 3, then (c << 16) | 0xffff for c in 1..16.
        let mut wide = vec![0u32, 1, 2];
        let mut c = 0xffffu32;
        while c >= 0xe000 {
            wide.push(c);
            c -= 1;
        }
        c = 0xd7ff;
        while c > 2 {
            wide.push(c);
            c -= 1;
        }
        c = 1;
        while c < 16 {
            wide.push((c << 16) | 0xffff);
            c += 1;
        }

        let mut storage = Vec::new();
        assert_eq!(encode_utf8(&wide, &mut storage), Ok(()));
        assert!(is_utf8(&storage));

        let mut decoded = Vec::new();
        assert_eq!(decode_utf8(&storage, &mut decoded), Ok(()));
        assert_eq!(decoded, wide);
    }

    #[test]
    fn rejects_overlong_surrogate_and_large_sequences() {
        // Overlong encodings of '/', 0x80 and 0xFF.
        assert!(!is_utf8(&[0xc0, 0xaf]));
        assert!(!is_utf8(&[0xc1, 0xbf]));
        assert!(!is_utf8(&[0xe0, 0x80, 0xaf]));
        assert!(!is_utf8(&[0xf0, 0x80, 0x80, 0xaf]));
        // Surrogates.
        assert!(!is_utf8(&[0xed, 0xa0, 0x80]));
        assert!(!is_utf8(&[0xed, 0xbf, 0xbf]));
        // Above U+10FFFF.
        assert!(!is_utf8(&[0xf4, 0x90, 0x80, 0x80]));
        assert!(!is_utf8(&[0xf5, 0x80, 0x80, 0x80]));
        // Invalid lead bytes.
        assert!(!is_utf8(&[0x80]));
        assert!(!is_utf8(&[0xbf]));
        assert!(!is_utf8(&[0xfe]));
        assert!(!is_utf8(&[0xff]));
        // Truncated.
        assert!(!is_utf8(&[0xf0]));
        assert!(!is_utf8(&[0xf0, 0x9f]));
        assert!(!is_utf8(&[0xe2, 0x82]));
        // The edges of each length.
        assert!(is_utf8(&[0x7f]));
        assert!(is_utf8(&[0xc2, 0x80]));
        assert!(is_utf8(&[0xdf, 0xbf]));
        assert!(is_utf8(&[0xe0, 0xa0, 0x80]));
        assert!(is_utf8(&[0xef, 0xbf, 0xbf]));
        assert!(is_utf8(&[0xf0, 0x90, 0x80, 0x80]));
        assert!(is_utf8(&[0xf4, 0x8f, 0xbf, 0xbf]));
    }

    #[test]
    fn find_invalid_reports_the_sequence_start() {
        assert_eq!(find_invalid(b"abc"), None);
        assert_eq!(find_invalid(b"ab\xffcd"), Some(2));
        assert_eq!(find_invalid(&[0x41, 0xf1, 0xa1]), Some(1));
        assert_eq!(find_invalid(&[0xf1, 0xa1, 0x81, 0x01]), Some(0));
        assert_eq!(find_invalid(&[]), None);
    }

    #[test]
    fn one_and_two_byte_sequences_agree_with_std() {
        let mut seq = [0u8; 2];
        let mut first = 0usize;
        while first < 256 {
            seq[0] = first as u8;
            assert_eq!(
                is_utf8(&seq[..1]),
                std::str::from_utf8(&seq[..1]).is_ok(),
                "one byte {}",
                first
            );
            let mut second = 0usize;
            while second < 256 {
                seq[1] = second as u8;
                assert_eq!(
                    is_utf8(&seq[..2]),
                    std::str::from_utf8(&seq[..2]).is_ok(),
                    "two bytes {} {}",
                    first,
                    second
                );
                second += 1;
            }
            first += 1;
        }
    }

    #[test]
    fn longer_sequences_agree_with_std() {
        // A simple LCG, so the test needs no randomness source.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut seq = [0u8; 8];
        let mut round = 0;
        while round < 20000 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let length = (state % 9) as usize;
            let mut i = 0;
            while i < length {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                seq[i] = (state >> 33) as u8;
                i += 1;
            }
            let slice = &seq[..length];
            assert_eq!(is_utf8(slice), std::str::from_utf8(slice).is_ok(), "length {}", length);
            round += 1;
        }
    }

    #[test]
    fn next_reports_the_cpp_errors() {
        let mut index = 0;
        assert_eq!(next(&mut index, &[]), Err(Utf8Error::NotEnoughRoom));
        assert_eq!(index, 0);
        assert_eq!(next(&mut index, &[0xff]), Err(Utf8Error::InvalidUtf8(0xff)));
        assert_eq!(index, 0);
        // Overlong: restored to the lead byte.
        assert_eq!(
            next(&mut index, &[0xe0, 0x80, 0x80]),
            Err(Utf8Error::InvalidUtf8(0xe0))
        );
        assert_eq!(index, 0);
        // Surrogate: the C++ reports code point 0.
        assert_eq!(
            next(&mut index, &[0xed, 0xa4, 0x80]),
            Err(Utf8Error::InvalidCodePoint(0))
        );
        assert_eq!(index, 0);
        // Truncated: the text ends inside the sequence.
        assert_eq!(next(&mut index, &[0xf1]), Err(Utf8Error::NotEnoughRoom));
        assert_eq!(index, 0);
        // Valid: the index moves past the sequence.
        index = 1;
        assert_eq!(next(&mut index, &[0x61, 0xc3, 0xa9, 0x62]), Ok(0xe9));
        assert_eq!(index, 3);
        assert_eq!(peek_next(1, &[0x61, 0xc3, 0xa9, 0x62]), Ok(0xe9));
    }

    #[test]
    fn append_writes_utf8() {
        let mut out = Vec::new();
        assert_eq!(append(0x7f, &mut out), Ok(()));
        assert_eq!(append(0x80, &mut out), Ok(()));
        assert_eq!(append(0x7ff, &mut out), Ok(()));
        assert_eq!(append(0x800, &mut out), Ok(()));
        assert_eq!(append(0xffff, &mut out), Ok(()));
        assert_eq!(append(0x10000, &mut out), Ok(()));
        assert_eq!(append(0x10ffff, &mut out), Ok(()));
        assert_eq!(
            out,
            vec![0x7f, 0xc2, 0x80, 0xdf, 0xbf, 0xe0, 0xa0, 0x80, 0xef, 0xbf, 0xbf, 0xf0, 0x90, 0x80, 0x80, 0xf4, 0x8f, 0xbf, 0xbf]
        );
        assert_eq!(
            append(0xd800, &mut out),
            Err(Utf8Error::InvalidCodePoint(0xd800))
        );
        assert_eq!(
            append(0x110000, &mut out),
            Err(Utf8Error::InvalidCodePoint(0x110000))
        );
    }

    #[test]
    fn utf16_conversions() {
        let mut out = Vec::new();
        assert_eq!(utf16_to_8(&[0x61, 0xd83d, 0xde00], &mut out), Ok(()));
        assert_eq!(out, vec![0x61, 0xf0, 0x9f, 0x98, 0x80]);

        let mut words = Vec::new();
        assert_eq!(utf8_to_16(&[0x61, 0xf0, 0x9f, 0x98, 0x80], &mut words), Ok(()));
        assert_eq!(words, vec![0x61, 0xd83d, 0xde00]);

        assert_eq!(
            utf16_to_8(&[0xd83d], &mut out),
            Err(Utf8Error::InvalidUtf16(0xd83d))
        );
        assert_eq!(
            utf16_to_8(&[0xde00], &mut out),
            Err(Utf8Error::InvalidUtf16(0xde00))
        );
        assert_eq!(
            utf16_to_8(&[0xd83d, 0x61], &mut out),
            Err(Utf8Error::InvalidUtf16(0x61))
        );
    }

    #[test]
    fn moving_through_text() {
        let text = [0x61, 0xc3, 0xa9]; // "aé"
        let mut index = 3;
        assert_eq!(prior(&mut index, 0, &text), Ok(0xe9));
        assert_eq!(index, 1);
        assert_eq!(prior(&mut index, 0, &text), Ok(0x61));
        assert_eq!(index, 0);
        assert_eq!(prior(&mut index, 0, &text), Err(Utf8Error::NotEnoughRoom));

        index = 3;
        assert_eq!(previous(&mut index, 0, &text), Ok(0xe9));
        assert_eq!(index, 1);

        index = 0;
        assert_eq!(advance(&mut index, 2, 3, &text), Ok(()));
        assert_eq!(index, 3);
        index = 0;
        assert_eq!(distance(&mut index, 3, &text), Ok(2));
        assert_eq!(index, 3);
    }

    #[test]
    fn replaces_invalid_sequences() {
        let mut out = Vec::new();
        assert_eq!(replace_invalid_default(0, 3, b"a\xffb", &mut out), Ok(()));
        assert_eq!(out, vec![0x61, 0xef, 0xbf, 0xbd, 0x62]);

        // A bad multi-byte sequence gets one replacement mark, and the
        // continuation bytes after it are skipped.
        let text = [0x61, 0xf1, 0xa1, 0x81, 0x62];
        let mut out = Vec::new();
        assert_eq!(replace_invalid_default(0, text.len(), &text, &mut out), Ok(()));
        assert_eq!(out, vec![0x61, 0xef, 0xbf, 0xbd, 0x62]);

        // Valid sequences are copied octet by octet.
        let mut out = Vec::new();
        assert_eq!(replace_invalid_default(0, 2, &[0xc3, 0xa9], &mut out), Ok(()));
        assert_eq!(out, vec![0xc3, 0xa9]);
    }

    #[test]
    fn prunes_invalid_sequences() {
        // Valid text is returned unchanged.
        assert!(same(prune_invalid_utf8(TEST_VALID_1), TEST_VALID_1));
        assert!(same(prune_invalid_utf8(TEST_VALID_2), TEST_VALID_2));
        // Every invalid byte is dropped one at a time; only the trailing
        // 0x01 of TEST_INVALID_1 is valid.
        assert_eq!(prune_invalid_utf8(TEST_INVALID_1), vec![0x01]);
        assert_eq!(prune_invalid_utf8(TEST_INVALID_2), vec![0x01]);
        // A truncated sequence leaves nothing.
        assert_eq!(prune_invalid_utf8(TEST_INVALID_3), Vec::new());
        assert_eq!(prune_invalid_utf8(TEST_INVALID_9), Vec::new());
        // A valid prefix and suffix survive.
        assert_eq!(
            prune_invalid_utf8(&[0x41, 0xff, 0x42, 0xc3, 0xa9]),
            vec![0x41, 0x42, 0xc3, 0xa9]
        );
        // The output is always valid UTF-8.
        assert!(is_utf8(&prune_invalid_utf8(TEST_INVALID_10)));
        assert!(is_utf8(&prune_invalid_utf8(TEST_INVALID_12)));
    }

    #[test]
    fn unchecked_trusts_its_input() {
        let mut index = 0;
        assert_eq!(unchecked::next(&mut index, &[0xc3, 0xa9]), 0xe9);
        assert_eq!(index, 2);
        // Overlong input is decoded, not rejected.
        index = 0;
        assert_eq!(unchecked::next(&mut index, &[0xc0, 0xaf]), 0x2f);
        let mut out = Vec::new();
        unchecked::utf32_to_8(&[0x61, 0x1f600], &mut out);
        assert_eq!(out, vec![0x61, 0xf0, 0x9f, 0x98, 0x80]);
    }
}
