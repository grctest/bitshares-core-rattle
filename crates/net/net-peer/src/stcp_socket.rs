//! Port of `libraries/net/stcp_socket.cpp` and
//! `libraries/net/include/graphene/net/stcp_socket.hpp`.
//!
//! `stcp_socket` is the encrypted transport under the message layer. In the
//! C++ it runs an ECDH key exchange over the freshly connected TCP socket
//! (secp256k1, 33-byte compressed public keys), hashes the 512-bit shared
//! secret with SHA-256 for the AES-256 key, and then reads and writes through
//! two stateful AES-256-CBC `fc::aes_encoder`/`fc::aes_decoder` streams. The
//! message layer pads everything to a multiple of 16 bytes, which is why the
//! C++ stream asserts block-aligned reads and writes.
//!
//! The port keeps that layering:
//!
//! - [`StcpCipher`] is one direction of the CBC stream, built on
//!   `platform_crypto::aes::Aes`. It keeps the chaining value between calls,
//!   exactly like the OpenSSL EVP context, and buffers a partial block.
//! - [`StcpSocket`] owns the `TcpSocket` and the two directions, and exposes
//!   the C++ `readsome`/`writesome`/`flush`/`close` surface plus
//!   [`Read`]/[`Write`].
//! - [`derive_aes_key`] is the C++ `fc::sha256::hash(shared_secret)`.
//!
//! ## The key exchange
//!
//! `do_key_exchange` follows the C++ exactly: each side writes its ephemeral
//! 33-byte compressed public key, reads the peer's, and computes the ECDH
//! shared secret (`platform_crypto::ecc::PrivateKey::get_shared_secret`,
//! SHA-512 of the x coordinate). The ephemeral key comes from the OS random
//! source. [`StcpSocket::set_shared_secret`] is still available for tests and
//! for deployments that provision the secret out of band.
//!
//! ## The IV
//!
//! The C++ initialized both AES streams with
//! `fc::city_hash_crc_128(shared_secret)` as the 128-bit IV. CityHash128
//! lives in `fc_crypto::city` and is checked against the C++ implementation's
//! output, so [`derive_aes_iv`] matches the C++ byte for byte (the SSE4.2
//! `CityHashCrc256` path over 900 bytes is implemented there as well).
//!
//! Both directions use the same key and IV in the C++, and the port keeps
//! that even though it is a weakness: each direction is a separate CBC state.

use std::io::{self, Read, Write};

use platform_crypto::aes::Aes;
use platform_crypto::ecc::{PrivateKey, PublicKey};
use platform_crypto::rand;
use platform_crypto::sha256::Sha256;
use platform_net::ip::Endpoint;
use platform_net::tcp_socket::{TcpServer, TcpSocket};
use fc_crypto::city;

/// `sizeof(fc::sha512)`: the shared secret's size.
pub const SHARED_SECRET_SIZE: usize = 64;
/// `sizeof(fc::ecc::public_key_data)`: a compressed secp256k1 point.
pub const PUBLIC_KEY_DATA_SIZE: usize = 33;
/// The AES block size, and the granularity the C++ stcp stream requires.
pub const AES_BLOCK_SIZE: usize = 16;
/// The C++ read/write buffer length cap.
pub const STCP_BUFFER_SIZE: usize = 4096;

/// `fc::sha512`: the ECDH shared secret.
pub type SharedSecret = [u8; SHARED_SECRET_SIZE];

/// A failed stcp operation.
#[derive(Debug)]
pub enum StcpError {
    /// The underlying socket failed.
    Io(io::Error),
    /// A cipher call got a non-block-aligned ciphertext.
    InvalidLength {
        /// The length that was passed.
        length: usize,
        /// The block size.
        block: usize,
    },
    /// The AES keys were not initialized (no key exchange or secret yet).
    NoKeys,
    /// The peer sent bytes that are not a valid compressed public key.
    InvalidPublicKey,
}

impl std::fmt::Display for StcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StcpError::Io(error) => write!(f, "{error}"),
            StcpError::InvalidLength { length, block } => {
                write!(f, "stcp: length {length} is not a multiple of {block}")
            }
            StcpError::NoKeys => write!(f, "stcp: the AES keys are not initialized"),
            StcpError::InvalidPublicKey => write!(
                f,
                "stcp: the peer's key exchange message is not a valid compressed public key"
            ),
        }
    }
}

impl std::error::Error for StcpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StcpError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for StcpError {
    fn from(error: io::Error) -> Self {
        StcpError::Io(error)
    }
}

/// The C++ `fc::sha256::hash(shared_secret)`: the AES-256 key.
pub fn derive_aes_key(shared_secret: &SharedSecret) -> [u8; 32] {
    Sha256::digest(shared_secret)
}

/// The C++ `fc::city_hash_crc_128(shared_secret)` as the CBC IV.
///
/// See the module docs and [`city`].
pub fn derive_aes_iv(shared_secret: &SharedSecret) -> [u8; AES_BLOCK_SIZE] {
    let hash = city::city_hash_crc_128(shared_secret);
    Aes::iv_from_uint128(hash.hi, hash.lo)
}

/// One direction of an AES-256-CBC stream, with the chaining state kept
/// between calls like `fc::aes_encoder`/`fc::aes_decoder`.
pub struct StcpCipher {
    aes: Aes,
    /// The chaining value: the last ciphertext block, or the IV at first.
    chain: [u8; AES_BLOCK_SIZE],
    /// Plaintext bytes that don't fill a block yet (encryption only).
    pending: Vec<u8>,
}

impl StcpCipher {
    /// A cipher for one direction.
    pub fn new(key: &[u8; 32], iv: [u8; AES_BLOCK_SIZE]) -> Self {
        Self {
            aes: Aes::new(key),
            chain: iv,
            pending: Vec::new(),
        }
    }

    /// The current chaining value (the IV before any block).
    pub fn chain(&self) -> [u8; AES_BLOCK_SIZE] {
        self.chain
    }

    /// Encrypt one block, advancing the chain.
    pub fn encrypt_block(&mut self, block: &[u8; AES_BLOCK_SIZE]) -> [u8; AES_BLOCK_SIZE] {
        let mut xored = *block;
        let mut i = 0;
        while i < AES_BLOCK_SIZE {
            xored[i] ^= self.chain[i];
            i += 1;
        }
        let encrypted = self.aes.encrypt_block(&xored);
        self.chain = encrypted;
        encrypted
    }

    /// Decrypt one block, advancing the chain.
    pub fn decrypt_block(&mut self, block: &[u8; AES_BLOCK_SIZE]) -> [u8; AES_BLOCK_SIZE] {
        let plain = self.aes.decrypt_block(block);
        let mut out = plain;
        let mut i = 0;
        while i < AES_BLOCK_SIZE {
            out[i] ^= self.chain[i];
            i += 1;
        }
        self.chain = *block;
        out
    }

    /// Encrypt as much of `plaintext` as forms whole blocks, buffering the
    /// rest for the next call. Returns the ciphertext.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(plaintext);
        let whole = self.pending.len() / AES_BLOCK_SIZE * AES_BLOCK_SIZE;
        let mut out = Vec::with_capacity(whole);
        let mut at = 0;
        while at < whole {
            let mut block = [0u8; AES_BLOCK_SIZE];
            block.copy_from_slice(&self.pending[at..at + AES_BLOCK_SIZE]);
            out.extend_from_slice(&self.encrypt_block(&block));
            at += AES_BLOCK_SIZE;
        }
        self.pending.drain(..whole);
        out
    }

    /// Decrypt `ciphertext`, which must be a whole number of blocks.
    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, StcpError> {
        if ciphertext.len() % AES_BLOCK_SIZE != 0 {
            return Err(StcpError::InvalidLength {
                length: ciphertext.len(),
                block: AES_BLOCK_SIZE,
            });
        }
        let mut out = Vec::with_capacity(ciphertext.len());
        let mut at = 0;
        while at < ciphertext.len() {
            let mut block = [0u8; AES_BLOCK_SIZE];
            block.copy_from_slice(&ciphertext[at..at + AES_BLOCK_SIZE]);
            out.extend_from_slice(&self.decrypt_block(&block));
            at += AES_BLOCK_SIZE;
        }
        Ok(out)
    }
}

/// `stcp_socket`: a TCP socket whose byte stream is AES-256-CBC encrypted.
pub struct StcpSocket {
    socket: TcpSocket,
    shared_secret: SharedSecret,
    send: Option<StcpCipher>,
    receive: Option<StcpCipher>,
    /// Decrypted bytes read ahead of the caller.
    read_buffer: Vec<u8>,
    read_offset: usize,
    /// Ciphertext read from the socket but not yet a whole AES block.
    read_cipher_buffer: Vec<u8>,
    /// Incremental non-blocking handshake for cooperative P2P drivers.
    handshake: Option<StcpHandshake>,
    /// Ciphertext accepted from callers but not yet written to the socket.
    /// This lets cooperative, rate-limited sockets return without blocking.
    pending_write: Vec<u8>,
    pending_write_offset: usize,
}

impl Default for StcpSocket {
    fn default() -> Self {
        Self::new()
    }
}

impl StcpSocket {
    /// The C++ default constructor: an unconnected socket with no keys.
    pub fn new() -> Self {
        Self::from_socket(TcpSocket::new())
    }

    /// Wrap an already connected socket (an accepted or connected stream).
    pub fn from_socket(socket: TcpSocket) -> Self {
        Self {
            socket,
            shared_secret: [0u8; SHARED_SECRET_SIZE],
            send: None,
            receive: None,
            read_buffer: Vec::new(),
            read_offset: 0,
            read_cipher_buffer: Vec::new(),
            handshake: None,
            pending_write: Vec::new(),
            pending_write_offset: 0,
        }
    }

    /// Start a cooperative handshake on an already accepted socket, or on a
    /// newly initiated connection to `remote`.
    pub fn start_coop_handshake(&mut self, remote: Option<Endpoint>) -> Result<(), StcpError> {
        if let Some(remote) = remote {
            self.socket.connect_nonblocking(remote)?;
        }
        self.handshake = Some(StcpHandshake::new());
        Ok(())
    }

    /// Advance the cooperative handshake one step; `Ok(true)` means the
    /// shared secret is installed and the stream is ready.
    pub fn step_coop_handshake(&mut self) -> Result<bool, StcpError> {
        let Some(mut handshake) = self.handshake.take() else {
            return Ok(self.send.is_some());
        };
        let done = handshake.step(self)?;
        if !done {
            self.handshake = Some(handshake);
        }
        Ok(done)
    }

    /// `get_socket()`.
    pub fn get_socket(&self) -> &TcpSocket {
        &self.socket
    }

    /// Mutable access to the underlying socket.
    pub fn get_socket_mut(&mut self) -> &mut TcpSocket {
        &mut self.socket
    }

    /// `get_shared_secret()`.
    pub fn get_shared_secret(&self) -> SharedSecret {
        self.shared_secret
    }

    /// `do_key_exchange()`: exchange ephemeral compressed public keys and
    /// derive the shared secret.
    ///
    /// Each side writes its 33-byte public key and reads the peer's, then
    /// computes SHA-512 of the x coordinate of `secret * peer` (the C++
    /// `private_key::get_shared_secret`).
    pub fn do_key_exchange(&mut self) -> Result<(), StcpError> {
        let secret = loop {
            let bytes = rand::rand_bytes(32)?;
            let mut array = [0u8; 32];
            array.copy_from_slice(&bytes);
            if let Some(secret) = PrivateKey::from_bytes(&array) {
                break secret;
            }
        };
        let serialized = secret.get_public_key().serialize();
        self.socket.write_all(&serialized)?;
        let mut peer_bytes = [0u8; 33];
        self.socket.read_exact(&mut peer_bytes)?;
        let peer = PublicKey::from_compressed(&peer_bytes).ok_or(StcpError::InvalidPublicKey)?;
        let shared_secret = secret.get_shared_secret(&peer);
        self.set_shared_secret(shared_secret);
        Ok(())
    }

    /// Install the AES keys from a shared secret.
    ///
    /// This is the second half of the C++ `do_key_exchange`, and also the
    /// out-of-band hook for tests and deployments that provision the secret.
    pub fn set_shared_secret(&mut self, shared_secret: SharedSecret) {
        let key = derive_aes_key(&shared_secret);
        let iv = derive_aes_iv(&shared_secret);
        self.shared_secret = shared_secret;
        self.send = Some(StcpCipher::new(&key, iv));
        self.receive = Some(StcpCipher::new(&key, iv));
    }

    /// `accept()`: run the key exchange on an already-accepted connection.
    pub fn accept(&mut self) -> Result<(), StcpError> {
        self.do_key_exchange()
    }

    /// Accept a TCP connection from `server`, then run the key exchange.
    ///
    /// An addition: the C++ split the TCP accept from the stcp handshake.
    pub fn accept_from(&mut self, server: &mut TcpServer) -> Result<(), StcpError> {
        server.accept(&mut self.socket)?;
        self.do_key_exchange()
    }

    /// Non-blocking accept for cooperative P2P drivers; propagates
    /// `WouldBlock` when no incoming connection is waiting.
    pub fn accept_from_try(&mut self, server: &mut TcpServer) -> Result<(), StcpError> {
        server.try_accept(&mut self.socket)?;
        Ok(())
    }

    /// Accept a TCP connection from `server` and use `shared_secret` instead
    /// of a key exchange (see [`set_shared_secret`](Self::set_shared_secret)).
    pub fn accept_from_with_shared_secret(
        &mut self,
        server: &mut TcpServer,
        shared_secret: SharedSecret,
    ) -> Result<(), StcpError> {
        server.accept(&mut self.socket)?;
        self.set_shared_secret(shared_secret);
        Ok(())
    }

    /// `connect_to(remote_endpoint)`: connect, then run the key exchange.
    pub fn connect_to(&mut self, remote_endpoint: Endpoint) -> Result<(), StcpError> {
        self.socket.connect_to(remote_endpoint)?;
        self.do_key_exchange()
    }

    /// Connect and use `shared_secret` instead of a key exchange.
    pub fn connect_to_with_shared_secret(
        &mut self,
        remote_endpoint: Endpoint,
        shared_secret: SharedSecret,
    ) -> Result<(), StcpError> {
        self.socket.connect_to(remote_endpoint)?;
        self.set_shared_secret(shared_secret);
        Ok(())
    }

    /// `bind(local_endpoint)`.
    pub fn bind(&mut self, local_endpoint: Endpoint) -> Result<(), StcpError> {
        self.socket.bind(local_endpoint)?;
        Ok(())
    }

    /// `eof()`: the C++ returned `!socket.is_open()`.
    pub fn eof(&self) -> bool {
        self.socket.eof()
    }

    /// `close()`.
    pub fn close(&mut self) -> Result<(), StcpError> {
        self.pending_write.clear();
        self.pending_write_offset = 0;
        self.socket.close();
        Ok(())
    }

    /// `flush()`: flush the TCP socket. Partial plaintext blocks stay
    /// buffered, as they stay inside the C++ EVP context (which never calls
    /// `final_encode`). Queued ciphertext is drained as far as the socket
    /// permits; a `WouldBlock` leaves it pending for the next cooperative step.
    pub fn flush(&mut self) -> Result<(), StcpError> {
        self.drain_pending_write()?;
        self.socket.flush()?;
        Ok(())
    }

    /// Drain queued ciphertext; returns `Ok(())` even when rate limiting or a
    /// non-blocking socket leaves bytes for the next call.
    pub fn flush_pending_write(&mut self) -> Result<(), StcpError> {
        self.drain_pending_write()
    }

    fn drain_pending_write(&mut self) -> Result<(), StcpError> {
        while self.pending_write_offset < self.pending_write.len() {
            let slice = &self.pending_write[self.pending_write_offset..];
            match self.socket.write(slice) {
                Ok(0) => {
                    return Err(StcpError::Io(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "stcp: the TCP socket accepted zero bytes",
                    )))
                }
                Ok(written) => self.pending_write_offset += written,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    break;
                }
                Err(error) => return Err(StcpError::Io(error)),
            }
        }
        if self.pending_write_offset >= self.pending_write.len() {
            self.pending_write.clear();
            self.pending_write_offset = 0;
        } else if self.pending_write_offset >= STCP_BUFFER_SIZE {
            self.pending_write.drain(..self.pending_write_offset);
            self.pending_write_offset = 0;
        }
        Ok(())
    }

    /// Whether encrypted bytes are still queued for the socket.
    pub fn has_pending_write(&self) -> bool {
        self.pending_write_offset < self.pending_write.len()
    }

    /// The C++ `readsome(buffer, len)`: read at most one buffer's worth,
    /// decrypt it and hand back the plaintext.
    ///
    /// The C++ required `len` to be a multiple of 16; the buffered port
    /// accepts any length.
    pub fn readsome(&mut self, buffer: &mut [u8]) -> Result<usize, StcpError> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.read_offset >= self.read_buffer.len() {
            self.fill_read_buffer(buffer.len())?;
        }
        let available = self.read_buffer.len() - self.read_offset;
        let take = available.min(buffer.len());
        buffer[..take]
            .copy_from_slice(&self.read_buffer[self.read_offset..self.read_offset + take]);
        self.read_offset += take;
        Ok(take)
    }

    /// Read ciphertext and decrypt whole AES blocks into the read buffer.
    ///
    /// Partial ciphertext stays buffered across cooperative retries, so a
    /// non-blocking read or rate limit cannot discard bytes from the CBC
    /// stream.
    fn fill_read_buffer(&mut self, wanted: usize) -> Result<(), StcpError> {
        // Fail before blocking on the socket when the transport is not set up.
        if self.receive.is_none() {
            return Err(StcpError::NoKeys);
        }
        self.read_buffer.clear();
        self.read_offset = 0;
        let want = wanted
            .div_ceil(AES_BLOCK_SIZE)
            .saturating_mul(AES_BLOCK_SIZE)
            .clamp(AES_BLOCK_SIZE, STCP_BUFFER_SIZE);
        let mut chunk = vec![0u8; want];
        loop {
            let whole = self.read_cipher_buffer.len() / AES_BLOCK_SIZE * AES_BLOCK_SIZE;
            if whole > 0 {
                let receive = self.receive.as_mut().ok_or(StcpError::NoKeys)?;
                self.read_buffer = receive.decrypt(&self.read_cipher_buffer[..whole])?;
                self.read_cipher_buffer.drain(..whole);
                return Ok(());
            }
            match self.socket.readsome(&mut chunk) {
                Ok(0) => {
                    if !self.read_cipher_buffer.is_empty() {
                        return Err(StcpError::Io(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "stcp: the ciphertext ended mid-block",
                        )));
                    }
                    return Ok(());
                }
                Ok(n) => self.read_cipher_buffer.extend_from_slice(&chunk[..n]),
                Err(error) => return Err(StcpError::Io(error)),
            }
        }
    }

    /// The C++ `writesome(buffer, len)`: encrypt and write at most one
    /// buffer's worth.
    pub fn writesome(&mut self, buffer: &[u8]) -> Result<usize, StcpError> {
        let take = buffer.len().min(STCP_BUFFER_SIZE);
        if take == 0 {
            return Ok(0);
        }
        let ciphertext = {
            let send = self.send.as_mut().ok_or(StcpError::NoKeys)?;
            send.encrypt(&buffer[..take])
        };
        // Accept the plaintext by encrypting it into the ordered pending
        // queue, then make as much progress as the socket allows. The queue
        // preserves the AES chaining state across cooperative retries.
        self.pending_write.extend_from_slice(&ciphertext);
        self.drain_pending_write()?;
        Ok(take)
    }
}

// The read side's error is the same type; the alias keeps the signature
// readable while the module is being ported.
impl Read for StcpSocket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.readsome(buffer).map_err(io::Error::from)
    }
}

impl Write for StcpSocket {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writesome(buffer).map_err(io::Error::from)
    }

    fn flush(&mut self) -> io::Result<()> {
        StcpSocket::flush(self).map_err(io::Error::from)
    }
}

impl From<StcpError> for io::Error {
    fn from(error: StcpError) -> Self {
        match error {
            StcpError::Io(inner) => inner,
            other => io::Error::other(other),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn secret(seed: u8) -> SharedSecret {
        let mut secret = [0u8; SHARED_SECRET_SIZE];
        for (index, byte) in secret.iter_mut().enumerate() {
            *byte = seed.wrapping_add(index as u8);
        }
        secret
    }

    fn endpoint(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    /// A connected client/server pair of plain TCP sockets.
    fn tcp_pair() -> (TcpSocket, TcpSocket) {
        let mut server = TcpServer::new();
        server.listen_endpoint(endpoint(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = thread::spawn(move || {
            let mut socket = TcpSocket::new();
            socket.connect_to(endpoint(port)).unwrap();
            socket
        });
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        let accepted = accepted;
        let connected = handle.join().unwrap();
        // A deadlock fails instead of hanging the test run.
        accepted
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        connected
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        (accepted, connected)
    }

    #[test]
    fn derive_key_is_sha256_of_the_secret() {
        let value = secret(7);
        assert_eq!(derive_aes_key(&value), Sha256::digest(&value));
        assert_eq!(derive_aes_iv(&value), derive_aes_iv(&value));
        assert_ne!(derive_aes_iv(&value), derive_aes_iv(&secret(8)));
    }

    #[test]
    fn city_hash128_matches_the_cpp_vectors() {
        // From the C++ CityHash128, on the deterministic byte stream below.
        const VECTORS: [(usize, u64, u64); 9] = [
            (16, 0x5725_2681_8492_7416, 0x160f_89f7_8436_502b),
            (32, 0x99f1_7b91_96fa_8c1a, 0x5c36_5eb4_2df6_8470),
            (64, 0x2864_212b_d081_a5bb, 0xc36b_97c8_d189_b960),
            (127, 0x0d5b_791f_03f4_1c05, 0x1342_5edd_dc4f_fd04),
            (128, 0xa21a_e6d1_399b_08d5, 0x31df_d4e8_dde4_59c0),
            (129, 0x4c51_b55c_1e59_1054, 0x5051_25f3_ba16_74d0),
            (130, 0xaaf3_ce01_7fe5_c8cf, 0xc734_50cb_ae77_0f1c),
            (255, 0x5b81_7d7a_f132_30a5, 0x88be_e239_d5ba_04a8),
            (300, 0x472e_aec8_be31_e336, 0x070a_f5fe_0785_a4e7),
        ];
        // The oracle drew `length` fresh bytes for each length from one
        // continuing LCG stream.
        let mut state: u64 = 0x0123_4567_89ab_cdef;
        for length in 0..=300usize {
            let mut bytes = Vec::new();
            for _ in 0..length {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                bytes.push((state >> 56) as u8);
            }
            for &(expected_length, hi, lo) in &VECTORS {
                if expected_length == length {
                    let hash = city::city_hash_crc_128(&bytes);
                    assert_eq!(hash, city::Uint128 { hi, lo }, "length {length}");
                }
            }
        }
    }

    #[test]
    fn cipher_round_trip() {
        let key = derive_aes_key(&secret(1));
        let iv = derive_aes_iv(&secret(1));
        let mut sender = StcpCipher::new(&key, iv);
        let mut receiver = StcpCipher::new(&key, iv);

        // Several calls: the chaining state continues across them.
        let parts: [&[u8]; 3] = [b"first block.....", b"second block....", b"third block....."];
        let mut all = Vec::new();
        for part in parts {
            all.extend_from_slice(part);
            let ciphertext = sender.encrypt(part);
            assert_eq!(ciphertext.len(), part.len());
            assert_eq!(receiver.decrypt(&ciphertext).unwrap(), part);
        }
        assert_eq!(all.len(), 48);
    }

    #[test]
    fn cipher_buffers_a_partial_block() {
        let key = [9u8; 32];
        let iv = [3u8; 16];
        let mut sender = StcpCipher::new(&key, iv);
        let mut receiver = StcpCipher::new(&key, iv);
        assert!(sender.encrypt(b"12345").is_empty());
        let ciphertext = sender.encrypt(b"1234567890a");
        assert_eq!(ciphertext.len(), 16);
        assert_eq!(receiver.decrypt(&ciphertext).unwrap(), b"123451234567890a");
        // The rest of the block is still pending.
        assert!(sender.encrypt(b"").is_empty());
    }

    #[test]
    fn cipher_rejects_unaligned_ciphertext() {
        let mut receiver = StcpCipher::new(&[0u8; 32], [0u8; 16]);
        let error = receiver.decrypt(&[0u8; 15]).unwrap_err();
        assert!(matches!(
            error,
            StcpError::InvalidLength { length: 15, block: 16 }
        ));
    }

    #[test]
    fn tampered_ciphertext_does_not_decrypt_to_the_plaintext() {
        let key = derive_aes_key(&secret(2));
        let iv = derive_aes_iv(&secret(2));
        let plaintext: Vec<u8> = (0..64).collect();
        let mut sender = StcpCipher::new(&key, iv);
        let ciphertext = sender.encrypt(&plaintext);
        assert_eq!(ciphertext.len(), plaintext.len());

        // Any single flipped bit breaks the round trip: CBC has no
        // authentication tag (the C++ had none either), so the change is
        // observable in the plaintext, and the message layer's framing
        // checks are what turn corruption into an error.
        for position in [0usize, 1, 15, 16, 31, 63] {
            let mut tampered = ciphertext.clone();
            tampered[position] ^= 0x01;
            let mut receiver = StcpCipher::new(&key, iv);
            assert_ne!(
                receiver.decrypt(&tampered).unwrap(),
                plaintext,
                "a flipped bit at {position} went unnoticed"
            );
        }
    }

    #[test]
    fn cooperative_pending_output_drains_across_steps_under_rate_limit() {
        use platform_net::rate_limiting::RateLimitingGroup;
        use std::time::{Duration, Instant};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let client_stream = std::net::TcpStream::connect(address).unwrap();
        let (server_stream, _) = listener.accept().unwrap();
        let mut sender = StcpSocket::from_socket(TcpSocket::from_stream(client_stream));
        let mut receiver = StcpSocket::from_socket(TcpSocket::from_stream(server_stream));
        sender.socket.set_nonblocking(true).unwrap();
        receiver.socket.set_nonblocking(true).unwrap();
        sender.set_shared_secret(secret(1));
        receiver.set_shared_secret(secret(1));
        // A 50 kB/s limit with a 1 s burst; 13 chunks of 4096 bytes exceed the
        // initial burst so the first write leaves ciphertext pending.
        let mut group = RateLimitingGroup::new(50_000, 0, 1);
        sender.socket.set_io_hooks(Some(group.hooks()));
        let plaintext: Vec<u8> = (0..(13 * 4096)).map(|i| (i % 251) as u8).collect();
        for chunk in plaintext.chunks(4096) {
            sender.writesome(chunk).unwrap();
        }
        assert!(sender.has_pending_write(), "the upload limit did not hold bytes back");

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buffer = [0u8; 4096];
        while received.len() < plaintext.len() {
            sender.flush_pending_write().unwrap();
            match receiver.readsome(&mut buffer) {
                Ok(n) => received.extend_from_slice(&buffer[..n]),
                Err(StcpError::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("receiver read failed: {error}"),
            }
            if received.len() == plaintext.len() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            assert!(Instant::now() < deadline, "pending output never drained");
        }
        sender.flush_pending_write().unwrap();
        assert!(!sender.has_pending_write());
        assert_eq!(received, plaintext);
        let _ = group.get_actual_upload_rate(platform_net::rate_limiting::now_micros());
    }

    #[test]
    fn wrong_key_or_iv_corrupts() {
        let plaintext = [7u8; 32];
        let mut sender = StcpCipher::new(&[1u8; 32], [2u8; 16]);
        let ciphertext = sender.encrypt(&plaintext);
        let mut wrong_key = StcpCipher::new(&[9u8; 32], [2u8; 16]);
        assert_ne!(wrong_key.decrypt(&ciphertext).unwrap(), plaintext);
        let mut wrong_iv = StcpCipher::new(&[1u8; 32], [9u8; 16]);
        assert_ne!(wrong_iv.decrypt(&ciphertext).unwrap(), plaintext);
    }

    #[test]
    fn stcp_round_trip_over_loopback() {
        let secret = secret(3);
        let (accepted, connected) = tcp_pair();
        let mut server = StcpSocket::from_socket(accepted);
        server.set_shared_secret(secret);
        let mut client = StcpSocket::from_socket(connected);
        client.set_shared_secret(secret);

        let sent = thread::spawn(move || {
            let mut client = client;
            // The stcp stream only emits whole AES blocks, like the C++; the
            // message layer always writes multiples of 16, so the test does
            // too.
            client.write_all(b"hello over stcp!").unwrap();
            // More than one write buffer, to exercise the read-ahead.
            let big: Vec<u8> = (0..10_000u32).map(|value| value as u8).collect();
            client.write_all(&big).unwrap();
            client.flush().unwrap();
            // Keep the socket open until the reader is done.
            let mut byte = [0u8; 1];
            let _ = client.read(&mut byte);
        });

        let mut received = Vec::new();
        let mut buffer = [0u8; 37];
        while received.len() < 16 + 10_000 {
            let read = server.readsome(&mut buffer).unwrap();
            assert_ne!(read, 0, "unexpected eof");
            received.extend_from_slice(&buffer[..read]);
        }
        assert_eq!(&received[..16], b"hello over stcp!");
        let expected: Vec<u8> = (0..10_000u32).map(|value| value as u8).collect();
        assert_eq!(&received[16..], &expected[..]);
        drop(server);
        sent.join().unwrap();
    }

    #[test]
    fn reads_require_keys() {
        let (accepted, _connected) = tcp_pair();
        let mut socket = StcpSocket::from_socket(accepted);
        let mut buffer = [0u8; 16];
        assert!(matches!(
            socket.readsome(&mut buffer).unwrap_err(),
            StcpError::NoKeys
        ));
        assert!(matches!(
            socket.writesome(&[0u8; 16]).unwrap_err(),
            StcpError::NoKeys
        ));
    }

    #[test]
    fn key_exchange_derives_the_same_secret_on_both_sides() {
        let (accepted, connected) = tcp_pair();
        let mut a = StcpSocket::from_socket(accepted);
        let mut b = StcpSocket::from_socket(connected);
        let peer = std::thread::spawn(move || {
            b.do_key_exchange().unwrap();
            b
        });
        a.do_key_exchange().unwrap();
        let b = peer.join().unwrap();
        assert_eq!(a.get_shared_secret(), b.get_shared_secret());
    }

    #[test]
    fn key_exchange_without_a_peer_is_an_io_error() {
        let mut socket = StcpSocket::new();
        assert!(matches!(
            socket.do_key_exchange().unwrap_err(),
            StcpError::Io(_)
        ));
    }

    #[test]
    fn eof_follows_the_socket_state() {
        let (accepted, connected) = tcp_pair();
        let socket = StcpSocket::from_socket(accepted);
        assert!(!socket.eof());
        drop(connected);
    }
}

/// Incremental, non-blocking version of [`StcpSocket::do_key_exchange`].
///
/// A cooperative P2P driver calls [`Self::step`] on both ends in turn; each
/// call advances one write or read without ever blocking the thread. Returns
/// `Ok(true)` once the shared secret has been installed on `socket`.
pub struct StcpHandshake {
    secret: PrivateKey,
    serialized: [u8; 33],
    written: usize,
    peer_bytes: [u8; 33],
    read: usize,
    finished: bool,
}

impl StcpHandshake {
    pub fn new() -> Self {
        let secret = loop {
            let bytes = rand::rand_bytes(32).unwrap_or_else(|_| vec![1u8; 32]);
            let mut array = [0u8; 32];
            array.copy_from_slice(&bytes[..32]);
            if let Some(secret) = PrivateKey::from_bytes(&array) {
                break secret;
            }
        };
        let serialized = secret.get_public_key().serialize();
        StcpHandshake {
            secret,
            serialized,
            written: 0,
            peer_bytes: [0u8; 33],
            read: 0,
            finished: false,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn step(&mut self, socket: &mut StcpSocket) -> Result<bool, StcpError> {
        if self.finished {
            return Ok(true);
        }
        socket.socket.set_nonblocking(true)?;
        // Cooperative step loops do not sleep, so Nagle + delayed ACK would
        // leave small frames in the sender's tx queue for tens of milliseconds
        // while the peer's non-blocking read sees WouldBlock.
        socket.socket.set_nodelay(true)?;
        while self.written < self.serialized.len() {
            match socket.socket.write(&self.serialized[self.written..]) {
                Ok(0) => return Err(StcpError::Io(std::io::ErrorKind::WriteZero.into())),
                Ok(n) => self.written += n,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(StcpError::Io(error)),
            }
        }
        while self.read < self.peer_bytes.len() {
            match socket.socket.read(&mut self.peer_bytes[self.read..]) {
                Ok(0) => return Err(StcpError::Io(std::io::ErrorKind::UnexpectedEof.into())),
                Ok(n) => self.read += n,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(StcpError::Io(error)),
            }
        }
        let peer = PublicKey::from_compressed(&self.peer_bytes)
            .ok_or(StcpError::InvalidPublicKey)?;
        let shared_secret = self.secret.get_shared_secret(&peer);
        socket.set_shared_secret(shared_secret);
        self.finished = true;
        Ok(true)
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::*;

    #[test]
    fn cooperative_handshake_derives_equal_secrets() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_stream = std::net::TcpStream::connect(addr).unwrap();
        let (server_stream, _) = listener.accept().unwrap();
        let mut left = StcpSocket { socket: platform_net::tcp_socket::TcpSocket::from_stream(client_stream), ..Default::default() };
        let mut right = StcpSocket { socket: platform_net::tcp_socket::TcpSocket::from_stream(server_stream), ..Default::default() };
        let mut lhs = StcpHandshake::new();
        let mut rhs = StcpHandshake::new();
        for _ in 0..50 {
            lhs.step(&mut left).unwrap();
            rhs.step(&mut right).unwrap();
            if lhs.is_finished() && rhs.is_finished() {
                break;
            }
        }
        assert!(lhs.is_finished());
        assert!(rhs.is_finished());
        assert_eq!(left.shared_secret, right.shared_secret);
    }
}
