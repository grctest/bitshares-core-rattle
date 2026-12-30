//! Port of `libraries/fc/src/network/url.cpp` and
//! `libraries/fc/include/fc/network/url.hpp`.
//!
//! `fc::url` was a shared, immutable view of a parsed URL and `mutable_url` its
//! editing counterpart. Only `url` has an implementation in the C++
//! (`mutable_url`'s members are declared but never defined), so only `url` is
//! ported. The `fc::optional` fields become `Option`, and `fc::path` becomes a
//! `String` because this crate has no filesystem dependency.
//!
//! Parsing keeps the C++ quirks: the string is read as a stream of
//! `std::getline` calls, an `@` anywhere in the input starts user info, and the
//! port is truncated to 16 bits. The query string, which the C++ read and then
//! threw away, is kept in [`Url::query`].

use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// An immutable parsed URL, as `fc::url`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Url {
    proto: String,
    host: Option<String>,
    user: Option<String>,
    pass: Option<String>,
    path: Option<String>,
    port: Option<u16>,
    query: Option<String>,
}

impl Url {
    /// The empty URL, as `url()` (which shared a default-constructed impl).
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse a URL string, as `url(const string&)`.
    pub fn parse(text: &str) -> Result<Self, UrlError> {
        let mut cursor = 0usize;
        let mut url = Url::new();

        url.proto = take_until(text, &mut cursor, b':');
        // The two slashes after the scheme are skipped and dropped.
        let _ = take_until(text, &mut cursor, b'/');
        let _ = take_until(text, &mut cursor, b'/');

        // The C++ searches the whole string, not just the authority.
        if text.contains('@') {
            let user_pass = take_until(text, &mut cursor, b'@');
            if let Some(colon) = user_pass.find(':') {
                url.user = Some(user_pass[..colon].to_string());
                let rest = &user_pass[colon + 1..];
                // The second getline stops at another ':' and drops the rest.
                let pass = match rest.find(':') {
                    Some(second) => &rest[..second],
                    None => rest,
                };
                url.pass = Some(pass.to_string());
            } else {
                url.user = Some(user_pass);
            }
        }

        let host_port = take_until(text, &mut cursor, b'/');
        if let Some(colon) = host_port.find(':') {
            let port_text = &host_port[colon + 1..];
            let value = port_text.parse::<u64>().map_err(|_| UrlError::InvalidPort {
                url: text.to_string(),
                port: port_text.to_string(),
            })?;
            // The C++ cast a uint64_t to uint16_t, wrapping.
            url.port = Some(value as u16);
            url.host = Some(host_port[..colon].to_string());
        } else {
            url.host = Some(host_port);
        }

        let local_path = take_until(text, &mut cursor, b'?');
        url.path = Some(join_absolute(&local_path));

        if cursor > 0 && text.as_bytes()[cursor - 1] == b'?' {
            // std::getline with no delimiter: the rest of the input.
            url.query = Some(text[cursor..].to_string());
        }

        Ok(url)
    }

    /// `proto()`: `file`, `http`, `ssh`, and so on.
    pub fn proto(&self) -> &str {
        &self.proto
    }

    /// `host()`.
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// `user()`.
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }

    /// `pass()`.
    pub fn pass(&self) -> Option<&str> {
        self.pass.as_deref()
    }

    /// `path()`: always absolute for a parsed URL.
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// `port()`.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The raw query string, without `?`.
    ///
    /// This is a Rust addition: the C++ parsed it into a local variable and
    /// then discarded it, so `args()` was always an invalid optional (a TODO
    /// in the original).
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }
}

impl FromStr for Url {
    type Err = UrlError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl TryFrom<&str> for Url {
    type Error = UrlError;

    fn try_from(text: &str) -> Result<Self, Self::Error> {
        Self::parse(text)
    }
}

impl fmt::Display for Url {
    /// `operator string()`: `proto://user:pass@host:port/path`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://", self.proto)?;
        if let Some(user) = &self.user {
            write!(f, "{user}")?;
            if let Some(pass) = &self.pass {
                write!(f, ":{pass}")?;
            }
            write!(f, "@")?;
        }
        if let Some(host) = &self.host {
            write!(f, "{host}")?;
        }
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        if let Some(path) = &self.path {
            write!(f, "{path}")?;
        }
        Ok(())
    }
}

/// A failed URL parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlError {
    /// The port field was not a decimal integer
    /// (`FC_THROW_EXCEPTION(parse_error_exception, "Unable to parse port field in url")`).
    InvalidPort {
        /// The whole URL.
        url: String,
        /// The port text.
        port: String,
    },
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlError::InvalidPort { url, port } => {
                write!(f, "Unable to parse port field in url {url}: {port}")
            }
        }
    }
}

impl Error for UrlError {}

impl From<UrlError> for std::io::Error {
    fn from(error: UrlError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
    }
}

/// `std::getline`: read up to `delimiter`, drop it, and leave the cursor after
/// it. At end of input the result is empty and the cursor stays at the end.
fn take_until(text: &str, cursor: &mut usize, delimiter: u8) -> String {
    let bytes = text.as_bytes();
    let start = *cursor;
    while *cursor < bytes.len() && bytes[*cursor] != delimiter {
        *cursor += 1;
    }
    let part = text[start..*cursor].to_string();
    if *cursor < bytes.len() {
        *cursor += 1;
    }
    part
}

/// `fc::path("/") / local_path`, then `generic_string()`.
///
/// Boost.Filesystem replaces the left side when the right side is absolute,
/// so `"http://h//x"` yields `/x`. A plain absolute path is the common case.
/// The C++ `WIN32` branch (which kept `file:///c:/...` as `c:/...`) is not
/// ported: this crate targets `x86_64-linux`.
fn join_absolute(local_path: &str) -> String {
    if local_path.starts_with('/') {
        local_path.to_string()
    } else {
        format!("/{local_path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_url() {
        let url = Url::parse("http://user:pass@example.com:8080/a/b?x=1").unwrap();
        assert_eq!(url.proto(), "http");
        assert_eq!(url.host(), Some("example.com"));
        assert_eq!(url.user(), Some("user"));
        assert_eq!(url.pass(), Some("pass"));
        assert_eq!(url.port(), Some(8080));
        assert_eq!(url.path(), Some("/a/b"));
        assert_eq!(url.query(), Some("x=1"));
        assert_eq!(url.to_string(), "http://user:pass@example.com:8080/a/b");
    }

    #[test]
    fn parses_without_port_or_path() {
        let url = Url::parse("http://example.com").unwrap();
        assert_eq!(url.host(), Some("example.com"));
        assert_eq!(url.port(), None);
        assert_eq!(url.path(), Some("/"));
        assert_eq!(url.to_string(), "http://example.com/");
    }

    #[test]
    fn file_url_keeps_absolute_path() {
        let url = Url::parse("file:///etc/rc.local").unwrap();
        assert_eq!(url.proto(), "file");
        assert_eq!(url.host(), Some(""));
        assert_eq!(url.path(), Some("/etc/rc.local"));
        assert_eq!(url.to_string(), "file:///etc/rc.local");
    }

    #[test]
    fn user_without_password() {
        let url = Url::parse("http://alice@example.com/").unwrap();
        assert_eq!(url.user(), Some("alice"));
        assert_eq!(url.pass(), None);
        assert_eq!(url.to_string(), "http://alice@example.com/");
    }

    #[test]
    fn password_stops_at_second_colon() {
        let url = Url::parse("http://u:p:q@example.com/").unwrap();
        assert_eq!(url.user(), Some("u"));
        assert_eq!(url.pass(), Some("p"));
        assert_eq!(url.to_string(), "http://u:p@example.com/");
    }

    #[test]
    fn at_sign_in_path_starts_user_info() {
        // This is the C++ behavior: it searches the whole input for '@'.
        let url = Url::parse("http://example.com/a@b").unwrap();
        assert_eq!(url.user(), Some("example.com/a"));
        assert_eq!(url.host(), Some("b"));
        assert_eq!(url.path(), Some("/"));
    }

    #[test]
    fn port_is_truncated_to_u16() {
        assert_eq!(Url::parse("http://h:65535/").unwrap().port(), Some(65535));
        // static_cast<uint16_t>(65536) == 0 in the C++.
        assert_eq!(Url::parse("http://h:65536/").unwrap().port(), Some(0));
        assert_eq!(Url::parse("http://h:65537/").unwrap().port(), Some(1));
    }

    #[test]
    fn bad_port_is_an_error() {
        let error = Url::parse("http://h:http/").unwrap_err();
        assert_eq!(
            error,
            UrlError::InvalidPort {
                url: "http://h:http/".to_string(),
                port: "http".to_string(),
            }
        );
        assert!(Url::parse("http://h:-1/").is_err());
    }

    #[test]
    fn empty_url_prints_scheme_separator() {
        let url = Url::new();
        assert_eq!(url.proto(), "");
        assert_eq!(url.host(), None);
        assert_eq!(url.path(), None);
        // operator string() always wrote "://".
        assert_eq!(url.to_string(), "://");
    }

    #[test]
    fn path_keeps_double_slash() {
        let url = Url::parse("http://h//x").unwrap();
        assert_eq!(url.host(), Some("h"));
        assert_eq!(url.path(), Some("/x"));
    }

    #[test]
    fn round_trips_through_display() {
        for text in [
            "http://example.com/",
            "http://example.com:80/a",
            "https://u:p@example.com:443/x/y",
            "tcp://127.0.0.1:8080/",
        ] {
            let url = Url::parse(text).unwrap();
            assert_eq!(url.to_string(), text);
        }
    }
}
