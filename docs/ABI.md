# C ABI between Rattle and the remaining C++ node

Status: source-level ABI types are implemented in `platform-abi`; the
remaining operational FFI is the libc file-mapping/signal surface in
`platform-os`, the SIGSEGV crash-handler binding in `fc-base`, and OpenSSL TLS
in `platform-net`. Applies from P1 until the last C++ shim is removed.

## Why a C ABI

During the migration the node is a hybrid: ported Rattle crates are linked
into the C++ build (or the C++ code into a Rattle test binary) so that each
component can be replaced independently. Rattle's FFI takes a C function's
contract as an axiom and no theorem covers the resulting executable, so the
boundary must be as small, explicit and auditable as possible. Every shim is
an entry in [`TRUST_LEDGER.md`](TRUST_LEDGER.md).

## Rules

1. **C ABI only.** `extern "C"`, no name mangling, no C++ classes, no
   references, no templates, no exceptions across the boundary.
2. **POD or borrowed slices.** Arguments are integers, `#[repr(C)]` structs of
   integers, or `(pointer, length)` slices. No `std::string`, `std::vector` or
   `fc::variant` crosses.
3. **One error enum.** Functions return an `i32` error code (`0` is success)
   and write results through out-parameters. The enum is shared and versioned.
4. **Explicit ownership.** A pointer is either borrowed for the call or
   returned with a matching `free` function. The allocator pair is part of the
   ABI, never mixed.
5. **No panics across the boundary.** Rattle panics abort the process; C++
   exceptions must be caught in the shim and turned into error codes.
6. **No callbacks unless listed.** Function pointers are allowed only when the
   shim documents their lifetime and thread.
7. **Versioned structs.** Every struct starts with `size: u32` and
   `version: u32`; a new field means a new version, and the receiver rejects
   sizes it does not know.
8. **Threading is documented.** Each shim says whether it is reentrant, which
   thread it may run on, and which locks it may take.
9. **Least surface.** A shim exists only for a capability the migration has
   not ported yet. Its removal milestone is recorded.

## Base types

```c
// platform-abi
typedef struct {
    const unsigned char* ptr;  // may be null only if len == 0
    size_t len;
} bs_slice;

typedef struct {
    unsigned char* ptr;        // owned by the caller after return
    size_t len;
    size_t cap;
} bs_buffer;

typedef enum {
    BS_OK = 0,
    BS_INVALID_ARGUMENT = 1,
    BS_OUT_OF_MEMORY = 2,
    BS_IO = 3,
    BS_NOT_FOUND = 4,
    BS_INVALID_STATE = 5,
    BS_UNSUPPORTED = 6,
    BS_PANIC = 7,
    BS_CANCELLED = 8,
} bs_status;
```

`bs_slice` borrows memory for the duration of the call. `bs_buffer` is
returned by value and released with `bs_buffer_free`.

## Example

The C++ side keeps the file mapping until Rattle's OS layer has `mmap`:

```c++
extern "C" bs_status bitshares_file_mapping_open(
    const char* path, size_t path_len,
    int writable,
    void** handle,
    const unsigned char** data,
    size_t* size) noexcept
{
    try {
        auto mapping = std::make_unique<...>(...);
        *handle = mapping.release();
        *data = ...;
        *size = ...;
        return BS_OK;
    } catch (const std::exception&) {
        return BS_IO;
    }
}
```

The Rattle side wraps it in `platform-os` with a contract that records the
assumption, and the ledger entry names the shim.

## Versioning and testing

- A shim has a C++ unit test and a Rattle test that call it through the ABI.
- The ABI header is the single source of truth; both sides include it.
- Changing a struct layout requires a version bump and a migration note.
- At each phase gate we count the shims. The count may only go down after P4
  unless a review accepts a new one.

## Current FFI / shim inventory

`platform-abi/src/abi.rs` implements the `Slice`, `Buffer`, `Status` and
`Header` value types above. The crypto primitives are native now (TL-0001
removed), so no secp256k1/OpenSSL hash or cipher shim remains. The remaining
external calls are under trust-ledger entries:

| Capability | Where | Ledger | Removal milestone |
|---|---|---|---|
| file mapping (`mmap`/`munmap`/`msync`), libc signals, errno | `platform-os` | TL-0002 (accepted) | when Rattle std exposes proved text/file mapping and signals |
| bundled miniz `tdefl_compress_mem_to_heap` + `free` | `platform-compress::deflate` | TL-0011 (accepted) | replace with a pure-Rattle miniz-compatible encoder if exact GELF byte parity must stay proved |
| Linux TCP `socket`/`bind`/`connect`/`poll`/`setsockopt`/`getsockopt`/`__errno_location` | `platform-net::tcp_socket` | TL-0009 (accepted) | replace with a proved socket layer that exposes local bind, SO_REUSEADDR and keepalive |
| crash-handler `signal`/`raise` and `backtrace`/`backtrace_symbols`/`free` | `fc-base::stacktrace` | TL-0009 (accepted) | replace with a proved signal/backtrace API or safe Rust hooks |
| OpenSSL TLS (`libssl`/`libcrypto`) for `wss://`/HTTPS | `platform-net::tls` | TL-0008 (accepted) | replace with a proved TLS stack if one becomes available |

A callable C ABI between a remaining C++ node and a Rattle library is not
used by the current standalone `witness_node`; the ABI types remain for the
shadow-run/cutover integration.
