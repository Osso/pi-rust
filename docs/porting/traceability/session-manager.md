# coding-agent session-manager traceability

## Context projection at `b06c9c3a7`

[Requirements](../../specs/session-manager.md#what-it-must-do). The manager builds all three projections from the same borrowed ancestry using its existing entry index. It does not clone the loaded entry list first. The standalone slice helpers still build a temporary index. Context selection is separate from `branch_from_leaf`: an unresolved selection starts context at the last loaded session entry, but a reset leaf starts no path.

| Boundary | Test assertions inspected in source |
|---|---|
| Compaction and identity | `core::session_manager::context_memory::compacted_context_skips_unrelated_payloads` checks that the entry projection contains only the compaction and kept message, the message projection preserves the kept question and the earlier `high` thinking level, and the stored message identity remains stable and maps to its entry. The generated summary identity changes on each projection. |
| Linux memory | The same test measures peak RSS growth in a fresh test process after it creates 16 inactive and 16 summarized custom entries with 8,192 numbers each. The combined calls to all three manager projections must add less than 4 MiB to that peak. This is a fixture limit, not a general memory bound. |
| Leaf selection | `session_manager::part_3::empty_string_leaf_from_jsonl_uses_last_entry_until_leaf_is_reset` checks manager entries and messages after reopening a transcript with an empty-string leaf ID, then after reset. `session_manager::part_1::unknown_leaf_falls_back_to_last_entry_and_orphans_stop_walking` checks unknown IDs and missing parents in the standalone message projection. |

## Default-root listing ties at `0da55c1d3`

| Pinned branch | Behavior and proof |
|---|---|
| `getDefaultSessionDirPath` (`session-manager.ts:569–580`) | VERIFIED: The generated `pi--` and `pi-rust--` suffixes do not reverse when sorted as full paths. `pi--` and `pi---rust--` do: `/` sorts after `-` in the joined paths. |
| `listDefaultSessionRoot` and `buildSessionInfosWithConcurrency` (`session-manager.ts:792–915`) | VERIFIED: The source visits each directory in root `readdir` order and reads its filenames in `readdir` order. It stores loaded results by original index and stably sorts by descending `modified`. On a private root with equal message timestamps and file mtimes, `listAll` returned IDs ending in 2, 3, 1 even when the first candidate's load was held until the other two finished. Rust compares path components before its existing stable `modified` sort. |
| Global prefix lookup in `exportTerminalHistory` (`main.ts:285–304,822–852`) | VERIFIED: From a directory with no local sessions, the frozen CLI exported `First file in pi` for prefix `019b76da`. `terminal_export_global_prefix_breaks_timestamp_ties_by_directory_then_file` failed before the fix by exporting `Other project` and passed after it. The fixed CLI matched the frozen exit status, stderr, and stdout bytes on the same fixture. |

The custom-directory and indexed query sort paths did not change.

## Approved indexed restore delta 74e6bea00 + fd5a8c9aa (2026-12-01)

VERIFIED: the runtime files at locked `fd5a8c9aa` have the same indexed-restore implementation as `74e6bea00`. All three remaining behavior gaps are closed. The [delta ledger](../deltas/indexed-session-restore.json) records the exact live source selection, actual read counts, RED/GREEN results and reciprocal persistence proof.

| Source branch | Native behavior and proof (`indexed_restore`) |
|---|---|
| `setSessionFile` → indexed row → `readCurrentVersionSessionEntries` | Retain the first kept entry, then stop the reverse read without searching for preceding cwd. Writable open with/without a nonempty override reads less than half of the 8 MiB fixture; header, active records, lossless UTF-16 fields and indexed name remain exact. |
| `openReadOnly(path, dir, controlDbPath?)` | `open_read_only_with_control_db` queries cwd for the resolved transcript; no attached DB/name or persisted writes. Indexed restore is bounded; the existing two-argument API still supplies no DB. |
| `continueRecent` | The same resolved default control DB reaches both selection and construction, including the new-session branch. Indexed continuation is bounded and restores metadata rather than using the older cwd change. |
| Missing indexed row or no supplied DB | Reverse-read old ancestors until preceding cwd is found or input is exhausted; current-version header fallback and active slice unchanged. The source/native tests measure unbounded reads on the same large fixtures. |
| Legacy v2 with `cwd_changed` (`fd5a8c9aa`) | Full history retained; explicit opens prefer the row, otherwise the header. Read-only migrates in memory only; writable migration bytes match the source, and the source reopens native output. |

VERIFIED: on the indexed active slice, the source reads native-appended JSONL bytes including unpaired UTF-16 text and the updated whole-session SQLite row (message count grows from 3 to 4, original first message and cwd remain). The cutoff does not change any file format or the no-index context/fork loader behavior.

## Reopen prerequisite for approved ebf931b92 (2026-12-01)

VERIFIED: `74e6bea00` adds the optional metadata DB at construction. Native `open_with_control_db` initializes that path before `set_session_file` restores indexed cwd/name/subagent metadata, then applies the nonempty explicit cwd override. Existing three-argument `open` calls delegate with no DB, matching the common pin. Constructor support was ported with reopened runtime sessions; the remaining indexed-restore branches are covered by the delta above. The later `e00158e30` load-helper refactoring is not part of either delta.

VERIFIED: `runtime_reopen_cwd::exact_delta_reopens_persisted_cwd_and_control_db_bidirectionally` proves open reads the approved source-written DB/transcript and the approved source reads Rust's new persisted cwd. The common pin and other manager operations remain unchanged. [Delta lock and proof](../deltas/reopen-session-cwd.json); [runtime branch matrix](agent-session-runtime.md#approved-post-pin-delta-ebf931b92-2026-12-01).

## Whole re-pin audit at 258073c32 (2026-11-24, closed)

All 25 source commits in `4f9e6f8a4..258073c32` that touch `session-manager.ts` are mapped below. Changed behavioral tests have native or reciprocal frozen proof; type-only assertion/helper edits have no runtime counterpart. No common-pin realistic-input manager gap remains. Windows junction behavior remains `UNVERIFIED-host` on Linux.

| Source group | Pinned behavior and changed tests | Native proof |
|---|---|---|
| `f81b71ba9`, `fab563bef`, `67cdeaa4f` | Keep all pre-compaction messages; remove the old byte cap/orphan pruning; type-safe tree/index guards | `retains_full_kept_messages_over_the_removed_byte_cap`, context/tree differentials; guard-only edits preserve dense valid-input outputs |
| `c8d96ead1`, `9f4d9b564`, `4dfd0739b` | First user/assistant persists; failed writes roll back memory; complete/partial final-line repair; open-only reads do not mutate | six focused persistence tests, including frozen/native open-only byte checks; file-operation and partial-trailing-line scenarios |
| `c4415cc52`, `7b1b276a0`, `17f9a5b47`, `c0ecb1330`, `f646af8a5`, `8a6292acc`, `c0cfb2ac6`, `b2769e540`, `c5eee051a` | Full ancestry only outside the active slice; fork cutoff selection; legacy fork migration; compaction-boundary repair; previous-leaf branch summary; transcript-suffix ID rejection | branch/extract/fork/legacy/summary/ID tests; all three added active-slice-load cases and migration/tree regressions |
| `5e44c5d3d`, `1bfd0ce65`, `63379515e`, `e489fa7cf`, `1cf66cb05` | One-time root backfill; normalized list scopes; metadata-cwd continuation/header fallback; POSIX symlink discovery | `repin_session_storage` backfill proofs, directory/continue/symlink reciprocal tests; added session-scope cases |
| `f5985d079`, `fc240de23` | Whole-session active-slice metadata; full persisted rewrite after reopened compaction-summary edit | indexed/no-index/extension/full-history metadata matrix; complete-record reopen rewrite and rollback proof |
| `186a576ea`, `c4415cc52`, `f5985d079` | Reverse scan, file reader and info accumulator extractions | existing scanner/loader/info differential and storage tests; extraction-only changes |
| `91f3a0265`, `b6490df69` | Revision-aware names; stop transcript writes before deletion | reciprocal name revision tests; stopped-write/close-transcript tests and the real RPC parent/child deletion process proof |

Current verification: `repin_session_manager` 32/32, `differential_session_manager` 9/9, truthiness matrix 1/1 (14 source sites), lossless manager I/O 6/6, storage library 14/14, and the strengthened tail/open-only case 1/1. Exact commands and artifacts are in the [proof ledger](../session-manager-repin-proof.md#storage6-whole-re-pin-closure-2026-11-24). The historical baseline and bounded sections below remain evidence for their original scope, not open work.

## Session-name revision write delta (91f3a0265)

`setSessionName(name, expectedRevision?)` returns `{name, hasStoredValue, written, revision}`. With a persisted target it writes a metadata snapshot, calls the revision-aware storage writer, and adopts the returned name state. Without a persisted target, a supplied revision returns `written: false` without changing the current name; an omitted revision updates in-memory state.

Proof: `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates` compares native and frozen DB writes, including a stale snapshot, stale writer, accepted revision and clear. `repin_control_sessions::in_memory_session_name_rejects_revision_checked_writes_without_mutating_state` covers the in-memory branch; the stale AgentSession event proof is in [AgentSession traceability](agent-session.md#session-names-v15-store-and-revision-write-delta-91f3a0265).

## Whole-module audit at 4f9e6f8a4 (2026-10-25, closed)

[Contract](../../specs/session-manager.md) · [Exact proof ledger](../session-manager-repin-proof.md). All exports and realistic branches of the 2430-line common-pin module were audited against the current native module. This section supersedes historical partial/blocker statements below for this module only; it does not promote downstream provider or full-port acceptance.

| Frozen lines / exact capability | Current proof |
|---|---|
| 61–266 constants, all header/options/base/message/thinking/model/compaction/branch/custom/custom-message/label/session-info/context/settings/info/tree interfaces, SessionEntry/FileEntry unions, ReadonlySessionManager alias; 268–388 identity validation, ID generation, v1/v2 migration, parse/latest-compaction | `differential_session_manager` exact entry serialization/parse/migration, `reciprocal_legacy_file_migration_rewrites_exact_frozen_bytes`, raw-record/io fixtures and deterministic `record_identity_tests` versus frozen plus locked collision delta. Existing readonly facade tests pass with the changed SharedSessionManager setup. |
| 390–672 path/index/settings, all context projections, binary-search UTF-16 caps, leading tool-result removal, latest compaction and kept-entry selection, default path creation (4f9e6f8a4 baseline) | Existing context/compaction/orphan/settings tests; exact differential context and lossless provider payload/UTF-16 fixtures; reciprocal lifecycle; default-directory existing-path RED/GREEN. At 258073c32, the byte cap, truncation, and leading-tool-result removal are deleted upstream and in Rust; see re-pin delta below. |
| 675–1141 reverse/forward/header/context loads, active/inactive tree fallback, trailing versus interior malformed records, missing parents/kept IDs, preceding cwd, archive spooling, recent discovery, streamed info/count/activity/first prompt | Current 30-case storage integration, six raw manager-IO cases, active-slice/cwd/header tests, new reciprocal info/list/continue and rounded-mtime tie tests. Recent lookup now returns Result only for the same pre-catch path errors; scan failures still return no result. |
| 1143–1740 metadata conversion/scoping/cache/resident/subagent exclusion, listing counts, constructor/set-file/new-session/index/write/relocate, all goal/model/thinking/sandbox/name operations and persistence transitions | Existing real SQLite metadata/relocation/name/empty-path cases plus 14 new source cases. Corrections: original Node FS/path/control errors; append recreation; empty DB sandbox guard; assignment-before-archive-guard; archive goal resolution; exclusive copy mode/path/dest. Filesystem operations have direct byte/state/error assertions, not source-shape assertions. |
| 1742–2430 every append/get/read/tree/branch/reset/summary/extract constructor/fork/list/listArchived/listAll path and overload | Existing tree/labels/custom/branch/fork/list fixtures; source reciprocal lifecycle with exact write-byte comparison, regenerated branch labels, all/none/selected fork, actual TS rereads of Rust files, v1/v2 rewrite/readback, explicit info, list/listAll progress and continue/open. Truthiness matrix is current. |

## Re-pin delta: uncapped kept context (2026-11-23)

The 258073c32 source removes `MAX_KEPT_PRE_COMPACTION_BYTES`, `buildCappedKeptMessages`, message truncation, and leading-tool-result removal. `build_compacted_context_messages` now projects every kept entry. `session_manager::retains_full_kept_messages_over_the_removed_byte_cap` verifies that a 25,000-character tool-call message and its result remain in context.

## Current-pin custom-root backfill (2026-11-24)

**VERIFIED:** `5e44c5d3d` adds `session-index-backfill.ts`, changes empty `listResumeSessionMetadata` results to `[]`, and makes non-archived `SessionManager.list`/`listAll` backfill the selected root before querying the index. The helper returns when the root marker exists; otherwise it scans, normalizes transcript paths, writes only paths absent from existing metadata, and marks the root after writes. Archived listing does not backfill.

**VERIFIED:** the changed source tests in `session-manager/file-operations.test.ts` are “backfills transcripts missing from a nonempty index once, then lists only the index,” “lists from sqlite metadata even when metadata paths do not match session files,” and “backfills an unindexed main session without exposing indexed subagent sessions.” `session-selector-path-delete.test.ts` now waits for the visible loading state because first-use index work performs real file I/O.

**RED:** the previous Rust query returned `None` where the pinned source returned `[]` (`/tmp/pi-rust-repin2/storage5/empty-resume-red.log`). The earlier `listing_backfills_an_unindexed_custom_root_before_scoped_query` called TypeScript first on the same DB, so it did not exercise native backfill. The corrected test uses separate source/native DBs and fails when native listing omits an unindexed transcript despite existing metadata (`/tmp/pi-rust-repin2/storage5/native-root-backfill-red.log`).

**VERIFIED (2026-11-24):** Rust now returns a vector for resume queries and calls `backfill_session_index` from non-archived `SessionManager::list`/`list_all`. `repin_session_storage` passes 33/33 (`/tmp/pi-rust-repin2/storage5/session-storage-backfill-postcommit.log`): `listing_backfills_native_unindexed_custom_root_before_scoped_query` covers existing/missing transcript paths, metadata preservation, subagent exclusion and no rescan; `listing_backfills_root_when_metadata_has_no_matching_rows` covers an index populated only by another root. The direct empty-query differential passes 1/1 (`/tmp/pi-rust-repin2/storage5/empty-resume-postcommit.log`). The `session-index-backfill` row is closed; the full `session-manager.ts` row is closed by the whole re-pin audit above.

**Verified 2026-12-03:** `repin_session_storage::cold_root_backfill_skips_indexed_transcript_bodies` measured 9,165,024 bytes read before `24bf43389` and 824,795 after it with an 8 MiB indexed transcript. The custom-root test also checks discovery of the missing transcript, all five progress notifications, root-marker timing, and preservation of existing and concurrently added metadata. The default-root path uses the same filter; it was audited, not measured.

**VERIFIED (2026-12-03):** With one already-indexed transcript and 20,000 metadata rows for another root, `59c5b3ca8` reduced median debug CLI lookup time from 89.9 to 62.7 ms (five samples per binary, same private DB, root marker cleared before each lookup). Every lookup reported the same missing session and restored the root marker. The metadata count was 20,001 before and after the run. Scans with missing transcripts still reread the path index before writing. This measures a cold index marker, not a cold OS cache or Desktop attach latency.

**VERIFIED (2026-12-03):** `custom_root_backfill_writes_in_scan_order_and_lists_newest_first` compares two transcripts against the frozen runtime. Both list newest first (`b`, `a`). Before the fix, Rust also inserted the SQLite rows in that order; TypeScript inserted them in directory scan order (`a`, `b`). The custom-directory scanner now leaves display sorting to the listing callers. The fixture uses `Ａ.jsonl` and `😀.jsonl`: the POSIX directory scan compares filename bytes, not UTF-16 units. Sorting native names before conversion preserves the oracle's insertion order. The default-root scanner is unchanged.

## Re-pin delta: append persistence lifecycle (2026-11-24)

**VERIFIED:** Source commits `c8d96ead1`, `9f4d9b564`, and `4dfd0739b` persist the first user or assistant message, roll back an appended in-memory entry and leaf when transcript persistence fails, and repair a loaded transcript's final line before its first append. A valid unterminated JSON record gets a newline; an incomplete tail is truncated. If the path has been removed, the `stat` error propagates instead of recreating the file.

**VERIFIED:** The pinned tests `session-manager/file-operations.test.ts` cover the first user prompt and rollback after append or initial file-creation errors. Rust tests in `repin_session_manager.rs` compare source and native persistence state/error behavior, cover valid and partial final lines, removed paths, and stopped writes; exact commands and logs are in the [current-pin proof ledger](../session-manager-repin-proof.md).

**VERIFIED:** Rust implements these lifecycle behaviors in `session_manager.rs`; all six focused persistence tests pass.

## Re-pin delta: branch and fork ancestry (2026-11-24)

**VERIFIED:** Source commits `c4415cc52` and `7b1b276a0` restore missing branch ancestry; `17f9a5b47`, `c0ecb1330`, and `f646af8a5` load selected fork history only when its path leaves the active slice and keep post-compaction forks on that slice; `8a6292acc` migrates legacy entries before fork writes; `c0cfb2ac6` preserves the compaction boundary; `b2769e540` records the prior leaf in branch summaries; and `c5eee051a` rejects transcript-like IDs. Commit `17f9a5b47` also makes fork destination mkdir unconditional and recursive. Extraction remaps `firstKeptEntryId` when it points to a removed label.

**VERIFIED:** Changed pinned tests include `active-slice-load.test.ts` cases “loads the summarized ancestors when branching to an entry kept by compaction,” “forks the path to an entry before the compaction cutoff,” and “forks the full path to a retained entry whose ancestors precede the compaction cutoff”; `migration.test.ts` “migrates v1 entries so every message stays in the fork”; `tree-traversal.test.ts` “inserts branch summary with the source and destination and advances leaf”; and `custom-session-id.test.ts` “rejects invalid custom session ids” with `.jsonl` and `.jsonl.zst` suffixes.

**VERIFIED:** Rust implements these cases in `session_manager.rs`. Source-backed tests cover ancestry reload for branch and extraction, selected fork paths before/after compaction, legacy migration, compaction-boundary remapping, previous-leaf branch summaries, filename suffix rejection, and the recursive-mkdir error boundary. Exact commands and logs are in the [current-pin proof ledger](../session-manager-repin-proof.md).

**VERIFIED:** The full `session-manager.ts` coverage row is closed by the whole re-pin audit above.

## Re-pin delta: directory scope and continue selection (2026-11-24)

**VERIFIED:** Source commit `1bfd0ce65` normalizes indexed session-directory prefixes with `join(normalizePath(dir))`; the changed tests exercise relative and absolute noncanonical paths for list, listAll, and listArchived. Commits `63379515e` and `e489fa7cf` make `continueRecent` use the default control DB for cwd selection, prefer indexed metadata cwd over header cwd, fall back to the header when no row exists, and skip metadata reads when there is no cwd filter or the DB path is empty.

**RED:** The indexed relative directory query returned no row where the frozen source returned one (`/tmp/pi-rust-repin2/storage5/session-directory-scope-diagnostic.log`).

**VERIFIED:** Rust normalizes the prefix with Node `path.join` semantics. `continue_recent` passes the default control DB path to `find_most_recent_session`; that scan reads metadata only for a resolved cwd filter and uses header cwd when no row exists. Reciprocal tests pass relative/absolute list and archive scopes, indexed-cwd selection with and without a `cwd_changed` entry, header fallback, and the invalid-DB no-filter boundary (`/tmp/pi-rust-repin2/storage5/session-directory-scope-green.log`, `continue-session-cwd.log`, `continue-cwd-changed-entry.log`, `recent-session-metadata-guard.log`). The full manager row is closed by the whole re-pin audit above.

## Re-pin delta: symlinked default session discovery (2026-11-24)

**VERIFIED:** Source commit `1cf66cb05` makes default-root discovery scan ordinary directories and symlinks. The changed regression tests require the returned session path to retain the symlink alias, ignore a broken directory link without losing valid sessions, and ignore a symlink to a file on POSIX.

**RED:** The frozen source returned the linked session and the ordinary session; Rust returned only the ordinary session (`/tmp/pi-rust-repin2/storage5/default-session-symlink-red.log`).

**VERIFIED:** Rust now scans directory entries whose type is a directory or symlink. The source-backed POSIX test verifies alias-path preservation, broken-link isolation, and file-link exclusion (`/tmp/pi-rust-repin2/storage5/default-session-symlink-green.log`). **UNVERIFIED:** the source Windows junction branch was not run on this Linux host.

## Re-pin delta: compaction-summary rewrite after reopen (2026-11-24)

**VERIFIED:** Source commit `fc240de23` adds `_persistedEntriesWith` for a flushed, persisted session. `updateCompactionSummary` reads the complete transcript, replaces the matching entry, and rewrites all records. The changed test, “keeps the summarized prefix and inactive branches on disk when editing after reopening,” compares the complete entry list before and after the update.

**RED:** The Rust active-slice rewrite kept only 6 of the 10 transcript records, dropping the summarized prefix and inactive branch (`/tmp/pi-rust-repin2/storage5/reopened-compaction-summary-red.log`).

**VERIFIED:** Rust now reads the full persisted transcript for this case, replaces matching entries without changing active in-memory history, and restores the prior entry on rewrite failure. The source-backed reopen test compares every transcript record, preserves the leaf, and verifies the edited summary (`/tmp/pi-rust-repin2/storage5/reopened-compaction-summary-green.log`).

## Re-pin delta: active-slice metadata (2026-11-24)

**VERIFIED:** Source commit `f5985d079` adds `session-info-accumulator.ts` and makes active-slice appends use indexed whole-session metadata when available, or load the full transcript when it is not. The accumulator keeps whole-session message count, first user message, and latest activity time. A full-history reload clears the cached accumulator. The source tests cover an existing index row, no index row, extension-only first messages, and a branch back to an older entry.

**RED:** Before the port, the active-slice reciprocal test wrote 6 messages to the index where the frozen source wrote 10 (`/tmp/pi-rust-repin2/storage5/active-slice-metadata-red.log`).

**VERIFIED:** Rust now seeds and caches the accumulator before appending, updates it only after transcript persistence succeeds, and resets it when the manager rebuilds its entry index. The source-backed test passes all three seed/extension combinations and the full-history branch case (`/tmp/pi-rust-repin2/storage5/active-slice-metadata-green.log`). The helper’s active-slice behavior is audited below; the full manager row is closed by the whole re-pin audit above.

## Re-pin delta: tree guards, type-check adjustments, and stop-before-delete (2026-11-24)

**VERIFIED:** Source commit `fab563bef` replaces non-null assertions with guards in tree lookup, iterative stack traversal, and label timestamp collection. The source builds the node map from the same entries before linking; the stack pop occurs only while its length is positive; and valid label/timestamp pairs are inserted together. Rust builds its tree from entry positions and uses optional label lookup, so the guards do not change outputs for well-formed sessions. Missing or inconsistent internal map state is outside the realistic-input matrix.

**VERIFIED:** Source commit `67cdeaa4f` replaces reverse indexing and prefix loops with `reverse()`/`slice()` forms and adds a header guard for `noUncheckedIndexedAccess`. For dense entry arrays and valid compaction positions, Rust's `.iter().rev()`, `.take()`, and first-entry validation produce the same results. The source commit changed no session-manager tests.

**VERIFIED:** Source commit `b6490df69` adds `stopPersisting()` and `AgentSession.closeTranscript()`: disable inbound coordination, wait for current turn-start and mailbox-drain work, then stop transcript writes before quit-time deletion. Rust maps this to `SessionManager::stop_persisting`, `AgentSession::close_transcript`, and the quit callback. Current post-merge tests pass 1/1 each for stopped writes, close-transcript persistence, archive deletion waiting for close, and closing child state before quit. Logs: `/tmp/pi-rust-repin2/storage5/{manager-stop-persisting-post-merge,agent-session-close-transcript-post-merge,session-archive-close-wait-post-merge,session-archive-close-child-post-merge}.log`.

**VERIFIED:** The separate parent/child deletion process assertion now passes in `session_delete_process::rpc_delete_closes_pending_child_deletes_transcripts_and_exits_process`; the `session-delete.ts` row is closed. The known Node `ENOEXEC` host limitation remains unchanged.

## Re-pin delta: transcript and metadata helper modules (2026-11-24)

**VERIFIED:** Source commit `c4415cc52` moves `parseSessionEntryLine` and `loadEntriesFromFile` into `session-file-reader.ts` without changing their bodies. Rust keeps those functions as `parse_session_entry_line` and `load_entries_from_file` in `session_manager.rs`. Existing exact-entry and cross-implementation readback tests cover this mapping.

**VERIFIED:** Source commit `186a576ea` moves the current-version reverse scanner into `session-reverse-scan.ts`; it changes file ownership, not scan behavior. At that re-pin, Rust kept the scanner in `session_manager.rs`. In `4e9fa30ef`, current-version loading in `session_manager/loading.rs` uses the shared byte reader in `reverse_lines.rs`; see the [current contract](../../specs/session-manager.md). The active-slice ancestry/cutoff, preceding-cwd, malformed-tail, and broken-chain cases remain covered by the source-backed manager tests.

**VERIFIED:** Source commit `f5985d079` extracts the session-info fold into `session-info-accumulator.ts` and adds whole-session metadata seeding. Rust implements message counting, first non-extension user text, activity timestamps, final info values, metadata seeding, full-file fallback, and cache reset after full-history reload. `active_slice_metadata_uses_whole_history_or_indexed_values_like_frozen` compares frozen/native rows for no seed, seeded metadata, extension-only first messages, and branching back to full history; it is included in `repin_session_manager` 32/32 (`/tmp/pi-rust-repin2/storage5/repin-session-manager-green.log`).

**VERIFIED:** The `session-file-reader.ts`, `session-reverse-scan.ts`, `session-info-accumulator.ts`, `session-manager.ts`, and `session-directory.ts` coverage rows are closed for their pinned behavior and realistic file/metadata inputs.

Frozen discrepancies retained: leading blank header probe retains process cwd; missing/empty explicit files regenerate identity; frozen v1 collision Set omission is replaced only by the locked approved fix. Native-created AssistantMessages retain the approved fixed key order; imported records retain their original order. User-approved owned-return semantics remain; no built-in consumer was found to depend on manager getter mutation.

Gap: adversarial/wrong-typed records, exceptional OS/fd/runtime faults, numeric extremes, cyclic/duplicate pathological trees and independent async/progress scheduling follow the current parity exclusions; no new carrier, fallback or fault-hunting was added.

AssistantMessage key-order deviation2026-10-23 ([AGENTS.md](../../../AGENTS.md):40): newly native-created assistants persist in the native fixed serializer order, with exact values/presence; frozen order varies by construction site. This does not waive raw TS-written records, whose key order remains exact. The timeout RPC process test compares actual newly written aborted records semantically and round-trips the actual TS-written aborted line byte-exactly (q15-thinking-timeout-rpc-persistence-approved-green.log). Other entry/JSON ordering contracts below remain unchanged.

Historical baseline: `packages/coding-agent/src/core/session-manager.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`. Current target is the [common source lock](../source-lock.json); only the explicitly recorded frozen4f9 deltas below have renewed bounded evidence, not the entire historical matrix.

## Shared native process cwd source (2026-10-23)

`current_cwd` now uses the [shared Node process authority](process-cwd.md) through paths::process_cwd and retains PathError→ConfigError→SessionManagerError sources. The former `.message` projection lost ENOENT/errno/uv_cwd metadata in a cold deleted directory; genuine frozen/source process RED→GREEN covers that boundary. Native now reads cwd directly after each deletion, including a warmed directory; Node's cached previous-path behavior is an approved gap. Broader resolve/normalize error projections are not accepted by this bounded helper proof.

## Common-pin truthiness audit (2026-10-23)

Bounded renewal at the [common pin](../source-lock.json), supporting the [session cwd re-port](session-cwd.md). This is not whole-module acceptance. `tests/session_manager_truthiness.rs` compares 14 real-filesystem cases against `oracle/session-manager-truthiness-oracle.mts`, which invokes the unmodified source methods.

| Frozen site | Correction / retained distinction | Proof |
|---|---|---|
| create/open/continueRecent/forkFrom/list sessionDir truthiness | empty strings choose the frozen default/parent directory; list's default path lookup does not create a directory | independent create/open/continue/fork/list REDs; constructed directory, actual continued ID, written fork and listing contents; missing-root listing checks no mkdir |
| listAll custom directory after normalization | normalized empty string follows default-root listing | actual default-root fixture returned instead of empty list, RED/GREEN |
| listArchived control-db and directory truthiness | empty DB returns before invalid directory normalization; empty directory leaves metadata unscoped | invalid file-URL directory + empty DB RED/GREEN |
| findMostRecentSession optional cwd | empty cwd does not enable filtering | unrelated actual process cwd versus stored fixture cwd, RED/GREEN |
| listMetadataSessions/cacheSessionMetadata/excludeKnownSubagentSessions | empty DB skips scope resolution/database work like frozen | public real-filesystem listing with empty DB retained in matrix; shared lower DB layer already tolerated empty paths, so no independent helper-only RED is claimed |
| open post-constructor cwdOverride | empty value does not perform the frozen truthy-only second assignment | empty selected cwd and reopen metadata differential; constructor nullish selection remains distinct |
| forkFrom fromEntryId | empty string copies all history, not only the latest branch path | two independent root branches: native formerly copied only entry-two, frozen copied both; RED/GREEN |
| setSessionFile precedingCwd | apply only truthy preceding cwd; delete native header-cwd fallback | direct setter RED preserves original cwd against a different header cwd; removing fallback also restores empty-override behavior |
| intentionally non-truthy sites | openReadOnly sessionDir uses nullish presence; id validates even empty; filterCwd keeps original !==undefined test; subagentName trim and metadata cwdOverride already matched | read-only empty-directory control case; existing ID/subagent/metadata tests retained; no blanket Some-to-truthy rewrite |

Logs: `session-manager-truthiness-{red,branched-red,green}.log`, `session-manager-set-file-cwd-red.log`, `session-manager-leading-blank-green.log` under `/tmp/pi-rust-repin-lossless-interactive/`. The development run records 48 existing tests GREEN plus one obsolete leading-blank cwd assertion; its corrected frozen expectation passed separately, without removing an assertion or rerunning the unchanged 48 tests.

**Frozen discrepancy classified: preserve for parity.** A leading-blank file is accepted by the full loader, but the initial first-physical-line header probe returns no header; open therefore retains process cwd rather than the later header cwd. `open-leading-blank` in the real-source matrix establishes this behavior. The old native fallback and old `reads_files_and_headers` expectation silently adopted the later header cwd; both are reconciled to the frozen behavior. No source delta is introduced.

Rust module: `crates/pi-coding-agent-storage/src/core/session_manager.rs`.
Focused tests: `crates/pi-coding-agent/tests/session_manager.rs` (39).
Differential: `crates/pi-coding-agent/tests/differential_session_manager.rs` (9) against `oracle/session-manager-oracle.ts`, requests `41000..=41070`.

The session file is the shared contract with TypeScript Pi. Request `41000` proves byte-identical serialization of every entry shape (including omitted optional fields, `parentId: null`, legacy `firstKeptEntryIndex`, unknown entry types, and multibyte content). Requests `41001..=41013` compare parsed entries, context messages, headers, and loaded entries as exact JSON strings in source order (the oracle performs no sorting or canonicalization). Requests `41020..=41030` prove cross-implementation reads: TS writes → Rust reads, Rust writes → TS reads, and Rust appends that TS reads back. Request `41060..=41062` proves interleaved TS/Rust appends on one file. The migration differential substitutes only the randomly generated ids in place, then compares exact serialized strings.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `CURRENT_SESSION_VERSION` | `3` | `CURRENT_SESSION_VERSION`; header writes in `persists_only_after_the_first_assistant_message`, differential `41000` |
| `MAX_KEPT_PRE_COMPACTION_BYTES` | `20_000` | `MAX_KEPT_PRE_COMPACTION_BYTES`; capped suffix cases in `drops_orphaned_tool_results_from_capped_pre_compaction_suffix` |
| `SessionHeader` | `type:"session"`, optional `version`/`parentSession`, `id`, `timestamp`, `cwd` | `SessionHeader`; missing optional fields are omitted (`41000`) |
| `NewSessionOptions` | optional id/parentSession, subagent flags | `NewSessionOptions`; `custom_session_ids_round_trip`, fork cases |
| Entry interfaces (`message`, `thinking_level_change`, `model_change`, `compaction`, `branch_summary`, `custom`, `custom_message`, `label`, `session_info`) | camelCase wire records with exact field order and omitted `undefined` | `KnownSessionEntry` + per-entry structs; differential `41000` byte comparison |
| `SessionEntry` / `FileEntry` | known entries plus preserved unknown shapes | `SessionEntry::{Known,Unknown}` / `FileEntry::{Header,Entry}`; unknown fixture in `41000` |
| `SessionContext` | `{messages, thinkingLevel, model}` | `SessionContext`; `builds_context_without_compaction` |
| `SessionInfo` | path/id/cwd/name/archived/parent/created/modified/counts/firstMessage only | `SessionInfo` (`created`/`modified` are epoch ms); `session_info_listing_uses_message_timestamps_and_skips_extension_prompts` |
| `SessionTreeNode` | entry/children/label/labelTimestamp | `SessionTreeNode`; `tree_traversal_and_branching`, `labels_and_tree_nodes` |
| `assertValidSessionId` | anchored `[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?` | `assert_valid_session_id`; `validates_session_ids` |
| `migrateSessionEntries` | v1→v2 id/parent chain + `firstKeptEntryIndex`; v2→v3 `hookMessage`→`custom` | `migrate_session_entries`; `migrates_v1_entries_and_is_idempotent`, differential `41050` |
| `parseSessionEntries` | trim, skip blank/malformed lines | `parse_session_entries`; `parses_entries_skipping_malformed_lines`, differential `41001` |
| `getLatestCompactionEntry` | last compaction in list | `get_latest_compaction_entry`; exercised by context builds |
| `sessionEntryToContextMessages` | message/custom_message/branch_summary/compaction projections; missing content array normalized | `session_entry_to_context_messages`; differential `41002..=41003` |
| `buildContextEntries` | leaf path, latest compaction, kept entries from `firstKeptEntryId` | `build_context_entries`; `builds_compacted_context_with_summary_and_kept_messages`, differential `41002..=41003` |
| `buildSessionContext` | path settings, capped kept messages, branch summaries | `build_session_context`; compaction/branch/orphan tests, differential `41002..=41003` |
| `getDefaultSessionDir` / `getDefaultSessionDirPath` | `--<cwd with /\\: → ->--` under `<agentDir>/sessions` | `get_default_session_dir` / `get_default_session_dir_path`; `default_session_dir_encodes_cwd`, differential `41013` |
| `loadEntriesFromFile` | full scan, malformed lines skipped, first entry must be a session header | `load_entries_from_file`; `reads_files_and_headers`, differential `41010` |
| `readSessionHeader` | first line only, `type:"session"` + string id | `read_session_header`; `reads_files_and_headers`, differential `41011` |
| `findMostRecentSession` | newest `.jsonl` by mtime, optional cwd filter | `find_most_recent_session`; `finds_most_recent_session_by_mtime_and_cwd`, differential `41012` |
| `SessionManager.create/open/continueRecent/inMemory/forkFrom` | persisted/in-memory construction, explicit ids, fork parent + active slice | constructors; `persists_only_after_the_first_assistant_message`, `continues_most_recent_session`, `forks_only_the_active_compacted_slice`, `fork_selection_all_none_and_from` |
| `setSessionFile` | reverse-scan v3 active slice; repair empty file; reject non-session file | `set_session_file`; `loads_active_compacted_slice`, `rewrites_empty_files_and_rejects_non_session_files`, `active_slice_errors_and_truncated_tail` |
| `newSession` | uuidv7 id or validated custom id, timestamped file name, no file until assistant | `new_session`; `custom_session_ids_round_trip`, persistence test |
| `isPersisted/getCwd/getSessionDir/usesDefaultSessionDir/getSessionId/getSessionFile/getMetadataControlDbPath` | accessors | same-named methods; used across tests |
| `readPersistedSessionSettings` | model/sandbox/thinking from control db; throws on control-db errors; empty provider/model ids count as unset (JS truthiness) | `read_persisted_session_settings` returns `Result`; `control_db_metadata_persists_model_and_thinking_level`, `control_db_metadata_errors_propagate`, `metadata_empty_paths_and_model_fields_use_js_truthiness` |
| `isSubagentSession/getSubagentName` | subagent flags | `is_subagent_session` / `get_subagent_name`; fork test |
| `getSessionGoalJson*`, `set/clearSessionGoalJson` | control-db goal payload, in-memory fallback, throws on control-db errors | `get_session_goal_json` / `get_session_goal_json_for_session` / `set_session_goal_json` / `clear_session_goal_json` (all `Result`); `control_db_metadata_errors_propagate`, `metadata_empty_paths_and_model_fields_use_js_truthiness`, differential `41070` |
| `setSessionModel/ThinkingLevel` | control-db session settings, throws on errors | `set_session_model` / `set_session_thinking_level` (`Result`); `control_db_metadata_persists_model_and_thinking_level`, `control_db_metadata_errors_propagate` |
| `setSessionSandboxProfile` | recovery persist, metadata snapshot, then write/clear the per-session profile; `false` without a control db or session file | `set_session_sandbox_profile`; `set_session_sandbox_profile_persists_and_clears` |
| `setMetadataControlDbPath`, `restorePersistedMetadata`, `writeMetadataSnapshot` | metadata cache and incremental writes; throws on control-db errors; `cwdOverride` uses JS truthiness | `set_metadata_control_db_path` / `restore_persisted_metadata` / `write_metadata_snapshot`; metadata tests + `metadata_empty_paths_and_model_fields_use_js_truthiness` |
| `_appendEntry` → `writeMetadataSnapshot` when `affectsSessionInfo` | message appends refresh control-db metadata; historical session_info does not | `append_entry`; `appending_messages_writes_the_metadata_snapshot` |
| `relocate` | move default-dir file, preserve bytes/header, reject existing destination, relocate control-db rows, final metadata snapshot | `relocate`; `relocation_preserves_the_complete_jsonl`, `relocation_moves_control_db_rows` |
| `persistForRecovery` | write before first assistant | `persist_for_recovery`; exercised by branch dedup test |
| `appendMessage/ThinkingLevelChange/ModelChange/Compaction/CustomEntry/CustomMessageEntry/LabelChange` | leaf-child append, persist, id generation | same-named methods; tree/label/save-entry tests |
| `updateCompactionSummary` | trim, non-empty, drop provider-native fields, restore on write failure | `update_compaction_summary`; two focused tests |
| `getLeafId/getLeafEntry/getEntry/getChildren/getLabel/getBranch/buildContextEntries/buildSessionContext/getHeader/getEntries/getTree` | traversal and defensive copies | same-named methods; tree/label tests |
| `branch/resetLeaf/branchWithSummary/createBranchedSession` | leaf pointer, branch summary, path extraction with label rewiring | same-named methods; `tree_traversal_and_branching`, `branched_session_*` tests |
| `SessionManager.list/listArchived/listAll` | metadata-backed fast path (control-db order, cwd/dir/archive scope, subagent/resident exclusion); populated-but-scoped-empty index returns empty without scanning/cache; only absent/empty index permits directory scan plus metadata cache, cwd filter, subagent/resident exclusion, modified-desc sort | `list` / `list_archived` / `list_all`; `lists_sessions_scoped_by_cwd`, `metadata_backed_listing_prefers_control_db_and_excludes_subagents`, `metadata_listing_scopes_by_cwd_and_returns_control_db_order` |
| `SessionManager.open` | resolves the header before construction; a persisted header keeps id/cwd/parent, a missing or empty file regenerates identity like the source | `open`; `open_preserves_a_freshly_persisted_header`, `reads_files_and_headers`, `rewrites_empty_files_and_rejects_non_session_files` |
| `getDefaultSessionDirPath` private helper | resolved cwd + agent dir | `get_default_session_dir_path` (public in Rust) |

## Gaps

- `SessionInfo.created`/`modified` are f64 Date time values, including NaN. Invalid dates survive construction; ISO conversion rejects them only at the frozen write boundary. Metadata reads no longer replace invalid dates with epoch0; Date/NaN sorting uses pinned V8 TimSort. [Full Date consumer/line mapping and proof](session-info-dates.md).
- Listing loads session files sequentially; TypeScript uses at most 10 concurrent loads. Observable only through progress-callback interleaving.
- Historical whole-char truncation and strict-header-field gaps are closed by the raw UTF-16/object authority. Wrong-typed runtime record inputs remain outside the current realistic-input parity bar.

## Discrepancies

- `AgentSession`'s approval reviewer reads the goal inside an `Option`-returning hook, so it cannot reject like the source. A control-db goal read error blocks the tool call with the error message (fail closed) instead of rejecting the hook promise.
- `open` on a session path whose header was never persisted (missing or empty file) regenerates the session id and drops the metadata name exactly like the source; callers that need identity must persist the header first (`persistForRecovery`). The agents-core attach test now persists like the TypeScript test and asserts the stable id/name.

- `SessionHeader` records the parsed JSON key order and replays it when serializing, so migrated v1 headers append `version` exactly like TypeScript. `serde_json::Map` uses swap-removal, so the legacy `firstKeptEntryIndex` conversion uses `shift_remove` to preserve TypeScript's deletion order.
- `migrateToolResultSessionFiles` traversal order differs (stack pop vs. deterministic walk); the report counters are order-independent.

## Metadata-authoritative names (approved 2026-10-20)

Name paths use the [common source lock](../source-lock.json); former c248b0067 approval to re-validate against 4f9e6f8a4.
`set_session_name` normalizes and writes metadata, `get_session_name` returns cached metadata
state, and `has_session_name_state` distinguishes never named from explicitly cleared.
`appendSessionInfo` is removed; `SessionInfoEntry` remains parseable history only.

| Branch | Tests in `session_manager.rs` |
|---|---|
| Compacted JSONL names ignored; no pre-cutoff session-info retention | `summarized_jsonl_session_info_is_not_authoritative` |
| Restore metadata name and relocated cwd independently of active slice | `restores_the_sqlite_session_name_without_loading_pre_cutoff_session_info` |
| Restore explicit clear and disable autoname | `restores_an_explicit_name_clear_without_making_the_session_autoname_eligible` |
| Reset then rehydrate names on file switch | `rehydrates_the_sqlite_session_name_when_switching_files` |
| Fork/new session clears cached name state | `does_not_carry_a_session_name_into_a_branched_session` |

Source consequence: agents-core path-based attach opens a manager without attaching its metadata
DB; the name therefore stays unset and display name uses `Session <id>`. This slice does not add
a new metadata lookup to that unchanged source path.

Empty-file initialization returns after `new_session`/header recovery without rehydrating stale metadata, matching the source early return. RED→GREEN proof: `opening_an_empty_file_resets_names_without_restoring_stale_metadata`.

## Frozen4f9e6f8a4 storage delta (pending whole-module proof)

Archive-aware header/load/explicit-info/fork; filesystem resume discovery remains plain-only; mutable open/setSessionFile resolves stale path before guard; openReadOnly loads/migrates/indexes in memory without metadata writes. Message receipt field retains raw JSON including null and omission. Existing persist_for_recovery remains available; fsync/typed append are available and proved against the frozen receipt scanner; runtime claim/CAS integration remains owner work. Codec/fork trace: repin_session_storage. No crash-safe runtime delivery claim.

Receipt proof: source creates real records, mutates exposed entry refs to null/empty/string/object/valid arrays, persists; Rust retained compaction rewrite; same TS reads exact raw values. New typed append + persist_for_recovery + fsync consumed by same frozen acceptance scan; initial RED scan[] missed ref. No DB claim/CAS proof.

Bounded reverse scan now defers inactive payload loading until an uncompacted tree requires forward full read. Resource behavioral RED: real TS manager writes24 inactive3.5MiB Unicode records; fresh Rust child VmHWM delta114380KiB exceeded64MiB cap. Frozen source uses hasInactiveEntries, not retained inactive records. Compacted manager must retain only active cutoff plus chunk/largest-record memory.

Late truncation mutation: TS-generated210KiB Unicode archive minus final2bytes → frozen header null; prior Rust direct first-line stream returned header. Header now uses seekable full decode validation, and manager/fork share one outer spool before plaintext scan. Test `late_truncated_archive_header_does_not_hide_decode_failure`.

Full loader is now fallible (`Result<Vec<FileEntry>,SessionManagerError>`), missing path only yields empty; IO/decode errors propagate. Plain line streaming64/1MiB boundaries, archive uses full seekable spool; malformed records skipped. `load_session_context_entries` exports source header/context pair and requires existing actual filename; dynamic fixture tests source stale alias error vs explicit archive success without classifying it a defect. Parent-agent journal compile adapter propagates new error; old-pin-only journal still scheduled removal by owning lane.

Pin-only summary accounting removed: CompactionEntry/BranchSummaryEntry now preserve unknown incoming properties through generic flattened extra map; no typed usage field or append option/branch argument. `unknown_legacy_summary_usage_survives_without_a_typed_accounting_contract` source persists string-valued unknown usage; prior typed parse made compaction unknown and rewrite rejected it (RED). Authorized minimal AgentSession coupling removal drops branch-summary stats special case and summary usage propagation; tool-result/other stats remain unmodified and not claimed parity.

Mechanical source-absent read adaptation: footer add_entry_usage no longer reads typed compaction/branch-summary usage (two arms removed); frozen footer115–124 assistant-only loop is evidence. Existing tool-result accounting arm intentionally remains pending owning accounting lane.

Mutable suffix guard now uses source archive predicate `.zst` (not only `.jsonl.zst`); actual source mutable open of missing arbitrary.zst rejects, prior Rust allocated identity (RED). Read-only generic-zst recursion not classified or duplicated.

Historical raw-wire RED: source-generated escaped lone-surrogate mailbox path remained a message in TS while Value decoding dropped it. Resolved by the narrow lossless receipt/summary-extra parser and subsequent legacy Unknown carrier; not covered by the session-name waiver.

Audit correction via dynamic frozen API: filesystem list/listAll/continue-recent scan only.jsonl (source1240,1277); archive-aware exported buildSessionInfo is distinct from resume population. Restored plain-only filename filters; public build_session_info decodes explicit archives. `uncompressed_inactive_tree_and_archived_list_context_are_source_equivalent` covers plain+archived tree/context, explicit info and filesystem list; initial RED incorrectly widened Rust list returnedarchive vs TS[]. No source bug/waiver.

Narrow raw-wire implementation: receipt values and unknown summary properties are extracted from existing lossless JsValue AST before checked serde decode of remaining typed record; generic extra keys retain JsString, including unpaired UTF16. Known-entry and summary serializers emit lossless RawValue tokens; persistence and HTML payload serialize directly then normalize losslessly. No global TextContent/details/name representation change. Native raw field wrapper replaces Option<Value>; typed append signature unchanged. Existing serdeValue direct projections cannot represent unpaired strings and fail rather than corrupting them.

Lossless regression proofs now cover source escaped receipt load/append/rewrite/fork and source unknown unpaired summary keys/values rewrite/fork; archive HTML export payload parsed by same TS retains exact receipt tokens. Focused20-test batch at ef263439+new fixtures:19 passed; one cleanup test observed concurrent readers tempdirs, not own leak. Probe now runs in its own child TMPDIR to measure only its own lifecycle. Hard90 worker proof remains valid (spool source unchanged).

`parseSessionEntries` public in-memory path now shares the same lossless receipt/summary-extra parser; expanded source escaped-receipt test caught old Value-only path dropping message (RED1 vs2). No raw receipts are routed through Value before extraction in owned manager/history entrypoint paths.

Legacyv1 actual source fixture drops entry IDs/parents before persistence. `source_legacy_v1_read_only_migrates_context_without_mutating_original` reproduced Rust empty context vs TS user message. Migrated Unknown records now reify their newly valid typed shapes before context/indexing; original bytes remain unchanged during read-only load. Legacy raw-field retention is covered by the subsequent receipt/summary export proofs below; no legacy/raw waiver inferred.

Legacy/raw carrier now retains ordinary Map fields plus lossless receipt/summary extras in UnknownSessionEntry. Legacy ID/role changes edit only the ordinary map; reification serializes directly then shares the lossless parser, never converts raw fields through Value. Exact e1f7ab6b legacy receipt export RED reused;78fe6f2e focused GREEN. Legacy summary export proof additionally kills the Unknown-extra-dropping mutant (null/null vs source escaped UTF16 key/value tokens); restored-carrier GREEN1785172c; the focused storage integration also passes30/30 (unchanged hard90 boundary excluded under prior valid proof). One session_tool_output Unknown(Map::new().into()) constructor adaptation; no global content type rewrite. Public generic serde Decode still uses checked Value and is not claimed lossless; production manager/history use parse_session_file_entry. Active tool-output migration now shares that parser (b514ca25; source fixture RED then GREEN4403306e). No production direct FileEntry/SessionEntry serde decode remains; KnownSessionEntry::from_value receives fields after lossless extraction.

Authorized frozen selector delta: SessionInfo has first_message only; removed source-absent all_messages_text and total-transcript accumulator. Counts/activity still scan all records; text extraction stops after first non-extension user prompt. Selector matches id/name/first_message/cwd exactly source line28. Actual-source differential not-later-message RED before production (e1f7ab6b), GREENf0675811.

Metadata listing now consumes canonical control API (c7248cac via0063fe60): absent table alone returns None; populated-but-filtered-empty returns Some(empty) without filesystem scan/cache. Scope resolves cwd and directory prefix exactly at consumer boundary; DB owns query/subagent/order semantics. Actual-source scoped-empty RED at0063fe60, GREEN12b382a9. No duplicated SQL or compatibility query path.

Bounded merged evidence and unresolved consumer/classification limits: [session storage integration](session-storage-integration.md). No fresh gate or whole-module promotion.

## Q18 record authority (in progress)

Imported headers and entry objects now keep one `JsObject` authority; typed known-entry
views are transient `Cow` projections. Header mutations preserve unknown UTF-16 keys,
explicit nulls and insertion order. Known record strings use `JsString`, including
imported identities, labels and timestamps. Dedicated regressions: `lossless_session_records`.
Initial exact-record harness RED: both raw fixtures were silently discarded by the old
scalar deserializers. Full module/integration proof remains pending; this is not new-pin
whole-module parity evidence. Path API integration and persistence round trips remain open.

Q18 persistence serializer now serializes the raw header directly. Tool-output capping
mutates a persistence-only raw object copy, retaining arbitrary entry/message/content
fields and raw keys unless the pinned truncation algorithm explicitly removes them.
Dedicated `lossless_session_persistence` tests reproduced empty raw-header output and
uncapped imported tool results before implementation. Integration proof remains pending.

Q18 imported identity uses UTF-16 lookup/index keys and transient typed projections.
`FileEntry::Json` retains valid JSON primitives/arrays without invented wrappers. Such
values are parse/serialization proof only, not typed runtime-record inputs.

The v1 migration now resolves `firstKeptEntryIndex` in the original single-pass mutation
order and deletes the legacy field only for compaction records; a pinned differential
reproduced the former two-pass mismatch with a future raw target ID. The pinned TS
collision Set is never populated, whereas Rust currently tracks generated IDs: this
source discrepancy is awaiting user classification, not new-pin parity evidence.

Raw imported common-role messages remain complete objects in the context projection;
this proof does not establish downstream agent/provider interpretation of those raw
objects. Main integration owns that consumer gate. Native path integration remains open.

### Q18 native identity/path integration and provider payloads

SessionManager's session identity, leaf/index/tree identities, paths and cwd are now
`JsString`; pure path operations use the native Node-compatible path helpers. Filesystem
arguments encode at the actual binding. Legacy metadata API encoding is blocked below. `SessionHeader.fields` and
imported entry objects remain single authorities through fork/rechain/write.

`lossless_session_manager_io` exercises TS-created raw paths and records → Rust load,
lookup, tree, context, fork and append → TS reads, plus archived `.jsonl.zst` reads via
the real internal spool worker. Its non-compaction/empty-summary mutation case reproduced
the wrong validation order; the Rust mutation now follows the pinned source ordering.

The compaction record's `provider_native` is raw `Option<Box<JsValue>>`. Context projection
passes the object unchanged, retaining raw provider/api tags, null duration and invalid
date serialization as null. A TS-created raw provider payload reproduced silent context
loss before this correction. Typed `ProviderNativeContext` derivation explicitly returns
an error for opaque surrogate-containing tags under the approved scalar-metadata gap;
actual provider-consumer error propagation remains main-owned integration proof.

User approved the collision-set fix on 2026-10-21: TS delta commit
`6573c7139c4b1ab2215f4fb2defd717072e37cbc`; frozen source remains unchanged. Rust retains
collision tracking and adds a deterministic whole-migration collision/payload regression.
Earlier "awaiting classification" notes above are historical, superseded by this approval.
Full Q18/module coverage is not claimed. Exact-module harness excludes metadata/default
live configuration and resident listing via panic-on-use stubs; no control-DB proof.

Q18 follow-up regressions preserve source empty-string leaf truthiness and ensure fork
rewiring changes only `parentId`, never synthesizing a missing imported `id`. The
deterministic migration test now asserts frozen duplicate-ID discrepancy separately
from exact approved-delta equality using `selectApprovedModule`. Tool capping compares
exact pinned serializer output, not just size. Compaction updates compare TS mutation
output and preserve raw state on filesystem rewrite failure.

Reproducible standalone setup: `python oracle/lossless-session-records-harness.py`;
manifest `/tmp/pi-rust-repin-lossless-session-records/full/crates/pi-coding-agent/Cargo.toml`.
Target only the three new dedicated integration tests and `record_identity_tests`;
worker location comes from `Q18_HARNESS_PACKAGE_DIR`. Metadata, resident listing and
default live configuration are intentionally excluded via panic-on-use collaborators.

Native parser input accepts `impl Into<JsString>` and splits/trims UTF-16 directly;
no UTF-8 conversion is needed for literal unpaired units inside JSON strings/keys.
The new differential proves this source-valid API input (the previous scalar API
rejected it at compile time). Tree timestamp comparison now keeps JavaScript's NaN
comparator equality instead of replacing invalid raw timestamps with epoch zero;
a two-sibling pinned differential reproduced and covers the ordering correction.

### Unapproved metadata-boundary blocker (main-owned handoff)

The legacy `session_control_db` API still takes scalar path/ID/text arguments and
scalar `WritableSessionMetadata` fields. Manager-side encoding at those calls occurs
before that module's pure normalization/error construction, earlier than the actual
SQLite binding. This is **not an approved gap** and is not raw-path/error parity. Main
will widen those shared APIs and remove caller-side encodings, preserving raw strings
until DB-open/rusqlite params. The exact call-site inventory and proof ledger live in
`/tmp/pi-rust-repin-lossless-session-records/REPORT.md` for integration handoff.

Final bounded proof at `7219e8ab`: 17 dedicated exact-module tests pass, including
NaN-comparator timestamp RED→GREEN. This excludes actual metadata/default config and
provider-consumer execution. Standalone compilation emits two unused-function warnings
from unexercised shared paths/transcript exports; no warnings were suppressed. Manual
Rust/JS readability audit used because `rust-code-analysis-cli` is unavailable; inherited
long orchestration functions remain, so no whole-module readability pass is claimed.

Reloaded `message` records (`SessionEntry::Unknown`) project through `project_agent_message`:
role-typed `AgentMessage` decode, keeping the exact object as `Custom` only when it does not fit a
`Message` variant (source messages are untyped). Regression from the raw-authority change made every
reloaded user/assistant message `Custom`. RED `reloaded_message_records_project_typed_roles` and
`interactive_child_view` (session-records-red.log), GREEN 6/6 + 1/1 (session-records-green.log).

Consumer projection contract (Q18): reopened records are always `SessionEntry::Unknown`, so no production consumer
matches `SessionEntry::Known` directly. Consumers read `entry.known()`, `as_message()` or `message()`; message
records whose `message` object does not fit a typed role project it as `AgentMessage::Custom` (the same rule as
`message()`), so `known()`/`as_message()` never hide a loaded message record. Converted consumers: compaction and
branch summarization, cache stats, agent-session tree navigation and detached completion, tree selector, interactive
footer/mode, default footer, effort, codex-fast, run-plan, goal rendering, agents-core runtime/session
factories/parent journal. Proof: `lossless_session_projections` (RED `session-projections-red.log`: reopened
`prepare_branch_entries` empty; GREEN `projection-green.log`).

## Fallible UUID consumer migration (2026-10-25)

Parent-approved mechanical prerequisite: source :280–286 generateId and :290/:340 migration throws propagate through Result. Native generate-id/collision loop, v1 migration, branch-label construction and append/open/load preserve their exact existing ordering and partial state; only crypto failure is newly representable. Original NativeNodeError is boxed through the existing SessionManagerError authority, not converted to text or routed uncaught. System UUID uses the shared [crypto error contract](../../specs/crypto-random-failures.md). Positive caller fixtures must assert the returned Result; checkpoint proof remains open during this signature migration.

## Re-pin delta: session-manager.ts at e731bb033 (2026-11-26)

The source history between `258073c32` and `e731bb033` contains six manager commits:

| Source commit | Frozen behavior | Rust mapping and focused proof |
|---|---|---|
| `a82bb8829` | Push post-compaction entries one at a time rather than spreading a very large slice into `push`. | `build_context_entries` already appends iteratively. `session_manager::very_large_compacted_histories_build_context_entries_iteratively` passes for 200,000 custom entries (`/tmp/pi-rust-repin3/core-modes/session-manager-large-context-postcommit.log`). |
| `1d0ef8d70` | Reject a transcript in session-info scans when the first header has no string `id`. | `build_session_info` checks the raw header field before accepting it. RED: `session-manager-backfill-header-id-red.log`; GREEN: `session-manager-header-id-final.log`. |
| `255907876` | When relocation moves a transcript, retarget its incomplete-tail marker if the marker names the moved file. | `SessionManager::relocate` retargets `unterminated_session_file` before changing `session_file`. RED: `session-manager-relocation-tail-red.log`; GREEN: `session-manager-relocation-tail-green.log`. |
| `c436754ec` | Do not change the leaf before a branch-summary append succeeds. | `SessionManager::branch_with_summary` leaves the prior leaf for `append_entry` to replace on success. RED: `session-manager-branch-write-red.log`; GREEN: `session-manager-branch-write-green.log`. |
| `a1d28c2e6` | Resolve relative session-directory paths against process CWD at create/open/continue/fork/list/find/listArchived/listAll and metadata-prefix boundaries. | The Rust entry points and indexed prefix use `resolve`. RED: `session-manager-relative-lifecycle-red.log` and `session-manager-relative-scope-existing.log`; GREEN: `session-manager-relative-lifecycle-green.log` and `session-manager-relative-listings-green.log`. |
| `e33d4863e` | For context reads, resolve an original `.jsonl` input to its archive when the plain file is absent. | `load_session_context_entries` resolves through `read_session_transcript_path` before checking existence. RED: `session-manager-archive-context-red.log`; GREEN: `session-manager-archive-context-green.log`. |

Implementation commits: `e9077d5d1` and the Clippy cleanup `e562517cd`. VERIFIED: the seven focused Rust regressions passed after the behavior commit; after the lint cleanup, the header-ID test passed again. Touched-crate Clippy passes for `pi-coding-agent-storage` and `pi-coding-agent` with `-D warnings`; `cargo fmt --check` and source inventory pass (`866` rows, `205,667` lines; status `done` 810, `gap` 29, `partial` 1, `todo` 26). Manual readability audit found no new violations; `rust-code-analysis-cli` is unavailable.

VERIFIED: the pinned TypeScript changed-module suite passes 67/68 tests across four of five files (`session-manager-source-deltas-final.log`). The remaining relative-session-directory CLI test reaches Node startup but fails before session-manager code: `ERR_MODULE_NOT_FOUND` for `/home/osso/.worktrees/pi-rust-source-e731bb033/node_modules/@earendil-works/pi-ai/dist/index.js` (`session-manager-relative-source-verbose.log`). The source checkout is read-only, so no package build was run there. Native frozen-oracle lifecycle and listing tests cover the manager path behavior.

## Re-pin 293fea626 — 42e8ca4cd

The existing `build_session_info` reader uses `BufRead::split(b'\n')` and strips one trailing CR; it already retains U+2028/U+2029 and scans each byte once. `reciprocal_session_info_listing_progress_and_continue_use_persisted_records` now includes both separators inside native-written and frozen-written user messages and compares source/native info and listing, preserving message count/first message/modified. The approved v1 migration UUID delta is unchanged.

Bug hunt 2026-11-30: `SessionTreeNode` clone, drop and serde are non-recursive (`session_tree_node.rs`; serde goes through the iterative `JsValue`). Serialized key order (`entry`, `children`, optional `label`, `labelTimestamp`) is unchanged. RPC `get_tree` on a linear session of 3,000+ entries aborted the debug process with a stack overflow (210k in release). Proof: `get_tree_round_trips_a_long_linear_session_through_the_real_rpc_server`.
- Memory fix (2026-12-05, `42e44ee39`): `currentSessionInfoAccumulator` on a sliced open without a metadata row folds entries through `for_each_entry_in_file` one at a time; frozen and the former port held the whole parsed transcript (about 2.6 GB for a 937 MB session). `load_entries_from_file` builds on the same visitor and header rule. Test: `indexed_restore::sliced_open_without_an_index_row_counts_the_whole_transcript_into_metadata`.
- Bug-hunt fix (w27): `loadEntriesFromFile` rejects a first `session` row without a string `id` (frozen session-file-reader check); test `reads_files_and_headers`.

- gap (pathological input, w74-split-sweep 1): a BOM-only interior line in a session JSONL is parsed as JSON (TS `\s` skips it as blank).
