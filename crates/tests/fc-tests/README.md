# fc-tests

The `libraries/fc/tests` Boost.Test suites, ported as the conformance suite
for the platform crates. Every module is a `#[cfg(test)]` module declared in
`src/lib.rt`; the crate has no non-test code.

| Module | C++ sources |
|---|---|
| `variant_tests` | `variant_test.cpp` |
| `serialization_tests` | `serialization_test.cpp` |
| `reflection_tests` | `reflection_tests.cpp` |
| `io_tests` | `io/varint_tests.cpp`, `io/stream_tests.cpp` |
| `json_tests` | `io/json_tests.cpp` |
| `crypto_tests` | `crypto/sha_tests.cpp`, `crypto/base_n_tests.cpp`, `crypto/aes_test.cpp`, `crypto/bigint_test.cpp`, `crypto/rand_test.cpp`, `crypto/array_initialization_test.cpp`, `hmac_test.cpp`, `crypto/ecc_test.cpp`, `crypto/blind.cpp` |
| `time_tests` | `time_test.cpp` |
| `utf8_tests` | `utf8_test.cpp` |
| `safe_tests` | `safe_tests.cpp` |
| `bloom_tests` | `bloom_test.cpp` |
| `thread_tests` | `thread/thread_tests.cpp`, `thread/task_cancel.cpp`, `thread/parallel_tests.cpp` |
| `network_tests` | `network/ip_tests.cpp`, `network/tcp_tests.cpp`, `io/tcp_test.cpp`, `network/http/websocket_test.cpp`, `ws_test_server.cpp`, `ws_test_client.cpp` |
| `rpc_tests` | `rpc.cpp`, `api_tests.cpp` |
| `misc_tests` | `logging_tests.cpp`, `stacktrace_test.cpp`, `sleep.cpp`, `all_tests.cpp` |

Cases whose feature is not ported yet stay visible as `#[ignore = "reason"]`
tests or `// TODO(feature)` comments that list the original assertions; none
are dropped silently. `#[ignore]`d tests are not run, so the suite passes while
the gaps stay documented.

`platform-net`'s numeric IP convention is big-endian like Boost.Asio's
(`Address::new(100)` is `0.0.0.100`), so `ip_address_numeric_conversion_test`
and `ip_endpoint_numeric_conversion_test` run the C++ assertions as written.

Run the host filter or the real Rattle test runner:

```sh
cd bitshares-core-rattle-code
python3 tools/rust_check.py fc-tests
python3 tools/rattle_tests.py fc-tests
```
