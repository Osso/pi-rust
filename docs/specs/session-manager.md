# Session manager persistence parity

Session management follows `packages/coding-agent/src/core/session-manager.ts` at the [common pin](../porting/source-lock.json). It manages append-only JSONL trees, active context, forks and resume discovery. [Branch and proof map](../porting/traceability/session-manager.md).

## What it must do

- [x] Read TypeScript-created sessions and let TypeScript read native-created and appended records. Preserve entry order, unknown fields, omission versus null, UTF-16 carriers and frozen write bytes. Only independently allocated IDs/clocks differ; native assistant key order follows the existing approved exception.
- [x] Keep setup entries in memory until the first user or assistant message, unless recovery persistence is requested. Use exclusive initial creation. When appending to a loaded transcript, add a newline after a complete unterminated JSONL record or truncate an incomplete final record. If the path is missing, propagate the source `stat` error rather than recreating it. On transcript persistence failure, roll back the appended entry and leaf so later entries still use the last persisted parent.
- [x] `stop_persisting()` keeps the path and in-memory history while preventing later transcript writes.
- [x] Preserve branch, label, compaction and context semantics. When selected ancestry stops before the root or a compaction boundary, load full history before branching, extracting, or forking; keep post-compaction forks on the active slice. Rechain extracted branches after removing labels and remap a compaction boundary that points to a removed label. Branch summaries record the previous leaf as `fromId`. After reopening an active slice, editing a compaction summary rewrites the full persisted transcript and keeps summarized prefixes and inactive branches. Restore the in-memory compaction entry if the rewrite fails. Migrate legacy entries before fork writes and invoke recursive destination mkdir to preserve source errors.
- [x] After compaction, include the full kept path and all later entries, including very large histories.
- [x] If writing a branch summary fails, keep the previous leaf so a later append still uses the persisted parent.
- [x] If relocation moves a transcript with an incomplete final line, move the tail-repair marker too so the next append repairs the destination file.
- [x] Migrate legacy files in frozen mutation/write order; read-only inspection does not rewrite them. Retain the approved v1 generated-ID collision-set fix. Reject custom IDs that end in `.jsonl` or `.jsonl.zst` because those suffixes identify transcript paths.
- [x] Match the verified resume/list/session-info branches: plain-only resume discovery, progress counts, rounded filesystem mtime dates, metadata-authoritative names and settings, archive-aware cross-session goals, and source-visible errors. Relocation preserves bytes and file mode; errors retain their original path/destination fields.
- [x] Open a persisted session using the supplied metadata DB before restoring persisted metadata; a nonempty explicit cwd override then wins in memory without rewriting that row until a metadata setter writes it. [Approved reopen prerequisite](../porting/deltas/reopen-session-cwd.json).
- [x] With an indexed cwd for the opened transcript, current-version restore stops its reverse read after retaining the latest compaction's first kept entry. Without a supplied DB or a matching row, keep the preceding `cwd_changed` search and original cwd fallback. Legacy v2 restore loads the complete transcript; indexed cwd wins over the header on explicit opens, and without an index the header wins even if the transcript contains `cwd_changed`. [Indexed restore delta](../porting/deltas/indexed-session-restore.json).
- [x] Read-only open accepts an explicit metadata DB for cwd selection: indexed cwd, preceding cwd, header cwd, then process CWD. It does not attach that DB, restore the indexed name, rewrite a legacy transcript, or write metadata rows.
- [x] At completed assistant-message tracking, record the session's current model provider and ID through its manager if a model exists. This applies to tool-only and error answers, not incoming prompts or streaming partials. It supplements explicit model selection and writes only that manager's metadata, not a parent's model or a child snapshot. [Session summary delta](../porting/deltas/session-summary-model.json).
- [x] Session-info scans require the first transcript header to contain a string `id`.
- [x] For an active slice, seed message count, first message, and activity time from indexed whole-session metadata; when no row exists, scan the full transcript before appending or writing metadata. Rebuild this accumulator after loading full branch history.
- [x] Resolve relative session-directory inputs against process CWD for create, open, continue, fork, list, recent lookup, archive/listAll, and indexed path-prefix filtering. For continue selection, use indexed cwd when present, fall back to header cwd without a row, and read selection metadata only when a cwd filter and nonempty control DB path are present. Construct the continued or new manager with the same control DB used for selection, so restore also uses indexed cwd.
- [x] A context read by the original `.jsonl` path uses its `.jsonl.zst` archive when the plain transcript is absent.
- [x] On POSIX, default session-root discovery follows directory links and preserves their alias paths. Broken links and links to files do not hide valid session directories.
- [x] Without a control DB, global listing sorts by descending `modified`. Ties keep Node's directory enumeration order in the default sessions root, then its filename enumeration order within each directory.
- [x] Windows directory junctions: recorded gap under the approved Windows-branch decision (AGENTS.md, 2026-10-22); POSIX behavior above is exact.
- [x] Audit all 25 `258073c32` manager source commits and 11 changed manager test files. Behavioral deltas have focused or reciprocal frozen proof; type-only edits preserve runtime behavior.
- [x] With a control DB, backfill each unindexed non-archived root once before listing. Write only normalized transcript paths absent from metadata, preserve indexed and metadata-only rows, exclude subagents, then mark the root. Return an empty list for no matches; do not rescan a root after it is indexed.
- [x] During first-listing backfill, check normalized transcript paths against existing metadata before reading transcript bodies. Read previously unindexed transcripts to discover missing sessions. Preserve listing results and existing progress counts and notifications.

## How it works

- [Whole-module traceability](../porting/traceability/session-manager.md).
- [Exact command/revision ledger](../porting/session-manager-repin-proof.md).
- [Lossless record contract](lossless-content.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — manager, record/context projections, migration, persistence and listing.
- `crates/pi-coding-agent-storage/src/core/readonly_session_manager.rs` — existing isolated read facade and explicit goal mutators; separate coverage row.
- `crates/pi-coding-agent-core/src/core/agent_session.rs` — completed-assistant-message model recording.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/repin_session_manager.rs` — current frozen reciprocal lifecycle, migrations, discovery, errors, relocation, first-message persistence, append rollback, trailing-line repair, stopped writes, active-slice metadata, indexed directory scope, metadata-cwd continue selection, default-root symlink discovery, reopened compaction-summary rewrite, ancestry reload, fork selection/migration, branch-summary source, branch-summary write-failure rollback, relative-directory lifecycle, relocated-tail repair, and extracted compaction-boundary repair.
- `crates/pi-coding-agent/tests/repin_session_storage.rs` — archive-aware context reads by the original path and backfill rejection of a header without a string ID.
- `crates/pi-coding-agent/tests/export_terminal.rs` — global prefix export from tied sessions in the default root.
- `very_large_compacted_histories_build_context_entries_iteratively` — full context projection after compaction.
- `crates/pi-coding-agent/tests/session_manager.rs` and `differential_session_manager.rs` — traversal, metadata, settings, caps, writes and source comparisons.
- `crates/pi-coding-agent/tests/session_manager_truthiness.rs`, `lossless_session_manager_io.rs` and `repin_session_storage.rs` — truthiness, raw UTF-16, archive/stream/inactive-history boundaries, and native index-backfill proofs.
- `record_identity_tests` in the manager module — locked v1 collision delta versus frozen discrepancy.
- `crates/pi-coding-agent/tests/support/runtime_reopen_cwd.rs` — explicit DB open and reciprocal persisted cwd against the approved delta.
- `crates/pi-coding-agent/tests/indexed_restore.rs` — indexed writable/read-only/continue restore against `fd5a8c9aa`, bounded actual read bytes, row absence/no DB fallback, exact legacy migration and reciprocal persisted entries/metadata.
- `crates/pi-coding-agent/tests/server_remote.rs` and `agent_session.rs` — actual answer-time model metadata, source/native shared rows and the post-answer restriction baseline.

## Known gaps (current cycle)

The whole `258073c32` manager audit and all six `e731bb033` source deltas are closed. Windows junction behavior remains unverified on this Linux host. The pinned source CLI relative-path test cannot start because `@earendil-works/pi-ai/dist/index.js` is missing; frozen manager-oracle tests cover the same path behavior. Final merge-train integration acceptance belongs to the parent.

## Out of scope

Adversarial/wrong-typed records, exceptional OS/runtime faults, numeric extremes and scheduling interleavings follow the approved parity exclusions. Existing lossless carriers remain required. Other modules' algorithms and provider execution are not changed by this row.
