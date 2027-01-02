# Grep tool

The grep tool searches files with ripgrep and returns formatted matches.

## What it must do

Sandboxed searches use the [shared path expansion rules](find-tool.md#paths-and-processes).

- [x] Search a path, return matching lines with file paths and line numbers, and respect `.gitignore`, including outside Git repositories.
- [x] A missing search path (or one through a regular file) is `Path not found: <path>`; other local lookup failures (`ELOOP`, `EACCES`) report the Node `stat` error (QA round 97 follow-up, 2026-12-08). `edit_write_tools::grep_reports_a_symlink_loop_search_path_with_its_cause`.
- [x] Ignore ambient ripgrep configuration with `--no-config`. Add `--no-require-git` only when no ancestor of the search path has a `.git` marker.
- [x] Keep glob filtering compatible with `.gitignore`. For directory searches, apply directory-qualified inclusions and exclusions relative to the search root. A leading `./` anchors to that root. Pass simple filename patterns to ripgrep as type filters and simple exclusions as `--glob`. Preserve ripgrep event order.
- [x] A filename pattern may contain `:` (escaped, unescaped or in a bracket expression). ripgrep type definitions cannot hold one, so such a pattern selects every non-ignored file in ripgrep and results are filtered by the exact pattern on the file name (`grep_rg::grep_glob_with_a_colon_matches_the_exact_file_name`).
- [x] When `path` names a single file, match directory-qualified exclusions against the file path relative to the working directory. For example, `glob: "!src/*.ts"` excludes `path: "src/main.ts"`. Positive globs and name-only exclusions do not filter an explicit file out of the results. Display the basename for an explicit file that matches.
- [x] Apply limits as the source does: `context` is zero unless positive, then floor it and cap it at `Number.MAX_SAFE_INTEGER`; `limit` is `Math.max(1, Math.floor(limit ?? 100))`. Preserve JavaScript number behavior.
- [x] Use ripgrep's `match` and `context` events for output. Decode `text` fields before base64 `bytes` fields. Read a file only when ripgrep omits a line or supplies no text. Cache those reads per execution. For omitted lines, strip a UTF-8 byte order mark (BOM) or transcode BOM-marked UTF-16LE and UTF-16BE to UTF-8 so the reported match offsets identify the displayed match. Interpret match offsets before replacing invalid UTF-8, including on omitted lines.
- [x] Print each line once. Print the path on the first line and whenever the file changes. For consecutive lines from the same file, replace the path with exactly two spaces. Keep `:` around the match line number and `-` around the context line number. A match inside the last allowed match's trailing context is context output. Report a match-limit notice only when a later match falls outside that context window and is cut off.
- [x] Preserve ripgrep line numbers for CRLF and bare-CR content. Remove carriage returns and the final line feed from line text. Keep the result within the shared byte cap.
- [x] Limit line excerpts to 500 UTF-16 units without splitting surrogate pairs. Keep the prefix for context lines and when the first match fits in the prefix. Otherwise, show the first match with nearby text. If the match is too long to fit, show its start. Append `... [truncated]` if either end of the line is omitted. The 500-unit limit does not include the marker. Keep the truncation notice.
- [x] If ripgrep exits with code 2 without a match-limit stop, keep matches and report unsearchable paths. When the search stops at the match limit and has matches, keep the unsearchable-path notices ripgrep wrote before it was stopped. Show only the final 160 UTF-16 units of a long first error line and count later lines.
- [x] (2026-12-28) Accept a regex with a NUL escape (`\x00`, `\x{0}`, `\x{00}`, `\u0000`): pass `--text`, because ripgrep refuses such a pattern otherwise. Binary files are then searched as text (`grep_rg.rs::grep_finds_nul_bytes_in_a_binary_file`).
- [x] (2027-01-02) Stop a search after 30 s. Keep the matches found so far and say that the search is incomplete; without a match, say that only the files searched so far have none. Local and sandboxed searches use the same limit (`grep::rg_search::tests::a_search_over_the_time_limit_keeps_its_matches_and_says_that_it_is_incomplete`).
- [x] Preserve literal backslashes in POSIX filename components. Normalize path separators, not filename characters.
- [x] 2026-12-11 (QA bwrap-grep-perf): To prevent stalls on large trees, sandboxed grep runs ripgrep inside bwrap with the same ignore, binary, regex, glob, context, limit and missing-tool behavior as local grep. Search only the checked root and do not follow symlinks during traversal (`sandboxed_grep_matches_local_ripgrep`, `sandboxed_grep_skips_external_symlinks_and_rejects_named_links`, `grep_uses_real_ripgrep_argv_and_reports_missing_binary`).
- [x] Sandboxed grep shows notices once, in local grep order: match limit, byte limit, long lines (`grep_notices_match_the_local_grep_text_and_order`).
- [x] 2026-12-11 (QA r147 EEG F4): sandboxed grep on a missing path, or on a path through a regular file, inside the workspace reports `Path not found: <path>` like local grep (`bwrap_file_tools::sandboxed_tool_errors_match_local_errors`).
- [x] 2026-12-11 (QA r147 EEG F7): local and sandboxed grep remove the trailing `Consider enabling PCRE2 with the --pcre2 flag…` suggestion from `rg: regex parse error:` diagnostics. The tool has no `--pcre2` option. Other ripgrep errors keep their text (`grep::rg_search::tests::regex_errors_drop_the_pcre2_suggestion_of_pcre2_builds`, `bwrap_file_tools::sandboxed_tool_errors_match_local_errors`).
- [x] Keep missing-tool, invalid-pattern process, abort, and renderer behavior at the source boundary. Render errors only; preserve the existing warning details and expansion hint.

## How it works

- See the [grep traceability map](../porting/traceability/grep.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/grep.rs`: grep execution, result formatting and errors; `grep/rg_search.rs`: rg spawning and event collection; `grep/render.rs`: renderers.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/worker.rs`: workspace checks and sandboxed grep dispatch.
- `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs`: ripgrep glob arguments and directory-qualified filtering.
- `crates/pi-coding-agent-tool-support/src/core/tools/path_utils.rs`: search-root and `.git` path behavior.
- `crates/pi-coding-agent-tool-support/src/core/tools/truncate.rs`: shared output and line truncation.

## Tests asserting this spec

- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/operation_tests.rs::grep_notices_match_the_local_grep_text_and_order`: sandboxed grep notice text and order.
- `crates/pi-coding-agent/tests/grep_rg.rs`: file and directory glob results, ripgrep arguments, missing binary, and ambient configuration behavior.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_groups_consecutive_results_for_each_file` — path labels on file changes and indent and separators for consecutive matches and context.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_fractional_limits_and_trailing_context` — fractional and nonfinite limits, default and minimum limits, context flooring, exact trailing-context output and notice.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_uses_real_ripgrep_argv_and_reports_missing_binary` — context cap, scripted match/context decoding, text over bytes, per-execution cached reads, code-2 errors and errors before limit stop, missing binary, and running-child abort.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_preserves_literal_backslash_and_normalizes_crlf_and_bare_cr` — literal POSIX backslash and ripgrep line numbers across CRLF and bare CR.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_caps_long_lines_and_total_output` — 500-unit line and 10 KiB output cap, details and notices.
- `crates/pi-coding-agent/tests/grep_rg.rs` — late literal and regex matches, unchanged prefixes for early matches and context, Unicode-safe excerpts, matches in omitted and non-UTF-8 lines, and matches wider than the excerpt.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_shows_matches_in_omitted_lines_with_a_bom` — matches in lines that ripgrep omits from UTF-8, UTF-16LE, and UTF-16BE files with a BOM.
- `crates/pi-coding-agent/tests/grep_rg.rs::grep_invalid_pattern_errors_and_renderer_shows_only_errors` — invalid-pattern process error, hidden success, warning details and collapsed/expanded error preview.

## Out of scope

- Windows behavior for POSIX filenames containing a backslash.
- [x] Grepping an explicit path that is a named pipe (FIFO), including through a symlink, fails at once with `<path> is a named pipe (FIFO); file tools only read and write regular files` instead of waiting for a peer, locally and in the sandbox worker. A directory search skips named pipes and still searches regular files (QA r91; `edit_write_tools::file_tools_refuse_a_named_pipe_instead_of_blocking`, `bwrap::operation_tests::worker_file_operations_refuse_a_named_pipe`).
