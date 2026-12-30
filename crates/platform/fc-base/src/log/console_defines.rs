//! Port of `libraries/fc/src/log/console_defines.h`.
//!
//! The header selects one of three bodies with `COLOR_CONSOLE` and `WIN32`:
//! ANSI escape sequences on Unix, `SetConsoleTextAttribute` bit masks on
//! Windows, or empty strings when color is off. The migration target is
//! `x86_64-linux` and `console_appender.cpp` defines `COLOR_CONSOLE`, so this
//! port keeps the Unix ANSI body as `&'static str` constants.
//!
//! The Windows constants are integer bit masks rather than strings, so they
//! do not fit the same type; they are not ported.

/// `CONSOLE_DEFAULT`: reset all styles.
pub const CONSOLE_DEFAULT: &str = "\x1b[0m";
/// `CONSOLE_BOLD`.
pub const CONSOLE_BOLD: &str = "\x1b[1m";
/// `CONSOLE_HALF_BRIGHT`.
pub const CONSOLE_HALF_BRIGHT: &str = "\x1b[2m";
/// `CONSOLE_ITALIC`.
pub const CONSOLE_ITALIC: &str = "\x1b[3m";
/// `CONSOLE_UNDERLINE`.
pub const CONSOLE_UNDERLINE: &str = "\x1b[4m";
/// `CONSOLE_BLINK`.
pub const CONSOLE_BLINK: &str = "\x1b[5m";
/// `CONSOLE_RAPID_BLINK`.
pub const CONSOLE_RAPID_BLINK: &str = "\x1b[6m";
/// `CONSOLE_REVERSED`.
pub const CONSOLE_REVERSED: &str = "\x1b[7m";
/// `CONSOLE_CONCEALED`.
pub const CONSOLE_CONCEALED: &str = "\x1b[8m";
/// `CONSOLE_STRIKETHROUGH`.
pub const CONSOLE_STRIKETHROUGH: &str = "\x1b[9m";

/// `CONSOLE_BLACK`.
pub const CONSOLE_BLACK: &str = "\x1b[30m";
/// `CONSOLE_RED`.
pub const CONSOLE_RED: &str = "\x1b[31m";
/// `CONSOLE_GREEN`.
pub const CONSOLE_GREEN: &str = "\x1b[32m";
/// `CONSOLE_BROWN`.
pub const CONSOLE_BROWN: &str = "\x1b[33m";
/// `CONSOLE_BLUE`.
pub const CONSOLE_BLUE: &str = "\x1b[34m";
/// `CONSOLE_MAGENTA`.
pub const CONSOLE_MAGENTA: &str = "\x1b[35m";
/// `CONSOLE_CYAN`.
pub const CONSOLE_CYAN: &str = "\x1b[36m";
/// `CONSOLE_WHITE`.
pub const CONSOLE_WHITE: &str = "\x1b[37m";

/// `CONSOLE_BLACK_BG`.
pub const CONSOLE_BLACK_BG: &str = "\x1b[40m";
/// `CONSOLE_RED_BG`.
pub const CONSOLE_RED_BG: &str = "\x1b[41m";
/// `CONSOLE_GREEN_BG`.
pub const CONSOLE_GREEN_BG: &str = "\x1b[42m";
/// `CONSOLE_BROWN_BG`.
pub const CONSOLE_BROWN_BG: &str = "\x1b[43m";
/// `CONSOLE_BLUE_BG`.
pub const CONSOLE_BLUE_BG: &str = "\x1b[44m";
/// `CONSOLE_MAGENTA_BG`.
pub const CONSOLE_MAGENTA_BG: &str = "\x1b[45m";
/// `CONSOLE_CYAN_BG`.
pub const CONSOLE_CYAN_BG: &str = "\x1b[46m";
/// `CONSOLE_WHITE_BG`.
pub const CONSOLE_WHITE_BG: &str = "\x1b[47m";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_codes_match_the_header() {
        assert_eq!(CONSOLE_DEFAULT, "\x1b[0m");
        assert_eq!(CONSOLE_RED, "\x1b[31m");
        assert_eq!(CONSOLE_BROWN, "\x1b[33m");
        assert_eq!(CONSOLE_WHITE_BG, "\x1b[47m");
    }
}
