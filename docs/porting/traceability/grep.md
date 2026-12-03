# grep.ts — 258073c32 → e731bb033 traceability

Frozen source range: `packages/coding-agent/src/core/tools/grep.ts`, `258073c32..e731bb033`, selected by [source lock](../source-lock.json). Rust: `crates/pi-coding-agent-tools/src/core/tools/grep.rs`. Contract: [grep tool spec](../../specs/grep-tool.md). The prior `4f9e6f8a4` proof is not evidence for this range; current-pin proof is listed below.

## Symbol and branch map

| TypeScript symbols or branch | Rust mapping | Behavioral proof |
|---|---|---|
| `grepSchema`, `DEFAULT_LIMIT`, `GrepToolDetails`, `GrepOperations`, `GrepToolOptions` | `grep_schema`, constants, `GrepOperations`, `GrepToolOptions` | `suite_tools::differential_grep_tool` and protocol tests |
| `formatGrepCall`, `formatGrepResult` | `format_grep_call`, `format_grep_result`, `render_call`, `render_result` | Existing grep renderer cases in `differential_grep_render_sequence` |
| `createGrepToolDefinition`, `createGrepTool` | `create_grep_tool_definition`, `create_grep_tool` | Tool differential and existing descriptor/renderer tests |
| Context and limit normalization | `execute_grep`; floor positive context, cap at the safe integer maximum, floor the effective limit | Added fractional-limit, trailing-context, and exact-limit cases in `differential_grep_tool` |
| `isInsideGitRepo` use and ripgrep argv | `path_utils::is_inside_git_repo`, `rg_arguments`; `--no-config`, conditional `--no-require-git`, context, glob, and search operands | `grep_rg` argv/config tests; `.gitignore` and glob cases in `differential_grep_tool`; `suite_core_4::path_utils` |
| `decodeRgText`, match/context event parsing | `decode_rg_text`, `record_match_line`; string text precedes base64 bytes; malformed JSON and ineligible fields are skipped; JSON null retains the source TypeError boundary | `differential_grep_protocol` |
| `GrepLineCollector.add` | `MatchCollection::add`; preserves rg context events, suppresses duplicate matches inside trailing context, and only marks a limit when an extra match is outside that context window | VERIFIED: `suite_tools::differential_grep_tool::coding_agent_grep_tool_matches_the_pinned_typescript_source` passes 1/1, including the frozen `tools.test.ts` trailing-context-only case |
| Match/context line formatting and `getFileLines` | `format_grep_line`, `indexed_line`, `read_cached_file_lines`; only missing/omitted line text triggers cached file reads. Normalize raw UTF-16 units by removing all CR and then one final LF; collect at most the first 501 normalized units (500-unit limit plus one for overflow detection), then apply shared `truncate_line`. This bounds the retained prefix, not the input or scan length. | Real-rg CR, CRLF, overlap, invalid UTF-8, and omitted-long-line cases; VERIFIED (pin `57306b4d8`, Node v26.11.1): `differential_grep_protocol` passes 1/1, including omitted/context and six normalization cases: mixed CR/LF with embedded and trailing LFs, CR-surrounded LF, CR only, two LFs, lone high surrogate at unit 500, and a surrogate pair crossing unit 500 with a long CR-containing suffix. |
| `formatPath` | `format_path`; directory-relative labels keep names such as `..cfg` inside the search root and preserve literal backslashes in POSIX filename components | VERIFIED: the same 1/1 frozen-source differential includes the `grep-posix-backslash.test.ts` plain and glob cases |
| Child stream, abort, and close handling | `collect_matches`, `drain_rg_child`, `record_rg_chunk`, `stop_rg_child`, `cancellation`, `check_rg_exit` | `differential_grep_abort_windows`, `differential_grep_child_abort`, `differential_grep_close_error`, `differential_grep_pipe_errors`, and protocol targets pass against the current pin |
| Partial search errors and output notices | `check_rg_exit`, `format_search_error_notice`, `execute_grep` | Protocol cases for ordinary code 2, late stderr after a limit stop, and long error lines |
| Shared truncation, details, and returned content | `truncate_head`, `truncate_line`, `format_size`, `text_result` | `differential_grep_numbers`, protocol cases, and real-rg execution pass against the current pin |

## Removed or changed behavior

- Context comes from ripgrep events, not by reading each matched file and rebuilding surrounding lines. A file read now occurs only when a line is omitted or lacks decodable text.
- Fractional context and limits are floored before they reach ripgrep or the collector. Context is capped at `Number.MAX_SAFE_INTEGER`.
- Reaching exactly the requested number of matches does not by itself produce a limit notice. Ripgrep's trailing context is retained; matches inside it display as context.
- Non-string event paths and line numbers are not treated as filenames or passed to path formatting. `text` and `bytes` use the source decoder; a null event still throws at the event type access boundary.
- Code-2 searches without a limit stop can return matches with a bounded unsearchable-path notice instead of discarding all results. A limit stop with matches keeps stderr notices written before the stop, as pinned grep.ts:372-375. The protocol differential has deterministic cases for stderr before the stop (notice kept) and stderr only after the stop (no notice); both match the pinned source.
- Ripgrep config is disabled. `.gitignore` works outside repositories. Directory-qualified include/exclude globs are filtered relative to the search root, and `./` is anchored there.
- The e731bb033 re-pin also changes limit handling so a match inside the last allowed match's trailing context does not set `matchLimitReached`; the TypeScript regression is in `packages/coding-agent/test/tools.test.ts`.
- The e731bb033 re-pin preserves POSIX filename backslashes by normalizing path separators only; the TypeScript regression is in `packages/coding-agent/test/suite/regressions/grep-posix-backslash.test.ts`.

## Explicit-file filter delta (`4e9a89085`, `ca9ba92c4`)

`prepare_grep_search` checks a leading-`!` glob against the cwd-relative path of an explicit file. `record_rg_chunk` drops excluded output before JSON event parsing but still drains ripgrep and handles its exit. Directory searches still filter events against the search root. `format_path` still displays an explicit file's basename.

VERIFIED against both TypeScript revisions with `coding-agent-grep-tool-oracle.ts`: `!src/*.ts` on `src/main.ts` changes from `main.ts:1: needle` at `0da55c1d3` to `No matches found` at `ca9ba92c4`; the other six file and directory filter cases do not change. Native regression: `grep_rg::grep_globs_distinguish_explicit_files_and_directories`.

## Current-pin proof and gaps

- Existing `suite_tools::differential_grep_tool`, `grep_rg`, the grep abort/argv/numeric/child/close/pipe targets, and `suite_interactive::differential_grep_render_sequence` cover the 258073c32 baseline. VERIFIED: the current-pin `suite_tools::differential_grep_tool::coding_agent_grep_tool_matches_the_pinned_typescript_source` passes 1/1 with both e731bb033 regressions.
- `cargo test -p pi-coding-agent --test differential_grep_protocol` passes 2/2 tests, including delayed stderr after the pinned-source limit stop and buffered-stderr suppression in Rust: `/tmp/pi-rust-repin2/triage-tools/isolated/09_differential_grep_protocol-after-ad759e440-b7ae85f2d.log`.
- `suite_core_4::path_utils` passes 11 tests; `suite_core_2::differential_path_utils` passes its pinned-source differential.
- The touched-crate Clippy and formatting checks must still run after the limit-stop stderr change. Source inventory validates 846 rows / 202,480 lines with statuses done430, gap23, partial2, todo391.
- `rust-code-analysis-cli` is unavailable; manual changed-line review found no warning suppressions or unresolved readability issues.

INFERRED: ripgrep's parallel directory walk can emit the same matching paths in different orders across separate oracle/native runs. Rust preserves ripgrep's emitted order; multi-file glob assertions compare sorted output lines, like the changed TypeScript regression sorts its results. This is an external scheduling gap, not a sorting deviation.

Approved runtime gaps remain: Node/V8/libuv scheduling, stream chunk partitioning and CRLF timing, OS/runtime fault shapes outside tested boundaries, Windows behavior, and V8 stack text.
