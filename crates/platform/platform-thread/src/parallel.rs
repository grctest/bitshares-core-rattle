//! Port of `libraries/fc/include/fc/thread/parallel.hpp` and
//! `libraries/fc/src/thread/parallel.cpp`.
//!
//! fc has a process-wide worker pool of `fc::thread`s and a `serial_valve`
//! that lets the first half of two calls run concurrently while the second
//! halves run in invocation order. The pool maps onto a small pool of
//! [`std::thread`]s fed by [`std::sync::mpsc`], and the valve onto a promise
//! chain. [`parallel_map`] is the useful shape of `do_parallel` for a slice:
//! it runs one closure over many items at once and returns the results in
//! input order.
//!
//! Mapped: `worker_pool` (as [`WorkerPool`]), `do_parallel` (as
//! [`do_parallel`]) and `serial_valve` (as [`SerialValve`]).
//!
//! Not mapped:
//! - `fc::asio::default_io_service()` and its thread count: a pool is
//!   created explicitly, with [`std::thread::available_parallelism`] by
//!   default. There is no global pool, because the crate's Bazel rule does
//!   not enable constant evaluation for a global `OnceLock`;
//! - the lock-free `boost::lockfree::queue` hand-off: `mpsc` has the same
//!   one-consumer, many-producer shape;
//! - `thread_idle_notifier`: with no fibers there is no idle fiber to feed a
//!   task to, so workers just block on the channel;
//! - `fc::future<void>` tickets: the valve uses the promises from
//!   [`crate::future`].
//!
//! One behavioral difference: dropping a [`WorkerPool`] lets the workers run
//! the jobs that are already queued before they exit, where fc cancels the
//! waiting tasks with a `canceled_exception`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread::{self, JoinHandle};

use crate::future::{Future, Promise};
use crate::task;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// fc's `detail::worker_pool`: threads waiting for posted tasks.
pub struct WorkerPool {
    sender: StdMutex<Option<Sender<Job>>>,
    workers: Vec<JoinHandle<()>>,
}

impl WorkerPool {
    /// Start `threads` workers. `WorkerPool::new(0)` never runs a job.
    pub fn new(threads: usize) -> Self {
        let (sender, receiver) = mpsc::channel::<Job>();
        let receiver: Arc<StdMutex<Receiver<Job>>> = Arc::new(StdMutex::new(receiver));
        let mut workers = Vec::with_capacity(threads);
        for index in 0..threads {
            let receiver = Arc::clone(&receiver);
            let handle = thread::Builder::new()
                .name(format!("fc-worker-{index}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let receiver = receiver
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            receiver.recv()
                        };
                        match job {
                            Ok(job) => job(),
                            Err(_) => break,
                        }
                    }
                })
                .expect("failed to start a worker thread");
            workers.push(handle);
        }
        WorkerPool {
            sender: StdMutex::new(Some(sender)),
            workers,
        }
    }

    pub fn threads(&self) -> usize {
        self.workers.len()
    }

    /// Queue a job. It is dropped if the pool is already shutting down.
    pub fn post<F>(&self, job: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let sender = self
            .sender
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(sender) = sender.as_ref() {
            let _ = sender.send(Box::new(job));
        }
    }
}

impl Default for WorkerPool {
    fn default() -> Self {
        WorkerPool::new(
            thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(1),
        )
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        // Closing the channel makes every worker leave its loop.
        self.sender
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// fc's `do_parallel`: run `work` somewhere else and return its future.
pub fn do_parallel<F, T>(description: &str, work: F) -> Future<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + Sync + 'static,
{
    task::async_run(description, work)
}

/// Run `work` over every item at once and collect the results in input order.
///
/// This is what `do_parallel` is normally used for. The scoped threads may
/// borrow `items` and `work`, and `work` is shared, so it must be `Sync`.
pub fn parallel_map<T, U, F>(items: &[T], work: F) -> Vec<U>
where
    T: Sync,
    U: Send,
    F: Fn(&T) -> U + Sync,
{
    let count = items.len();
    if count == 0 {
        return Vec::new();
    }
    let threads = thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(count);
    let next = AtomicUsize::new(0);
    let results: StdMutex<Vec<Option<U>>> = StdMutex::new((0..count).map(|_| None).collect());
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= count {
                    break;
                }
                let value = work(&items[index]);
                results
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())[index] = Some(value);
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .into_iter()
        .map(|value| value.expect("every index was assigned"))
        .collect()
}

/// fc's `serial_valve`: the second half of `do_serial` runs in ticket order.
pub struct SerialValve {
    tail: StdMutex<Option<Future<()>>>,
}

impl SerialValve {
    pub fn new() -> Self {
        let (promise, future) = Promise::pair("serial valve");
        promise.set_value(());
        SerialValve {
            tail: StdMutex::new(Some(future)),
        }
    }

    /// Run `first` now, then wait for every earlier ticket's `second` to
    /// finish before running `second`.
    pub fn do_serial<F1, F2, R>(&self, first: F1, second: F2) -> R
    where
        F1: FnOnce(),
        F2: FnOnce() -> R,
    {
        let guard = self.ticket();
        first();
        guard.wait_for_my_turn();
        second()
    }

    fn ticket(&self) -> TicketGuard {
        let (promise, future) = Promise::pair("serial valve ticket");
        let previous = {
            let mut tail = self
                .tail
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tail.replace(future)
        };
        TicketGuard { promise, previous }
    }
}

impl Default for SerialValve {
    fn default() -> Self {
        SerialValve::new()
    }
}

impl Drop for SerialValve {
    fn drop(&mut self) {
        let last = self
            .tail
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(last) = last {
            let _ = last.wait();
        }
    }
}

/// One place in a [`SerialValve`]'s queue.
pub struct TicketGuard {
    promise: Promise<()>,
    previous: Option<Future<()>>,
}

impl TicketGuard {
    /// Wait until every earlier ticket has run its second half.
    pub fn wait_for_my_turn(&self) {
        if let Some(previous) = &self.previous {
            let _ = previous.wait();
        }
    }
}

impl Drop for TicketGuard {
    fn drop(&mut self) {
        self.promise.set_value(());
        if let Some(previous) = &self.previous {
            let _ = previous.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    #[test]
    fn parallel_map_matches_sequential() {
        let input: Vec<u32> = (0..100).collect();
        let output = parallel_map(&input, |value| value * value + 1);
        let expected: Vec<u32> = input.iter().map(|value| value * value + 1).collect();
        assert_eq!(output, expected);
    }

    #[test]
    fn parallel_map_of_nothing_is_empty() {
        let input: Vec<u32> = Vec::new();
        let output: Vec<u32> = parallel_map(&input, |value| *value);
        assert!(output.is_empty());
    }

    #[test]
    fn worker_pool_runs_posted_jobs() {
        let pool = WorkerPool::new(2);
        let (promise, future) = Promise::pair("pool");
        let counter = Arc::new(AtomicU32::new(0));
        for _ in 0..8 {
            let counter = Arc::clone(&counter);
            let promise = promise.clone();
            pool.post(move || {
                if counter.fetch_add(1, Ordering::SeqCst) == 7 {
                    promise.set_value(());
                }
            });
        }
        future.wait().unwrap();
        assert_eq!(counter.load(Ordering::SeqCst), 8);
    }

    #[test]
    fn serial_valve_never_overlaps_second_halves() {
        let valve = Arc::new(SerialValve::new());
        let inside = Arc::new(AtomicU32::new(0));
        let finished = Arc::new(AtomicU32::new(0));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let valve = Arc::clone(&valve);
            let inside = Arc::clone(&inside);
            let finished = Arc::clone(&finished);
            threads.push(thread::spawn(move || {
                valve.do_serial(
                    || {},
                    || {
                        let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        assert_eq!(now, 1, "two second halves ran at once");
                        thread::sleep(Duration::from_millis(1));
                        inside.fetch_sub(1, Ordering::SeqCst);
                        finished.fetch_add(1, Ordering::SeqCst);
                    },
                )
            }));
        }
        for handle in threads {
            handle.join().unwrap();
        }
        assert_eq!(finished.load(Ordering::SeqCst), 8);
    }
}
