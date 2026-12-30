# `util-strings` pilot

This is the first migration pilot. It ports
`libraries/utilities/string_escape.cpp` (73 lines of C++) to a Rattle crate and
establishes the conventions for every later crate.

## What is here

| File | C++ counterpart | Status |
|---|---|---|
| `src/lib.rt` | `string_escape.cpp` + `string_escape.hpp` | Ported at **L1** (plain Rattle, memory safety only) |
| `specs/Lib.antt` | none | Functional spec drafted for **L2** |
| `BUILD.bazel` | `CMakeLists.txt` | `rattle_library` target |

The rest of `libraries/utilities` (`words.cpp`, `key_conversion.cpp`,
`tempdir.cpp`, `elasticsearch.cpp`) is tracked in `migration/inventory.csv`
under `util-strings`, `util-misc` and `util-elasticsearch-client`.

## Why this tiny function first

The pilot is deliberately small. It exercises the whole pipeline end to end:

1. Read the C++ and identify its real behavior (byte-oriented, not
   Unicode-aware; it wraps the result in quotes and copies unknown bytes).
2. Choose the Rattle representation (`&[u8]` → `Vec<u8>`; C++ `std::string`
   is a byte string, so `&str` would be wrong).
3. Write the code in plain Rattle.
4. Write the AnTT specification that the contract will use.
5. Record the verification status honestly instead of claiming a proof.

## Verification status

- **L1:** expected to pass memory-safety checks once the toolchain is built.
- **L2:** not done. The contract `ensures { result.now ≡ specs.quoted
  input.now }` needs a loop invariant
  `now.out.now ≡ 34 ∷ escaped (take now.i now.input.now)` and two lemmas:
  - `escaped-append : escaped (xs ++ ys) ≡ escaped xs ++ escaped ys`
  - `take-all : take (length xs) xs ≡ xs`
- **Parity:** the C++ oracle corpus will feed the same byte strings to both
  implementations and compare the output byte for byte.

## Building

Requires the bootstrapped Rattle toolchain (see the repository README):

```sh
bazel build //crates/platform/util-strings:util_strings
```
