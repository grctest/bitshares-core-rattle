//! Port of `libraries/fc/src/network/http/http_connection.cpp` and
//! `libraries/fc/include/fc/network/http/connection.hpp`.
//!
//! `fc::http::connection` was a small HTTP/1.1 client and server built on
//! `fc::tcp_socket` and `fc::url`. The port keeps the same shape on top of
//! [`crate::tcp_socket::TcpSocket`].
//!
//! Behavior notes:
//!
//! * Header fields are matched case-insensitively, as `boost::iequals` did.
//! * A `Content-Length` header sizes the body, which is then read exactly.
//! * Malformed replies and requests are `InvalidData` errors. The C++ code
//!   scanned past the end of its line buffer (undefined behavior) and turned a
//!   failed reply parse into a `500` reply; the port reports the error and
//!   closes the socket instead of hiding it.

use std::io::{self, Read, Write};

use crate::ip::Endpoint;
use crate::tcp_socket::TcpSocket;
use crate::tls::{TlsConnector, TlsStream};
use crate::url::Url;

/// `fc::http::header`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    /// The field name.
    pub key: String,
    /// The field value.
    pub val: String,
}

impl Header {
    /// Build a header from anything string-like.
    pub fn new(key: impl Into<String>, val: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            val: val.into(),
        }
    }
}

/// `fc::http::headers`.
pub type Headers = Vec<Header>;

/// `fc::http::reply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The status code.
    pub status: i32,
    /// The response headers.
    pub headers: Headers,
    /// The response body.
    pub body: Vec<u8>,
    /// Unused in the C++ as well: nothing ever filled it.
    pub body_as_string: String,
}

impl Default for Reply {
    /// `reply(status_code c = OK)`.
    fn default() -> Self {
        Self {
            status: Self::OK,
            headers: Headers::new(),
            body: Vec::new(),
            body_as_string: String::new(),
        }
    }
}

impl Reply {
    /// `reply::OK`.
    pub const OK: i32 = 200;
    /// `reply::RecordCreated`.
    pub const RECORD_CREATED: i32 = 201;
    /// `reply::NoContent`.
    pub const NO_CONTENT: i32 = 204;
    /// `reply::BadRequest`.
    pub const BAD_REQUEST: i32 = 400;
    /// `reply::NotAuthorized`.
    pub const NOT_AUTHORIZED: i32 = 401;
    /// `reply::NotFound`.
    pub const NOT_FOUND: i32 = 404;
    /// `reply::Found`.
    pub const FOUND: i32 = 302;
    /// `reply::InternalServerError`.
    pub const INTERNAL_SERVER_ERROR: i32 = 500;

    /// `reply(status_code)`: defaults to `OK`.
    pub fn new(status: i32) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }
}

/// `fc::http::request`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    /// The peer, as text.
    pub remote_endpoint: String,
    /// `GET`, `POST`, and so on.
    pub method: String,
    /// The `Host` header.
    pub domain: String,
    /// The request target.
    pub path: String,
    /// The request headers.
    pub headers: Headers,
    /// The request body.
    pub body: Vec<u8>,
}

impl Request {
    /// `get_header(key)`: case-insensitive, empty when absent.
    pub fn get_header(&self, key: &str) -> String {
        for header in &self.headers {
            if header.key.eq_ignore_ascii_case(key) {
                return header.val.clone();
            }
        }
        String::new()
    }
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode `%XX` escapes, and `+` as a space when asked.
///
/// The C++ assumed every `%` was followed by two hex digits and read past the
/// end otherwise. Invalid escapes are kept literally here.
fn percent_decode(text: &str, plus_is_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high << 4) | low);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `parse_urlencoded_params`: split `a=1&b=2` into headers.
///
/// The C++ sized a vector by counting `=` and then indexed it, which could run
/// out of bounds on malformed input. The port pushes one entry per non-empty
/// `&`-separated pair. Keys have `%XX` decoded but `+` kept; values decode
/// both, as in the C++.
pub fn parse_urlencoded_params(text: &str) -> Headers {
    let mut headers = Headers::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, val) = match pair.find('=') {
            Some(position) => (&pair[..position], &pair[position + 1..]),
            None => (pair, ""),
        };
        headers.push(Header {
            key: percent_decode(key, false),
            val: percent_decode(val, true),
        });
    }
    headers
}

/// `fc::http::connection`: reference-semantics connection in the C++, an owned
/// socket here.
#[derive(Debug, Default)]
pub struct Connection {
    sock: TcpSocket,
    ep: Option<Endpoint>,
    /// The TLS session, when the connection is over HTTPS.
    tls: Option<TlsStream>,
}

impl Connection {
    /// The C++ default constructor.
    pub fn new() -> Self {
        Self::default()
    }

    /// `connect_to(endpoint)`: close any old socket and connect.
    pub fn connect_to(&mut self, endpoint: Endpoint) -> io::Result<()> {
        self.tls = None;
        self.sock.close();
        self.ep = Some(endpoint);
        self.sock.connect_to(endpoint)
    }

    /// Connect over TLS: `https://` requests. The certificate is checked
    /// against `hostname` and the CA file (`"_default"` is the system store).
    pub fn connect_tls(
        &mut self,
        hostname: &str,
        endpoint: Endpoint,
        ca_filename: &str,
    ) -> io::Result<()> {
        self.tls = None;
        self.sock.close();
        self.ep = Some(endpoint);
        self.sock.connect_to(endpoint)?;
        let stream = self
            .sock
            .take_stream()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "HTTP socket is not open"))?;
        self.tls = Some(TlsConnector::new(ca_filename)?.connect(stream, hostname)?);
        Ok(())
    }

    /// The peer address, over TLS or plain.
    fn peer_endpoint(&self) -> io::Result<Endpoint> {
        match &self.tls {
            Some(tls) => Endpoint::try_from(tls.tcp_stream().peer_addr()?),
            None => self.sock.remote_endpoint(),
        }
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match &mut self.tls {
            Some(tls) => tls.read(buffer),
            None => self.sock.read(buffer),
        }
    }

    fn read_exact(&mut self, buffer: &mut [u8]) -> io::Result<()> {
        match &mut self.tls {
            Some(tls) => tls.read_exact(buffer),
            None => self.sock.read_exact(buffer),
        }
    }

    fn write_all(&mut self, buffer: &[u8]) -> io::Result<()> {
        match &mut self.tls {
            Some(tls) => tls.write_all(buffer),
            None => self.sock.write_all(buffer),
        }
    }

    /// `get_socket()`: the underlying socket, for servers that accept into it.
    pub fn get_socket(&mut self) -> &mut TcpSocket {
        &mut self.sock
    }

    /// `request(method, url, body, headers)`: send a request and read the
    /// reply.
    pub fn request(
        &mut self,
        method: &str,
        url: &str,
        body: &str,
        headers: &Headers,
    ) -> io::Result<Reply> {
        let result = self.request_inner(method, url, body, headers);
        if result.is_err() {
            // The C++ closed the socket in its catch-all.
            self.sock.close();
        }
        result
    }

    /// `request(method, url)`: the C++ defaults for body and headers.
    pub fn request_simple(&mut self, method: &str, url: &str) -> io::Result<Reply> {
        self.request(method, url, "", &Headers::new())
    }

    fn request_inner(
        &mut self,
        method: &str,
        url: &str,
        body: &str,
        headers: &Headers,
    ) -> io::Result<Reply> {
        let parsed_url = Url::parse(url)?;
        if self.tls.is_none() && !self.sock.is_open() {
            // "Re-open socket!" in the C++.
            let endpoint = self.ep.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "HTTP connection is not connected")
            })?;
            self.sock.connect_to(endpoint)?;
        }

        let host = parsed_url.host().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "HTTP request URL has no host")
        })?;
        let mut request = String::new();
        request.push_str(method);
        request.push(' ');
        request.push_str(parsed_url.path().unwrap_or("/"));
        request.push_str(" HTTP/1.1\r\n");
        request.push_str("Host: ");
        request.push_str(host);
        request.push_str("\r\n");
        request.push_str("Content-Type: application/json\r\n");
        for header in headers {
            request.push_str(&header.key);
            request.push_str(": ");
            request.push_str(&header.val);
            request.push_str("\r\n");
        }
        if !body.is_empty() {
            request.push_str("Content-Length: ");
            request.push_str(&body.len().to_string());
            request.push_str("\r\n");
        }
        request.push_str("\r\n");

        self.write_all(request.as_bytes())?;
        if !body.is_empty() {
            self.write_all(body.as_bytes())?;
        }

        self.parse_reply()
    }

    /// Read one line up to `delimiter`, which is consumed and not stored.
    ///
    /// Returns the number of bytes stored. At end of stream it returns what it
    /// has, like the C++ `read_until`, but never scans past the buffer.
    fn read_until(&mut self, buffer: &mut [u8], delimiter: u8) -> io::Result<usize> {
        let mut used = 0;
        while used < buffer.len() {
            let mut byte = [0u8; 1];
            match self.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    if byte[0] == delimiter {
                        return Ok(used);
                    }
                    buffer[used] = byte[0];
                    used += 1;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(used)
    }

    /// The C++ `parse_reply`.
    /// Decode an HTTP/1.1 chunked response body (`Transfer-Encoding: chunked`).
    fn read_chunked_body(&mut self) -> io::Result<Vec<u8>> {
        let mut line = vec![0u8; 8192];
        let mut body = Vec::new();
        loop {
            let n = self.read_until(&mut line, b'\n')?;
            let size_text = std::str::from_utf8(&line[..n])
                .map_err(|_| invalid_data("HTTP chunk size is not UTF-8"))?;
            let size_hex = size_text.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_hex, 16)
                .map_err(|_| invalid_data("HTTP chunk size is not hexadecimal"))?;
            if size == 0 {
                // Consume the final CRLF and optional trailers.
                loop {
                    let trailer = self.read_until(&mut line, b'\n')?;
                    if trailer <= 1 {
                        break;
                    }
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            self.read_exact(&mut body[start..])?;
            let crlf = self.read_until(&mut line, b'\n')?;
            if crlf > 2 {
                return Err(invalid_data("HTTP chunk is not followed by CRLF"));
            }
        }
        Ok(body)
    }

    fn parse_reply(&mut self) -> io::Result<Reply> {
        let mut reply = Reply::new(Reply::OK);
        let mut line = vec![0u8; 8192];

        let _protocol = self.read_until(&mut line, b' ')?; // HTTP/1.1
        let n = self.read_until(&mut line, b' ')?; // CODE
        let status_text = std::str::from_utf8(&line[..n])
            .map_err(|_| invalid_data("HTTP status code is not UTF-8"))?;
        reply.status = status_text
            .trim()
            .parse()
            .map_err(|_| invalid_data("HTTP status code is not a number"))?;
        let _description = self.read_until(&mut line, b'\n')?;

        let mut chunked = false;
        loop {
            let n = self.read_until(&mut line, b'\n')?;
            // The C++ stopped when read_until returned at most 1, which is the
            // empty line and a one-character line.
            if n <= 1 {
                break;
            }
            let header = parse_header_line(&line[..n])?;
            if header.key.eq_ignore_ascii_case("Content-Length") {
                let length: usize = header
                    .val
                    .trim()
                    .parse()
                    .map_err(|_| invalid_data("HTTP Content-Length is not a number"))?;
                reply.body = vec![0u8; length];
            } else if header.key.eq_ignore_ascii_case("Transfer-Encoding")
                && header.val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
            reply.headers.push(header);
        }

        if chunked {
            reply.body = self.read_chunked_body()?;
        } else if !reply.body.is_empty() {
            self.read_exact(&mut reply.body)?;
        }
        Ok(reply)
    }

    /// `read_request()`: the server side.
    pub fn read_request(&mut self) -> io::Result<Request> {
        let mut request = Request::default();
        request.remote_endpoint = self.peer_endpoint()?.to_string();

        let mut line = vec![0u8; 8192];
        let n = self.read_until(&mut line, b' ')?; // METHOD
        request.method = String::from_utf8_lossy(&line[..n]).into_owned();
        let n = self.read_until(&mut line, b' ')?; // PATH
        request.path = String::from_utf8_lossy(&line[..n]).into_owned();
        let _version = self.read_until(&mut line, b'\n')?; // HTTP/1.0

        loop {
            let n = self.read_until(&mut line, b'\n')?;
            if n <= 1 {
                break;
            }
            let header = parse_header_line(&line[..n])?;
            if header.key.eq_ignore_ascii_case("Content-Length") {
                let length: usize = header
                    .val
                    .trim()
                    .parse()
                    .map_err(|_| invalid_data("HTTP Content-Length is not a number"))?;
                // FC_ASSERT(s < 1024*1024) in the C++.
                if length >= 1024 * 1024 {
                    return Err(invalid_data("HTTP request body is too large"));
                }
                request.body = vec![0u8; length];
            }
            if header.key.eq_ignore_ascii_case("Host") {
                request.domain = header.val.clone();
            }
            request.headers.push(header);
        }

        if !request.body.is_empty() {
            self.read_exact(&mut request.body)?;
        }
        Ok(request)
    }
}

/// Parse one header line, with the trailing `\r` already stripped.
fn parse_header_line(line: &[u8]) -> io::Result<Header> {
    let line = match line.split_last() {
        Some((&b'\r', rest)) => rest,
        _ => line,
    };
    let colon = line
        .iter()
        .position(|&byte| byte == b':')
        .ok_or_else(|| invalid_data("HTTP header has no colon"))?;
    let key = String::from_utf8_lossy(&line[..colon]).into_owned();
    // The C++ skipped ':' and then one more byte, whether or not it was a
    // space.
    let mut start = colon + 1;
    if start < line.len() {
        start += 1;
    }
    let val = String::from_utf8_lossy(&line[start..]).into_owned();
    Ok(Header { key, val })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tcp_socket::TcpServer;
    use std::thread;

    fn loopback(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    #[test]
    fn urlencoded_params() {
        let headers = parse_urlencoded_params("a=1&b=hello+world&c=%41%42");
        assert_eq!(
            headers,
            vec![
                Header::new("a", "1"),
                Header::new("b", "hello world"),
                Header::new("c", "AB"),
            ]
        );
        // '+' is kept in keys, decoded in values.
        assert_eq!(
            parse_urlencoded_params("a+b=1"),
            vec![Header::new("a+b", "1")]
        );
        // A pair without '=' has an empty value; an invalid escape stays.
        assert_eq!(
            parse_urlencoded_params("flag&k=%zz"),
            vec![Header::new("flag", ""), Header::new("k", "%zz")]
        );
        assert!(parse_urlencoded_params("").is_empty());
    }

    #[test]
    fn http_round_trip() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback(0)).unwrap();
        let port = server.get_port().unwrap();

        let handle = thread::spawn(move || {
            let mut connection = Connection::new();
            server.accept(connection.get_socket()).unwrap();
            let request = connection.read_request().unwrap();
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/rpc");
            assert_eq!(request.domain, "127.0.0.1");
            assert_eq!(request.get_header("content-type"), "application/json");
            assert_eq!(request.body, b"[1]");
            connection
                .get_socket()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
                .unwrap();
        });

        let mut client = Connection::new();
        client.connect_to(loopback(port)).unwrap();
        let headers = vec![Header::new("Content-Type", "application/json")];
        let reply = client
            .request(
                "POST",
                &format!("http://127.0.0.1:{port}/rpc"),
                "[1]",
                &headers,
            )
            .unwrap();
        assert_eq!(reply.status, Reply::OK);
        assert_eq!(reply.body, b"hi");
        assert_eq!(reply.headers, vec![Header::new("Content-Length", "2")]);
        handle.join().unwrap();
    }

    #[test]
    fn malformed_reply_is_an_error() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback(0)).unwrap();
        let port = server.get_port().unwrap();

        let handle = thread::spawn(move || {
            let mut connection = Connection::new();
            server.accept(connection.get_socket()).unwrap();
            let _request = connection.read_request().unwrap();
            connection.get_socket().write_all(b"nonsense\r\n\r\n").unwrap();
        });

        let mut client = Connection::new();
        client.connect_to(loopback(port)).unwrap();
        let error = client
            .request_simple("GET", &format!("http://127.0.0.1:{port}/"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        // The C++ closed the socket after a bad reply, and so does the port.
        assert!(!client.get_socket().is_open());
        handle.join().unwrap();
    }

    #[test]
    fn request_without_connection_fails() {
        let mut client = Connection::new();
        let error = client.request_simple("GET", "http://127.0.0.1/").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    }
}
