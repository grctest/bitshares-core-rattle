//! Port of `libraries/fc/src/interprocess/signals.cpp` and
//! `libraries/fc/include/fc/interprocess/signals.hpp`.
//!
//! The C++ `set_signal_handler(handler, signal_num)` builds a
//! `boost::asio::signal_set` on the global io_service, starts an async wait,
//! and returns the `shared_ptr` that keeps it alive. `handler` runs on the
//! ASIO thread, and the wait cancels itself after the first signal.
//!
//! There is no ASIO event loop here, so the port splits that in two:
//!
//! - [`SignalHandler::subscribe`] (also [`set_signal_handler`]) blocks
//!   `signal_num` for the calling thread and opens a Linux `signalfd` for it.
//!   Blocking is what turns a signal into a readable event instead of its
//!   default action; the C++ leaves the mask alone because ASIO installs its
//!   own handler.
//! - [`SignalHandler::wait`] reads one signal and calls the handler on the
//!   calling thread. A caller that wants the C++'s background dispatch can
//!   run `wait` in a thread of its own.
//!
//! Dropping the handler closes the descriptor and restores the previous
//! signal mask, like `signal_set`'s destructor.
//!
//! Not ported, and why:
//!
//! - The asynchronous dispatch on the io_service thread, and
//!   `boost::asio::signal_set::cancel`, beyond [`SignalHandler::cancel`],
//!   which closes the descriptor.
//! - The `boost::system::error_code` that the C++ lambda receives: a closed
//!   descriptor is an [`io::Error`] from `wait`.
//!
//! Rattle's own `std::signal` has a `Signals` type over `signalfd` too, but it
//! is not in the host Rust standard library that this dialect file is also
//! checked against, so the declarations are made here. They carry the same
//! kind of assumption as TL-0002 in `docs/TRUST_LEDGER.md`: that the libc
//! binding matches Linux semantics.
//!
//! FFI: `sigemptyset`, `sigaddset`, `pthread_sigmask`, `signalfd` and
//! `__errno_location` from libc. `raise` is declared for the tests.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::FromRawFd;

/// Linux's `sigset_t` on x86-64: `unsigned long __val[16]`, 128 bytes.
type SigSet = [u64; 16];

const SIG_BLOCK: i32 = 0;
const SIG_SETMASK: i32 = 2;
/// `O_CLOEXEC`, which `SFD_CLOEXEC` is.
const SFD_CLOEXEC: i32 = 0o2_000_000;
/// The size of a `signalfd_siginfo`; `ssi_signo` is its first `u32`.
const SIGNALFD_INFO_BYTES: usize = 128;

unsafe extern "C" {
    safe fn sigemptyset(set: *mut u64) -> i32;
    safe fn sigaddset(set: *mut u64, signal: i32) -> i32;
    safe fn pthread_sigmask(how: i32, set: *const u64, old: *mut u64) -> i32;
    safe fn signalfd(descriptor: i32, mask: *const u64, flags: i32) -> i32;
    safe fn __errno_location() -> *mut i32;
    safe fn raise(signal: i32) -> i32;
}

fn last_os_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { *__errno_location() })
}

/// A libc call that returns 0 on success and -1 with `errno` on failure.
fn check(answer: i32) -> io::Result<()> {
    if answer == 0 { Ok(()) } else { Err(last_os_error()) }
}

/// One subscription, the port of the `shared_ptr<signal_set>` and its wait.
pub struct SignalHandler {
    /// The `signalfd`, until [`cancel`](Self::cancel).
    file: Option<File>,
    /// The mask that was in place before [`subscribe`](Self::subscribe).
    previous: SigSet,
    /// The C++ `std::function<void(int)>`.
    handler: Box<dyn FnMut(i32) + Send>,
}

impl SignalHandler {
    /// Subscribe to one signal, as `set_signal_handler` does.
    ///
    /// It blocks `signal_num` for the calling thread for as long as the
    /// result lives. The handler is called once for each signal that
    /// [`wait`](Self::wait) reads.
    pub fn subscribe<F>(signal_num: i32, handler: F) -> io::Result<SignalHandler>
    where
        F: FnMut(i32) + Send + 'static,
    {
        let mut set: SigSet = [0; 16];
        let mut previous: SigSet = [0; 16];
        unsafe {
            // @proof.assume: FFI `sigemptyset`/`sigaddset`/`pthread_sigmask` bindings
            // match Linux semantics — accepted by TL-0009.
            check(sigemptyset(set.as_mut_ptr()))?;
            check(sigaddset(set.as_mut_ptr(), signal_num))?;
        }

        let code = unsafe {
            // @proof.assume: FFI `pthread_sigmask` binding matches Linux semantics
            // — accepted by TL-0009.
            pthread_sigmask(SIG_BLOCK, set.as_ptr(), previous.as_mut_ptr())
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }

        let descriptor = unsafe {
            // @proof.assume: FFI `signalfd` binding matches Linux semantics — accepted
            // by TL-0009.
            signalfd(-1, set.as_ptr(), SFD_CLOEXEC)
        };
        if descriptor < 0 {
            let error = last_os_error();
            unsafe {
            // @proof.assume: FFI `pthread_sigmask` binding matches Linux semantics
            // — accepted by TL-0009.
            pthread_sigmask(SIG_SETMASK, previous.as_ptr(), std::ptr::null_mut())
        };
            return Err(error);
        }

        Ok(SignalHandler {
            file: Some(unsafe { File::from_raw_fd(descriptor) }),
            previous,
            handler: Box::new(handler),
        })
    }

    /// Wait for one signal and call the handler with it.
    pub fn wait(&mut self) -> io::Result<i32> {
        let file = match self.file.as_mut() {
            Some(file) => file,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "the signal handler was cancelled",
                ))
            }
        };
        let mut info = [0u8; SIGNALFD_INFO_BYTES];
        let mut reader: &File = file;
        reader.read_exact(&mut info)?;
        let signal = i32::from_ne_bytes([info[0], info[1], info[2], info[3]]);
        (self.handler)(signal);
        Ok(signal)
    }

    /// Stop waiting: close the descriptor. The mask is restored by `Drop`.
    pub fn cancel(&mut self) {
        self.file = None;
    }

    /// Whether [`cancel`](Self::cancel) has not been called.
    pub fn is_active(&self) -> bool {
        self.file.is_some()
    }
}

impl Drop for SignalHandler {
    fn drop(&mut self) {
        self.file = None;
        unsafe { pthread_sigmask(SIG_SETMASK, self.previous.as_ptr(), std::ptr::null_mut()) };
    }
}

/// The C++ name: `set_signal_handler(handler, signal_num)`.
pub fn set_signal_handler<F>(handler: F, signal_num: i32) -> io::Result<SignalHandler>
where
    F: FnMut(i32) + Send + 'static,
{
    SignalHandler::subscribe(signal_num, handler)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// `SIGUSR1` on Linux x86-64.
    const SIGUSR1: i32 = 10;

    #[test]
    fn delivers_a_signal_to_the_handler() {
        let seen = Arc::new(AtomicI32::new(0));
        let recorded = Arc::clone(&seen);
        let mut handler = set_signal_handler(
            move |number| {
                recorded.store(number, Ordering::SeqCst);
            },
            SIGUSR1,
        )
        .unwrap();

        assert_eq!(unsafe { raise(SIGUSR1) }, 0);
        assert_eq!(handler.wait().unwrap(), SIGUSR1);
        assert_eq!(seen.load(Ordering::SeqCst), SIGUSR1);
    }

    #[test]
    fn refuses_a_bad_signal_number() {
        assert!(SignalHandler::subscribe(0, |_| {}).is_err());
    }

    #[test]
    fn cancel_stops_the_wait() {
        let mut handler = SignalHandler::subscribe(SIGUSR1, |_| {}).unwrap();
        assert!(handler.is_active());
        handler.cancel();
        assert!(!handler.is_active());
        assert!(handler.wait().is_err());
    }
}
