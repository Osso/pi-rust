# session-history.ts

Frozen [258073c32](../source-lock.json); native `crates/pi-coding-agent-storage/src/core/session_history.rs`. Re-pin `55acbb8d8` adds file-owned active-branch traversal for parent-session search; whole-module realistic-input correspondence remains bounded by the gaps below. [Contract](../../specs/session-history.md).

| Frozen export/private branch | Current proof |
|---|---|
| `readSessionHistoryReverse`: branch newest first, exact parent, no parent/path, missing ancestor, stop at root | `repin_storage_history`4 tests; source-created compacted/archive ancestor and persisted history-tool integration |
| `readSessionFileHistoryReverse`: file leaf newest first, exact expected parent, inactive/malformed records skipped, stop at root | `file_history_reads_only_the_persisted_leaf_ancestry_in_plain_and_archived_files` compares frozen/native output for plain and compressed files with malformed tail records; parent search uses this reader directly |
| `readPlainEntriesReverse`/`parseEntry`:64KiB backward scanning, blank/header/malformed lines, incomplete final tail and UTF-8 lines spanning chunks | four plain/archive × present/missing ancestor cases after both managers open; existing1.35MiB Unicode differential and13-byte decoded stream proof |
| compressed spool, archive selection and cleanup on normal/error/drop | large Unicode early-drop fixture removes its private spool, preserves archive bytes and creates no plain sibling; corrupted archive after manager creation preserves code/errno |
| plain open rejection, iterator failure exhaustion | exact source/native ENOENT after three retained entries; no error-to-empty-history fallback |

## Current RED→GREEN

- `missing_compacted_transcript_preserves_frozen_open_error` opens the same TS-created compacted transcript in both managers before frozen removes it. Both emit three retained branch entries first. Native formerly flattened the original Node open error into OS Display text. `/tmp/storage3-history-open-{red,green}.log` proves the corrected message; SessionManagerError retains constructor/code/errno/syscall/path.
- `corrupted_archive_history_preserves_frozen_decoder_error_and_cleanup` opens the same frozen-created archive before the oracle replaces its bytes. Text already matched; `/tmp/storage3-history-codec-record-red.log` proves the native error lost code/errno. History now uses the existing spool byte-copy authority (visibility-only change in session-transcript-spool). `/tmp/storage3-history-green-final.log`3 PASS. The earlier codec-text probe passed and is not RED evidence.
- `reverse_history_ignores_malformed_inactive_and_missing_ancestors` passes all4 plain/archive × present/missing ancestor combinations (`/tmp/storage3-history-filtering-valid-green.log`). The initial fixture corrupted the transcript before manager loading; frozen rejects that load. The corrected fixture opens both managers before rewriting physical history, without relaxing any assertion. Initial failure is not production RED evidence.

`/tmp/storage3-compacted-green-final.log`4 PASS renews source-created active ancestry, persisted history-tool integration and large Unicode/early-drop proofs. The in-process spool deadline has its separate [proof](session-transcript-spool.md).

Strict fixture no-emit typecheck passes; formatting/import checks pass with7 inherited any warnings. Manual changed-line Rust/TS readability audit found no new structural issue; metrics tool was unavailable. Strict storage clippy reports74 inherited diagnostics and zero in history/scanner/spool; storage lib cargo check passes. Exact revisions/commands: `/tmp/storage3-proof-ledger.md`. No broad suite or independent acceptance is claimed.

## Earlier parent truthiness correction

`empty_parent_does_not_open_removed_transcript` uses a frozen-created compacted session with `parentId:""`. Both managers open before source removes the transcript; both return the three retained entries without opening physical history. Native initial parent/path and subsequent parents use frozen truthiness. Earlier RED/GREEN: `/tmp/pi-rust-repin-storage/history-empty-parent-{valid-red,green}.log`. The current four-test history module retains that assertion.

## Re-pin proof (2026-11-24)

`cargo test -p pi-coding-agent --test suite_session_1 repin_storage_history::` passes 5/5, including the new frozen/native file-history case (`/tmp/pi-rust-repin2/storage6/history-module-green.log`). `search_current_session_history_tool::parent_search` passes 3/3 after parent search switches from opening a `SessionManager` to `read_session_file_history_reverse` (`/tmp/pi-rust-repin2/storage6/parent-history-tool-green.log`). The file reader preserves archive resolution, reverse chunking, malformed-line filtering and typed open/decoder errors through the existing scanner.

## Chain skeleton and custom-type walks (2026-12-05, `418b8c78a`, `648d54ce6`)

Rust-only performance change after TS retirement; walk results are unchanged. `ReverseEntries` yields raw lines. Walks read `type`/`id`/`parentId`/`customType` through a borrowed serde skeleton and use the lossless parse only for lines serde rejects (invalid UTF-8, duplicate or non-string chain fields, lone surrogates, deep nesting) and for entries they yield. `read_session_custom_history_reverse` yields only `custom` entries of one `customType`; codex-daybreak, codex-fast, effort, goal mission and run-plan use it. Reason: on resume of a 937 MB linear transcript these four startup walks fully parsed every ancestor (about 32 s before `get_state`). Tests: `file_history_finds_escaped_ids_and_non_utf8_ancestors_past_decoy_mentions`, `custom_history_yields_exactly_the_matching_ancestors_of_the_full_walk` (compacted fixture with each fallback line; the custom walk equals the full walk filtered by `known()`).

Gap: adversarial persisted shapes, exceptional filesystem/tempdir faults and runtime scheduling differences follow the current parity exclusions; no new fault carriers or scheduling emulation were introduced.
