//! Port of `libraries/fc/include/fc/io/sstream.hpp` and
//! `libraries/fc/src/io/sstream.cpp`.
//!
//! The C++ class wraps `std::stringstream`. Here that is modeled directly: a
//! byte buffer with independent read and write positions. Reading consumes
//! from the read position, writing stores at the write position (overwriting
//! there and growing at the end), and [`StringStream::bytes`] returns the whole
//! buffer, like `std::stringstream::str`.
//!
//! The C++ stream carries iostream state flags and a locale. This port keeps
//! neither: [`StringStream::eof`] reports whether the read position has reached
//! the end of the data, which is the condition `fc::stringstream::readsome`
//! treats as end of file (the C++ also checks the eofbit).

use super::iostream::{IStream, OStream};
use std::io;

/// `fc::stringstream`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StringStream {
    data: Vec<u8>,
    read_pos: usize,
    write_pos: usize,
}

impl StringStream {
    /// `stringstream()`.
    pub fn new() -> Self {
        Self::default()
    }

    /// `stringstream(const std::string&)`: the contents are the string and
    /// both positions start at the beginning, as `std::stringstream` does.
    pub fn from_string(s: &str) -> Self {
        Self::from_bytes(s.as_bytes())
    }

    /// [`from_string`](Self::from_string) for arbitrary bytes.
    pub fn from_bytes(s: &[u8]) -> Self {
        Self {
            data: s.to_vec(),
            read_pos: 0,
            write_pos: 0,
        }
    }

    /// The C++ `str()`: the whole buffer, not only the unread part. C++ returns
    /// arbitrary bytes; invalid UTF-8 is replaced here. Use
    /// [`bytes`](Self::bytes) to keep the bytes exactly.
    pub fn str(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }

    /// The bytes behind [`str`](Self::str).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The C++ `str(const std::string&)`: replace the buffer and reset both
    /// positions to the beginning.
    pub fn set_str(&mut self, s: &str) {
        self.set_bytes(s.as_bytes());
    }

    /// [`set_str`](Self::set_str) for arbitrary bytes.
    pub fn set_bytes(&mut self, s: &[u8]) {
        self.data.clear();
        self.data.extend_from_slice(s);
        self.read_pos = 0;
        self.write_pos = 0;
    }

    /// The C++ `clear()`: forget the end-of-file state.
    ///
    /// This port's eof state is derived from the read position, so there is
    /// nothing to reset and the positions are left alone (as in C++, where
    /// `clear()` does not move them either).
    pub fn clear(&mut self) {}

    /// The C++ `eof()`, modeled as "the read position is at the end".
    pub fn eof(&self) -> bool {
        self.read_pos >= self.data.len()
    }

    /// The C++ `peek()`: the next byte without consuming it.
    pub fn peek(&self) -> io::Result<u8> {
        self.data.get(self.read_pos).copied().ok_or(eof_error())
    }

    /// The read position.
    pub fn tellg(&self) -> usize {
        self.read_pos
    }

    /// The write position.
    pub fn tellp(&self) -> usize {
        self.write_pos
    }
}

/// The `fc::eof_exception` these methods throw.
fn eof_error() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "stringstream")
}

impl IStream for StringStream {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.data.len().saturating_sub(self.read_pos);
        let n = buf.len().min(available);
        if n == 0 {
            // C++ throws when readsome returns 0 or the stream is at eof.
            return Err(eof_error());
        }
        buf[..n].copy_from_slice(&self.data[self.read_pos..self.read_pos + n]);
        self.read_pos += n;
        Ok(n)
    }
}

impl OStream for StringStream {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &b in buf {
            if self.write_pos < self.data.len() {
                self.data[self.write_pos] = b;
            } else {
                self.data.push(b);
            }
            self.write_pos += 1;
        }
        // The C++ checks ss.eof() after writing, which a stringstream does not
        // set, and returns len.
        Ok(buf.len())
    }

    fn close(&mut self) -> io::Result<()> {
        self.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_from_the_front_and_keeps_the_buffer() {
        let mut ss = StringStream::from_string("hello");
        assert_eq!(ss.str(), "hello");
        assert_eq!(ss.peek().unwrap(), b'h');
        assert_eq!(ss.tellg(), 0);

        let mut out = [0u8; 2];
        ss.readsome(&mut out).unwrap();
        assert_eq!(&out, b"he");
        assert_eq!(ss.tellg(), 2);
        assert_eq!(ss.str(), "hello");
        assert!(!ss.eof());

        ss.readsome(&mut out).unwrap();
        assert_eq!(&out, b"ll");
        assert_eq!(ss.tellg(), 4);
        assert!(ss.readsome(&mut [0u8; 1]).is_ok());
        assert!(ss.eof());
        assert!(ss.readsome(&mut [0u8; 1]).is_err());
        assert!(ss.peek().is_err());
    }

    #[test]
    fn writing_overwrites_from_the_start_position() {
        // std::stringstream("hello") << "X" gives "Xello".
        let mut ss = StringStream::from_string("hello");
        ss.writesome(b"X").unwrap();
        assert_eq!(ss.str(), "Xello");
        assert_eq!(ss.tellp(), 1);
    }

    #[test]
    fn writing_after_reading_appends_at_the_write_position() {
        let mut ss = StringStream::new();
        ss.write(b"abc").unwrap();
        assert_eq!(ss.tellp(), 3);
        let mut c = [0u8; 1];
        ss.readsome(&mut c).unwrap();
        assert_eq!(c[0], b'a');
        ss.writesome(b"Z").unwrap();
        assert_eq!(ss.str(), "abcZ");
        assert_eq!(ss.tellg(), 1);
        assert_eq!(ss.tellp(), 4);
    }

    #[test]
    fn set_str_resets_both_positions() {
        let mut ss = StringStream::from_string("abc");
        ss.readsome(&mut [0u8; 2]).unwrap();
        ss.writesome(b"Q").unwrap();
        ss.set_str("xy");
        assert_eq!(ss.str(), "xy");
        assert_eq!(ss.tellg(), 0);
        assert_eq!(ss.tellp(), 0);
        ss.clear();
        assert_eq!(ss.str(), "xy");
    }

    #[test]
    fn reads_exactly_and_round_trips() {
        let mut ss = StringStream::from_string("abcdef");
        let mut out = [0u8; 6];
        ss.read(&mut out).unwrap();
        assert_eq!(&out, b"abcdef");
    }

    #[test]
    fn bytes_are_kept_exactly() {
        let raw = [0xff, 0x00, 0x41];
        let mut ss = StringStream::from_bytes(&raw);
        assert_eq!(ss.bytes(), &raw);
        assert_eq!(ss.str(), "\u{fffd}\0A");
        let mut out = [0u8; 3];
        ss.readsome(&mut out).unwrap();
        assert_eq!(out, raw);
    }

    #[test]
    fn empty_stream_has_no_byte() {
        let ss = StringStream::new();
        assert_eq!(ss.str(), "");
        assert!(ss.eof());
        assert!(ss.peek().is_err());
    }
}
