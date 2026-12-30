//! Port of `libraries/fc/src/network/http/websocket.cpp` and
//! `libraries/fc/include/fc/network/http/websocket.hpp`.
//!
//! The C++ implements WebSocket with [websocketpp] over Boost.Asio: a client
//! and a server, optional TLS, optional `permessage-deflate`, and an HTTP
//! fallback handler on the server port. This port implements the RFC 6455
//! protocol with `std` only and runs it synchronously over
//! [`std::net::TcpStream`], like the other socket ports in this crate.
//!
//! # API mapping
//!
//! | C++ | Rattle |
//! |---|---|
//! | `websocket_client::connect(uri)` | [`WebSocket::connect`] |
//! | `websocket_client::append_header` | [`WebSocket::connect_with_headers`] |
//! | `websocket_connection::send_message` | [`WebSocket::send_text`] |
//! | `websocket_connection::on_message` | [`WebSocket::recv`] / [`WebSocket::recv_auto`] |
//! | `websocket_connection::close(code, reason)` | [`WebSocket::send_close`] |
//! | `websocket_server` + `start_accept` | `TcpListener` + [`WebSocket::accept`] |
//! | `websocket_connection::get_request_header` | [`WebSocket::get_request_header`] |
//! | `forward_header_key` / `get_remote_endpoint_string` | [`WebSocket::forwarded_remote_endpoint_string`] |
//! | `closed` signal | the `Close` message from [`WebSocket::recv`] |
//!
//! # Deviations from the C++
//!
//! * **TLS through OpenSSL.** `wss://` and the TLS server use
//!   [`crate::tls`], which binds OpenSSL with `extern "C"` (the C++ used
//!   Boost.Asio over OpenSSL). `ws://` needs no TLS.
//! * **No `permessage-deflate`.** The C++ enabled it when built with zlib; this
//!   port never negotiates an extension and rejects non-zero RSV bits.
//! * **No proxy support.** websocketpp can route through `http_proxy`; this
//!   port connects directly to the URI's host.
//! * **No asynchronous callbacks.** The C++ connection fires `on_message` and
//!   `closed` on fc's cooperative scheduler. [`WebSocket::recv`] returns one
//!   typed message at a time, so callers run their own loop, typically on a
//!   thread.
//! * **Plain HTTP is handled by the server helper.** The C++ server dispatched
//!   non-Upgrade requests to `on_http_handler`. [`accept_or_http`] and
//!   [`accept_tls_or_http`] distinguish the request first and return
//!   [`ServerHandshake::Http`]; [`WebSocket::accept`] alone still answers
//!   non-Upgrade requests with `400 Bad Request`.
//! * **No session data or signals.** `boost::any _session_data` and
//!   `fc::signal<void()> closed` have no std counterpart; the handshake
//!   request is kept in [`WebSocket::request`] instead.
//! * The client nonce comes from time, process id and a stack address because
//!   `std` has no OS random-number API. RFC 6455 only needs it to be unique
//!   per connection, not secret.
//!
//! [websocketpp]: https://github.com/zaphoyd/websocketpp

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};

use crate::tls::{TlsAcceptor, TlsConnector};
use crate::transport::Stream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fc_crypto::base64;
use platform_crypto::sha1::Sha1;

use crate::http::{Header, Headers};
use crate::url::Url;

/// The GUID that RFC 6455 appends to `Sec-WebSocket-Key` before hashing.
pub const WEBSOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The only protocol version this port speaks.
pub const WEBSOCKET_VERSION: &str = "13";

/// The default port of a `ws://` URI.
pub const DEFAULT_PORT: u16 = 80;

/// The default port of a `wss://` URI.
pub const DEFAULT_TLS_PORT: u16 = 443;

/// The largest message (and frame) accepted by default, matching the 32 MiB
/// default `max_message_size` of websocketpp.
pub const DEFAULT_MAX_MESSAGE_SIZE: usize = 32 * 1024 * 1024;

/// A control frame's payload cannot exceed this many bytes.
pub const MAX_CONTROL_PAYLOAD: usize = 125;

/// The largest handshake head accepted, to bound the unbounded reads.
pub const MAX_HANDSHAKE_SIZE: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Nonce and mask generation
// ---------------------------------------------------------------------------

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn entropy_seed() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let local = 0u8;
    (now.as_nanos() as u64)
        ^ ((now.subsec_nanos() as u64) << 32)
        ^ ((std::process::id() as u64) << 16)
        ^ (&local as *const u8 as usize as u64)
}

/// A fresh 16-byte nonce, base64-encoded, for `Sec-WebSocket-Key`.
///
/// `std` has no OS random-number API, so this mixes the clock, the process id
/// and a stack address. The key only has to be unique, not unpredictable.
pub fn generate_key() -> String {
    let mut state = entropy_seed();
    let mut nonce = [0u8; 16];
    let mut offset = 0;
    while offset < nonce.len() {
        let word = splitmix64(&mut state).to_le_bytes();
        let take = usize::min(8, nonce.len() - offset);
        nonce[offset..offset + take].copy_from_slice(&word[..take]);
        offset += take;
    }
    base64::encode(&nonce)
}

/// A masking key for one client frame.
fn generate_mask() -> [u8; 4] {
    let mut state = entropy_seed() ^ 0xa5a5_5a5a_0123_4567;
    (splitmix64(&mut state) as u32).to_le_bytes()
}

/// `Sec-WebSocket-Accept`: base64(SHA-1(key + [`WEBSOCKET_GUID`])).
pub fn accept_key(key: &str) -> String {
    let mut input = String::with_capacity(key.len() + WEBSOCKET_GUID.len());
    input.push_str(key);
    input.push_str(WEBSOCKET_GUID);
    base64::encode(&Sha1::digest(input.as_bytes()))
}

// ---------------------------------------------------------------------------
// Handshake
// ---------------------------------------------------------------------------

/// A failed WebSocket handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    /// The HTTP head was not well formed.
    Malformed(String),
    /// The request method was not `GET`.
    MethodNotGet(String),
    /// No `Upgrade: websocket` header.
    MissingUpgrade,
    /// No `Connection: Upgrade` header.
    MissingConnectionUpgrade,
    /// The `Sec-WebSocket-Version` was missing or not `13`.
    UnsupportedVersion(String),
    /// No `Sec-WebSocket-Key` header.
    MissingKey,
    /// The key was not base64 of 16 bytes.
    InvalidKey,
    /// The response status was not `101`.
    BadStatus(u16),
    /// No `Sec-WebSocket-Accept` header.
    MissingAccept,
    /// `Sec-WebSocket-Accept` did not match the request key.
    AcceptMismatch { expected: String, got: String },
    /// The server chose a subprotocol the client did not offer.
    UnsupportedSubprotocol(String),
}

impl HandshakeError {
    /// The HTTP status a server should answer this error with.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::UnsupportedVersion(_) => 426,
            _ => 400,
        }
    }

    /// The reason phrase for [`HandshakeError::status_code`].
    pub fn reason_phrase(&self) -> &'static str {
        match self.status_code() {
            426 => "Upgrade Required",
            _ => "Bad Request",
        }
    }
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(detail) => write!(f, "malformed handshake: {detail}"),
            Self::MethodNotGet(method) => {
                write!(f, "WebSocket handshake must use GET, not {method}")
            }
            Self::MissingUpgrade => write!(f, "handshake has no `Upgrade: websocket` header"),
            Self::MissingConnectionUpgrade => {
                write!(f, "handshake has no `Connection: Upgrade` header")
            }
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported WebSocket version `{version}` (only 13)")
            }
            Self::MissingKey => write!(f, "handshake has no `Sec-WebSocket-Key` header"),
            Self::InvalidKey => {
                write!(f, "`Sec-WebSocket-Key` is not a base64-encoded 16-byte nonce")
            }
            Self::BadStatus(status) => {
                write!(f, "expected HTTP 101 Switching Protocols, got {status}")
            }
            Self::MissingAccept => write!(f, "handshake has no `Sec-WebSocket-Accept` header"),
            Self::AcceptMismatch { expected, got } => write!(
                f,
                "`Sec-WebSocket-Accept` mismatch: expected {expected}, got {got}"
            ),
            Self::UnsupportedSubprotocol(protocol) => {
                write!(f, "server selected unrequested subprotocol `{protocol}`")
            }
        }
    }
}

impl std::error::Error for HandshakeError {}

impl From<HandshakeError> for io::Error {
    fn from(error: HandshakeError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, error)
    }
}

fn header_value<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|header| header.key.eq_ignore_ascii_case(name))
        .map(|header| header.val.as_str())
}

fn header_has_token(headers: &Headers, name: &str, token: &str) -> bool {
    headers
        .iter()
        .filter(|header| header.key.eq_ignore_ascii_case(name))
        .any(|header| {
            header
                .val
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
}

fn parse_header_line(line: &str) -> Result<Header, HandshakeError> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return Err(HandshakeError::Malformed(
            "obsolete header line folding".to_string(),
        ));
    }
    let (key, value) = line.split_once(':').ok_or_else(|| {
        HandshakeError::Malformed(format!("header line without a colon: {line}"))
    })?;
    let key = key.trim();
    if key.is_empty() || key.bytes().any(|byte| byte == b' ' || byte == b'\t') {
        return Err(HandshakeError::Malformed(format!(
            "invalid header name `{key}`"
        )));
    }
    Ok(Header::new(key, value.trim()))
}

/// The HTTP Upgrade request of a WebSocket handshake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandshakeRequest {
    /// `GET`.
    pub method: String,
    /// The request target, such as `/chat`.
    pub target: String,
    /// `HTTP/1.1`.
    pub version: String,
    /// The request headers.
    pub headers: Headers,
}

impl HandshakeRequest {
    /// Build the client's Upgrade request.
    pub fn client(
        host: &str,
        target: &str,
        key: &str,
        subprotocols: &[&str],
        extra_headers: &Headers,
    ) -> Self {
        let mut headers = Headers::new();
        headers.push(Header::new("Host", host));
        headers.push(Header::new("Upgrade", "websocket"));
        headers.push(Header::new("Connection", "Upgrade"));
        headers.push(Header::new("Sec-WebSocket-Key", key));
        headers.push(Header::new("Sec-WebSocket-Version", WEBSOCKET_VERSION));
        if !subprotocols.is_empty() {
            headers.push(Header::new("Sec-WebSocket-Protocol", subprotocols.join(", ")));
        }
        headers.extend(extra_headers.iter().cloned());
        Self {
            method: "GET".to_string(),
            target: target.to_string(),
            version: "HTTP/1.1".to_string(),
            headers,
        }
    }

    /// Parse the request line and headers of an HTTP head.
    pub fn parse(head: &str) -> Result<Self, HandshakeError> {
        let mut lines = head.lines();
        let request_line = lines
            .next()
            .ok_or_else(|| HandshakeError::Malformed("empty request".to_string()))?;
        let mut parts = request_line.split_whitespace();
        let method = parts
            .next()
            .ok_or_else(|| HandshakeError::Malformed("request line has no method".to_string()))?;
        let target = parts
            .next()
            .ok_or_else(|| HandshakeError::Malformed("request line has no target".to_string()))?;
        let version = parts
            .next()
            .ok_or_else(|| HandshakeError::Malformed("request line has no version".to_string()))?;
        if parts.next().is_some() {
            return Err(HandshakeError::Malformed(format!(
                "request line has too many fields: {request_line}"
            )));
        }
        let mut request = Self {
            method: method.to_string(),
            target: target.to_string(),
            version: version.to_string(),
            headers: Headers::new(),
        };
        for line in lines {
            if line.is_empty() {
                break;
            }
            request.headers.push(parse_header_line(line)?);
        }
        Ok(request)
    }

    /// Serialize the head, terminated by an empty line.
    pub fn encode(&self) -> String {
        let mut text = format!("{} {} {}\r\n", self.method, self.target, self.version);
        for header in &self.headers {
            text.push_str(&header.key);
            text.push_str(": ");
            text.push_str(&header.val);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        text
    }

    /// The first value of a header, matched case-insensitively.
    pub fn get_header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    /// The `Sec-WebSocket-Protocol` values, split on commas.
    pub fn subprotocols(&self) -> Vec<String> {
        self.headers
            .iter()
            .filter(|header| header.key.eq_ignore_ascii_case("Sec-WebSocket-Protocol"))
            .flat_map(|header| header.val.split(','))
            .map(str::trim)
            .filter(|protocol| !protocol.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Check that this is a valid version-13 Upgrade request.
    pub fn validate(&self) -> Result<(), HandshakeError> {
        if self.method != "GET" {
            return Err(HandshakeError::MethodNotGet(self.method.clone()));
        }
        if self.version != "HTTP/1.1" {
            return Err(HandshakeError::Malformed(format!(
                "expected an HTTP/1.1 request, got `{} {} {}`",
                self.method, self.target, self.version
            )));
        }
        if self.get_header("Host").is_none() {
            return Err(HandshakeError::Malformed(
                "request has no `Host` header".to_string(),
            ));
        }
        if !header_has_token(&self.headers, "Upgrade", "websocket") {
            return Err(HandshakeError::MissingUpgrade);
        }
        if !header_has_token(&self.headers, "Connection", "upgrade") {
            return Err(HandshakeError::MissingConnectionUpgrade);
        }
        match self.get_header("Sec-WebSocket-Version") {
            Some(WEBSOCKET_VERSION) => {}
            Some(other) => return Err(HandshakeError::UnsupportedVersion(other.to_string())),
            None => return Err(HandshakeError::UnsupportedVersion("none".to_string())),
        }
        let key = self
            .get_header("Sec-WebSocket-Key")
            .ok_or(HandshakeError::MissingKey)?;
        let decoded = base64::decode(key);
        if decoded.len() != 16 || base64::encode(&decoded) != key {
            return Err(HandshakeError::InvalidKey);
        }
        Ok(())
    }
}

/// The HTTP response of a WebSocket handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeResponse {
    /// `HTTP/1.1`.
    pub version: String,
    /// `101` for an accepted upgrade.
    pub status: u16,
    /// The reason phrase.
    pub reason: String,
    /// The response headers.
    pub headers: Headers,
}

impl HandshakeResponse {
    /// The `101 Switching Protocols` answer for a request key.
    pub fn accept(key: &str, subprotocol: Option<&str>) -> Self {
        let mut headers = Headers::new();
        headers.push(Header::new("Upgrade", "websocket"));
        headers.push(Header::new("Connection", "Upgrade"));
        headers.push(Header::new("Sec-WebSocket-Accept", accept_key(key)));
        if let Some(protocol) = subprotocol {
            headers.push(Header::new("Sec-WebSocket-Protocol", protocol));
        }
        Self {
            version: "HTTP/1.1".to_string(),
            status: 101,
            reason: "Switching Protocols".to_string(),
            headers,
        }
    }

    /// Parse the status line and headers of an HTTP head.
    pub fn parse(head: &str) -> Result<Self, HandshakeError> {
        let mut lines = head.lines();
        let status_line = lines
            .next()
            .ok_or_else(|| HandshakeError::Malformed("empty response".to_string()))?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts
            .next()
            .ok_or_else(|| HandshakeError::Malformed("status line has no version".to_string()))?;
        let status = parts
            .next()
            .ok_or_else(|| HandshakeError::Malformed("status line has no status".to_string()))?;
        let reason = parts.next().unwrap_or("");
        let status = status
            .parse::<u16>()
            .map_err(|_| HandshakeError::Malformed(format!("invalid status `{status}`")))?;
        let mut response = Self {
            version: version.to_string(),
            status,
            reason: reason.to_string(),
            headers: Headers::new(),
        };
        for line in lines {
            if line.is_empty() {
                break;
            }
            response.headers.push(parse_header_line(line)?);
        }
        Ok(response)
    }

    /// Serialize the head, terminated by an empty line.
    pub fn encode(&self) -> String {
        let mut text = format!("{} {} {}\r\n", self.version, self.status, self.reason);
        for header in &self.headers {
            text.push_str(&header.key);
            text.push_str(": ");
            text.push_str(&header.val);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        text
    }

    /// The first value of a header, matched case-insensitively.
    pub fn get_header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    /// Check the upgrade reply against the key the client sent.
    ///
    /// Returns the selected subprotocol, if the server chose one.
    pub fn validate(
        &self,
        request_key: &str,
        requested_subprotocols: &[&str],
    ) -> Result<Option<String>, HandshakeError> {
        if self.status != 101 {
            return Err(HandshakeError::BadStatus(self.status));
        }
        if !header_has_token(&self.headers, "Upgrade", "websocket") {
            return Err(HandshakeError::MissingUpgrade);
        }
        if !header_has_token(&self.headers, "Connection", "upgrade") {
            return Err(HandshakeError::MissingConnectionUpgrade);
        }
        let accept = self
            .get_header("Sec-WebSocket-Accept")
            .ok_or(HandshakeError::MissingAccept)?;
        let expected = accept_key(request_key);
        if accept != expected {
            return Err(HandshakeError::AcceptMismatch {
                expected,
                got: accept.to_string(),
            });
        }
        match self.get_header("Sec-WebSocket-Protocol") {
            Some(protocol) => {
                if requested_subprotocols
                    .iter()
                    .any(|requested| requested.eq_ignore_ascii_case(protocol))
                {
                    Ok(Some(protocol.to_string()))
                } else {
                    Err(HandshakeError::UnsupportedSubprotocol(protocol.to_string()))
                }
            }
            None => Ok(None),
        }
    }
}

/// The HTTP error reply a server sends when a handshake is rejected.
pub fn rejection_response(error: &HandshakeError) -> String {
    let body = format!("{error}\n");
    let mut text = format!(
        "HTTP/1.1 {} {}\r\n",
        error.status_code(),
        error.reason_phrase()
    );
    text.push_str("Connection: close\r\n");
    if error.status_code() == 426 {
        text.push_str("Sec-WebSocket-Version: 13\r\n");
    }
    text.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    text.push_str("\r\n");
    text.push_str(&body);
    text
}

/// Read an HTTP head (request or response) up to the empty line.
///
/// Reads one byte at a time so that nothing past the head is consumed: the
/// first WebSocket frame may follow immediately.
/// What a server socket accepted: an upgraded WebSocket, or a plain HTTP
/// request that the server should answer (the C++ `on_http_handler` path).
pub enum ServerHandshake {
    /// A valid WebSocket upgrade completed.
    WebSocket(WebSocket),
    /// A plain HTTP request; no WebSocket handshake was performed.
    Http {
        /// The connected stream, for reading the request body and writing
        /// the HTTP reply.
        stream: Stream,
        /// The parsed request line and headers.
        request: HandshakeRequest,
    },
}

/// Accept either a WebSocket Upgrade or a plain HTTP request on `stream`.
///
/// The C++ websocket server dispatched non-Upgrade requests to
/// `on_http_handler`; this is the transport-side half of that fallback.
pub fn accept_or_http(
    stream: Stream,
    protocols: &[&str],
) -> io::Result<ServerHandshake> {
    let mut stream = stream;
    let head = read_http_head(&mut stream)?;
    let request = match HandshakeRequest::parse(&head) {
        Ok(request) => request,
        Err(error) => {
            let _ = stream.write_all(rejection_response(&error).as_bytes());
            let _ = stream.flush();
            return Err(error.into());
        }
    };
    if !header_has_token(&request.headers, "Upgrade", "websocket") {
        return Ok(ServerHandshake::Http { stream, request });
    }
    let mut socket = WebSocket::from_stream(stream, Role::Server)?;
    match socket.complete_server_handshake(request, protocols) {
        Ok(()) => Ok(ServerHandshake::WebSocket(socket)),
        Err(error) => {
            socket.close_sent = true;
            socket.close_received = true;
            Err(error)
        }
    }
}

/// [`accept_or_http`] after a TLS handshake with `acceptor`.
pub fn accept_tls_or_http(
    stream: TcpStream,
    acceptor: &TlsAcceptor,
    protocols: &[&str],
) -> io::Result<ServerHandshake> {
    let tls = acceptor.accept(stream)?;
    accept_or_http(Stream::Tls(tls), protocols)
}

fn read_http_head<R: Read>(stream: &mut R) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    while bytes.len() < MAX_HANDSHAKE_SIZE {
        stream.read_exact(&mut byte)?;
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return String::from_utf8(bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "handshake head is not UTF-8")
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "handshake head is too large",
    ))
}

// ---------------------------------------------------------------------------
// Frame codec
// ---------------------------------------------------------------------------

/// The opcode of a WebSocket frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    /// `0x0`: the rest of a fragmented message.
    Continuation,
    /// `0x1`: a UTF-8 text message.
    Text,
    /// `0x2`: a binary message.
    Binary,
    /// `0x8`: the close handshake.
    Close,
    /// `0x9`: a ping.
    Ping,
    /// `0xA`: a pong.
    Pong,
}

impl Opcode {
    /// Decode the four-bit opcode, or `None` if it is reserved.
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x0 => Some(Self::Continuation),
            0x1 => Some(Self::Text),
            0x2 => Some(Self::Binary),
            0x8 => Some(Self::Close),
            0x9 => Some(Self::Ping),
            0xA => Some(Self::Pong),
            _ => None,
        }
    }

    /// The four-bit wire value.
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Continuation => 0x0,
            Self::Text => 0x1,
            Self::Binary => 0x2,
            Self::Close => 0x8,
            Self::Ping => 0x9,
            Self::Pong => 0xA,
        }
    }

    /// Whether this is a control opcode (close, ping or pong).
    pub fn is_control(self) -> bool {
        matches!(self, Self::Close | Self::Ping | Self::Pong)
    }
}

impl fmt::Display for Opcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Continuation => "continuation",
            Self::Text => "text",
            Self::Binary => "binary",
            Self::Close => "close",
            Self::Ping => "ping",
            Self::Pong => "pong",
        };
        f.write_str(name)
    }
}

/// A violation of the RFC 6455 framing rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// RSV1, RSV2 or RSV3 was set without a negotiated extension.
    ReservedBitsSet(u8),
    /// The opcode is reserved.
    UnknownOpcode(u8),
    /// A control frame had FIN clear.
    FragmentedControlFrame(Opcode),
    /// A control frame's payload exceeded 125 bytes.
    ControlFrameTooLong(usize),
    /// A length used more bytes than necessary.
    NonMinimalLength,
    /// A 64-bit length had its most significant bit set.
    LengthMsbSet,
    /// A frame announced more bytes than the configured limit.
    FrameTooLarge { announced: u64, limit: usize },
    /// A message grew past the configured limit.
    MessageTooLarge { limit: usize },
    /// A continuation frame arrived with no message in progress.
    UnexpectedContinuation,
    /// A new data frame arrived while a fragmented message was in progress.
    DataFrameDuringMessage(Opcode),
    /// A server sent a masked frame.
    MaskedServerFrame,
    /// A client sent an unmasked frame.
    UnmaskedClientFrame,
    /// A close payload had an invalid length.
    InvalidClosePayload(usize),
    /// A close frame carried a reserved or unassigned code.
    InvalidCloseCode(u16),
    /// A close reason was not UTF-8.
    InvalidCloseReason,
    /// A text message was not UTF-8.
    InvalidUtf8,
}

impl ProtocolError {
    /// The close code that RFC 6455 section 7.4 assigns to this failure.
    pub fn close_code(&self) -> u16 {
        match self {
            Self::InvalidUtf8 | Self::InvalidCloseReason => CloseFrame::INVALID_PAYLOAD,
            Self::MessageTooLarge { .. } | Self::FrameTooLarge { .. } => {
                CloseFrame::MESSAGE_TOO_BIG
            }
            _ => CloseFrame::PROTOCOL_ERROR,
        }
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedBitsSet(bits) => write!(f, "reserved frame bits set: {bits:#05b}"),
            Self::UnknownOpcode(opcode) => write!(f, "unknown opcode {opcode:#x}"),
            Self::FragmentedControlFrame(opcode) => {
                write!(f, "fragmented {opcode} control frame")
            }
            Self::ControlFrameTooLong(length) => {
                write!(f, "{length}-byte control frame (limit 125)")
            }
            Self::NonMinimalLength => write!(f, "payload length is not minimally encoded"),
            Self::LengthMsbSet => write!(f, "64-bit payload length has its top bit set"),
            Self::FrameTooLarge { announced, limit } => {
                write!(f, "frame of {announced} bytes exceeds the {limit}-byte limit")
            }
            Self::MessageTooLarge { limit } => {
                write!(f, "message exceeds the {limit}-byte limit")
            }
            Self::UnexpectedContinuation => {
                write!(f, "continuation frame without a message in progress")
            }
            Self::DataFrameDuringMessage(opcode) => {
                write!(f, "new {opcode} frame while a fragmented message is in progress")
            }
            Self::MaskedServerFrame => write!(f, "server frame is masked"),
            Self::UnmaskedClientFrame => write!(f, "client frame is not masked"),
            Self::InvalidClosePayload(length) => {
                write!(f, "invalid {length}-byte close payload")
            }
            Self::InvalidCloseCode(code) => write!(f, "invalid close code {code}"),
            Self::InvalidCloseReason => write!(f, "close reason is not UTF-8"),
            Self::InvalidUtf8 => write!(f, "text message is not UTF-8"),
        }
    }
}

impl std::error::Error for ProtocolError {}

std::thread_local! {
    static LAST_PROTOCOL_ERROR: std::cell::RefCell<Option<ProtocolError>> =
        std::cell::RefCell::new(None);
}

const PROTOCOL_ERROR_TEXT: &str = "websocket protocol error";

fn protocol_error(error: ProtocolError) -> io::Error {
    LAST_PROTOCOL_ERROR.with(|slot| *slot.borrow_mut() = Some(error));
    io::Error::new(io::ErrorKind::InvalidData, PROTOCOL_ERROR_TEXT)
}

/// The [`ProtocolError`] inside an [`io::Error`], if there is one.
pub fn as_protocol_error(error: &io::Error) -> Option<ProtocolError> {
    if error.to_string() != PROTOCOL_ERROR_TEXT {
        return None;
    }
    LAST_PROTOCOL_ERROR.with(|slot| slot.borrow().clone())
}

/// A close frame's status code and optional UTF-8 reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseFrame {
    /// The two-byte status code.
    pub code: u16,
    /// The UTF-8 reason after the code.
    pub reason: String,
}

impl CloseFrame {
    /// 1000: a normal closure.
    pub const NORMAL: u16 = 1000;
    /// 1001: the endpoint is going away.
    pub const GOING_AWAY: u16 = 1001;
    /// 1002: a protocol error.
    pub const PROTOCOL_ERROR: u16 = 1002;
    /// 1003: the endpoint cannot accept this data type.
    pub const UNSUPPORTED_DATA: u16 = 1003;
    /// 1007: a payload was not consistent with its type (such as bad UTF-8).
    pub const INVALID_PAYLOAD: u16 = 1007;
    /// 1008: a policy violation.
    pub const POLICY_VIOLATION: u16 = 1008;
    /// 1009: the message was too big.
    pub const MESSAGE_TOO_BIG: u16 = 1009;
    /// 1010: the client needed an extension the server did not offer.
    pub const MANDATORY_EXTENSION: u16 = 1010;
    /// 1011: the server hit an unexpected condition.
    pub const INTERNAL_ERROR: u16 = 1011;

    /// Build a close frame.
    pub fn new(code: u16, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    /// Check the code and the payload size (a control frame holds at most
    /// 125 bytes, two of which are the code).
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if !is_valid_close_code(self.code) {
            return Err(ProtocolError::InvalidCloseCode(self.code));
        }
        if self.reason.len() > MAX_CONTROL_PAYLOAD - 2 {
            return Err(ProtocolError::InvalidClosePayload(2 + self.reason.len()));
        }
        Ok(())
    }

    /// Encode the close payload: the big-endian code then the reason bytes.
    pub fn to_payload(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(2 + self.reason.len());
        payload.extend_from_slice(&self.code.to_be_bytes());
        payload.extend_from_slice(self.reason.as_bytes());
        payload
    }

    /// Parse a close frame payload.
    ///
    /// An empty payload means no code was sent, which is `Ok(None)`.
    pub fn parse(payload: &[u8]) -> Result<Option<Self>, ProtocolError> {
        match payload.len() {
            0 => Ok(None),
            1 => Err(ProtocolError::InvalidClosePayload(1)),
            _ => {
                let code = u16::from_be_bytes([payload[0], payload[1]]);
                if !is_valid_close_code(code) {
                    return Err(ProtocolError::InvalidCloseCode(code));
                }
                let reason = std::str::from_utf8(&payload[2..])
                    .map_err(|_| ProtocolError::InvalidCloseReason)?;
                Ok(Some(Self {
                    code,
                    reason: reason.to_string(),
                }))
            }
        }
    }
}

/// Whether a close code may appear on the wire.
///
/// 1000-1003, 1007-1014 and 3000-4999 are allowed. 1004-1006 and 1015 are
/// reserved (1005 and 1006 are for reporting, never for sending), and
/// 1016-2999 are reserved for the protocol.
pub fn is_valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

/// One WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// FIN: this is the last frame of its message.
    pub fin: bool,
    /// RSV1, reserved for extensions.
    pub rsv1: bool,
    /// RSV2, reserved for extensions.
    pub rsv2: bool,
    /// RSV3, reserved for extensions.
    pub rsv3: bool,
    /// The frame's opcode.
    pub opcode: Opcode,
    /// The masking key, when the frame is masked.
    pub mask: Option<[u8; 4]>,
    /// The unmasked payload.
    pub payload: Vec<u8>,
}

impl Frame {
    /// A final, unmasked frame.
    pub fn new(opcode: Opcode, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            fin: true,
            rsv1: false,
            rsv2: false,
            rsv3: false,
            opcode,
            mask: None,
            payload: payload.into(),
        }
    }

    /// A final text frame.
    pub fn text(payload: impl Into<Vec<u8>>) -> Self {
        Self::new(Opcode::Text, payload)
    }

    /// A final binary frame.
    pub fn binary(payload: impl Into<Vec<u8>>) -> Self {
        Self::new(Opcode::Binary, payload)
    }

    /// A final ping frame.
    pub fn ping(payload: impl Into<Vec<u8>>) -> Self {
        Self::new(Opcode::Ping, payload)
    }

    /// A final pong frame.
    pub fn pong(payload: impl Into<Vec<u8>>) -> Self {
        Self::new(Opcode::Pong, payload)
    }

    /// Set FIN.
    pub fn with_fin(mut self, fin: bool) -> Self {
        self.fin = fin;
        self
    }

    /// Set the reserved bits.
    pub fn with_rsv(mut self, rsv1: bool, rsv2: bool, rsv3: bool) -> Self {
        self.rsv1 = rsv1;
        self.rsv2 = rsv2;
        self.rsv3 = rsv3;
        self
    }

    /// Mask the frame with `mask`.
    pub fn with_mask(mut self, mask: [u8; 4]) -> Self {
        self.mask = Some(mask);
        self
    }

    /// Whether this frame's opcode is a control opcode.
    pub fn is_control(&self) -> bool {
        self.opcode.is_control()
    }

    /// Encode the frame, masking the payload if [`Frame::mask`] is set.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.payload.len() + 14);
        let mut first = self.opcode.to_u8();
        if self.fin {
            first |= 0x80;
        }
        if self.rsv1 {
            first |= 0x40;
        }
        if self.rsv2 {
            first |= 0x20;
        }
        if self.rsv3 {
            first |= 0x10;
        }
        out.push(first);

        let mask_bit = if self.mask.is_some() { 0x80 } else { 0 };
        let length = self.payload.len();
        if length <= 125 {
            out.push(mask_bit | length as u8);
        } else if length <= u16::MAX as usize {
            out.push(mask_bit | 126);
            out.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(length as u64).to_be_bytes());
        }

        if let Some(mask) = self.mask {
            out.extend_from_slice(&mask);
            for (index, &byte) in self.payload.iter().enumerate() {
                out.push(byte ^ mask[index % 4]);
            }
        } else {
            out.extend_from_slice(&self.payload);
        }
        out
    }

    /// Write the encoded frame.
    pub fn write_to<W: Write + ?Sized>(&self, writer: &mut W) -> io::Result<()> {
        writer.write_all(&self.encode())
    }

    /// Read one frame with [`DEFAULT_MAX_MESSAGE_SIZE`] as the payload limit.
    pub fn read_from<R: Read + ?Sized>(reader: &mut R) -> io::Result<Self> {
        Self::read_from_limited(reader, DEFAULT_MAX_MESSAGE_SIZE)
    }

    /// Read one frame, unmasking its payload and checking the framing rules.
    ///
    /// Whether a frame should be masked depends on the endpoint's role, so
    /// that check is left to the connection.
    pub fn read_from_limited<R: Read + ?Sized>(
        reader: &mut R,
        max_payload: usize,
    ) -> io::Result<Self> {
        let mut header = [0u8; 2];
        reader.read_exact(&mut header)?;

        let fin = header[0] & 0x80 != 0;
        let rsv1 = header[0] & 0x40 != 0;
        let rsv2 = header[0] & 0x20 != 0;
        let rsv3 = header[0] & 0x10 != 0;
        let rsv_bits = (header[0] >> 4) & 0x07;
        if rsv_bits != 0 {
            return Err(protocol_error(ProtocolError::ReservedBitsSet(rsv_bits)));
        }
        let raw_opcode = header[0] & 0x0f;
        let opcode = Opcode::from_u8(raw_opcode)
            .ok_or_else(|| protocol_error(ProtocolError::UnknownOpcode(raw_opcode)))?;

        let masked = header[1] & 0x80 != 0;
        let short_length = header[1] & 0x7f;
        let payload_length: u64 = match short_length {
            126 => {
                let mut extended = [0u8; 2];
                reader.read_exact(&mut extended)?;
                let length = u16::from_be_bytes(extended) as u64;
                if length < 126 {
                    return Err(protocol_error(ProtocolError::NonMinimalLength));
                }
                length
            }
            127 => {
                let mut extended = [0u8; 8];
                reader.read_exact(&mut extended)?;
                let length = u64::from_be_bytes(extended);
                if length & (1 << 63) != 0 {
                    return Err(protocol_error(ProtocolError::LengthMsbSet));
                }
                if length < 65536 {
                    return Err(protocol_error(ProtocolError::NonMinimalLength));
                }
                length
            }
            length => length as u64,
        };

        if opcode.is_control() {
            if !fin {
                return Err(protocol_error(ProtocolError::FragmentedControlFrame(
                    opcode,
                )));
            }
            if payload_length > MAX_CONTROL_PAYLOAD as u64 {
                return Err(protocol_error(ProtocolError::ControlFrameTooLong(
                    payload_length as usize,
                )));
            }
        }
        if payload_length > max_payload as u64 {
            return Err(protocol_error(ProtocolError::FrameTooLarge {
                announced: payload_length,
                limit: max_payload,
            }));
        }

        let mask = if masked {
            let mut key = [0u8; 4];
            reader.read_exact(&mut key)?;
            Some(key)
        } else {
            None
        };
        let mut payload = vec![0u8; payload_length as usize];
        reader.read_exact(&mut payload)?;
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }

        Ok(Self {
            fin,
            rsv1,
            rsv2,
            rsv3,
            opcode,
            mask,
            payload,
        })
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// A complete WebSocket message, as [`WebSocket::recv`] returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// A UTF-8 text message.
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
    /// A ping; answer it with [`WebSocket::send_pong`] or use
    /// [`WebSocket::recv_auto`].
    Ping(Vec<u8>),
    /// A pong.
    Pong(Vec<u8>),
    /// The peer's close frame (or the reply to ours), with its code and
    /// reason when one was sent.
    Close(Option<CloseFrame>),
}

impl Message {
    /// The text, when this is a text message.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The payload, when this is a binary message.
    pub fn as_binary(&self) -> Option<&[u8]> {
        match self {
            Self::Binary(data) => Some(data),
            _ => None,
        }
    }
}

/// Reassembles fragmented data frames into messages.
///
/// Control frames are handled by the connection and never reach this:
/// RFC 6455 lets them sit between the fragments of a message.
#[derive(Debug)]
struct MessageAssembler {
    opcode: Option<Opcode>,
    payload: Vec<u8>,
    max_message_size: usize,
}

impl MessageAssembler {
    fn new(max_message_size: usize) -> Self {
        Self {
            opcode: None,
            payload: Vec::new(),
            max_message_size,
        }
    }

    /// Feed one data frame; a complete message comes back as its opcode and
    /// payload.
    fn push(&mut self, frame: Frame) -> Result<Option<(Opcode, Vec<u8>)>, ProtocolError> {
        match frame.opcode {
            Opcode::Continuation => {
                let opcode = self
                    .opcode
                    .ok_or(ProtocolError::UnexpectedContinuation)?;
                self.payload.extend_from_slice(&frame.payload);
                if self.payload.len() > self.max_message_size {
                    return Err(ProtocolError::MessageTooLarge {
                        limit: self.max_message_size,
                    });
                }
                if frame.fin {
                    self.opcode = None;
                    Ok(Some((opcode, std::mem::take(&mut self.payload))))
                } else {
                    Ok(None)
                }
            }
            Opcode::Text | Opcode::Binary => {
                if self.opcode.is_some() {
                    return Err(ProtocolError::DataFrameDuringMessage(frame.opcode));
                }
                if frame.payload.len() > self.max_message_size {
                    return Err(ProtocolError::MessageTooLarge {
                        limit: self.max_message_size,
                    });
                }
                if frame.fin {
                    Ok(Some((frame.opcode, frame.payload)))
                } else {
                    self.opcode = Some(frame.opcode);
                    self.payload = frame.payload;
                    Ok(None)
                }
            }
            opcode => Err(ProtocolError::UnknownOpcode(opcode.to_u8())),
        }
    }
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/// Which end of the connection this is.
///
/// RFC 6455 requires clients to mask every frame and servers to mask none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The connecting side.
    Client,
    /// The accepting side.
    Server,
}

/// A synchronous WebSocket connection over a [`Stream`] (plain TCP or TLS).
///
/// The handshake is done by [`WebSocket::connect`] or [`WebSocket::accept`].
/// Dropping the connection sends a close frame (when none was sent yet) and
/// shuts the socket down.
#[derive(Debug)]
pub struct WebSocket {
    stream: Stream,
    role: Role,
    max_message_size: usize,
    assembler: MessageAssembler,
    close_sent: bool,
    close_received: bool,
    request: Option<HandshakeRequest>,
    response: Option<HandshakeResponse>,
}

impl WebSocket {
    /// Wrap a connected stream without doing a handshake.
    ///
    /// Prefer [`WebSocket::connect`] or [`WebSocket::accept`], which also
    /// perform the RFC 6455 Upgrade exchange.
    pub fn from_tcp(stream: TcpStream, role: Role) -> io::Result<Self> {
        Self::from_stream(Stream::tcp(stream), role)
    }

    /// Wrap a connected stream (plain or TLS) without a handshake.
    pub fn from_stream(stream: Stream, role: Role) -> io::Result<Self> {
        // The C++ server set TCP_NODELAY in its socket init handler.
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            role,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
            assembler: MessageAssembler::new(DEFAULT_MAX_MESSAGE_SIZE),
            close_sent: false,
            close_received: false,
            request: None,
            response: None,
        })
    }

    /// Connect to a `ws://` URI and perform the client handshake.
    pub fn connect(uri: &str, subprotocols: &[&str]) -> io::Result<Self> {
        Self::connect_with_headers(uri, subprotocols, &Headers::new())
    }

    /// Connect with extra handshake headers, as
    /// `websocket_client::append_header` allowed.
    pub fn connect_with_headers(
        uri: &str,
        subprotocols: &[&str],
        extra_headers: &Headers,
    ) -> io::Result<Self> {
        Self::connect_secure_with_headers(uri, subprotocols, extra_headers, "_default")
    }

    /// [`WebSocket::connect_with_headers`] with the CA file of
    /// `websocket_client(ca_filename)`; `"_default"` is the system store.
    pub fn connect_secure_with_headers(
        uri: &str,
        subprotocols: &[&str],
        extra_headers: &Headers,
        ca_filename: &str,
    ) -> io::Result<Self> {
        let url = Url::parse(uri).map_err(io::Error::from)?;
        let scheme = url.proto().to_ascii_lowercase();
        let tls = match scheme.as_str() {
            "ws" => false,
            "wss" => true,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unsupported WebSocket URI scheme `{other}`"),
                ))
            }
        };
        let host = url.host().filter(|host| !host.is_empty()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "WebSocket URI has no host")
        })?;
        let default_port = if tls { DEFAULT_TLS_PORT } else { DEFAULT_PORT };
        let port = url.port().unwrap_or(default_port);
        let mut target = url.path().unwrap_or("/").to_string();
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }
        let host_header = if port == default_port {
            host.to_string()
        } else {
            format!("{host}:{port}")
        };

        let tcp = TcpStream::connect((host, port))?;
        let stream = if tls {
            Stream::Tls(TlsConnector::new(ca_filename)?.connect(tcp, host)?)
        } else {
            Stream::tcp(tcp)
        };
        let mut socket = Self::from_stream(stream, Role::Client)?;
        match socket.client_handshake(&host_header, &target, subprotocols, extra_headers) {
            Ok(()) => Ok(socket),
            Err(error) => {
                // No WebSocket was established, so Drop only shuts down.
                socket.close_sent = true;
                socket.close_received = true;
                Err(error)
            }
        }
    }

    /// Perform the server handshake on an accepted stream, without a
    /// subprotocol.
    pub fn accept(stream: TcpStream) -> io::Result<Self> {
        Self::accept_with_protocols(stream, &[])
    }

    /// Perform the server handshake, choosing the first of `protocols` that
    /// the client offered.
    pub fn accept_with_protocols(stream: TcpStream, protocols: &[&str]) -> io::Result<Self> {
        Self::accept_stream(Stream::tcp(stream), protocols)
    }

    /// Run the TLS handshake with `acceptor` and then the WebSocket server
    /// handshake, `websocket_tls_server`'s accept path.
    pub fn accept_tls(stream: TcpStream, acceptor: &TlsAcceptor) -> io::Result<Self> {
        Self::accept_tls_with_protocols(stream, acceptor, &[])
    }

    /// [`WebSocket::accept_tls`] with subprotocol selection.
    pub fn accept_tls_with_protocols(
        stream: TcpStream,
        acceptor: &TlsAcceptor,
        protocols: &[&str],
    ) -> io::Result<Self> {
        let tls = acceptor.accept(stream)?;
        Self::accept_stream(Stream::Tls(tls), protocols)
    }

    /// Run the handshake from an already-parsed request on `self`.
    fn complete_server_handshake(
        &mut self,
        request: HandshakeRequest,
        protocols: &[&str],
    ) -> io::Result<()> {
        if let Err(error) = request.validate() {
            return self.reject_handshake(error);
        }
        let key = request
            .get_header("Sec-WebSocket-Key")
            .unwrap_or_default()
            .to_string();
        let offered = request.subprotocols();
        let selected = protocols
            .iter()
            .find(|wanted| {
                offered
                    .iter()
                    .any(|protocol| protocol.eq_ignore_ascii_case(wanted))
            })
            .map(|wanted| (*wanted).to_string());
        let response = HandshakeResponse::accept(&key, selected.as_deref());
        self.stream.write_all(response.encode().as_bytes())?;
        self.stream.flush()?;
        self.request = Some(request);
        self.response = Some(response);
        Ok(())
    }

    fn accept_stream(stream: Stream, protocols: &[&str]) -> io::Result<Self> {
        let mut socket = Self::from_stream(stream, Role::Server)?;
        match socket.server_handshake(protocols) {
            Ok(()) => Ok(socket),
            Err(error) => {
                // No WebSocket was established, so Drop must not send a
                // close frame after the HTTP rejection.
                socket.close_sent = true;
                socket.close_received = true;
                Err(error)
            }
        }
    }

    fn client_handshake(
        &mut self,
        host: &str,
        target: &str,
        subprotocols: &[&str],
        extra_headers: &Headers,
    ) -> io::Result<()> {
        let key = generate_key();
        let request = HandshakeRequest::client(host, target, &key, subprotocols, extra_headers);
        self.stream.write_all(request.encode().as_bytes())?;
        self.stream.flush()?;

        let head = read_http_head(&mut self.stream)?;
        let response = HandshakeResponse::parse(&head).map_err(io::Error::from)?;
        response
            .validate(&key, subprotocols)
            .map_err(io::Error::from)?;
        self.request = Some(request);
        self.response = Some(response);
        Ok(())
    }

    fn server_handshake(&mut self, protocols: &[&str]) -> io::Result<()> {
        let head = read_http_head(&mut self.stream)?;
        let request = match HandshakeRequest::parse(&head) {
            Ok(request) => request,
            Err(error) => return self.reject_handshake(error),
        };
        self.complete_server_handshake(request, protocols)
    }

    fn reject_handshake<T>(&mut self, error: HandshakeError) -> io::Result<T> {
        let response = rejection_response(&error);
        let _ = self.stream.write_all(response.as_bytes());
        let _ = self.stream.flush();
        Err(error.into())
    }

    /// The underlying stream.
    pub fn stream(&self) -> &Stream {
        &self.stream
    }

    /// The underlying stream, mutably.
    pub fn stream_mut(&mut self) -> &mut Stream {
        &mut self.stream
    }

    /// The plain TCP stream, when the connection is not TLS.
    pub fn tcp_stream(&self) -> Option<&TcpStream> {
        self.stream.as_tcp()
    }

    /// Which end of the connection this is.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The handshake request, once the handshake has run.
    pub fn request(&self) -> Option<&HandshakeRequest> {
        self.request.as_ref()
    }

    /// The handshake response, once the handshake has run.
    pub fn response(&self) -> Option<&HandshakeResponse> {
        self.response.as_ref()
    }

    /// A header of the handshake request, as `get_request_header` did.
    pub fn get_request_header(&self, name: &str) -> Option<&str> {
        self.request.as_ref()?.get_header(name)
    }

    /// The subprotocol the handshake settled on, if any.
    pub fn subprotocol(&self) -> Option<&str> {
        self.response.as_ref()?.get_header("Sec-WebSocket-Protocol")
    }

    /// The peer address as text.
    pub fn remote_endpoint_string(&self) -> io::Result<String> {
        Ok(self.stream.peer_addr()?.to_string())
    }

    /// The value of `forward_header_key` from the handshake request when it
    /// is present and non-empty, and the peer address otherwise.
    ///
    /// This is what `possibly_proxied_websocket_connection` did with its
    /// `X-Forwarded-For`-style header.
    pub fn forwarded_remote_endpoint_string(
        &self,
        forward_header_key: &str,
    ) -> io::Result<String> {
        if let Some(value) = self.get_request_header(forward_header_key) {
            if !value.is_empty() {
                return Ok(value.to_string());
            }
        }
        self.remote_endpoint_string()
    }

    /// Set the read timeout of the underlying stream.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    /// Set the write timeout of the underlying stream.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_write_timeout(timeout)
    }

    /// The current read timeout.
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.stream.read_timeout()
    }

    /// The current write timeout.
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        self.stream.write_timeout()
    }

    /// The largest message accepted, 32 MiB by default.
    pub fn max_message_size(&self) -> usize {
        self.max_message_size
    }

    /// Change the largest message accepted.
    pub fn set_max_message_size(&mut self, limit: usize) {
        self.max_message_size = limit;
        self.assembler.max_message_size = limit;
    }

    /// Whether our close frame has been sent.
    pub fn is_close_sent(&self) -> bool {
        self.close_sent
    }

    /// Whether the peer's close frame has been received.
    pub fn is_close_received(&self) -> bool {
        self.close_received
    }

    /// Whether both sides have sent a close frame.
    pub fn is_closed(&self) -> bool {
        self.close_sent && self.close_received
    }

    fn ensure_open(&self) -> io::Result<()> {
        if self.close_sent {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "WebSocket is closed",
            ))
        } else {
            Ok(())
        }
    }

    fn send_frame(&mut self, mut frame: Frame) -> io::Result<()> {
        if self.role == Role::Client {
            frame.mask = Some(generate_mask());
        }
        frame.write_to(&mut self.stream)?;
        self.stream.flush()
    }

    /// Send a text message.
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.ensure_open()?;
        self.send_frame(Frame::text(text.as_bytes().to_vec()))
    }

    /// Send a binary message.
    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.ensure_open()?;
        self.send_frame(Frame::binary(data.to_vec()))
    }

    /// Send a ping. The payload is limited to 125 bytes.
    pub fn send_ping(&mut self, data: &[u8]) -> io::Result<()> {
        self.ensure_open()?;
        if data.len() > MAX_CONTROL_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ping payload exceeds 125 bytes",
            ));
        }
        self.send_frame(Frame::ping(data.to_vec()))
    }

    /// Send a pong. The payload is limited to 125 bytes.
    pub fn send_pong(&mut self, data: &[u8]) -> io::Result<()> {
        self.ensure_open()?;
        if data.len() > MAX_CONTROL_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pong payload exceeds 125 bytes",
            ));
        }
        self.send_frame(Frame::pong(data.to_vec()))
    }

    /// Send a close frame. `None` sends an empty close payload.
    ///
    /// A second call is a no-op, since only one close frame may be sent.
    pub fn send_close(&mut self, code: Option<u16>, reason: &str) -> io::Result<()> {
        if self.close_sent {
            return Ok(());
        }
        let close = match code {
            Some(code) => {
                let close = CloseFrame::new(code, reason);
                close
                    .validate()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                Some(close)
            }
            None => {
                if !reason.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a close reason needs a close code",
                    ));
                }
                None
            }
        };
        self.send_close_raw(close.as_ref())
    }

    fn send_close_raw(&mut self, close: Option<&CloseFrame>) -> io::Result<()> {
        let payload = close.map(CloseFrame::to_payload).unwrap_or_default();
        self.send_frame(Frame::new(Opcode::Close, payload))?;
        self.close_sent = true;
        Ok(())
    }

    fn fail_protocol(&mut self, error: ProtocolError) -> io::Error {
        if !self.close_sent {
            let mut reason = error.to_string();
            if reason.len() > MAX_CONTROL_PAYLOAD - 2 {
                reason.truncate(MAX_CONTROL_PAYLOAD - 2);
            }
            let _ = self.send_close(Some(error.close_code()), &reason);
        }
        protocol_error(error)
    }

    fn check_mask(&mut self, frame: &Frame) -> io::Result<()> {
        match (self.role, frame.mask.is_some()) {
            (Role::Server, false) => Err(self.fail_protocol(ProtocolError::UnmaskedClientFrame)),
            (Role::Client, true) => Err(self.fail_protocol(ProtocolError::MaskedServerFrame)),
            _ => Ok(()),
        }
    }

    fn finish_message(&mut self, opcode: Opcode, payload: Vec<u8>) -> io::Result<Message> {
        match opcode {
            Opcode::Text => match String::from_utf8(payload) {
                Ok(text) => Ok(Message::Text(text)),
                Err(_) => Err(self.fail_protocol(ProtocolError::InvalidUtf8)),
            },
            Opcode::Binary => Ok(Message::Binary(payload)),
            other => Err(self.fail_protocol(ProtocolError::UnknownOpcode(other.to_u8()))),
        }
    }

    /// Receive one message.
    ///
    /// Data frames are assembled across fragments, and control frames may
    /// arrive between them. A close frame is answered with a close frame
    /// (unless one was already sent) and returned as [`Message::Close`].
    pub fn recv(&mut self) -> io::Result<Message> {
        if self.close_received {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "WebSocket is closed",
            ));
        }
        loop {
            let frame = match Frame::read_from_limited(&mut self.stream, self.max_message_size) {
                Ok(frame) => frame,
                Err(error) => {
                    if let Some(protocol) = as_protocol_error(&error) {
                        return Err(self.fail_protocol(protocol));
                    }
                    return Err(error);
                }
            };
            self.check_mask(&frame)?;
            match frame.opcode {
                Opcode::Continuation | Opcode::Text | Opcode::Binary => {
                    match self.assembler.push(frame) {
                        Ok(Some((opcode, payload))) => {
                            return self.finish_message(opcode, payload);
                        }
                        Ok(None) => {}
                        Err(error) => return Err(self.fail_protocol(error)),
                    }
                }
                Opcode::Ping => return Ok(Message::Ping(frame.payload)),
                Opcode::Pong => return Ok(Message::Pong(frame.payload)),
                Opcode::Close => {
                    let close = match CloseFrame::parse(&frame.payload) {
                        Ok(close) => close,
                        Err(error) => return Err(self.fail_protocol(error)),
                    };
                    self.close_received = true;
                    if !self.close_sent {
                        let _ = self.send_close_raw(close.as_ref());
                    }
                    return Ok(Message::Close(close));
                }
            }
        }
    }

    /// Receive the next data or close message, answering pings and ignoring
    /// pongs, as websocketpp's default handlers did.
    pub fn recv_auto(&mut self) -> io::Result<Message> {
        loop {
            match self.recv()? {
                Message::Ping(payload) => self.send_pong(&payload)?,
                Message::Pong(_) => {}
                message => return Ok(message),
            }
        }
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        if !self.close_sent {
            let _ = self.send_close(Some(CloseFrame::NORMAL), "");
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::TcpListener;
    use std::thread;

    /// Join lines with CRLF and end with the empty line.
    fn head(lines: &[&str]) -> String {
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        text
    }

    const RFC_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
    const RFC_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

    fn decode(bytes: &[u8]) -> io::Result<Frame> {
        Frame::read_from_limited(&mut Cursor::new(bytes.to_vec()), DEFAULT_MAX_MESSAGE_SIZE)
    }

    fn pair() -> (WebSocket, WebSocket) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            WebSocket::accept(stream).unwrap()
        });
        let client = WebSocket::connect(&format!("ws://{address}/"), &[]).unwrap();
        let server = server.join().unwrap();
        (client, server)
    }

    // -- handshake ---------------------------------------------------------

    #[test]
    fn accept_key_matches_rfc6455_example() {
        // RFC 6455 section 1.3.
        assert_eq!(accept_key(RFC_KEY), RFC_ACCEPT);
    }

    #[test]
    fn generated_keys_are_base64_of_16_bytes() {
        let key = generate_key();
        assert_eq!(key.len(), 24);
        assert!(key.ends_with("=="));
        assert_eq!(base64::decode(&key).len(), 16);
        // An accept key is 28 base64 characters, padded once.
        let accept = accept_key(&key);
        assert_eq!(accept.len(), 28);
        assert!(accept.ends_with('='));
        assert_eq!(base64::decode(&accept).len(), 20);
    }

    #[test]
    fn parses_and_validates_an_upgrade_request() {
        let text = head(&[
            "GET /chat HTTP/1.1",
            "Host: server.example.com",
            "Upgrade: websocket",
            "Connection: keep-alive, Upgrade",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Origin: http://example.com",
            "Sec-WebSocket-Protocol: chat, superchat",
            "Sec-WebSocket-Version: 13",
        ]);
        let request = HandshakeRequest::parse(&text).unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/chat");
        assert_eq!(request.version, "HTTP/1.1");
        // Header names are case-insensitive.
        assert_eq!(
            request.get_header("sec-websocket-key"),
            Some("dGhlIHNhbXBsZSBub25jZQ==")
        );
        assert_eq!(
            request.subprotocols(),
            vec!["chat".to_string(), "superchat".to_string()]
        );
        request.validate().unwrap();
        // Parsing the encoded form gives the same request.
        assert_eq!(HandshakeRequest::parse(&request.encode()).unwrap(), request);
    }

    #[test]
    fn rejects_bad_handshake_requests() {
        let valid = head(&[
            "GET / HTTP/1.1",
            "Host: h",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Version: 13",
        ]);
        HandshakeRequest::parse(&valid).unwrap().validate().unwrap();

        let mut request = HandshakeRequest::parse(&valid).unwrap();
        request.method = "POST".to_string();
        assert_eq!(
            request.validate(),
            Err(HandshakeError::MethodNotGet("POST".to_string()))
        );

        let text = head(&[
            "GET / HTTP/1.1",
            "Host: h",
            "Connection: Upgrade",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Version: 13",
        ]);
        assert_eq!(
            HandshakeRequest::parse(&text).unwrap().validate(),
            Err(HandshakeError::MissingUpgrade)
        );

        let text = head(&[
            "GET / HTTP/1.1",
            "Host: h",
            "Upgrade: websocket",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Version: 13",
        ]);
        assert_eq!(
            HandshakeRequest::parse(&text).unwrap().validate(),
            Err(HandshakeError::MissingConnectionUpgrade)
        );

        let text = head(&[
            "GET / HTTP/1.1",
            "Host: h",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Version: 8",
        ]);
        assert_eq!(
            HandshakeRequest::parse(&text).unwrap().validate(),
            Err(HandshakeError::UnsupportedVersion("8".to_string()))
        );

        let text = head(&[
            "GET / HTTP/1.1",
            "Host: h",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Version: 13",
        ]);
        assert_eq!(
            HandshakeRequest::parse(&text).unwrap().validate(),
            Err(HandshakeError::MissingKey)
        );

        for bad_key in ["", "not base64", "AAAAAAAAAAAAAAAAAAAA"] {
            let text = head(&[
                "GET / HTTP/1.1",
                "Host: h",
                "Upgrade: websocket",
                "Connection: Upgrade",
                "Sec-WebSocket-Version: 13",
                &format!("Sec-WebSocket-Key: {bad_key}"),
            ]);
            assert_eq!(
                HandshakeRequest::parse(&text).unwrap().validate(),
                Err(HandshakeError::InvalidKey),
                "key {bad_key:?}"
            );
        }

        assert!(HandshakeRequest::parse("GET / HTTP/1.1\r\nno colon\r\n\r\n").is_err());
        assert!(HandshakeRequest::parse("GET / HTTP/1.1\r\n folded: x\r\n\r\n").is_err());
        assert!(HandshakeRequest::parse("").is_err());
    }

    #[test]
    fn parses_and_validates_an_upgrade_response() {
        let text = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        ]);
        let response = HandshakeResponse::parse(&text).unwrap();
        assert_eq!(response.status, 101);
        assert_eq!(response.reason, "Switching Protocols");
        assert_eq!(response.validate(RFC_KEY, &[]).unwrap(), None);
        assert_eq!(
            response.validate(RFC_KEY, &["chat"]).unwrap(),
            None,
            "no subprotocol header is not an error"
        );
        assert_eq!(
            HandshakeResponse::parse(&HandshakeResponse::accept(RFC_KEY, Some("chat")).encode())
                .unwrap()
                .validate(RFC_KEY, &["chat", "other"])
                .unwrap(),
            Some("chat".to_string())
        );
    }

    #[test]
    fn rejects_bad_handshake_responses() {
        let good = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        ]);

        let mut response = HandshakeResponse::parse(&good).unwrap();
        response.status = 200;
        assert_eq!(
            response.validate(RFC_KEY, &[]),
            Err(HandshakeError::BadStatus(200))
        );

        let text = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Connection: Upgrade",
            "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        ]);
        assert_eq!(
            HandshakeResponse::parse(&text).unwrap().validate(RFC_KEY, &[]),
            Err(HandshakeError::MissingUpgrade)
        );

        let text = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
        ]);
        assert_eq!(
            HandshakeResponse::parse(&text).unwrap().validate(RFC_KEY, &[]),
            Err(HandshakeError::MissingAccept)
        );

        let text = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ]);
        assert!(matches!(
            HandshakeResponse::parse(&text).unwrap().validate(RFC_KEY, &[]),
            Err(HandshakeError::AcceptMismatch { .. })
        ));

        let text = head(&[
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
            "Sec-WebSocket-Protocol: unrequested",
        ]);
        assert_eq!(
            HandshakeResponse::parse(&text).unwrap().validate(RFC_KEY, &["chat"]),
            Err(HandshakeError::UnsupportedSubprotocol(
                "unrequested".to_string()
            ))
        );
    }

    #[test]
    fn rejection_response_reports_the_error() {
        let text = rejection_response(&HandshakeError::UnsupportedVersion("8".to_string()));
        assert!(text.starts_with("HTTP/1.1 426 Upgrade Required\r\n"), "{text}");
        assert!(text.contains("Sec-WebSocket-Version: 13\r\n"), "{text}");

        let text = rejection_response(&HandshakeError::MissingUpgrade);
        assert!(text.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{text}");
    }

    // -- frame codec -------------------------------------------------------

    #[test]
    fn frame_round_trip_all_opcodes_and_lengths() {
        let opcodes = [
            Opcode::Continuation,
            Opcode::Text,
            Opcode::Binary,
            Opcode::Close,
            Opcode::Ping,
            Opcode::Pong,
        ];
        for opcode in opcodes {
            let lengths: &[usize] = if opcode.is_control() {
                &[0, 1, 125]
            } else {
                &[0, 1, 125, 126, 127, 65535, 65536]
            };
            for &length in lengths {
                for mask in [None, Some([0x37, 0xfa, 0x21, 0x3d])] {
                    let payload: Vec<u8> =
                        (0..length).map(|index| (index % 251) as u8).collect();
                    let frame = Frame {
                        fin: true,
                        rsv1: false,
                        rsv2: false,
                        rsv3: false,
                        opcode,
                        mask,
                        payload: payload.clone(),
                    };
                    let encoded = frame.encode();
                    let decoded = decode(&encoded).unwrap();
                    assert_eq!(decoded, frame, "opcode {opcode:?}, length {length}");
                }
            }
        }
        // A non-final frame keeps FIN clear.
        let frame = Frame::text(b"part".to_vec()).with_fin(false);
        assert_eq!(decode(&frame.encode()).unwrap(), frame);
    }

    #[test]
    fn frame_length_boundaries() {
        assert_eq!(Frame::text(vec![0u8; 125]).encode()[1], 125);
        assert_eq!(&Frame::text(vec![0u8; 126]).encode()[..4], &[0x81, 126, 0, 126]);
        assert_eq!(
            &Frame::text(vec![0u8; 65535]).encode()[..4],
            &[0x81, 126, 0xff, 0xff]
        );
        assert_eq!(
            &Frame::text(vec![0u8; 65536]).encode()[..10],
            &[0x81, 127, 0, 0, 0, 0, 0, 1, 0, 0]
        );
    }

    #[test]
    fn rfc6455_section_5_7_examples() {
        let mask = [0x37, 0xfa, 0x21, 0x3d];

        // A single-frame unmasked text message.
        assert_eq!(
            Frame::text(b"Hello".to_vec()).encode(),
            b"\x81\x05Hello".to_vec()
        );
        // A single-frame masked text message.
        assert_eq!(
            Frame::text(b"Hello".to_vec()).with_mask(mask).encode(),
            b"\x81\x85\x37\xfa\x21\x3d\x7f\x9f\x4d\x51\x58".to_vec()
        );
        // Fragmented unmasked text: "Hel" then "lo".
        assert_eq!(
            Frame::text(b"Hel".to_vec()).with_fin(false).encode(),
            b"\x01\x03Hel".to_vec()
        );
        assert_eq!(
            Frame::new(Opcode::Continuation, b"lo".to_vec()).encode(),
            b"\x80\x02lo".to_vec()
        );
        // An unmasked ping and a masked pong.
        assert_eq!(Frame::ping(b"Hello".to_vec()).encode(), b"\x89\x05Hello".to_vec());
        assert_eq!(
            Frame::pong(b"Hello".to_vec()).with_mask(mask).encode(),
            b"\x8a\x85\x37\xfa\x21\x3d\x7f\x9f\x4d\x51\x58".to_vec()
        );
        // 256 bytes of binary, then 64 KiB.
        let payload = vec![0x42u8; 256];
        let encoded = Frame::binary(payload.clone()).encode();
        assert_eq!(&encoded[..4], &[0x82, 126, 0x01, 0x00]);
        assert_eq!(decode(&encoded).unwrap().payload, payload);
        let payload = vec![0x43u8; 65536];
        let encoded = Frame::binary(payload.clone()).encode();
        assert_eq!(&encoded[..10], &[0x82, 127, 0, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(decode(&encoded).unwrap().payload, payload);
    }

    #[test]
    fn masking_is_reversible() {
        let frame = Frame::binary(vec![0, 1, 2, 3, 4, 5]).with_mask([9, 8, 7, 6]);
        let encoded = frame.encode();
        assert_eq!(encoded[1] & 0x80, 0x80);
        assert_eq!(&encoded[2..6], &[9, 8, 7, 6]);
        assert_ne!(&encoded[6..], &[0, 1, 2, 3, 4, 5]);
        assert_eq!(decode(&encoded).unwrap(), frame);
    }

    #[test]
    fn rejects_malformed_frames() {
        // RSV1 set.
        assert_eq!(
            as_protocol_error(&decode(&[0xc1, 0x00]).unwrap_err()),
            Some(ProtocolError::ReservedBitsSet(0b100))
        );
        // Opcode 3 is reserved.
        assert_eq!(
            as_protocol_error(&decode(&[0x83, 0x00]).unwrap_err()),
            Some(ProtocolError::UnknownOpcode(3))
        );
        // A fragmented ping.
        assert_eq!(
            as_protocol_error(&decode(&[0x09, 0x00]).unwrap_err()),
            Some(ProtocolError::FragmentedControlFrame(Opcode::Ping))
        );
        // A ping with a 126-byte payload.
        assert_eq!(
            as_protocol_error(&decode(&[0x89, 126, 0, 126]).unwrap_err()),
            Some(ProtocolError::ControlFrameTooLong(126))
        );
        // A 16-bit length that fits in 7 bits.
        assert_eq!(
            as_protocol_error(&decode(&[0x82, 126, 0, 5]).unwrap_err()),
            Some(ProtocolError::NonMinimalLength)
        );
        // A 64-bit length that fits in 16 bits.
        assert_eq!(
            as_protocol_error(&decode(&[0x82, 127, 0, 0, 0, 0, 0, 0, 1, 44]).unwrap_err()),
            Some(ProtocolError::NonMinimalLength)
        );
        // A 64-bit length with the top bit set.
        assert_eq!(
            as_protocol_error(
                &decode(&[0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0]).unwrap_err()
            ),
            Some(ProtocolError::LengthMsbSet)
        );
        // A frame over the limit.
        assert!(matches!(
            as_protocol_error(&Frame::read_from_limited(&mut Cursor::new(vec![0x82, 10]), 4).unwrap_err()),
            Some(ProtocolError::FrameTooLarge { limit: 4, .. })
        ));
        // Truncated payload.
        assert_eq!(decode(&[0x81, 0x05, b'H']).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    // -- messages ----------------------------------------------------------

    #[test]
    fn assembler_joins_fragments() {
        let mut assembler = MessageAssembler::new(1024);
        assert_eq!(
            assembler.push(Frame::text(b"Hel".to_vec()).with_fin(false)).unwrap(),
            None
        );
        assert_eq!(
            assembler
                .push(Frame::new(Opcode::Continuation, b"lo".to_vec()))
                .unwrap(),
            Some((Opcode::Text, b"Hello".to_vec()))
        );
        // A binary message in one frame.
        assert_eq!(
            assembler.push(Frame::binary(vec![1, 2])).unwrap(),
            Some((Opcode::Binary, vec![1, 2]))
        );
    }

    #[test]
    fn assembler_rejects_bad_sequences() {
        let mut assembler = MessageAssembler::new(1024);
        assert_eq!(
            assembler
                .push(Frame::new(Opcode::Continuation, b"x".to_vec()))
                .unwrap_err(),
            ProtocolError::UnexpectedContinuation
        );
        assembler
            .push(Frame::text(b"a".to_vec()).with_fin(false))
            .unwrap();
        assert_eq!(
            assembler.push(Frame::text(b"b".to_vec())).unwrap_err(),
            ProtocolError::DataFrameDuringMessage(Opcode::Text)
        );
        let mut assembler = MessageAssembler::new(4);
        assert_eq!(
            assembler.push(Frame::binary(vec![0; 5])).unwrap_err(),
            ProtocolError::MessageTooLarge { limit: 4 }
        );
    }

    #[test]
    fn close_payloads_are_validated() {
        assert_eq!(CloseFrame::parse(&[]).unwrap(), None);
        assert_eq!(
            CloseFrame::parse(&[0x03, 0xe8]).unwrap(),
            Some(CloseFrame::new(1000, ""))
        );
        assert_eq!(
            CloseFrame::parse(&[0x03, 0xe8, b'b', b'y', b'e']).unwrap(),
            Some(CloseFrame::new(1000, "bye"))
        );
        assert_eq!(
            CloseFrame::parse(&[0x03]).unwrap_err(),
            ProtocolError::InvalidClosePayload(1)
        );
        assert_eq!(
            CloseFrame::parse(&1005u16.to_be_bytes()).unwrap_err(),
            ProtocolError::InvalidCloseCode(1005)
        );
        assert_eq!(
            CloseFrame::parse(&[0x03, 0xe8, 0xff]).unwrap_err(),
            ProtocolError::InvalidCloseReason
        );
        assert!(CloseFrame::new(1000, "").validate().is_ok());
        assert!(CloseFrame::new(1005, "").validate().is_err());
        assert!(CloseFrame::new(1000, "x".repeat(124)).validate().is_err());
        assert!(CloseFrame::new(1000, "x".repeat(123)).validate().is_ok());
    }

    // -- connections -------------------------------------------------------

    #[test]
    fn loopback_echo() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = WebSocket::accept(stream).unwrap();
            loop {
                match socket.recv().unwrap() {
                    Message::Text(text) => socket.send_text(&format!("echo: {text}")).unwrap(),
                    Message::Binary(data) => socket.send_binary(&data).unwrap(),
                    Message::Ping(data) => socket.send_pong(&data).unwrap(),
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                }
            }
        });

        let mut client = WebSocket::connect(&format!("ws://{address}/echo"), &[]).unwrap();
        client.send_text("hello").unwrap();
        assert_eq!(client.recv().unwrap(), Message::Text("echo: hello".into()));
        client.send_binary(&[0, 1, 255]).unwrap();
        assert_eq!(client.recv().unwrap(), Message::Binary(vec![0, 1, 255]));
        client.send_ping(b"ping").unwrap();
        assert_eq!(client.recv().unwrap(), Message::Pong(b"ping".to_vec()));
        client.send_close(Some(CloseFrame::NORMAL), "done").unwrap();
        assert!(matches!(client.recv().unwrap(), Message::Close(_)));
        server.join().unwrap();
    }

    #[test]
    fn close_handshake_closes_both_sides() {
        let (mut client, mut server) = pair();
        client.send_close(Some(1000), "bye").unwrap();
        assert!(client.is_close_sent());
        assert!(!client.is_close_received());
        // Sending data after a close is refused, as websocketpp threw.
        assert_eq!(
            client.send_text("again").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );

        assert_eq!(
            server.recv().unwrap(),
            Message::Close(Some(CloseFrame::new(1000, "bye")))
        );
        assert!(server.is_close_sent());
        assert!(server.is_close_received());
        assert_eq!(
            client.recv().unwrap(),
            Message::Close(Some(CloseFrame::new(1000, "bye")))
        );
        assert!(client.is_closed());
        assert!(server.is_closed());
    }

    #[test]
    fn fragmented_message_with_interleaved_ping() {
        let (mut client, mut server) = pair();
        client
            .send_frame(Frame::text(b"Hel".to_vec()).with_fin(false))
            .unwrap();
        client.send_frame(Frame::ping(b"?".to_vec())).unwrap();
        client
            .send_frame(Frame::new(Opcode::Continuation, b"lo".to_vec()))
            .unwrap();
        assert_eq!(server.recv().unwrap(), Message::Ping(b"?".to_vec()));
        assert_eq!(server.recv().unwrap(), Message::Text("Hello".to_string()));
    }

    #[test]
    fn utf8_is_validated_across_fragments() {
        // "é" is C3 A9; splitting it across fragments is still valid.
        let (mut client, mut server) = pair();
        client
            .send_frame(Frame::text(vec![0xc3]).with_fin(false))
            .unwrap();
        client
            .send_frame(Frame::new(Opcode::Continuation, vec![0xa9]))
            .unwrap();
        assert_eq!(server.recv().unwrap(), Message::Text("é".to_string()));

        // A lone continuation byte completes an invalid sequence.
        let (mut client, mut server) = pair();
        client
            .send_frame(Frame::text(vec![0xc3]).with_fin(false))
            .unwrap();
        client
            .send_frame(Frame::new(Opcode::Continuation, vec![0x28]))
            .unwrap();
        let error = server.recv().unwrap_err();
        assert_eq!(
            as_protocol_error(&error),
            Some(ProtocolError::InvalidUtf8)
        );
        // The server told the client why, with code 1007.
        assert_eq!(
            client.recv().unwrap(),
            Message::Close(Some(CloseFrame {
                code: CloseFrame::INVALID_PAYLOAD,
                reason: ProtocolError::InvalidUtf8.to_string(),
            }))
        );
    }

    #[test]
    fn masking_is_enforced_by_role() {
        // A server must not mask.
        let (mut client, mut server) = pair();
        Frame::text(b"x".to_vec())
            .with_mask([1, 2, 3, 4])
            .write_to(server.stream_mut())
            .unwrap();
        let error = client.recv().unwrap_err();
        assert_eq!(
            as_protocol_error(&error),
            Some(ProtocolError::MaskedServerFrame)
        );

        // A client must mask.
        let (mut client, mut server) = pair();
        Frame::text(b"x".to_vec())
            .write_to(client.stream_mut())
            .unwrap();
        let error = server.recv().unwrap_err();
        assert_eq!(
            as_protocol_error(&error),
            Some(ProtocolError::UnmaskedClientFrame)
        );
    }

    #[test]
    fn subprotocol_is_negotiated() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = WebSocket::accept_with_protocols(stream, &["chat"]).unwrap();
            assert_eq!(socket.subprotocol(), Some("chat"));
            socket.send_text("hi").unwrap();
        });
        let mut client =
            WebSocket::connect(&format!("ws://{address}/"), &["other", "chat"]).unwrap();
        assert_eq!(client.subprotocol(), Some("chat"));
        assert_eq!(client.recv().unwrap(), Message::Text("hi".into()));
        server.join().unwrap();
    }

    #[test]
    fn forwarded_header_overrides_the_remote_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let socket = WebSocket::accept(stream).unwrap();
            assert_eq!(
                socket.forwarded_remote_endpoint_string("X-Forwarded-For").unwrap(),
                "10.0.0.7:1234"
            );
            // Without the header, the connected peer address is used.
            let peer = socket.forwarded_remote_endpoint_string("X-Missing").unwrap();
            assert!(peer.starts_with("127.0.0.1:"), "{peer}");
            assert_ne!(peer, "10.0.0.7:1234");
        });
        let mut headers = Headers::new();
        headers.push(Header::new("X-Forwarded-For", "10.0.0.7:1234"));
        let _client = WebSocket::connect_with_headers(
            &format!("ws://{address}/"),
            &[],
            &headers,
        )
        .unwrap();
        server.join().unwrap();
    }

    #[test]
    fn read_and_write_timeouts_are_reported() {
        let (mut client, mut server) = pair();
        server
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        assert!(
            server.read_timeout().unwrap().unwrap() >= Duration::from_millis(50),
            "read timeout was not set"
        );
        let error = server.recv().unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
            "unexpected error: {error}"
        );
        server
            .set_write_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(server.write_timeout().unwrap().is_some());
        // Keep the client alive until the server is done.
        client.send_text("late").unwrap();
    }

    #[test]
    fn server_rejects_a_non_upgrade_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let error = WebSocket::accept(stream).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        });
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request"),
            "{response}"
        );
        server.join().unwrap();
    }

    #[test]
    fn server_rejects_an_old_version_with_426() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let error = WebSocket::accept(stream).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        });
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .write_all(
                b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                  Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with("HTTP/1.1 426 Upgrade Required"),
            "{response}"
        );
        assert!(response.contains("Sec-WebSocket-Version: 13\r\n"), "{response}");
        server.join().unwrap();
    }

    #[test]
    fn client_rejects_a_bad_accept_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_http_head(&mut stream).unwrap();
            assert!(request.starts_with("GET /x HTTP/1.1\r\n"), "{request}");
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                      Connection: Upgrade\r\nSec-WebSocket-Accept: bogus\r\n\r\n",
                )
                .unwrap();
        });
        let error = WebSocket::connect(&format!("ws://{address}/x"), &[]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        server.join().unwrap();
    }

    #[test]
    fn wss_goes_through_tls() {
        // Port 9 is the discard service and is normally closed: the attempt
        // fails at the TCP connect, not with "TLS is unsupported".
        let error = WebSocket::connect("wss://127.0.0.1:9/", &[]).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::Unsupported);
        let error = WebSocket::connect("http://127.0.0.1:9/", &[]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn recv_auto_answers_pings() {
        let (mut client, mut server) = pair();
        client.send_ping(b"are you there").unwrap();
        client.send_text("yes").unwrap();
        // The ping is answered from inside recv_auto, then the text returns.
        assert_eq!(
            server.recv_auto().unwrap(),
            Message::Text("yes".to_string())
        );
        assert_eq!(client.recv().unwrap(), Message::Pong(b"are you there".to_vec()));
    }
}
