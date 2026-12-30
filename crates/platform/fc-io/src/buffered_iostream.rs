//! Port of `libraries/fc/include/fc/io/buffered_iostream.hpp` and
//! `libraries/fc/src/io/buffered_iostream.cpp`.
//!
//! The C++ buffers are `boost::asio::streambuf`s; here they are a
//! [`VecDeque<u8>`] for input and a [`Vec<u8>`] for output. The buffering
//! policy is unchanged: input reads at most [`MINIMUM_READ_SIZE`] bytes ahead
//! and serves small requests from that buffer, while large requests go
//! straight to the inner stream; output collects everything and flushes it in
//! 2048-byte writes.
//!
//! The C++ `buffered_ostream` constructor takes a `bufsize` argument that its
//! implementation ignores, so [`BufferedOStream::new`] does not take one.

use super::iostream::{IStream, OStream};
use std::collections::VecDeque;
use std::io;

/// `detail::minimum_read_size`.
const MINIMUM_READ_SIZE: usize = 1024;

/// `fc::buffered_istream`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferedIStream<I: IStream> {
    inner: I,
    buffer: VecDeque<u8>,
}

impl<I: IStream> BufferedIStream<I> {
    pub fn new(inner: I) -> Self {
        Self {
            inner,
            buffer: VecDeque::new(),
        }
    }

    pub fn get_ref(&self) -> &I {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut I {
        &mut self.inner
    }

    pub fn into_inner(self) -> I {
        self.inner
    }

    /// The C++ `peek()`: the next byte without consuming it, reading more
    /// from the inner stream when the buffer is empty.
    pub fn peek(&mut self) -> io::Result<u8> {
        if self.buffer.is_empty() {
            let mut tmp = [0u8; MINIMUM_READ_SIZE];
            let read = self.inner.readsome(&mut tmp)?;
            for &b in &tmp[..read] {
                self.buffer.push_back(b);
            }
        }
        match self.buffer.front() {
            Some(&b) => Ok(b),
            None => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "at least one byte should be available, or eof should have been thrown",
            )),
        }
    }
}

impl<I: IStream> IStream for BufferedIStream<I> {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // The C++ header documents len > 0; keep a zero-length call harmless.
        if buf.is_empty() {
            return Ok(0);
        }

        // Serve what the buffer already has, without topping it up.
        let from_buffer = buf.len().min(self.buffer.len());
        for slot in &mut buf[..from_buffer] {
            *slot = self.buffer.pop_front().expect("length was checked");
        }
        if from_buffer > 0 {
            return Ok(from_buffer);
        }

        // A request larger than the read-ahead size goes straight through.
        if buf.len() > MINIMUM_READ_SIZE {
            return self.inner.readsome(buf);
        }

        let mut tmp = [0u8; MINIMUM_READ_SIZE];
        let read = self.inner.readsome(&mut tmp)?;
        let deliver = read.min(buf.len());
        buf[..deliver].copy_from_slice(&tmp[..deliver]);
        for &b in &tmp[deliver..read] {
            self.buffer.push_back(b);
        }
        Ok(deliver)
    }
}

/// `fc::buffered_ostream`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferedOStream<O: OStream> {
    inner: O,
    buffer: Vec<u8>,
}

impl<O: OStream> BufferedOStream<O> {
    pub fn new(inner: O) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
        }
    }

    pub fn get_ref(&self) -> &O {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut O {
        &mut self.inner
    }

    pub fn into_inner(self) -> O {
        self.inner
    }
}

impl<O: OStream> OStream for BufferedOStream<O> {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        // boost::asio::streambuf has no fixed limit, so sputn always stores
        // everything and the C++ never flushes from here.
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        const WRITE_BUFFER_SIZE: usize = 2048;
        let mut start = 0;
        while start < self.buffer.len() {
            let end = (start + WRITE_BUFFER_SIZE).min(self.buffer.len());
            self.inner.write(&self.buffer[start..end])?;
            start = end;
        }
        self.buffer.clear();
        self.inner.flush()
    }

    fn close(&mut self) -> io::Result<()> {
        self.flush()?;
        self.inner.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out its chunks one `readsome` at a time, then returns 0.
    struct Chunks {
        chunks: Vec<Vec<u8>>,
        next: usize,
    }

    impl Chunks {
        fn new(chunks: &[&[u8]]) -> Self {
            Self {
                chunks: chunks.iter().map(|c| c.to_vec()).collect(),
                next: 0,
            }
        }
    }

    impl IStream for Chunks {
        fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let chunk = match self.chunks.get(self.next) {
                Some(chunk) => chunk,
                None => return Ok(0),
            };
            let n = buf.len().min(chunk.len());
            buf[..n].copy_from_slice(&chunk[..n]);
            if n == chunk.len() {
                self.next += 1;
            } else {
                let rest = chunk[n..].to_vec();
                self.chunks[self.next] = rest;
            }
            Ok(n)
        }
    }

    struct FailingRead;

    impl IStream for FailingRead {
        fn readsome(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::InvalidInput, "boom"))
        }
    }

    #[test]
    fn small_reads_are_served_from_the_buffer() {
        let inner = Chunks::new(&[b"0123456789"]);
        let mut buffered = BufferedIStream::new(inner);

        let mut out = [0u8; 3];
        assert_eq!(buffered.readsome(&mut out).unwrap(), 3);
        assert_eq!(&out, b"012");

        let mut out = [0u8; 4];
        assert_eq!(buffered.readsome(&mut out).unwrap(), 4);
        assert_eq!(&out, b"3456");

        let mut out = [0u8; 4];
        assert_eq!(buffered.readsome(&mut out).unwrap(), 3);
        assert_eq!(&out[..3], b"789");
    }

    #[test]
    fn large_reads_bypass_the_buffer() {
        let inner = Chunks::new(&[b"short", b"a longer chunk"]);
        let mut buffered = BufferedIStream::new(inner);
        let mut big = [0u8; MINIMUM_READ_SIZE + 1];
        // The first request is large, so it goes straight to the inner stream
        // and gets only the first chunk.
        assert_eq!(buffered.readsome(&mut big).unwrap(), 5);
        assert_eq!(&big[..5], b"short");
        // Now a small read pulls the next chunk into the buffer.
        let mut small = [0u8; 4];
        assert_eq!(buffered.readsome(&mut small).unwrap(), 4);
        assert_eq!(&small, b"a lo");
    }

    #[test]
    fn peek_does_not_consume() {
        let inner = Chunks::new(&[b"xyz"]);
        let mut buffered = BufferedIStream::new(inner);
        assert_eq!(buffered.peek().unwrap(), b'x');
        assert_eq!(buffered.peek().unwrap(), b'x');
        let mut out = [0u8; 2];
        assert_eq!(buffered.readsome(&mut out).unwrap(), 2);
        assert_eq!(&out, b"xy");
    }

    #[test]
    fn peek_at_end_reports_the_cpp_assertion() {
        let inner = Chunks::new(&[]);
        let mut buffered = BufferedIStream::new(inner);
        let error = buffered.peek().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(
            error.to_string(),
            "at least one byte should be available, or eof should have been thrown"
        );
    }

    #[test]
    fn inner_errors_propagate() {
        let mut buffered = BufferedIStream::new(FailingRead);
        assert!(buffered.readsome(&mut [0u8; 4]).is_err());
        assert!(buffered.peek().is_err());
    }

    #[test]
    fn zero_length_read_is_harmless() {
        let mut buffered = BufferedIStream::new(Chunks::new(&[b"abc"]));
        assert_eq!(buffered.readsome(&mut []).unwrap(), 0);
        // Nothing was consumed.
        assert_eq!(buffered.peek().unwrap(), b'a');
    }

    #[test]
    fn output_is_buffered_until_flushed() {
        let mut buffered = BufferedOStream::new(Vec::new());
        buffered.write(b"hello").unwrap();
        buffered.put(b'!').unwrap();
        assert!(buffered.get_ref().is_empty());

        buffered.flush().unwrap();
        assert_eq!(buffered.get_ref(), b"hello!");
        assert!(buffered.buffer.is_empty());
    }

    #[test]
    fn close_flushes_first() {
        let mut buffered = BufferedOStream::new(Vec::new());
        buffered.write(b"bye").unwrap();
        buffered.close().unwrap();
        assert_eq!(buffered.into_inner(), b"bye");
    }
}
