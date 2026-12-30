//! Port of `libraries/fc/include/fc/thread/future.hpp` and
//! `libraries/fc/src/thread/future.cpp`.
//!
//! fc's `promise_base` is a fiber-aware condition variable with a
//! cancellation flag, and a `future<T>` is a shared handle to it. Rattle has
//! no fibers, so a waiter parks on a [`std::sync::Condvar`] instead, and the
//! fulfilled value is shared through an [`Arc`] to keep fc's
//! reference-returning `wait()` semantics (a future may be waited on more
//! than once).
//!
//! Mapped: `set_value`, `set_exception`, `wait`, `wait_until`, `ready`,
//! `error`, `cancel`, `canceled`, `cancel_and_wait`, `on_complete`, and
//! polling through [`std::future::Future`].
//!
//! Not mapped:
//! - the fiber bookkeeping in `promise_base` (`_blocked_thread`,
//!   `_blocked_fiber_count`, `_enqueue_thread`, `_dequeue_thread`): a blocked
//!   OS thread replaces a blocked fiber;
//! - `fc::exception_ptr` and the `fc::exception` hierarchy: errors are the
//!   concrete [`PromiseError`] enum;
//! - the `microseconds::maximum()` sentinel for "no timeout": [`Future::wait`]
//!   never times out, and the timed variants take a [`Duration`] or an
//!   [`Instant`];
//! - a default-constructed invalid future (`valid() == false`): represent it
//!   as `Option<Future<T>>` instead;
//! - the implicit `operator const T&` conversion: call [`Future::wait`].
//!
//! Two observable differences are deliberate. In fc, `cancel()` only sets a
//! flag, and the task that owns the promise later unblocks the waiter; here
//! `cancel()` itself completes the promise with [`PromiseError::Canceled`] so
//! that a plain promise can wake its waiters. And `on_complete` runs the
//! handler immediately if the promise is already ready, where fc silently
//! drops a handler registered after completion.

use std::error::Error;
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// The reason a promise produced no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromiseError {
    /// The operation was canceled, with the optional reason that fc passes
    /// around as a `const char*`.
    Canceled(Option<String>),
    /// A timed wait expired before the promise was fulfilled.
    Timeout,
    /// The producing task failed; the text is its diagnostic message.
    Failed(String),
}

impl fmt::Display for PromiseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PromiseError::Canceled(Some(reason)) => write!(f, "canceled: {reason}"),
            PromiseError::Canceled(None) => write!(f, "canceled"),
            PromiseError::Timeout => write!(f, "timeout"),
            PromiseError::Failed(message) => write!(f, "{message}"),
        }
    }
}

impl Error for PromiseError {}

/// What a fulfilled promise holds: the shared value, or the reason it has none.
pub type PromiseResult<T> = Result<Arc<T>, PromiseError>;

struct State<T> {
    result: Option<PromiseResult<T>>,
    canceled: bool,
    cancel_reason: Option<String>,
    completion: Option<Box<dyn FnOnce(PromiseResult<T>) + Send + 'static>>,
    waker: Option<Waker>,
}

struct Shared<T: 'static> {
    description: String,
    state: StdMutex<State<T>>,
    ready: Condvar,
}

fn lock_state<T>(shared: &Shared<T>) -> std::sync::MutexGuard<'_, State<T>> {
    shared
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn complete<T>(shared: &Arc<Shared<T>>, result: PromiseResult<T>) -> bool {
    let (completion, waker) = {
        let mut state = lock_state(shared);
        if state.result.is_some() {
            // fc: "don't allow promise to be set more than once".
            return false;
        }
        state.result = Some(result.clone());
        (state.completion.take(), state.waker.take())
    };
    shared.ready.notify_all();
    if let Some(waker) = waker {
        waker.wake();
    }
    if let Some(completion) = completion {
        completion(result);
    }
    true
}

fn cancel_waiters<T>(shared: &Arc<Shared<T>>, reason: Option<&str>) -> bool {
    let reason = reason.map(str::to_owned);
    let mut completed_with = None;
    let (completion, waker) = {
        let mut state = lock_state(shared);
        state.canceled = true;
        state.cancel_reason = reason.clone();
        if state.result.is_some() {
            (None, None)
        } else {
            let error = PromiseError::Canceled(reason);
            state.result = Some(Err(error.clone()));
            completed_with = Some(error);
            (state.completion.take(), state.waker.take())
        }
    };
    let newly_completed = completed_with.is_some();
    if newly_completed {
        shared.ready.notify_all();
    }
    if let Some(waker) = waker {
        waker.wake();
    }
    if let (Some(completion), Some(error)) = (completion, completed_with) {
        completion(Err(error));
    }
    newly_completed
}

fn register_completion<T: 'static, F>(shared: &Arc<Shared<T>>, callback: F)
where
    F: FnOnce(PromiseResult<T>) + Send + 'static,
{
    let ready = {
        let mut state = lock_state(shared);
        match state.result.clone() {
            Some(result) => result,
            None => {
                state.completion = Some(Box::new(callback));
                return;
            }
        }
    };
    callback(ready);
}

/// The producing half of an fc promise: `promise<T>` in `future.hpp`.
pub struct Promise<T: 'static> {
    shared: Arc<Shared<T>>,
}

impl<T: 'static> Clone for Promise<T> {
    fn clone(&self) -> Self {
        Promise {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<T: 'static> Promise<T> {
    pub fn new(description: impl Into<String>) -> Self {
        Promise {
            shared: Arc::new(Shared {
                description: description.into(),
                state: StdMutex::new(State {
                    result: None,
                    canceled: false,
                    cancel_reason: None,
                    completion: None,
                    waker: None,
                }),
                ready: Condvar::new(),
            }),
        }
    }

    /// A promise and the future that watches it.
    pub fn pair(description: impl Into<String>) -> (Promise<T>, Future<T>) {
        let promise = Promise::new(description);
        let future = promise.future();
        (promise, future)
    }

    /// A promise that is already fulfilled, like `promise<T>::create(val)`.
    pub fn from_value(description: impl Into<String>, value: T) -> Self {
        let promise = Promise::new(description);
        promise.set_value(value);
        promise
    }

    /// A promise that is already failed.
    pub fn from_error(description: impl Into<String>, error: PromiseError) -> Self {
        let promise = Promise::new(description);
        promise.set_exception(error);
        promise
    }

    pub fn future(&self) -> Future<T> {
        Future {
            shared: Arc::clone(&self.shared),
            delivered: false,
        }
    }

    pub fn description(&self) -> &str {
        &self.shared.description
    }

    pub fn ready(&self) -> bool {
        lock_state(&self.shared).result.is_some()
    }

    pub fn error(&self) -> bool {
        matches!(lock_state(&self.shared).result.as_ref(), Some(Err(_)))
    }

    pub fn canceled(&self) -> bool {
        lock_state(&self.shared).canceled
    }

    pub fn cancel_reason(&self) -> Option<String> {
        lock_state(&self.shared).cancel_reason.clone()
    }

    /// Fulfil the promise; returns false if it was already fulfilled.
    pub fn set_value(&self, value: T) -> bool {
        complete(&self.shared, Ok(Arc::new(value)))
    }

    /// Fail the promise; returns false if it was already fulfilled.
    pub fn set_exception(&self, error: PromiseError) -> bool {
        complete(&self.shared, Err(error))
    }

    /// Mark the promise canceled and wake its waiters.
    pub fn cancel(&self, reason: Option<&str>) -> bool {
        cancel_waiters(&self.shared, reason)
    }

    /// Run `callback` when the promise is fulfilled (now, if it already is).
    ///
    /// Like fc, a promise keeps at most one completion handler; a new one
    /// replaces the old.
    pub fn on_complete<F>(&self, callback: F)
    where
        F: FnOnce(PromiseResult<T>) + Send + 'static,
    {
        register_completion(&self.shared, callback);
    }

    pub fn wait(&self) -> PromiseResult<T> {
        self.future().wait()
    }

    pub fn wait_for(&self, timeout: Duration) -> PromiseResult<T> {
        self.future().wait_for(timeout)
    }

    pub fn wait_until(&self, deadline: Instant) -> PromiseResult<T> {
        self.future().wait_until(deadline)
    }
}

/// The observing half of an fc promise: `future<T>` in `future.hpp`.
pub struct Future<T: 'static> {
    shared: Arc<Shared<T>>,
    delivered: bool,
}

impl<T: 'static> Clone for Future<T> {
    fn clone(&self) -> Self {
        Future {
            shared: Arc::clone(&self.shared),
            delivered: false,
        }
    }
}

impl<T: 'static> Future<T> {
    /// Always true: an invalid future is an `Option<Future<T>>` here.
    pub fn valid(&self) -> bool {
        true
    }

    pub fn description(&self) -> &str {
        &self.shared.description
    }

    pub fn ready(&self) -> bool {
        lock_state(&self.shared).result.is_some()
    }

    pub fn error(&self) -> bool {
        matches!(lock_state(&self.shared).result.as_ref(), Some(Err(_)))
    }

    pub fn canceled(&self) -> bool {
        lock_state(&self.shared).canceled
    }

    /// Cancel the operation behind this future; see the module docs.
    pub fn cancel(&self, reason: Option<&str>) -> bool {
        cancel_waiters(&self.shared, reason)
    }

    /// Block until the promise is fulfilled.
    ///
    /// Like fc's `wait()`, this may be called more than once: the value is
    /// shared, not consumed.
    pub fn wait(&self) -> PromiseResult<T> {
        self.wait_deadline(None)
    }

    /// Block for at most `timeout`.
    pub fn wait_for(&self, timeout: Duration) -> PromiseResult<T> {
        self.wait_deadline(Some(Instant::now() + timeout))
    }

    /// Block until `deadline`.
    pub fn wait_until(&self, deadline: Instant) -> PromiseResult<T> {
        self.wait_deadline(Some(deadline))
    }

    fn wait_deadline(&self, deadline: Option<Instant>) -> PromiseResult<T> {
        let mut state = lock_state(&self.shared);
        loop {
            if let Some(result) = state.result.clone() {
                return result;
            }
            state = match deadline {
                None => self
                    .shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(PromiseError::Timeout);
                    }
                    let (guard, _timed_out) = self
                        .shared
                        .ready
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard
                }
            };
        }
    }

    /// Run `callback` when the promise is fulfilled (now, if it already is).
    pub fn on_complete<F>(&self, callback: F)
    where
        F: FnOnce(PromiseResult<T>) + Send + 'static,
    {
        register_completion(&self.shared, callback);
    }

    /// Cancel, then wait; a cancellation counts as success, as in fc.
    pub fn cancel_and_wait(&self, reason: Option<&str>) -> Result<(), PromiseError> {
        self.cancel(reason);
        match self.wait() {
            Ok(_) | Err(PromiseError::Canceled(_)) => Ok(()),
            Err(other) => Err(other),
        }
    }
}

impl Future<()> {
    /// `wait` for a `void` promise, without the `Arc<()>`.
    pub fn wait_void(&self) -> Result<(), PromiseError> {
        self.wait().map(|_| ())
    }
}

impl<T: 'static> std::future::Future for Future<T> {
    type Output = PromiseResult<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        assert!(!this.delivered, "future polled after completion");
        let delivered = &mut this.delivered;
        let mut state = lock_state(&this.shared);
        if let Some(result) = state.result.clone() {
            *delivered = true;
            return Poll::Ready(result);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// A promise and the future that watches it.
pub fn promise_pair<T>(description: impl Into<String>) -> (Promise<T>, Future<T>) {
    Promise::pair(description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn promise_future_round_trip() {
        let (promise, future) = Promise::pair("round trip");
        assert!(!future.ready());
        promise.set_value(41u32);
        assert!(future.ready());
        assert_eq!(*future.wait().unwrap(), 41);
        // fc's future is a shared handle, so waiting again gives the value again.
        assert_eq!(*future.wait().unwrap(), 41);
    }

    #[test]
    fn second_set_is_ignored() {
        let (promise, future) = Promise::pair("once");
        assert!(promise.set_value(1u32));
        assert!(!promise.set_value(2u32));
        assert_eq!(*future.wait().unwrap(), 1);
    }

    #[test]
    fn exception_round_trip() {
        let (promise, future) = Promise::<u32>::pair("failure");
        promise.set_exception(PromiseError::Failed("boom".to_owned()));
        assert!(future.error());
        match future.wait() {
            Err(PromiseError::Failed(message)) => assert_eq!(message, "boom"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn wait_times_out() {
        let (_promise, future) = Promise::<u32>::pair("timeout");
        assert_eq!(
            future.wait_for(Duration::from_millis(5)),
            Err(PromiseError::Timeout)
        );
    }

    #[test]
    fn cancel_wakes_the_waiter() {
        let (promise, future) = Promise::<u32>::pair("cancel");
        assert!(promise.cancel(Some("shutting down")));
        assert!(future.canceled());
        match future.wait() {
            Err(PromiseError::Canceled(reason)) => {
                assert_eq!(reason.as_deref(), Some("shutting down"))
            }
            other => panic!("expected a cancellation, got {other:?}"),
        }
    }

    #[test]
    fn completion_handler_runs_once() {
        let (promise, future) = Promise::pair("handler");
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        future.on_complete(move |result| sink.lock().unwrap().push(*result.unwrap()));
        promise.set_value(9u32);
        assert_eq!(*seen.lock().unwrap(), vec![9]);
    }

    #[test]
    fn completion_handler_runs_immediately_when_ready() {
        let (promise, future) = Promise::pair("late handler");
        promise.set_value(3u32);
        let seen = Arc::new(StdMutex::new(None));
        let sink = Arc::clone(&seen);
        future.on_complete(move |result| *sink.lock().unwrap() = Some(*result.unwrap()));
        assert_eq!(*seen.lock().unwrap(), Some(3));
    }

    #[test]
    fn waiting_in_another_thread_sees_the_value() {
        let (promise, future) = Promise::pair("threaded");
        let waiter = thread::spawn(move || *future.wait().unwrap());
        promise.set_value(17u32);
        assert_eq!(waiter.join().unwrap(), 17);
    }

    #[test]
    fn polls_ready_through_the_future_trait() {
        use std::future::Future as _;
        use std::task::{Wake, Waker};

        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }

        let (promise, mut future) = Promise::<u32>::pair("poll");
        promise.set_value(5);
        let waker = Waker::from(Arc::new(Noop));
        let mut context = Context::from_waker(&waker);
        match Pin::new(&mut future).poll(&mut context) {
            Poll::Ready(Ok(value)) => assert_eq!(*value, 5),
            other => panic!("expected a ready value, got {other:?}"),
        }
    }
}
