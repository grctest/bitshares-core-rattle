//! Port of `libraries/fc/tests/compress/compress.cpp`.
//!
//! Boost suite `compress`, case `zlib_test`: every line, and then the whole
//! text, survives a zlib compress/decompress round trip.
//!
//! The C++ reads `README.md` from the working directory. A Rattle test has no
//! defined working directory, so this port compresses a fixed multi-line
//! sample instead; the assertions are unchanged.

use platform_compress::zlib::{compress, decompress};

/// Stands in for the lines of `README.md`.
const SAMPLE: &str = "BitShares Core
=================

fc is the fast-compiling foundation library.

It has streams, variants, crypto and threads.
";

#[test]
fn zlib_test() {
    let mut buffer = String::new();
    for line in SAMPLE.lines() {
        buffer.push_str(line);
        buffer.push('\n');

        let compressed = compress(line.as_bytes());
        let decompressed = decompress(&compressed).expect("a compressed line decompresses");
        assert_eq!(decompressed, line.as_bytes());
    }

    let compressed = compress(buffer.as_bytes());
    let decompressed = decompress(&compressed).expect("the compressed text decompresses");
    assert_eq!(decompressed, buffer.as_bytes());
}
