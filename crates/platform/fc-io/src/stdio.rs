//! Port of `libraries/fc/include/fc/io/stdio.hpp` and the stdio part of
//! `libraries/fc/src/io/iostream.cpp`.
//!
//! The C++ header declares `cout_t`, `cerr_t` and `cin_t`, and the source
//! defines the process-wide references `fc::cout`, `fc::cerr` and `fc::cin`
//! (plus the `shared_ptr` versions). `cin` is special: it owns a background
//! thread that reads standard input into a ring buffer, and its `read` waits on
//! promises for that thread.
//!
//! Rattle has no process-global mutable stream objects, so there are no
//! globals here: [`Cout`], [`Cerr`] and [`Cin`] are handles that a caller
//! creates. They keep the C++ observable behavior:
//!
//! - `cout_t::writesome` writes to standard output and returns the length;
//!   `close` does nothing and `flush` flushes.
//! - `cerr_t` is the same on standard error.
//! - `cin_t::readsome` returns at least one byte or throws `eof_exception`;
//!   `read` fills the whole buffer or throws at end of file. [`Cin`] reads
//!   standard input directly (no thread or ring buffer is needed when the
//!   read is blocking anyway) and records the end-of-file state for
//!   [`Cin::eof`].
//!
//! The `shared_ptr` overloads are ownership adapters for C++ callers, so they
//! are not ported; pass `&mut` handles instead.

use super::iostream::{IStream, OStream};
use std::io::{self, Read, Write};

/// `fc::cout_t`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cout;

impl Cout {
    /// The C++ global's constructor, spelled as a new handle.
    pub fn new() -> Self {
        Cout
    }
}

impl OStream for Cout {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().write(buf)
    }

    fn close(&mut self) -> io::Result<()> {
        // The C++ `cout_t::close` is empty.
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

/// `fc::cerr_t`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cerr;

impl Cerr {
    /// The C++ global's constructor, spelled as a new handle.
    pub fn new() -> Self {
        Cerr
    }
}

impl OStream for Cerr {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stderr().write(buf)
    }

    fn close(&mut self) -> io::Result<()> {
        // The C++ `cerr_t::close` is empty.
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stderr().flush()
    }
}

/// `fc::cin_t`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cin {
    eof: bool,
}

impl Cin {
    /// The C++ global's constructor, spelled as a new handle.
    pub fn new() -> Self {
        Cin { eof: false }
    }

    /// `cin_t::eof`, which the C++ reads from the input buffer's flag.
    pub fn eof(&self) -> bool {
        self.eof
    }
}

/// The `cin_t::readsome` body over any reader, so that it can be tested
/// without standard input.
fn read_some<R: Read>(reader: &mut R, buf: &mut [u8], eof: &mut bool) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    let n = reader.read(buf)?;
    if n == 0 {
        *eof = true;
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "cin"));
    }
    Ok(n)
}

impl IStream for Cin {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read_some(&mut io::stdin(), buf, &mut self.eof)
    }

    /// `cin_t::read`: fill `buf` or throw at end of file.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.readsome(&mut buf[done..])?;
            if n == 0 {
                self.eof = true;
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "cin"));
            }
            done += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cout_and_cerr_write_flush_and_close() {
        let mut out = Cout::new();
        assert_eq!(out.writesome(b"").unwrap(), 0);
        out.flush().unwrap();
        out.close().unwrap();
        let mut err = Cerr::new();
        assert_eq!(err.writesome(b"").unwrap(), 0);
        err.flush().unwrap();
        err.close().unwrap();
    }

    #[test]
    fn cin_starts_without_eof() {
        let mut input = Cin::new();
        assert!(!input.eof());
        assert_eq!(input.readsome(&mut []).unwrap(), 0);
        assert!(!input.eof());
    }

    #[test]
    fn read_some_delivers_bytes_then_reports_eof() {
        let mut reader: &[u8] = b"ab";
        let mut eof = false;
        let mut buf = [0u8; 4];
        assert_eq!(read_some(&mut reader, &mut buf, &mut eof).unwrap(), 2);
        assert_eq!(&buf[..2], b"ab");
        assert!(!eof);
        let error = read_some(&mut reader, &mut buf, &mut eof).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(eof);
    }

    #[test]
    fn read_fills_the_buffer_or_fails() {
        let mut reader: &[u8] = b"abc";
        let mut eof = false;
        let mut buf = [0u8; 3];
        let mut done = 0;
        while done < buf.len() {
            let n = read_some(&mut reader, &mut buf[done..], &mut eof).unwrap();
            done += n;
        }
        assert_eq!(&buf, b"abc");
        assert!(read_some(&mut reader, &mut buf, &mut eof).is_err());
    }
}
