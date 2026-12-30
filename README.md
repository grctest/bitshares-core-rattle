# BitShares Core → Rattle

This workspace holds the Rattle migration of [BitShares Core](../README.md).
The C++ tree at the repository root stays authoritative until cutover; the
migrated code lives here.

**Status: migration in progress.** All 48 crates are ported and compile with
the workspace `build/rattle`; `witness_node` and `cli_wallet` have real binary
entries and a runnable node driver. Functional proof closure and the remaining
limits are tracked honestly in [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md).
See [`docs/PROGRESS.md`](docs/PROGRESS.md) for the generated counts.

## Start here

| Document | What it is |
|---|---|
| [`docs/MIGRATION_PLAN.md`](docs/MIGRATION_PLAN.md) | The migration strategy, phases, gates, risks and decisions |
| [`docs/INVENTORY.md`](docs/INVENTORY.md) | Generated inventory of all 597 C++ units |
| [`docs/CRATE_MAP.md`](docs/CRATE_MAP.md) | Generated map of the 52 target Rattle crates |
| [`docs/PROGRESS.md`](docs/PROGRESS.md) | Generated progress dashboard |
| [`docs/ABI.md`](docs/ABI.md) | The C ABI between Rattle and the remaining C++ node |
| [`docs/TRUST_LEDGER.md`](docs/TRUST_LEDGER.md) | Every axiom, FFI shim and unverified assumption |
| [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md) | The gaps that remain, and the ones already closed |
| [`migration/status.md`](migration/status.md) | Phase and crate status |
| [`migration/inventory.csv`](migration/inventory.csv) | One row per C++ file, with its crate, phase and tier |

## Layout

```
crates/        Rattle crates, grouped by layer (see docs/CRATE_MAP.md)
docs/          Plan, generated inventory, trust ledger
migration/     Crate map, inventory CSV, status
tools/         Reproducible inventory and doc generators
```

## Ground rules

1. The C++ implementation is the specification until the parity harness says
   otherwise.
2. A ported crate is not "done" until it passes the C++ oracle byte for byte.
3. FFI is debt: every shim has an owner, a removal milestone and an entry in
   the trust ledger.
4. Contracts are never weakened to make a proof pass.
5. Bulk code lands in the Rust dialect first; proofs follow per the tier in
   `migration/crate_map.json`.

## Regenerating the generated docs

Requires only `python3`:

```sh
python3 tools/inventory.py        # docs/INVENTORY.md + migration/inventory.csv
python3 tools/render_crate_map.py  # docs/CRATE_MAP.md
python3 tools/progress.py         # docs/PROGRESS.md
python3 tools/gen_exceptions.py   # chain-types/src/exceptions.rs
python3 tools/check_words.py      # mnemonic list vs libraries/utilities/words.cpp
```

## Building

The Rattle toolchain is the one in [`../_rattle/rattle`](../_rattle/rattle).
It must be bootstrapped first (4–6 hours on 12 cores, 32 GiB RAM):

```sh
cd ../_rattle/rattle && ./bootstrap.sh
```

Then, from this folder:

```sh
python3 tools/rattle_build.py                 # std interfaces/objects + all 48 crates + linked image
python3 tools/rattle_tests.py fc-base fc-io   # compile and run tests with real Rattle
python3 tools/rust_check.py node-witness      # fast host-Rust test filter
bazel build //...                             # once Bazel is available
```

`tools/rattle_build.py` checks the pinned compiler hash, builds any missing or
stale Rattle standard-library `.rti/.rtc/.rtb/.rtg/.rts` artifacts
automatically and then compiles the workspace with `build/rattle`. Bazel 9.3.1
is pinned in `.bazelversion`; the `rattle` module is wired in by
`local_path_override` in `MODULE.bazel`, so no network fetch of the toolchain
is needed.

## Platform policy

Rattle currently targets x86-64 Linux only. The migrated node is Linux-first;
Windows/macOS/OpenBSD support is revisited after cutover (see decision D9 in
the plan).
