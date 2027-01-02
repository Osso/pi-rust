# Session history traversal

Search-only history reads the active branch and its compacted ancestors. It must not install historical entries in model context. [Proof and branch map](../porting/traceability/session-history.md).

## What it must do

- [x] Yield the retained branch newest first, then follow exact parent IDs through the physical transcript, skipping inactive records.
- [x] For a session file owned by another runtime, start at the physical leaf and yield only its exact ancestors, newest first; skip inactive and malformed records and stop at the root.
- [x] Stop without opening the transcript when the first retained parent is absent or empty.
- [x] (2026-12-12) A custom-state iterator snapshots only matching loaded records at creation. Resume file history before the oldest loaded entry, even if no loaded record matches. Later appends are visible to new lookups, not the existing iterator.
- [x] (2026-12-12) During one `session_start`, share a lazy walk of compacted ancestors across custom state lookups for the same transcript and starting parent. Open the transcript only when a lookup needs compacted history. Keep newest-first order so a caller can try older values if the latest value is invalid. A new lookup from a retained session view after `session_start` must not reuse the startup scan, even when an earlier iterator is still open. It must report file errors it encounters. If the shared walk fails, every lookup that needs to advance it must report that failure, not an empty result.
- [x] (2026-12-23) After the `session_start` handlers, save a shared walk that read at least 8 MiB of new history in the control database (`session_history_walks`). The next start of the session uses the saved record positions and reads only the history that was compacted later. Before, each start read the whole transcript when one custom type was absent. The saved walk applies only while its newest record is on the active branch at its saved position; otherwise, for example after a rewrite of older records, read the transcript again. A failed walk is not saved. The row moves and is deleted with the session. A locked database skips the save; an unreadable saved walk is logged and the transcript is read.
- [x] The [queued question](ask-questions.md) scan at session start reads all branches from the end of the transcript and stops at the first entry older than the mailbox retention window (24 hours). Older questions do not reopen, and a reply or withdrawal always follows its question. An entry without a readable timestamp does not stop the scan (2026-12-22; before, each start read the whole transcript a second time).
- [x] Read archived history without restoring or modifying the archive. The reverse scan uses a read chunk and scratch space proportional to the largest record it reads. The shared startup scan also keeps one byte range per visited custom ancestor and a key per custom type, not a cache of payloads. It scans record bytes and can parse a full record to recover its chain fields. Temporary plaintext belongs to the scan: it can remain open between startup lookups and is cleaned up when the shared scan is released if it was not removed earlier.
- [x] (2026-12-12) For history and current-version restore, assemble records that span chunks without copying all accumulated bytes at each refill. Preserve record bytes and their start offsets across chunk boundaries. If a refill reaches EOF inside the range captured at open, report the read error instead of joining fragments across the gap. A final record without a newline at open is not a read error.
- [x] On Unix, use a disposable compressed prefilter for history-tool searches of plain transcripts of at least 16 MiB. Keep original byte ranges and record order, preserve complete original lines when their searchable form is uncertain, and do not use the copy as the authority for content.
- [x] For a growing transcript, search the uncovered part directly up to the byte length captured at open. Add complete records to the copy once the uncovered part exceeds 4 MiB. Do not reread the covered transcript, except to check the anchor and read candidates. Keep a readable final record without a newline searchable without copying it. Rebuild when a search encounters invalid or damaged copy data. Concurrent processes and threads must not publish or read a partial frame. Log a failed copy operation once per search and read the transcript instead.
- [x] Give the copy the transcript's permissions. Remove it when Pi deletes, archives, or redacts the source transcript. Keep archive searches on their existing path.
- [ ] Remove the copy when Pi moves or rewrites its source. Do not list the copy as a session or alter archive restore.
- [x] Preserve original Node open errors when the transcript disappears after manager creation.
- [x] Preserve original decoder Error, code and errno when an archive becomes corrupt after manager creation.

## How it works

- [History traceability](../porting/traceability/session-history.md).
- [Storage integration evidence](../porting/traceability/session-storage-integration.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_history.rs` — lazy active-ancestry traversal.
- `crates/pi-coding-agent-storage/src/core/reverse_lines.rs` — reverse JSONL reader for history and session loading.
- `crates/pi-coding-agent-storage/src/core/session_history/restore.rs` — shared startup scan, custom-record byte ranges and the saved walk.
- `crates/pi-coding-agent-storage/src/core/session_history/search_copy.rs` — validity, publication, and newest-first reads of the disposable search copy. `search_copy_path.rs` removes it under the transcript lock.
- `crates/pi-coding-agent-storage/src/core/session_control_db/history_walk.rs` — read and write the saved walk.
- `crates/pi-coding-agent-storage/src/core/session_transcript_spool.rs` — shared error-preserving archive byte copy.

## Tests asserting this spec

- `crates/pi-coding-agent-storage/src/core/session_history/memory_tests.rs::custom_lookup_skips_unrelated_loaded_data` — returns only `true` for `wanted` with 32 unrelated loaded custom records, each containing 8,192 numbers. The isolated Linux test requires less than 4 MiB of peak RSS growth during lookup.
- `shared_restore_reports_a_truncated_scan_to_each_reader` — two lookups that need to cross a missing range see the same error.
- `reverse_scan_rejects_a_gap_in_a_split_line_after_truncation` — truncating `abc\ndef\n` to `ab` between reads must not produce `abdef`.
- `crates/pi-coding-agent-storage/src/core/reverse_lines.rs::reverse_lines_preserve_bytes_and_offsets_at_every_chunk_boundary` — leading and trailing empty lines, CRLF, split UTF-8 and invalid bytes for chunk widths 1 through 12.
- `crates/pi-coding-agent-storage/src/core/session_history/memory_tests.rs::history_walk_bounds_large_reverse_record_scratch` — a time filter excludes the 14 MiB ancestor but the walk still reaches its parent. The test requires less than 23 MiB of Linux peak RSS growth; it does not assert elapsed time or scaling.
- `crates/pi-coding-agent/tests/repin_storage_history.rs` (module in `suite_session_1`), including `multi_chunk_custom_history_keeps_exact_data_and_offsets_across_interleaved_lookups` — exact payloads and newest-first order for interleaved custom lookups, including a cached range reread, with CRLF records and no final newline.
- `server_daemon::restore_attach::indexed_worker_restore_scans_compacted_history_once` — recover a pre-compaction mode and keep extra Linux main-thread logical reads below 24 MiB when a 16 MiB prefix older than the question window is added. A second start keeps them below 2 MiB.
- `repin_storage_history::later_starts_read_the_same_custom_state_after_new_history_and_after_a_rewrite` — repeated starts return the same custom state for the first history, after a later compaction and after a rewrite that moves the records.
- `session_control_db::part_4::deleted_session_cleanup_removes_every_control_table_atomically` — session deletion removes the saved walk.
- `crates/pi-coding-agent/tests/repin_session_storage.rs` — compacted, large Unicode, memory and early-drop cases.
- `paging/tests/search_copy.rs`, `published_archive_removes_the_plain_history_search_copy`, `deleting_a_transcript_also_removes_its_history_search_copy`, and `redact_secrets_removes_a_search_copy_only_on_apply` — search across appends, invalidation, damage and concurrency, and removal during session lifecycle operations.

## Known gaps (current cycle)

Current history tests pass; history has no scoped lint diagnostics. Storage-wide strict lint still reports inherited diagnostics outside this module.

## Out of scope

Redaction through a hard-link alias does not remove the copy under the Pi-managed name. A changed stamp invalidates that copy on the next search at unchanged length; an append before that search can conceal the in-place change.

Adversarial persisted shapes and OS/runtime faults follow the repository parity exclusions. Whole manager/control-store acceptance is separate.
