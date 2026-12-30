//! Port of `libraries/fc/tests/bloom_test.cpp`.
//!
//! Boost suite `fc_crypto`, cases `bloom_test_1` and `bloom_test_2`.
//!
//! The C++ `bloom_filter`/`bloom_parameters` are
//! [`fc_base::bloom_filter`](fc_base::bloom_filter).

use fc_base::bloom_filter::{BloomFilter, BloomParameters};

fn setup_parameters() -> BloomParameters {
    let mut parameters = BloomParameters::default();

    // How many elements roughly do we expect to insert?
    parameters.projected_element_count = 100000;

    // Maximum tolerable false positive probability? (0,1)
    parameters.false_positive_probability = 0.0001; // 1 in 10000

    // Simple randomizer (optional)
    parameters.random_seed = 0xA5A5A5A5;

    assert!(parameters.is_valid(), "Error - Invalid set of bloom filter parameters!");

    parameters.compute_optimal_parameters();

    parameters
}

/// Stands in for the lines of `README.md`, which the C++ reads from the
/// working directory (a Rattle test has no defined one).
const SAMPLE: &str = "BitShares Core
=================

fc is the fast-compiling foundation library.

It has streams, variants, crypto and threads.
";

#[test]
fn bloom_test_1() {
    // Instantiate Bloom Filter
    let mut filter = BloomFilter::from_parameters(&setup_parameters());

    let mut count = 0u32;
    let mut inserted: Vec<&str> = Vec::new();
    for line in SAMPLE.lines() {
        if !filter.contains_str(line) {
            filter.insert_str(line);
            inserted.push(line);
            count += 1;
        }
    }
    // The C++ only writes the words to words.txt and has a FIXME saying that
    // it doesn't really test anything; this checks the filter's own contract.
    assert!(!inserted.is_empty());
    assert_eq!(count as usize, inserted.len());
    for line in &inserted {
        assert!(filter.contains_str(line), "{line}");
    }
}

#[test]
fn bloom_test_2() {
    // Instantiate Bloom Filter
    let mut filter = BloomFilter::from_parameters(&setup_parameters());

    let str_list: [&str; 3] = ["AbC", "iJk", "XYZ"];

    // Insert into Bloom Filter
    {
        // Insert some strings
        for s in &str_list {
            filter.insert_str(s);
        }

        // Insert some numbers
        for i in 0u64..100 {
            filter.insert(&i);
        }
    }

    // Query Bloom Filter
    {
        // Query the existence of strings
        for s in &str_list {
            assert!(filter.contains_str(s), "{s}");
        }

        // Query the existence of numbers
        for i in 0u64..100 {
            assert!(filter.contains(&i), "{i}");
        }

        let invalid_str_list: [&str; 3] = ["AbCX", "iJkX", "XYZX"];

        // Query the existence of invalid strings
        for s in &invalid_str_list {
            assert!(!filter.contains_str(s), "{s}");
        }

        // Query the existence of invalid numbers: the C++ goes from -1 down
        // to -99.
        for i in -99i64..=-1 {
            assert!(!filter.contains(&i), "{i}");
        }
    }
}
