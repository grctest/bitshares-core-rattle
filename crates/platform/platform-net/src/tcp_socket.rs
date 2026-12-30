//! Port of `libraries/fc/src/network/tcp_socket.cpp`,
//! `libraries/fc/include/fc/network/tcp_socket.hpp` and
//! `libraries/fc/include/fc/network/tcp_socket_io_hooks.hpp`.
//!
//! fc's sockets are Boost.Asio sockets driven by fc's cooperative futures:
//! `readsome`/`writesome` start an async operation and block the fiber on a
//! promise. The Rattle port uses [`std::net`] with ordinary blocking sockets,
//! so each of those calls simply blocks the thread. Timeouts, which the C++
//! got from the async machinery, are preserved with
//! [`TcpStream::set_read_timeout`], [`TcpStream::set_write_timeout`] and
//! [`TcpStream::connect_timeout`].
//!
//! `tcp_socket_io_hooks` is ported as an optional [`RateLimitHooks`] handle:
//! reads and writes acquire token-bucket permission from the shared
//! `RateLimitingGroup` before touching the OS socket.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::time::Duration;

use crate::ip::Endpoint;
use crate::rate_limiting::RateLimitHooks;

fn not_connected() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "TCP socket is not open")
}

// Linux x86-64 socket constants and libc calls for the operations `std::net`
// does not expose on an existing stream (unconnected bind, SO_REUSEADDR,
// TCP keepalive, and timed non-blocking connect).
const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const SOCK_CLOEXEC: i32 = 0o2_000_000;
const IPPROTO_TCP: i32 = 6;
const SOL_SOCKET: i32 = 1;
const SO_REUSEADDR: i32 = 2;
const SO_ERROR: i32 = 4;
const SO_KEEPALIVE: i32 = 9;
const TCP_KEEPIDLE: i32 = 4;
const TCP_KEEPINTVL: i32 = 5;
const POLLOUT: i16 = 4;
const EINTR: i32 = 4;
const EINPROGRESS: i32 = 115;
const EALREADY: i32 = 114;
const EISCONN: i32 = 106;

#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: u32,
    sin_zero: [u8; 8],
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    safe fn socket(domain: i32, socket_type: i32, protocol: i32) -> i32;
    safe fn bind(fd: i32, addr: *const c_void, len: u32) -> i32;
    safe fn listen(fd: i32, backlog: i32) -> i32;
    safe fn close(fd: i32) -> i32;
    safe fn connect(fd: i32, addr: *const c_void, len: u32) -> i32;
    safe fn setsockopt(
        fd: i32,
        level: i32,
        name: i32,
        value: *const c_void,
        len: u32,
    ) -> i32;
    safe fn getsockopt(
        fd: i32,
        level: i32,
        name: i32,
        value: *mut c_void,
        len: *mut u32,
    ) -> i32;
    safe fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
    safe fn __errno_location() -> *mut i32;
}

fn last_os_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { *__errno_location() })
}

fn sockaddr_in(endpoint: Endpoint) -> SockAddrIn {
    let address = endpoint.address().octets();
    SockAddrIn {
        sin_family: AF_INET as u16,
        sin_port: endpoint.port().to_be(),
        sin_addr: u32::from_ne_bytes(address),
        sin_zero: [0u8; 8],
    }
}

fn set_sockopt(fd: RawFd, level: i32, name: i32, value: i32) -> io::Result<()> {
    let result = unsafe {
        // @proof.assume: FFI `setsockopt` binding matches Linux semantics — accepted
        // by TL-0009.
        setsockopt(
            fd,
            level,
            name,
            &value as *const i32 as *const c_void,
            core::mem::size_of::<i32>() as u32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(last_os_error())
    }
}

/// Run `attempt` until it does not fail with `EINTR`.
///
/// Syscalls such as `poll` can be interrupted by a signal; the caller must
/// retry with the remaining timeout instead of treating the interruption as
/// a socket error.
fn retry_eintr<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match attempt() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Wait until `fd` is writable, retrying when `poll` is interrupted.
fn poll_writable(fd: RawFd, timeout_millis: i32) -> io::Result<bool> {
    let mut descriptor = PollFd {
        fd,
        events: POLLOUT,
        revents: 0,
    };
    retry_eintr(|| {
        let polled = unsafe {
            // @proof.assume: FFI `poll` binding matches Linux semantics — accepted
            // by TL-0009.
            poll(&mut descriptor, 1, timeout_millis)
        };
        if polled < 0 {
            Err(last_os_error())
        } else {
            Ok(polled != 0)
        }
    })
}

fn raw_connect(fd: RawFd, endpoint: Endpoint) -> io::Result<()> {
    let address = sockaddr_in(endpoint);
    let result = unsafe {
        // @proof.assume: FFI `connect` binding matches Linux semantics — accepted
        // by TL-0009.
        connect(
            fd,
            &address as *const SockAddrIn as *const c_void,
            core::mem::size_of::<SockAddrIn>() as u32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(last_os_error())
    }
}

/// `fc::tcp_socket`: a stream socket with fc's open/read/write surface.
#[derive(Debug, Default)]
pub struct TcpSocket {
    stream: Option<TcpStream>,
    io_hooks: Option<RateLimitHooks>,
    unconnected: bool,
    nonblocking: bool,
}

impl TcpSocket {
    /// The C++ default constructor.
    pub fn new() -> Self {
        Self {
            stream: None,
            io_hooks: None,
            unconnected: false,
            nonblocking: false,
        }
    }

    /// Wrap an already connected stream (an accepted or connected socket).
    pub fn from_stream(stream: TcpStream) -> Self {
        Self {
            stream: Some(stream),
            io_hooks: None,
            unconnected: false,
            nonblocking: false,
        }
    }

    /// Install `rate_limiting_group::add_tcp_socket`: the hooks consulted by
    /// every read and write on this socket.
    pub fn set_io_hooks(&mut self, hooks: Option<RateLimitHooks>) {
        self.io_hooks = hooks;
    }

    /// Remove the rate-limiting hooks (`remove_tcp_socket`).
    pub fn clear_io_hooks(&mut self) {
        self.io_hooks = None;
    }

    /// The installed hooks, when this socket is rate limited.
    pub fn io_hooks(&self) -> Option<&RateLimitHooks> {
        self.io_hooks.as_ref()
    }

    /// `open()`: open an unconnected IPv4 TCP socket.
    ///
    /// Like Boost.Asio's `socket::open`, opening an already open socket is an
    /// error (`AlreadyExists`); close it first to open again.
    pub fn open(&mut self) -> io::Result<()> {
        if self.stream.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "TCP socket is already open",
            ));
        }
        let fd = unsafe {
            // @proof.assume: FFI `socket` binding matches Linux semantics — accepted
            // by TL-0009.
            socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, IPPROTO_TCP)
        };
        if fd < 0 {
            return Err(last_os_error());
        }
        self.stream = Some(unsafe { TcpStream::from_raw_fd(fd) });
        self.unconnected = true;
        self.nonblocking = false;
        Ok(())
    }

    /// `is_open()`.
    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// `eof()`: the C++ returned `!is_open()`, not a peek at the peer.
    pub fn eof(&self) -> bool {
        !self.is_open()
    }

    /// `close()`.
    pub fn close(&mut self) {
        // Dropping the stream closes it.
        self.stream = None;
        self.unconnected = false;
        self.nonblocking = false;
    }

    /// `flush()`: a no-op in the C++, and in [`TcpStream`] as well.
    pub fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Some(stream) => stream.flush(),
            None => Ok(()),
        }
    }

    /// `connect_to(endpoint)`.
    pub fn connect_to(&mut self, remote: Endpoint) -> io::Result<()> {
        self.connect_inner(remote, None)
    }

    /// Connect with a timeout.
    ///
    /// This is an addition: the C++ relied on fc's cooperative scheduling
    /// instead of an OS timeout. It maps to [`TcpStream::connect_timeout`].
    pub fn connect_to_timeout(&mut self, remote: Endpoint, timeout: Duration) -> io::Result<()> {
        self.connect_inner(remote, Some(timeout))
    }

    /// Start a connection without waiting for a slow peer, leaving the stream
    /// non-blocking for cooperative handshake drivers.
    pub fn connect_nonblocking(&mut self, remote: Endpoint) -> io::Result<()> {
        if self.stream.is_some() && !self.unconnected {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "TCP socket is already connected",
            ));
        }
        if self.stream.is_none() {
            self.open()?;
        }
        let fd = {
            let stream = self.open_stream()?;
            stream.set_nonblocking(true)?;
            stream.as_raw_fd()
        };
        self.nonblocking = true;
        let result = raw_connect(fd, remote);
        self.unconnected = false;
        match result {
            Ok(()) => Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(EINPROGRESS) | Some(EALREADY) | Some(EISCONN)
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn connect_inner(&mut self, remote: Endpoint, timeout: Option<Duration>) -> io::Result<()> {
        if self.stream.is_some() && !self.unconnected {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "TCP socket is already connected",
            ));
        }
        if self.stream.is_some() {
            // A bound, unconnected socket: connect the existing descriptor so
            // the local address is preserved.
            let fd = self.open_stream()?.as_raw_fd();
            let target_nonblocking = self.nonblocking;
            match timeout {
                Some(timeout) => {
                    self.open_stream()?.set_nonblocking(true)?;
                    self.nonblocking = true;
                    let result = raw_connect(fd, remote);
                    match result {
                        Ok(()) => {}
                        Err(error)
                            if matches!(
                                error.raw_os_error(),
                                Some(EINPROGRESS) | Some(EALREADY) | Some(EISCONN)
                            ) =>
                        {
                            let started = std::time::Instant::now();
                            loop {
                                if started.elapsed() >= timeout {
                                    self.open_stream()?.set_nonblocking(target_nonblocking)?;
                                    self.nonblocking = target_nonblocking;
                                    return Err(io::Error::new(
                                        io::ErrorKind::TimedOut,
                                        "timed out connecting TCP socket",
                                    ));
                                }
                                let remaining = timeout.saturating_sub(started.elapsed());
                                let millis = remaining.as_millis().min(i32::MAX as u128) as i32;
                                match poll_writable(fd, millis) {
                                    Ok(true) => break,
                                    Ok(false) => {
                                        self.open_stream()?.set_nonblocking(target_nonblocking)?;
                                        self.nonblocking = target_nonblocking;
                                        return Err(io::Error::new(
                                            io::ErrorKind::TimedOut,
                                            "timed out connecting TCP socket",
                                        ));
                                    }
                                    Err(error) => {
                                        self.open_stream()?.set_nonblocking(target_nonblocking)?;
                                        self.nonblocking = target_nonblocking;
                                        return Err(error);
                                    }
                                }
                            }
                            let mut socket_error: i32 = 0;
                            let mut length = core::mem::size_of::<i32>() as u32;
                            let ok = unsafe {
                                // @proof.assume: FFI `getsockopt` binding matches Linux
                                // semantics — accepted by TL-0009.
                                getsockopt(
                                    fd,
                                    SOL_SOCKET,
                                    SO_ERROR,
                                    &mut socket_error as *mut i32 as *mut c_void,
                                    &mut length,
                                )
                            };
                            if ok != 0 {
                                let error = last_os_error();
                                self.open_stream()?.set_nonblocking(target_nonblocking)?;
                                self.nonblocking = target_nonblocking;
                                return Err(error);
                            }
                            if socket_error != 0 {
                                self.open_stream()?.set_nonblocking(target_nonblocking)?;
                                self.nonblocking = target_nonblocking;
                                return Err(io::Error::from_raw_os_error(socket_error));
                            }
                        }
                        Err(error) => {
                            self.open_stream()?.set_nonblocking(target_nonblocking)?;
                            self.nonblocking = target_nonblocking;
                            return Err(error);
                        }
                    }
                    self.open_stream()?.set_nonblocking(target_nonblocking)?;
                    self.nonblocking = target_nonblocking;
                }
                None => raw_connect(fd, remote)?,
            }
            self.unconnected = false;
            return Ok(());
        }
        let address = remote.socket_addr();
        let stream = match timeout {
            Some(timeout) => TcpStream::connect_timeout(&address, timeout)?,
            None => TcpStream::connect(address)?,
        };
        self.stream = Some(stream);
        self.unconnected = false;
        Ok(())
    }

    /// `bind(endpoint)`: bind a previously opened socket to a local address.
    ///
    /// As with Boost.Asio, `bind` requires an open socket; it does not open
    /// one implicitly.
    pub fn bind(&mut self, local: Endpoint) -> io::Result<()> {
        if self.stream.is_some() && !self.unconnected {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "TCP socket is already connected",
            ));
        }
        if self.stream.is_none() {
            return Err(not_connected());
        }
        let fd = self.open_stream()?.as_raw_fd();
        let address = sockaddr_in(local);
        let result = unsafe {
            // @proof.assume: FFI `bind` binding matches Linux semantics — accepted
            // by TL-0009.
            bind(
                fd,
                &address as *const SockAddrIn as *const c_void,
                core::mem::size_of::<SockAddrIn>() as u32,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(last_os_error())
        }
    }

    /// `enable_keep_alives(interval)`: enable TCP keepalive with the given
    /// idle/interval value, or disable it for a zero interval.
    pub fn enable_keep_alives(&mut self, interval: Duration) -> io::Result<()> {
        let fd = self.open_stream()?.as_raw_fd();
        if interval.is_zero() {
            set_sockopt(fd, SOL_SOCKET, SO_KEEPALIVE, 0)
        } else {
            let seconds = interval.as_secs().min(i32::MAX as u64) as i32;
            set_sockopt(fd, SOL_SOCKET, SO_KEEPALIVE, 1)?;
            set_sockopt(fd, IPPROTO_TCP, TCP_KEEPIDLE, seconds)?;
            set_sockopt(fd, IPPROTO_TCP, TCP_KEEPINTVL, seconds)
        }
    }

    /// `set_reuse_address(enable)`.
    pub fn set_reuse_address(&mut self, enable: bool) -> io::Result<()> {
        let fd = self.open_stream()?.as_raw_fd();
        set_sockopt(fd, SOL_SOCKET, SO_REUSEADDR, if enable { 1 } else { 0 })
    }

    /// `remote_endpoint()`.
    pub fn remote_endpoint(&self) -> io::Result<Endpoint> {
        Endpoint::try_from(self.open_stream()?.peer_addr()?)
    }

    /// `local_endpoint()`.
    pub fn local_endpoint(&self) -> io::Result<Endpoint> {
        Endpoint::try_from(self.open_stream()?.local_addr()?)
    }

    /// `readsome(buffer, length)`.
    pub fn readsome(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let hooks = self.io_hooks.clone();
        let nonblocking = self.nonblocking;
        let permitted = match &hooks {
            Some(hooks) if nonblocking => match hooks.try_acquire_read(buffer.len()) {
                Some(permitted) => permitted,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "download rate limit has no tokens yet",
                    ))
                }
            },
            Some(hooks) => hooks.acquire_read(buffer.len()),
            None => buffer.len(),
        };
        if permitted == 0 {
            return Ok(0);
        }
        let result = self.open_stream_mut()?.read(&mut buffer[..permitted]);
        if let Some(hooks) = &hooks {
            match &result {
                Ok(read) => hooks.complete_read(permitted, *read),
                Err(_) => hooks.cancel_read(permitted),
            }
        }
        result
    }

    /// `readsome(shared_ptr<char>, length, offset)` without the shared
    /// ownership: read into `buffer[offset..offset + length]`.
    pub fn readsome_at(
        &mut self,
        buffer: &mut [u8],
        length: usize,
        offset: usize,
    ) -> io::Result<usize> {
        let slice = buffer_range_mut(buffer, length, offset)?;
        self.readsome(slice)
    }

    /// `writesome(buffer, length)`.
    pub fn writesome(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let hooks = self.io_hooks.clone();
        let nonblocking = self.nonblocking;
        let permitted = match &hooks {
            Some(hooks) if nonblocking => match hooks.try_acquire_write(buffer.len()) {
                Some(permitted) => permitted,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "upload rate limit has no tokens yet",
                    ))
                }
            },
            Some(hooks) => hooks.acquire_write(buffer.len()),
            None => buffer.len(),
        };
        if permitted == 0 {
            return Ok(0);
        }
        let result = self.open_stream_mut()?.write(&buffer[..permitted]);
        if let Some(hooks) = &hooks {
            match &result {
                Ok(written) => hooks.complete_write(permitted, *written),
                Err(_) => hooks.cancel_write(permitted),
            }
        }
        result
    }

    /// `writesome(shared_ptr<const char>, length, offset)` without the shared
    /// ownership: write `buffer[offset..offset + length]`.
    pub fn writesome_at(&mut self, buffer: &[u8], length: usize, offset: usize) -> io::Result<usize> {
        let end = offset
            .checked_add(length)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "buffer range overflows"))?;
        let slice = buffer.get(offset..end).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "buffer range out of bounds")
        })?;
        self.writesome(slice)
    }

    /// Set the read timeout, as fc's async waiting implicitly bounded reads.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.open_stream()?.set_read_timeout(timeout)
    }

    /// Set the write timeout.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.open_stream()?.set_write_timeout(timeout)
    }

    /// The current read timeout.
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.open_stream()?.read_timeout()
    }

    /// The current write timeout.
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        self.open_stream()?.write_timeout()
    }

    /// `set_nodelay`, as [`TcpStream::set_nodelay`].
    /// Toggle OS-level non-blocking mode for cooperative I/O drivers.
    pub fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        self.open_stream()?.set_nonblocking(nonblocking)?;
        self.nonblocking = nonblocking;
        Ok(())
    }

    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        self.open_stream()?.set_nodelay(nodelay)
    }

    /// `shutdown(how)`.
    pub fn shutdown(&mut self, how: Shutdown) -> io::Result<()> {
        self.open_stream_mut()?.shutdown(how)
    }

    /// Borrow the underlying stream.
    pub fn stream(&self) -> Option<&TcpStream> {
        self.stream.as_ref()
    }

    /// Mutably borrow the underlying stream.
    pub fn stream_mut(&mut self) -> Option<&mut TcpStream> {
        self.stream.as_mut()
    }

    /// Take the stream out, leaving the socket closed.
    pub fn take_stream(&mut self) -> Option<TcpStream> {
        self.unconnected = false;
        self.nonblocking = false;
        self.stream.take()
    }

    fn open_stream(&self) -> io::Result<&TcpStream> {
        self.stream.as_ref().ok_or_else(not_connected)
    }

    fn open_stream_mut(&mut self) -> io::Result<&mut TcpStream> {
        self.stream.as_mut().ok_or_else(not_connected)
    }
}

fn buffer_range_mut(buffer: &mut [u8], length: usize, offset: usize) -> io::Result<&mut [u8]> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "buffer range overflows"))?;
    buffer
        .get_mut(offset..end)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "buffer range out of bounds"))
}

impl Read for TcpSocket {
    /// `readsome`: one read, like the C++ `async_read_some`.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.readsome(buffer)
    }
}

impl Write for TcpSocket {
    /// `writesome`: one write.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writesome(buffer)
    }

    /// `flush`: a no-op.
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Some(stream) => stream.flush(),
            None => Ok(()),
        }
    }
}

/// `fc::tcp_server`: an accepting socket.
#[derive(Debug, Default)]
pub struct TcpServer {
    listener: Option<TcpListener>,
    reuse_address: Option<bool>,
}

impl TcpServer {
    /// The C++ default constructor (which deferred creating the acceptor).
    pub fn new() -> Self {
        Self {
            listener: None,
            reuse_address: None,
        }
    }

    /// `close()`.
    pub fn close(&mut self) {
        self.listener = None;
    }

    /// `accept(socket)`: block until a connection arrives, then store it in
    /// `socket`.
    pub fn accept(&mut self, socket: &mut TcpSocket) -> io::Result<()> {
        let (stream, _peer) = self.listener_ref()?.accept()?;
        socket.stream = Some(stream);
        socket.unconnected = false;
        socket.nonblocking = false;
        Ok(())
    }

    /// `try_accept(socket)`: non-blocking companion to [`Self::accept`] for
    /// cooperative P2P drivers. Returns `WouldBlock` when no peer is waiting;
    /// the accepted stream stays non-blocking so the cooperative handshake
    /// and message loops never block the driver thread.
    pub fn try_accept(&mut self, socket: &mut TcpSocket) -> io::Result<()> {
        let listener = self.listener_ref()?;
        listener.set_nonblocking(true)?;
        let result = listener.accept();
        let _ = listener.set_nonblocking(false);
        let (stream, _peer) = result?;
        stream.set_nonblocking(true)?;
        socket.stream = Some(stream);
        socket.unconnected = false;
        socket.nonblocking = true;
        Ok(())
    }

    /// `set_reuse_address(enable)`.
    pub fn set_reuse_address(&mut self, enable: bool) {
        self.reuse_address = Some(enable);
        if let Some(listener) = &self.listener {
            let _ = set_sockopt(
                listener.as_raw_fd(),
                SOL_SOCKET,
                SO_REUSEADDR,
                if enable { 1 } else { 0 },
            );
        }
    }

    /// `listen(port)`: bind `0.0.0.0:port` and listen.
    pub fn listen(&mut self, port: u16) -> io::Result<()> {
        self.listen_endpoint(Endpoint::new(crate::ip::Address::default(), port))
    }

    /// `listen(endpoint)`: bind and listen. The C++ overloaded `listen`.
    ///
    /// Listening on a server that is already listening is an error; close it
    /// first to listen again, as Boost.Asio does on an already bound acceptor.
    pub fn listen_endpoint(&mut self, endpoint: Endpoint) -> io::Result<()> {
        if self.listener.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "TCP server is already listening",
            ));
        }
        let fd = unsafe {
            // @proof.assume: FFI `socket` binding matches Linux semantics — accepted
            // by TL-0009.
            socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, IPPROTO_TCP)
        };
        if fd < 0 {
            return Err(last_os_error());
        }
        // The C++ sets the reuse option on the acceptor before bind; once a
        // listener is bound, changing SO_REUSEADDR does not affect the
        // existing binding.
        if let Some(enable) = self.reuse_address {
            if let Err(error) = set_sockopt(
                fd,
                SOL_SOCKET,
                SO_REUSEADDR,
                if enable { 1 } else { 0 },
            ) {
                unsafe {
                    close(fd);
                }
                return Err(error);
            }
        }
        let address = sockaddr_in(endpoint);
        let bind_result = unsafe {
            bind(
                fd,
                &address as *const SockAddrIn as *const c_void,
                core::mem::size_of::<SockAddrIn>() as u32,
            )
        };
        if bind_result != 0 {
            let error = last_os_error();
            unsafe {
                close(fd);
            }
            return Err(error);
        }
        let listen_result = unsafe {
            // @proof.assume: FFI `listen` binding matches Linux semantics — accepted
            // by TL-0009.
            listen(fd, 256)
        };
        if listen_result != 0 {
            let error = last_os_error();
            unsafe {
                close(fd);
            }
            return Err(error);
        }
        self.listener = Some(unsafe { TcpListener::from_raw_fd(fd) });
        Ok(())
    }

    /// `get_local_endpoint()`.
    pub fn get_local_endpoint(&self) -> io::Result<Endpoint> {
        Endpoint::try_from(self.listener_ref()?.local_addr()?)
    }

    /// `get_port()`.
    pub fn get_port(&self) -> io::Result<u16> {
        Ok(self.get_local_endpoint()?.port())
    }

    /// Borrow the underlying listener.
    pub fn listener(&self) -> Option<&TcpListener> {
        self.listener.as_ref()
    }

    fn listener_ref(&self) -> io::Result<&TcpListener> {
        self.listener
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "TCP server is not listening"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    fn loopback_endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    #[test]
    fn loopback_connect_accept_read_write() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        assert_ne!(port, 0);

        let client = thread::spawn(move || {
            let mut socket = TcpSocket::new();
            socket
            .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
            .unwrap();
            socket.write_all(b"ping").unwrap();
            let mut reply = [0u8; 4];
            socket.read_exact(&mut reply).unwrap();
            assert_eq!(&reply, b"pong");
            socket.local_endpoint().unwrap()
        });

        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        assert!(accepted.is_open());
        assert!(!accepted.eof());
        let mut request = [0u8; 4];
        accepted.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"ping");
        accepted.write_all(b"pong").unwrap();
        let remote = accepted.remote_endpoint().unwrap();

        let client_local = client.join().unwrap();
        assert_eq!(client_local.address().to_string(), "127.0.0.1");
        assert_eq!(remote, client_local);
        accepted.shutdown(Shutdown::Both).unwrap();
    }

    #[test]
    fn open_twice_fails_and_close_allows_reopen() {
        let mut socket = TcpSocket::new();
        socket.open().unwrap();
        assert_eq!(
            socket.open().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        socket.close();
        assert!(!socket.is_open());
        socket.open().unwrap();
        assert!(socket.is_open());
    }

    #[test]
    fn bind_requires_an_open_socket() {
        let mut socket = TcpSocket::new();
        assert_eq!(
            socket
                .bind(loopback_endpoint(0))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        socket.open().unwrap();
        socket.bind(loopback_endpoint(0)).unwrap();
        assert_ne!(socket.local_endpoint().unwrap().port(), 0);
    }

    #[test]
    fn listener_rejects_a_second_listen_and_relists_after_close() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        assert_eq!(
            server
                .listen_endpoint(loopback_endpoint(0))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        // The first listener is still usable.
        assert_ne!(server.get_port().unwrap(), 0);
        server.close();
        assert_eq!(
            server.get_port().unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        assert_ne!(server.get_port().unwrap(), 0);
    }

    #[test]
    fn nonblocking_accept_and_connect_sockets_stay_nonblocking() {
        let mut server = TcpServer::default();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let mut client = TcpSocket::new();
        client.connect_nonblocking(loopback_endpoint(port)).unwrap();
        // Connecting again on the same socket reports an English state error
        // without blocking.
        assert_eq!(
            client
                .connect_nonblocking(loopback_endpoint(port))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut accepted = TcpSocket::default();
        let mut tries = 0;
        loop {
            match server.try_accept(&mut accepted) {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    tries += 1;
                    assert!(tries < 1000, "connect was never accepted");
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("try_accept failed: {error}"),
            }
        }
        // Both sides report WouldBlock when no bytes are available.
        let mut byte = [0u8; 1];
        for socket in [&mut client, &mut accepted] {
            let error = socket.readsome(&mut byte).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn connect_timeout_reaches_a_listening_server() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();

        let mut client = TcpSocket::new();
        client
            .connect_to_timeout(loopback_endpoint(port), Duration::from_secs(5))
            .unwrap();
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        assert_eq!(client.remote_endpoint().unwrap(), accepted.local_endpoint().unwrap());
    }

    #[test]
    fn read_timeout_is_reported() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = thread::spawn(move || {
            let mut socket = TcpSocket::new();
            socket
            .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
            .unwrap();
            // Hold the connection open without writing.
            thread::sleep(Duration::from_millis(300));
        });

        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        accepted
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        // Linux rounds the timeout up to its timer granularity, so
        // read_timeout() may report slightly more than was asked for.
        let timeout = accepted.read_timeout().unwrap().unwrap();
        assert!(
            timeout >= Duration::from_millis(50) && timeout <= Duration::from_millis(200),
            "unexpected timeout: {timeout:?}"
        );
        let mut byte = [0u8; 1];
        let error = accepted.readsome(&mut byte).unwrap_err();
        assert!(
            matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut),
            "unexpected error: {error}"
        );
        handle.join().unwrap();
    }

    #[test]
    fn accept_before_listen_fails() {
        let mut server = TcpServer::new();
        let mut socket = TcpSocket::new();
        assert_eq!(
            server.accept(&mut socket).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
    }

    #[test]
    fn double_connect_fails() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let mut socket = TcpSocket::new();
        socket
            .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
            .unwrap();
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        assert_eq!(
            socket.connect_to(loopback_endpoint(port)).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn bound_socket_connect_uses_its_local_endpoint() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let mut client = TcpSocket::new();
        client.open().unwrap();
        client.set_reuse_address(true).unwrap();
        client
            .bind(Endpoint::from_string("127.0.0.1:0").unwrap())
            .unwrap();
        let local_before = client.local_endpoint().unwrap();
        assert_ne!(local_before.port(), 0);
        client
            .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
            .unwrap();
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        assert_eq!(accepted.remote_endpoint().unwrap(), local_before);
    }

    fn get_sockopt(fd: RawFd, level: i32, name: i32) -> i32 {
        let mut value: i32 = 0;
        let mut length = core::mem::size_of::<i32>() as u32;
        let ok = unsafe {
            getsockopt(
                fd,
                level,
                name,
                &mut value as *mut i32 as *mut c_void,
                &mut length,
            )
        };
        assert_eq!(ok, 0, "getsockopt failed: {}", last_os_error());
        value
    }

    #[test]
    fn reuse_address_and_keepalive_options_apply() {
        let mut socket = TcpSocket::new();
        assert_eq!(
            socket.set_reuse_address(true).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        socket.open().unwrap();
        socket.set_reuse_address(true).unwrap();
        let fd = socket.stream().unwrap().as_raw_fd();
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR), 1);
        socket.set_reuse_address(false).unwrap();
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR), 0);

        socket.enable_keep_alives(Duration::from_secs(5)).unwrap();
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_KEEPALIVE), 1);
        assert_eq!(get_sockopt(fd, IPPROTO_TCP, TCP_KEEPIDLE), 5);
        assert_eq!(get_sockopt(fd, IPPROTO_TCP, TCP_KEEPINTVL), 5);
        socket.enable_keep_alives(Duration::ZERO).unwrap();
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_KEEPALIVE), 0);
    }

    #[test]
    fn listener_sets_reuse_address_before_bind() {
        for enabled in [true, false] {
            let mut server = TcpServer::new();
            server.set_reuse_address(enabled);
            server.listen_endpoint(loopback_endpoint(0)).unwrap();
            let fd = server.listener().unwrap().as_raw_fd();
            assert_eq!(
                get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR),
                if enabled { 1 } else { 0 }
            );
        }
    }

    #[test]
    fn listener_can_change_reuse_address_after_listen() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let fd = server.listener().unwrap().as_raw_fd();
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR), 0);
        server.set_reuse_address(true);
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR), 1);
        server.set_reuse_address(false);
        assert_eq!(get_sockopt(fd, SOL_SOCKET, SO_REUSEADDR), 0);
    }

    #[test]
    fn connect_nonblocking_connects_to_a_listener() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let mut client = TcpSocket::new();
        client
            .connect_nonblocking(loopback_endpoint(port))
            .unwrap();
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        // Wait for the connection to complete, then verify the socket is
        // usable for ordinary I/O.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut written = false;
        while std::time::Instant::now() < deadline {
            match client.write(b"x") {
                Ok(1) => {
                    written = true;
                    break;
                }
                Ok(_) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("connect write failed: {error}"),
            }
        }
        assert!(written, "nonblocking connect never became writable");
        let mut byte = [0u8; 1];
        accepted.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [b'x']);
    }

    #[test]
    fn try_accept_keeps_the_stream_nonblocking() {
        let mut server = TcpServer::default();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let endpoint = server.get_local_endpoint().unwrap();
        let mut client = TcpSocket::new();
        client.connect_to(endpoint).unwrap();
        let mut accepted = TcpSocket::default();
        server.try_accept(&mut accepted).unwrap();
        // No bytes yet: a non-blocking stream reports WouldBlock instead of
        // blocking the driver thread.
        let mut byte = [0u8; 1];
        let error = accepted.readsome(&mut byte).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        client.write_all(b"z").unwrap();
        let mut read = 0usize;
        while read == 0 {
            match accepted.readsome(&mut byte) {
                Ok(n) => read = n,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("try_accept read failed: {error}"),
            }
        }
        assert_eq!(byte, [b'z']);
    }

    #[test]
    fn retry_eintr_repeats_interrupted_calls_only() {
        let mut attempts = 0;
        let value = retry_eintr(|| {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(attempts)
            }
        })
        .unwrap();
        assert_eq!(value, 3);
        assert_eq!(attempts, 3);

        let mut other_attempts = 0;
        let error = retry_eintr::<()>(|| {
            other_attempts += 1;
            Err(io::Error::from(io::ErrorKind::ConnectionReset))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(other_attempts, 1);
    }

    #[test]
    fn connect_timeout_reports_a_listening_server() {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback_endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let mut client = TcpSocket::new();
        client.open().unwrap();
        client
            .connect_to_timeout(loopback_endpoint(port), Duration::from_millis(500))
            .unwrap();
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        assert_eq!(
            client.remote_endpoint().unwrap(),
            accepted.local_endpoint().unwrap()
        );
        // The socket is back in blocking mode after a successful timed
        // connect and can be used normally.
        let mut tools = TcpSocket::from_stream(client.take_stream().unwrap());
        tools.write_all(b"ok").unwrap();
        let mut buffer = [0u8; 2];
        accepted.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"ok");
    }

    #[test]
    fn nonblocking_rate_limit_returns_would_block_without_sleeping() {
        use crate::rate_limiting::RateLimitingGroup;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_accepted, _) = listener.accept().unwrap();
        let mut socket = TcpSocket::from_stream(stream);
        socket.set_nonblocking(true).unwrap();
        let mut group = RateLimitingGroup::new(1000, 1000, 1);
        socket.set_io_hooks(Some(group.hooks()));
        let started = std::time::Instant::now();
        // Consume the initial 1000-byte burst.
        let written = socket.write(&vec![3u8; 1000]).unwrap();
        assert!(written > 0);
        let error = socket.write(&[4u8; 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(started.elapsed() < Duration::from_millis(100));
        let _ = group.get_actual_upload_rate(crate::rate_limiting::now_micros());
    }

    #[test]
    fn readsome_at_checks_the_range() {
        let mut socket = TcpSocket::new();
        let mut buffer = [0u8; 4];
        assert_eq!(
            socket.readsome_at(&mut buffer, 2, 3).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            socket.writesome_at(&buffer, usize::MAX, 1).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        // With no stream, a valid range reports NotConnected.
        assert_eq!(
            socket.readsome_at(&mut buffer, 2, 1).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
    }
}

#[cfg(test)]
mod cooperative_accept_tests {
    use super::*;

    #[test]
    fn try_accept_reports_would_block_when_no_peer_is_waiting() {
        let mut server = TcpServer::default();
        server.listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap()).unwrap();
        let mut socket = TcpSocket::default();
        let err = server.try_accept(&mut socket).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn try_accept_accepts_a_connecting_peer() {
        let mut server = TcpServer::default();
        server.listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap()).unwrap();
        let endpoint = server.get_local_endpoint().unwrap();
        let mut client = TcpSocket::default();
        client.connect_to(endpoint).unwrap();
        let mut accepted = TcpSocket::default();
        server.try_accept(&mut accepted).unwrap();
        assert!(accepted.is_open());
        // The accepted cooperative socket is non-blocking.
        let mut byte = [0u8; 1];
        assert_eq!(
            accepted.readsome(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn rate_limit_hooks_throttle_writes() {
        use crate::rate_limiting::RateLimitingGroup;
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut socket = TcpSocket::new();
        let mut group = RateLimitingGroup::new(1000, 1000, 1);
        socket.set_io_hooks(Some(group.hooks()));
        socket
            .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
            .unwrap();
        let (_accepted, _) = listener.accept().unwrap();
        // 1000-byte initial burst plus 200 bytes at 1000 B/s => about 200 ms.
        let started = Instant::now();
        socket.write_all(&vec![7u8; 1200]).unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(150),
            "write was not throttled: {elapsed:?}"
        );
        assert!(socket.io_hooks().is_some());
        socket.clear_io_hooks();
        assert!(socket.io_hooks().is_none());
        let _ = group.get_actual_upload_rate(crate::rate_limiting::now_micros());
    }

}
