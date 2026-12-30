//! Port of `libraries/fc/include/fc/thread/mutex.hpp`,
//! `libraries/fc/src/thread/mutex.cpp`,
//! `libraries/fc/include/fc/thread/unique_lock.hpp` and
//! `libraries/fc/include/fc/thread/scoped_lock.hpp`.
//!
//! fc's `mutex` is recursive and cooperative: a blocked fiber yields to the
//! others in its thread. The recursion is preserved here on top of
//! [`std::sync::Mutex`] and [`Condvar`] (an owner [`ThreadId`] plus a count),
//! while a blocked contender simply blocks its OS thread, as fc's does when
//! no fiber can make progress anyway.
//!
//! [`Lock`] is the common interface of this mutex and the spin locks in
//! [`crate::spin_lock`]; [`ScopedLock`] and [`UniqueLock`] are the RAII
//! wrappers from `scoped_lock.hpp` and `unique_lock.hpp`.
//!
//! Not mapped:
//! - the fiber wait queue (`m_blist`, `get_tail`, `remove`) and its
//!   `spin_yield_lock`: the condvar keeps the queue;
//! - the `synchronized(X)` macro: Rust has no way to introduce a binding with
//!   that shape, so write `let _guard = ScopedLock::new(&x);`;
//! - the destructor's debug assertion that nobody is blocked on the mutex:
//!   a Rust `Drop` cannot see the waiters of a condvar. Use
//!   [`Mutex::is_locked`] before dropping shared state instead.
//!
//! `Condvar` is re-exported from `std` because fc's promises doubled as
//! condition variables; the promise port in [`crate::future`] uses one
//! internally.

use std::sync::Mutex as StdMutex;
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

pub use std::sync::Condvar;

struct MutexState {
    owner: Option<ThreadId>,
    count: u32,
}

/// A recursive mutex, like `fc::mutex`.
pub struct Mutex {
    state: StdMutex<MutexState>,
    released: Condvar,
}

impl Mutex {
    pub const fn new() -> Self {
        Mutex {
            state: StdMutex::new(MutexState {
                owner: None,
                count: 0,
            }),
            released: Condvar::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, MutexState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Acquire the mutex, blocking until it is free. Recursive.
    pub fn lock(&self) {
        let current = thread::current().id();
        let mut state = self.state();
        if state.owner == Some(current) {
            state.count += 1;
            return;
        }
        while state.owner.is_some() {
            state = self
                .released
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.owner = Some(current);
        state.count = 1;
    }

    /// Try to acquire the mutex without blocking. Recursive.
    pub fn try_lock(&self) -> bool {
        let current = thread::current().id();
        let mut state = self.state();
        match state.owner {
            Some(owner) if owner == current => {
                state.count += 1;
                true
            }
            Some(_) => false,
            None => {
                state.owner = Some(current);
                state.count = 1;
                true
            }
        }
    }

    pub fn try_lock_for(&self, timeout: Duration) -> bool {
        self.try_lock_until(Instant::now() + timeout)
    }

    /// Try to acquire the mutex before `deadline`. Recursive.
    pub fn try_lock_until(&self, deadline: Instant) -> bool {
        let current = thread::current().id();
        let mut state = self.state();
        if state.owner == Some(current) {
            state.count += 1;
            return true;
        }
        while state.owner.is_some() {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _timed_out) = self
                .released
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
        }
        state.owner = Some(current);
        state.count = 1;
        true
    }

    /// Release one level of the mutex.
    ///
    /// # Panics
    /// If the current thread does not hold it.
    pub fn unlock(&self) {
        let mut state = self.state();
        assert_eq!(
            state.owner,
            Some(thread::current().id()),
            "unlock of a mutex not owned by this thread"
        );
        state.count -= 1;
        if state.count == 0 {
            state.owner = None;
            drop(state);
            self.released.notify_one();
        }
    }

    /// Acquire the mutex and return an RAII guard instead of a raw lock.
    pub fn guard(&self) -> MutexGuard<'_> {
        self.lock();
        MutexGuard {
            mutex: self,
            locked: true,
        }
    }

    pub fn is_locked(&self) -> bool {
        self.state().owner.is_some()
    }

    pub fn is_locked_by_current_thread(&self) -> bool {
        self.state().owner == Some(thread::current().id())
    }
}

impl Default for Mutex {
    fn default() -> Self {
        Mutex::new()
    }
}

/// An owned lock, released on drop: `unique_lock` from `unique_lock.hpp`.
pub struct MutexGuard<'a> {
    mutex: &'a Mutex,
    locked: bool,
}

impl MutexGuard<'_> {
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Release now instead of at the end of the scope.
    pub fn unlock(mut self) {
        if self.locked {
            self.locked = false;
            self.mutex.unlock();
        }
    }
}

impl Drop for MutexGuard<'_> {
    fn drop(&mut self) {
        if self.locked {
            self.locked = false;
            self.mutex.unlock();
        }
    }
}

/// The operations that `ScopedLock` and `UniqueLock` need.
pub trait Lock {
    fn lock(&self);
    fn try_lock(&self) -> bool;
    fn unlock(&self);

    fn try_lock_for(&self, timeout: Duration) -> bool {
        self.try_lock_until(Instant::now() + timeout)
    }

    fn try_lock_until(&self, deadline: Instant) -> bool {
        loop {
            if self.try_lock() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::yield_now();
        }
    }
}

impl Lock for Mutex {
    fn lock(&self) {
        Mutex::lock(self);
    }

    fn try_lock(&self) -> bool {
        Mutex::try_lock(self)
    }

    fn unlock(&self) {
        Mutex::unlock(self);
    }

    fn try_lock_until(&self, deadline: Instant) -> bool {
        Mutex::try_lock_until(self, deadline)
    }
}

/// Locks on construction, unlocks on drop: `fc::scoped_lock`.
pub struct ScopedLock<'a, T: Lock> {
    lock: &'a T,
}

impl<'a, T: Lock> ScopedLock<'a, T> {
    pub fn new(lock: &'a T) -> Self {
        lock.lock();
        ScopedLock { lock }
    }
}

impl<T: Lock> Drop for ScopedLock<'_, T> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

/// A lock that can be taken, released and retaken: `fc::unique_lock`.
pub struct UniqueLock<'a, T: Lock> {
    lock: &'a T,
    locked: bool,
}

impl<'a, T: Lock> UniqueLock<'a, T> {
    pub fn new(lock: &'a T) -> Self {
        lock.lock();
        UniqueLock { lock, locked: true }
    }

    /// `unique_lock(l, try_to_lock_t())`.
    pub fn try_new(lock: &'a T) -> Self {
        let locked = lock.try_lock();
        UniqueLock { lock, locked }
    }

    /// `unique_lock(l, abs_time)`.
    pub fn until_new(lock: &'a T, deadline: Instant) -> Self {
        let locked = lock.try_lock_until(deadline);
        UniqueLock { lock, locked }
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn lock(&mut self) {
        if !self.locked {
            self.lock.lock();
            self.locked = true;
        }
    }

    pub fn unlock(&mut self) {
        if self.locked {
            self.lock.unlock();
            self.locked = false;
        }
    }
}

impl<T: Lock> Drop for UniqueLock<'_, T> {
    fn drop(&mut self) {
        self.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn mutex_is_recursive() {
        let mutex = Mutex::new();
        mutex.lock();
        mutex.lock();
        assert!(mutex.is_locked_by_current_thread());
        mutex.unlock();
        assert!(mutex.is_locked());
        mutex.unlock();
        assert!(!mutex.is_locked());
    }

    #[test]
    fn guard_unlocks_on_drop() {
        let mutex = Mutex::new();
        {
            let _guard = mutex.guard();
            assert!(mutex.is_locked());
        }
        assert!(!mutex.is_locked());
    }

    #[test]
    fn try_lock_fails_while_another_thread_holds_it() {
        let mutex = Arc::new(Mutex::new());
        mutex.lock();
        let other = Arc::clone(&mutex);
        let took = thread::spawn(move || other.try_lock()).join().unwrap();
        assert!(!took);
        mutex.unlock();
        assert!(mutex.try_lock());
        mutex.unlock();
    }

    #[test]
    fn mutex_excludes_threads() {
        let mutex = Arc::new(Mutex::new());
        let inside = Arc::new(AtomicU32::new(0));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let mutex = Arc::clone(&mutex);
            let inside = Arc::clone(&inside);
            threads.push(thread::spawn(move || {
                for _ in 0..100 {
                    mutex.lock();
                    let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    assert_eq!(now, 1, "two threads entered the critical section");
                    thread::yield_now();
                    inside.fetch_sub(1, Ordering::SeqCst);
                    mutex.unlock();
                }
            }));
        }
        for handle in threads {
            handle.join().unwrap();
        }
        assert_eq!(inside.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn condvar_hands_off_to_waiter() {
        let pair = Arc::new((StdMutex::new(false), Condvar::new()));
        let waiter = {
            let pair = Arc::clone(&pair);
            thread::spawn(move || {
                let (lock, condvar) = &*pair;
                let mut ready = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                while !*ready {
                    ready = condvar
                        .wait(ready)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                *ready
            })
        };
        // Give the waiter time to block on the condvar.
        thread::sleep(Duration::from_millis(20));
        {
            let (lock, condvar) = &*pair;
            let mut ready = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *ready = true;
            condvar.notify_one();
        }
        assert!(waiter.join().unwrap());
    }

    #[test]
    fn unique_lock_can_release_and_retake() {
        let mutex = Mutex::new();
        let mut lock = UniqueLock::new(&mutex);
        assert!(lock.is_locked());
        lock.unlock();
        assert!(!mutex.is_locked());
        lock.lock();
        assert!(lock.is_locked());
        drop(lock);
        assert!(!mutex.is_locked());
    }
}
