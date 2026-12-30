//! A cooperative task scheduler with cancellation: the Rattle counterpart of
//! fc's fiber scheduler.
//!
//! fc runs tasks as fibers on an `fc::thread`: only one task of a thread runs
//! at a time, a task gives way with `fc::yield`, sleeps with `fc::usleep`,
//! waits on an `fc::mutex` or an `fc::future`, and a running task is canceled
//! at its next suspension point (the C++ throws `fc::canceled_exception` into
//! the fiber, unwinding it and running its destructors).
//!
//! Rattle has no fibers, but it does have `Future`, `Poll`, `Waker` and
//! `async`/`await`. This module builds the same contract on them:
//!
//! | fc | Here |
//! |---|---|
//! | `fc::thread` + its scheduler | [`Runtime`] with worker threads over a run queue |
//! | `fc::async(f)` / `fc::schedule(f, t)` | [`Runtime::spawn`] / [`Runtime::schedule`] |
//! | `fc::future<T>` | [`TaskHandle`] |
//! | `fc::yield` | [`yield_now`] |
//! | `fc::usleep` | [`sleep`] |
//! | `fc::mutex` (recursive per task) | [`RecursiveMutex`] |
//! | `future.cancel()` / `cancel_and_wait()` | [`TaskHandle::cancel`] / [`TaskHandle::cancel_and_wait`] |
//! | throwing `canceled_exception` into the fiber | the await points return [`Canceled`] |
//!
//! A task is cooperative: it only observes cancellation when it awaits
//! ([`yield_now`], [`sleep`], [`RecursiveMutex::lock`]). Unlike the C++ it
//! cannot be unwound, so the task's future decides: `?` propagates the
//! [`Canceled`] and drops every value held across the await (a mutex guard
//! included), while a task that ignores the error keeps running, exactly as a
//! C++ task that catches the exception would.
//!
//! A task that is canceled while it is not suspended is scheduled again; the
//! worker polls it, and the next await point reports the cancellation.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

/// The id of one spawned task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u64);

impl TaskId {
    /// The id of the calling thread's task, or [`TaskId::default`] (0) for
    /// the main thread or any thread not running a task.
    pub fn current() -> TaskId {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .map(|task| task.id)
                .unwrap_or_default()
        })
    }

    fn next() -> TaskId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        TaskId(NEXT.fetch_add(1, Ordering::SeqCst))
    }
}

/// The cancellation of a task, the port of `fc::canceled_exception`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canceled {
    /// The reason given to the cancel call, when one was.
    pub reason: String,
}

impl Canceled {
    /// The C++ `what()`.
    pub fn what(&self) -> String {
        if self.reason.is_empty() {
            "task canceled".to_string()
        } else {
            format!("task canceled: {}", self.reason)
        }
    }
}

impl std::fmt::Display for Canceled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what())
    }
}

impl std::error::Error for Canceled {}

/// The result of a task: its value, or that it was canceled.
pub type TaskOutput<T> = Result<T, Canceled>;

// ---------------------------------------------------------------------------
// The current task
// ---------------------------------------------------------------------------

/// What an await point can learn about the running task.
struct CurrentTask {
    id: TaskId,
    canceled: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
}

thread_local! {
    static CURRENT: RefCell<Option<CurrentTask>> = const { RefCell::new(None) };
}

/// The cancellation of the running task, if it was canceled.
pub fn canceled() -> Option<Canceled> {
    CURRENT.with(|current| {
        let current = current.borrow();
        let task = current.as_ref()?;
        if !task.canceled.load(Ordering::SeqCst) {
            return None;
        }
        Some(Canceled {
            reason: task
                .reason
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .unwrap_or_default(),
        })
    })
}

/// The id of the running task, or 0 outside one.
pub fn current_task_id() -> TaskId {
    TaskId::current()
}

// ---------------------------------------------------------------------------
// The runtime
// ---------------------------------------------------------------------------

trait Job: Send + Sync {
    fn run(&self);
}

struct RuntimeShared {
    queue: Mutex<VecDeque<Arc<dyn Job>>>,
    ready: Condvar,
    stop: AtomicBool,
}

impl RuntimeShared {
    fn push(&self, job: Arc<dyn Job>) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(job);
        self.ready.notify_one();
    }
}

/// A pool of worker threads running cooperative tasks.
pub struct Runtime {
    shared: Arc<RuntimeShared>,
    workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Runtime {
    /// Start `threads` workers. A runtime with no worker never runs a task.
    pub fn new(threads: usize) -> Runtime {
        let shared = Arc::new(RuntimeShared {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let mut workers = Vec::with_capacity(threads);
        for index in 0..threads {
            let shared = Arc::clone(&shared);
            workers.push(
                std::thread::Builder::new()
                    .name(format!("fc-task-{index}"))
                    .spawn(move || worker_loop(shared))
                    .expect("failed to start a task worker"),
            );
        }
        Runtime {
            shared,
            workers: Mutex::new(workers),
        }
    }

    /// The run queue shared by the workers.
    fn shared(&self) -> &Arc<RuntimeShared> {
        &self.shared
    }

    /// `fc::async(f)`: start `future` and return its handle.
    pub fn spawn<F, T>(&self, future: F) -> TaskHandle<T>
    where
        F: Future<Output = TaskOutput<T>> + Send + 'static,
        T: Send + 'static,
    {
        let id = TaskId::next();
        let task = Arc::new(Task {
            id,
            future: Mutex::new(Some(Box::pin(future))),
            state: Mutex::new(None),
            ready: Condvar::new(),
            canceled: Arc::new(AtomicBool::new(false)),
            reason: Arc::new(Mutex::new(None)),
            self_ref: OnceLock::new(),
            queue: Arc::downgrade(self.shared()),
        });
        let _ = task.self_ref.set(Arc::downgrade(&task));
        self.shared.push(task.clone() as Arc<dyn Job>);
        TaskHandle { task }
    }

    /// `fc::schedule(f, t)`: run `future` after `delay`.
    pub fn schedule<F, T>(&self, delay: Duration, future: F) -> TaskHandle<T>
    where
        F: Future<Output = TaskOutput<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.spawn(async move {
            sleep(delay).await?;
            future.await
        })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.ready.notify_all();
        let workers = std::mem::take(
            &mut *self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for worker in workers {
            let _ = worker.join();
        }
    }
}

fn worker_loop(shared: Arc<RuntimeShared>) {
    loop {
        let job = {
            let mut queue = shared
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(job) = queue.pop_front() {
                    break job;
                }
                queue = shared
                    .ready
                    .wait(queue)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        job.run();
    }
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

type BoxedFuture<T> = Pin<Box<dyn Future<Output = TaskOutput<T>> + Send>>;

struct Task<T> {
    id: TaskId,
    future: Mutex<Option<BoxedFuture<T>>>,
    state: Mutex<Option<TaskOutput<T>>>,
    ready: Condvar,
    canceled: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    self_ref: OnceLock<Weak<Task<T>>>,
    queue: Weak<RuntimeShared>,
}

impl<T: Send + 'static> Task<T> {
    fn self_ref(&self) -> Weak<Task<T>> {
        self.self_ref.get().cloned().unwrap_or_else(Weak::new)
    }

    /// Poll the future once with this task as the current one.
    fn poll(&self) {
        let mut slot = self
            .future
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(future) = slot.as_mut() else {
            return;
        };
        let waker_data = Arc::new(TaskWaker {
            task: self.self_ref(),
            queue: self.queue.clone(),
        });
        let waker = Waker::from(waker_data);
        let mut context = Context::from_waker(&waker);

        CURRENT.with(|current| {
            *current.borrow_mut() = Some(CurrentTask {
                id: self.id,
                canceled: Arc::clone(&self.canceled),
                reason: Arc::clone(&self.reason),
            });
        });
        let result = future.as_mut().poll(&mut context);
        CURRENT.with(|current| *current.borrow_mut() = None);

        if let Poll::Ready(result) = result {
            *slot = None;
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *state = Some(result);
            drop(state);
            self.ready.notify_all();
        }
    }

    fn schedule(&self) {
        if let (Some(task), Some(queue)) = (self.self_ref().upgrade(), self.queue.upgrade()) {
            queue.push(task as Arc<dyn Job>);
        }
    }

    fn set_canceled(&self, reason: Option<String>) {
        self.canceled.store(true, Ordering::SeqCst);
        if let Some(reason) = reason {
            *self
                .reason
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason);
        }
        self.schedule();
    }
}

impl<T: Send + 'static> Job for Task<T> {
    fn run(&self) {
        self.poll()
    }
}

/// The waker of one task: schedules it again.
struct TaskWaker<T> {
    task: Weak<Task<T>>,
    queue: Weak<RuntimeShared>,
}

impl<T: Send + 'static> Wake for TaskWaker<T> {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref()
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let (Some(task), Some(queue)) = (self.task.upgrade(), self.queue.upgrade()) {
            queue.push(task as Arc<dyn Job>);
        }
    }
}

/// `fc::future<T>`: a handle to a spawned task.
pub struct TaskHandle<T> {
    task: Arc<Task<T>>,
}

impl<T: Send + 'static> TaskHandle<T> {
    /// The task's id.
    pub fn id(&self) -> TaskId {
        self.task.id
    }

    /// Whether the task finished (with a value or by cancellation).
    pub fn ready(&self) -> bool {
        self.task
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    /// `future.wait()`: block until the task finishes.
    ///
    /// The C++ throws the task's exception; here the cancellation is the
    /// [`Canceled`] error of the result.
    pub fn wait(&self) -> TaskOutput<T>
    where
        T: Clone,
    {
        let mut state = self
            .task
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(result) = state.as_ref() {
                return result.clone();
            }
            state = self
                .task
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// `future.wait_until(t)`: wait at most `timeout`.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<TaskOutput<T>, WaitTimeout>
    where
        T: Clone,
    {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .task
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(result) = state.as_ref() {
                return Ok(result.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(WaitTimeout);
            }
            let (guard, timed_out) = self
                .task
                .ready
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
            if timed_out.timed_out() && state.is_none() {
                return Err(WaitTimeout);
            }
        }
    }

    /// `future.cancel()`: ask the task to stop at its next await point.
    pub fn cancel(&self) {
        self.task.set_canceled(None);
    }

    /// `future.cancel(reason)`: cancel with a reason the task can read.
    pub fn cancel_with_reason(&self, reason: &str) {
        self.task.set_canceled(Some(reason.to_string()));
    }

    /// `future.cancel_and_wait(reason)`: cancel and wait for the task to end.
    pub fn cancel_and_wait(&self, reason: &str) -> TaskOutput<T>
    where
        T: Clone,
    {
        self.task.set_canceled(Some(reason.to_string()));
        self.wait()
    }
}

/// `fc::timeout_exception` from `future.wait(timeout)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaitTimeout;

impl std::fmt::Display for WaitTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wait timed out")
    }
}

impl std::error::Error for WaitTimeout {}

// ---------------------------------------------------------------------------
// Await points
// ---------------------------------------------------------------------------

/// `fc::yield`: let another task run.
pub async fn yield_now() -> TaskOutput<()> {
    YieldNow(false).await;
    match canceled() {
        Some(canceled) => Err(canceled),
        None => Ok(()),
    }
}

struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// `fc::usleep`: sleep, waking early (with [`Canceled`]) when canceled.
pub async fn sleep(duration: Duration) -> TaskOutput<()> {
    let deadline = Instant::now() + duration;
    loop {
        if let Some(canceled) = canceled() {
            return Err(canceled);
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        SleepOnce {
            deadline,
            started: false,
        }
        .await;
    }
}

/// One wait for a deadline: a helper thread wakes the task when the time is
/// up, and the poll reports it.
struct SleepOnce {
    deadline: Instant,
    started: bool,
}

impl Future for SleepOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        // A cancel wakes the task; end the wait so `sleep` can report it.
        if canceled().is_some() {
            return Poll::Ready(());
        }
        let now = Instant::now();
        if now >= self.deadline {
            return Poll::Ready(());
        }
        if !self.started {
            self.started = true;
            let waker = context.waker().clone();
            let remaining = self.deadline - now;
            std::thread::spawn(move || {
                std::thread::sleep(remaining);
                waker.wake();
            });
        }
        Poll::Pending
    }
}

// ---------------------------------------------------------------------------
// The recursive mutex
// ---------------------------------------------------------------------------

struct MutexState<T> {
    owner: Option<TaskId>,
    count: u32,
    value: std::cell::UnsafeCell<T>,
    waiters: VecDeque<Waker>,
}

// The value is only touched by the task that owns the mutex, and the guard
// gives that task exclusive access, so sharing the mutex is sound when T is
// Send.
unsafe impl<T: Send> Send for RecursiveMutex<T> {}
unsafe impl<T: Send> Sync for RecursiveMutex<T> {}

/// `fc::mutex`: one task at a time, and the owning task may lock again.
pub struct RecursiveMutex<T> {
    state: Mutex<MutexState<T>>,
}

impl<T> RecursiveMutex<T> {
    /// A new mutex holding `value`.
    pub fn new(value: T) -> RecursiveMutex<T> {
        RecursiveMutex {
            state: Mutex::new(MutexState {
                owner: None,
                count: 0,
                value: std::cell::UnsafeCell::new(value),
                waiters: VecDeque::new(),
            }),
        }
    }

    /// `mutex.lock()`: wait until this task owns the mutex.
    ///
    /// The result is `Err(Canceled)` if the task is canceled while waiting.
    pub fn lock(&self) -> LockFuture<'_, T> {
        LockFuture {
            mutex: self,
            waker: None,
        }
    }

    /// Lock from a non-task thread, for tests and startup code. Blocks.
    pub fn lock_sync(&self) -> MutexGuard<'_, T> {
        loop {
            {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.owner.is_none() {
                    state.owner = Some(TaskId::default());
                    state.count = 1;
                    return MutexGuard { mutex: self };
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl<T: Default> Default for RecursiveMutex<T> {
    fn default() -> Self {
        RecursiveMutex::new(T::default())
    }
}

/// The future of [`RecursiveMutex::lock`].
pub struct LockFuture<'a, T> {
    mutex: &'a RecursiveMutex<T>,
    /// The waker registered in the mutex, removed if this future is dropped.
    waker: Option<Waker>,
}

impl<'a, T> Future for LockFuture<'a, T> {
    type Output = TaskOutput<MutexGuard<'a, T>>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(canceled) = canceled() {
            return Poll::Ready(Err(canceled));
        }
        let current = TaskId::current();
        let mut state = self
            .mutex
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match state.owner {
            None => {
                state.owner = Some(current);
                state.count = 1;
                Poll::Ready(Ok(MutexGuard { mutex: self.mutex }))
            }
            Some(owner) if owner == current => {
                state.count += 1;
                Poll::Ready(Ok(MutexGuard { mutex: self.mutex }))
            }
            _ => {
                // One registration per wait: drop the previous one first.
                if let Some(previous) = self.waker.take()
                    && let Some(position) =
                        state.waiters.iter().position(|item| item.will_wake(&previous))
                {
                    state.waiters.remove(position);
                }
                let waker = context.waker().clone();
                state.waiters.push_back(waker.clone());
                self.waker = Some(waker);
                Poll::Pending
            }
        }
    }
}

impl<T> Drop for LockFuture<'_, T> {
    fn drop(&mut self) {
        let Some(waker) = self.waker.take() else {
            return;
        };
        let mut state = self
            .mutex
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(position) = state.waiters.iter().position(|item| item.will_wake(&waker)) {
            state.waiters.remove(position);
        }
    }
}

/// The guard of [`RecursiveMutex::lock`].
pub struct MutexGuard<'a, T> {
    mutex: &'a RecursiveMutex<T>,
}

impl<T> std::ops::Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // Only the owning task holds a guard, so the value cannot change
        // while this reference is alive.
        let state = self
            .mutex
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // @proof.assume: generic `UnsafeCell<T>` place-validity for the content
        // pointer — accepted by TL-0009 (the `borrow-get` goal reaches
        // `grind_qf`'s step limit on this generic deref).
        unsafe { &*state.value.get() }
    }
}

impl<T> std::ops::DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // `&mut self` proves that no other reference from this guard is
        // alive, and only the owning task has a guard.
        let state = self
            .mutex
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // @proof.assume: generic `UnsafeCell<T>` place-validity for the content
        // pointer — accepted by TL-0009 (the `borrow-get` goal reaches
        // `grind_qf`'s step limit on this generic deref).
        unsafe { &mut *state.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        let mut state = self
            .mutex
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.count -= 1;
        if state.count == 0 {
            state.owner = None;
            // Wake one waiter: it takes the mutex and wakes the next one when
            // it releases it. Waking all would make every blocked task poll
            // again for every unlock.
            let waiter = state.waiters.pop_front();
            drop(state);
            if let Some(waker) = waiter {
                waker.wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    #[test]
    fn a_scheduled_task_runs_after_its_delay() {
        let runtime = Runtime::new(1);
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let handle = runtime.schedule(Duration::from_millis(50), async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
        handle.wait().unwrap();
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn a_yield_reschedules_and_a_mutex_is_recursive() {
        let runtime = Runtime::new(2);
        let mutex = Arc::new(RecursiveMutex::new(0u32));
        let handle = {
            let mutex = mutex.clone();
            runtime.spawn(async move {
                let mut first = mutex.lock().await?;
                *first += 1;
                yield_now().await?;
                let mut second = mutex.lock().await?;
                *second -= 1;
                drop(second);
                assert_eq!(*first, 0);
                drop(first);
                Ok(())
            })
        };
        handle.wait().unwrap();
        assert_eq!(*mutex.lock_sync(), 0);
    }

    #[test]
    fn a_task_observes_cancellation_at_an_await_point() {
        let runtime = Runtime::new(1);
        let resumed = Arc::new(AtomicUsize::new(0));
        let count = resumed.clone();
        let handle: TaskHandle<()> = runtime.spawn(async move {
            loop {
                yield_now().await?;
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        std::thread::sleep(Duration::from_millis(20));
        handle.cancel();
        let result = handle.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(result, Err(Canceled { .. })));
    }
}

// ---------------------------------------------------------------------------
// One-shot channel
// ---------------------------------------------------------------------------

struct OneShotShared<T> {
    value: Mutex<Option<T>>,
    waker: Mutex<Option<Waker>>,
    closed: AtomicBool,
}

/// The sending half of [`oneshot`], for a callback that delivers one value.
pub struct Sender<T> {
    shared: Arc<OneShotShared<T>>,
}

/// The receiving half of [`oneshot`]: a future for one value.
pub struct Receiver<T> {
    shared: Arc<OneShotShared<T>>,
}

/// A channel that carries one value from a callback to an async task.
///
/// The receiver resolves with `Err(Canceled)` when the sender is dropped
/// without sending.
pub fn oneshot<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(OneShotShared {
        value: Mutex::new(None),
        waker: Mutex::new(None),
        closed: AtomicBool::new(false),
    });
    (
        Sender {
            shared: Arc::clone(&shared),
        },
        Receiver { shared },
    )
}

impl<T> Sender<T> {
    /// Deliver `value`. Fails with the value back if the receiver is gone.
    pub fn send(self, value: T) -> Result<(), T> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(value);
        }
        *self
            .shared
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value);
        if let Some(waker) = self
            .shared
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            waker.wake();
        }
        Ok(())
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // No value was sent: close the channel.
        if self
            .shared
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none()
        {
            self.shared.closed.store(true, Ordering::SeqCst);
            if let Some(waker) = self
                .shared
                .waker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
            {
                waker.wake();
            }
        }
    }
}

impl<T> Future for Receiver<T> {
    type Output = TaskOutput<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(value) = self
            .shared
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            return Poll::Ready(Ok(value));
        }
        if self.shared.closed.load(Ordering::SeqCst) {
            return Poll::Ready(Err(Canceled {
                reason: "the sender was dropped".to_string(),
            }));
        }
        *self
            .shared
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(context.waker().clone());
        Poll::Pending
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod oneshot_tests {
    use super::*;

    #[test]
    fn a_value_crosses_the_channel() {
        let runtime = Runtime::new(1);
        let (sender, receiver) = oneshot::<u32>();
        let handle = runtime.spawn(async move { receiver.await });
        sender.send(7).unwrap();
        assert_eq!(handle.wait().unwrap(), 7);
    }

    #[test]
    fn a_dropped_sender_cancels_the_receiver() {
        let runtime = Runtime::new(1);
        let (sender, receiver) = oneshot::<u32>();
        let handle = runtime.spawn(async move { receiver.await });
        drop(sender);
        assert!(matches!(handle.wait(), Err(Canceled { .. })));
    }
}
