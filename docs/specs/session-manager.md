# Session manager persistence parity

Session management follows `packages/coding-agent/src/core/session-manager.ts` at the [common pin](../porting/source-lock.json). It manages append-only JSONL trees, active context, forks and resume discovery. [Branch and proof map](../porting/traceability/session-manager.md).

## What it must do

- [x] Scope main listener supersession to `(pidNamespace, pid)`. Linux process identities record the PID namespace inode in `pidNamespace`. For a different namespace, use the matching listener’s `updated_at` heartbeat, not a local PID probe. Keep the runtime live for five minutes, then allow retirement and recovery. For detached runners without a listener, defer recovery to the owning session while it sends heartbeats from that namespace. Local identities and legacy identities without a namespace keep the existing PID checks.

- [x] Read existing session records, including legacy short entry IDs. Allocate a full random UUIDv4 for each new append or regenerated fork label. A transcript can contain both ID formats. Preserve entry order, unknown fields, omission versus null, and UTF-16 carriers. Allocate timestamps independently; native assistant key order follows the existing approved exception.
- [x] Recover repeated entry IDs in historical transcripts. Keep the original ID on its last occurrence in file order. Assign each earlier occurrence a deterministic alias that does not collide with any other entry ID. A reference to a repeated ID resolves to the nearest earlier occurrence in file order, not to the last occurrence in the transcript.
- [x] Full export and full-history branch operations must retain distinct entries that shared an ID and follow the recovered links, including across a compaction boundary. Reading or exporting must not change the source transcript bytes.
- [x] Before a write uses a recovered alias as a parent or target, strictly read the full source transcript. Persist the recovered IDs and links together with the requested change in one atomic replacement. If the read or replacement fails, leave the source transcript unchanged. Use the existing JSONL record format and version.
- [x] Keep setup entries in memory until the first user or assistant message, unless recovery persistence is requested. Use exclusive initial creation. When appending to a loaded transcript, add a newline after a complete unterminated JSONL record or truncate an unparsable final record, with or without a newline after it, since the reader skipped it (QA r85: an append after a stray last line made the file unreadable; `session_manager::append_repairs_the_final_record_the_reader_skipped_so_the_file_reopens`). If the path is missing, propagate the source `stat` error rather than recreating it; an append to a transcript removed after loading also fails (ENOENT) instead of recreating a headerless file (`session_manager::append_after_the_transcript_was_removed_fails_without_recreating_it`). On transcript persistence failure, roll back the appended entry and leaf so later entries still use the last persisted parent.
- [x] (2026-12-29, `172bee11d`) If an append to an existing transcript fails while the process is still running, remove the bytes written by the failed append and keep the previous in-memory leaf. On Linux, the regression test verifies an `EFBIG` failure inside the JSON record, just before its newline, and before any bytes are written. In each case, the transcript bytes and leaf are unchanged. A later append succeeds, and reopening shows that it uses the previous persisted leaf as its parent.
- [x] (2026-12-23) Opening an absent `<timestamp>_<id>.jsonl` starts an empty session with that ID and path, because a session without messages has no file. If the control DB counts messages for that path, the transcript is lost: use a new ID, so that a server resume fails with an ID mismatch instead of showing an empty session. Without this, an unloaded managed session without messages could not reopen (osso-kernel). Tests: `session_manager::opening_an_absent_file_keeps_the_id_of_a_session_without_messages`, `server_daemon::crash_restart::a_managed_session_without_messages_reopens_with_its_id`.
- [x] `stop_persisting()` keeps the path and in-memory history while preventing later transcript writes.
- [x] Preserve branch, label, compaction and context semantics. When selected ancestry stops before the root or a compaction boundary, load full history before branching, extracting, or forking; keep post-compaction forks on the active slice. Rechain extracted branches after removing labels and remap a compaction boundary that points to a removed label. Branch summaries record the previous leaf as `fromId`. After reopening an active slice, editing a compaction summary rewrites the full persisted transcript and keeps summarized prefixes and inactive branches. Restore the in-memory compaction entry if the rewrite fails. (2026-12-29) A rewrite replaces the file in one step, so a failed or stopped write keeps the old history (`update_compaction_summary_never_empties_the_saved_history`). Migrate legacy entries before fork writes and invoke recursive destination mkdir to preserve source errors.
- [x] (2026-12-12) `branch_from_leaf(Some(id))` borrows the requested entry and its ancestors, starting at that entry. `branch_from_leaf(None)` starts at the current leaf. An empty or unknown explicit ID, or no current leaf when no ID is supplied, yields no entries. `get_branch` returns owned entries in root-first order (`session_manager::part_3::tree_traversal_and_branching`).
- [x] (2026-12-12) Building context entries, messages or messages with identities must not copy the loaded history as an intermediate step. A reset leaf produces no entries, messages or identities, with thinking `off` and no model. An empty or unknown selected ID starts context at the last loaded session entry. Resolve thinking level and model from the full selected path, including entries before compaction. Stored messages keep their identities across projections; generated context messages get new identities on each projection. See [context projection evidence](../porting/traceability/session-manager.md#context-projection-at-b06c9c3a7).
- [x] After compaction, include the full kept path and all later entries, including very large histories. Current-version loading follows the [reverse record bounds](session-history.md), including while searching for a preceding cwd.
- [x] If writing a branch summary fails, keep the previous leaf so a later append still uses the persisted parent.
- [x] If relocation moves a transcript with an incomplete final line, move the tail-repair marker too so the next append repairs the destination file.
- [x] Migrate legacy files in frozen mutation/write order; read-only inspection does not rewrite them. Retain the approved v1 generated-ID collision-set fix. Reject custom IDs that end in `.jsonl` or `.jsonl.zst` because those suffixes identify transcript paths.
- [x] Opening a legacy (v2) file for writing migrates it to v3 and rewrites the file; lines that are not JSON (a stray middle line or a cut-off last line) are dropped during that migration without a notice. A current (v3) file with a bad middle line is refused instead. This difference is intended (user decision 2026-12-09, QA r85 EAO).
- [x] Match the verified resume/list/session-info branches: plain-only resume discovery, progress counts, rounded filesystem mtime dates, metadata-authoritative names and settings, archive-aware cross-session goals, and source-visible errors. Relocation preserves bytes and file mode; errors retain their original path/destination fields.
- [x] Open a persisted session using the supplied metadata DB before restoring persisted metadata; a nonempty explicit cwd override then wins in memory without rewriting that row until a metadata setter writes it. [Approved reopen prerequisite](../porting/deltas/reopen-session-cwd.json).
- [x] With an indexed cwd for the opened transcript, current-version restore stops its reverse read after retaining the latest compaction's first kept entry. Without a supplied DB or a matching row, keep the preceding `cwd_changed` search and original cwd fallback. Legacy v2 restore loads the complete transcript; indexed cwd wins over the header on explicit opens, and without an index the header wins even if the transcript contains `cwd_changed`. [Indexed restore delta](../porting/deltas/indexed-session-restore.json). After such a reopen, `/tree` and `/fork` list only the loaded entries; older branches appear after selecting a retained pre-compaction entry, which loads full history (user-approved 2026-12-08: keep; QA r82).
- [x] The first listing of an unindexed session root writes all missing metadata rows through one control DB connection in one transaction, so indexing thousands of sessions takes seconds, not minutes (QA r69: 3,000 sessions took 17–36 s with one connection per row and 0.15 s batched; `session_manager::first_listing_indexes_thousands_of_sessions_quickly` requires 2,000 sessions within 5 s). `pi sessions archive` refreshes metadata the same way.
- [x] Read-only open accepts an explicit metadata DB for cwd selection: indexed cwd, preceding cwd, header cwd, then process CWD. It does not attach that DB, restore the indexed name, rewrite a legacy transcript, or write metadata rows.
- [x] At completed assistant-message tracking, record the session's current model provider and ID through its manager if a model exists. This applies to tool-only and error answers, not incoming prompts or streaming partials. It supplements explicit model selection and writes only that manager's metadata, not a parent's model or a child snapshot. [Session summary delta](../porting/deltas/session-summary-model.json).
- [x] Session-info scans require the first transcript header to contain a string `id`.
- [x] For an active slice, seed message count, first message, and activity time from indexed whole-session metadata; when no row exists, scan the full transcript before appending or writing metadata. Rebuild this accumulator after loading full branch history.
- [x] Resolve relative session-directory inputs against process CWD for create, open, continue, fork, list, recent lookup, archive/listAll, and indexed path-prefix filtering. For continue selection, use indexed cwd when present, fall back to header cwd without a row, and read selection metadata only when a cwd filter and nonempty control DB path are present. Construct the continued or new manager with the same control DB used for selection, so restore also uses indexed cwd.
- [x] A context read by the original `.jsonl` path uses its `.jsonl.zst` archive when the plain transcript is absent.
- [x] On POSIX, default session-root discovery follows directory links and preserves their alias paths. Broken links and links to files do not hide valid session directories.
- [x] Without a control DB, global listing sorts by descending `modified`. Ties keep Node's directory enumeration order in the default sessions root, then its filename enumeration order within each directory.
- [x] Windows directory junctions: recorded gap under the approved Windows-branch decision (AGENTS.md, 2026-10-22); POSIX behavior above is exact.
- [x] With a control DB, backfill each unindexed non-archived root once before listing. Write only normalized transcript paths absent from metadata, preserve indexed and metadata-only rows, exclude subagents, then mark the root. Return an empty list for no matches; do not rescan a root after it is indexed.
- [x] During first-listing backfill, check normalized transcript paths against existing metadata before reading transcript bodies. Read previously unindexed transcripts to discover missing sessions. Preserve listing results and existing progress counts and notifications.

- [x] Constructor and listing truthiness cases.
- [x] Existing TypeScript-format sessions remain readable, and new and appended records preserve the existing on-disk format, including exact write bytes except for independent IDs, timestamps and the approved assistant key order.

## How it works

- [Whole-module traceability](../porting/traceability/session-manager.md).
- [Exact command/revision ledger](../porting/session-manager-repin-proof.md).
- [Lossless record contract](lossless-content.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — manager, record/context projections, migration, persistence and listing.
- `crates/pi-coding-agent-storage/src/core/session_manager/loading.rs` — current-version restore and preceding-cwd search with the shared `reverse_lines.rs` reader.
- `crates/pi-coding-agent-storage/src/core/readonly_session_manager.rs` — existing isolated read facade and explicit goal mutators; separate coverage row.
- `crates/pi-coding-agent-core/src/core/agent_session.rs` — completed-assistant-message model recording.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/print_mode_wire.rs::persisted_branch_resumes_in_real_rpc_without_inference`: reopening a seeded transcript restores its session, leaf, history and goal state without inference.
- `crates/pi-coding-agent/tests/repin_session_manager.rs::stop_persisting_keeps_the_session_path_and_memory_but_stops_transcript_writes`.
- `crates/pi-coding-agent/tests/repin_session_storage.rs` — cold-root backfill skips indexed transcript bodies.
- `crates/pi-coding-agent/tests/export_terminal.rs` — global prefix export from tied sessions in the default root.
- `very_large_compacted_histories_build_context_entries_iteratively` — full context projection after compaction.
- `crates/pi-coding-agent/tests/session_manager.rs` — traversal, metadata, settings and writes. `part_1::unknown_leaf_falls_back_to_last_entry_and_orphans_stop_walking` covers explicit unknown IDs for the standalone message projection. `part_3::empty_string_leaf_from_jsonl_uses_last_entry_until_leaf_is_reset` covers the manager's entry and message projections after reopening and resetting the leaf.
- `crates/pi-coding-agent-storage/src/core/session_manager/context_memory.rs::compacted_context_skips_unrelated_payloads` — compaction output, pre-compaction thinking level, message identities and the Linux peak RSS limit.
- `crates/pi-coding-agent/tests/lossless_session_manager_io.rs` and `repin_session_storage.rs` — raw UTF-16, archive/stream/inactive-history boundaries, and native index-backfill tests.
- `crates/pi-coding-agent-storage/src/core/session_manager/migration.rs::record_identity_tests::migration_retries_generated_id_collision_and_preserves_raw_payload` — concrete colliding v1 ID samples, distinct migrated IDs, parent chain and lossless record payload.
- `crates/pi-coding-agent/tests/support/runtime_reopen_cwd.rs` — explicit DB open and persisted cwd.
- `crates/pi-coding-agent/tests/indexed_restore.rs::unindexed_open_follows_ancestors_past_the_cutoff_to_the_preceding_cwd`.
- `crates/pi-coding-agent/tests/indexed_restore.rs::unindexed_restore_follows_huge_split_ancestor_to_preceding_cwd` — a large ancestor splits a UTF-8 character across a read boundary. With a truncated final record, read-only restore still selects the preceding cwd and returns exactly the active entries.
- `crates/pi-coding-agent-storage/src/core/session_history/memory_tests.rs::restore_bounds_large_reverse_record_scratch` — unindexed read-only restore crosses a 14 MiB ancestor to recover the preceding cwd, keeps two active entries, and stays below 23 MiB of Linux peak RSS growth. It does not assert elapsed time or scaling.
- `crates/pi-coding-agent/tests/session_manager.rs::empty_session_dir_and_database_options_preserve_constructor_and_listing_results`: child process checks empty options, create/open/read-only/continue/fork/set-file, leading blank header and all listing paths.
- `crates/pi-coding-agent/tests/session_manager.rs::part_4::seeded_session_format_and_native_appends_have_exact_wire_bytes`: append a UUIDv4 entry to a short-ID transcript without changing prior bytes, then reopen and traverse both ID formats.
- `crates/pi-coding-agent/tests/session_manager.rs::part_4::native_new_session_preserves_header_and_message_wire_format`: new user and assistant records have distinct UUIDv4 IDs and retain the record format.

- `crates/pi-coding-agent-storage/src/core/session_manager/persistence.rs::tests::failed_session_append_rolls_back_partial_record` — Linux file-size-limit regression for same-process append rollback and retry.
- `crates/pi-coding-agent/tests/session_export.rs::export_preserves_a_message_whose_id_was_reused_by_a_compaction` — full export retains both entries, keeps the original ID on the compaction, and leaves the source bytes unchanged.

## Known gaps (current cycle)

Windows junction behavior remains unverified on this Linux host.


## Out of scope

Partial append rollback does not guarantee crash recovery, power-loss durability, or safety with concurrent writers. If rollback itself fails, the manager reports both errors and marks the tail for repair on the next append; the Linux regression test does not cover that path or Windows.

Adversarial/wrong-typed records, exceptional OS/runtime faults, numeric extremes and scheduling interleavings follow the approved parity exclusions. Existing lossless carriers remain required. Other modules' algorithms and provider execution are not changed by this row.
