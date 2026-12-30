# BitShares Core → Rattle migration plan

Status: **draft for review**
Owner: migration lead (TBD)
Last updated: 2026-12-20
Companion documents: [`INVENTORY.md`](INVENTORY.md), [`CRATE_MAP.md`](CRATE_MAP.md), [`TRUST_LEDGER.md`](TRUST_LEDGER.md)

---

## 1. Executive summary

BitShares Core is a 246,946-line C++14 codebase (597 translation units,
including the vendored `bitshares-fc` submodule) implementing a
Graphene-derived blockchain node and wallet. Rattle is a Rust-like, dependently-typed language from Anthropic with
memory safety by default and contracts written in AnTT. Rattle currently
targets only x86-64 Linux, has no package manager, and is built as a Bazel
monorepo.

This plan migrates BitShares Core to Rattle in six phases while keeping the
C++ node runnable and authoritative the whole time:

1. **P0 – Baseline and enablement.** Freeze the C++ behavior, build the Rattle
   toolchain, stand up the Bazel workspace, and build the differential harness.
2. **P1 – Platform foundation.** Replace `bitshares-fc` and the Boost/OpenSSL
   surfaces it wraps with Rattle `platform-*` and `fc-*` crates.
3. **P2 – Protocol and object database.** Port the wire types, operations,
   fee schedule, and the object/undo database.
4. **P3 – Chain state machine.** Port objects, the database, all evaluators, the
   market engine, genesis, and hardfork logic.
5. **P4 – Networking, application, plugins.** Port the P2P node, the API
   application, and all plugins.
6. **P5 – Wallet and programs.** Port the wallet, `cli_wallet`, `witness_node`
   and the tools.
7. **P6 – Parity, cutover, decommission.** Port the 585 unit tests, shadow-run
   both nodes, then remove C++.

The migration is **bottom-up along the existing dependency DAG** and
**behavior-first**: every ported component is validated against the C++ oracle
byte for byte before it is trusted. Bulk code lands in Rattle's **Rust dialect**
(memory-safe, no contracts), and functional contracts are added where they pay
for themselves, with full functional correctness reserved for
consensus-critical code (serialization, asset/price arithmetic, the market
engine, authority checks, fee calculation, undo semantics).

The long pole is not the language port. It is the **platform foundation**: fc's
crypto, networking, threading, JSON and file-mapping facilities have no direct
Rattle equivalents, and Rattle's standard library has no cryptographic
primitives at all. Those gaps are handled by a dedicated workstream with a
strict "FFI is debt" policy recorded in [`TRUST_LEDGER.md`](TRUST_LEDGER.md).

---

## 2. What we are migrating (evidence)

All numbers come from `tools/inventory.py` over this checkout and are stored in
`migration/inventory.csv`.

| Module | Files | Lines |
|---|---:|---:|
| `libraries/chain` | 117 | 26,069 |
| `libraries/protocol` | 92 | 12,802 |
| `libraries/app` | 15 | 10,080 |
| `libraries/wallet` | 20 | 8,915 |
| `libraries/net` | 16 | 8,730 |
| `libraries/plugins` | 31 | 6,244 |
| `libraries/db` | 9 | 1,762 |
| `libraries/utilities` | 13 | 50,877 |
| `libraries/egenesis` | 2 | 99 |
| `programs` | 9 | 2,105 |
| `tests` | 66 | 79,917 |
| `libraries/fc` | 206 | 34,428 |
| **Total** | **597** | **246,946** |

Notes that shape the plan:

- `libraries/utilities/words.cpp` is 49,783 lines of generated mnemonic data.
  It is migrated as generated data, not reviewed code.
- `tests/tests` contains 585 `BOOST_AUTO_TEST_CASE`s across 49 files and
  71,975 lines. It is the de facto behavioral specification and is ported in
  lockstep with the code it exercises.
- `libraries/fc` is the `bitshares-fc` submodule. It was vendored at P0 and now
  contributes 206 files and 34,428 lines. 166 files include 362 `fc/` headers,
  so fc is the single largest external dependency and the first thing the
  platform workstream ports.
- 114 files include Boost (203 includes), concentrated in `multi_index`,
  `test`, `range`, `filesystem`, `program_options`, `container` and
  `multiprecision`.
- 48 files include OpenSSL/secp256k1/crypto headers (69 includes), almost all
  through fc.

### Rattle constraints that directly affect the migration

From `_rattle/rattle/docs/GUIDE.md` and the repository docs:

| Constraint | Consequence |
|---|---|
| Only x86-64 Linux is supported | Windows/macOS/OpenBSD builds are out of scope until P6. The node becomes Linux-first. |
| No package manager; Bazel monorepo | All third-party code must be vendored as Bazel modules. The target workspace uses `local_path_override` for the Rattle toolchain. |
| No `static mut`, `union`, `repr(packed)`, `repr(C)` enums, `asm!`, `core::arch`, `include_bytes!` | Embedded genesis, packed wire types, custom authorities and low-level crypto need redesigns or FFI. |
| No procedural macros or build scripts | fc's `FC_REFLECT`-style reflection becomes handwritten derives or `macro_rules!` macros. |
| FFI contracts are axioms; no theorem covers the executable | Every C/C++ shim is explicit trust debt, tracked in the trust ledger. |
| No crypto in `std` | SHA-1/224/256/512, RIPEMD-160, secp256k1, AES, base58/base64 must be ported or bridged. |
| `os::linux` lacks `mmap` | The object database's file mapping needs a new OS binding or FFI. |
| Panics abort; no unwinding | C++ exception-based error paths become `Result`-based control flow. |

---

## 3. Goals and non-goals

### Goals

- Preserve consensus behavior exactly: same serialization, same arithmetic,
  same validation order, same state transitions, same database digests.
- Deliver a Rattle node that can validate and produce blocks on testnet, then
  mainnet, with the same wire protocol and the same JSON-RPC surface.
- Prove memory safety of 100% of ported code and functional correctness of the
  consensus-critical core (Tier L3 in §5).
- Keep the C++ node as the oracle and fallback until cutover.
- Migrate the test suite so parity is continuously checked, not asserted once.

### Non-goals (for this plan)

- Adding new BitShares features or changing consensus rules.
- Porting Windows/macOS/OpenBSD support before cutover.
- Rewriting the wallet UI (there is no UI here; only `cli_wallet`).
- Achieving L3 proofs for plugins, tooling, or the wallet in the first cutover.
- Optimizing performance before parity; performance gates start at P3.

---

## 4. Principles

1. **Behavior first, proofs second.** A port that is proved but differs from
   C++ is a regression. Every crate passes the oracle before proof work grows.
2. **Bottom-up along the dependency DAG.** A crate is ported only when all of
   its dependencies are ported and parity-tested.
3. **The C++ tree is the specification.** When documentation and C++ disagree,
   C++ wins; when C++ and the tests disagree, the tests are investigated.
4. **One crate per logical unit, one owner per crate.** The inventory is the
   source of truth for what is in scope.
5. **Two-dialect ladder.** Bulk migration uses the Rust dialect; plain Rattle
   and contracts are adopted crate by crate as the verification tier demands.
6. **FFI is debt, not architecture.** Every shim has an owner, a removal
   milestone, and an entry in the trust ledger. No consensus-critical logic
   lives on the C++ side of the boundary at cutover.
7. **Test-first parity.** Each ported crate brings the corresponding C++ tests
   (or new golden vectors) with it.
8. **Small, reviewable, replayable units.** Every crate port is a PR that can
   be replayed against the oracle.

---

## 5. The migration ladder and verification tiers

Rattle supports a Rust dialect (`#![dialect(Rust)]` or `.rs` files) that is
sugar for ordinary Rattle and gets the same memory-safety verdicts. That makes
an incremental ladder possible:

| Rung | What it means | When used |
|---|---|---|
| **L0** | Rust-dialect port of the C++ logic, behaviorally equivalent, memory-safe, no functional contracts | Bulk code: plugins, tools, wallet, networking |
| **L1** | Plain Rattle, auto-proved memory safety | Default for all non-critical crates |
| **L2** | Plain Rattle with contracts on public APIs and key invariants | Protocol, app APIs, db, chain objects |
| **L3** | Full functional correctness for consensus-critical internals | Serialization, asset/price math, market engine, authority, fee schedule, undo |

A crate can be L0 at first and be tightened later. The tier is recorded per
crate in `migration/crate_map.json` and must not be silently lowered.

### Tier assignment

| Tier | Crates |
|---|---|
| L3 | `platform-crypto`, `fc-crypto`, `protocol-core`, `protocol-asset`, `protocol-chain-params`, `db-core`, `chain-objects`, `chain-database`, `chain-evaluators`, `chain-market` |
| L2 | `platform-os`, `platform-net`, `platform-thread`, `fc-base`, `fc-io`, `util-strings`, `util-misc`, `protocol-auth`, `protocol-ops`, `protocol-custom-auths`, `chain-types`, `chain-genesis`, `app-api`, `app-database-api`, `wallet-api`, `parity-vectors`, all `*-tests` |
| L1 | Plugins, net crates, app-core, programs, tools, `util-elasticsearch-client` |

### Proof policy

- No crate may use an axiom without listing it in the trust ledger and its
  Bazel rule.
- A contract may not be weakened to make a proof pass. If a goal is open, the
  crate is marked not-done and the goal is listed in `migration/status.md`.
- L3 crates must have a written specification in `specs/` for every public
  behavior, and their proofs must be rechecked by AnTT alone in CI.
- Rust-dialect crates (L0) are explicitly *not* claimed to be functionally
  correct; only memory-safe.

---

## 6. Target architecture

### 6.1 Workspace layout

```
bitshares-core-rattle-code/
├── MODULE.bazel              # Bazel module, local_path_override -> ../_rattle/rattle
├── .bazelrc / .bazelversion
├── crates/
│   ├── platform/             # OS, crypto, net, thread, ABI shims
│   ├── fc/                   # fc-compatible base, io, crypto
│   ├── protocol/             # wire types, ops, asset, authority, params
│   ├── db/                   # object database, indices, undo
│   ├── chain/                # objects, database, evaluators, market, genesis
│   ├── net/                  # P2P
│   ├── app/                  # application, APIs
│   ├── plugins/              # one crate per plugin
│   ├── wallet/               # wallet API and CLI
│   ├── programs/             # witness_node, tools
│   └── tests/                # parity harness and ported test suites
├── migration/
│   ├── crate_map.json        # source of truth for crate assignments
│   ├── inventory.csv         # generated, one row per C++ unit
│   └── status.md             # per-crate phase, tier, owner, parity status
├── docs/
│   ├── MIGRATION_PLAN.md     # this file
│   ├── INVENTORY.md          # generated summary
│   ├── CRATE_MAP.md          # generated crate listing
│   └── TRUST_LEDGER.md       # every axiom, FFI shim and unverified assumption
└── tools/
    ├── inventory.py          # regenerates the inventory
    └── render_crate_map.py   # regenerates the crate map doc
```

### 6.2 Crate layers and dependency rules

Dependencies point downward only:

```
programs (witness_node, cli_wallet, tools)
   │
wallet ── app ── plugins ── net
   │        │        │       │
   └────────┴── chain ───────┘
                 │
                db
                 │
             protocol
                 │
        fc-* ── platform-*
                 │
             Rattle std
```

Rules enforced in CI:

- A crate may depend only on the same layer or a lower one.
- `chain-*` may not depend on `app`, `plugins`, `net` or `programs`.
- `protocol` may not depend on `db` or `chain`.
- `platform-*` may not depend on any BitShares crate.
- Only `platform-abi` may declare `extern "C"` BitShares-side symbols.

### 6.3 Platform strategy: replacing fc and Boost

fc is the C++ equivalent of `std` for Graphene. It is not a small library, and
it is not present in this checkout. The platform workstream ports it in place:

| fc surface | Target | Notes |
|---|---|---|
| `fc/exception`, `fc/log`, `fc/variant`, `fc/reflect`, `fc/optional`, `fc/container` | `fc-base` | Variant + reflection are the hardest part without proc macros. |
| `fc/io/raw`, `fc/io/json`, `fc/io/datastream`, `fc/io/fstream` | `fc-io` | Manual serialization derives; JSON is compatibility-critical for the API. |
| `fc/crypto/*` | `platform-crypto` + `fc-crypto` | FFI to OpenSSL/secp256k1 first; proved Rattle implementations later. |
| `fc/network/*` | `platform-net` | TCP/HTTP/websocket over Rattle `std::net`/`os::linux`. |
| `fc/thread/*` | `platform-thread` | Rattle threads + async; no fibers. |
| `fc/interprocess/*` | `platform-os` | `mmap` binding required; `os::linux` does not expose it. |
| `fc/filesystem*` | `platform-os` | Rattle `std::fs` covers most of it. |

Boost is handled as follows:

| Boost use | Replacement |
|---|---|
| `multi_index` (55 includes) | Rattle `BTreeMap`/`HashMap` + explicit index structs in `db-core` |
| `test` (53 includes) | Rattle `#[test]` runner + the parity harness |
| `range`, `algorithm`, `container`, `iterator` | Rattle `core::iter` / `std` slices |
| `filesystem` | Rattle `std::fs` |
| `program_options` | A small argument parser in `util-misc` / program crates |
| `multiprecision` | `u128` where possible; port a bignum for `protocol-custom-auths` |
| `endian`, `tuple`, `rational`, `signals2`, `scope_exit`, `property_tree` | Small in-house ports under `fc-base`/`platform-*` |

### 6.4 Interop during the transition

The hybrid build links the ported Rattle code into the C++ node as a static
library with a C ABI:

- **Rattle → C++:** Rattle calls C functions declared in `platform-abi`.
  C++ exposes thin `extern "C"` shims; no exceptions may cross the boundary.
- **C++ → Rattle:** C++ calls exported Rattle functions for ported subsystems.
- **Boundary rules:** POD structs, borrowed slices (pointer + length), and an
  error code enum only. All allocation crossing the boundary uses an explicit
  allocator pair.
- **No C++ object lifetime may cross the boundary.** The shim copies or
  borrows for the duration of the call.

Every shim is listed in [`TRUST_LEDGER.md`](TRUST_LEDGER.md) with an owner and
a removal milestone. The number of shims is a tracked metric that must not
increase after P4 without a plan review.

---

## 7. Phase plan

Effort is in engineer-months (EM), assuming a team of 6–8 engineers. It is a
planning estimate, not a commitment.

### P0 – Baseline and enablement (2–3 EM)

**Objective:** make the migration measurable before any port.

Tasks:

1. Pin and vendor the C++ baseline; produce a reproducible release build.
2. Vendor the `docs` and `libraries/fc` submodules (fc is the first platform
   inventory input).
3. Run the full C++ test suite and record the baseline (585 unit tests plus
   app/cli/es/performance).
4. Build the Rattle toolchain from `_rattle/rattle/bootstrap.sh` (4–6 hours on
   12 cores, 32 GiB RAM) and cache the resulting `build/rattle` in CI.
5. Stand up this Bazel workspace with `local_path_override` to
   `../_rattle/rattle`; build a hello-world Rattle binary.
6. Implement the differential harness skeleton (`parity-vectors`): a corpus
   format, a C++ oracle runner, a Rattle runner, and a diff report.
7. Capture the first golden corpora:
   - every operation's binary serialization and JSON form,
   - transaction signing and authority checks,
   - fee calculation vectors,
   - a chain snapshot plus the next N blocks,
   - JSON-RPC responses for the read API.
8. Set up CI: C++ oracle build, Rattle build, parity jobs, proof recheck.
9. Use the host Rust toolchain as a first filter for Rust-dialect modules
   (`tools/rust_check.py`): it catches Rust-level mistakes in minutes, but it
   is not a Rattle verdict and never replaces a Rattle build.

**Exit gate G0:** C++ baseline is green; the Rattle hello-world builds; the
oracle and corpus exist; CI runs both.

### P1 – Platform foundation (10–14 EM)

**Objective:** replace fc and the Boost surfaces it wraps.

Order of work (each item is a crate from `crate_map.json`):

1. `platform-abi` – the C ABI types and error codes.
2. `platform-os` – `mmap`, file mapping, signals, time, temp dirs.
3. `platform-crypto` – OpenSSL/libsecp256k1 bridge with test vectors from the
   C++ implementation; then native SHA-256, SHA-512, RIPEMD-160, secp256k1.
4. `fc-crypto` – base58check, base64, hex, digest wrappers.
5. `fc-base` – variant, static_variant, reflection traits, exception, log.
6. `fc-io` – raw serialization, JSON, datastream, varint.
7. `platform-thread` – threads, mutexes, futures, signals.
8. `platform-net` – TCP, resolution, HTTP and websocket transports.
9. `util-strings`, `util-misc` – the small graphene utilities.

**Exit gate G1:**
- Crypto test vectors match OpenSSL for 100% of the corpus, including edge
  cases (empty input, block boundaries, invalid points).
- Base58/JSON round-trips match C++.
- File mapping and socket smoke tests pass on x86-64 Linux.
- Every FFI shim is in the trust ledger.
- The fc surface used by the 166 dependent files is 100% covered by a Rattle
  crate or a documented shim.

### P2 – Protocol and object database (12–16 EM)

**Objective:** port the wire format and the database under it.

Order:

1. `protocol-core` – ids, base, transactions, blocks, operations union.
2. `protocol-auth` – authority, account, address, confidential.
3. `protocol-asset` – asset, price, fee schedule.
4. `protocol-ops` – all operation payloads.
5. `protocol-chain-params`.
6. `protocol-custom-auths` – needs the bignum port.
7. `db-core` – object database, generic index, undo database.

Verification focus:

- **Serialization parity:** for every operation and every chain object, the
  Rattle bytes equal the C++ bytes for valid and malformed inputs. This is the
  highest-value L3 proof target.
- **Database semantics:** undo/redo on a replay corpus must yield identical
  object state; index ordering must match `multi_index` ordering exactly.

**Exit gate G2:**
- All operation types serialize/deserialize identically to C++.
- JSON forms match for the API corpus.
- Undo/redo replay of N blocks produces identical object digests.
- `db-core` passes the ported database tests.

### P3 – Chain state machine (14–20 EM)

**Objective:** port the consensus engine.

Order:

1. `chain-types` and `chain-objects`.
2. `chain-database` – block application, undo, maintenance, witness schedule.
3. `chain-evaluators` – one evaluator at a time, each with its C++ tests.
4. `chain-market` – order book, margin calls, settlement, buyback.
5. `chain-genesis` – genesis state + generated embedded blobs.
6. Hardfork logic (76 `.hf` files) folded into the database crate.

Verification focus:

- **Block replay parity:** start from a C++ snapshot at height H, replay
  H..H+N in both implementations, compare the state digest after every block.
- **Market engine:** differential tests over randomized order books, including
  rounding, margin calls, black swan events and settlement.
- **Evaluator ordering:** validation order and error codes must match, not just
  the accept/reject decision.

**Exit gate G3:**
- 100,000 mainnet blocks replay with an identical state digest (or the agreed
  subset if history is unavailable).
- All chain unit tests pass in Rattle.
- Market engine differential fuzzing finds no divergence for 7 consecutive
  days.
- No L3 crate has an open proof goal.

### P4 – Networking, application, plugins (10–14 EM)

**Objective:** make the Rattle node a node.

Order:

1. `net-core`, `net-peer`, `net-node`.
2. `app-core`, `app-api`, `app-database-api`.
3. Plugins in dependency order: witness, account history, market history,
   grouped orders, delayed node, snapshot, api-helper-indexes, debug witness,
   custom operations, ES objects, elasticsearch.

**Exit gate G4:**
- Two Rattle nodes sync with each other and with a C++ node.
- API responses match the C++ node for the full read corpus.
- `witness_node` produces valid blocks on a private testnet and those blocks
  are accepted by a C++ node (and vice versa).
- Plugins pass their ported tests.

### P5 – Wallet and programs (6–9 EM)

**Objective:** finish the user-facing surface.

Order: `wallet-api`, `wallet-cli`, `node-witness`, `tool-genesis`,
`tool-js-operation-serializer`, `tool-size-checker`, `tool-network-mapper`,
`tool-build-helpers` (may be retired).

**Exit gate G5:**
- The wallet signs byte-identical transactions to C++ for the corpus.
- Wallet files are interoperable in both directions.
- The CLI test suite passes.
- All shipped binaries are Rattle-built.

### P6 – Parity, cutover, decommission (8–12 EM)

**Objective:** prove it, ship it, delete the C++.

Tasks:

1. Port the remaining tests: `chain-tests` (585 cases), app, cli, es,
   performance, test tools.
2. Run both nodes in shadow mode on testnet for 30 days, comparing block
   validation, API responses and database digests.
3. Run a mainnet shadow node for 30 days.
4. Cut over: Rattle node becomes the release; C++ becomes read-only.
5. Port or retire platform-specific builds (Windows/macOS/OpenBSD) as a
   separate decision.
6. Remove C++ from the release process.

**Exit gate G6 (definition of done):**
- All tests ported and green.
- No consensus divergence in 30 days of testnet + 30 days of mainnet shadow.
- Trust ledger reviewed and signed off; every remaining axiom accepted.
- C++ is no longer required to build or run a BitShares node.
- A rollback plan and a tagged C++ release remain available for one release
  cycle.

---

## 8. Component mapping

The full per-file mapping is in `migration/inventory.csv`; the generated crate
summary is in [`CRATE_MAP.md`](CRATE_MAP.md) and [`INVENTORY.md`](INVENTORY.md).
Highlights:

| C++ module | Target crates | Lines |
|---|---|---:|
| `libraries/utilities` | `util-strings`, `util-misc`, `util-elasticsearch-client` | 50,877 |
| `libraries/protocol` | `protocol-core`, `protocol-auth`, `protocol-asset`, `protocol-ops`, `protocol-custom-auths`, `protocol-chain-params` | 12,802 |
| `libraries/db` | `db-core` | 1,762 |
| `libraries/chain` | `chain-types`, `chain-objects`, `chain-database`, `chain-evaluators`, `chain-market`, `chain-genesis` | 26,068 |
| `libraries/net` | `net-core`, `net-peer`, `net-node` | 8,730 |
| `libraries/app` | `app-core`, `app-api`, `app-database-api` | 10,080 |
| `libraries/plugins` | one crate per plugin | 6,244 |
| `libraries/wallet` | `wallet-api` | 8,915 |
| `programs` | `wallet-cli`, `node-witness`, `tool-*` | 2,105 |
| `tests` | `parity-vectors`, `*-tests` | 79,917 |
| `libraries/fc` (vendored submodule) | `platform-*`, `fc-*` | 34,428 |

---

## 9. Parity and verification strategy

### 9.1 The oracle

The unchanged C++ node is built once per corpus and exposed through:

- a CLI that reads a corpus file and writes results,
- `extern "C"` shims for unit-level calls,
- the running node for API and block replay comparisons.

The oracle is never modified except to add shims; any behavior change in the
oracle invalidates the corpus and must be reviewed.

### 9.2 Corpus layers

| Layer | What it compares | Gate |
|---|---|---|
| Unit vectors | One function: input bytes → output bytes / error code | G1–G3 |
| Operation vectors | Serialize, deserialize, JSON, fee, authority | G2 |
| Market traces | Ordered sequence of operations → order book and balances after each | G3 |
| Block replay | Snapshot at H + blocks → per-block state digest | G3 |
| API responses | Method + params → canonical JSON | G4 |
| Network traces | Recorded peer messages → responses | G4 |
| Wallet vectors | Keys + operations → signed transactions and wallet files | G5 |
| Test suite | The 585 C++ tests ported one by one | G6 |

### 9.3 Differential fuzzing

- Generate valid and invalid operations from grammar-aware generators.
- Feed identical inputs to C++ and Rattle; compare the result discriminant,
  error code, and serialized state.
- Any divergence is minimized and filed with a seed corpus entry.
- Fuzz targets: binary serialization, JSON parsing, authority checks, asset
  arithmetic, market engine, undo database.

### 9.4 Proof targets for L3

| Area | Specification | Why it matters |
|---|---|---|
| Serialization | encode/decode is a round-trip; byte layout matches a declarative grammar | Wire compatibility and consensus |
| Asset/price arithmetic | exact integer math with explicit overflow/rounding | Balances and margin calls |
| Market engine | order matching invariants (no crossed book, conservation of collateral) | Consensus and solvency |
| Authority | a transaction is authorized iff the weighted threshold is met | Security |
| Fee schedule | fee is the table's value for the operation, with no overflow | Consensus |
| Undo database | undo/redo is an identity on object state | Crash consistency |

### 9.5 Trust ledger

Every item that is not proved is recorded in
[`TRUST_LEDGER.md`](TRUST_LEDGER.md): axioms, FFI shims, Rust-dialect crates,
unverified third-party code, and platform assumptions. The ledger is reviewed
at every phase gate. A crate cannot reach L2/L3 while an entry for it is
unresolved without an accepted review.

---

## 10. Hard problems and decision gates

Each item has a recommended default so that work can proceed without blocking.

| # | Problem | Recommended default | Decision by |
|---|---|---|---|
| D1 | Rattle has no crypto library | FFI to OpenSSL/libsecp256k1 behind `platform-crypto`; implement and prove hashes first, secp256k1 later | P1 start |
| D2 | `mmap` is not in `os::linux` | Add a thin OS binding (syscall via `asm fn` or FFI) in `platform-os` | P1 |
| D3 | Boost.MultiIndex semantics | Reimplement indices explicitly in `db-core` with property tests against C++ ordering | P2 |
| D4 | `FC_REFLECT` has no proc-macro equivalent | Handwrite derives / `macro_rules!` for serialization; measure boilerplate in the protocol pilot | P2 |
| D5 | Plugin `dlopen` model | Static registration at build time; dynamic loading only if Rattle gains it | P4 |
| D6 | Arbitrary-precision ints in custom authorities | Port a small bignum (or use FFI initially) | P2 |
| D7 | Embedded genesis needs `include_bytes!` | Generate Rattle constants from the JSON at build time | P3 |
| D8 | fc fibers/futures vs Rattle threads/async | Async/threads only; remove fiber-only APIs | P1 |
| D9 | Windows/macOS support | Defer; Linux-only for cutover | P6 |
| D10 | Float use in consensus code | Audit and forbid floats in consensus paths; if unavoidable, pin semantics | P2 |
| D11 | C++ exceptions vs Rattle `Result` | Boundary returns error codes; internal code uses `Result` | P1 |
| D12 | Rattle toolchain build time | Cache the bootstrapped toolchain in CI; developers use `.dev` incremental builds | P0 |

---

## 11. Risks

| # | Risk | Impact | Likelihood | Mitigation |
|---|---|---|---|---|
| R1 | Rattle lacks a needed language/library feature | High | Medium | Rust dialect, FFI shims, upstream fixes, keep C++ fallback |
| R2 | Consensus divergence | Critical | Medium | Oracle + replay + state digest + differential fuzz + shadow mode |
| R3 | Crypto FFI becomes permanent | High (trust) | Medium | Explicit ledger, per-primitive replacement plan, L3 proof target |
| R4 | Performance regression | High | Medium | Benchmark gates at P3, `o3` builds, profile against C++ |
| R5 | fc submodule unavailable / unmaintained | Medium | Medium | Vendor it at P0, treat it as read-only reference |
| R6 | Proof effort explodes in chain code | High | High | Tiered proofs; only critical invariants at L3; specs written up front |
| R7 | Rattle toolchain instability | High | Low–Medium | Pin the toolchain commit; CI caches; upgrade windows at phase boundaries |
| R8 | Team lacks Rattle/AnTT experience | Medium | High | Pilot crate, pairing, the `_rattle` skills, external review |
| R9 | Platform gaps (mmap, plugins, signals) | Medium | High | Platform workstream owns them; FFI fallback with ledger entries |
| R9b | Linux-only target breaks users | Medium | High | Communicate the platform policy early; revisit after cutover |
| R10 | Serialization drift | Critical | Medium | Byte-for-byte corpus from day one; no schema changes without a consensus review |
| R11 | Long migration becomes a fork | High | Medium | Merge to `develop`, feature-flag the ported crate, never fork the node |

---

## 12. Work breakdown and staffing

| Workstream | Crates / deliverables | Suggested people |
|---|---|---|
| Migration lead / architect | Crate map, gates, cross-cutting decisions | 1 |
| Platform & fc | `platform-*`, `fc-*`, `util-*` | 2 |
| Protocol & DB | `protocol-*`, `db-core` | 2 |
| Chain & consensus | `chain-*` | 2 |
| Net / app / plugins | `net-*`, `app-*`, `plugin-*` | 1–2 |
| Wallet & programs | `wallet-*`, `node-*`, `tool-*` | 1 |
| Verification | Specs and proofs, trust ledger | 1–2 (shared) |
| QA / parity / CI | Corpus, harness, shadow runs, test porting | 2 |

Total: roughly 6–8 engineers over the phases in §7, with verification
overlapping every phase.

---

## 13. Immediate next actions (P0 backlog)

1. Vendor the `docs` submodule (the wiki; optional) and keep `libraries/fc`
   pinned (already vendored at P0) so the inventory stays reproducible.
2. Build the Rattle toolchain and record the exact commit in `.bazelrc` /
   `MODULE.bazel`.
3. Stand up CI with the Rattle toolchain cache.
4. Write the corpus format and the C++ oracle runner.
5. Capture the operation serialization corpus (all operation types).
6. Write the Rattle hello-world binary in this workspace and run it.
7. Port the first pilot crate (`util-strings/string_escape`, see
   `crates/platform/util-strings`) and record the lessons in `migration/status.md`.
8. Decide the D1–D12 gates as they come up, starting with D1 (crypto) and
   D2 (mmap).

---

## 14. Revision log

Changes to this plan after it was first written, with the reason:

- **2026-12-20 – fc vendored.** The `libraries/fc` submodule was checked out, so
  the inventory now covers 597 units / 246,946 lines and the platform
  workstream can port fc directly instead of bridging it.
- **2026-12-20 – protocol split revised, then merged.** The foundation
  (`object_id`, id kinds, config, permissions, addresses, public keys, hash
  types) first moved into `protocol-types`, below the operation/asset/authority
  crates, to break the cycles that a flat split created. Once all seven
  protocol crates were ported, they were merged back into one `protocol` crate
  (353 tests) because the C++ protocol library is one unit and the split kept
  duplicating shared types. The merged module tree (`types`, `asset`, `auth`,
  `ops`, `custom_auths`, `chain_params`, `core`) preserves the former crate
  boundaries.
- **2026-12-20 – chain crates merged.** `chain-objects`, `chain-database`,
  `chain-evaluators` and `chain-market` became one `chain-core` crate: the
  database registers evaluators and evaluators call back into the database, so
  separate crates would be cyclic. The C++ is a single `graphene_chain`
  library for the same reason.
- **2026-12-20 – host rustc as a first filter.** Rust-dialect modules are
  checked with `tools/rust_check.py` (which builds workspace crate
  dependencies as rlibs) before the Rattle toolchain is available. This is a
  filter, not a verdict, and it has already caught real porting bugs.
- **2026-12-20 – workspace checker.** `tools/check_workspace.py` enforces the
  crate map, module declarations and layer ordering; it caught a `db-core` →
  `chain-types` dependency inversion.

## Appendix A – Rattle feature gap → mitigation

| Gap | Where BitShares needs it | Mitigation |
|---|---|---|
| `static mut` / globals | plugins, config, singletons | Thread-local / locked state; `OnceLock`-style wrappers |
| `union`, `repr(packed)` | wire structs | Explicit encode/decode; no packed layout |
| `repr(C)` enums | serialization | Manual discriminants + encode/decode |
| `asm!`, `core::arch` | crypto, uint128 helpers | `asm fn` for verified assembly, or FFI |
| `include_bytes!` | embedded genesis | Generated Rattle constants |
| Proc macros / build scripts | `FC_REFLECT`, generated API docs, egenesis | Handwritten derives, `macro_rules!`, checked-in generated code |
| Package manager | Boost/OpenSSL/curl/websocketpp | Bazel module deps / vendored third_party |
| Full std library | HTTP, websocket, JSON, rocksdb-style storage | Port or FFI under `platform-*` |
| Foreign process start | network_mapper, tests | Defer or use FFI |
| `mmap` | object database | New OS binding |
| Windows/macOS | releases | Deferred |

## Appendix B – Boost replacement matrix

| Boost library | Includes in tree | Replacement |
|---|---:|---|
| `multi_index` | 55 | `db-core` explicit indices over Rattle maps |
| `test` | 53 | Rattle `#[test]` + parity harness |
| `range` | 16 | `core::iter`, slices |
| `algorithm` | 14 | `std` algorithms |
| `preprocessor` | 9 | `macro_rules!` |
| `filesystem` | 9 | `std::fs`, `std::path` |
| `multi_index_container` | 8 | as above |
| `program_options` | 7 | in-house parser |
| `container` | 7 | `std` collections |
| `multiprecision` | 4 | `u128` + bignum crate |
| `endian` | 4 | explicit byte order in `fc-io` |
| `property_tree` | 3 | JSON/config reader |
| `version`, `tuple`, `rational`, `assign` | 2 each | small in-house |
| `signals2` | 1 | `platform-thread` signals |
| `scope_exit`, `logic`, `lexical_cast`, `iterator`, `circular_buffer` | 1 each | small in-house |

## Appendix C – Phase gate checklist

Each gate is a checklist in `migration/status.md`; a phase is not done until
every box is checked and evidenced in CI:

- [ ] All crates in the phase exist with a BUILD target.
- [ ] Parity corpus for the phase is green.
- [ ] Ported tests are green.
- [ ] No new FFI shims without ledger entries.
- [ ] No open L3 proof goals.
- [ ] Trust ledger reviewed.
- [ ] This plan and the inventory are regenerated.
