# `util-misc`

Small utilities from `libraries/utilities`, checked against the C++ behavior;
the crate keeps the Rust-dialect safety defaults unless a module adds a
contract.

## Ported

| Module | C++ origin | Notes |
|---|---|---|
| `tempdir.rs` | `tempdir.cpp`, `tempdir.hpp` | `temp_directory_path`; plus the `fc::temp_directory` lifecycle (`TempDir`, `create_unique_directory`) because `platform-os` has not migrated `fc/filesystem.cpp` |
| `padding_ostream.rs` | `padding_ostream.hpp` | Pads on flush to a multiple of the block size; wraps any `std::io::Write` instead of `fc::buffered_ostream` |
| `git_revision.rs` | `git_revision.hpp` | Placeholder constants; CMake generates the real values at build time |
| `key_conversion.rs` | `key_conversion.cpp`, `key_conversion.hpp` | WIF encode/decode over the 32-byte secret; `fc::ecc` key types leave the byte secret to `platform-crypto` |
| `program_options.rs` | `boost_program_options.hpp` | `get_program_option` plus a std-only parser for the option semantics the programs use |
| `wif_primitives.rs` | none | `WifPrimitives` trait and a local base58/SHA-256 stand-in |

## Cross-crate wiring

`key_conversion` needs base58 from `fc-crypto` and SHA-256 from
`platform-crypto`. Both are declared in `BUILD.bazel`:

```
//crates/platform/fc-crypto:fc_crypto
//crates/platform/platform-crypto:platform_crypto
```

`WorkspacePrimitives` implements `WifPrimitives` using `fc_crypto::base58` and
`platform_crypto::sha256::Sha256`; the trait remains for tests and alternate
providers. See `src/wif_primitives.rs`.

## Deferred

- Real git revision values: no build-time generator exists in the Rattle
  workspace yet.
- Boost features not reproduced by the option parser (abbreviations,
  `multitoken`, `composing`, `required`, exact help layout) are listed in
  `src/program_options.rs`.

## Checking

```sh
python3 tools/rust_check.py util-misc
python3 tools/rattle_build.py util_misc
```
