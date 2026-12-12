# Session history traversal

Search-only history follows frozen `core/session-history.ts` at the [common pin](../porting/source-lock.json). It must not install historical entries in model context. [Proof and branch map](../porting/traceability/session-history.md).

## What it must do

- [x] Yield the retained branch newest first, then follow exact parent IDs through the physical transcript, skipping inactive records.
- [x] For a session file owned by another runtime, start at the physical leaf and yield only its exact ancestors, newest first; skip inactive and malformed records and stop at the root.
- [x] Stop without opening the transcript when the first retained parent is absent or empty.
- [x] (2026-12-12) During one `session_start`, share a lazy walk of compacted ancestors across custom state lookups for the same transcript and starting parent. Open the transcript only when a lookup needs compacted history. Keep newest-first order so a caller can try older values if the latest value is invalid. A new lookup from a retained session view after `session_start` must not reuse the startup scan, even when an earlier iterator is still open. It must report file errors it encounters.
- [x] Read archived history without restoring or modifying the archive. The reverse scan buffers a read chunk and up to the largest record. The shared startup scan also keeps one byte range per visited custom ancestor and a key per custom type, not a cache of payloads. It scans record bytes and can parse a full record to recover its chain fields. Temporary plaintext belongs to the scan: it can remain open between startup lookups and is cleaned up when the shared scan is released if it was not removed earlier.
- [x] (2026-12-12) For history and current-version restore, assemble a large record in linear time without another full copy of its growing contents at every chunk boundary. Preserve exact record bytes and file positions across boundaries.
- [x] Preserve original Node open errors when the transcript disappears after manager creation.
- [x] Preserve original decoder Error, code and errno when an archive becomes corrupt after manager creation.

## How it works

- [History traceability](../porting/traceability/session-history.md).
- [Storage integration evidence](../porting/traceability/session-storage-integration.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_history.rs` — lazy active-ancestry traversal.
- `crates/pi-coding-agent-storage/src/core/reverse_lines.rs` — reverse JSONL reader for history and session loading.
- `crates/pi-coding-agent-storage/src/core/session_history/restore.rs` — shared startup scan and custom-record byte ranges.
- `crates/pi-coding-agent-storage/src/core/session_transcript_spool.rs` — shared error-preserving archive byte copy.

## Tests asserting this spec

- `crates/pi-coding-agent-storage/src/core/session_history/memory_tests.rs` — Linux peak RSS for a 14 MiB ancestor excluded from bounded search or skipped when finding a preceding cwd. The memory check does not measure time complexity.
- `crates/pi-coding-agent/tests/repin_storage_history.rs` (module in `suite_session_1`).
- `server_daemon::restore_attach::indexed_worker_restore_scans_compacted_history_once` — recover a pre-compaction mode and keep extra Linux main-thread logical reads below 24 MiB when a 16 MiB prefix is added.
- `crates/pi-coding-agent/tests/repin_session_storage.rs` — compacted, large Unicode, memory and early-drop cases.

## Known gaps (current cycle)

Current history tests pass; history has no scoped lint diagnostics. Storage-wide strict lint still reports inherited diagnostics outside this module.

## Out of scope

Adversarial persisted shapes and OS/runtime faults follow the repository parity exclusions. Whole manager/control-store acceptance is separate.
