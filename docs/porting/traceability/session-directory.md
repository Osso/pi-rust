# coding-agent session-directory traceability

Pinned source: `packages/coding-agent/src/core/session-directory.ts` at `258073c32` (current target; baseline `532f7d12cd19235081bd4d6e425bde185652d86f`).

Rust: `crates/pi-coding-agent-storage/src/core/session_directory.rs`.

| TypeScript source | Rust item | Tests |
|---|---|---|
| `SessionDirectoryOptions` | `SessionDirectoryOptions` (`now_ms`, `include_ended`, `include_subagents`, `is_runtime_process_alive`) | `tests/session_directory.rs`; differential scenarios; server-worker direct-ID summary comparison |
| `reconcileSessionRuntimeBindings` | `reconcile_session_runtime_bindings` | `retires_stale_listeners_while_listing`, differential |
| Rust-only `find_other_session_writer` (startup single-writer guard) | `find_other_session_writer` | `startup_session_name::second_writer_is_refused_while_another_process_holds_the_session`, `startup_session_name::live_in_process_child_transcript_is_refused` (Rust-only delta: agent-ID listeners count) |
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

## Re-pin bf0730a4e: exact directory entry

| Source behavior | Rust mapping | Native behavioral proof |
|---|---|---|
| `readSessionDirectoryEntry` reads selected metadata and health, ignores unrelated sessions, syncs a fresh binding and marks a stale live binding timeout | `read_session_directory_entry` | `exact_directory_entry_reconciles_target_and_competing_pid_only` checks target generation, fresh/stale status, older duplicate retirement and unchanged unrelated health/listener. |
| Scoped `reconcileCurrentMainSessionBindings` ignores child-only bindings, retires dead main listeners | `reconcile_current_main_session_bindings` with `main_session_id` | `exact_directory_entry_retires_dead_main_but_ignores_child_only_listener` |
| Insert PID in the seen set only after a successful liveness probe | same helper | `exact_directory_retirement_only_reserves_a_pid_after_successful_probe`; RED previously lost the older binding despite a successful second probe. |
| Exact metadata list includes child paths but not archive, prefix or name matches | `list_active_session_metadata_by_id` | `exact_directory_metadata_ignores_name_prefix_and_archived_collisions` and [reciprocal control DB proof](session-control-db.md#re-pin-bf0730a4e-exact-session-queries). |

The existing unscoped directory path still lists and reconciles all sessions. The new read uses the same heartbeat, health-retirement and entry-projection helpers; it does not filter by `includeEnded` or `includeSubagents`. The scoped query does not sync competing sessions' health except for the existing listener retirement side effect. No persistence schema change; worker summary projection and resume selection are outside this module.

## Current-pin delta: remove broadcast directory API (2026-11-24)

**VERIFIED:** Pinned source commit `f0e146cf8` removes `BroadcastSessionFilters`, `BroadcastSessionsInput`, `SessionBroadcastResult`, `broadcastToSessions`, and the private filtering/delivery path. The current source spec places the built-in tool out of scope and retains direct messaging or `channel_post`.

**VERIFIED:** Commits `f864bbbfb` and `01f1b021c` remove the corresponding storage-only API, result types, broadcast tests, differential case, and its now-unused helpers. Generic mailbox persistence remains available for `channel_post` and direct messaging.

**VERIFIED:** Post-commit tests pass: `session_directory` 12/12, `session_directory_list_differential` 1/1, and `session_health` 10/10. Storage Clippy, session test-target Clippy, differential-target Clippy (`-D warnings`), format, diff check, and source inventory pass. Logs are under `/tmp/pi-rust-repin2/storage5/broadcast-{session-directory-tests,session-health-tests,session-directory-differential-postfix}.log` and `broadcast-removal-{clippy-storage,clippy-agent-suite,clippy-agent-differential-postfix,fmt-postfix,diff-check-postfix,inventory-postfix}.log`. This closes the current `session-directory.ts` row; the `readArchitectSnapshot` observer side effect remains outside this slice.

## Re-pin `50383689c`: include sub-agent sessions for direct lookup

`includeSubagents` selects `list_active_session_metadata`; the default still uses `list_active_main_session_metadata`. The server uses the option only for direct session-ID summaries so a remote sub-agent stays hidden from ordinary listings but can be resumed, attached, and stopped. `session_summaries_and_direct_lookup_match_frozen_source` compares both the default listing and the direct summary with the pinned server-worker module.

## Re-pin 293fea626: main-session index

`465144318` moves the sub-agent exclusion into `listActiveMainSessionMetadata`. Rust `list_sessions` calls the new shared query instead of loading every metadata row and filtering in memory; the DB uses the partial `session_metadata_main_idx` on `archived_at` where `is_subagent = 0`. `active_main_session_query_and_partial_index_match_both_initializers` verifies the persisted index and shared-query interoperability; existing session-directory tests cover liveness and ordering.

## Approved fix 2026-12-05: clock read after the listener rows

Frozen `listSessions`/`readSessionDirectoryEntry`/`reconcileSessionRuntimeBindings` resolve `now` before reading `runtime_mailbox_listeners`. A pi process that refreshes its heartbeat between the two reads (startup registers twice about 100 ms apart, then every 60 s) leaves a heartbeat a few milliseconds in the future; `heartbeatAgeMs >= 0` fails, health becomes `timeout`, and the session lists as `ended`. `move_session` then accepted a session a terminal still held (server_remote stress timeline: heartbeat `…59.945Z`, health `timeout` at `…59.943Z`). Rust `reconcile_current_main_session_bindings` reads the listeners first, then the clock, and returns that time to its callers. Proof: `session_directory::concurrent_heartbeat_refreshes_never_end_a_live_session` (wall clock, concurrent re-registration for 3 s) reports `Ended` without the reorder. An injected `now_ms` keeps the frozen semantics.

## Gaps

- `readArchitectSnapshot` side effects in the source test are not ported: the architect
  observer module is outside this slice. `listSessions` itself performs the same health
  retirement that the snapshot relies on.
