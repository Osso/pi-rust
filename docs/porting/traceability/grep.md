# grep.ts — 258073c32 traceability

Frozen source: `packages/coding-agent/src/core/tools/grep.ts` at `258073c32`, selected by [source lock](../source-lock.json). Rust: `crates/pi-coding-agent-tools/src/core/tools/grep.rs`. Contract: [grep tool spec](../../specs/grep-tool.md). The prior `4f9e6f8a4` proof is not evidence for this pin; current-pin proof is listed below.

## Symbol and branch map

| TypeScript symbols or branch | Rust mapping | Behavioral proof |
|---|---|---|
| `grepSchema`, `DEFAULT_LIMIT`, `GrepToolDetails`, `GrepOperations`, `GrepToolOptions` | `grep_schema`, constants, `GrepOperations`, `GrepToolOptions` | `suite_tools::differential_grep_tool` and protocol tests |
| `formatGrepCall`, `formatGrepResult` | `format_grep_call`, `format_grep_result`, `render_call`, `render_result` | Existing grep renderer cases in `differential_grep_render_sequence` |
| `createGrepToolDefinition`, `createGrepTool` | `create_grep_tool_definition`, `create_grep_tool` | Tool differential and existing descriptor/renderer tests |
| Context and limit normalization | `execute_grep`; floor positive context, cap at the safe integer maximum, floor the effective limit | Added fractional-limit, trailing-context, and exact-limit cases in `differential_grep_tool` |
| `isInsideGitRepo` use and ripgrep argv | `path_utils::is_inside_git_repo`, `rg_arguments`; `--no-config`, conditional `--no-require-git`, context, glob, and search operands | `grep_rg` argv/config tests; `.gitignore` and glob cases in `differential_grep_tool`; `suite_core_4::path_utils` |
| `decodeRgText`, match/context event parsing | `decode_rg_text`, `record_match_line`; string text precedes base64 bytes; malformed JSON and ineligible fields are skipped; JSON null retains the source TypeError boundary | `differential_grep_protocol` |
| `GrepLineCollector.add` | `MatchCollection::add`; preserves rg context events, suppresses duplicate matches inside trailing context, and distinguishes a full limit from a cut-off limit | Protocol event histories and real-rg exact/trailing-limit cases |
| Match/context line formatting and `getFileLines` | `format_grep_line`, `indexed_line`, `read_cached_file_lines`; only missing/omitted line text triggers cached file reads | Real-rg CR, CRLF, overlap, invalid UTF-8, and omitted-long-line cases; protocol omitted/context cases |
| `formatPath` | `format_path`; directory-relative labels keep names such as `..cfg` inside the search root | Real-rg `..cfg` case and existing path/argv differential |
| Child stream, abort, and close handling | `collect_matches`, `drain_rg_child`, `record_rg_chunk`, `stop_rg_child`, `cancellation`, `check_rg_exit` | Existing grep abort, close, pipe-error, and protocol targets; rerun against the current pin |
| Partial search errors and output notices | `check_rg_exit`, `format_search_error_notice`, `execute_grep` | Protocol cases for code 2, limit-stop stderr, and long error lines |
| Shared truncation, details, and returned content | `truncate_head`, `truncate_line`, `format_size`, `text_result` | Existing numeric/protocol/real-rg cases; rerun against the current pin |

## Removed or changed behavior

- Context comes from ripgrep events, not by reading each matched file and rebuilding surrounding lines. A file read now occurs only when a line is omitted or lacks decodable text.
- Fractional context and limits are floored before they reach ripgrep or the collector. Context is capped at `Number.MAX_SAFE_INTEGER`.
- Reaching exactly the requested number of matches does not by itself produce a limit notice. Ripgrep's trailing context is retained; matches inside it display as context.
- Non-string event paths and line numbers are not treated as filenames or passed to path formatting. `text` and `bytes` use the source decoder; a null event still throws at the event type access boundary.
- Code-2 searches can return matches with a bounded unsearchable-path notice instead of discarding all results. The limit-stop path also retains stderr errors.
- Ripgrep config is disabled. `.gitignore` works outside repositories. Directory-qualified include/exclude globs are filtered relative to the search root, and `./` is anchored there.

## Current-pin gaps

Approved runtime gap: Node/V8/libuv scheduling, stream chunk partitioning and CRLF timing, OS/runtime fault shapes outside the tested boundaries, Windows behavior, and V8 stack text are not emulated. No new parity gap is claimed for realistic inputs. Re-run existing grep abort/close/pipe/render/number targets before closing this row.
