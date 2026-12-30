//! TLS for the websocket transports, ported from the TLS parts of
//! `libraries/fc/src/network/http/websocket.cpp`.
//!
//! The C++ got TLS from Boost.Asio over OpenSSL:
//!
//! - `websocket_client(ca_filename)` set up an `ssl::context` for the client,
//!   loading `ca_filename` (`"_default"` means the system default paths) and
//!   verifying the peer;
//! - `websocket_tls_server(server_pem, ssl_password)` loaded the certificate
//!   chain and the (possibly encrypted) private key from one PEM file;
//! - `wss://` URIs and `secure_connect` used the TLS client, and
//!   `websocket_tls_server` accepted TLS connections.
//!
//! Rattle's standard library has no TLS, so this module binds the same
//! OpenSSL primitives through `extern "C"`:
//!
//! | OpenSSL | Here |
//! |---|---|
//! | `SSL_CTX_new(TLS_client_method())` + verify setup | [`TlsConnector::new`] |
//! | `SSL_CTX_new(TLS_server_method())` + PEM/key loading | [`TlsAcceptor::new`] |
//! | `SSL_connect` / `SSL_accept` | [`TlsConnector::connect`] / [`TlsAcceptor::accept`] |
//! | `SSL_read` / `SSL_write` | the [`Read`]/[`Write`] impl of [`TlsStream`] |
//! | `SSL_shutdown` / `SSL_free` | [`TlsStream`]'s `Drop` |
//!
//! The certificate and key material stays in OpenSSL; this module never
//! parses it.
//!
//! This is recorded in the trust ledger as FFI debt: the OpenSSL calls are
//! axioms, like the C++ they replace, and the Rattle proofs stop at the FFI
//! boundary.

use std::ffi::CString;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::os::raw::{c_char, c_int, c_long, c_void};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// OpenSSL FFI
// ---------------------------------------------------------------------------

/// `SSL` from OpenSSL: an opaque connection object.
#[repr(C)]
struct Ssl {
    _private: [u8; 0],
}

/// `SSL_CTX` from OpenSSL: shared connection configuration.
#[repr(C)]
struct SslCtx {
    _private: [u8; 0],
}

/// `SSL_METHOD` from OpenSSL.
#[repr(C)]
struct SslMethod {
    _private: [u8; 0],
}

unsafe extern "C" {
    safe fn TLS_client_method() -> *const SslMethod;
    safe fn TLS_server_method() -> *const SslMethod;

    safe fn SSL_CTX_new(method: *const SslMethod) -> *mut SslCtx;
    safe fn SSL_CTX_free(context: *mut SslCtx);
    safe fn SSL_CTX_set_verify(
        context: *mut SslCtx,
        mode: c_int,
        callback: Option<unsafe extern "C" fn(c_int, *mut c_void) -> c_int>,
    );
    safe fn SSL_CTX_load_verify_locations(
        context: *mut SslCtx,
        ca_file: *const c_char,
        ca_path: *const c_char,
    ) -> c_int;
    safe fn SSL_CTX_set_default_verify_paths(context: *mut SslCtx) -> c_int;
    safe fn SSL_CTX_use_certificate_chain_file(context: *mut SslCtx, file: *const c_char) -> c_int;
    safe fn SSL_CTX_use_PrivateKey_file(
        context: *mut SslCtx,
        file: *const c_char,
        file_type: c_int,
    ) -> c_int;
    safe fn SSL_CTX_check_private_key(context: *const SslCtx) -> c_int;
    safe fn SSL_CTX_set_default_passwd_cb(
        context: *mut SslCtx,
        callback: Option<
            unsafe extern "C" fn(*mut c_char, c_int, c_int, *mut c_void) -> c_int,
        >,
    );
    safe fn SSL_CTX_set_default_passwd_cb_userdata(context: *mut SslCtx, data: *mut c_void);

    safe fn SSL_new(context: *mut SslCtx) -> *mut Ssl;
    safe fn SSL_free(ssl: *mut Ssl);
    safe fn SSL_set_fd(ssl: *mut Ssl, fd: c_int) -> c_int;
    safe fn SSL_connect(ssl: *mut Ssl) -> c_int;
    safe fn SSL_accept(ssl: *mut Ssl) -> c_int;
    safe fn SSL_read(ssl: *mut Ssl, buffer: *mut c_void, length: c_int) -> c_int;
    safe fn SSL_write(ssl: *mut Ssl, buffer: *const c_void, length: c_int) -> c_int;
    safe fn SSL_shutdown(ssl: *mut Ssl) -> c_int;
    safe fn SSL_get_error(ssl: *const Ssl, result: c_int) -> c_int;
    safe fn SSL_ctrl(ssl: *mut Ssl, cmd: c_int, larg: c_long, parg: *mut c_void) -> c_long;
    safe fn SSL_set1_host(ssl: *mut Ssl, hostname: *const c_char) -> c_int;
    safe fn SSL_get_verify_result(ssl: *const Ssl) -> c_long;
}

unsafe extern "C" {
    safe fn ERR_get_error() -> u64;
    safe fn ERR_error_string_n(code: u64, buffer: *mut c_char, length: usize);
}

// <openssl/ssl.h>
const SSL_VERIFY_PEER: c_int = 0x01;
const SSL_FILETYPE_PEM: c_int = 1;
const SSL_CTRL_SET_TLSEXT_HOSTNAME: c_int = 55;
const TLSEXT_NAMETYPE_HOST_NAME: c_long = 0;

const SSL_ERROR_NONE: c_int = 0;
const SSL_ERROR_SSL: c_int = 1;
const SSL_ERROR_WANT_READ: c_int = 2;
const SSL_ERROR_WANT_WRITE: c_int = 3;
const SSL_ERROR_SYSCALL: c_int = 5;
const SSL_ERROR_ZERO_RETURN: c_int = 6;

/// The message of the last OpenSSL error.
fn openssl_error_string() -> String {
    let code = unsafe { ERR_get_error() };
    if code == 0 {
        return "unknown OpenSSL error".to_string();
    }
    let mut buffer = [0 as c_char; 256];
    unsafe { ERR_error_string_n(code, buffer.as_mut_ptr(), buffer.len()) };
    let bytes: Vec<u8> = buffer
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn openssl_error() -> io::Error {
    io::Error::new(io::ErrorKind::Other, openssl_error_string())
}

/// The [`io::Error`] for a failed SSL operation.
fn ssl_error(ssl: *const Ssl, result: c_int) -> io::Error {
    match unsafe { SSL_get_error(ssl, result) } {
        SSL_ERROR_WANT_READ | SSL_ERROR_WANT_WRITE => {
            io::Error::from(io::ErrorKind::WouldBlock)
        }
        SSL_ERROR_ZERO_RETURN => io::Error::from(io::ErrorKind::UnexpectedEof),
        SSL_ERROR_SYSCALL => io::Error::from(io::ErrorKind::UnexpectedEof),
        SSL_ERROR_SSL => io::Error::new(io::ErrorKind::InvalidData, openssl_error_string()),
        SSL_ERROR_NONE => io::Error::new(io::ErrorKind::Other, "OpenSSL reported no error"),
        kind => io::Error::new(io::ErrorKind::Other, format!("OpenSSL error {kind}")),
    }
}

/// The PEM passphrase callback: copy the stored C string into OpenSSL's buffer.
unsafe extern "C" fn password_callback(
    buffer: *mut c_char,
    size: c_int,
    _writing: c_int,
    userdata: *mut c_void,
) -> c_int {
    if buffer.is_null() || userdata.is_null() || size <= 0 {
        return 0;
    }
    let password = unsafe { &*(userdata as *const CString) };
    let bytes = password.as_bytes_with_nul();
    let length = bytes.len().min(size as usize);
    // A byte loop avoids `copy_nonoverlapping`'s dynamic-length ghost model
    // in the theorem generator while writing the exact same bytes.
    for index in 0..length {
        unsafe { *buffer.add(index) = bytes[index] as c_char };
    }
    length as c_int
}

/// One reference-counted OpenSSL context with its optional PEM password.
struct Context {
    context: *mut SslCtx,
    /// The PEM passphrase the callback reads. It must outlive the context.
    password: Option<CString>,
}

// The context is immutable after construction, and OpenSSL 1.1+ locks its
// shared state internally, so sharing it across threads is sound.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { SSL_CTX_free(self.context) };
    }
}

// ---------------------------------------------------------------------------
// Connector and acceptor
// ---------------------------------------------------------------------------

/// A TLS client context, `websocket_client`'s `ssl::context`.
#[derive(Clone)]
pub struct TlsConnector {
    context: Arc<Context>,
}

impl TlsConnector {
    /// `websocket_client(ca_filename)`: a client context that verifies the
    /// peer certificate against `ca_filename`.
    ///
    /// `"_default"` (the C++ default) means the system trust store.
    pub fn new(ca_filename: &str) -> io::Result<TlsConnector> {
        let method = unsafe {
            // @proof.assume: FFI `TLS_client_method` binding matches OpenSSL
            // semantics — accepted by TL-0008/TL-0009.
            TLS_client_method()
        };
        let context = unsafe { SSL_CTX_new(method) };
        if context.is_null() {
            return Err(openssl_error());
        }
        let context = Context {
            context,
            password: None,
        };
        unsafe { SSL_CTX_set_verify(context.context, SSL_VERIFY_PEER, None) };
        let loaded = if ca_filename == "_default" || ca_filename.is_empty() {
            unsafe { SSL_CTX_set_default_verify_paths(context.context) }
        } else {
            let file = CString::new(ca_filename)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            unsafe {
                SSL_CTX_load_verify_locations(context.context, file.as_ptr(), std::ptr::null())
            }
        };
        if loaded != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("cannot load CA certificates from {ca_filename}: {}", openssl_error_string()),
            ));
        }
        Ok(TlsConnector {
            context: Arc::new(context),
        })
    }

    /// The default client context: the system trust store.
    pub fn default_context() -> io::Result<TlsConnector> {
        TlsConnector::new("_default")
    }

    /// `SSL_connect`: run the client handshake over `stream` for `hostname`.
    pub fn connect(&self, stream: TcpStream, hostname: &str) -> io::Result<TlsStream> {
        let ssl = unsafe { SSL_new(self.context.context) };
        if ssl.is_null() {
            return Err(openssl_error());
        }
        if unsafe { SSL_set_fd(ssl, stream.as_raw_fd()) } != 1 {
            let error = ssl_error(ssl, 0);
            unsafe { SSL_free(ssl) };
            return Err(error);
        }
        let host = CString::new(hostname)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        unsafe {
            SSL_ctrl(
                ssl,
                SSL_CTRL_SET_TLSEXT_HOSTNAME,
                TLSEXT_NAMETYPE_HOST_NAME,
                host.as_ptr() as *mut c_void,
            );
            // Check the certificate against the hostname as well as the CA.
            SSL_set1_host(ssl, host.as_ptr());
        }
        let result = unsafe {
            // @proof.assume: FFI `SSL_connect` binding matches OpenSSL semantics
            // — accepted by TL-0008/TL-0009.
            SSL_connect(ssl)
        };
        if result != 1 {
            let error = ssl_error(ssl, result);
            unsafe { SSL_free(ssl) };
            return Err(error);
        }
        let verified = unsafe { SSL_get_verify_result(ssl) };
        if verified != 0 {
            unsafe { SSL_free(ssl) };
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("TLS certificate verification failed (code {verified})"),
            ));
        }
        Ok(TlsStream { ssl, stream, pending: std::cell::RefCell::new(Vec::new()) })
    }
}

/// A TLS server context, `websocket_tls_server`'s `ssl::context`.
#[derive(Clone)]
pub struct TlsAcceptor {
    context: Arc<Context>,
}

impl TlsAcceptor {
    /// `websocket_tls_server(server_pem, ssl_password)`: load the certificate
    /// chain and the private key from `server_pem`.
    pub fn new(server_pem: &str, password: &str) -> io::Result<TlsAcceptor> {
        let method = unsafe {
            // @proof.assume: FFI `TLS_server_method` binding matches OpenSSL
            // semantics — accepted by TL-0008/TL-0009.
            TLS_server_method()
        };
        let context = unsafe {
            // @proof.assume: FFI `SSL_CTX_new` binding matches OpenSSL semantics
            // — accepted by TL-0008/TL-0009.
            SSL_CTX_new(method)
        };
        if context.is_null() {
            return Err(openssl_error());
        }
        let mut context = Context {
            context,
            password: None,
        };
        if !password.is_empty() {
            let password = CString::new(password)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            unsafe {
                SSL_CTX_set_default_passwd_cb(context.context, Some(password_callback));
                SSL_CTX_set_default_passwd_cb_userdata(
                    context.context,
                    &password as *const CString as *mut c_void,
                );
            }
            // Move it into the context so the pointer above stays valid: the
            // CString's buffer does not move when the CString moves.
            context.password = Some(password);
        }
        let file = CString::new(server_pem)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        if unsafe { SSL_CTX_use_certificate_chain_file(context.context, file.as_ptr()) } != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("cannot load the certificate chain from {server_pem}: {}", openssl_error_string()),
            ));
        }
        if unsafe {
            SSL_CTX_use_PrivateKey_file(context.context, file.as_ptr(), SSL_FILETYPE_PEM)
        } != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("cannot load the private key from {server_pem}: {}", openssl_error_string()),
            ));
        }
        if unsafe { SSL_CTX_check_private_key(context.context) } != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("the private key in {server_pem} does not match the certificate: {}", openssl_error_string()),
            ));
        }
        Ok(TlsAcceptor {
            context: Arc::new(context),
        })
    }

    /// `SSL_accept`: run the server handshake over `stream`.
    pub fn accept(&self, stream: TcpStream) -> io::Result<TlsStream> {
        let ssl = unsafe {
            // @proof.assume: FFI `SSL_new` binding matches OpenSSL semantics —
            // accepted by TL-0008/TL-0009.
            SSL_new(self.context.context)
        };
        if ssl.is_null() {
            return Err(openssl_error());
        }
        if unsafe { SSL_set_fd(ssl, stream.as_raw_fd()) } != 1 {
            let error = ssl_error(ssl, 0);
            unsafe { SSL_free(ssl) };
            return Err(error);
        }
        let result = unsafe {
            // @proof.assume: FFI `SSL_accept` binding matches OpenSSL semantics
            // — accepted by TL-0008/TL-0009.
            SSL_accept(ssl)
        };
        if result != 1 {
            let error = ssl_error(ssl, result);
            unsafe { SSL_free(ssl) };
            return Err(error);
        }
        Ok(TlsStream { ssl, stream, pending: std::cell::RefCell::new(Vec::new()) })
    }
}

// ---------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------

/// A TLS connection over a TCP stream.
pub struct TlsStream {
    ssl: *mut Ssl,
    stream: TcpStream,
    /// Plaintext read ahead by [`TlsStream::peek`], served by the next
    /// [`Read::read`] calls.
    pending: std::cell::RefCell<Vec<u8>>,
}

// The SSL object is moved to another thread, never used from two at once.
unsafe impl Send for TlsStream {}

impl TlsStream {
    /// The TCP stream below the TLS layer.
    pub fn tcp_stream(&self) -> &TcpStream {
        &self.stream
    }

    /// Peek at the next plaintext bytes.
    ///
    /// OpenSSL has no MSG_PEEK, so this reads one record into `pending` and
    /// copies from there; the following reads consume it. With a non-blocking
    /// socket and no data, this reports `WouldBlock`.
    pub fn peek(&self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut pending = self.pending.borrow_mut();
        if pending.is_empty() {
            let mut chunk = [0u8; 4096];
            let result = unsafe {
                // @proof.assume: FFI `SSL_read` binding matches OpenSSL semantics
                // — accepted by TL-0008/TL-0009.
                SSL_read(
                    self.ssl,
                    chunk.as_mut_ptr() as *mut c_void,
                    chunk.len() as c_int,
                )
            };
            if result > 0 {
                pending.extend_from_slice(&chunk[..result as usize]);
            } else {
                let kind = unsafe { SSL_get_error(self.ssl, result) };
                if kind == SSL_ERROR_ZERO_RETURN {
                    return Ok(0);
                }
                return Err(ssl_error(self.ssl, result));
            }
        }
        let take = pending.len().min(buffer.len());
        buffer[..take].copy_from_slice(&pending[..take]);
        Ok(take)
    }
}

impl Read for TlsStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        {
            let mut pending = self.pending.borrow_mut();
            if !pending.is_empty() {
                let take = pending.len().min(buffer.len());
                buffer[..take].copy_from_slice(&pending[..take]);
                pending.drain(..take);
                return Ok(take);
            }
        }
        let length = c_int::try_from(buffer.len()).unwrap_or(c_int::MAX);
        let result = unsafe {
            // @proof.assume: FFI `SSL_read` binding matches OpenSSL semantics
            // — accepted by TL-0008/TL-0009.
            SSL_read(self.ssl, buffer.as_mut_ptr() as *mut c_void, length)
        };
        if result > 0 {
            return Ok(result as usize);
        }
        let kind = unsafe { SSL_get_error(self.ssl, result) };
        if kind == SSL_ERROR_ZERO_RETURN {
            return Ok(0);
        }
        Err(ssl_error(self.ssl, result))
    }
}

impl Write for TlsStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let length = c_int::try_from(buffer.len()).unwrap_or(c_int::MAX);
        let result = unsafe {
            // @proof.assume: FFI `SSL_write` binding matches OpenSSL semantics
            // — accepted by TL-0008/TL-0009.
            SSL_write(self.ssl, buffer.as_ptr() as *const c_void, length)
        };
        if result > 0 {
            return Ok(result as usize);
        }
        Err(ssl_error(self.ssl, result))
    }

    fn flush(&mut self) -> io::Result<()> {
        // OpenSSL has no separate flush: every SSL_write hands the record to
        // the socket. The TCP flush is a no-op as well.
        self.stream.flush()
    }
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        unsafe {
            // @proof.assume: FFI `SSL_shutdown`/`SSL_free` bindings match OpenSSL
            // semantics — accepted by TL-0008/TL-0009.
            SSL_shutdown(self.ssl);
            SSL_free(self.ssl);
        }
    }
}

impl std::fmt::Debug for TlsStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsStream")
            .field("peer", &self.stream.peer_addr().ok())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    /// A self-signed certificate for `localhost` and `127.0.0.1` plus its
    /// private key, valid until 2126, generated with OpenSSL 3.5:
    ///
    /// ```sh
    /// openssl req -x509 -newkey rsa:2048 -keyout key.pem -out cert.pem \
    ///     -days 36500 -nodes -subj /CN=localhost \
    ///     -addext subjectAltName=DNS:localhost,IP:127.0.0.1
    /// cat cert.pem key.pem > server.pem
    /// ```
    ///
    /// The client trusts the certificate as its CA.
    const SERVER_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIIDJzCCAg+gAwIBAgIUHuTbVWx1vYiqL6RyoZBfpWE5px0wDQYJKoZIhvcNAQEL
BQAwFDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIyMTEyMTEwNVoYDzIxMjYx
MTI3MTIxMTA1WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwggEiMA0GCSqGSIb3DQEB
AQUAA4IBDwAwggEKAoIBAQCenS9tamVsMhfyspimqG5QN5pP9pJZ6r/euveN/z9B
l3tVYgNqx6BM05pLf3Es5irflTgRTqHXJtKw89mWJ0Rm1jH72PWTTj3gFf1l8do0
AM4818b1OH6N32f0N2TrOySWIx3krcAdkKWb1ah8gl10iihp3JuLh/8jtYBglphe
S6/JW3Nzy1plH4UPLOa/VHcNIXl0GdVZ7i329ySGO6xijYE4peiI9+Blg84uuZf6
yZXc979uoaOKO70ogGdJ4z5a4SXJJRCaxJqK9eN8HbffJntGDeDxunkoAq11QGvo
xOxPUgp7u0iGcKqGEZboKcHuNpTlj0wCr4RH0VZQRCv5AgMBAAGjbzBtMB0GA1Ud
DgQWBBTqZo6FTX12YunWdiRQ5AODmZr2/DAfBgNVHSMEGDAWgBTqZo6FTX12YunW
diRQ5AODmZr2/DAPBgNVHRMBAf8EBTADAQH/MBoGA1UdEQQTMBGCCWxvY2FsaG9z
dIcEfwAAATANBgkqhkiG9w0BAQsFAAOCAQEAXuLhEubmGVSktV5A93/6aRNFRKBx
ndD/RbKUjuh63iCFGWVzoH7L18Xq85DEbQKExvryI66T8cKO7gJlZVZVsqq9jqvu
JfQfva0rzIYKSujjeuJnRG2bBm2vQaxOAhPoRVJseEmUh/J34U39KVbbv4Ggc1rR
KFfiehjGVIwWIdYxBk1YdbpCjE6HrFQhaWvggej+4OZEIPKDVT6U3MbRqvBCn6NM
S8wIbA9GQk8sd8ViIAo97anklVDAOTvjUjQ+HtXNUHVj3p/qxdpe7grZBiZ40/DJ
2TQWtCzVb3sEHU+Ur74efM+H1t3NF0hh8HlkZc21Yt1LdUpVDpPOScFtLg==
-----END CERTIFICATE-----
-----BEGIN PRIVATE KEY-----
MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQCenS9tamVsMhfy
spimqG5QN5pP9pJZ6r/euveN/z9Bl3tVYgNqx6BM05pLf3Es5irflTgRTqHXJtKw
89mWJ0Rm1jH72PWTTj3gFf1l8do0AM4818b1OH6N32f0N2TrOySWIx3krcAdkKWb
1ah8gl10iihp3JuLh/8jtYBglpheS6/JW3Nzy1plH4UPLOa/VHcNIXl0GdVZ7i32
9ySGO6xijYE4peiI9+Blg84uuZf6yZXc979uoaOKO70ogGdJ4z5a4SXJJRCaxJqK
9eN8HbffJntGDeDxunkoAq11QGvoxOxPUgp7u0iGcKqGEZboKcHuNpTlj0wCr4RH
0VZQRCv5AgMBAAECggEADrWhjxpZnwvTPDrzXKtMlaxeZ3GEt4mFczSwHg9QkLbp
ZWzyR64NL+rEyaEfQAx1Z+g4+6Po7uDHE8l9gYcROR8+oe5IMfnE07n+Vryz4XQ8
rBhPt3Ceje4swBF+DrGcrj7B+DHj2eoO7bGGD0vwukzQvCaNF0bMssVTi0GUDlR9
rdre39w3TO3aqEGKkQCX5UmJWlu3SIxY/yVnMl8QJ63XksLIJkw94R+d+AhpWVmT
vKN9eQ1uoLcpwQameC2aTb52/J2wKtjVcd2nnwFO7ZXFqNRed1GTeQCm2MykTNwS
gYEjUuPGHFaV4YJ6zyvqX+s0zc3EEYi0kIJoWlZ4PQKBgQDN6THAkgxlKhMfXZ6y
5cPOUD1v/rIr3EfELGA4I5chD7pZJcPAoBKeM0UiBYAm+HDiHcJNoQKg/ah8dvNc
PzhN6tPxXrF24DComCvxCkDOdUHhttDpfvfuAMXZwG42YXIbWw3WmxRqAxJrJvtz
Bh0SNN3lyhBgT5DHviVM6lXm1QKBgQDFMqTZt9JDeXxvYHGD419caMyiBlcCAddA
H6LBY7IC4kctpoM4IinVmpa+SamX2smf3ggbdtXKgvr/ZfVl0b+3UVg+bTljWW0W
PNVHMhsALziBOv7IpOR7D07G3I1WWel8+PTy78Ix8HajBn27xmNDjdpti76ycd+1
gU06fX6KlQKBgQC6f0Gepyku34LeX88DPXOxg5+Btm/tpeAiYAbuEd4qBbLEV54K
83CpdMpi3BSMN20Wf9misfhNlDFsOdiFboUynURFU3zsrHWl3d2+vYig9jcrlod1
VJh+KpkIdm/cNTpCaKAKBf/hXNLr1izcq2bdPKDWJcPbV3VMVH44Qe532QKBgEWN
Tj2IKz4nPC9gWclFyd2jDQHcsJWBprT0M4h4LFH+E1LTlxaWXiD7zE1DV/C6d0DO
pBdju5YYyoSIJpyJ9U+n/jLOfV5ALUyZmjPpRUK0ZP6Xm0OTfQ62YHedVLBvN/4f
JO4GiHzqrj1jzbcMCvjJsI/QqSrxJRE0kNOfbaFdAoGBAI1qqAyA4oxaeyZBytj5
ecrpK2ifTBgtkyhK2hEpn+v70Fyte9wcHVb0UpzOAwGqHOOjw1qEm5ASExpU2A/z
1yd8CO1qGCnlLO9CaODs5MMJPDEqcbqQZdzAhJ0DkA04nhVENgfbnjIRpm0t/6mC
fK0dJTzJmRbiqgn8UWs9ZkpP
-----END PRIVATE KEY-----
"#;

    /// A CA file holding the server certificate.
    fn fixture_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("platform-net-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The CA file holding the server certificate. Written once: the tests
    /// run in parallel.
    fn ca_file() -> std::path::PathBuf {
        static PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        PATH.get_or_init(|| {
            let path = fixture_dir().join("ca.pem");
            let cert = SERVER_PEM
                .split("-----BEGIN PRIVATE KEY-----")
                .next()
                .unwrap();
            std::fs::write(&path, cert).unwrap();
            path
        })
        .clone()
    }

    /// The certificate and key file the server loads.
    fn server_pem_file() -> std::path::PathBuf {
        static PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        PATH.get_or_init(|| {
            let path = fixture_dir().join("server.pem");
            std::fs::write(&path, SERVER_PEM).unwrap();
            path
        })
        .clone()
    }

    #[test]
    fn tls_round_trips_over_loopback() {
        let pem = server_pem_file();
        let acceptor = TlsAcceptor::new(pem.to_str().unwrap(), "").unwrap();
        let ca = ca_file();
        let connector = TlsConnector::new(ca.to_str().unwrap()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut tls = acceptor.accept(stream).unwrap();
            let mut request = [0u8; 4];
            tls.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
            tls.write_all(b"pong").unwrap();
        });

        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut tls = connector.connect(stream, "localhost").unwrap();
        tls.write_all(b"ping").unwrap();
        let mut reply = [0u8; 4];
        tls.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"pong");
        server.join().unwrap();
    }

    #[test]
    fn wss_websocket_round_trips() {
        use crate::http::Headers;
        use crate::websocket::{Message, WebSocket};

        let pem = server_pem_file();
        let acceptor = TlsAcceptor::new(pem.to_str().unwrap(), "").unwrap();
        let ca = ca_file();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut websocket = WebSocket::accept_tls(stream, &acceptor).unwrap();
            match websocket.recv().unwrap() {
                Message::Text(text) => assert_eq!(text, "hello"),
                other => panic!("expected text, got {other:?}"),
            }
            websocket.send_text("world").unwrap();
        });

        let mut websocket = WebSocket::connect_secure_with_headers(
            &format!("wss://localhost:{port}/"),
            &[],
            &Headers::new(),
            ca.to_str().unwrap(),
        )
        .unwrap();
        websocket.send_text("hello").unwrap();
        match websocket.recv().unwrap() {
            Message::Text(text) => assert_eq!(text, "world"),
            other => panic!("expected text, got {other:?}"),
        }
        server.join().unwrap();
    }

    #[test]
    fn https_round_trips() {
        use crate::http::Connection;
        use crate::ip::Endpoint;

        let pem = server_pem_file();
        let acceptor = TlsAcceptor::new(pem.to_str().unwrap(), "").unwrap();
        let ca = ca_file();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut tls = acceptor.accept(stream).unwrap();
            // Read the request head.
            let mut head = Vec::new();
            loop {
                let mut byte = [0u8; 1];
                tls.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
                .unwrap();
        });

        let mut connection = Connection::new();
        connection
            .connect_tls(
                "localhost",
                Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap(),
                ca.to_str().unwrap(),
            )
            .unwrap();
        let reply = connection
            .request_simple("GET", &format!("https://localhost:{port}/"))
            .unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, b"hi");
        server.join().unwrap();
    }

    #[test]
    fn a_wrong_hostname_fails() {
        let pem = server_pem_file();
        let acceptor = TlsAcceptor::new(pem.to_str().unwrap(), "").unwrap();
        let ca = ca_file();
        let connector = TlsConnector::new(ca.to_str().unwrap()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = acceptor.accept(stream);
        });
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(connector.connect(stream, "wrong.example").is_err());
        server.join().unwrap();
    }
}
