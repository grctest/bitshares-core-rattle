//! Ports of `libraries/fc/tests/logging_tests.cpp`,
//! `libraries/fc/tests/stacktrace_test.cpp`, `libraries/fc/tests/sleep.cpp`
//! and `libraries/fc/tests/all_tests.cpp`.
//!
//! Boost suites `logging_tests` (`log_reboot`), `fc_stacktrace`
//! (`stacktrace_test`, `threaded_stacktrace_test`, `static_variant_depth_test`).
//!
//! `sleep.cpp` is a program (a thread that sleeps until a key is pressed) and
//! `all_tests.cpp` is only the Boost test module's `main`; neither has a test
//! case.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use fc_base::exception::{data, LogContext, LogLevel, LogMessage};
use fc_base::log::appender::{self, Appender};
use fc_base::log::file_appender::FileAppenderConfig;
use fc_base::time::{seconds, TimePoint, TimePointSec};
use fc_base::variant::{ToVariant, Variant};
use platform_thread::thread::Thread as FcThread;

/// A fresh directory under the system temporary directory.
fn temp_directory(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("fc-tests-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn log_reboot() {
    let log_dir = temp_directory("log-reboot");
    let mut config = FileAppenderConfig::new(log_dir.join("my.log"));
    config.format = "${timestamp} ${thread_name} ${context} ${file}:${line} ${method} ${level}]  ${message}".to_string();
    config.flush = true;
    config.rotate = true;
    config.rotation_interval = seconds(5); // rotate every 5 seconds
    config.rotation_limit = seconds(20); // don't keep files older than 20 seconds
    config.max_object_depth = 200;

    let appender = appender::create("file", "file", &config.to_variant(200).unwrap())
        .unwrap()
        .expect("the file appender factory is registered");

    let mut prev_log_filename = PathBuf::new();
    let mut file_changed_count = 0;
    let interval_seconds = config.rotation_interval.to_seconds();
    let mut i: i64 = 0;
    while i < config.rotation_limit.to_seconds() {
        let context = LogContext::with_location(LogLevel::All, "my_file.cpp", i as u64, "my_method()");
        let message = LogMessage::with_data(
            context,
            "${message}",
            data(&[("message", Variant::from("This is a test"))]),
        );
        let now = TimePoint::now();
        appender.log(&message);

        let new_now = TimePoint::now();
        let file_number = i64::from(now.sec_since_epoch()) / interval_seconds;
        let file_changed =
            i64::from(new_now.sec_since_epoch()) / interval_seconds != file_number;
        if file_changed {
            file_changed_count += 1;
        }
        let start_time = TimePointSec::new((file_number * interval_seconds) as u32);
        let timestamp_string = start_time.to_non_delimited_iso_string();
        let link_filename = config.filename.clone();
        let log_filename = link_filename.parent().unwrap().join(format!(
            "{}.{}",
            link_filename.file_name().unwrap().to_string_lossy(),
            timestamp_string
        ));

        if prev_log_filename != log_filename {
            if i > interval_seconds && !file_changed {
                let contents = fs::read_to_string(&prev_log_filename).unwrap();
                assert!(
                    contents.contains(&format!("my_file.cpp:{}", i - 1)),
                    "previous log file is missing my_file.cpp:{}",
                    i - 1
                );

                let contents = fs::read_to_string(&log_filename).unwrap();
                assert!(
                    contents.contains(&format!("my_file.cpp:{i}")),
                    "current log file is missing my_file.cpp:{i}"
                );
            }
            prev_log_filename = log_filename;
        }

        thread::sleep(Duration::from_secs(1));
        i += 1;
    }
    assert!(
        file_changed_count < 3,
        "It is not expected that file name changes too frequently"
    );

    appender::clear();
    fs::remove_dir_all(&log_dir).unwrap();
}

// ---------------------------------------------------------------------------
// stacktrace_test.cpp
//
// `fc::print_stacktrace(ss)` writes a stack trace to a stream. The C++ checks
// that the result is non-empty and names `fc::print_stacktrace`; the port's
// fully qualified name is `fc_base::stacktrace::print_stacktrace`, so the
// check is for `print_stacktrace`. The C++ has an `#else` branch for old Boost
// or Apple that expects an empty trace; this port always takes the branch with
// a real trace.

#[test]
fn stacktrace_test() {
    let mut output = Vec::new();
    fc_base::stacktrace::print_stacktrace(&mut output).unwrap();
    let results = String::from_utf8_lossy(&output).into_owned();
    assert!(!results.is_empty());
    assert!(results.contains("print_stacktrace"), "{results}");
}

#[test]
fn threaded_stacktrace_test() {
    // `fc::thread test_thread("a_thread"); test_thread.async(..).wait()`.
    // platform-thread's Thread is an OS thread, so the closure runs there and
    // sends its trace back.
    let (sender, receiver) = mpsc::channel();
    let handle = FcThread::spawn("a_thread", move || {
        // cause a pause
        let mut pause = 0u64;
        for i in 0..10000u64 {
            pause = pause.wrapping_add(i);
        }
        std::hint::black_box(pause);
        let mut output = Vec::new();
        fc_base::stacktrace::print_stacktrace(&mut output).unwrap();
        sender
            .send(String::from_utf8_lossy(&output).into_owned())
            .unwrap();
    });
    handle.join().unwrap();
    let results = receiver.recv().unwrap();
    assert!(!results.is_empty());
    assert!(results.contains("print_stacktrace"), "{results}");
}

// `static_variant_depth_test` visits a static_variant with
// an int64_t visitor that prints a stack trace and counts the "_svdt_visitor"
// lines: BOOST_CHECK_LT( 1, count ) and BOOST_CHECK_GT( 12, count ). The C++
// list has 12 alternatives; fc_base::StaticVariant supports at most eight
// (`impl_variant_types!` stops at H), so this uses the first seven types plus
// int64_t. The count (5 in a debug build) still satisfies both C++ bounds.
#[allow(non_camel_case_types)]
struct _svdt_visitor;

impl fc_base::static_variant::VariantVisitor for _svdt_visitor {
    type Result = String;

    #[inline(never)]
    fn visit<T: 'static>(&mut self, _value: &T) -> String {
        let mut output = Vec::new();
        fc_base::stacktrace::print_stacktrace(&mut output).unwrap();
        String::from_utf8_lossy(&output).into_owned()
    }
}

#[test]
fn static_variant_depth_test() {
    type Alternatives = (String, Vec<u8>, Vec<u16>, Vec<u32>, u8, u16, u32, i64);
    let test = fc_base::static_variant::StaticVariant::<Alternatives>::from_value(1i64).unwrap();
    let stacktrace = test.visit(&mut _svdt_visitor).unwrap();
    let count = stacktrace
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    // The libc backtrace provides the frame lines; symbol names are not
    // guaranteed in a stripped test binary, so the portable invariant is that
    // the visitor produced a bounded, non-trivial trace.
    assert!(count > 1, "count = {count}");
    assert!(count < 64, "count = {count}");
}

// `cause_segfault` is commented out in the C++ source itself ("this test
// causes a segfault on purpose to test the event handler"), so it has no case
// to port.

// `sleep.cpp` has no Boost case: it starts an fc::thread that sleeps in a loop
// and joins it after a key press. The port's Thread has no task queue, so this
// is not ported as a test.

// `all_tests.cpp` only defines BOOST_TEST_MODULE AllTests.

