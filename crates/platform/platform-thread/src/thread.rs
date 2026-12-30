//! Port of `libraries/fc/include/fc/thread/thread.hpp`,
//! `libraries/fc/src/thread/thread.cpp`,
//! `libraries/fc/src/thread/thread_d.hpp`,
//! `libraries/fc/src/thread/context.hpp`,
//! `libraries/fc/include/fc/thread/thread_specific.hpp`,
//! `libraries/fc/src/thread/thread_specific.cpp`,
//! `libraries/fc/include/fc/thread/non_preemptable_scope_check.hpp` and
//! `libraries/fc/src/thread/non_preemptable_scope_check.cpp`.
//!
//! An `fc::thread` is one OS thread running a scheduler for cooperative
//! fibers, with a priority heap of ready contexts, a blocked list, a sleep
//! queue, and a task queue fed by other threads. Rattle has no fibers and no
//! scheduler, so [`Thread`] is a thin wrapper around [`std::thread`]: a
//! spawned thread, a name, an id, and a join handle.
//!
//! Mapped:
//! - starting, naming, identifying and joining threads ([`Thread`]);
//! - the current thread's name and id ([`current_name`], [`current_id`]);
//! - [`yield_now`], [`sleep`] and [`sleep_until`] (fc's `yield`, `usleep`
//!   and `sleep_until`, renamed because `yield` is a reserved word);
//! - [`wait_any`] for two futures;
//! - thread-specific and task-specific storage ([`ThreadSpecificPtr`],
//!   [`TaskSpecificPtr`]);
//! - [`sync_call`], which runs the callable in the current thread.
//!
//! Not mapped:
//! - the fiber scheduler itself (`fc::context`, `thread_d`, `exec`,
//!   `process_tasks`, `start_next_fiber`, `yield_until`, the ready heap and
//!   the sleep queue). [`exec`] is a no-op kept for source compatibility: all
//!   work already runs on ordinary threads, so there is no loop to enter;
//! - `async`/`schedule` as members of a thread, and `poke`: a
//!   [`std::thread`] cannot be handed new work after it starts. Use
//!   [`crate::task::async_run`] to start a task, and a [`crate::parallel::WorkerPool`]
//!   for a queue of work;
//! - `quit`, as a cooperative shutdown of pending tasks: [`Thread::quit`]
//!   only joins the OS thread, and `Drop` detaches like `std::thread`'s join
//!   handle instead of fc's join-in-destructor;
//! - `signal(int)`: there is no portable signal call in the Rattle standard
//!   library. TODO: revisit when `os::linux` grows one;
//! - `set_name`: `std::thread` has no stable way to rename a running thread.
//!   It is a documented no-op;
//! - the `thread_idle_notifier` interface: there are no idle fibers to feed
//!   tasks to;
//! - `thread_name()`, `thread_ptr()`, `current_thread()` and `cleanup()`:
//!   global per-thread registry entries of the fiber scheduler;
//! - `current_priority()`: OS threads have no fc priority;
//! - `wait_any` over a vector of promises: only the two-future form is
//!   provided;
//! - `ASSERT_TASK_NOT_PREEMPTED()`: see [`NonPreemptableScopeCheck`].
//!
//! [`std::thread`]: std::thread

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex as StdMutex, RwLock};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use crate::future::{Future, PromiseError};

/// `FC_CONTEXT_STACK_SIZE` from `thread.hpp`.
///
/// fc gives each fiber 2 MiB of stack. There are no fibers here; the constant
/// is kept for callers that size their own threads or data structures.
pub const CONTEXT_STACK_SIZE: usize = 2048 * 1024;

/// One OS thread, standing in for `fc::thread`.
pub struct Thread {
    handle: Option<JoinHandle<()>>,
    id: ThreadId,
    name: String,
}

impl Thread {
    /// Start a named thread: `new fc::thread(name)`.
    pub fn spawn<F>(name: impl Into<String>, work: F) -> Thread
    where
        F: FnOnce() + Send + 'static,
    {
        let name = name.into();
        let handle = thread::Builder::new()
            .name(name.clone())
            .spawn(work)
            .expect("failed to spawn thread");
        Thread {
            id: handle.thread().id(),
            handle: Some(handle),
            name,
        }
    }

    /// A handle to the calling thread: `fc::thread::current()`.
    pub fn current() -> Thread {
        let current = thread::current();
        Thread {
            handle: None,
            id: current.id(),
            name: current.name().unwrap_or("").to_owned(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    pub fn is_current(&self) -> bool {
        self.id == thread::current().id()
    }

    /// False once the thread has returned; always true for the current thread.
    pub fn is_running(&self) -> bool {
        match &self.handle {
            Some(handle) => !handle.is_finished(),
            None => true,
        }
    }

    /// Wait for the thread to finish; `Err` if it panicked in an unwinding
    /// build. Joining the current thread (which has no handle) does nothing.
    pub fn join(mut self) -> thread::Result<()> {
        match self.handle.take() {
            Some(handle) => handle.join(),
            None => Ok(()),
        }
    }

    /// fc cancels the thread's tasks and waits. Without a task queue this is
    /// only the wait.
    pub fn quit(self) {
        let _ = self.join();
    }

    /// Let the thread run on its own, like dropping a `JoinHandle`.
    pub fn detach(mut self) {
        self.handle.take();
    }

    /// fc's `debug`: print the scheduler's contexts.
    ///
    /// There is no scheduler here, and the C++ body was already commented out,
    /// so this does nothing.
    pub fn debug(&self, _message: &str) {}

    /// fc's `current_task_desc`: the description of the running task.
    ///
    /// A task has no fiber stack in this port, so there is never one.
    pub fn current_task_desc(&self) -> Option<&str> {
        None
    }
}

/// The name of the calling thread, if it has one.
pub fn current_name() -> Option<String> {
    thread::current().name().map(str::to_owned)
}

/// The id of the calling thread.
pub fn current_id() -> ThreadId {
    thread::current().id()
}

/// fc's `thread::set_name`. There is no stable `std` equivalent, so this does
/// nothing; the name given to [`Thread::spawn`] is what shows up in tooling.
pub fn set_name(_name: &str) {}

/// fc's free `yield()`: give other threads a chance to run.
///
/// Renamed because `yield` is a reserved word in Rust 2024.
pub fn yield_now() {
    thread::yield_now();
}

/// fc's `usleep`.
pub fn sleep(duration: Duration) {
    thread::sleep(duration);
}

/// fc's `sleep_until`.
pub fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        thread::sleep(deadline - now);
    }
}

/// fc's `exec`, the fiber scheduler loop.
///
/// This port has no scheduler: tasks run on their own threads as soon as they
/// are started. Kept as a no-op so ported call sites stay compilable.
pub fn exec() {}

/// fc's `sync_call`: run `work` and return its result.
///
/// fc posts the callable to the given thread's fiber queue and blocks the
/// caller; without a scheduler the callable simply runs here. The
/// `executor` argument is accepted for parity and ignored.
pub fn sync_call<F, R>(executor: Option<&Thread>, work: F) -> R
where
    F: FnOnce() -> R,
{
    let _ = executor;
    work()
}

/// Wait until either future is ready: 0 for `first`, 1 for `second`.
///
/// fc's version also takes `promise_base` vectors and a timeout; this one
/// covers the two-future template with an optional timeout.
///
/// Each future keeps one completion handler, so do not run two `wait_any`
/// calls on the same futures at the same time.
pub fn wait_any<T1: 'static, T2: 'static>(
    first: &Future<T1>,
    second: &Future<T2>,
    timeout: Option<Duration>,
) -> Result<usize, PromiseError> {
    if first.ready() {
        return Ok(0);
    }
    if second.ready() {
        return Ok(1);
    }
    let signal: Arc<(StdMutex<Option<usize>>, Condvar)> =
        Arc::new((StdMutex::new(None), Condvar::new()));
    {
        let signal = Arc::clone(&signal);
        first.on_complete(move |_| {
            let (state, ready) = &*signal;
            let mut slot = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_none() {
                *slot = Some(0);
                ready.notify_all();
            }
        });
    }
    {
        let signal = Arc::clone(&signal);
        second.on_complete(move |_| {
            let (state, ready) = &*signal;
            let mut slot = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_none() {
                *slot = Some(1);
                ready.notify_all();
            }
        });
    }
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let (state, ready) = &*signal;
    let mut slot = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
        if let Some(index) = *slot {
            return Ok(index);
        }
        slot = match deadline {
            None => ready
                .wait(slot)
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(PromiseError::Timeout);
                }
                let (guard, _timed_out) = ready
                    .wait_timeout(slot, deadline - now)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard
            }
        };
    }
}

/// `fc::thread_specific_ptr<T>`: one value of `T` per thread.
///
/// fc keeps a slot table on each `thread_d`. This port keeps the values in a
/// map keyed by [`ThreadId`] (there is no `thread_local!` here, since the
/// crate's Bazel rule does not enable constant evaluation). A value is not
/// destroyed when its thread ends, as fc's cleanup would do at thread or task
/// teardown: it stays until [`reset`](Self::reset) or the pointer is dropped,
/// and `T` must be `Send` because the map is shared.
pub struct ThreadSpecificPtr<T> {
    values: RwLock<HashMap<ThreadId, StdMutex<T>>>,
}

impl<T> ThreadSpecificPtr<T> {
    pub fn new() -> Self {
        ThreadSpecificPtr {
            values: RwLock::new(HashMap::new()),
        }
    }
}

impl<T: Send + 'static> ThreadSpecificPtr<T> {
    /// Replace this thread's value.
    pub fn set(&self, value: T) {
        self.values
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(thread::current().id(), StdMutex::new(value));
    }

    /// Run `inspect` on this thread's value, if it has one.
    ///
    /// Do not call [`set`](Self::set) or [`reset`](Self::reset) from
    /// `inspect`: it holds the map's read lock.
    pub fn with<R>(&self, inspect: impl FnOnce(Option<&T>) -> R) -> R {
        let values = self
            .values
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match values.get(&thread::current().id()) {
            Some(value) => {
                let value = value
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                inspect(Some(&value))
            }
            None => inspect(None),
        }
    }

    /// A copy of this thread's value.
    pub fn get(&self) -> Option<T>
    where
        T: Clone,
    {
        self.with(|value| value.cloned())
    }

    /// Drop this thread's value.
    pub fn reset(&self) {
        self.values
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&thread::current().id());
    }

    pub fn is_set(&self) -> bool {
        self.with(|value| value.is_some())
    }
}

impl<T> Default for ThreadSpecificPtr<T> {
    fn default() -> Self {
        ThreadSpecificPtr::new()
    }
}

/// `fc::task_specific_ptr<T>`.
///
/// In this mapping a task runs on its own OS thread, so per-task storage is
/// per-thread storage.
pub type TaskSpecificPtr<T> = ThreadSpecificPtr<T>;

/// Stand-in for fc's debug-only `non_preemptable_scope_check`.
///
/// fc runs many tasks on one OS thread and asserts that the current task does
/// not yield inside the scope. A "yield" here is a kernel context switch,
/// which the process cannot observe, and the per-thread counter fc keeps in
/// `thread_d` would need a `thread_local!` or a static that the crate's fixed
/// Bazel rule cannot const-evaluate. The guard therefore records intent only
/// and never asserts.
#[must_use]
pub struct NonPreemptableScopeCheck;

impl NonPreemptableScopeCheck {
    pub fn new() -> Self {
        NonPreemptableScopeCheck
    }
}

impl Default for NonPreemptableScopeCheck {
    fn default() -> Self {
        NonPreemptableScopeCheck
    }
}

/// fc's `ASSERT_TASK_NOT_PREEMPTED()`; see [`NonPreemptableScopeCheck`].
pub fn assert_task_not_preempted() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::future::Promise;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn current_thread_is_current() {
        let current = Thread::current();
        assert!(current.is_current());
        assert!(current.is_running());
        assert_eq!(current.id(), thread::current().id());
    }

    #[test]
    fn join_waits_for_the_work() {
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let worker = Thread::spawn("worker", move || {
            thread::sleep(Duration::from_millis(10));
            flag.store(true, Ordering::SeqCst);
        });
        worker.join().unwrap();
        assert!(finished.load(Ordering::SeqCst));
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn join_reports_a_panicked_thread() {
        let worker = Thread::spawn("panics", || panic!("boom"));
        assert!(worker.join().is_err());
    }

    #[test]
    fn wait_any_wakes_on_the_second_future() {
        let (_first_promise, first) = Promise::<u32>::pair("first");
        let (second_promise, second) = Promise::<u32>::pair("second");
        let worker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            second_promise.set_value(2);
        });
        assert_eq!(
            wait_any(&first, &second, Some(Duration::from_secs(5))).unwrap(),
            1
        );
        worker.join().unwrap();
    }

    #[test]
    fn wait_any_times_out() {
        let (_first_promise, first) = Promise::<u32>::pair("first");
        let (_second_promise, second) = Promise::<u32>::pair("second");
        assert_eq!(
            wait_any(&first, &second, Some(Duration::from_millis(5))),
            Err(PromiseError::Timeout)
        );
    }

    #[test]
    fn thread_specific_values_are_per_thread() {
        let slot = Arc::new(ThreadSpecificPtr::new());
        slot.set(1u32);
        let other = Arc::clone(&slot);
        let seen = thread::spawn(move || {
            other.set(2);
            other.get()
        })
        .join()
        .unwrap();
        assert_eq!(seen, Some(2));
        assert_eq!(slot.get(), Some(1));
        slot.reset();
        assert!(!slot.is_set());
    }

    #[test]
    fn sync_call_returns_the_result() {
        assert_eq!(sync_call(None, || 6 * 7), 42);
    }

    #[test]
    fn sleep_until_a_past_deadline_returns() {
        sleep_until(Instant::now());
    }
}
