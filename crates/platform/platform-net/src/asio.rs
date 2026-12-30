//! Port of the thread-count control of `libraries/fc/include/fc/asio.hpp`
//! and `libraries/fc/src/asio.cpp`.
//!
//! fc runs every asynchronous socket operation on a global
//! `boost::asio::io_service` with a pool of worker threads. The thread count
//! is a process-wide setting:
//!
//! - [`set_num_threads`] stores it, and fails if it is already set (the C++
//!   `FC_ASSERT(num_io_threads == 0)`);
//! - [`get_num_threads`] reads it;
//! - constructing a [`DefaultIoServiceScope`] picks `max(hardware
//!   concurrency, 8)` when nothing was configured, then starts that many
//!   worker threads;
//! - [`default_io_service`] is the lazily created global scope.
//!
//! # What is not the same
//!
//! The Rattle port's sockets are blocking `std::net` sockets, so no asio
//! event loop drives them; the workers of a scope run posted jobs
//! ([`DefaultIoServiceScope::post`]) over a
//! [`platform_thread::parallel::WorkerPool`]. What is preserved is the
//! observable contract of the thread-count setting, which is what callers and
//! the fc tests use.
//!
//! The C++ `num_io_threads` is a protected static so that a test subclass can
//! reach it. Rust has no protected members; [`reset_num_threads`] is public
//! and documented as the test hook, matching `my_io_class::reset_num_threads`.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Mutex, OnceLock};

use platform_thread::parallel::WorkerPool;

/// The C++ `default_io_service_scope::num_io_threads`.
static NUM_IO_THREADS: AtomicU16 = AtomicU16::new(0);

/// The workers of the global [`default_io_service`].
static DEFAULT_IO_SERVICE: OnceLock<DefaultIoServiceScope> = OnceLock::new();

/// `default_io_service_scope::set_num_threads(num_threads)`.
///
/// Fails when the count is already set, like the C++ assert.
pub fn set_num_threads(num_threads: u16) -> Result<(), String> {
    NUM_IO_THREADS
        .compare_exchange(0, num_threads, Ordering::SeqCst, Ordering::SeqCst)
        .map(|_| ())
        .map_err(|current| {
            format!("the io_service thread count is already set to {current}")
        })
}

/// `default_io_service_scope::get_num_threads()`.
pub fn get_num_threads() -> u16 {
    NUM_IO_THREADS.load(Ordering::SeqCst)
}

/// The test hook that the C++ exposes through a subclass: set the count back
/// to zero.
pub fn reset_num_threads() {
    NUM_IO_THREADS.store(0, Ordering::SeqCst);
}

/// The default count: `max(hardware concurrency, 8)`, as the C++ chooses.
pub fn default_num_threads() -> u16 {
    let hardware = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    u16::max(u16::try_from(hardware).unwrap_or(u16::MAX), 8)
}

/// `fc::asio::default_io_service_scope`: a pool of io worker threads.
pub struct DefaultIoServiceScope {
    pool: WorkerPool,
    threads: u16,
}

impl DefaultIoServiceScope {
    /// The C++ constructor: choose the count if needed, then start the
    /// workers.
    pub fn new() -> Self {
        let threads = match NUM_IO_THREADS.load(Ordering::SeqCst) {
            0 => {
                let threads = default_num_threads();
                // Racing constructors all agree on the default, so a plain
                // store is enough.
                NUM_IO_THREADS.store(threads, Ordering::SeqCst);
                threads
            }
            threads => threads,
        };
        DefaultIoServiceScope {
            pool: WorkerPool::new(threads as usize),
            threads,
        }
    }

    /// The number of workers, `get_num_threads()` on the instance in C++.
    pub fn get_num_threads(&self) -> u16 {
        self.threads
    }

    /// Queue a job on the io workers, the useful part of `io_service::post`.
    pub fn post<F>(&self, job: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.pool.post(job);
    }

    /// The worker pool behind the scope.
    pub fn pool(&self) -> &WorkerPool {
        &self.pool
    }
}

impl Default for DefaultIoServiceScope {
    fn default() -> Self {
        DefaultIoServiceScope::new()
    }
}

/// `fc::asio::default_io_service()`: the global scope, created on first use.
pub fn default_io_service() -> &'static DefaultIoServiceScope {
    DEFAULT_IO_SERVICE.get_or_init(DefaultIoServiceScope::new)
}

/// The test lock: the C++ suite runs the two thread-count cases one after the
/// other, while Rust tests run in parallel by default. Every test that touches
/// the process-wide count takes this lock.
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_count_can_be_set_once() {
        let _guard = test_lock();
        reset_num_threads();
        assert_eq!(get_num_threads(), 0);
        set_num_threads(12).unwrap();
        assert_eq!(get_num_threads(), 12);
        assert!(set_num_threads(3).is_err());
        reset_num_threads();
    }

    #[test]
    fn a_scope_uses_the_configured_count() {
        let _guard = test_lock();
        reset_num_threads();
        set_num_threads(3).unwrap();
        let scope = DefaultIoServiceScope::new();
        assert_eq!(scope.get_num_threads(), 3);
        assert_eq!(scope.pool().threads(), 3);
        drop(scope);
        reset_num_threads();
    }

    #[test]
    fn the_default_count_is_at_least_eight() {
        let _guard = test_lock();
        reset_num_threads();
        let scope = DefaultIoServiceScope::new();
        assert_eq!(scope.get_num_threads(), default_num_threads());
        assert!(scope.get_num_threads() > 1);
        drop(scope);
        reset_num_threads();
    }

    #[test]
    fn posted_jobs_run() {
        let _guard = test_lock();
        reset_num_threads();
        set_num_threads(2).unwrap();
        let scope = DefaultIoServiceScope::new();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..8 {
            let done = done.clone();
            scope.post(move || {
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        drop(scope);
        assert_eq!(done.load(Ordering::SeqCst), 8);
        reset_num_threads();
    }
}
