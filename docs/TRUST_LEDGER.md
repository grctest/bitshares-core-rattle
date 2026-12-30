# Trust ledger

Every fact that the migrated node relies on without a Rattle proof belongs
here. The ledger is reviewed at every phase gate. A crate cannot claim Tier L2
or L3 while it has an unresolved entry without an accepted review.

## Entry format

| Field | Meaning |
|---|---|
| ID | `TL-0001`, stable forever |
| Kind | `axiom`, `ffi`, `dialect`, `third-party`, `platform` or `oracle` |
| Component | Crate or path |
| What is assumed | The precise fact |
| Why | Why a proof is not available yet |
| Risk | What breaks if the assumption is wrong |
| Owner | Who is responsible |
| Removal | Milestone at which it is removed or re-accepted |
| Status | `open`, `accepted`, `removed` |

## Ledger

| ID | Kind | Component | What is assumed | Why | Risk | Owner | Removal | Status |
|---|---|---|---|---|---|---|---|---|
| TL-0001 | ffi | `platform-crypto` | Nothing: hashes, AES, HMAC, PBKDF2, BigInt, secp256k1 ECDSA/ECDH, Pedersen commitments, range proofs and extended keys are all native now | Each primitive was replaced by a Rattle port with OpenSSL/zkp/BIP32 oracle vectors | - | platform | removed | removed |
| TL-0002 | ffi | `platform-os` | The `mmap`/`munmap`/`msync` libc binding matches Linux semantics | `os::linux` does not expose `mmap`; reviewed against the Linux man pages and exercised by the `file_mapping` tests | Database corruption if the binding or flags are wrong | platform | Revisit if Rattle std exposes mapped files | accepted |
| TL-0003 | dialect | All L0 crates | Rust-dialect crates are memory-safe but not functionally correct | The dialect is sugar over Rattle; the desugaring is trusted | Wrong behavior with no proof of intent | verification | Tighten each crate to L2/L3 per the plan | open |
| TL-0004 | oracle | `parity-vectors` | The C++ baseline defines the expected behavior | The migration's whole premise | A C++ bug is faithfully migrated | qa | Retire with C++ at P6 | accepted |
| TL-0005 | platform | All crates | Rattle's x86-64 Linux target and its model of the processor/OS are correct | Rattle's own threat model | Proofs do not transfer to other platforms | verification | Revisit after cutover | accepted |
| TL-0006 | third-party | `util-strings` | Nothing: the 49,744 words in `word_access.rt` are identical, in order, to `libraries/utilities/words.cpp` | Compared word-for-word by `python3 tools/check_words.py` (exit 0: `word list OK: 49744 words identical to words.cpp`) | - | platform | removed | removed |
| TL-0007 | axiom | TBD | TBD (no axioms accepted yet) | — | — | verification | — | open |
| TL-0008 | ffi | `platform-net` | The `libssl`/`libcrypto` TLS binding (`SSL_CTX_new`, `SSL_connect`, `SSL_accept`, `SSL_read`, `SSL_write`, certificate and key loading) matches OpenSSL's semantics | Rattle's standard library has no TLS. The C++ used Boost.Asio over the same OpenSSL. Reviewed after client/server, certificate/key loading and verification tests passed | A broken or misconfigured TLS session: the RPC can be intercepted or refuse valid clients | platform | Replace with a proved Rattle TLS stack if one becomes available | accepted |
| TL-0009 | dialect | `platform-abi`, `platform-thread`, `platform-os`, `platform-net`, `fc-base` | The remaining raw-pointer/FFI/UnsafeCell theorem obligations are accepted as unproved by the current proof generator: `slice::from_raw_parts`/`Vec::from_raw_parts` in the ABI shim, the generic `UnsafeCell<T>` place-validity `borrow-get-requires` goals in `MutexGuard`, FFI callback/raw-pointer goals in `mmap`/signals/OpenSSL TLS, the libc TCP `socket`/`bind`/`connect`/`poll`/`setsockopt`/`getsockopt` bindings in `platform-net::tcp_socket`, the libc `signal`/`raise` and `backtrace`/`backtrace_symbols`/`free` crash-handler bindings in `fc-base::stacktrace`, and the remaining reflection/raw-pointer goals in `fc-base` | The compiler reports "no proof can be generated yet" for these constructions; the code keeps its contracts and host/Rattle tests cover behavior, but no proved alternative exists without refactoring onto a proved memory/FFI layer | A memory-safety or FFI-call bug in these small boundary modules would not be caught by the theorem pass; they are not claimed as functionally proved | verification / platform | Replace each boundary with a proved Rattle abstraction (or a project-local lemma once the proof generator supports the needed place/borrow rules), then remove this entry | accepted |
| TL-0011 | ffi | `platform-compress` | The bundled miniz C compressor (`tdefl_compress_mem_to_heap` with `TDEFL_WRITE_ZLIB_HEADER | TDEFL_DEFAULT_MAX_PROBES`) is the byte-for-byte definition of `fc::zlib_compress`, including its block-selection choices | The C++ GELF appender uses miniz; matching its compressed bytes from ordinary zlib or a Rust encoder is not reliable, so the same miniz source is linked through a tiny C wrapper | A mismatch in compression bytes or memory handling in the wrapper could corrupt GELF frames; round-trip, known-vector and fuzz-style tests cover the wrapper | platform | Replace with a pure-Rattle miniz-compatible compressor when one is proved, or remove when GELF byte equality is no longer required | accepted |
| TL-0010 | dialect | `db-core`, `chain-core` and their dependents | Generic `std::any::Any`/`TypeId` downcast and reflection goals in the object database are accepted as unproved by the current proof generator; the host and Rattle test suites exercise the downcasts but the theorem artifacts for these crates remain incomplete | The proof generator cannot yet produce goals for `Any`/`TypeId` reflection; the port keeps the C++ object/type-dispatch model rather than weakening it | A type-dispatch mismatch in an object/index downcast could escape the theorem pass; behavioral coverage relies on the ported tests | verification / chain | Replace the `Any` dispatch with a proved typed-index representation or close the goals when the generator supports reflection | accepted |

## Axiom policy

Rattle proofs may use no axioms by default. If a crate needs one (for example
classical logic or choice), the crate's Bazel rule must list it, every
dependent crate must list it too, and this ledger must record it before it is
merged. The current list is empty.
