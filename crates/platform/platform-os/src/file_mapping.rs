//! Port of `libraries/fc/src/interprocess/file_mapping.cpp` and
//! `libraries/fc/include/fc/interprocess/file_mapping.hpp`.
//!
//! `fc::file_mapping` and `fc::mapped_region` wrap
//! `boost::interprocess::file_mapping` and `mapped_region`, which on Linux are
//! `open` plus `mmap`. Rust's standard library has no `mmap`, so this module
//! declares what it needs from libc:
//!
//! | symbol | used by |
//! |---|---|
//! | `mmap` | [`MappedRegion::map`] |
//! | `munmap` | [`MappedRegion::unmap`] and `Drop` |
//! | `msync` | [`MappedRegion::flush`] |
//! | `__errno_location` | the error of a failed call |
//!
//! `mprotect` is not declared: the C++ class never changes a mapping's
//! protection. Neither is `mremap`: it has no remap or grow operation. The
//! mapping is `MAP_SHARED`, as Boost's file mapping is, so writes reach the
//! file and [`flush`](MappedRegion::flush) can sync them.
//!
//! This is the FFI boundary that `docs/ABI.md` describes and that entry
//! TL-0002 of `docs/TRUST_LEDGER.md` records: the binding is assumed to match
//! Linux semantics. It is kept behind safe types. [`FileMapping`] owns an
//! open [`File`], and [`MappedRegion`] owns one mapping, which it releases
//! exactly once, in [`MappedRegion::unmap`] or in `Drop`.
//!
//! Differences from the C++:
//!
//! - The C++ takes `const char*`; these take `AsRef<Path>`.
//! - The C++ throws `boost::interprocess_exception`; these return
//!   [`io::Error`] with the OS error.
//! - A zero `size` maps from `start` to the end of the file, as in Boost. A
//!   zero-length mapping is refused with `InvalidInput`, since `mmap` cannot
//!   make one.
//! - `MappedRegion` is not `Send` or `Sync`: it holds a raw pointer. The C++
//!   class can be moved and shared, but nothing here needs that yet.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;

/// `fc::mode_t` from `file_mapping.hpp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// `fc::read_only`: maps with `PROT_READ`.
    ReadOnly,
    /// `fc::write_only`: the C++ maps it read-write anyway.
    WriteOnly,
    /// `fc::read_write`: maps with `PROT_READ | PROT_WRITE`.
    ReadWrite,
}

impl Mode {
    /// The C++ test `m == read_only`.
    pub fn is_read_only(self) -> bool {
        self == Mode::ReadOnly
    }

    /// The `PROT_*` argument that the C++ passes on.
    fn protection(self) -> i32 {
        if self.is_read_only() { PROT_READ } else { PROT_READ | PROT_WRITE }
    }
}

// Linux x86-64 <bits/mman-linux.h>.
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MS_SYNC: i32 = 4;

/// The x86-64 Linux page size. `mmap` offsets and `msync` addresses are
/// multiples of it.
const PAGE_SIZE: u64 = 4096;

unsafe extern "C" {
    safe fn mmap(
        address: *mut u8,
        length: usize,
        protection: i32,
        flags: i32,
        descriptor: i32,
        offset: i64,
    ) -> *mut u8;
    safe fn munmap(address: *mut u8, length: usize) -> i32;
    safe fn msync(address: *mut u8, length: usize, flags: i32) -> i32;
    safe fn __errno_location() -> *mut i32;
}

/// The error of the last failed libc call.
fn last_os_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { *__errno_location() })
}

/// `(void*)-1`, which `mmap` returns on failure.
fn is_map_failed(address: *mut u8) -> bool {
    address.addr() == usize::MAX
}

fn empty_region() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "cannot map an empty region")
}

/// `fc::file_mapping`: an open file whose regions can be mapped.
#[derive(Debug)]
pub struct FileMapping {
    file: File,
    mode: Mode,
}

impl FileMapping {
    /// `file_mapping(const char* file, mode_t m)`.
    ///
    /// The file must exist: the C++ opens it, and never creates or truncates
    /// it. `ReadOnly` opens it read-only, and every other mode opens it
    /// read-write, exactly as the C++ does.
    pub fn open<P: AsRef<Path>>(path: P, mode: Mode) -> io::Result<FileMapping> {
        let mut options = OpenOptions::new();
        options.read(true);
        if !mode.is_read_only() {
            options.write(true);
        }
        Ok(FileMapping { file: options.open(path)?, mode })
    }

    /// The open file.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// The mode it was opened with.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Its length right now.
    pub fn size(&self) -> io::Result<u64> {
        self.file.metadata().map(|metadata| metadata.len())
    }

    /// The descriptor that `mmap` maps.
    pub fn descriptor(&self) -> i32 {
        self.file.as_raw_fd()
    }
}

/// `fc::mapped_region`: a mapping of part of a [`FileMapping`].
///
/// Dropping it unmaps. [`unmap`](Self::unmap) does it early and reports an
/// error; the drop then does nothing, so a mapping is released once.
pub struct MappedRegion {
    /// The address the C++ returns from `get_address`.
    address: *mut u8,
    /// The length the caller asked for, from `get_size`.
    len: usize,
    mode: Mode,
    /// What `munmap` releases: the page-aligned start and the full length.
    map_address: *mut u8,
    map_len: usize,
}

impl MappedRegion {
    /// `mapped_region(const file_mapping&, mode_t, uint64_t start, size_t size)`.
    ///
    /// `start` need not be page-aligned; like Boost, the mapping is rounded
    /// down to the page and the address is adjusted by the difference. A
    /// `size` of 0 maps to the end of the file. If the region reaches past the
    /// end of the file, `mmap` still makes it, but touching a page that the
    /// file does not back faults.
    pub fn map(fm: &FileMapping, mode: Mode, start: u64, size: usize) -> io::Result<MappedRegion> {
        let file_len = fm.size()?;
        let len = if size == 0 {
            if start >= file_len {
                return Err(empty_region());
            }
            (file_len - start) as usize
        } else {
            size
        };
        if len == 0 {
            return Err(empty_region());
        }

        let aligned = start - start % PAGE_SIZE;
        let delta = (start - aligned) as usize;
        let map_len = len
            .checked_add(delta)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mapping length overflows"))?;
        if aligned > i64::MAX as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "mapping offset does not fit off_t"));
        }

        let mapped = unsafe {
            // @proof.assume: FFI `mmap` binding matches Linux semantics — accepted
            // by TL-0002/TL-0009.
            mmap(ptr::null_mut(), map_len, mode.protection(), MAP_SHARED, fm.descriptor(), aligned as i64)
        };
        if is_map_failed(mapped) {
            return Err(last_os_error());
        }
        Ok(MappedRegion {
            address: unsafe { mapped.add(delta) },
            len,
            mode,
            map_address: mapped,
            map_len,
        })
    }

    /// `mapped_region(const file_mapping&, mode_t)`: the whole file.
    pub fn map_all(fm: &FileMapping, mode: Mode) -> io::Result<MappedRegion> {
        MappedRegion::map(fm, mode, 0, 0)
    }

    /// `get_address`. Reading or writing through it is `unsafe`.
    pub fn address(&self) -> *mut u8 {
        self.address
    }

    /// `get_size`.
    pub fn size(&self) -> usize {
        self.len
    }

    /// The mode it was mapped with.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether writes through the mapping are allowed.
    pub fn is_writable(&self) -> bool {
        !self.mode.is_read_only()
    }

    /// `flush`: `msync(MS_SYNC)` over the whole mapping.
    pub fn flush(&self) -> io::Result<()> {
        if self.map_len == 0 {
            return Ok(());
        }
        let answer = unsafe {
            // @proof.assume: FFI `msync` binding matches Linux semantics — accepted
            // by TL-0002/TL-0009.
            msync(self.map_address, self.map_len, MS_SYNC)
        };
        if answer == 0 { Ok(()) } else { Err(last_os_error()) }
    }

    /// The mapped bytes.
    ///
    /// The file must not shrink while this lives, exactly as for the C++
    /// pointer; a page that the file no longer backs faults.
    pub     fn as_slice(&self) -> &[u8] {
        // @proof.assume: raw-pointer `slice::from_raw_parts` over the mapped region
        // — accepted by TL-0002/TL-0009 (the mapping is backed by the file).
        unsafe { std::slice::from_raw_parts(self.address, self.len) }
    }

    /// The mapped bytes for writing, or `None` for a read-only mapping.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if !self.is_writable() {
            return None;
        }
        Some(unsafe {
            // @proof.assume: raw-pointer `slice::from_raw_parts_mut` over the mapped
            // region — accepted by TL-0002/TL-0009 (the mapping is backed by the file).
            std::slice::from_raw_parts_mut(self.address, self.len)
        })
    }

    /// `munmap` now, reporting an error, unlike `Drop`.
    pub fn unmap(mut self) -> io::Result<()> {
        self.unmap_inner()
    }

    fn unmap_inner(&mut self) -> io::Result<()> {
        if self.map_len == 0 {
            return Ok(());
        }
        let answer = unsafe {
            // @proof.assume: FFI `munmap` binding matches Linux semantics — accepted
            // by TL-0002/TL-0009.
            munmap(self.map_address, self.map_len)
        };
        self.map_address = ptr::null_mut();
        self.address = ptr::null_mut();
        self.map_len = 0;
        self.len = 0;
        if answer == 0 { Ok(()) } else { Err(last_os_error()) }
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        let _ = self.unmap_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::{temp_directory_path, unique_path};
    use std::fs;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let path = temp_directory_path().join(unique_path());
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index % 251) as u8).collect()
    }

    #[test]
    fn maps_a_file_read_only() {
        let temp = TempDir::new();
        let bytes = pattern(4096);
        let path = temp.file("read.bin", &bytes);

        let mapping = FileMapping::open(&path, Mode::ReadOnly).unwrap();
        assert_eq!(mapping.mode(), Mode::ReadOnly);
        assert_eq!(mapping.size().unwrap(), 4096);

        let region = MappedRegion::map_all(&mapping, Mode::ReadOnly).unwrap();
        assert_eq!(region.size(), 4096);
        assert_eq!(region.as_slice(), bytes.as_slice());
        assert!(!region.is_writable());
        assert!(region.flush().is_ok());
    }

    #[test]
    fn writes_back_through_the_mapping() {
        let temp = TempDir::new();
        let path = temp.file("write.bin", &[0u8; 4096]);

        let mapping = FileMapping::open(&path, Mode::ReadWrite).unwrap();
        let mut region = MappedRegion::map_all(&mapping, Mode::ReadWrite).unwrap();
        {
            let bytes = region.as_mut_slice().unwrap();
            bytes[0] = 0xde;
            bytes[1] = 0xad;
            bytes[4095] = 0xff;
        }
        region.flush().unwrap();
        drop(region);
        drop(mapping);

        let written = fs::read(&path).unwrap();
        assert_eq!(&written[..2], &[0xde, 0xad]);
        assert_eq!(written[4095], 0xff);
    }

    #[test]
    fn maps_more_than_the_file_holds() {
        let temp = TempDir::new();
        let path = temp.file("short.bin", b"0123456789abcdef");
        let mapping = FileMapping::open(&path, Mode::ReadOnly).unwrap();

        let region = MappedRegion::map(&mapping, Mode::ReadOnly, 0, 8192).unwrap();
        assert_eq!(region.size(), 8192);
        // Only the file-backed prefix is safe to touch.
        assert_eq!(&region.as_slice()[..16], b"0123456789abcdef");
    }

    #[test]
    fn maps_from_an_unaligned_offset() {
        let temp = TempDir::new();
        let bytes = pattern(8192);
        let path = temp.file("offset.bin", &bytes);
        let mapping = FileMapping::open(&path, Mode::ReadOnly).unwrap();

        let region = MappedRegion::map(&mapping, Mode::ReadOnly, 100, 16).unwrap();
        assert_eq!(region.size(), 16);
        assert_eq!(region.as_slice(), &bytes[100..116]);
    }

    #[test]
    fn unmaps_once() {
        let temp = TempDir::new();
        let path = temp.file("once.bin", b"x");
        let mapping = FileMapping::open(&path, Mode::ReadWrite).unwrap();

        for _ in 0..64 {
            let region = MappedRegion::map_all(&mapping, Mode::ReadWrite).unwrap();
            drop(region);
        }

        let region = MappedRegion::map_all(&mapping, Mode::ReadWrite).unwrap();
        region.unmap().unwrap();
        // `unmap` consumed the region; its drop ran inside and did not
        // unmap a second time.
    }

    #[test]
    fn refuses_missing_and_empty_files() {
        let temp = TempDir::new();
        let missing = temp.path().join("missing.bin");
        assert!(FileMapping::open(&missing, Mode::ReadOnly).is_err());

        let empty = temp.file("empty.bin", b"");
        let mapping = FileMapping::open(&empty, Mode::ReadOnly).unwrap();
        assert!(MappedRegion::map_all(&mapping, Mode::ReadOnly).is_err());
    }

    #[test]
    fn opening_does_not_create_or_truncate() {
        let temp = TempDir::new();
        let path = temp.file("keep.bin", b"keep");

        let mapping = FileMapping::open(&path, Mode::ReadWrite).unwrap();
        drop(mapping);
        assert_eq!(fs::read(&path).unwrap(), b"keep");

        let created = temp.path().join("new.bin");
        assert!(FileMapping::open(&created, Mode::ReadWrite).is_err());
        assert!(!created.exists());
    }
}
