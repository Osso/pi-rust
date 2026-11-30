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

- [ ] `list_archived_sessions` returns at most 500 archived sessions with messages, in frozen order and shape; it excludes resident sessions, empty sessions, and IDs already visible in the active session inventory.
- [ ] Archived summaries include health defaults, `ended` status, `eligibleToReceive: false`, `owner: external`, and no attachment.
- [ ] `unarchive_session` validates `sessionId`, reports `not_found` for an unavailable archived ID, restores the transcript and metadata, publishes updates, and returns the restored session summary.
- [ ] Unarchive failures return `unarchive_failed` without claiming success.

Tests: `crates/pi-coding-agent/tests/server_command.rs` compares frozen command frames and metadata for archive/list/unarchive, and covers list filtering and unarchive validation.

Proof and remaining limits: [archive trace](../porting/traceability/session-archive.md), [server admin trace](../porting/traceability/server-session-admin.md), [delete trace](../porting/traceability/session-delete.md).
