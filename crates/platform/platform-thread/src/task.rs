//! Port of `libraries/fc/include/fc/thread/task.hpp`,
//! `libraries/fc/src/thread/task.cpp` and
//! `libraries/fc/include/fc/thread/priority.hpp`.
//!
//! In fc a task is a promise plus a type-erased functor, run by an
//! `fc::thread`'s fiber scheduler; `retain`/`release` keep it alive while the
//! scheduler holds a raw pointer. Here a task is one [`std::thread`] plus a
//! [`crate::future::Promise`]: the closure's value fulfils the promise, and a
//! panic becomes [`PromiseError::Failed`] instead of the
//! `unhandled_exception` that fc stores.
//!
//! Mapped: starting a task, getting its future, waiting, timed waiting,
//! cancelling the promise, and joining the OS thread. `Priority` is kept as a
//! plain ordered value.
//!
//! Not mapped:
//! - the fiber scheduler's queues (`task_pqueue`, `task_sch_queue`,
//!   `_posted_num`, `_when`, `_active_context`): `std::thread` starts the work
//!   immediately, and there is no priority-ordered run queue;
//! - `retain`/`release` and the self-referencing `shared_ptr`: the
//!   [`JoinHandle`] and the promise's `Arc` own the task;
//! - task-specific storage: see [`crate::thread::TaskSpecificPtr`];
//! - `run()`/`run_impl()`: the closure runs in the spawned thread;
//! - real preemption of a running task: `cancel` only marks the promise, and
//!   the OS thread keeps running to completion. fc's cooperative tasks stop at
//!   their next yield, which this mapping has no equivalent for.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::future::{Future, Promise, PromiseError, PromiseResult};

/// fc's `priority`: a bigger value runs sooner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Priority {
    pub value: i32,
}

impl Priority {
    pub const fn new(value: i32) -> Self {
        Priority { value }
    }

    pub const fn max() -> Self {
        Priority { value: 10_000 }
    }

    pub const fn min() -> Self {
        Priority { value: -10_000 }
    }

    /// fc gives short sleeps a lower priority than everything else.
    pub const fn short_sleep() -> Self {
        Priority { value: -100_000 }
    }
}

impl PartialOrd for Priority {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Priority {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.value.cmp(&other.value)
    }
}

/// A closure running on its own OS thread, with a future for its result.
pub struct Task<T: 'static> {
    future: Future<T>,
    handle: Option<JoinHandle<()>>,
}

impl<T: 'static> Task<T> {
    /// Start `work` on a new thread named `description`.
    pub fn spawn<F>(description: &str, work: F) -> Self
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + Sync + 'static,
    {
        let (promise, future) = Promise::pair(description);
        let handle = thread::Builder::new()
            .name(description.to_owned())
            .spawn(move || match catch_unwind(AssertUnwindSafe(work)) {
                Ok(value) => {
                    promise.set_value(value);
                }
                Err(payload) => {
                    let message = if let Some(message) = payload.downcast_ref::<&str>() {
                        (*message).to_owned()
                    } else if let Some(message) = payload.downcast_ref::<String>() {
                        message.clone()
                    } else {
                        "task panicked".to_owned()
                    };
                    promise.set_exception(PromiseError::Failed(message));
                }
            })
            .expect("failed to start a task thread");
        Task {
            future,
            handle: Some(handle),
        }
    }

    /// A clone of the future, which can be waited on from several places.
    pub fn future(&self) -> Future<T> {
        self.future.clone()
    }

    /// Block until the task finishes.
    pub fn wait(&self) -> PromiseResult<T> {
        self.future.wait()
    }

    /// Block for at most `timeout`.
    pub fn wait_for(&self, timeout: Duration) -> PromiseResult<T> {
        self.future.wait_for(timeout)
    }

    /// Block until `deadline`.
    pub fn wait_until(&self, deadline: Instant) -> PromiseResult<T> {
        self.future.wait_until(deadline)
    }

    /// Mark the task canceled. See the module docs: the thread is not stopped.
    pub fn cancel(&self, reason: Option<&str>) -> bool {
        self.future.cancel(reason)
    }

    /// Wait for the OS thread; `Err` if it panicked (in a build with unwinding).
    pub fn join(mut self) -> thread::Result<()> {
        match self.handle.take() {
            Some(handle) => handle.join(),
            None => Ok(()),
        }
    }

    /// Drop the join handle, so the thread keeps running on its own.
    pub fn detach(mut self) {
        self.handle.take();
    }
}

/// Start a task and return only its future, detaching the thread: fc's
/// `fc::async(f)`.
pub fn async_run<F, T>(description: &str, work: F) -> Future<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + Sync + 'static,
{
    Task::spawn(description, work).future()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_returns_its_value() {
        let task = Task::spawn("answer", || 42u32);
        assert_eq!(*task.wait().unwrap(), 42);
        task.join().unwrap();
    }

    #[test]
    fn task_runs_on_another_thread() {
        let caller = thread::current().id();
        let task = Task::spawn("elsewhere", move || thread::current().id() != caller);
        assert!(*task.wait().unwrap());
        task.join().unwrap();
    }

    #[test]
    fn priorities_compare_by_value() {
        assert!(Priority::max() > Priority::default());
        assert!(Priority::short_sleep() < Priority::min());
    }

    #[test]
    fn cancel_reaches_the_future() {
        let (gate_promise, gate) = Promise::<()>::pair("gate");
        let task = Task::spawn("cancel me", move || {
            let _ = gate.wait();
            1u32
        });
        let future = task.future();
        task.cancel(Some("no longer needed"));
        assert!(future.canceled());
        assert!(matches!(
            future.wait(),
            Err(PromiseError::Canceled(Some(reason))) if reason == "no longer needed"
        ));
        // Let the thread finish; its set_value is ignored after the cancel.
        gate_promise.set_value(());
        task.join().unwrap();
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn task_reports_a_panic_as_an_error() {
        let task = Task::spawn("panics", || -> u32 { panic!("boom") });
        match task.wait() {
            Err(PromiseError::Failed(message)) => assert!(message.contains("boom")),
            other => panic!("expected a failure, got {other:?}"),
        }
        // The panic is caught and stored in the promise, like fc's
        // task_base::run, so the thread itself ends normally.
        task.join().unwrap();
    }
}
