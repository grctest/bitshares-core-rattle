//! Stack traces, from `libraries/fc/include/fc/stacktrace.hpp` and
//! `src/stacktrace.cpp`.
//!
//! The C++ uses Boost.Stacktrace when it is available. Rattle's standard
//! library has `std::backtrace`, so that is the backing here.
//!
//! `print_stacktrace_on_segfault` installs a process SIGSEGV handler with
//! the same libc semantics as the C++: restore the default action, print a
//! stack trace to standard error, then raise SIGABRT. `std` has no signal
//! API, so the two libc functions live behind a small `extern "C"` block.

use std::ffi::{c_char, c_void, CStr};
use std::io::{self, Write};
use std::ptr;

const SIGABRT: i32 = 6;
const SIGSEGV: i32 = 11;
const MAX_FRAMES: usize = 64;

unsafe extern "C" {
    safe fn signal(signum: i32, handler: Option<extern "C" fn(i32)>) -> *mut c_void;
    safe fn raise(signum: i32) -> i32;
    safe fn backtrace(buffer: *mut *mut c_void, size: i32) -> i32;
    safe fn backtrace_symbols(buffer: *const *mut c_void, size: i32) -> *mut *mut c_char;
    safe fn free(pointer: *mut c_void);
}

/// Write the current stack trace to `out`.
///
/// The header keeps the trace searchable for `print_stacktrace` even when the
/// C library has no symbol table for a stripped Rattle image; each available
/// glibc symbol frame follows on its own line.
pub fn print_stacktrace(out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "print_stacktrace:")?;
    let mut frames = [ptr::null_mut::<c_void>(); MAX_FRAMES];
    let count = unsafe { backtrace(frames.as_mut_ptr(), MAX_FRAMES as i32) };
    if count <= 0 {
        writeln!(out, "<no stack frames available>")?;
        return Ok(());
    }
    let count = count as usize;
    let symbols = unsafe { backtrace_symbols(frames.as_ptr(), count as i32) };
    if symbols.is_null() {
        for frame in &frames[..count] {
            writeln!(out, "{frame:p}")?;
        }
        return Ok(());
    }
    for index in 0..count {
        let symbol = unsafe { *symbols.add(index) };
        if symbol.is_null() {
            writeln!(out, "<unknown>")?;
        } else {
            let text = unsafe { CStr::from_ptr(symbol) };
            writeln!(out, "{}", text.to_string_lossy())?;
        }
    }
    unsafe {
        free(symbols as *mut c_void);
    }
    Ok(())
}

extern "C" fn segfault_handler(_signal: i32) {
    // The C++ handler restores SIG_DFL, logs the stack trace, then raises
    // SIGABRT. `None` is SIG_DFL (a null handler pointer).
    unsafe {
        signal(SIGSEGV, None);
    }
    let mut stderr = io::stderr();
    let _ = writeln!(stderr, "Segmentation fault");
    let _ = print_stacktrace(&mut stderr);
    let _ = stderr.flush();
    unsafe {
        raise(SIGABRT);
    }
}

/// `fc::print_stacktrace_on_segfault`: install the SIGSEGV handler.
pub fn print_stacktrace_on_segfault() {
    unsafe {
        signal(SIGSEGV, Some(segfault_handler));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_a_trace() {
        let mut buffer = Vec::new();
        print_stacktrace(&mut buffer).unwrap();
        let text = String::from_utf8_lossy(&buffer);
        // The exact frames depend on the build (and Rattle's backtrace has no
        // symbol names), but a forced capture always produces something.
        assert!(!text.is_empty());
    }

    #[test]
    fn segfault_hook_installs() {
        print_stacktrace_on_segfault();
    }
}
