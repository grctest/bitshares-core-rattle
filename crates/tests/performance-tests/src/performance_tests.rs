//! Port of `tests/performance/performance_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( performance_tests,
//! database_fixture )` with two benchmark cases and no assertions at all:
//! each case only logs its throughput. Both are `#[ignore]`d; the signature
//! benchmark keeps a compiling port of its loop.

use platform_crypto::ecc::{PrivateKey, PublicKey};
use platform_crypto::sha256::Sha256;

/// `performance_tests/sigcheck_benchmark`: time 100,000 public-key
/// recoveries.
///
/// It has no assertion, only the log line
/// `Benchmark: verify ${sps} signatures/s`, so it is `#[ignore]`d as a
/// benchmark. Run it with `--ignored --nocapture` to see the rate.
#[test]
#[ignore = "benchmark: it only measures signature verification throughput; run with --ignored --nocapture"]
fn sigcheck_benchmark() {
    // fc::ecc::private_key nathan_key = fc::ecc::private_key::generate();
    // The port has no unseeded generate(); a fixed seed gives a valid key.
    let nathan_key = PrivateKey::generate_from_seed(&[1u8; 32], &[0u8; 32]).unwrap();
    // auto digest = fc::sha256::hash("hello");
    let digest = Sha256::digest(b"hello");
    // auto sig = nathan_key.sign_compact( digest );
    let sig = nathan_key.sign_compact(&digest, false);
    let start = std::time::Instant::now();
    // const uint64_t cycles = 100000;
    let cycles: u64 = 100_000;
    for _ in 0..cycles {
        // fc::ecc::public_key( sig, digest );
        let _ = PublicKey::from_compact_signature(&sig, &digest, true);
    }
    let elapsed = start.elapsed();
    // wlog( "Benchmark: verify ${sps} signatures/s",
    //       ("sps",(cycles*1000000)/elapsed.count()) );
    // elapsed.count() is microseconds in fc.
    let micros = elapsed.as_micros().max(1) as u64;
    println!("Benchmark: verify {} signatures/s", (cycles * 1_000_000) / micros);
}

/// `performance_tests/one_hundred_k_benchmark`: the 100k-transactions-per-
/// second benchmark: 200,000 account creates, 400,000 transfers, 200,000
/// asset creates and 200,000 issuances, each batch timed and logged.
///
/// Not ported: it is a benchmark that disables the undo database
/// (`db._undo_db.disable()`), applies 1,000,000 operations, and asserts
/// nothing. The ported `Database` has no switchable undo database, and the
/// C++ also indexes `result.operation_results[0]` into vectors sized for the
/// run.
#[test]
#[ignore = "benchmark: 200000 cycles of four operation batches (1M operations), it disables the undo database and only logs throughput"]
fn one_hundred_k_benchmark() {
    // The C++ phases, all inside `db._undo_db.disable()`:
    //
    //   1. 200,000 account_create_operations, applied one by one; logs
    //      "Create ${aps} accounts/s over ${total}ms".
    //   2. 200,000 transactions of two transfers each (400,000 ops); logs
    //      "${aps} transfers/s over ${total}ms".
    //   3. 200,000 asset_create_operations; logs
    //      "${aps} asset create/s over ${total}ms".
    //   4. 200,000 asset_issue_operations; logs
    //      "${aps} issuances/s over ${total}ms".
    //
    // Then it logs the average over all operations and re-enables the undo
    // database. There is no BOOST_CHECK anywhere.
}
