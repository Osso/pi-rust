# coding-agent session-directory traceability

Pinned source: `packages/coding-agent/src/core/session-directory.ts` at `258073c32` (current target; baseline `532f7d12cd19235081bd4d6e425bde185652d86f`).

Rust: `crates/pi-coding-agent-storage/src/core/session_directory.rs`.

| TypeScript source | Rust item | Tests |
|---|---|---|
| `SessionDirectoryOptions` | `SessionDirectoryOptions` (`now_ms`, `include_ended`, `include_subagents`, `is_runtime_process_alive`) | `tests/session_directory.rs`; differential scenarios; server-worker direct-ID summary comparison |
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
- Differential: the active session-directory test invokes `session-directory:list`; each side sets up its own control DB from identical setup operations, then compares returned session rows.
- Multi-agent lifecycle rows are never read or written here, so the source tests asserting
  “does not rewrite historical duplicate lifecycle rows” hold trivially (no call sites).

## Current-pin delta: remove broadcast directory API (2026-11-24)

**VERIFIED:** Pinned source commit `f0e146cf8` removes `BroadcastSessionFilters`, `BroadcastSessionsInput`, `SessionBroadcastResult`, `broadcastToSessions`, and the private filtering/delivery path. The current source spec places the built-in tool out of scope and retains direct messaging or `channel_post`.

**VERIFIED:** Commits `f864bbbfb` and `01f1b021c` remove the corresponding storage-only API, result types, broadcast tests, differential case, and its now-unused helpers. Generic mailbox persistence remains available for `channel_post` and direct messaging.

**VERIFIED:** Post-commit tests pass: `session_directory` 12/12, `session_directory_list_differential` 1/1, and `session_health` 10/10. Storage Clippy, session test-target Clippy, differential-target Clippy (`-D warnings`), format, diff check, and source inventory pass. Logs are under `/tmp/pi-rust-repin2/storage5/broadcast-{session-directory-tests,session-health-tests,session-directory-differential-postfix}.log` and `broadcast-removal-{clippy-storage,clippy-agent-suite,clippy-agent-differential-postfix,fmt-postfix,diff-check-postfix,inventory-postfix}.log`. This closes the current `session-directory.ts` row; the `readArchitectSnapshot` observer side effect remains outside this slice.

## Re-pin `50383689c`: include sub-agent sessions for direct lookup

`includeSubagents` selects `list_active_session_metadata`; the default still uses `list_active_main_session_metadata`. The server uses the option only for direct session-ID summaries so a remote sub-agent stays hidden from ordinary listings but can be resumed, attached, and stopped. `session_summaries_and_direct_lookup_match_frozen_source` compares both the default listing and the direct summary with the pinned server-worker module.

## Re-pin 293fea626: main-session index

`465144318` moves the sub-agent exclusion into `listActiveMainSessionMetadata`. Rust `list_sessions` calls the new shared query instead of loading every metadata row and filtering in memory; the DB uses the partial `session_metadata_main_idx` on `archived_at` where `is_subagent = 0`. `active_main_session_query_and_partial_index_match_both_initializers` verifies the persisted index and shared-query interoperability; existing session-directory tests cover liveness and ordering.

## Gaps

- `readArchitectSnapshot` side effects in the source test are not ported: the architect
  observer module is outside this slice. `listSessions` itself performs the same health
  retirement that the snapshot relies on.
