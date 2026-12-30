//! The `--version` text of `main.cpp`.
//!
//! The C++ prints the git revision, the commit time as an approximate
//! relative time, and the SSL, Boost and Websocket++ versions. The port has
//! no OpenSSL, Boost or websocketpp, so those three lines say `n/a`, as in
//! the ported `wallet-cli`; the labels, their order and the missing final
//! newline stay the same.

use fc_base::time::{get_approximate_relative_time_string, TimePointSec};
use util_misc::git_revision::{
    GIT_REVISION_DESCRIPTION, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
};

/// The text `--version` prints, without a final newline (the C++ comment
/// says "No end of line in the end").
pub fn version_text() -> String {
    let mut text = String::new();
    text.push_str(&format!("Version: {GIT_REVISION_DESCRIPTION}\n"));
    text.push_str(&format!("SHA: {GIT_REVISION_SHA}\n"));
    text.push_str(&format!(
        "Timestamp: {}\n",
        get_approximate_relative_time_string(TimePointSec::new(GIT_REVISION_UNIX_TIMESTAMP))
    ));
    text.push_str("SSL: n/a\n");
    text.push_str("Boost: n/a\n");
    text.push_str("Websocket++: n/a");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpp_lines_in_order_without_a_final_newline() {
        let text = version_text();
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len(), 6);
        assert!(lines[0].starts_with("Version: "));
        assert!(lines[1].starts_with("SHA: "));
        assert!(lines[2].starts_with("Timestamp: "));
        assert_eq!(lines[3], "SSL: n/a");
        assert_eq!(lines[4], "Boost: n/a");
        assert_eq!(lines[5], "Websocket++: n/a");
        assert!(!text.ends_with('\n'));
    }

    #[test]
    fn the_revision_constants_are_used() {
        let text = version_text();
        assert!(text.contains(&format!("Version: {GIT_REVISION_DESCRIPTION}\n")));
        assert!(text.contains(&format!("SHA: {GIT_REVISION_SHA}\n")));
        assert!(text.contains("Timestamp: "));
        assert_eq!(GIT_REVISION_SHA.len(), 40);
        assert!(GIT_REVISION_SHA.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(GIT_REVISION_SHA, "0".repeat(40));
        assert!(GIT_REVISION_UNIX_TIMESTAMP > 0);
    }
}
