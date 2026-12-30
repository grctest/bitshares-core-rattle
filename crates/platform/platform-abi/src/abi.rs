//! The C ABI types shared by Rattle and the remaining C++ node.
//!
//! See `docs/ABI.md` for the rules. This module is deliberately small: POD
//! structs, borrowed slices, owned buffers and a status code. There are no
//! C++ types and no exceptions across the boundary.
//!
//! `#[repr(C)]` is used on structs only. Rattle does not support `repr(C)` on
//! enums, so `Status` is a newtype over `i32` with associated constants.

/// Borrowed bytes: pointer plus length, valid only for the call.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Slice {
    pub ptr: *const u8,
    pub len: usize,
}

impl Slice {
    /// An empty borrowed slice. A function rather than a `const` so the value
    /// is not a static holding a raw pointer.
    pub fn empty() -> Slice {
        Slice {
            ptr: std::ptr::null(),
            len: 0,
        }
    }

    /// Borrow a Rust slice for the duration of a call.
    pub fn from_bytes(bytes: &[u8]) -> Slice {
        Slice {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// # Safety
    /// `ptr` must be valid for reads of `len` bytes for the returned lifetime,
    /// and the memory must not be mutated during it.
    ///
    /// @proof.assume: raw-pointer `slice::from_raw_parts` — accepted by TL-0009.
    pub unsafe fn as_bytes<'a>(&self) -> &'a [u8] {
        if self.len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(self.ptr, self.len)
        }
    }
}

/// Owned bytes returned across the boundary.
///
/// The producer's matching `free` function releases it; allocators are never
/// mixed.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Buffer {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
}

impl Buffer {
    /// An empty owned buffer (see [`Slice::empty`]).
    pub fn empty() -> Buffer {
        Buffer {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Give up ownership of the bytes and return them as a slice.
    ///
    /// # Safety
    /// The buffer must come from this ABI's allocator and be consumed once.
    ///
    /// @proof.assume: raw-pointer `Vec::from_raw_parts` — accepted by TL-0009.
    pub unsafe fn into_vec(self) -> Vec<u8> {
        if self.ptr.is_null() {
            Vec::new()
        } else {
            Vec::from_raw_parts(self.ptr, self.len, self.cap)
        }
    }

    /// Take ownership of a vector's bytes.
    pub fn from_vec(mut bytes: Vec<u8>) -> Buffer {
        let buffer = Buffer {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
            cap: bytes.capacity(),
        };
        std::mem::forget(bytes);
        buffer
    }
}

/// A status code. Zero is success; positive values are the error kinds below.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Status(pub i32);

impl Status {
    pub const OK: Status = Status(0);
    pub const INVALID_ARGUMENT: Status = Status(1);
    pub const OUT_OF_MEMORY: Status = Status(2);
    pub const IO: Status = Status(3);
    pub const NOT_FOUND: Status = Status(4);
    pub const INVALID_STATE: Status = Status(5);
    pub const UNSUPPORTED: Status = Status(6);
    pub const PANIC: Status = Status(7);
    pub const CANCELLED: Status = Status(8);

    pub fn is_ok(self) -> bool {
        self.0 == 0
    }

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "OK",
            1 => "INVALID_ARGUMENT",
            2 => "OUT_OF_MEMORY",
            3 => "IO",
            4 => "NOT_FOUND",
            5 => "INVALID_STATE",
            6 => "UNSUPPORTED",
            7 => "PANIC",
            8 => "CANCELLED",
            _ => "UNKNOWN",
        }
    }
}

impl From<Status> for i32 {
    fn from(status: Status) -> i32 {
        status.0
    }
}

/// The first fields of every versioned struct passed across the boundary.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub size: u32,
    pub version: u32,
}

impl Header {
    pub const fn new(size: u32, version: u32) -> Header {
        Header { size, version }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_c_compatible_on_64_bit() {
        assert_eq!(std::mem::size_of::<Slice>(), 16);
        assert_eq!(std::mem::align_of::<Slice>(), 8);
        assert_eq!(std::mem::size_of::<Buffer>(), 24);
        assert_eq!(std::mem::size_of::<Status>(), 4);
        assert_eq!(std::mem::size_of::<Header>(), 8);
    }

    #[test]
    fn status_values_are_stable() {
        assert_eq!(i32::from(Status::OK), 0);
        assert_eq!(i32::from(Status::UNSUPPORTED), 6);
        assert!(Status::OK.is_ok());
        assert!(!Status::IO.is_ok());
        assert_eq!(Status::CANCELLED.name(), "CANCELLED");
    }

    #[test]
    fn slices_and_buffers_round_trip() {
        let data = b"hello abi";
        let slice = Slice::from_bytes(data);
        assert_eq!(unsafe { slice.as_bytes() }, data);
        assert!(Slice::empty().is_empty());

        let buffer = Buffer::from_vec(data.to_vec());
        assert_eq!(buffer.len, data.len());
        assert_eq!(unsafe { buffer.into_vec() }, data);
    }
}
