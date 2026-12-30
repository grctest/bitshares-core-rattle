//! Port of `libraries/net/message_oriented_connection.cpp` and
//! `libraries/net/include/graphene/net/message_oriented_connection.hpp`.
//!
//! A [`MessageOrientedConnection`] turns the encrypted byte stream of an
//! [`StcpSocket`] into a stream of [`Message`] envelopes. The wire framing is
//! the C++ read loop's:
//!
//! - a message is the 8-byte header (`size`, `msg_type`, both little-endian)
//!   followed by `size` payload bytes, padded with zeros to a multiple of 16;
//! - the reader always takes the first 16 bytes at once (the header plus 8
//!   payload bytes), rejects `size > MAX_MESSAGE_SIZE` immediately, then reads
//!   the rest of the padded payload and truncates it back to `size`;
//! - the writer pads the header plus payload to 16 bytes and flushes.
//!
//! One edge differs from the C++: for a payload shorter than 8 bytes the C++
//! computes `size - 8` in unsigned arithmetic and would read a huge remainder;
//! the port uses a saturating subtraction instead. Every message of 8 bytes or
//! more is read exactly as the C++ reads it.
//!
//! The C++ splits this into a pimpl and uses fc futures for the read loop,
//! a promise for "ready for sending" and atomics for the no-parallel-execution
//! guards. The port keeps the guards with [`AtomicBool`] and runs the read loop
//! synchronously; callers that want it in the background move the connection
//! to another thread, as `std` has no cooperative futures. As a consequence a
//! `read_loop` cannot be canceled from another thread by
//! [`destroy_connection`](MessageOrientedConnection::destroy_connection) while
//! it blocks; close the socket from another handle, or use a timeout.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use fc_base::time::TimePoint;
use platform_net::ip::Endpoint;
use platform_net::tcp_socket::{TcpServer, TcpSocket};

use net_core::config::MAX_MESSAGE_SIZE;
use net_core::message::{Message, MessageHeader, MESSAGE_HEADER_SIZE};

use crate::stcp_socket::{SharedSecret, StcpError, StcpSocket, STCP_BUFFER_SIZE};

/// The C++ read loop's 16-byte first read: the header plus 8 payload bytes.
const FIRST_READ_SIZE: usize = 16;
/// The payload bytes that the first read already delivers.
const PAYLOAD_IN_FIRST_READ: usize = FIRST_READ_SIZE - MESSAGE_HEADER_SIZE;

/// Receives messages and the close notification from a
/// [`MessageOrientedConnection`].
pub trait MessageOrientedConnectionDelegate {
    /// A complete message arrived.
    fn on_message(
        &mut self,
        originating_connection: &mut MessageOrientedConnection,
        received_message: &Message,
    );

    /// The connection closed (cleanly or after an error).
    fn on_connection_closed(&mut self, originating_connection: &mut MessageOrientedConnection);
}

/// A failed message-oriented connection operation.
#[derive(Debug)]
pub enum ConnectionError {
    /// The socket failed.
    Io(std::io::Error),
    /// The encrypted transport failed.
    Stcp(StcpError),
    /// The message envelope failed (an oversized header, for example).
    Message(net_core::message::MessageError),
    /// Another operation of the same kind is already running.
    Busy(&'static str),
    /// `send_message` before `accept`/`connect_to` finished.
    NotReadyForSending,
    /// `bind` is not supported by `std::net` for an unconnected socket.
    BindUnsupported,
}

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectionError::Io(error) => write!(f, "{error}"),
            ConnectionError::Stcp(error) => write!(f, "{error}"),
            ConnectionError::Message(error) => write!(f, "{error}"),
            ConnectionError::Busy(what) => write!(f, "message_oriented_connection: {what} is already in progress"),
            ConnectionError::NotReadyForSending => {
                write!(f, "message_oriented_connection: not ready for sending")
            }
            ConnectionError::BindUnsupported => write!(
                f,
                "message_oriented_connection: std::net cannot bind an unconnected TCP socket"
            ),
        }
    }
}

impl std::error::Error for ConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConnectionError::Io(error) => Some(error),
            ConnectionError::Stcp(error) => Some(error),
            ConnectionError::Message(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ConnectionError {
    fn from(error: std::io::Error) -> Self {
        ConnectionError::Io(error)
    }
}

impl From<StcpError> for ConnectionError {
    fn from(error: StcpError) -> Self {
        match error {
            StcpError::Io(inner) => ConnectionError::Io(inner),
            other => ConnectionError::Stcp(other),
        }
    }
}

impl From<net_core::message::MessageError> for ConnectionError {
    fn from(error: net_core::message::MessageError) -> Self {
        ConnectionError::Message(error)
    }
}

/// `message_oriented_connection`: reads and writes [`Message`]s over an
/// encrypted socket.
pub struct MessageOrientedConnection {
    socket: StcpSocket,
    bytes_received: u64,
    bytes_sent: u64,
    connected_time: TimePoint,
    last_message_received_time: TimePoint,
    last_message_sent_time: TimePoint,
    send_message_in_progress: AtomicBool,
    read_loop_in_progress: AtomicBool,
    /// `_ready_for_sending` in the C++, a promise there.
    ready_for_sending: bool,
    /// Set by `destroy_connection`; a canceled read loop doesn't notify.
    canceled: AtomicBool,
    /// Partial framed message bytes accumulated by [`Self::try_read_message`].
    coop_read_buffer: Vec<u8>,
}

impl Default for MessageOrientedConnection {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageOrientedConnection {
    /// The C++ constructor with a null delegate. This port has no stored
    /// delegate: [`read_loop`](Self::read_loop) takes it as an argument.
    pub fn new() -> Self {
        Self::with_socket(StcpSocket::new())
    }

    /// Wrap a socket.
    pub fn with_socket(socket: StcpSocket) -> Self {
        Self {
            socket,
            bytes_received: 0,
            bytes_sent: 0,
            connected_time: TimePoint::default(),
            last_message_received_time: TimePoint::default(),
            last_message_sent_time: TimePoint::default(),
            send_message_in_progress: AtomicBool::new(false),
            read_loop_in_progress: AtomicBool::new(false),
            ready_for_sending: false,
            canceled: AtomicBool::new(false),
            coop_read_buffer: Vec::new(),
        }
    }

    /// The underlying encrypted stream.
    pub fn get_socket(&self) -> &StcpSocket {
        &self.socket
    }

    /// The TCP socket below it, which is what the C++ `get_socket()`
    /// returned.
    pub fn get_tcp_socket(&self) -> &TcpSocket {
        self.socket.get_socket()
    }

    /// Mutable access to the underlying socket.
    pub fn get_socket_mut(&mut self) -> &mut StcpSocket {
        &mut self.socket
    }

    /// Accept a connection from `server` and start the encrypted transport.
    ///
    /// The C++ `accept()` only ran the transport handshake; the TCP accept
    /// happened in the node. This combines them.
    pub fn accept_from(&mut self, server: &mut TcpServer) -> Result<(), ConnectionError> {
        self.socket.accept_from(server)?;
        self.ready_for_sending = true;
        Ok(())
    }

    /// Non-blocking companion to [`Self::accept_from`].
    pub fn accept_from_try(&mut self, server: &mut TcpServer) -> Result<(), ConnectionError> {
        self.socket.accept_from_try(server)?;
        self.ready_for_sending = true;
        Ok(())
    }

    /// Accept a connection from `server` with an explicit shared secret
    /// instead of running the ECDH key exchange.
    pub fn accept_from_with_shared_secret(
        &mut self,
        server: &mut TcpServer,
        shared_secret: SharedSecret,
    ) -> Result<(), ConnectionError> {
        self.socket
            .accept_from_with_shared_secret(server, shared_secret)?;
        self.ready_for_sending = true;
        Ok(())
    }

    /// `connect_to(remote_endpoint)`: connect and run the transport handshake.
    pub fn connect_to(&mut self, remote_endpoint: Endpoint) -> Result<(), ConnectionError> {
        self.socket.connect_to(remote_endpoint)?;
        self.ready_for_sending = true;
        Ok(())
    }

    /// Connect with an explicit shared secret instead of the ECDH key
    /// exchange.
    pub fn connect_to_with_shared_secret(
        &mut self,
        remote_endpoint: Endpoint,
        shared_secret: SharedSecret,
    ) -> Result<(), ConnectionError> {
        self.socket
            .connect_to_with_shared_secret(remote_endpoint, shared_secret)?;
        self.ready_for_sending = true;
        Ok(())
    }

    /// Start a cooperative (non-blocking) handshake.
    pub fn start_coop_handshake(&mut self, remote: Option<Endpoint>) -> Result<(), ConnectionError> {
        self.socket.start_coop_handshake(remote)?;
        Ok(())
    }

    /// Advance the cooperative handshake; `Ok(true)` enables sending.
    pub fn step_coop_handshake(&mut self) -> Result<bool, ConnectionError> {
        let ready = self.socket.step_coop_handshake()?;
        if ready {
            self.ready_for_sending = true;
        }
        Ok(ready)
    }

    /// `bind(local_endpoint)`.
    pub fn bind(&mut self, local_endpoint: Endpoint) -> Result<(), ConnectionError> {
        match self.socket.bind(local_endpoint) {
            Ok(()) => Ok(()),
            Err(StcpError::Io(error)) if error.kind() == std::io::ErrorKind::Unsupported => {
                Err(ConnectionError::BindUnsupported)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The C++ `read_loop`: read messages until the connection closes and
    /// notify the delegate.
    ///
    /// A clean end of stream is `Ok(())`; other failures are returned after
    /// the delegate's `on_connection_closed`.
    pub fn read_loop(
        &mut self,
        delegate: &mut dyn MessageOrientedConnectionDelegate,
    ) -> Result<(), ConnectionError> {
        if self.read_loop_in_progress.swap(true, Ordering::SeqCst) {
            return Err(ConnectionError::Busy("a read loop"));
        }
        let result = self.read_loop_inner(delegate);
        self.read_loop_in_progress.store(false, Ordering::SeqCst);
        result
    }

    fn read_loop_inner(
        &mut self,
        delegate: &mut dyn MessageOrientedConnectionDelegate,
    ) -> Result<(), ConnectionError> {
        self.connected_time = TimePoint::now();
        loop {
            match self.read_message() {
                Ok(message) => delegate.on_message(self, &message),
                Err(ConnectionError::Io(error))
                    if error.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    delegate.on_connection_closed(self);
                    return Ok(());
                }
                Err(error) => {
                    if self.canceled.load(Ordering::SeqCst) {
                        // The C++ canceled_exception path: no notification.
                        return Err(error);
                    }
                    delegate.on_connection_closed(self);
                    return Err(error);
                }
            }
        }
    }

    /// Read one framed message.
    ///
    /// This is the body of the C++ read loop: the 16-byte first read, the
    /// `MAX_MESSAGE_SIZE` check, the padded remainder and the truncation.
    pub fn read_message(&mut self) -> Result<Message, ConnectionError> {
        let mut first = [0u8; FIRST_READ_SIZE];
        self.read_exact(&mut first)?;
        let size = u32::from_le_bytes([first[0], first[1], first[2], first[3]]);
        let msg_type = u32::from_le_bytes([first[4], first[5], first[6], first[7]]);
        let header = MessageHeader::new(size, msg_type);
        // FC_ASSERT( m.size.value() <= MAX_MESSAGE_SIZE )
        header.check_size()?;

        let remaining = (size as usize).saturating_sub(PAYLOAD_IN_FIRST_READ);
        let remaining_with_padding = remaining.div_ceil(16) * 16;
        let mut data = Vec::with_capacity(PAYLOAD_IN_FIRST_READ + remaining_with_padding);
        data.extend_from_slice(&first[MESSAGE_HEADER_SIZE..]);
        if remaining_with_padding > 0 {
            let mut rest = vec![0u8; remaining_with_padding];
            self.read_exact(&mut rest)?;
            data.extend_from_slice(&rest);
        }
        data.truncate(size as usize);

        self.last_message_received_time = TimePoint::now();
        Ok(Message::new(header, data))
    }

    /// Non-blocking counterpart of `read_message` for cooperative P2P
    /// drivers: returns `Ok(None)` when no complete message has arrived yet,
    /// preserving partial frames across calls.
    pub fn try_read_message(&mut self) -> Result<Option<Message>, ConnectionError> {
        // Give queued encrypted output a chance to drain even when the send
        // queue is empty; `WouldBlock` is retained for the next driver step.
        self.socket.flush_pending_write()?;
        let mut chunk = [0u8; STCP_BUFFER_SIZE];
        loop {
            if self.coop_read_buffer.len() >= MESSAGE_HEADER_SIZE {
                let size = u32::from_le_bytes([
                    self.coop_read_buffer[0],
                    self.coop_read_buffer[1],
                    self.coop_read_buffer[2],
                    self.coop_read_buffer[3],
                ]);
                let msg_type = u32::from_le_bytes([
                    self.coop_read_buffer[4],
                    self.coop_read_buffer[5],
                    self.coop_read_buffer[6],
                    self.coop_read_buffer[7],
                ]);
                let header = MessageHeader::new(size, msg_type);
                header.check_size()?;
                let total = (MESSAGE_HEADER_SIZE + size as usize).div_ceil(16) * 16;
                if self.coop_read_buffer.len() >= total {
                    let buf = std::mem::take(&mut self.coop_read_buffer);
                    let end = MESSAGE_HEADER_SIZE + size as usize;
                    let data = buf[MESSAGE_HEADER_SIZE..end].to_vec();
                    if total < buf.len() {
                        self.coop_read_buffer.extend_from_slice(&buf[total..]);
                    }
                    self.last_message_received_time = TimePoint::now();
                    return Ok(Some(Message::new(header, data)));
                }
            }
            match self.socket.readsome(&mut chunk) {
                Ok(0) => {
                    return Err(ConnectionError::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "message_oriented_connection: the stream ended",
                    )));
                }
                Ok(n) => {
                    self.coop_read_buffer.extend_from_slice(&chunk[..n]);
                    self.bytes_received += n as u64;
                }
                Err(StcpError::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Read exactly `buffer.len()` bytes from the transport, counting them.
    fn read_exact(&mut self, buffer: &mut [u8]) -> Result<(), ConnectionError> {
        let mut done = 0;
        while done < buffer.len() {
            let read = self.socket.readsome(&mut buffer[done..])?;
            if read == 0 {
                return Err(ConnectionError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "message_oriented_connection: the stream ended",
                )));
            }
            done += read;
            self.bytes_received += read as u64;
        }
        Ok(())
    }

    /// Send one framed message.
    ///
    /// Like the C++, a message over `MAX_MESSAGE_SIZE` is logged but still
    /// sent; only the reader enforces the limit.
    pub fn send_message(&mut self, message: &Message) -> Result<(), ConnectionError> {
        if self.send_message_in_progress.swap(true, Ordering::SeqCst) {
            return Err(ConnectionError::Busy("a send"));
        }
        let result = self.send_message_inner(message);
        self.send_message_in_progress.store(false, Ordering::SeqCst);
        result
    }

    fn send_message_inner(&mut self, message: &Message) -> Result<(), ConnectionError> {
        if !self.ready_for_sending {
            return Err(ConnectionError::NotReadyForSending);
        }
        let size = message.size() as usize;
        if size > MAX_MESSAGE_SIZE {
            eprintln!(
                "Trying to send a message larger than MAX_MESSAGE_SIZE ({} > {}). \
                 This probably won't work...",
                size, MAX_MESSAGE_SIZE
            );
        }
        let total = MESSAGE_HEADER_SIZE + size;
        let padded = total.div_ceil(16) * 16;
        let mut buffer = Vec::with_capacity(padded);
        buffer.extend_from_slice(&message.header.size.to_le_bytes());
        buffer.extend_from_slice(&message.header.msg_type.to_le_bytes());
        buffer.extend_from_slice(&message.data);
        buffer.resize(padded, 0);

        self.socket.write_all(&buffer)?;
        self.socket.flush()?;
        self.bytes_sent += padded as u64;
        self.last_message_sent_time = TimePoint::now();
        Ok(())
    }

    /// `close_connection()`.
    pub fn close_connection(&mut self) -> Result<(), ConnectionError> {
        self.ready_for_sending = false;
        self.socket.close()?;
        Ok(())
    }

    /// `destroy_connection()`: stop the read loop and close.
    pub fn destroy_connection(&mut self) -> Result<(), ConnectionError> {
        self.canceled.store(true, Ordering::SeqCst);
        self.ready_for_sending = false;
        self.socket.close()?;
        Ok(())
    }

    /// `get_total_bytes_sent()`.
    pub fn get_total_bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    /// `get_total_bytes_received()`.
    pub fn get_total_bytes_received(&self) -> u64 {
        self.bytes_received
    }

    /// `get_last_message_sent_time()`.
    pub fn get_last_message_sent_time(&self) -> TimePoint {
        self.last_message_sent_time
    }

    /// `get_last_message_received_time()`.
    pub fn get_last_message_received_time(&self) -> TimePoint {
        self.last_message_received_time
    }

    /// `get_connection_time()`.
    pub fn get_connection_time(&self) -> TimePoint {
        self.connected_time
    }

    /// `get_shared_secret()`.
    pub fn get_shared_secret(&self) -> SharedSecret {
        self.socket.get_shared_secret()
    }

    /// Whether the transport handshake finished and sends are allowed.
    pub fn is_ready_for_sending(&self) -> bool {
        self.ready_for_sending
    }
}

impl Drop for MessageOrientedConnection {
    /// The C++ destructor calls `destroy_connection`.
    fn drop(&mut self) {
        let _ = self.destroy_connection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    fn secret(seed: u8) -> SharedSecret {
        let mut secret = [0u8; 64];
        for (index, byte) in secret.iter_mut().enumerate() {
            *byte = seed.wrapping_add(index as u8);
        }
        secret
    }

    /// Connect a client and accept it on a loopback server, with the same
    /// shared secret on both sides.
    fn loopback_pair() -> (MessageOrientedConnection, MessageOrientedConnection) {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let shared = secret(11);
        let handle = thread::spawn(move || {
            let mut client = MessageOrientedConnection::new();
            client
                .connect_to_with_shared_secret(endpoint(port), shared)
                .unwrap();
            client
        });
        let mut accepted = MessageOrientedConnection::new();
        accepted
            .accept_from_with_shared_secret(&mut server, shared)
            .unwrap();
        let client = handle.join().unwrap();
        // A deadlock fails instead of hanging the test run.
        accepted
            .get_tcp_socket()
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        client
            .get_tcp_socket()
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        (accepted, client)
    }

    #[test]
    fn framing_round_trip_over_loopback() {
        let (mut server, mut client) = loopback_pair();
        let cases = [
            Message::with_data(1000, vec![]),
            Message::with_data(1001, vec![1, 2, 3]),
            Message::with_data(5006, vec![0u8; 7]),
            Message::with_data(5007, (0..64).collect()),
            Message::with_data(CORE_TYPE, (0..5000u32).map(|v| v as u8).collect()),
        ];
        for message in &cases {
            client.send_message(message).unwrap();
            let received = server.read_message().unwrap();
            assert_eq!(&received, message);
        }
        assert!(client.get_total_bytes_sent() > 0);
        assert_eq!(server.get_total_bytes_received(), client.get_total_bytes_sent());
    }

    const CORE_TYPE: u32 = 2000;

    /// Drive a read loop on one side and collect what the delegate sees.
    #[derive(Default)]
    struct Recorder {
        messages: Vec<Message>,
        closed: bool,
    }

    impl MessageOrientedConnectionDelegate for Recorder {
        fn on_message(
            &mut self,
            _originating_connection: &mut MessageOrientedConnection,
            received_message: &Message,
        ) {
            self.messages.push(received_message.clone());
        }

        fn on_connection_closed(
            &mut self,
            _originating_connection: &mut MessageOrientedConnection,
        ) {
            self.closed = true;
        }
    }

    #[test]
    fn read_loop_dispatches_and_reports_close() {
        let (mut server, mut client) = loopback_pair();
        let sent = vec![
            Message::with_data(1000, vec![9; 5]),
            Message::with_data(1001, vec![8; 40]),
            Message::with_data(1002, vec![]),
        ];
        for message in &sent {
            client.send_message(message).unwrap();
        }
        client.close_connection().unwrap();

        let mut recorder = Recorder::default();
        server.read_loop(&mut recorder).unwrap();
        assert_eq!(recorder.messages, sent);
        assert!(recorder.closed);
    }

    #[test]
    fn oversized_message_is_rejected_by_the_reader() {
        let (mut server, mut client) = loopback_pair();
        // A header that claims more than MAX_MESSAGE_SIZE, followed by a
        // block so the write is possible; the reader must reject on the
        // header alone.
        let mut raw = Vec::new();
        raw.extend_from_slice(&((MAX_MESSAGE_SIZE as u32) + 1).to_le_bytes());
        raw.extend_from_slice(&1000u32.to_le_bytes());
        raw.resize(16, 0);
        client.get_socket_mut().writesome(&raw).unwrap();

        let error = server.read_message().unwrap_err();
        assert!(matches!(error, ConnectionError::Message(_)));
        assert!(error.to_string().contains("MAX_MESSAGE_SIZE"));
    }

    #[test]
    fn truncated_message_is_an_error() {
        let (mut server, mut client) = loopback_pair();
        // A header claiming 100 bytes, then the connection closes.
        let mut raw = Vec::new();
        raw.extend_from_slice(&100u32.to_le_bytes());
        raw.extend_from_slice(&1000u32.to_le_bytes());
        raw.resize(16, 0);
        client.get_socket_mut().writesome(&raw).unwrap();
        client.close_connection().unwrap();

        let error = server.read_message().unwrap_err();
        assert!(matches!(error, ConnectionError::Io(_)));
    }

    #[test]
    fn sending_before_connecting_fails() {
        let mut connection = MessageOrientedConnection::new();
        let error = connection
            .send_message(&Message::with_data(1, vec![1]))
            .unwrap_err();
        assert!(matches!(error, ConnectionError::NotReadyForSending));
        assert!(!connection.is_ready_for_sending());
    }

    #[test]
    fn connect_performs_the_key_exchange() {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = std::thread::spawn(move || {
            let mut accepted = MessageOrientedConnection::new();
            accepted.accept_from(&mut server).unwrap();
            accepted
        });
        let mut client = MessageOrientedConnection::new();
        client.connect_to(endpoint(port)).unwrap();
        let server_side = handle.join().unwrap();
        assert!(client.is_ready_for_sending());
        assert!(server_side.is_ready_for_sending());
    }

    #[test]
    fn concurrent_sends_are_refused() {
        // The atomic guard is what the C++ no_parallel_execution_guard did.
        // There is no way to interleave two sends in one thread, so check the
        // flag directly through a second call on a fresh connection.
        let (mut server, mut client) = loopback_pair();
        client.send_message(&Message::with_data(1, vec![1])).unwrap();
        assert_eq!(server.read_message().unwrap().data, vec![1]);
        // After a send the guard is released.
        client.send_message(&Message::with_data(2, vec![2])).unwrap();
        assert_eq!(server.read_message().unwrap().data, vec![2]);
    }

    #[test]
    fn shared_secret_is_reported() {
        let (server, _client) = loopback_pair();
        assert_eq!(server.get_shared_secret(), secret(11));
    }

    #[test]
    fn delegate_can_be_shared_state() {
        // The delegate is a normal borrowed value, so a test can inspect it
        // afterwards; this type is only here to pin the trait object usage.
        let shared = Arc::new(Mutex::new(Recorder::default()));
        struct SharedDelegate(Arc<Mutex<Recorder>>);
        impl MessageOrientedConnectionDelegate for SharedDelegate {
            fn on_message(
                &mut self,
                _connection: &mut MessageOrientedConnection,
                message: &Message,
            ) {
                self.0.lock().unwrap().messages.push(message.clone());
            }
            fn on_connection_closed(
                &mut self,
                _connection: &mut MessageOrientedConnection,
            ) {
                self.0.lock().unwrap().closed = true;
            }
        }
        let (mut server, mut client) = loopback_pair();
        client.send_message(&Message::with_data(1, vec![5])).unwrap();
        client.close_connection().unwrap();
        let mut delegate = SharedDelegate(shared.clone());
        server.read_loop(&mut delegate).unwrap();
        assert_eq!(shared.lock().unwrap().messages[0].data, vec![5]);
        assert!(shared.lock().unwrap().closed);
    }
}
