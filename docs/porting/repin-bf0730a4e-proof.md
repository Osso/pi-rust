# Common-pin re-pin proof inventory: `bf0730a4e`

VERIFIED (Git and bytes, 2026-12-02): `bf0730a4e1b198457d92165df7311687ace8b27b` directly follows `73438708afe5c2ac410d6ef168461988a4d054ff`. Its tree is `ebbb0d9eddf5c900294e8ce6f240e9ddeb9120bf`; all 2,359 tracked blobs and modes match (2,357 raw, two with declared CRLF conversion: `pi-test.bat` and `pi-test.ps1`). The prepared checkout `/home/osso/.worktrees/pi-rust-source-bf0730a4e` is clean. Root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories in that checkout; `tsgo`, `tsx` and `vitest` resolve within it. The retired type patch still fails `git apply --check` for both providers; no source patch is used. The tracked model catalog is unchanged.

## Historical evidence

The [73438708a module closure](repin-73438708a-proof.md#integrated-changed-module-2026-12-02) is the previous proof. The user reports the prior gate at Rust `d28f0cc28`: 8,533 passed, 173 skipped; strict Clippy and oracle passed. This is historical evidence, not execution at `bf0730a4e`. The later Google oracle test-only commits remain in the Rust history. Existing delta locks and historical selectors are unchanged.

## Changed source classification

VERIFIED (Git diff): six modified package paths and one added test, no renames or deletions. Five source modules remain pending; the previous done status and proof are retained in their notes. The new frozen test and the modified server documentation are not source rows.

| Source (under `packages/coding-agent/`) | VERIFIED source change | Status |
|---|---|---|
| `src/cli/server-worker.ts` | Exact-ID summary uses scoped metadata and directory reads; filters resume candidates without excluding sub-agent or tool directory entries. | todo |
| `src/core/session-control-db.ts` | Re-exports exact-ID active metadata query. | todo |
| `src/core/session-control-db/runtime-mailbox-listeners.ts` | Optional main ID scopes the read to its PID competitors. | todo |
| `src/core/session-control-db/session-metadata.ts` | Indexed exact-ID non-archived query, ordered by modified time, update time and path descending. | todo |
| `src/core/session-directory.ts` | Reads and reconciles one selected row and competing main bindings, without unrelated health reconciliation. | todo |

The added `test/server-session-summary.test.ts` has six behavioral cases: duplicate path/exact ID selection, non-resumable and archived-only rows, separate directory and resume choices, target-only heartbeat updates, dead-target and sub-agent binding separation, and superseded same-PID retirement. The `docs/server.md` change documents those exact-summary semantics. This classification does not establish native behavior.

VERIFIED (inventory): 903 rows, 210,628 lines; 869 done, 29 gap, 0 partial, 5 todo. See [inventory](inventory.md) and [coverage](coverage.md).

## Infrastructure verification

The source lock and classification passed unguarded regeneration and validation. Protected preflights are pending at this initial checkpoint. No new workspace gate, parity closure or Rust product implementation is claimed.
