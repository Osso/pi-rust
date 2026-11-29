# coding-agent external-session-importer traceability

Pinned source baseline: `packages/coding-agent/src/core/external-session-importer.ts` at `258073c32`; re-pin target: `e731bb033`; earlier importer delta `14d42bf09` from `4f9e6f8a4`.

Rust module: `crates/pi-coding-agent-tools/src/core/external_session_importer.rs`.
Focused tests: `crates/pi-coding-agent/tests/external_session_importer.rs` (9 integration tests), plus the native path-error unit test in the Rust module.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `EXTERNAL_SESSION_PROVIDERS` | `codex`, `claude` | `ExternalSessionProvider` |
| `isExternalSessionAlias` | `<provider>/<id>` with a known provider and non-empty id without `/` | `is_external_session_alias`; `aliases_require_a_known_provider_and_a_single_segment_id` |
| `importExternalSessionAlias` | find source, destination `<sessionDir>/<provider>-<id>.jsonl`, reuse existing plain or archived `.jsonl.zst` destination, default session dir | `import_external_session_alias` resolves the candidate through `read_session_transcript_path`; `rust_reuses_a_source_archived_import_without_replacing_pi_entries`, `frozen_source_reuses_a_rust_archived_import_without_replacing_pi_entries` |
| `parseExternalSessionAlias` | split on first `/` | private `parse_external_session_alias`; alias test |
| `findSourceSession` | recursive `.jsonl` search under `~/.codex/sessions` / `~/.claude/projects`, filename match, id prefix match | private `find_source_session`; codex/claude import tests |
| `fileNameMatchesAlias` | exact, `-id` suffix, or contains | private `file_name_matches_alias` |
| `readCodexSession` | `session_meta.payload.id/cwd`, filename fallback preferring a trailing lowercase UUID, `response_item` messages | private `read_codex_session`; `codex_file_name_id_is_the_allowed_run_before_the_suffix`, `codex_rollout_filename_prefers_its_trailing_uuid_without_metadata_id` |
| `readClaudeSession` | first `sessionId`/`cwd`, file-name id fallback, `message` rows; skip records with `isSidechain === true` | private `read_claude_session`, `claude_line_to_message`; `claude_import_preserves_lone_surrogates_in_cwd_and_text`, `claude_import_omits_sidechain_records` |
| `codexLineToMessage` / `claudeLineToMessage` | only `response_item`/message payloads; provider-specific assistant metadata | private helpers; import tests |
| `messageLikeToAgentMessages` | user/assistant only, text blocks, `Date.parse` timestamp or now, zero usage, `model:"imported-session"`, `stopReason:"stop"` | private helper; import and fallback tests |
| `normalizeTextContent` | string, `text`/`input_text`/`output_text` blocks only | private helper; fallback test |
| `writeImportedSession` | v3 header with `parentSession = source.path`, chained message entries, persistence serialization | private helper; claude JSONL assertions |
| `findIdInCodexFileName` | try a trailing lowercase UUID before the `[A-Za-z0-9._-]+` filename-stem fallback | `find_id_in_codex_file_name`, `find_trailing_codex_uuid`; UUID rollout and generic-stem tests |
| `sanitizeFileName` | non `[A-Za-z0-9._-]` → `-` | private helper; destination path assertions |

## Gaps

- The source function is `async`; the Rust function is synchronous because it performs only synchronous filesystem work.
- `Date.now()` fallbacks use the system clock; tests pass explicit timestamps.

## Discrepancies

None.

## Re-pin 258073c32: archived destination reuse

VERIFIED: source commit `14d42bf09` replaces the plain-file existence check with `readSessionTranscriptPath(destinationPath)`, so an archived imported transcript prevents a second import and preserves Pi-only entries. Rust now uses the existing `read_session_transcript_path` helper for the same decision.

VERIFIED: `rust_reuses_a_source_archived_import_without_replacing_pi_entries` and `frozen_source_reuses_a_rust_archived_import_without_replacing_pi_entries` pass within the 7/7 `suite_session_1::external_session_importer` target under Node v26.11.1. They compare both import results and read the archived transcript bytes in both directions; log: `/tmp/pi-rust-repin2/storage2/test-external-session-importer-current-pinned-node.log`.

VERIFIED: `native_error_tests::missing_import_file_error_keeps_original_raw_path` passes 1/1; log: `/tmp/pi-rust-repin2/storage2/test-importer-raw-path.log`. Targeted Clippy passes for `pi-coding-agent-tools` and `pi-coding-agent` with `--all-targets -- -D warnings`; `cargo fmt` and source inventory pass.

## e731bb033 re-pin proof (2026-11-26)

VERIFIED (source diff): Claude JSONL records with `isSidechain === true` are excluded. Codex filename lookup tries a trailing lowercase UUID before the generic allowed-stem fallback.

`cargo test -p pi-coding-agent --test suite_session_1 external_session_importer::` passes 9/9, including main/sidechain Claude records, UUID rollout filenames with no metadata ID, and the existing generic filename fallback. Log: `/tmp/pi-rust-repin3/core-modes/external-session-importer-c3ec2bfc6.log`.

`rust-code-analysis-cli` is unavailable. Manual changed-line review found a direct strict-boolean filter and a small UUID suffix parser with no warning suppressions. Current Clippy, source inventory, and parent integration gate remain pending.

## Q18 native NodeFS error identity (2026-10-22)

Importer read/scandir/mkdir/open error helpers receive original native path/dir;
only the concrete FS operation uses its encoded argument. A missing raw-name
import file fixture checks error text retains original units. VERIFIED: `missing_import_file_error_keeps_original_raw_path` passes 1/1.

Bug hunt 2026-11-28: listJsonlFiles visits entries in libuv scandir (sorted raw name) order, so an ambiguous alias prefix selects the same source as frozen. Proof: `ambiguous_alias_prefix_selects_the_first_source_in_sorted_directory_order_like_node`.
