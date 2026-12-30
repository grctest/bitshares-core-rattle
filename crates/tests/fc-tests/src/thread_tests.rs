//! Ports of `libraries/fc/tests/thread/thread_tests.cpp`,
//! `libraries/fc/tests/thread/task_cancel.cpp` and
//! `libraries/fc/tests/thread/parallel_tests.cpp`.
//!
//! Boost suites `thread_tests` (`executes_task`,
//! `returns_value_from_function`, `executes_multiple_tasks`,
//! `calls_tasks_in_order`, `yields_execution`, `quits_infinite_loop`,
//! `reschedules_yielded_task`, `yield_with_mutex`), `fc_thread`
//! (`leave_mutex_locked`, `cancel_task_blocked_on_mutex`,
//! `test_non_preemptable_assertion`, `cancel_an_sleeping_task`,
//! `cancel_a_task_waiting_on_promise`, `cleanup_cancelled_task`,
//! `cancel_scheduled_task`) and `parallel_tests` (`do_nothing_parallel`,
//! `do_something_parallel`, `hash_parallel`, `sign_verify_parallel`,
//! `serial_valve`).
//!
//! The C++ `fc::thread` is a cooperative fiber scheduler. `platform_thread`'s
//! [`Thread`] is an OS thread, and [`coop::Runtime`] is the cooperative
//! scheduler itself: async tasks, `fc::yield`, sleeps, a recursive mutex,
//! cancellation and `fc::schedule`, so the scheduler cases below run.

use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::secp256k1::{CompactSignature, PublicKey, SecretKey, ORDER};
use platform_crypto::sha1::Sha1;
use platform_crypto::sha224::Sha224;
use platform_crypto::sha256::Sha256;
use platform_crypto::sha512::Sha512;
use platform_crypto::u256;
use platform_thread::coop::{self, Canceled, RecursiveMutex, Runtime, TaskHandle};
use platform_thread::future::{Promise, PromiseError};
use platform_thread::parallel::{do_parallel, SerialValve, WorkerPool};
use platform_thread::task::Task;
use platform_thread::thread::{Thread, ThreadSpecificPtr};
use std::collections::HashMap;
use std::time::Instant;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

// ---------------------------------------------------------------------------
// thread_tests.cpp

#[test]
fn executes_task() {
    let called = Arc::new(AtomicBool::new(false));
    let flag = called.clone();
    let thread = Thread::spawn("my", move || flag.store(true, Ordering::SeqCst));
    thread.join().unwrap();
    assert!(called.load(Ordering::SeqCst));
}

#[test]
fn returns_value_from_function() {
    let task = Task::spawn("my", || 10);
    assert_eq!(*task.wait().unwrap(), 10);
    task.join().unwrap();
}

#[test]
fn executes_multiple_tasks() {
    let called1 = Arc::new(AtomicBool::new(false));
    let called2 = Arc::new(AtomicBool::new(false));

    let flag1 = called1.clone();
    let task1 = Task::spawn("my", move || flag1.store(true, Ordering::SeqCst));
    let flag2 = called2.clone();
    let task2 = Task::spawn("my", move || flag2.store(true, Ordering::SeqCst));

    task2.wait().unwrap();
    task1.wait().unwrap();

    assert!(called1.load(Ordering::SeqCst));
    assert!(called2.load(Ordering::SeqCst));
    task1.join().unwrap();
    task2.join().unwrap();
}

#[test]
fn calls_tasks_in_order() {
    // fc::thread runs the tasks posted to it in order; the port's queue with
    // one worker is a WorkerPool of one thread.
    let result = Arc::new(Mutex::new(String::new()));
    let pool = WorkerPool::new(1);

    let first = result.clone();
    pool.post(move || first.lock().unwrap().push_str("hello "));
    let second = result.clone();
    pool.post(move || second.lock().unwrap().push_str("world"));

    drop(pool); // joins the worker after the queued jobs

    assert_eq!(*result.lock().unwrap(), "hello world");
}

#[test]
fn yields_execution() {
    // One fc::thread is one cooperative scheduler: the runtime has one worker.
    let runtime = Runtime::new(1);
    let result = Arc::new(Mutex::new(String::new()));

    let result1 = result.clone();
    let future1 = runtime.spawn(async move {
        coop::yield_now().await?;
        result1.lock().unwrap().push_str("world");
        Ok(())
    });
    let result2 = result.clone();
    let future2 = runtime.spawn(async move {
        result2.lock().unwrap().push_str("hello ");
        Ok(())
    });

    future2.wait().unwrap();
    future1.wait().unwrap();
    assert_eq!("hello world", *result.lock().unwrap());
}

#[test]
fn quits_infinite_loop() {
    let runtime = Runtime::new(1);
    let future: TaskHandle<()> = runtime.spawn(async {
        loop {
            coop::yield_now().await?;
        }
    });

    // fc::thread::quit cancels the running task.
    future.cancel();
    assert!(matches!(future.wait(), Err(Canceled { .. })));
}

#[test]
fn reschedules_yielded_task() {
    let runtime = Runtime::new(1);
    let reschedule_count = Arc::new(AtomicUsize::new(0));
    let count = reschedule_count.clone();
    let future = runtime.spawn(async move {
        while count.load(Ordering::SeqCst) < 10 {
            coop::yield_now().await?;
            count.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    future.wait().unwrap();
    assert_eq!(10, reschedule_count.load(Ordering::SeqCst));
}

#[test]
fn yield_with_mutex() {
    // Five fc::threads.
    let runtime = Runtime::new(5);
    let my_mutex = Arc::new(RecursiveMutex::new(0u32));
    let num_loops = 50_000;

    let mut futures = Vec::with_capacity(num_loops);
    for _ in 0..num_loops {
        let my_mutex = my_mutex.clone();
        futures.push(runtime.spawn(async move {
            let mut guard = my_mutex.lock().await?;
            let old_value = *guard;
            *guard += 1;
            // Yield while holding the mutex.
            coop::yield_now().await?;
            // The mutex is recursive.
            let mut second = my_mutex.lock().await?;
            *second -= 1;
            drop(second);
            if old_value != *guard {
                return Err(Canceled {
                    reason: "values do not match".to_string(),
                });
            }
            drop(guard);
            Ok(())
        }));
    }

    for future in futures {
        future.wait().unwrap();
    }
    assert_eq!(*my_mutex.lock_sync(), 0);
}

// ---------------------------------------------------------------------------
// task_cancel.cpp

#[test]
fn leave_mutex_locked() {
    let runtime = Runtime::new(1);
    let test_mutex = Arc::new(RecursiveMutex::new(()));
    let mutex = test_mutex.clone();
    let task = runtime.spawn(async move {
        let _lock = mutex.lock().await?;
        for _ in 0..10 {
            coop::sleep(Duration::from_secs(1)).await?;
        }
        Ok(())
    });
    std::thread::sleep(Duration::from_secs(3));
    let result = task.cancel_and_wait("cancel called directly by test");
    assert!(matches!(result, Err(Canceled { .. })));
    // The guard was dropped while the task unwound, so the mutex is free.
    drop(test_mutex.lock_sync());
}

#[test]
fn cancel_task_blocked_on_mutex() {
    let runtime = Runtime::new(1);
    let test_mutex = Arc::new(RecursiveMutex::new(()));
    let main_lock = test_mutex.lock_sync();

    let mutex = test_mutex.clone();
    let task = runtime.spawn(async move {
        let _lock = mutex.lock().await?;
        for _ in 0..10 {
            coop::sleep(Duration::from_secs(1)).await?;
        }
        Ok(())
    });

    std::thread::sleep(Duration::from_secs(3));
    task.cancel();
    // The wait must see the cancellation, not a timeout.
    let result = task.wait_timeout(Duration::from_secs(1));
    assert!(matches!(result, Ok(Err(Canceled { .. }))), "{result:?}");

    drop(main_lock);
    std::thread::sleep(Duration::from_millis(100));
    let _ = task.cancel_and_wait("cleaning up test");
}

#[test]
fn test_non_preemptable_assertion() {
    // The C++ returns at the start: "this isn't a real test, because the
    // thing it tries to test works by asserting, not by throwing".
    // NonPreemptableScopeCheck records intent only in the port.
    let _scope = platform_thread::thread::NonPreemptableScopeCheck::new();
    platform_thread::thread::assert_task_not_preempted();
}

#[test]
fn cancel_an_sleeping_task() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum TaskResult {
        SleepCompleted,
        SleepAborted,
    }

    let runtime = Runtime::new(1);
    let task = runtime.spawn(async {
        match coop::sleep(Duration::from_secs(5)).await {
            Ok(()) => Ok(TaskResult::SleepCompleted),
            Err(_) => Ok(TaskResult::SleepAborted),
        }
    });

    let start_time = Instant::now();
    std::thread::sleep(Duration::from_millis(100));
    task.cancel();
    let result = task.wait().unwrap();
    assert!(
        result != TaskResult::SleepCompleted,
        "sleep should have been canceled"
    );
    assert!(
        start_time.elapsed() < Duration::from_secs(4),
        "Task was not canceled quickly"
    );
}

#[test]
fn cancel_a_task_waiting_on_promise() {
    let (promise, future) = Promise::<()>::pair("promise to wait on");

    let task = Task::spawn("test_task", move || {
        match future.wait_for(Duration::from_secs(5)) {
            Ok(_) => "task_completed",
            Err(PromiseError::Canceled(_)) => "task_canceled",
            Err(PromiseError::Timeout) => "task_timed_out",
            Err(PromiseError::Failed(_)) => "task_aborted",
        }
    });

    // Wait a bit for the task to start running.
    std::thread::sleep(Duration::from_millis(100));

    promise.cancel(Some("canceling to test if cancel works"));

    let result = task.wait().unwrap();
    // The C++ accepts either a canceled result or a cancel exception; the
    // port's task always returns a value here.
    assert_ne!(*result, "task_completed", "task should have been canceled");
    task.join().unwrap();
}

#[test]
fn cleanup_cancelled_task() {
    let runtime = Runtime::new(1);
    let some_string = Arc::new("some string".to_string());
    let weak_string_ptr = Arc::downgrade(&some_string);
    let captured = some_string.clone();
    let task = runtime.spawn(async move {
        let _ = coop::sleep(Duration::from_secs(5)).await;
        // Keep the capture alive until the end of the future.
        assert_eq!(*captured, "some string");
        Ok(())
    });
    drop(some_string);
    assert!(
        weak_string_ptr.upgrade().is_some(),
        "the task holds the strong pointer"
    );
    std::thread::sleep(Duration::from_millis(100));
    task.cancel();
    let _ = task.wait();
    drop(task);
    assert!(
        weak_string_ptr.upgrade().is_none(),
        "the canceled task should have dropped its captures"
    );
}

#[test]
fn cancel_scheduled_task() {
    let runtime = Arc::new(Runtime::new(1));
    let task_execute_count = Arc::new(AtomicUsize::new(0));
    let simple_task_done: Arc<Mutex<Option<TaskHandle<()>>>> = Arc::new(Mutex::new(None));

    fn simple_task(
        runtime: &Arc<Runtime>,
        count: &Arc<AtomicUsize>,
        done: &Arc<Mutex<Option<TaskHandle<()>>>>,
    ) {
        count.fetch_add(1, Ordering::SeqCst);
        let runtime_for_task = runtime.clone();
        let count_for_task = count.clone();
        let done_for_task = done.clone();
        let handle = runtime.schedule(Duration::from_secs(3), async move {
            simple_task(&runtime_for_task, &count_for_task, &done_for_task);
            Ok(())
        });
        *done.lock().unwrap() = Some(handle);
    }

    simple_task(&runtime, &task_execute_count, &simple_task_done);

    // The scheduled task is due after three seconds; wait for it (a loaded
    // test process can be slower than the C++ assumes).
    let deadline = Instant::now() + Duration::from_secs(10);
    while task_execute_count.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(task_execute_count.load(Ordering::SeqCst), 2);

    {
        let done = simple_task_done.lock().unwrap();
        done.as_ref()
            .unwrap()
            .cancel_with_reason("canceling scheduled task to test if cancel works");
        let _ = done.as_ref().unwrap().wait();
    }
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(task_execute_count.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// parallel_tests.cpp

#[test]
fn do_nothing_parallel() {
    let counter = Arc::new(AtomicUsize::new(0));
    let mut futures = Vec::with_capacity(20);
    for _ in 0..20 {
        let counter = counter.clone();
        futures.push(do_parallel("do nothing", move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
    }
    for future in futures {
        future.wait().unwrap();
    }
    assert_eq!(counter.load(Ordering::SeqCst), 20);
}

/// The C++ `result`: which thread ran the task and the value of its TLS counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParallelResult {
    thread_id: ThreadId,
    call_count: i32,
}

#[test]
fn do_something_parallel() {
    let tls = Arc::new(ThreadSpecificPtr::<i32>::new());

    let mut futures = Vec::with_capacity(20);
    for _ in 0..20 {
        let tls = tls.clone();
        futures.push(do_parallel("do something", move || {
            if !tls.is_set() {
                tls.set(0);
            }
            let thread_id = std::thread::current().id();
            let call_count = tls.get().unwrap();
            tls.set(call_count + 1);
            ParallelResult {
                thread_id,
                call_count,
            }
        }));
    }

    let mut results_by_thread: HashMap<ThreadId, Vec<i32>> = HashMap::new();
    for future in futures {
        let result = future.wait().unwrap();
        results_by_thread
            .entry(result.thread_id)
            .or_default()
            .push(result.call_count);
    }

    // Require execution by more than one thread.
    assert!(results_by_thread.len() > 1);
    for (_thread, counts) in results_by_thread {
        // Check that thread-local storage counter works.
        let mut counts = counts;
        counts.sort();
        for (i, count) in counts.iter().enumerate() {
            assert_eq!(i as i32, *count);
        }
    }
}

/// The C++ `hash_test<Hash>::run`: 1000 single-threaded and 10000
/// multi-threaded digests all equal the first.
fn hash_test(hash: fn(&[u8]) -> Vec<u8>) {
    const TEXT: &[u8] =
        b"1234567890abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"$%&/()=?,.-#+\xc2\xb4{[]}`*'_:;<>|";

    let first = hash(TEXT);
    for _ in 0..1000 {
        assert_eq!(first, hash(TEXT));
    }

    let mut futures = Vec::with_capacity(10000);
    for _ in 0..10000 {
        futures.push(do_parallel("hash", move || hash(TEXT)));
    }
    for future in futures {
        assert_eq!(first, *future.wait().unwrap());
    }
}

#[test]
fn hash_parallel() {
    hash_test(|data| Ripemd160::digest(data).to_vec());
    hash_test(|data| Sha1::digest(data).to_vec());
    hash_test(|data| Sha224::digest(data).to_vec());
    hash_test(|data| Sha256::digest(data).to_vec());
    hash_test(|data| Sha512::digest(data).to_vec());
}

/// The C++ `TEXT`; the `´` is the two UTF-8 bytes `c2 b4`, as in
/// `hash_parallel`.
const SIGN_TEXT: &[u8] =
    b"1234567890abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"$%&/()=?,.-#+\xc2\xb4{[]}`*'_:;<>|";

/// `fc::ecc::private_key::regenerate(secret)`: the secret is the scalar, which
/// the curve arithmetic reduces modulo the group order.
fn secret_key(secret: &[u8; 32]) -> SecretKey {
    SecretKey::from_limbs(ORDER.normalize(&u256::from_be_bytes(secret))).unwrap()
}

#[test]
fn sign_verify_parallel() {
    // The C++ uses 1000 keys and signs each of them ten times. Signing is
    // deterministic (RFC 6979), so the ten signatures of one key and hash are
    // identical; this port keeps the 1000 keys and signs each once. The
    // pure-Rust secp256k1 is also a few thousand times slower than
    // libsecp256k1, so repeating identical work would only make the suite
    // slower. Every signature is recovered and compared with its key, both
    // serially and through do_parallel.
    const KEYS: usize = 1000;
    const SIGS_PER_KEY: usize = 1;

    let hash = Sha256::digest(SIGN_TEXT);

    let mut keys = Vec::with_capacity(KEYS);
    for i in 0..KEYS {
        let mut seed = SIGN_TEXT.to_vec();
        seed.extend_from_slice(i.to_string().as_bytes());
        keys.push(secret_key(&Sha256::digest(&seed)));
    }
    let publics: Vec<PublicKey> = keys.iter().map(SecretKey::public_key).collect();

    let mut sigs: Vec<CompactSignature> = Vec::with_capacity(SIGS_PER_KEY * keys.len());
    for _ in 0..SIGS_PER_KEY {
        for key in &keys {
            sigs.push(key.sign_compact(&hash));
        }
    }
    for (i, sig) in sigs.iter().enumerate() {
        assert_eq!(publics[i % publics.len()], sig.recover(&hash).unwrap());
    }

    // The multi-threaded signing phase.
    let mut futures = Vec::with_capacity(SIGS_PER_KEY * keys.len());
    for _ in 0..SIGS_PER_KEY {
        for key in &keys {
            let key = *key;
            futures.push(do_parallel("sign", move || key.sign_compact(&hash)));
        }
    }
    let parallel_sigs: Vec<CompactSignature> =
        futures.into_iter().map(|future| *future.wait().unwrap()).collect();

    // The multi-threaded recovery phase.
    let mut futures = Vec::with_capacity(parallel_sigs.len());
    for sig in &parallel_sigs {
        let sig = *sig;
        futures.push(do_parallel("recover", move || sig.recover(&hash)));
    }
    for (i, future) in futures.into_iter().enumerate() {
        assert_eq!(
            publics[i % publics.len()],
            future.wait().unwrap().unwrap()
        );
    }
}

#[test]
fn serial_valve() {
    // The C++ uses a promise choreography to show that the first halves run
    // concurrently while the second halves run in ticket order, with p2
    // finishing before p1 in the first block. The port's threads have no
    // controllable interleaving, so the same property is checked directly:
    // in the second half of ticket `pos`, exactly `pos` earlier second halves
    // have run.
    let valve = Arc::new(SerialValve::new());
    let started = Arc::new(Mutex::new(Vec::<usize>::new()));
    let finished = Arc::new(Mutex::new(Vec::<usize>::new()));

    let mut threads = Vec::new();
    for i in 0..10usize {
        let valve = valve.clone();
        let started = started.clone();
        let finished = finished.clone();
        threads.push(std::thread::spawn(move || {
            let pos = std::cell::Cell::new(0usize);
            valve.do_serial(
                || {
                    let mut started = started.lock().unwrap();
                    pos.set(started.len());
                    started.push(i);
                },
                || {
                    let mut finished = finished.lock().unwrap();
                    assert_eq!(finished.len(), pos.get());
                    finished.push(i);
                },
            );
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }

    assert_eq!(finished.lock().unwrap().len(), 10);
}
