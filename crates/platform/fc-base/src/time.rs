//! Port of `libraries/fc/include/fc/time.hpp` and `libraries/fc/src/time.cpp`.
//!
//! The C++ builds on Boost.Chrono and Boost.DateTime; this port uses
//! [`std::time`] plus the civil-calendar algorithms below (Howard Hinnant's
//! `days_from_civil`/`civil_from_days`), so there is no external dependency.
//!
//! The types map one to one:
//!
//! | C++ | Rust |
//! |---|---|
//! | `fc::microseconds` | [`Microseconds`] |
//! | `fc::time_point` | [`TimePoint`] |
//! | `fc::time_point_sec` | [`TimePointSec`] |
//!
//! ## Formats
//!
//! `time_point_sec::to_iso_string()` (Boost's `to_iso_extended_string`) is
//! `YYYY-MM-DDTHH:MM:SS`, and `to_non_delimited_iso_string()` (Boost's
//! `to_iso_string`) is `YYYYMMDDTHHMMSS`. Both are in UTC, with no fractional
//! seconds. `operator std::string()` and therefore `time_point`'s string use
//! the extended form.
//!
//! `from_iso_string` accepts the delimited form (chosen when the fifth
//! character is `-`, exactly as the C++ checks `s.at(4) == '-'`) and the
//! non-delimited form:
//!
//! - `YYYY-MM-DD` with an optional `T` and `HH[:MM[:SS[.ffffff]]]`;
//! - `YYYYMMDD` with an optional `T` and `HH[MM[SS[.ffffff]]]`.
//!
//! The fractional part is truncated, as the C++ `total_seconds()` does. The
//! result is stored in the `uint32_t` seconds field, so dates before 1970 or
//! after 2106 wrap exactly like the C++ cast.
//!
//! ## Deliberate differences
//!
//! - The C++ throws `fc::exception` from `from_iso_string`; this port returns
//!   [`TimeError`], whose message repeats the C++ wrapper text.
//! - `time_point_sec`'s assignment from `time_point` becomes
//!   `From<TimePoint>`; the C++ `operator=` that returns a value is not
//!   idiomatic Rust.
//! - Signed overflow in `microseconds` arithmetic is undefined in C++; the
//!   port wraps, which is what the x86-64 target does in practice.
//! - `to_variant`/`from_variant` for `time_point` and `time_point_sec` are
//!   [`ToVariant`] plus an inherent `from_variant` returning [`TimeError`],
//!   since [`crate::variant::VariantError`] has no case for a date parse
//!   failure. `microseconds` uses the full trait pair.

use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use std::fmt;
use std::ops::{Add, AddAssign, Sub, SubAssign};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds in a day.
const SECONDS_PER_DAY: i64 = 86_400;
/// Microseconds in a second.
const MICROS_PER_SECOND: i64 = 1_000_000;

/// A failed ISO-8601 conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeError {
    /// The text that failed.
    pub input: String,
    /// What was being produced, such as `"fc::time_point_sec"`.
    pub target: &'static str,
    /// Why parsing failed.
    pub reason: &'static str,
}

impl TimeError {
    /// The C++ wrapper message plus the reason and the input.
    pub fn message(&self) -> String {
        format!(
            "unable to convert ISO-formatted string to {}: {}: '{}'",
            self.target, self.reason, self.input
        )
    }

    fn new(input: &str, target: &'static str, reason: &'static str) -> Self {
        TimeError {
            input: input.to_string(),
            target,
            reason,
        }
    }
}

impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for TimeError {}

/// `fc::microseconds`: a signed count of microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Microseconds {
    count: i64,
}

impl Microseconds {
    /// `microseconds(int64_t)`.
    pub fn new(count: i64) -> Self {
        Microseconds { count }
    }

    /// `microseconds::maximum()`.
    pub fn maximum() -> Self {
        Microseconds::new(i64::MAX)
    }

    /// `count()`.
    pub fn count(self) -> i64 {
        self.count
    }

    /// `to_seconds()`: integer division, truncating toward zero.
    pub fn to_seconds(self) -> i64 {
        self.count / MICROS_PER_SECOND
    }
}

impl From<i64> for Microseconds {
    fn from(count: i64) -> Self {
        Microseconds::new(count)
    }
}

impl From<Microseconds> for i64 {
    fn from(value: Microseconds) -> Self {
        value.count()
    }
}

impl Add for Microseconds {
    type Output = Microseconds;
    /// The C++ `operator+`; wrapping stands in for its signed overflow.
    fn add(self, other: Self) -> Self {
        Microseconds::new(self.count.wrapping_add(other.count))
    }
}

impl Sub for Microseconds {
    type Output = Microseconds;
    /// The C++ `operator-`; wrapping stands in for its signed overflow.
    fn sub(self, other: Self) -> Self {
        Microseconds::new(self.count.wrapping_sub(other.count))
    }
}

impl AddAssign for Microseconds {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl SubAssign for Microseconds {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl ToVariant for Microseconds {
    /// `to_variant(microseconds)` writes the count.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::Int64(self.count))
    }
}

impl FromVariant for Microseconds {
    /// `from_variant(microseconds)` reads the count.
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        Ok(Microseconds::new(value.as_int64()?))
    }
}

/// `seconds(s)`.
pub fn seconds(s: i64) -> Microseconds {
    Microseconds::new(s.wrapping_mul(MICROS_PER_SECOND))
}

/// `milliseconds(ms)`.
pub fn milliseconds(ms: i64) -> Microseconds {
    Microseconds::new(ms.wrapping_mul(1_000))
}

/// `minutes(m)`.
pub fn minutes(m: i64) -> Microseconds {
    seconds(60i64.wrapping_mul(m))
}

/// `hours(h)`.
pub fn hours(h: i64) -> Microseconds {
    minutes(60i64.wrapping_mul(h))
}

/// `days(d)`.
pub fn days(d: i64) -> Microseconds {
    hours(24i64.wrapping_mul(d))
}

/// `fc::time_point`: microseconds since the Unix epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimePoint {
    elapsed: Microseconds,
}

impl TimePoint {
    /// `time_point(microseconds)`.
    pub fn new(elapsed: Microseconds) -> Self {
        TimePoint { elapsed }
    }

    /// `time_point::now()`.
    pub fn now() -> Self {
        let count = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_micros().min(i64::MAX as u128) as i64,
            Err(error) => -(error.duration().as_micros().min(i64::MAX as u128) as i64),
        };
        TimePoint::new(Microseconds::new(count))
    }

    /// `time_point::maximum()`.
    pub fn maximum() -> Self {
        TimePoint::new(Microseconds::maximum())
    }

    /// `time_point::min()`, the default value.
    pub fn min() -> Self {
        TimePoint::default()
    }

    /// `time_since_epoch()`.
    pub fn time_since_epoch(self) -> Microseconds {
        self.elapsed
    }

    /// `sec_since_epoch()`: the C++ returns `uint32_t`, truncating.
    pub fn sec_since_epoch(self) -> u32 {
        (self.elapsed.count() / MICROS_PER_SECOND) as u32
    }

    /// `time_point::from_iso_string`.
    pub fn from_iso_string(text: &str) -> Result<Self, TimeError> {
        TimePointSec::from_iso_string(text).map(TimePoint::from)
    }

    /// `operator std::string()`: the extended ISO form.
    pub fn to_iso_string(self) -> String {
        TimePointSec::from(self).to_iso_string()
    }

    /// The non-delimited ISO form.
    pub fn to_non_delimited_iso_string(self) -> String {
        TimePointSec::from(self).to_non_delimited_iso_string()
    }

    /// `from_variant(time_point)`: a string in either ISO form.
    pub fn from_variant(value: &Variant) -> Result<Self, TimeError> {
        let text = value
            .as_string()
            .map_err(|_| TimeError::new("", "fc::time_point", "expected a string"))?;
        TimePoint::from_iso_string(&text)
    }
}

impl Add<Microseconds> for TimePoint {
    type Output = TimePoint;
    fn add(self, other: Microseconds) -> Self {
        TimePoint::new(self.elapsed + other)
    }
}

impl Sub<Microseconds> for TimePoint {
    type Output = TimePoint;
    fn sub(self, other: Microseconds) -> Self {
        TimePoint::new(self.elapsed - other)
    }
}

impl Sub for TimePoint {
    type Output = Microseconds;
    fn sub(self, other: Self) -> Microseconds {
        Microseconds::new(self.elapsed.count().wrapping_sub(other.elapsed.count()))
    }
}

impl Sub<TimePointSec> for TimePoint {
    type Output = Microseconds;
    fn sub(self, other: TimePointSec) -> Microseconds {
        self - TimePoint::from(other)
    }
}

impl AddAssign<Microseconds> for TimePoint {
    fn add_assign(&mut self, other: Microseconds) {
        self.elapsed += other;
    }
}

impl SubAssign<Microseconds> for TimePoint {
    fn sub_assign(&mut self, other: Microseconds) {
        self.elapsed -= other;
    }
}

impl fmt::Display for TimePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso_string())
    }
}

impl ToVariant for TimePoint {
    /// `to_variant(time_point)` writes its ISO string.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.to_iso_string()))
    }
}

/// `fc::time_point_sec`: seconds since the Unix epoch, as a `uint32_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimePointSec {
    utc_seconds: u32,
}

impl TimePointSec {
    /// `time_point_sec(uint32_t)`.
    pub fn new(seconds: u32) -> Self {
        TimePointSec {
            utc_seconds: seconds,
        }
    }

    /// `time_point_sec::maximum()`.
    pub fn maximum() -> Self {
        TimePointSec::new(u32::MAX)
    }

    /// `time_point_sec::min()`.
    pub fn min() -> Self {
        TimePointSec::new(0)
    }

    /// `sec_since_epoch()`.
    pub fn sec_since_epoch(self) -> u32 {
        self.utc_seconds
    }

    /// `operator time_point()`.
    pub fn to_time_point(self) -> TimePoint {
        TimePoint::new(seconds(i64::from(self.utc_seconds)))
    }

    /// `to_non_delimited_iso_string()`: `YYYYMMDDTHHMMSS`.
    pub fn to_non_delimited_iso_string(self) -> String {
        let (year, month, day, hour, minute, second) = self.civil();
        format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}")
    }

    /// `to_iso_string()`: `YYYY-MM-DDTHH:MM:SS`.
    pub fn to_iso_string(self) -> String {
        let (year, month, day, hour, minute, second) = self.civil();
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
    }

    /// The calendar fields of the stored instant.
    fn civil(self) -> (i64, u32, u32, u32, u32, u32) {
        let total = i64::from(self.utc_seconds);
        let days = total / SECONDS_PER_DAY;
        let in_day = total % SECONDS_PER_DAY;
        let (year, month, day) = civil_from_days(days);
        (
            year,
            month,
            day,
            (in_day / 3_600) as u32,
            ((in_day % 3_600) / 60) as u32,
            (in_day % 60) as u32,
        )
    }

    /// `time_point_sec::from_iso_string`.
    pub fn from_iso_string(text: &str) -> Result<Self, TimeError> {
        let seconds = parse_iso_seconds(text).map_err(|reason| {
            TimeError::new(text, "fc::time_point_sec", reason)
        })?;
        // The C++ stores (ptime - epoch).total_seconds() in a uint32_t.
        Ok(TimePointSec::new(seconds as u32))
    }

    /// `from_variant(time_point_sec)`: a string in either ISO form.
    pub fn from_variant(value: &Variant) -> Result<Self, TimeError> {
        let text = value
            .as_string()
            .map_err(|_| TimeError::new("", "fc::time_point_sec", "expected a string"))?;
        TimePointSec::from_iso_string(&text)
    }

    /// `operator += (uint32_t)`, wrapping like unsigned C++.
    pub fn add_seconds(&mut self, offset: u32) {
        self.utc_seconds = self.utc_seconds.wrapping_add(offset);
    }

    /// `operator -= (uint32_t)`.
    pub fn sub_seconds(&mut self, offset: u32) {
        self.utc_seconds = self.utc_seconds.wrapping_sub(offset);
    }
}

impl From<TimePoint> for TimePointSec {
    /// `time_point_sec(const time_point&)`: truncate to seconds.
    fn from(value: TimePoint) -> Self {
        TimePointSec::new((value.time_since_epoch().count() / MICROS_PER_SECOND) as u32)
    }
}

impl From<TimePointSec> for TimePoint {
    /// `operator time_point()`.
    fn from(value: TimePointSec) -> Self {
        value.to_time_point()
    }
}

impl Add<u32> for TimePointSec {
    type Output = TimePointSec;
    fn add(self, offset: u32) -> Self {
        TimePointSec::new(self.utc_seconds.wrapping_add(offset))
    }
}

impl Sub<u32> for TimePointSec {
    type Output = TimePointSec;
    fn sub(self, offset: u32) -> Self {
        TimePointSec::new(self.utc_seconds.wrapping_sub(offset))
    }
}

impl AddAssign<u32> for TimePointSec {
    fn add_assign(&mut self, offset: u32) {
        self.add_seconds(offset);
    }
}

impl SubAssign<u32> for TimePointSec {
    fn sub_assign(&mut self, offset: u32) {
        self.sub_seconds(offset);
    }
}

impl AddAssign<Microseconds> for TimePointSec {
    fn add_assign(&mut self, offset: Microseconds) {
        self.add_seconds(offset.to_seconds() as u32);
    }
}

impl SubAssign<Microseconds> for TimePointSec {
    fn sub_assign(&mut self, offset: Microseconds) {
        self.sub_seconds(offset.to_seconds() as u32);
    }
}

impl Add<Microseconds> for TimePointSec {
    type Output = TimePoint;
    fn add(self, offset: Microseconds) -> TimePoint {
        TimePoint::from(self) + offset
    }
}

impl Sub<Microseconds> for TimePointSec {
    type Output = TimePoint;
    fn sub(self, offset: Microseconds) -> TimePoint {
        TimePoint::from(self) - offset
    }
}

impl Sub for TimePointSec {
    type Output = Microseconds;
    fn sub(self, other: Self) -> Microseconds {
        TimePoint::from(self) - TimePoint::from(other)
    }
}

impl fmt::Display for TimePointSec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso_string())
    }
}

impl ToVariant for TimePointSec {
    /// `to_variant(time_point_sec)` writes its ISO string.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.to_iso_string()))
    }
}

/// `get_approximate_relative_time_string(event_time)`, relative to now.
pub fn get_approximate_relative_time_string(event_time: TimePointSec) -> String {
    get_approximate_relative_time_string_with(
        event_time,
        TimePointSec::from(TimePoint::now()),
        " ago",
    )
}

/// `get_approximate_relative_time_string(event, relative_to, ago)`.
///
/// The C++ format and its quirks are kept, including pluralizing the year and
/// leftover-month parts by the month count.
pub fn get_approximate_relative_time_string_with(
    event_time: TimePointSec,
    relative_to_time: TimePointSec,
    default_ago: &str,
) -> String {
    let mut ago = default_ago.to_string();
    let mut seconds_ago =
        relative_to_time.sec_since_epoch().wrapping_sub(event_time.sec_since_epoch()) as i32;
    if seconds_ago < 0 {
        ago = " in the future".to_string();
        seconds_ago = seconds_ago.wrapping_neg();
    }
    let seconds_ago = seconds_ago as u32;

    if seconds_ago < 90 {
        let plural = if seconds_ago > 1 { "s" } else { "" };
        return format!("{seconds_ago} second{plural}{ago}");
    }
    let minutes_ago = seconds_ago.wrapping_add(30) / 60;
    if minutes_ago < 90 {
        let plural = if minutes_ago > 1 { "s" } else { "" };
        return format!("{minutes_ago} minute{plural}{ago}");
    }
    let hours_ago = minutes_ago.wrapping_add(30) / 60;
    if hours_ago < 90 {
        let plural = if hours_ago > 1 { "s" } else { "" };
        return format!("{hours_ago} hour{plural}{ago}");
    }
    let days_ago = hours_ago.wrapping_add(12) / 24;
    if days_ago < 90 {
        let plural = if days_ago > 1 { "s" } else { "" };
        return format!("{days_ago} day{plural}{ago}");
    }
    let weeks_ago = days_ago.wrapping_add(3) / 7;
    if weeks_ago < 70 {
        let plural = if weeks_ago > 1 { "s" } else { "" };
        return format!("{weeks_ago} week{plural}{ago}");
    }
    let months_ago = days_ago.wrapping_add(15) / 30;
    if months_ago < 12 {
        let plural = if months_ago > 1 { "s" } else { "" };
        return format!("{months_ago} month{plural}{ago}");
    }
    let years_ago = days_ago / 365;
    let mut result = format!(
        "{years_ago} year{}{}",
        if months_ago > 1 { "s" } else { "" },
        ""
    );
    if months_ago < 12 * 5 {
        let leftover_days = days_ago.wrapping_sub(years_ago.wrapping_mul(365));
        let leftover_months = leftover_days.wrapping_add(15) / 30;
        if leftover_months != 0 {
            result.push_str(&format!(
                "{leftover_months} month{}{}",
                if months_ago > 1 { "s" } else { "" },
                ""
            ));
        }
    }
    result.push_str(&ago);
    result
}

/// The `time_point` overload, which converts to seconds first.
pub fn get_approximate_relative_time_string_tp(event_time: TimePoint) -> String {
    get_approximate_relative_time_string(TimePointSec::from(event_time))
}

/// The `time_point` overload with explicit arguments.
pub fn get_approximate_relative_time_string_tp_with(
    event_time: TimePoint,
    relative_to_time: TimePoint,
    ago: &str,
) -> String {
    get_approximate_relative_time_string_with(
        TimePointSec::from(event_time),
        TimePointSec::from(relative_to_time),
        ago,
    )
}

/// Days since 1970-01-01 for a civil date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era =
        year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096)
            / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Whether `year` is a leap year in the proleptic Gregorian calendar.
fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// The number of days in a month.
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parse the ISO forms accepted by `from_iso_string`, returning seconds since
/// the epoch (possibly negative).
fn parse_iso_seconds(text: &str) -> Result<i64, &'static str> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return Err("empty string");
    }
    if bytes.len() >= 5 && bytes[4] == b'-' {
        parse_delimited(text)
    } else {
        parse_non_delimited(text)
    }
}

/// Read `count` ASCII digits at `position`.
fn read_digits(bytes: &[u8], position: usize, count: usize) -> Option<(u32, usize)> {
    if position + count > bytes.len() {
        return None;
    }
    let mut value = 0u32;
    for offset in 0..count {
        let digit = bytes[position + offset];
        if !digit.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(digit - b'0');
    }
    Some((value, position + count))
}

/// Read one or two digits at `position`.
fn read_1_or_2_digits(bytes: &[u8], position: usize) -> Option<(u32, usize)> {
    match read_digits(bytes, position, 2) {
        Some(result) => Some(result),
        None => read_digits(bytes, position, 1),
    }
}

/// `YYYY-MM-DD[T[HH[:MM[:SS[.fff]]]]]`.
fn parse_delimited(text: &str) -> Result<i64, &'static str> {
    let bytes = text.as_bytes();
    let (year, position) = read_digits(bytes, 0, 4).ok_or("bad year")?;
    if bytes.get(position) != Some(&b'-') {
        return Err("expected '-' after year");
    }
    let (month, position) = read_1_or_2_digits(bytes, position + 1).ok_or("bad month")?;
    if bytes.get(position) != Some(&b'-') {
        return Err("expected '-' after month");
    }
    let (day, position) = read_1_or_2_digits(bytes, position + 1).ok_or("bad day")?;
    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    if position < bytes.len() {
        if bytes[position] != b'T' {
            return Err("expected 'T' after date");
        }
        let (parsed, position) = parse_delimited_time(bytes, position + 1)?;
        hour = parsed.0;
        minute = parsed.1;
        second = parsed.2;
        if position != bytes.len() {
            return Err("trailing characters after time");
        }
    }
    checked_seconds(year, month, day, hour, minute, second)
}

/// `HH[:MM[:SS[.fff]]]` starting at `position`.
fn parse_delimited_time(
    bytes: &[u8],
    mut position: usize,
) -> Result<((u32, u32, u32), usize), &'static str> {
    let (hour, next) = read_1_or_2_digits(bytes, position).ok_or("bad hour")?;
    position = next;
    let mut minute = 0;
    let mut second = 0;
    if position < bytes.len() && bytes[position] == b':' {
        let (value, next) = read_1_or_2_digits(bytes, position + 1).ok_or("bad minute")?;
        minute = value;
        position = next;
        if position < bytes.len() && bytes[position] == b':' {
            let (value, next) =
                read_1_or_2_digits(bytes, position + 1).ok_or("bad second")?;
            second = value;
            position = next;
            if position < bytes.len() && bytes[position] == b'.' {
                let mut end = position + 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end == position + 1 {
                    return Err("empty fractional seconds");
                }
                position = end;
            }
        }
    }
    Ok(((hour, minute, second), position))
}

/// `YYYYMMDD[T[HH[MM[SS[.fff]]]]]`.
fn parse_non_delimited(text: &str) -> Result<i64, &'static str> {
    let bytes = text.as_bytes();
    let (year, position) = read_digits(bytes, 0, 4).ok_or("bad year")?;
    let (month, position) = read_digits(bytes, position, 2).ok_or("bad month")?;
    let (day, position) = read_digits(bytes, position, 2).ok_or("bad day")?;
    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    if position < bytes.len() {
        if bytes[position] != b'T' {
            return Err("expected 'T' after date");
        }
        let mut position = position + 1;
        let (value, next) = read_digits(bytes, position, 2).ok_or("bad hour")?;
        hour = value;
        position = next;
        if position < bytes.len() && bytes[position].is_ascii_digit() {
            let (value, next) = read_digits(bytes, position, 2).ok_or("bad minute")?;
            minute = value;
            position = next;
            if position < bytes.len() && bytes[position].is_ascii_digit() {
                let (value, next) = read_digits(bytes, position, 2).ok_or("bad second")?;
                second = value;
                position = next;
            }
        }
        if position < bytes.len() && bytes[position] == b'.' {
            let mut end = position + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end == position + 1 {
                return Err("empty fractional seconds");
            }
            position = end;
        }
        if position != bytes.len() {
            return Err("trailing characters after time");
        }
    }
    checked_seconds(year, month, day, hour, minute, second)
}

/// Validate fields and turn them into seconds since the epoch.
fn checked_seconds(
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Result<i64, &'static str> {
    if month == 0 || month > 12 {
        return Err("month out of range");
    }
    if day == 0 || day > days_in_month(i64::from(year), month) {
        return Err("day out of range");
    }
    if hour > 23 {
        return Err("hour out of range");
    }
    if minute > 59 {
        return Err("minute out of range");
    }
    if second > 59 {
        return Err("second out of range");
    }
    Ok(days_from_civil(i64::from(year), month, day) * SECONDS_PER_DAY
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_known_dates() {
        let epoch = TimePointSec::new(0);
        assert_eq!(epoch.to_iso_string(), "1970-01-01T00:00:00");
        assert_eq!(epoch.to_non_delimited_iso_string(), "19700101T000000");
        // 2009-02-13T23:31:30Z is the famous 1234567890.
        let famous = TimePointSec::new(1_234_567_890);
        assert_eq!(famous.to_iso_string(), "2009-02-13T23:31:30");
        assert_eq!(famous.to_non_delimited_iso_string(), "20090213T233130");
        // 2000-02-29 (a leap day) is 951782400.
        assert_eq!(TimePointSec::new(951_782_400).to_iso_string(), "2000-02-29T00:00:00");
        // 2106-02-07T06:28:15 is u32::MAX.
        assert_eq!(TimePointSec::maximum().to_iso_string(), "2106-02-07T06:28:15");
    }

    #[test]
    fn parsing_both_forms() {
        let expected = TimePointSec::new(1_234_567_890);
        assert_eq!(TimePointSec::from_iso_string("2009-02-13T23:31:30").unwrap(), expected);
        assert_eq!(TimePointSec::from_iso_string("20090213T233130").unwrap(), expected);
        assert_eq!(TimePointSec::from_iso_string("2009-02-13").unwrap(), TimePointSec::new(1_234_483_200));
        assert_eq!(TimePointSec::from_iso_string("20090213").unwrap(), TimePointSec::new(1_234_483_200));
        assert_eq!(
            TimePointSec::from_iso_string("2009-02-13T23:31:30.999999").unwrap(),
            expected
        );
        assert_eq!(TimePointSec::from_iso_string("2009-02-13T23:31").unwrap(), TimePointSec::new(1_234_567_860));
        assert_eq!(TimePointSec::from_iso_string("2009-02-13T23").unwrap(), TimePointSec::new(1_234_566_000));
    }

    #[test]
    fn parse_format_round_trips() {
        for value in [0u32, 1, 86_399, 86_400, 951_782_400, 1_234_567_890, u32::MAX] {
            let point = TimePointSec::new(value);
            assert_eq!(
                TimePointSec::from_iso_string(&point.to_iso_string()).unwrap(),
                point,
                "extended {value}"
            );
            assert_eq!(
                TimePointSec::from_iso_string(&point.to_non_delimited_iso_string()).unwrap(),
                point,
                "non-delimited {value}"
            );
        }
    }

    #[test]
    fn parse_errors_match_the_cpp_wrapper() {
        let error = TimePointSec::from_iso_string("not a date").unwrap_err();
        assert!(error.message().starts_with(
            "unable to convert ISO-formatted string to fc::time_point_sec:"
        ));
        assert!(TimePointSec::from_iso_string("").is_err());
        assert!(TimePointSec::from_iso_string("2009-13-01T00:00:00").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-30T00:00:00").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-13T24:00:00").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-13T00:60:00").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-13T00:00:60").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-13X00:00:00").is_err());
        assert!(TimePointSec::from_iso_string("20090213T").is_err());
        assert!(TimePointSec::from_iso_string("20090213T000000.").is_err());
        assert!(TimePointSec::from_iso_string("2009-02-13T00:00:00junk").is_err());
        assert!(TimePointSec::from_iso_string("2009021").is_err());
        // Pre-epoch dates wrap in the uint32_t field, like the C++ cast.
        assert_eq!(
            TimePointSec::from_iso_string("1969-12-31T23:59:59").unwrap().sec_since_epoch(),
            u32::MAX
        );
    }

    #[test]
    fn microseconds_helpers() {
        assert_eq!(seconds(2).count(), 2_000_000);
        assert_eq!(milliseconds(3).count(), 3_000);
        assert_eq!(minutes(1).count(), 60_000_000);
        assert_eq!(hours(1).count(), 3_600_000_000);
        assert_eq!(days(1).count(), 86_400_000_000);
        assert_eq!(Microseconds::new(1_500_000).to_seconds(), 1);
        assert_eq!(Microseconds::new(-1_500_000).to_seconds(), -1);
        assert_eq!(Microseconds::maximum().count(), i64::MAX);
        assert_eq!((Microseconds::new(2) + Microseconds::new(3)).count(), 5);
        assert_eq!((Microseconds::new(2) - Microseconds::new(3)).count(), -1);
        let mut value = Microseconds::new(1);
        value += Microseconds::new(4);
        value -= Microseconds::new(2);
        assert_eq!(value.count(), 3);
    }

    #[test]
    fn time_point_arithmetic_and_conversion() {
        let point = TimePoint::new(seconds(10));
        assert_eq!(point.time_since_epoch().count(), 10_000_000);
        assert_eq!(point.sec_since_epoch(), 10);
        assert_eq!((point + seconds(5)).time_since_epoch().count(), 15_000_000);
        assert_eq!((point - seconds(5)).time_since_epoch().count(), 5_000_000);
        assert_eq!((point - TimePoint::new(seconds(4))).count(), 6_000_000);
        assert_eq!(TimePoint::min().time_since_epoch().count(), 0);
        assert_eq!(TimePoint::maximum().time_since_epoch().count(), i64::MAX);
        assert!(TimePoint::min() < TimePoint::maximum());

        let sec = TimePointSec::new(10);
        assert_eq!(TimePoint::from(sec).sec_since_epoch(), 10);
        assert_eq!(TimePointSec::from(point).sec_since_epoch(), 10);
        assert_eq!((point - sec).count(), 0);
        assert_eq!((sec + seconds(1)).sec_since_epoch(), 11);
        assert_eq!((sec - seconds(1)).sec_since_epoch(), 9);
        assert_eq!((TimePointSec::new(11) - TimePointSec::new(10)).count(), 1_000_000);

        // now() is within a wide sanity window.
        let now = TimePoint::now();
        assert!(now > TimePoint::min());
        assert!(now < TimePoint::maximum());
    }

    #[test]
    fn time_point_sec_operators() {
        let mut value = TimePointSec::new(10);
        value += 5;
        assert_eq!(value.sec_since_epoch(), 15);
        value -= 3;
        assert_eq!(value.sec_since_epoch(), 12);
        value += seconds(2);
        assert_eq!(value.sec_since_epoch(), 14);
        value -= seconds(4);
        assert_eq!(value.sec_since_epoch(), 10);
        assert_eq!((value + 3).sec_since_epoch(), 13);
        assert_eq!((value - 3).sec_since_epoch(), 7);
        // Unsigned wrapping, as in the C++.
        assert_eq!(TimePointSec::new(0) - 1, TimePointSec::maximum());
        assert_eq!(TimePointSec::maximum() + 1, TimePointSec::min());
        assert_eq!(TimePointSec::new(5).to_string(), "1970-01-01T00:00:05");
    }

    #[test]
    fn variant_hooks() {
        let micros = seconds(3);
        let variant = micros.to_variant(1).unwrap();
        assert_eq!(Microseconds::from_variant(&variant, 1).unwrap(), micros);

        let point = TimePointSec::new(1_234_567_890);
        let variant = point.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "2009-02-13T23:31:30");
        assert_eq!(TimePointSec::from_variant(&variant).unwrap(), point);
        assert!(TimePointSec::from_variant(&Variant::Int64(1)).is_err());

        let tp = TimePoint::new(seconds(1_234_567_890));
        let variant = tp.to_variant(1).unwrap();
        assert_eq!(TimePoint::from_variant(&variant).unwrap(), tp);
    }

    #[test]
    fn relative_time_strings() {
        let base = TimePointSec::new(1_000_000);
        let at = |offset: i64| {
            TimePointSec::new((1_000_000i64 - offset) as u32)
        };
        assert_eq!(get_approximate_relative_time_string_with(at(0), base, " ago"), "0 second ago");
        assert_eq!(get_approximate_relative_time_string_with(at(1), base, " ago"), "1 second ago");
        assert_eq!(get_approximate_relative_time_string_with(at(2), base, " ago"), "2 seconds ago");
        assert_eq!(get_approximate_relative_time_string_with(at(89), base, " ago"), "89 seconds ago");
        assert_eq!(get_approximate_relative_time_string_with(at(90), base, " ago"), "2 minutes ago");
        assert_eq!(get_approximate_relative_time_string_with(at(3_600), base, " ago"), "60 minutes ago");
        assert_eq!(get_approximate_relative_time_string_with(at(5_400), base, " ago"), "2 hours ago");
        assert_eq!(get_approximate_relative_time_string_with(at(86_400), base, " ago"), "24 hours ago");
        assert_eq!(get_approximate_relative_time_string_with(at(90 * 86_400), base, " ago"), "13 weeks ago");
        assert_eq!(get_approximate_relative_time_string_with(at(400 * 86_400), base, " ago"), "57 weeks ago");
        // The C++ pluralizes the year and the leftover months by the month
        // count, which is always above one in this branch, so they always
        // take an "s".
        assert_eq!(
            get_approximate_relative_time_string_with(at(500 * 86_400), base, " ago"),
            "1 years5 months ago"
        );
        assert_eq!(
            get_approximate_relative_time_string_with(at(800 * 86_400), base, " ago"),
            "2 years2 months ago"
        );
        assert_eq!(
            get_approximate_relative_time_string_with(at(2_000 * 86_400), base, " ago"),
            "5 years ago"
        );
        // A future event flips the suffix.
        let future = TimePointSec::new(1_000_010);
        assert_eq!(
            get_approximate_relative_time_string_with(future, base, " ago"),
            "10 seconds in the future"
        );
        // The custom suffix is kept.
        assert_eq!(
            get_approximate_relative_time_string_with(at(2), base, " earlier"),
            "2 seconds earlier"
        );
    }

    #[test]
    fn relative_time_points_use_seconds() {
        let event = TimePoint::new(seconds(1_000));
        let relative = TimePoint::new(seconds(2_000));
        assert_eq!(
            get_approximate_relative_time_string_tp_with(event, relative, " ago"),
            "17 minutes ago"
        );
    }
}
