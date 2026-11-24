# coding-agent session-directory traceability

Pinned source: `packages/coding-agent/src/core/session-directory.ts` at `258073c32` (current target; baseline `532f7d12cd19235081bd4d6e425bde185652d86f`).

Rust: `crates/pi-coding-agent-storage/src/core/session_directory.rs`.

| TypeScript source | Rust item | Tests |
|---|---|---|
| `SessionDirectoryOptions` | `SessionDirectoryOptions` (`now_ms`, `include_ended`, `is_runtime_process_alive`) | `tests/session_directory.rs`; differential scenarios |
| `reconcileSessionRuntimeBindings` | `reconcile_session_runtime_bindings` | `retires_stale_listeners_while_listing`, differential |
| `listSessions` | `list_sessions` | 12 behavioral tests; `session_directory_list_differential` (6 scenarios) |
| private `resolveNow`, `healthBySessionId`, `newestMetadataBySessionId` | same private helpers | exercised through `listSessions` |
| private `reconcileCurrentMainSessionBindings` (listener sort by `updatedAt` desc then `sessionId` localeCompare) | `reconcile_current_main_session_bindings` (`pi_js_compat::collator::locale_compare`) | duplicate-pid and duplicate-metadata differential scenarios |
| private `bindingHeartbeatIsFresh` | `binding_heartbeat_is_fresh` (`pi_js_compat::date::date_parse`) | stale/future heartbeat behavioral tests + differential |
| private `synchronizedBoundSessionHealth`, `syncBoundSessionHealth` | same names | generation advance, timeout status |
| private `retireUnboundSessionHealthIfNeeded` | same | unbound historical pid test + differential |
| private `toDirectoryEntry` | `to_directory_entry` | list differential |

Notes:

- Runtime liveness defaults to `runtime_process::is_pi_runtime_process_alive`; tests inject a probe.
- `now` injection is `now_ms: Option<i64>`; `Date` formatting uses `utils::iso_time::format_iso_millis`.
- Differential: the active session-directory test invokes `session-directory:list`; each side sets up its own control DB from identical setup operations, then compares session rows, listeners, and health.
- Multi-agent lifecycle rows are never read or written here, so the source tests asserting
  “does not rewrite historical duplicate lifecycle rows” hold trivially (no call sites).

## Current-pin delta: remove broadcast directory API (2026-11-24)

**VERIFIED:** Pinned source commit `f0e146cf8` removes `BroadcastSessionFilters`, `BroadcastSessionsInput`, `SessionBroadcastResult`, `broadcastToSessions`, and the private filtering/delivery path. The current source spec places the built-in tool out of scope and retains direct messaging or `channel_post`.

**VERIFIED:** The Rust re-pin removes the corresponding storage-only API and result types. Generic mailbox persistence remains available for `channel_post` and direct messaging. The remaining list/reconciliation proof is pending the post-commit targeted gate; the full module row must stay open until that gate passes.

## Gaps

- `readArchitectSnapshot` side effects in the source test are not ported: the architect
  observer module is outside this slice. `listSessions` itself performs the same health
  retirement that the snapshot relies on.
