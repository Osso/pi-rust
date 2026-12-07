# Session archive and deletion

Frozen contract: `4f9e6f8a4` plus deleted-control-data delta `04c240459`, `session-delete.ts` and `extensions/session-archive/src/index.ts`.

- `/archive`, `/delete`, `/unarchive` accept no arguments; require a control DB and persisted current session, with source notification strings.
- [x] A session path assigned before its first transcript write is not persisted; `/archive`, `/delete`, and `/unarchive` warn and stop.
- Unarchive changes metadata immediately, reporting already-unarchived sessions.
- Archive and confirmed delete request shutdown; only quit teardown executes the captured action, once, after final writes. Other shutdown reasons discard it. Failures print to stderr after TUI shutdown.
- [x] Before deleting, require and await `closeTranscript`; if it is absent, report the frozen error and leave the transcript untouched. The blocked-callback and missing-callback tests pass.
- [x] Re-pin 258073c32: confirm the active transcript-backed child count, request `agents:close-all`, and preserve the session when the request is unclaimed or returns active children.
- `/delete` confirmation names the number of active child agents with transcript paths and includes child sessions. After confirmation, the runtime requests closure of those children. If no agents runtime claims the request, or any child remains active, notify the user and do not request shutdown. Delete only after all children close.
- Tree deletion enumerates descendants before root, batches by 64 KiB UTF-8 argv budget, invokes `trash --`, then unlinks files still present. Partial deletion cleans only removed transcripts’ control data: metadata, sandbox overrides, and multi-agent rows, including already-missing files. Unrelated sessions remain intact.

Deletion diagnostics match Node's Linux executable handling, including executable text without a shebang. Stderr is capped at 200 UTF-16 units before trimming/first-line selection. Public error values and JSON serialization preserve lone surrogate units; only final terminal stderr encoding replaces them as Node does.

## Server archived-session administration

- [ ] `list_archived_sessions` returns archived session summaries in the specified shape, including
  health defaults, `ended` status, `eligibleToReceive: false`, `owner: external`, and no attachment
  (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] The list and unarchive exclude empty, resident and sub-agent archive rows before resolving
  active visibility (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Hide an archived copy only when the same ID is visible in the ordinary active list; an empty,
  ended active copy alone does not hide it. Keep the newest eligible archive once, in descending
  modified time, updated time and path order (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Cap the list at 500 after filtering and deduplication; unarchive is not capped. Do not
  reconcile active directory state if no eligible archive ID intersects the active main-session
  index (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] `unarchive_session` validates `sessionId`, reports `not_found` for an unavailable archived ID
  (native test missing; the oracle test was deleted in 5885d8c56).
- [x] `unarchive_session` restores the transcript and metadata, and returns the restored summary.
- [x] Unarchive publishes the update events and reports `unarchive_failed` when restore fails;
  a failed restore publishes nothing and keeps the archive.

Tests: `server_daemon::native_gap_session_admin_updates_listing_and_disk` checks the archive
response, archive listing ID, and restored transcript bytes.
`session_control_db::session_metadata_round_trips_and_archives` checks metadata archive/unarchive.
`server_daemon::daemon_unarchive_failure_preserves_archive_and_retry_publishes_update` forces a
restore failure, then retries and checks the single `session_updated` frame. The full archive
response shape, filtering, ordering, cap, and invalid/missing unarchive IDs have no native test yet.

Approved delta `06688e713`: [live proof and scope](../porting/deltas/archive-list.json).

Proof and remaining limits: [archive trace](../porting/traceability/session-archive.md), [server admin trace](../porting/traceability/server-session-admin.md), [delete trace](../porting/traceability/session-delete.md).
