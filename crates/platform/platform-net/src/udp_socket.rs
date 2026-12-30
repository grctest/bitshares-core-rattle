//! Port of `libraries/fc/src/network/udp_socket.cpp` and
//! `libraries/fc/include/fc/network/udp_socket.hpp`.
//!
//! The C++ socket was a Boost.Asio UDP socket in non-blocking mode, with the
//! async completion wrapped in fc promises, and copies shared one underlying
//! socket through a `shared_ptr`. The Rattle port uses [`std::net::UdpSocket`]
//! in blocking mode and owns the socket: share it through `Rc`/`Arc` where the
//! C++ shared a copy.
//!
//! `std::net` creates a UDP socket already bound, so the C++ sequence
//! `open(); bind(endpoint);` is preserved lazily: [`UdpSocket::open`] only
//! prepares the wrapper, [`UdpSocket::bind`] records the address, and the
//! system socket is created on first I/O (or by any method that needs it).

use std::io;
use std::net::{Ipv4Addr, UdpSocket as StdUdpSocket};

use crate::ip::{Address, Endpoint};

/// `fc::udp_socket`.
#[derive(Debug, Default)]
pub struct UdpSocket {
    socket: Option<StdUdpSocket>,
    bind_addr: Option<Endpoint>,
}

impl UdpSocket {
    /// The C++ default constructor.
    pub fn new() -> Self {
        Self {
            socket: None,
            bind_addr: None,
        }
    }

    /// `open()`.
    ///
    /// The C++ opened a v4 socket and set it non-blocking. Here the socket is
    /// created lazily (see the module documentation) and stays blocking, since
    /// there is no async completion machinery to wait on `would_block`.
    pub fn open(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// `bind(endpoint)`: record the local address, or fail if the system
    /// socket already exists. The C++ could bind an already-open socket.
    pub fn bind(&mut self, endpoint: Endpoint) -> io::Result<()> {
        if self.socket.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "UDP socket already created; std::net binds at creation",
            ));
        }
        self.bind_addr = Some(endpoint);
        Ok(())
    }

    /// `send_to(buffer, length, endpoint)`.
    pub fn send_to(&mut self, buffer: &[u8], to: Endpoint) -> io::Result<usize> {
        self.ensure_socket()?.send_to(buffer, to.socket_addr())
    }

    /// `receive_from(buffer, length, from)`.
    pub fn receive_from(&mut self, buffer: &mut [u8], from: &mut Endpoint) -> io::Result<usize> {
        let (bytes, peer) = self.ensure_socket()?.recv_from(buffer)?;
        *from = Endpoint::try_from(peer)?;
        Ok(bytes)
    }

    /// `connect(endpoint)`.
    pub fn connect(&mut self, endpoint: Endpoint) -> io::Result<()> {
        self.ensure_socket()?.connect(endpoint.socket_addr())
    }

    /// `close()`.
    pub fn close(&mut self) {
        self.socket = None;
    }

    /// `local_endpoint()`.
    pub fn local_endpoint(&mut self) -> io::Result<Endpoint> {
        Endpoint::try_from(self.ensure_socket()?.local_addr()?)
    }

    /// `set_nonblocking`, as [`StdUdpSocket::set_nonblocking`].
    pub fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        self.ensure_socket()?.set_nonblocking(nonblocking)
    }

    /// `set_receive_buffer_size(size)`: `std::net` exposes no socket options.
    pub fn set_receive_buffer_size(&mut self, _size: usize) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "std::net has no SO_RCVBUF setter",
        ))
    }

    /// `set_multicast_enable_loopback(enable)`, as
    /// [`StdUdpSocket::set_multicast_loop_v4`].
    pub fn set_multicast_enable_loopback(&mut self, enable: bool) -> io::Result<()> {
        self.ensure_socket()?.set_multicast_loop_v4(enable)
    }

    /// `set_reuse_address(enable)`: `std::net` exposes no `SO_REUSEADDR`
    /// setter.
    pub fn set_reuse_address(&mut self, _enable: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "std::net has no SO_REUSEADDR setter for UDP sockets",
        ))
    }

    /// `join_multicast_group(address)`, joining on the unspecified interface
    /// as Boost's `join_group` did by default.
    pub fn join_multicast_group(&mut self, address: Address) -> io::Result<()> {
        self.ensure_socket()?
            .join_multicast_v4(&address.ipv4(), &Ipv4Addr::UNSPECIFIED)
    }

    /// Borrow the system socket, if it has been created.
    pub fn socket(&self) -> Option<&StdUdpSocket> {
        self.socket.as_ref()
    }

    /// The endpoint I/O will bind to when the socket is created.
    pub fn bind_addr(&self) -> Option<Endpoint> {
        self.bind_addr
    }

    fn ensure_socket(&mut self) -> io::Result<&mut StdUdpSocket> {
        if self.socket.is_none() {
            let bind_addr = self.bind_addr.unwrap_or_default();
            self.socket = Some(StdUdpSocket::bind(bind_addr.socket_addr())?);
        }
        Ok(self.socket.as_mut().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loopback(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    #[test]
    fn udp_loopback_send_receive() {
        let mut sender = UdpSocket::new();
        sender.open().unwrap();
        sender.bind(loopback(0)).unwrap();
        let sender_addr = sender.local_endpoint().unwrap();
        assert_ne!(sender_addr.port(), 0);

        let mut receiver = UdpSocket::new();
        receiver.open().unwrap();
        receiver.bind(loopback(0)).unwrap();
        let receiver_addr = receiver.local_endpoint().unwrap();

        let sent = sender.send_to(b"hello", receiver_addr).unwrap();
        assert_eq!(sent, 5);

        let mut buffer = [0u8; 16];
        let mut from = Endpoint::default();
        let received = receiver.receive_from(&mut buffer, &mut from).unwrap();
        assert_eq!(&buffer[..received], b"hello");
        assert_eq!(from, sender_addr);
    }

    #[test]
    fn bind_after_socket_creation_is_refused() {
        let mut socket = UdpSocket::new();
        socket.bind(loopback(0)).unwrap();
        let _ = socket.local_endpoint().unwrap(); // creates the system socket
        assert_eq!(
            socket.bind(loopback(0)).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[test]
    fn unsupported_options_report_clearly() {
        let mut socket = UdpSocket::new();
        assert_eq!(
            socket.set_receive_buffer_size(4096).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            socket.set_reuse_address(true).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[test]
    fn connected_socket_keeps_its_local_endpoint() {
        let mut receiver = UdpSocket::new();
        receiver.bind(loopback(0)).unwrap();
        let receiver_addr = receiver.local_endpoint().unwrap();

        let mut sender = UdpSocket::new();
        sender.bind(loopback(0)).unwrap();
        sender.connect(receiver_addr).unwrap();
        let local = sender.local_endpoint().unwrap();
        assert_eq!(local.address().to_string(), "127.0.0.1");
    }
}
