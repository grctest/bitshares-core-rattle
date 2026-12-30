//! Time helpers.
//!
//! `fc::time_point_sec` formatting comes from `fc-base`. Parsing an ISO
//! timestamp back to seconds and the "N days old" strings are here, since the
//! wallet needs them and `fc-base` only ports the formatting half.

use crate::error::{WalletError, WalletResult};

/// The current time in seconds since the epoch.
pub fn now_seconds() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs().min(u32::MAX as u64) as u32)
        .unwrap_or(0)
}

/// Days since 1970-01-01 of a civil date, Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((month + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse `YYYY-MM-DDTHH:MM:SS` (an optional trailing `Z` is allowed) into
/// seconds since the epoch.
pub fn parse_iso_time(text: &str) -> WalletResult<u32> {
    let text = text.trim().trim_end_matches('Z');
    let bytes = text.as_bytes();
    let number = |start: usize, len: usize| -> WalletResult<i64> {
        text.get(start..start + len)
            .and_then(|part| part.parse::<i64>().ok())
            .ok_or_else(|| WalletError::Parse(format!("invalid timestamp '{text}'")))
    };
    if bytes.len() < 19 {
        return Err(WalletError::Parse(format!("invalid timestamp '{text}'")));
    }
    let year = number(0, 4)?;
    let month = number(5, 2)? as u32;
    let day = number(8, 2)? as u32;
    let hour = number(11, 2)? as i64;
    let minute = number(14, 2)? as i64;
    let second = number(17, 2)? as i64;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59
    {
        return Err(WalletError::Parse(format!("invalid timestamp '{text}'")));
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86400 + hour * 3600 + minute * 60 + second;
    u32::try_from(seconds).map_err(|_| WalletError::Parse(format!("timestamp '{text}' is out of range")))
}

/// Format seconds since the epoch as `YYYY-MM-DDTHH:MM:SS`.
pub fn format_iso_time(seconds: u32) -> String {
    fc_base::time::TimePointSec::new(seconds).to_iso_string()
}

/// `fc::get_approximate_relative_time_string`: "5 days ago", "2 hours old".
pub fn approximate_relative_time_string(
    event_time: u32,
    relative_to: u32,
    suffix: &str,
) -> String {
    let difference = relative_to as i64 - event_time as i64;
    let (magnitude, unit) = if difference < 0 {
        let ahead = -difference;
        if ahead < 60 {
            (ahead, "seconds")
        } else if ahead < 3600 {
            (ahead / 60, "minutes")
        } else if ahead < 86400 {
            (ahead / 3600, "hours")
        } else {
            (ahead / 86400, "days")
        }
    } else if difference < 60 {
        (difference, "seconds")
    } else if difference < 3600 {
        (difference / 60, "minutes")
    } else if difference < 86400 {
        (difference / 3600, "hours")
    } else {
        (difference / 86400, "days")
    };
    let suffix = suffix;
    if difference < 0 {
        format!("{magnitude} {unit} in the future{suffix}")
    } else {
        format!("{magnitude} {unit} ago{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times_round_trip() {
        for seconds in [0u32, 1_600_000_000, 1_234_567_890, 2_000_000_000] {
            let text = format_iso_time(seconds);
            assert_eq!(parse_iso_time(&text).unwrap(), seconds, "{text}");
        }
        assert_eq!(parse_iso_time("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(parse_iso_time("2020-09-13T12:26:40").unwrap(), 1_600_000_000);
    }

    #[test]
    fn bad_iso_times_are_rejected() {
        assert!(parse_iso_time("").is_err());
        assert!(parse_iso_time("2020-13-01T00:00:00").is_err());
        assert!(parse_iso_time("not a time").is_err());
    }

    #[test]
    fn relative_times_use_the_cpp_units() {
        assert_eq!(
            approximate_relative_time_string(1000, 1000 + 90, ""),
            "1 minutes ago"
        );
        assert_eq!(
            approximate_relative_time_string(1000, 1000 + 7200, " old"),
            "2 hours ago old"
        );
        assert_eq!(
            approximate_relative_time_string(1000 + 90, 1000, ""),
            "1 minutes in the future"
        );
    }
}
