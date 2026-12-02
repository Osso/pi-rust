# Common-pin re-pin proof inventory: `bf0730a4e`

VERIFIED (Git and bytes, 2026-12-02): `bf0730a4e1b198457d92165df7311687ace8b27b` directly follows `73438708afe5c2ac410d6ef168461988a4d054ff`. Its tree is `ebbb0d9eddf5c900294e8ce6f240e9ddeb9120bf`; all 2,359 tracked blobs and modes match (2,357 raw, two with declared CRLF conversion: `pi-test.bat` and `pi-test.ps1`). The prepared checkout `/home/osso/.worktrees/pi-rust-source-bf0730a4e` is clean. Root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories in that checkout; `tsgo`, `tsx` and `vitest` resolve within it. The retired type patch still fails `git apply --check` for both providers; no source patch is used. The tracked model catalog is unchanged.

## Historical evidence

The [73438708a module closure](repin-73438708a-proof.md#integrated-changed-module-2026-12-02) is the previous proof. The user reports the prior gate at Rust `d28f0cc28`: 8,533 passed, 173 skipped; strict Clippy and oracle passed. This is historical evidence, not execution at `bf0730a4e`. The later Google oracle test-only commits remain in the Rust history. Existing delta locks and historical selectors are unchanged.

## Changed source classification

VERIFIED (Git diff): six modified package paths and one added test, no renames or deletions. Five source modules were reset at regeneration; the previous done status and proof are retained in their notes. See the integrated closure below. The new frozen test and the modified server documentation are not source rows.

| Source (under `packages/coding-agent/`) | VERIFIED source change | Status at regeneration |
|---|---|---|
| `src/cli/server-worker.ts` | Exact-ID summary uses scoped metadata and directory reads; filters resume candidates without excluding sub-agent or tool directory entries. | todo |
| `src/core/session-control-db.ts` | Re-exports exact-ID active metadata query. | todo |
| `src/core/session-control-db/runtime-mailbox-listeners.ts` | Optional main ID scopes the read to its PID competitors. | todo |
| `src/core/session-control-db/session-metadata.ts` | Indexed exact-ID non-archived query, ordered by modified time, update time and path descending. | todo |
| `src/core/session-directory.ts` | Reads and reconciles one selected row and competing main bindings, without unrelated health reconciliation. | todo |

The added `test/server-session-summary.test.ts` has six behavioral cases: duplicate path/exact ID selection, non-resumable and archived-only rows, separate directory and resume choices, target-only heartbeat updates, dead-target and sub-agent binding separation, and superseded same-PID retirement. The `docs/server.md` change documents those exact-summary semantics. This classification does not establish native behavior.

VERIFIED (inventory at regeneration): 903 rows, 210,628 lines; 869 done, 29 gap, 0 partial, 5 todo. See [inventory](inventory.md) and [coverage](coverage.md).

## Infrastructure verification

VERIFIED (2026-12-02, infrastructure commit `eb44ef7d0`; protected commands via `scripts/test-sandbox.py` unless indicated):

| Scope | Result |
|---|---|
| `source-inventory.py --write` (unguarded), protected inventory validation | Pass; 898 unchanged rows and the removed appendix match the previous matrix exactly. Only the five classified source rows reset to todo. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs` | Both resolve the prepared new source checkout. |
| All five `oracle/*.test.mjs` files | 25/25 pass, including strict public-index compilation, negative diagnostics, source import resolution, and RPC lifecycle. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass; protected invocations validate the locked historical references. |
| `cargo fmt --check` (unguarded) | Pass. |

The prepared source remained clean after the preflights. These preflights alone establish neither parity closure nor a workspace gate.

## Integrated changed-module closure

VERIFIED (source diff, integrated Rust tree `41c89ef97`, and test fixtures, 2026-12-02): the five changes map to the existing module traces and the following scoped evidence. Unchanged branches retain their previous module proof.

| Source row | Changed behavior and proof boundary | Status |
|---|---|---|
| `server-worker.ts` | [Worker trace](traceability/server-worker.md): `session_summaries_and_direct_lookup_match_frozen_source` now calls `assert_duplicate_summary_selection` (`29997abd0`), comparing ordered JSON for two same-ID paths and a child/main duplicate. The directory selects the newest path; resumable metadata supplies the last eligible prompt in query order. A prefix returns no result. `exact_summary_leaves_unrelated_dead_listener_for_directory_reconciliation` asserts that direct lookup leaves unrelated dead listeners untouched, whereas full listing retires them. | done |
| `session-control-db.ts` | [Facade trace](traceability/session-control-db.md#re-pin-bf0730a4e-exact-session-queries): the new export is consumed by the worker and reciprocal DB test. | done |
| `runtime-mailbox-listeners.ts` | Same trace: `exact_session_queries_match_current_source_both_ways` exercises the scoped listener API against both writer origins, including an older same-PID main listener, child-only and absent targets, and a different PID. Unscoped behavior retains its existing proof. | done |
| `session-metadata.ts` | Same reciprocal test checks exact ID, duplicate paths in directory order, child inclusion, archive exclusion, and prefix/name collisions in source- and Rust-written SQLite databases. No schema change. | done |
| `session-directory.ts` | [Directory trace](traceability/session-directory.md#re-pin-bf0730a4e-exact-directory-entry): four native exact-directory regressions cover metadata selection, target heartbeat and generation, competing PID retirement, unrelated health preservation, dead main vs child-only binding, and successful-probe-before-PID-reservation ordering (`5aedc7412`). Existing unscoped proof remains applicable. | done |

The storage trace records the scoped `suite_core_4` exact-filter GREEN (6/6); the test definitions and integrated mappings were inspected for this documentation checkpoint, not rerun. No new broad gate is claimed. The available `target/gate-bf0730a4e-oracle.log` records 21 passes and one RPC oracle lifecycle timeout; it is not a successful gate. The infrastructure preflight above is separate evidence.

Current [coverage](coverage.md): 903 rows, 210,628 lines; 874 done, 29 gap, 0 partial, 0 todo. This is module closure, not a declaration that the entire workspace gate passed.
