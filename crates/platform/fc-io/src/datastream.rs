//! Port of `libraries/fc/include/fc/io/datastream.hpp` and
//! `libraries/fc/src/io/datastream.cpp`.
//!
//! The C++ `datastream<T>` is a cursor over a raw buffer. `T` is `char*` for a
//! writable buffer or `const char*` for a read-only one, so one template serves
//! both directions. Here the buffer type is a parameter bounded by
//! [`AsRef<[u8]>`] (and [`AsMut<[u8]>`] for the writing methods):
//! `DataStream<&[u8]>` reads and `DataStream<&mut [u8]>` reads and writes.
//! `datastream<size_t>`, the specialization that only counts bytes, is
//! [`SizeDataStream`].
//!
//! The C++ code throws `fc::out_of_range_exception` from
//! `detail::throw_datastream_range_error`. This port returns a
//! [`std::io::Error`] instead, with `UnexpectedEof` for reads and `WriteZero`
//! for writes so that the two remain distinguishable, and with the original
//! message text.
//!
//! The buffer is plain bytes: no endianness conversion happens here. `fc::raw`
//! decides the byte order when it calls these methods, and on the platforms
//! BitShares targets that order is little-endian.

use std::io;

/// The C++ `detail::throw_datastream_range_error`.
///
/// The C++ `over` argument is `int64_t(-((_end - _pos) - 1))`, which is kept
/// exactly as computed there (so while the position is in range it is
/// `1 - remaining`, and it only becomes a meaningful byte count once the
/// position is past the end).
fn range_error(method: &str, len: usize, pos: usize, kind: io::ErrorKind) -> io::Error {
    let remaining = len as i64 - pos as i64;
    let over = -(remaining - 1);
    io::Error::new(
        kind,
        format!("{method} datastream of length {len} over by {over}"),
    )
}

/// The C++ `datastream<T>` for a memory buffer.
///
/// The position is an offset from the start. It may be moved past the end with
/// [`skip`](Self::skip) or [`seekp`](Self::seekp), exactly like the C++ pointer
/// cursor; the next read or write then fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStream<B> {
    buf: B,
    pos: usize,
}

impl<B> DataStream<B> {
    /// `datastream(T start, size_t s)`, with the buffer carrying its own size.
    pub fn new(buf: B) -> Self {
        Self { buf, pos: 0 }
    }

    /// The underlying buffer, as left by the cursor.
    pub fn into_inner(self) -> B {
        self.buf
    }

    /// The C++ `pos()`, which returns the cursor pointer. A Rust buffer is not
    /// a pointer, so this returns the offset from the start instead.
    pub fn pos(&self) -> usize {
        self.pos
    }
}

impl<B: AsRef<[u8]>> DataStream<B> {
    fn bytes(&self) -> &[u8] {
        self.buf.as_ref()
    }

    /// Advance the cursor without checking the bounds, as C++ does.
    /// C++ pointer overflow is undefined; this saturates instead.
    pub fn skip(&mut self, s: usize) {
        self.pos = self.pos.saturating_add(s);
    }

    /// Copy `dst.len()` bytes out of the buffer.
    ///
    /// A zero-length read succeeds even past the end, which matches the C++
    /// check (`size_t(_end - _pos) >= 0` is always true after the cast).
    pub fn read(&mut self, dst: &mut [u8]) -> io::Result<()> {
        let len = self.bytes().len();
        let s = dst.len();
        if s == 0 {
            return Ok(());
        }
        if self.pos <= len && s <= len - self.pos {
            dst.copy_from_slice(&self.bytes()[self.pos..self.pos + s]);
            self.pos += s;
            Ok(())
        } else {
            Err(range_error("read", len, self.pos, io::ErrorKind::UnexpectedEof))
        }
    }

    /// Read one byte, the C++ `get(char&)` / `get(unsigned char&)`.
    pub fn get(&mut self) -> io::Result<u8> {
        let len = self.bytes().len();
        if self.pos < len {
            let c = self.bytes()[self.pos];
            self.pos += 1;
            Ok(c)
        } else {
            Err(range_error("get", len, self.pos, io::ErrorKind::UnexpectedEof))
        }
    }

    /// The C++ `valid()`: the cursor is still within the buffer.
    pub fn valid(&self) -> bool {
        self.pos <= self.bytes().len()
    }

    /// The C++ `seekp`: set the absolute offset and report whether it is in
    /// bounds. The position is set even when the answer is `false`.
    pub fn seekp(&mut self, p: usize) -> bool {
        self.pos = p;
        self.pos <= self.bytes().len()
    }

    /// The C++ `tellp`: the offset from the start.
    pub fn tellp(&self) -> usize {
        self.pos
    }

    /// The C++ `remaining()`.
    ///
    /// C++ subtracts pointers and converts the result to `size_t`, so a
    /// position past the end wraps around to a huge number; `wrapping_sub`
    /// keeps that behavior.
    pub fn remaining(&self) -> usize {
        self.bytes().len().wrapping_sub(self.pos)
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> DataStream<B> {
    /// Copy `src` into the buffer.
    ///
    /// The C++ bound check casts the length to `int32_t`, which for lengths
    /// above `i32::MAX` turns negative and lets an out-of-range `memcpy`
    /// through. This port checks the actual remaining space instead, which is
    /// the behavior the C++ has for every length that fits in `int32_t`.
    pub fn write(&mut self, src: &[u8]) -> io::Result<()> {
        let len = self.buf.as_ref().len();
        let s = src.len();
        if self.pos <= len && s <= len - self.pos {
            self.buf.as_mut()[self.pos..self.pos + s].copy_from_slice(src);
            self.pos += s;
            Ok(())
        } else {
            Err(range_error("write", len, self.pos, io::ErrorKind::WriteZero))
        }
    }

    /// Write one byte, the C++ `put(char)`.
    pub fn put(&mut self, c: u8) -> io::Result<()> {
        let len = self.buf.as_ref().len();
        if self.pos < len {
            self.buf.as_mut()[self.pos] = c;
            self.pos += 1;
            Ok(())
        } else {
            Err(range_error("put", len, self.pos, io::ErrorKind::WriteZero))
        }
    }
}

/// The C++ `datastream<size_t>` specialization: it counts what would be
/// written instead of writing it, for computing a serialized size first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SizeDataStream {
    size: usize,
}

impl SizeDataStream {
    pub fn new(init_size: usize) -> Self {
        Self { size: init_size }
    }

    /// The C++ overload returns `bool` (always `true`); that is kept so call
    /// sites can stay the same.
    pub fn skip(&mut self, s: usize) -> bool {
        self.size = self.size.saturating_add(s);
        true
    }

    pub fn write(&mut self, src: &[u8]) -> bool {
        self.size = self.size.saturating_add(src.len());
        true
    }

    pub fn put(&mut self, _c: u8) -> bool {
        self.size = self.size.saturating_add(1);
        true
    }

    pub fn valid(&self) -> bool {
        true
    }

    /// C++ sets the size and returns `true`; unlike the buffer version, a
    /// seek is always in bounds.
    pub fn seekp(&mut self, p: usize) -> bool {
        self.size = p;
        true
    }

    pub fn tellp(&self) -> usize {
        self.size
    }

    pub fn remaining(&self) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_then_read_round_trip() {
        let mut buf = [0u8; 8];
        {
            let mut stream = DataStream::new(&mut buf[..]);
            stream.write(b"abc").unwrap();
            stream.put(7).unwrap();
            assert_eq!(stream.tellp(), 4);
            assert_eq!(stream.remaining(), 4);
            assert!(stream.valid());
            assert_eq!(stream.pos(), 4);

            assert!(stream.seekp(0));
            let mut out = [0u8; 4];
            stream.read(&mut out).unwrap();
            assert_eq!(&out, b"abc\x07");
            assert_eq!(stream.get().unwrap(), 0);
            assert_eq!(stream.tellp(), 5);
        }
        assert_eq!(&buf[..5], b"abc\x07\0");
    }

    #[test]
    fn read_past_end_reports_the_cpp_message() {
        let buf = [1u8, 2, 3];
        let mut stream = DataStream::new(&buf[..]);
        let mut out = [0u8; 4];
        let error = stream.read(&mut out).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(error.to_string(), "read datastream of length 3 over by -2");
        // A failed read does not move the cursor.
        assert_eq!(stream.tellp(), 0);
    }

    #[test]
    fn write_past_end_reports_the_cpp_message() {
        let mut buf = [0u8; 3];
        let mut stream = DataStream::new(&mut buf[..]);
        let error = stream.write(b"abcd").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(error.to_string(), "write datastream of length 3 over by -2");
        assert_eq!(stream.tellp(), 0);
    }

    #[test]
    fn get_and_put_stop_at_the_boundary() {
        let mut buf = [0u8; 2];
        let mut stream = DataStream::new(&mut buf[..]);
        stream.put(b'a').unwrap();
        stream.put(b'b').unwrap();
        let error = stream.put(b'c').unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(error.to_string(), "put datastream of length 2 over by 1");
        // A failed put does not move the cursor, so it is still valid.
        assert!(stream.valid());
        assert_eq!(stream.tellp(), 2);

        assert!(stream.seekp(0));
        assert_eq!(stream.get().unwrap(), b'a');
        assert_eq!(stream.get().unwrap(), b'b');
        let error = stream.get().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(error.to_string(), "get datastream of length 2 over by 1");
    }

    #[test]
    fn skip_seek_valid_and_remaining() {
        let buf = [0u8; 4];
        let mut stream = DataStream::new(&buf[..]);
        stream.skip(2);
        assert_eq!(stream.tellp(), 2);
        assert_eq!(stream.remaining(), 2);
        assert!(stream.valid());

        stream.skip(5);
        assert_eq!(stream.tellp(), 7);
        assert!(!stream.valid());
        // The C++ size_t conversion wraps around when the position is past
        // the end.
        assert_eq!(stream.remaining(), usize::MAX - 2);

        assert!(stream.seekp(4));
        assert!(stream.valid());
        assert_eq!(stream.remaining(), 0);
        assert!(!stream.seekp(5));
        assert!(!stream.valid());
    }

    #[test]
    fn zero_length_operations_match_the_cpp_edge_cases() {
        let mut buf = [0u8; 2];
        let mut stream = DataStream::new(&mut buf[..]);
        stream.seekp(2);
        // read casts the negative remaining length to size_t, so it passes.
        stream.read(&mut []).unwrap();
        // write compares a signed difference: 0 >= 0 still holds at the end.
        stream.write(&[]).unwrap();

        stream.seekp(9);
        // Past the end, read still passes because of the size_t cast ...
        stream.read(&mut []).unwrap();
        // ... while write sees a negative difference and fails.
        assert!(stream.write(&[]).is_err());

        stream.seekp(0);
        stream.write(&[]).unwrap();
        stream.read(&mut []).unwrap();
    }

    #[test]
    fn size_stream_counts_like_the_specialization() {
        let mut stream = SizeDataStream::new(5);
        assert!(stream.skip(3));
        assert!(stream.write(b"abcd"));
        assert!(stream.put(0));
        assert_eq!(stream.tellp(), 13);
        assert_eq!(stream.remaining(), 0);
        assert!(stream.valid());
        assert!(stream.seekp(2));
        assert_eq!(stream.tellp(), 2);
    }

    #[test]
    fn partial_buffer_accepts_a_prefix_only() {
        let mut buf = [0u8; 3];
        let mut stream = DataStream::new(&mut buf[..]);
        stream.write(&[9, 8]).unwrap();
        assert_eq!(stream.remaining(), 1);
        stream.write(&[7]).unwrap();
        assert_eq!(stream.remaining(), 0);
        assert!(stream.write(&[6]).is_err());
        assert_eq!(stream.into_inner(), &mut [9u8, 8, 7][..]);
    }
}
