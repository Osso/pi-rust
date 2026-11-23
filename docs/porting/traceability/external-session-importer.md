# coding-agent external-session-importer traceability

Pinned source: `packages/coding-agent/src/core/external-session-importer.ts` at `258073c32`; importer delta `14d42bf09` from `4f9e6f8a4`.

Rust module: `crates/pi-coding-agent-tools/src/core/external_session_importer.rs`.
Focused tests: `crates/pi-coding-agent/tests/external_session_importer.rs` (7 integration tests), plus the native path-error unit test in the Rust module.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `EXTERNAL_SESSION_PROVIDERS` | `codex`, `claude` | `ExternalSessionProvider` |
| `isExternalSessionAlias` | `<provider>/<id>` with a known provider and non-empty id without `/` | `is_external_session_alias`; `recognizes_external_aliases` |
| `importExternalSessionAlias` | find source, destination `<sessionDir>/<provider>-<id>.jsonl`, reuse existing plain or archived `.jsonl.zst` destination, default session dir | `import_external_session_alias` resolves the candidate through `read_session_transcript_path`; Codex/Claude fixtures and reciprocal archive-reuse tests |
| `parseExternalSessionAlias` | split on first `/` | private `parse_external_session_alias`; alias test |
| `findSourceSession` | recursive `.jsonl` search under `~/.codex/sessions` / `~/.claude/projects`, filename match, id prefix match | private `find_source_session`; codex/claude import tests |
| `fileNameMatchesAlias` | exact, `-id` suffix, or contains | private `file_name_matches_alias` |
| `readCodexSession` | `session_meta.payload.id/cwd`, filename fallback, `response_item` messages | private `read_codex_session`; codex test |
| `readClaudeSession` | first `sessionId`/`cwd`, file-name id fallback, `message` rows | private `read_claude_session`; claude/fallback tests |
| `codexLineToMessage` / `claudeLineToMessage` | only `response_item`/message payloads; provider-specific assistant metadata | private helpers; import tests |
| `messageLikeToAgentMessages` | user/assistant only, text blocks, `Date.parse` timestamp or now, zero usage, `model:"imported-session"`, `stopReason:"stop"` | private helper; import and fallback tests |
| `normalizeTextContent` | string, `text`/`input_text`/`output_text` blocks only | private helper; fallback test |
| `writeImportedSession` | v3 header with `parentSession = source.path`, chained message entries, persistence serialization | private helper; claude JSONL assertions |
| `findIdInCodexFileName` | regex `([uuid]|[A-Za-z0-9._-]+)\.jsonl$` | private helper (whole stem when allowed, trailing UUID otherwise) |
| `sanitizeFileName` | non `[A-Za-z0-9._-]` → `-` | private helper; destination path assertions |

## Gaps

- The source function is `async`; the Rust function is synchronous because it performs only synchronous filesystem work.
- `Date.now()` fallbacks use the system clock; tests pass explicit timestamps.

## Discrepancies

None.

## Re-pin 258073c32: archived destination reuse

VERIFIED: source commit `14d42bf09` replaces the plain-file existence check with `readSessionTranscriptPath(destinationPath)`, so an archived imported transcript prevents a second import and preserves Pi-only entries. Rust now uses the existing `read_session_transcript_path` helper for the same decision.

UNVERIFIED: the new `rust_reuses_a_source_archived_import_without_replacing_pi_entries` and `frozen_source_reuses_a_rust_archived_import_without_replacing_pi_entries` tests have not run yet. They compare the source and Rust import results and read the archived transcript bytes in both directions.

## Q18 native NodeFS error identity (2026-10-22)

Importer read/scandir/mkdir/open error helpers receive original native path/dir;
only the concrete FS operation uses its encoded argument. A missing raw-name
import file fixture checks error text retains original units. The targeted native error test is pending execution.
