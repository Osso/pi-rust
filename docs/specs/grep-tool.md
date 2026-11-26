# Grep tool

The grep tool searches files with ripgrep and returns formatted matches. This spec covers `packages/coding-agent/src/core/tools/grep.ts` across source pins `258073c32..e731bb033`. See the [traceability map](../porting/traceability/grep.md).

## What it must do

- [x] Search a path, return matching lines with file paths and line numbers, and respect `.gitignore`, including outside Git repositories.
- [x] Ignore ambient ripgrep configuration with `--no-config`. Add `--no-require-git` only when no ancestor of the search path has a `.git` marker.
- [x] Apply limits as the source does: `context` is zero unless positive, then floor it and cap it at `Number.MAX_SAFE_INTEGER`; `limit` is `Math.max(1, Math.floor(limit ?? 100))`. Preserve JavaScript number behavior.
- [x] Keep glob filtering compatible with `.gitignore`. A leading `./` anchors to the search root. Directory-qualified patterns use minimatch against paths relative to that root; simple filename patterns use ripgrep's type filter, and simple exclusions use `--glob`. Preserve ripgrep event order.
- [x] Use ripgrep's `match` and `context` events for output. Decode `text` fields before base64 `bytes` fields. Read a file only when ripgrep omits a line or supplies no text. Cache those reads per execution.
- [x] Print each line once. A match inside the last allowed match's trailing context is context output. Report a match-limit notice only when a later match falls outside that context window and is cut off.
- [x] Preserve ripgrep line numbers for CRLF and bare-CR content. Normalize line text as the source does, truncate long lines, and keep the result within the shared byte cap.
- [x] If ripgrep exits with code 2 without a match-limit stop, keep matches and report unsearchable paths. When the search stops at the match limit and has matches, keep the unsearchable-path notices ripgrep wrote before it was stopped. Show only the final 160 UTF-16 units of a long first error line and count later lines.
- [x] Preserve literal backslashes in POSIX filename components. Normalize path separators, not filename characters.
- [x] Keep missing-tool, invalid-pattern process, abort, and renderer behavior at the source boundary. Render errors only; preserve the existing warning details and expansion hint.

## How it works

- See the [grep traceability map](../porting/traceability/grep.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/grep.rs`: grep execution, event collection, result formatting, errors, and renderers.
- `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs`: ripgrep glob arguments and directory-qualified filtering.
- `crates/pi-coding-agent-tool-support/src/core/tools/path_utils.rs`: search-root and `.git` path behavior.
- `crates/pi-coding-agent-tool-support/src/core/tools/truncate.rs`: shared output and line truncation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_grep_tool.rs`: real-ripgrep results compared with the pinned TypeScript tool, including the trailing-context-only and POSIX backslash cases.
- `crates/pi-coding-agent/tests/differential_grep_protocol.rs`: event decoding, context, omitted lines, limits, and partial search errors.
- `crates/pi-coding-agent/tests/grep_rg.rs`: ripgrep arguments, missing binary, and ambient configuration behavior.
- `crates/pi-coding-agent/tests/differential_grep_abort_windows.rs`, `differential_grep_child_abort.rs`, `differential_grep_close_error.rs`, and `differential_grep_pipe_errors.rs`: abort and process-boundary behavior.
- `crates/pi-coding-agent/tests/differential_grep_numbers.rs` and `differential_grep_render_sequence.rs`: numeric inputs and rendering.

## Known gaps (current cycle)

None for this re-pin. The POSIX backslash regression skips Windows; see [Out of scope](#out-of-scope).

## Out of scope

- Windows behavior for POSIX filenames containing a backslash; the pinned TypeScript regression skips Windows.
