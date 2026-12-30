//! Port of `libraries/fc/include/fc/thread/spin_lock.hpp`,
//! `libraries/fc/include/fc/thread/spin_yield_lock.hpp`,
//! `libraries/fc/src/thread/spin_lock.cpp` and
//! `libraries/fc/src/thread/spin_yield_lock.cpp`.
//!
//! Both C++ locks are one atomic int: `try_lock` is an acquire exchange,
//! `unlock` a release store. `spin_lock` spins in place; `spin_yield_lock`
//! calls `fc::yield()` between attempts so that other fibers in the same
//! thread can run.
//!
//! Here they wrap [`std::sync::atomic::AtomicBool`]. With no fibers to yield
//! to, [`SpinYieldLock`] calls [`std::thread::yield_now`] instead, which is the
//! closest observable behavior (it lets another OS thread run). Both also
//! implement [`crate::mutex::Lock`], so they work with `ScopedLock` and
//! `UniqueLock`.
//!
//! Not mapped: `try_lock_until` in fc polls `time_point::now()`, which is a
//! wall clock; here it uses the monotonic [`Instant`]. The C++ locks are not
//! fair and neither are these.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::mutex::Lock;

/// fc's `spin_lock`: an atomic flag, spun on until acquired.
pub struct SpinLock {
    locked: AtomicBool,
}

impl SpinLock {
    pub const fn new() -> Self {
        SpinLock {
            locked: AtomicBool::new(false),
        }
    }

    pub fn lock(&self) {
        while !self.try_lock() {
            std::hint::spin_loop();
        }
    }

    pub fn try_lock(&self) -> bool {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    pub fn try_lock_for(&self, timeout: Duration) -> bool {
        self.try_lock_until(Instant::now() + timeout)
    }

    pub fn try_lock_until(&self, deadline: Instant) -> bool {
        loop {
            if self.try_lock() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::hint::spin_loop();
        }
    }

    pub fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}

impl Default for SpinLock {
    fn default() -> Self {
        SpinLock::new()
    }
}

impl Lock for SpinLock {
    fn lock(&self) {
        SpinLock::lock(self);
    }

    fn try_lock(&self) -> bool {
        SpinLock::try_lock(self)
    }

    fn unlock(&self) {
        SpinLock::unlock(self);
    }

    fn try_lock_until(&self, deadline: Instant) -> bool {
        SpinLock::try_lock_until(self, deadline)
    }
}

/// fc's `spin_yield_lock`: like [`SpinLock`], but yields between attempts.
pub struct SpinYieldLock {
    inner: SpinLock,
}

impl SpinYieldLock {
    pub const fn new() -> Self {
        SpinYieldLock {
            inner: SpinLock::new(),
        }
    }

    pub fn lock(&self) {
        while !self.inner.try_lock() {
            std::thread::yield_now();
        }
    }

    pub fn try_lock(&self) -> bool {
        self.inner.try_lock()
    }

    pub fn try_lock_for(&self, timeout: Duration) -> bool {
        self.try_lock_until(Instant::now() + timeout)
    }

    pub fn try_lock_until(&self, deadline: Instant) -> bool {
        loop {
            if self.inner.try_lock() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
    }

    pub fn unlock(&self) {
        self.inner.unlock();
    }

    pub fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }
}

impl Default for SpinYieldLock {
    fn default() -> Self {
        SpinYieldLock::new()
    }
}

impl Lock for SpinYieldLock {
    fn lock(&self) {
        SpinYieldLock::lock(self);
    }

    fn try_lock(&self) -> bool {
        SpinYieldLock::try_lock(self)
    }

    fn unlock(&self) {
        SpinYieldLock::unlock(self);
    }

    fn try_lock_until(&self, deadline: Instant) -> bool {
        SpinYieldLock::try_lock_until(self, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::Arc;

    #[test]
    fn try_lock_fails_while_held() {
        let lock = SpinLock::new();
        assert!(lock.try_lock());
        assert!(!lock.try_lock());
        lock.unlock();
        assert!(lock.try_lock());
        lock.unlock();
    }

    #[test]
    fn spin_lock_excludes_threads() {
        let lock = Arc::new(SpinLock::new());
        let inside = Arc::new(AtomicU32::new(0));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let lock = Arc::clone(&lock);
            let inside = Arc::clone(&inside);
            threads.push(std::thread::spawn(move || {
                for _ in 0..100 {
                    lock.lock();
                    let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    assert_eq!(now, 1, "two threads entered the critical section");
                    std::thread::yield_now();
                    inside.fetch_sub(1, Ordering::SeqCst);
                    lock.unlock();
                }
            }));
        }
        for handle in threads {
            handle.join().unwrap();
        }
        assert_eq!(inside.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn spin_yield_lock_times_out() {
        let lock = SpinYieldLock::new();
        lock.lock();
        assert!(!lock.try_lock_for(Duration::from_millis(5)));
        lock.unlock();
        assert!(lock.try_lock_for(Duration::from_millis(5)));
        lock.unlock();
    }
}
