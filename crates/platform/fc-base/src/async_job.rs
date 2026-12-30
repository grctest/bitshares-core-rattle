//! A process-wide hook for dispatching data-only blocking jobs to the
//! application's `io-threads` worker pool.
//!
//! `fc-base` is below `app-core`, so it cannot name the worker pool. The
//! application installs a dispatcher during `setup_io_service`; libraries in
//! this crate post jobs when that hook is present and fall back to synchronous
//! execution in standalone tests or tools that never configured a pool.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// One data-only job. Jobs must own all their data so they can run on a
/// worker thread without borrowing application state.
pub type Job = Box<dyn FnOnce() + Send + 'static>;

type Dispatcher = Box<dyn Fn(Job) + Send + Sync + 'static>;

struct InstalledDispatcher {
    id: u64,
    dispatch: Dispatcher,
}

fn dispatcher_cell() -> &'static Mutex<Option<InstalledDispatcher>> {
    static DISPATCHER: OnceLock<Mutex<Option<InstalledDispatcher>>> = OnceLock::new();
    DISPATCHER.get_or_init(|| Mutex::new(None))
}

/// Install the worker-pool dispatcher (or replace a previous one), returning
/// a token for [`clear_job_dispatcher_with_id`].
pub fn set_job_dispatcher_with_id<F>(dispatch: F) -> u64
where
    F: Fn(Job) + Send + Sync + 'static,
{
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let mut slot = dispatcher_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(InstalledDispatcher {
        id,
        dispatch: Box::new(dispatch),
    });
    id
}

/// Install the worker-pool dispatcher (or replace a previous one).
pub fn set_job_dispatcher<F>(dispatch: F)
where
    F: Fn(Job) + Send + Sync + 'static,
{
    let _ = set_job_dispatcher_with_id(dispatch);
}

/// Remove the dispatcher, restoring synchronous fallback behavior.
pub fn clear_job_dispatcher() {
    let mut slot = dispatcher_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = None;
}

/// Remove the dispatcher only when it is still the one with token `id`.
///
/// This keeps an application that is shutting down from removing a dispatcher
/// that another owner installed after its own.
pub fn clear_job_dispatcher_with_id(id: u64) {
    let mut slot = dispatcher_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.as_ref().is_some_and(|installed| installed.id == id) {
        *slot = None;
    }
}

/// Post `job` to the installed pool. Returns `false` when no pool is
/// configured; the caller must then perform the work synchronously.
pub fn post_job(job: Job) -> bool {
    let slot = dispatcher_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(installed) = slot.as_ref() {
        (installed.dispatch)(job);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn posted_jobs_run_through_the_installed_dispatcher() {
        let _guard = crate::log::test_lock();
        let seen = Arc::new(AtomicUsize::new(0));
        let target = Arc::clone(&seen);
        set_job_dispatcher(move |job| job());
        assert!(post_job(Box::new(move || {
            target.fetch_add(1, Ordering::SeqCst);
        })));
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        clear_job_dispatcher();
        assert!(!post_job(Box::new(|| {})));
    }

    #[test]
    fn token_clear_keeps_a_newer_dispatcher() {
        let _guard = crate::log::test_lock();
        let first = set_job_dispatcher_with_id(|_| {});
        let second = set_job_dispatcher_with_id(|_| {});
        clear_job_dispatcher_with_id(first);
        assert!(post_job(Box::new(|| {})));
        clear_job_dispatcher_with_id(second);
        assert!(!post_job(Box::new(|| {})));
    }
}
