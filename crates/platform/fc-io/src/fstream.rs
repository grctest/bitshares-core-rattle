//! Port of `libraries/fc/include/fc/io/fstream.hpp` and
//! `libraries/fc/src/io/fstream.cpp`.
//!
//! The C++ classes wrap `boost::filesystem::ofstream` and
//! `boost::filesystem::ifstream`; here they wrap [`std::fs::File`]. Both keep
//! the C++ shape: an object that may be closed or not yet opened, with
//! explicit `open`, `close` and `flush`.
//!
//! ## Open modes
//!
//! `ofstream::open` always adds `std::ios_base::out | std::ios_base::binary`
//! to the requested mode. [`OpenMode`] keeps the libstdc++ bit values, and
//! [`OFStream::open_with_mode`] maps them onto [`OpenOptions`] the way
//! libstdc++ maps them onto `fopen` modes:
//!
//! | C++ mode | `fopen` | Rust |
//! |---|---|---|
//! | `out` | `w` | write, truncate, create |
//! | `out \| app` | `a` | write, append, create |
//! | `out \| in` | `r+` | read, write |
//! | `out \| in \| trunc` | `w+` | read, write, truncate, create |
//! | `out \| in \| app` | `a+` | read, write, append, create |
//!
//! `ifstream::open` ignores its mode argument in the C++ (it always passes
//! `std::ios::binary`), so [`IFStream::open_with_mode`] ignores it too.
//!
//! ## Deliberate differences
//!
//! - The C++ iostreams report failures through stream state bits and never
//!   throw for these calls (no exception mask is set), so a failed write is
//!   silently lost. These methods return [`io::Error`] instead, which keeps
//!   "not open", end of file and the OS error distinguishable.
//! - `read_file_contents` returns `io::Result<String>`; the C++ leaves
//!   `result` empty when the file cannot be opened. Text is converted with
//!   `from_utf8_lossy`, since a C++ `std::string` holds arbitrary bytes.
//! - `readsome` on a file is the C++ sequence exactly: one buffered read, and
//!   when it yields nothing, a one-byte `read` (which fails at end of file)
//!   followed by another read of the rest.

use super::iostream::{IStream, OStream};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// `std::ios_base::openmode`, with the libstdc++ bit values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct OpenMode(u32);

impl OpenMode {
    /// `std::ios_base::app`.
    pub const APP: OpenMode = OpenMode(1);
    /// `std::ios_base::ate`.
    pub const ATE: OpenMode = OpenMode(2);
    /// `std::ios_base::binary`.
    pub const BINARY: OpenMode = OpenMode(4);
    /// `std::ios_base::in`.
    pub const IN: OpenMode = OpenMode(8);
    /// `std::ios_base::out`.
    pub const OUT: OpenMode = OpenMode(16);
    /// `std::ios_base::trunc`.
    pub const TRUNC: OpenMode = OpenMode(32);

    /// No bits set.
    pub const fn empty() -> OpenMode {
        OpenMode(0)
    }

    /// The raw bit pattern, as `openmode` has in C++.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Build from a raw bit pattern.
    pub const fn from_bits(bits: u32) -> OpenMode {
        OpenMode(bits)
    }

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: OpenMode) -> bool {
        (self.0 & other.0) == other.0
    }

    /// The union of two modes.
    pub const fn union(self, other: OpenMode) -> OpenMode {
        OpenMode(self.0 | other.0)
    }
}

impl std::ops::BitOr for OpenMode {
    type Output = OpenMode;

    fn bitor(self, other: OpenMode) -> OpenMode {
        OpenMode(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for OpenMode {
    fn bitor_assign(&mut self, other: OpenMode) {
        self.0 |= other.0;
    }
}

/// `std::ios_base::seekdir`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekDir {
    /// `std::ios_base::beg`.
    Beg,
    /// `std::ios_base::cur`.
    Cur,
    /// `std::ios_base::end`.
    End,
}

/// The `fc::eof_exception` that the C++ file streams throw.
fn eof_error() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "ifstream")
}

/// The options that `ofstream::open` gives libstdc++'s `filebuf`.
fn ofstream_options(mode: OpenMode) -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    if mode.contains(OpenMode::IN) {
        options.read(true);
    }
    if mode.contains(OpenMode::APP) {
        options.append(true);
        options.create(true);
    } else if mode.contains(OpenMode::TRUNC) || !mode.contains(OpenMode::IN) {
        options.truncate(true);
        options.create(true);
    }
    options
}

/// `fc::ofstream`.
#[derive(Debug, Default)]
pub struct OFStream {
    file: Option<File>,
}

impl OFStream {
    /// `ofstream()`: not open yet.
    pub fn new() -> Self {
        OFStream { file: None }
    }

    /// `ofstream(file)`: open with `out | binary`.
    pub fn from_path(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut stream = OFStream::new();
        stream.open(path)?;
        Ok(stream)
    }

    /// `open(file)` with the C++ default mode, `out | binary`.
    pub fn open(&mut self, path: impl AsRef<Path>) -> io::Result<()> {
        self.open_with_mode(path, OpenMode::OUT | OpenMode::BINARY)
    }

    /// `open(file, m)`: the C++ adds `out | binary` to `m`.
    pub fn open_with_mode(&mut self, path: impl AsRef<Path>, mode: OpenMode) -> io::Result<()> {
        let mode = mode | OpenMode::OUT | OpenMode::BINARY;
        let file = ofstream_options(mode).open(path)?;
        self.file = Some(file);
        if mode.contains(OpenMode::ATE) {
            if let Some(file) = self.file.as_mut() {
                file.seek(SeekFrom::End(0))?;
            }
        }
        Ok(())
    }

    /// Whether a file is open.
    pub fn is_open(&self) -> bool {
        self.file.is_some()
    }

    fn file_mut(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "ofstream is not open")
        })
    }

    /// `writesome(buf, len)`: write every byte and report the length.
    pub fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file_mut()?.write_all(buf)?;
        Ok(buf.len())
    }

    /// `put(char)`.
    pub fn put(&mut self, c: u8) -> io::Result<()> {
        self.file_mut()?.write_all(&[c])
    }

    /// `close()`.
    pub fn close(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        Ok(())
    }

    /// `flush()`.
    pub fn flush(&mut self) -> io::Result<()> {
        self.file_mut()?.flush()
    }
}

impl OStream for OFStream {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        OFStream::writesome(self, buf)
    }

    fn close(&mut self) -> io::Result<()> {
        OFStream::close(self)
    }

    fn flush(&mut self) -> io::Result<()> {
        OFStream::flush(self)
    }
}

/// `fc::ifstream`.
#[derive(Debug, Default)]
pub struct IFStream {
    file: Option<File>,
    /// The C++ `!ifs.good()`: set by a short read and cleared by a seek.
    eof: bool,
}

impl IFStream {
    /// `ifstream()`: not open yet.
    pub fn new() -> Self {
        IFStream {
            file: None,
            eof: false,
        }
    }

    /// `ifstream(file)`: open for binary reading.
    pub fn from_path(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut stream = IFStream::new();
        stream.open(path)?;
        Ok(stream)
    }

    /// `open(file, binary)`.
    pub fn open(&mut self, path: impl AsRef<Path>) -> io::Result<()> {
        self.open_with_mode(path, OpenMode::BINARY)
    }

    /// `open(file, m)`: the C++ ignores `m` and opens `std::ios::binary`.
    pub fn open_with_mode(&mut self, path: impl AsRef<Path>, _mode: OpenMode) -> io::Result<()> {
        self.file = Some(OpenOptions::new().read(true).open(path)?);
        self.eof = false;
        Ok(())
    }

    /// Whether a file is open.
    pub fn is_open(&self) -> bool {
        self.file.is_some()
    }

    fn file_mut(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "ifstream is not open")
        })
    }

    /// `readsome(buf, len)`.
    pub fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut read = if self.eof {
            0
        } else {
            self.file_mut()?.read(buf)?
        };
        if read == 0 {
            // The C++ read(buf, 1) throws at end of file.
            self.read(&mut buf[..1])?;
            read = 1;
            if buf.len() > 1 {
                read += self.file_mut()?.read(&mut buf[1..])?;
            }
        }
        Ok(read)
    }

    /// `read(buf, len)`: fill the buffer or throw `eof_exception`.
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<()> {
        if self.eof() {
            return Err(eof_error());
        }
        let mut done = 0;
        while done < buf.len() {
            let n = self.file_mut()?.read(&mut buf[done..])?;
            if n == 0 {
                break;
            }
            done += n;
        }
        if done < buf.len() {
            self.eof = true;
            return Err(eof_error());
        }
        Ok(())
    }

    /// `seekg(p, d)`: seek and clear the end-of-file state.
    pub fn seekg(&mut self, position: u64, dir: SeekDir) -> io::Result<()> {
        let from = match dir {
            SeekDir::Beg => SeekFrom::Start(position),
            SeekDir::Cur => SeekFrom::Current(position as i64),
            SeekDir::End => SeekFrom::End(position as i64),
        };
        self.file_mut()?.seek(from)?;
        self.eof = false;
        Ok(())
    }

    /// `get(char&)`: read one byte.
    pub fn get_into(&mut self, c: &mut u8) -> io::Result<()> {
        self.read(std::slice::from_mut(c))
    }

    /// `close()`.
    pub fn close(&mut self) -> io::Result<()> {
        self.file = None;
        Ok(())
    }

    /// `eof()`, which the C++ defines as `!ifs.good()`.
    pub fn eof(&self) -> bool {
        self.eof
    }
}

impl IStream for IFStream {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        IFStream::readsome(self, buf)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<()> {
        IFStream::read(self, buf)
    }
}

/// `fc::read_file_contents`: the whole file as text.
pub fn read_file_contents(filename: impl AsRef<Path>) -> io::Result<String> {
    let mut file = File::open(filename)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique path in the temporary directory.
    fn temp_path(name: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!(
            "fc-io-fstream-{}-{}-{}",
            std::process::id(),
            unique,
            name
        ))
    }

    fn cleanup(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn writes_and_reads_back() {
        let path = temp_path("roundtrip");
        {
            let mut out = OFStream::from_path(&path).unwrap();
            assert!(out.is_open());
            assert_eq!(out.writesome(b"hello").unwrap(), 5);
            out.put(b' ').unwrap();
            out.write(b"world").unwrap();
            out.flush().unwrap();
            out.close().unwrap();
            assert!(!out.is_open());
        }
        let contents = read_file_contents(&path).unwrap();
        assert_eq!(contents, "hello world");

        let mut input = IFStream::from_path(&path).unwrap();
        let mut buf = [0u8; 5];
        assert_eq!(input.readsome(&mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        input.read(&mut buf).unwrap();
        assert_eq!(&buf, b" worl");
        let mut last = [0u8; 1];
        input.read(&mut last).unwrap();
        assert_eq!(&last, b"d");
        assert!(!input.eof());
        assert!(input.read(&mut last).is_err());
        assert!(input.eof());
        cleanup(&path);
    }

    #[test]
    fn append_mode_keeps_the_old_contents() {
        let path = temp_path("append");
        {
            let mut out = OFStream::from_path(&path).unwrap();
            out.write(b"first").unwrap();
        }
        {
            let mut out = OFStream::new();
            out.open_with_mode(&path, OpenMode::OUT | OpenMode::APP).unwrap();
            out.write(b"-second").unwrap();
            out.close().unwrap();
        }
        assert_eq!(read_file_contents(&path).unwrap(), "first-second");
        cleanup(&path);
    }

    #[test]
    fn default_mode_truncates() {
        let path = temp_path("truncate");
        std::fs::write(&path, b"old contents").unwrap();
        {
            let mut out = OFStream::from_path(&path).unwrap();
            out.write(b"new").unwrap();
        }
        assert_eq!(read_file_contents(&path).unwrap(), "new");
        cleanup(&path);
    }

    #[test]
    fn seeks_clear_eof() {
        let path = temp_path("seek");
        std::fs::write(&path, b"abcdef").unwrap();
        let mut input = IFStream::from_path(&path).unwrap();
        let mut buf = [0u8; 6];
        input.read(&mut buf).unwrap();
        assert_eq!(&buf, b"abcdef");
        // Reading at the end sets the eof state.
        assert!(input.read(&mut [0u8; 1]).is_err());
        assert!(input.eof());
        input.seekg(2, SeekDir::Beg).unwrap();
        assert!(!input.eof());
        input.read(&mut buf[..2]).unwrap();
        assert_eq!(&buf[..2], b"cd");
        input.seekg(0, SeekDir::Cur).unwrap();
        input.read(&mut buf[..2]).unwrap();
        assert_eq!(&buf[..2], b"ef");
        // `seekg` takes a size_t in C++, so seeking backwards from the end
        // means passing a wrapped value, exactly as here.
        input.seekg((-6i64) as u64, SeekDir::End).unwrap();
        input.read(&mut buf[..6]).unwrap();
        assert_eq!(&buf, b"abcdef");
        cleanup(&path);
    }

    #[test]
    fn readsome_at_eof_reports_eof() {
        let path = temp_path("readsome-eof");
        std::fs::write(&path, b"x").unwrap();
        let mut input = IFStream::from_path(&path).unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(input.readsome(&mut buf).unwrap(), 1);
        assert_eq!(&buf[..1], b"x");
        assert!(input.readsome(&mut buf).is_err());
        assert!(input.eof());
        // A zero-length request is harmless.
        assert_eq!(input.readsome(&mut []).unwrap(), 0);
        cleanup(&path);
    }

    #[test]
    fn short_read_is_an_eof_error() {
        let path = temp_path("short");
        std::fs::write(&path, b"ab").unwrap();
        let mut input = IFStream::from_path(&path).unwrap();
        let error = input.read(&mut [0u8; 3]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        cleanup(&path);
    }

    #[test]
    fn operations_on_a_closed_stream_fail() {
        let mut out = OFStream::new();
        let error = out.writesome(b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        let mut input = IFStream::new();
        let error = input.readsome(&mut [0u8; 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    }

    #[test]
    fn reads_one_byte_and_reads_shared_buffers() {
        let path = temp_path("get");
        std::fs::write(&path, b"hi").unwrap();
        let mut input = IFStream::from_path(&path).unwrap();
        let mut c = 0u8;
        input.get_into(&mut c).unwrap();
        assert_eq!(c, b'h');
        // The IStream::get helper reads through `read`.
        assert_eq!(IStream::get(&mut input).unwrap(), b'i');
        cleanup(&path);
    }

    #[test]
    fn missing_file_is_an_error() {
        let path = temp_path("missing");
        cleanup(&path);
        assert!(IFStream::from_path(&path).is_err());
        assert!(read_file_contents(&path).is_err());
    }
}
