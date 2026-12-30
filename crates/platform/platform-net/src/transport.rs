//! A byte stream that is either a plain TCP socket or a TLS session.
//!
//! The C++ websocket transport is templated over its socket type
//! (`asio_stub_log` vs `asio_tls_stub_log`); this enum is the non-generic
//! equivalent. [`Stream`] implements [`Read`] and [`Write`] and forwards the
//! socket options that the websocket, HTTP and RPC layers use.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::Duration;

use crate::tls::TlsStream;

/// Either a plain TCP stream or a TLS stream over one.
#[derive(Debug)]
pub enum Stream {
    /// A plain TCP connection.
    Tcp(TcpStream),
    /// A TLS session.
    Tls(TlsStream),
}

impl Stream {
    /// Wrap a plain TCP stream.
    pub fn tcp(stream: TcpStream) -> Stream {
        Stream::Tcp(stream)
    }

    /// Whether this is a TLS session.
    pub fn is_tls(&self) -> bool {
        matches!(self, Stream::Tls(_))
    }

    /// The plain TCP stream, when this is not TLS.
    pub fn as_tcp(&self) -> Option<&TcpStream> {
        match self {
            Stream::Tcp(stream) => Some(stream),
            Stream::Tls(_) => None,
        }
    }

    /// The plain TCP stream, mutably, when this is not TLS.
    pub fn as_tcp_mut(&mut self) -> Option<&mut TcpStream> {
        match self {
            Stream::Tcp(stream) => Some(stream),
            Stream::Tls(_) => None,
        }
    }

    /// The TCP stream under the (TLS or plain) connection.
    pub fn tcp_stream(&self) -> &TcpStream {
        match self {
            Stream::Tcp(stream) => stream,
            Stream::Tls(tls) => tls.tcp_stream(),
        }
    }

    /// The peer address.
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.tcp_stream().peer_addr()
    }

    /// The local address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp_stream().local_addr()
    }

    /// Set the read timeout.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.tcp_stream().set_read_timeout(timeout)
    }

    /// Set the write timeout.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.tcp_stream().set_write_timeout(timeout)
    }

    /// The read timeout.
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.tcp_stream().read_timeout()
    }

    /// The write timeout.
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        self.tcp_stream().write_timeout()
    }

    /// Set `TCP_NODELAY`.
    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        self.tcp_stream().set_nodelay(nodelay)
    }

    /// Set the blocking mode of the socket.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.tcp_stream().set_nonblocking(nonblocking)
    }

    /// Look at the next bytes without consuming them.
    ///
    /// For TLS this reads one record into the stream's pending buffer, so the
    /// following read returns those bytes. The socket must be non-blocking
    /// when there may be nothing to read.
    pub fn peek(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(stream) => stream.peek(buffer),
            Stream::Tls(tls) => tls.peek(buffer),
        }
    }

    /// Shut the connection down.
    pub fn shutdown(&mut self, how: Shutdown) -> io::Result<()> {
        match self {
            Stream::Tcp(stream) => stream.shutdown(how),
            Stream::Tls(tls) => tls.tcp_stream().shutdown(how),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(stream) => stream.read(buffer),
            Stream::Tls(tls) => tls.read(buffer),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(stream) => stream.write(buffer),
            Stream::Tls(tls) => tls.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Tcp(stream) => stream.flush(),
            Stream::Tls(tls) => tls.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_plain_stream_reports_its_kind_and_addresses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_accepted, _) = listener.accept().unwrap();
        let stream = Stream::tcp(client);
        assert!(!stream.is_tls());
        assert!(stream.as_tcp().is_some());
        assert_eq!(stream.peer_addr().unwrap().port(), port);
        stream.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        // Linux rounds a timeout up to its timer granularity.
        let timeout = stream.read_timeout().unwrap().unwrap();
        assert!(
            timeout >= Duration::from_millis(10) && timeout <= Duration::from_millis(200),
            "unexpected timeout: {timeout:?}"
        );
    }
}
