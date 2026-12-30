//! The test harness setup, port of `tests/tests/main.cpp`.
//!
//! The C++ file is `main.cpp`; the module is `test_setup` because `src/main.rs` is
//! the binary crate root to `rustc`, not a library module.
//!
//! `main.cpp` has no test case: it only includes
//! `../common/init_unit_test_suite.hpp`. That header is the Boost.Test entry
//! point, and Rust's built-in test harness takes its place:
//!
//! | C++ (`init_unit_test_suite.hpp`) | Here |
//! |---|---|
//! | `boost::unit_test::test_suite* init_unit_test_suite(int, char**)` | the generated `#[test]` harness, which discovers every test of the crate |
//! | `std::srand(seed)` with a clock seed | no shared RNG state: a test that needs randomness builds a deterministic [`crate::helpers::TestRng`] |
//! | `GRAPHENE_TESTING_GENESIS_TIMESTAMP`, overridable from the environment | [`parity_vectors::options::testing_genesis_timestamp`] |
//! | `GRAPHENE_TESTING_ES_URL`, overridable from the environment | [`parity_vectors::options::testing_es_url`] |
//! | the `fc::exception` translator (`translate_fc_exception`) | a Rust panic prints its payload: [`parity_vectors::database_fixture`] and the assertion macros of [`parity_vectors::assertion`] report the error text in the panic message |
//! | `BOOST_FIXTURE_TEST_SUITE(name, database_fixture)` | [`parity_vectors::database_fixture::DatabaseFixture`], built per test by [`fixture_for`] |
//!
//! There is no `main` function to port: `rustc --test` generates it.

use parity_vectors::database_fixture::DatabaseFixture;
use parity_vectors::options;

/// The two environment-derived values that `init_unit_test_suite` prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestEnvironment {
    /// `GRAPHENE_TESTING_GENESIS_TIMESTAMP`.
    pub genesis_timestamp: u32,
    /// `GRAPHENE_TESTING_ES_URL`.
    pub es_url: String,
}

/// Read the test environment, as `init_unit_test_suite` reads and prints the
/// two globals.
///
/// Unlike the C++ there are no globals to seed: the timestamp is re-read
/// whenever a fixture is built, and each test owns the values it uses.
pub fn init_test_environment() -> TestEnvironment {
    TestEnvironment {
        genesis_timestamp: options::testing_genesis_timestamp(),
        es_url: options::testing_es_url(),
    }
}

/// The fixture of one test case, as `BOOST_FIXTURE_TEST_SUITE` constructs a
/// `database_fixture` for each case.
///
/// `test_name` and `suite_name` are the Boost names, which
/// [`parity_vectors::database_fixture::FixtureOptions`] uses to reproduce
/// `init_options`' per-test settings.
pub fn fixture_for(test_name: &str, suite_name: &str) -> DatabaseFixture {
    DatabaseFixture::for_test(test_name, suite_name)
}
