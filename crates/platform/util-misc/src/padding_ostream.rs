//! Port of `libraries/utilities/include/graphene/utilities/padding_ostream.hpp`.
//!
//! The C++ `padding_ostream<BlockSize, PaddingChar>` extends
//! `fc::buffered_ostream`, counts the bytes written modulo `BlockSize`, and on
//! `flush()` writes `PaddingChar` until the stream ends on a block boundary.
//! This port wraps any [`std::io::Write`] instead of `fc::buffered_ostream`
//! (whose port lives in `fc-io`) and keeps the counting and padding rules.
//! The two `writesome` overloads are [`Write::write`]; the
//! `std::shared_ptr<const char>` one is only a C++ ownership adapter.
//!
//! The C++ destructor flushes through `buffered_ostream`. Rust destructors
//! cannot report an error, so callers that need the padding must call
//! [`Write::flush`] or [`PaddingOStream::finish`] explicitly.

use std::io::{self, Write};

/// `padding_ostream<BlockSize, PaddingChar>`.
#[derive(Debug)]
pub struct PaddingOStream<W: Write> {
    inner: W,
    block_size: usize,
    padding_char: u8,
    /// The C++ `bytes_out` after its `%= BlockSize`.
    bytes_out: usize,
}

impl<W: Write> PaddingOStream<W> {
    /// The template defaults: `BlockSize = 16`, `PaddingChar = ' '`.
    pub fn new(inner: W) -> Self {
        Self::with_padding(inner, 16, b' ')
    }

    /// `padding_ostream<BlockSize, PaddingChar>(o, bufsize)`.
    ///
    /// `bufsize` is not a parameter: the C++ constructor only forwards it to
    /// `buffered_ostream`, so it has no observable effect here.
    ///
    /// Panics if `block_size` is zero; the C++ code divides by `BlockSize`.
    pub fn with_padding(inner: W, block_size: usize, padding_char: u8) -> Self {
        assert!(
            block_size > 0,
            "padding_ostream: BlockSize must be positive"
        );
        Self {
            inner,
            block_size,
            padding_char,
            bytes_out: 0,
        }
    }

    pub fn block_size(&self) -> usize {
        self.block_size
    }

    pub fn padding_char(&self) -> u8 {
        self.padding_char
    }

    /// The number of bytes written since the last block boundary.
    pub fn bytes_out(&self) -> usize {
        self.bytes_out
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    /// Flush the padding and hand back the inner writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for PaddingOStream<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let out = self.inner.write(buf)?;
        self.bytes_out = (self.bytes_out + out) % self.block_size;
        Ok(out)
    }

    fn flush(&mut self) -> io::Result<()> {
        while self.bytes_out % self.block_size != 0 {
            let written = self.write(&[self.padding_char])?;
            // The C++ loop would spin forever here; report the stuck sink
            // instead, as Rust's `Write` convention does.
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "padding_ostream: sink accepted no padding byte",
                ));
            }
        }
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Accepts at most `limit` bytes per `write`, like a short OS write.
    struct Limited {
        data: Vec<u8>,
        limit: usize,
    }

    impl Write for Limited {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let take = buf.len().min(self.limit);
            self.data.extend_from_slice(&buf[..take]);
            Ok(take)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Fails every write.
    struct Failing;

    impl Write for Failing {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }
    }

    #[test]
    fn pads_to_the_default_block_size() {
        let mut stream = PaddingOStream::new(Vec::new());
        stream.write_all(b"hello").unwrap();
        assert_eq!(stream.bytes_out(), 5);
        stream.flush().unwrap();
        assert_eq!(stream.bytes_out(), 0);
        assert_eq!(stream.get_ref().as_slice(), &b"hello           "[..]);
    }

    #[test]
    fn exact_blocks_are_not_padded() {
        let mut stream = PaddingOStream::new(Vec::new());
        stream.write_all(b"0123456789abcdef").unwrap();
        stream.flush().unwrap();
        assert_eq!(stream.get_ref().as_slice(), &b"0123456789abcdef"[..]);
    }

    #[test]
    fn custom_block_size_and_padding_char() {
        let mut stream = PaddingOStream::with_padding(Vec::new(), 8, b'*');
        stream.write_all(b"abc").unwrap();
        stream.flush().unwrap();
        assert_eq!(stream.get_ref().as_slice(), &b"abc*****"[..]);
    }

    #[test]
    fn counts_across_writes_modulo_the_block() {
        let mut stream = PaddingOStream::new(Vec::new());
        stream.write_all(&[b'x'; 10]).unwrap();
        stream.write_all(&[b'y'; 20]).unwrap();
        // 30 bytes is one block of 16 plus 14.
        assert_eq!(stream.bytes_out(), 14);
        stream.flush().unwrap();
        assert_eq!(stream.get_ref().len(), 32);
        assert_eq!(&stream.get_ref()[30..], &b"  "[..]);
    }

    #[test]
    fn flush_is_idempotent() {
        let mut stream = PaddingOStream::new(Vec::new());
        stream.write_all(b"a").unwrap();
        stream.flush().unwrap();
        let after_first = stream.get_ref().len();
        stream.flush().unwrap();
        assert_eq!(stream.get_ref().len(), after_first);
    }

    #[test]
    fn finish_flushes_and_returns_the_inner_writer() {
        let mut stream = PaddingOStream::with_padding(Vec::new(), 4, b'.');
        stream.write_all(b"xy").unwrap();
        let out = stream.finish().unwrap();
        assert_eq!(out.as_slice(), &b"xy.."[..]);
    }

    #[test]
    fn short_writes_are_counted_as_written() {
        let sink = Limited {
            data: Vec::new(),
            limit: 3,
        };
        let mut stream = PaddingOStream::with_padding(sink, 8, b'#');
        stream.write_all(b"0123456789").unwrap();
        assert_eq!(stream.bytes_out(), 2);
        stream.flush().unwrap();
        assert_eq!(stream.get_ref().data.as_slice(), &b"0123456789######"[..]);
    }

    #[test]
    fn errors_propagate() {
        let mut stream = PaddingOStream::new(Failing);
        assert!(stream.write(b"x").is_err());
        assert!(stream.flush().is_err());
    }
}
