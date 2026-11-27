# sessions-command.ts traceability

Frozen: `packages/coding-agent/src/cli/sessions-command.ts` at `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`. Whole 186-line module audited against `src/cli/sessions_command.rs`.

| Symbol / branches | Proof |
| --- | --- |
| `handleSessionsCommand`: non-sessions ignored; help/unknown destinations and exit codes | Actual-source `sessions_console_branches_match_frozen`, full output comparison |
| `truncate-tool-output`: exact argc, agent dir, migration report; singular/plural, skipped total, errors/exit1 | Existing native migration and raw-UTF16 error fixtures; invalid argc in actual-source matrix |
| `archive`: parseDays default5/finite/positive/exact flag+argc; refresh before cutoff/archive; preserve indexed cwd over the transcript's initial cwd after relocation; singular/plural report | Actual-source console matrix plus `metadata_refresh_keeps_indexed_cwd_after_session_relocation` proves the index cwd survives metadata refresh while transcript fields update |
| Default archive effect compresses each selected file with `archivePersistedSession` | `default_archive_compresses_the_file_and_relocates_metadata`: real JSONL, zstd round-trip, old-path removal, atomic DB metadata relocation/archive state |
| `compressArchivedSessions`: exact no args/--dry-run, ordered candidates/skips, no mutation on dry-run, per-file catch/continue, complete stdout/stderr and exit1 on failures | Six actual-source candidate/report scenarios (empty/single/mixed × dry/live), including both resident ids/directories, precompressed suffix, lookalike directory, success and failure |
| `shouldCompressArchivedSession`, `isResidentSession`: .jsonl only, exact resident id or path segment (slash/backslash) | Same candidate differential |
| `writableMetadata`: loaded fields, ISO created/modified times, explicit invalid-date rejection | Existing `sessions_command_date_tests::writable_metadata_dates_match_frozen_iso_and_invalid_date_errors`; native refresh maps fields into the shared DB writer |
| `formatTruncateToolOutputReport`, `printSessionsHelp` | Native report fixtures and exact help in actual-source matrix; help now includes compress-archived |

RED `/tmp/settings-models-sessions-red.log`: frozen compression command/help absent natively. RED `/tmp/settings-models-sessions-archive-red.log`: default archive returned original path and left file/metadata uncompressed. The shared archive helper now performs the same effect as the frozen default branch. Dependency injection uses existing `SessionMetadata`, not a new carrier; control DB/list/compress effect seams match frozen options.

OS/runtime fault and numeric-extreme shapes remain excluded by the parity bar. Default stdout/stderr exotic-fd failures are in that excluded boundary; no API widening for them. No new dependency, provider call or source delta.

**VERIFIED (Rust, 2026-11-26):** The source/native sessions command target passes 10/10 (`/tmp/pi-rust-repin3/cli-ext3/sessions-command.log`), and the relocation-cwd metadata regression passes 1/1 (`/tmp/pi-rust-repin3/cli-ext3/sessions-metadata.log`).

GREEN: 9a68390bb: /tmp/settings-models-sessions-green-final.log (10 tests;12 console+6 candidate source scenarios;real zstd/metadata relocation). Targeted warning-mode clippy at69513786b: `/tmp/settings-models-checkpoint-clippy.log`, exit0; existing warnings at control_command.rs:55 and sessions_command.rs:136 are unchanged conversions, none on changed lines. Changed Rust/TS manually audited for readability; no in-scope violations.
