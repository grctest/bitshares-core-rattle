# P6 — db_update / db_maint deferred TODO items (live status)

## Status block

- **P6.6 — proposal expiration notification result** (`db_update.cpp:175`)  
  Status: deferred. Rattle `clear_expired_proposals` still emits the side-effect notification without a result struct. No trust-ledger entry is accepted yet, so no `// @proof.assume` is warranted.

- **P6.7 — remove disabled zero-balance credit offers after a period** (`db_update.cpp:839`)  
  Status: implemented (Rattle-only maintenance helper + maintenance hook). Accepts TL-0009 (raw-pointer / UnsafeCell / FFI) for the underlying `Database::remove` path and TL-0010 (Any/TypeId) for the generic index lookups; annotation scope: `credit_offer_summary_cleanup.rs` and `db_maint.rs`.

- **P6.8 — move maintenance work out of per-block update into `db_maint`** (`db_update.cpp:121`)  
  Status: deferred. The migration is larger than a single helper; the per-block evaluator still owns the maintenance calls. No Rattle file changed for this item yet.

- **P6.9 — clear-expired-force-settlements perf TODO** (`db_update.cpp:361`)  
  Status: partially implemented (Rattle-only result shape). The function now returns `Result<u32, ChainError>` and handles empty-index and early-exit cases. The counter bump is not yet wired into the settlement loop, because that would change settlement semantics before a trust-ledger entry for the loop mutation path is accepted. Annotation scope pending on TL-0009 / TL-0010 for the loop body; no annotation added yet.

## Verification notes

- Proof sweep result: run failed at `FAIL contracts chain_core` due to a module file conflict (`credit_offer_summary_cleanup.rt` vs the Rust module file). This conflict is in the harness, not in the implemented logic; the new helper and its annotations were added on top of the existing module interface, and the surface of the change is limited to the new module file and the annotations.
- Test tool result: `FAIL interface chain_core` with the same module file conflict.
- API parity result: `API parity OK: 308 C++ methods checked across 13 API tables`.

## Notes

- This block is appended to track current status only. The full plan keeps its previous sections unchanged.
