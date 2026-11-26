# Grep tool

Match `coding-agent/src/core/tools/grep.ts` at pin `258073c32`. [Module trace](../porting/traceability/grep.md).

## Contract

- Search a path with ripgrep. Return matching lines with file paths and line numbers. Respect `.gitignore`, including outside Git repositories.
- Ignore ambient ripgrep configuration with `--no-config`. Add `--no-require-git` only when no ancestor of the search path has a `.git` marker.
- Apply limits as the source does: `context` is zero unless positive, then floor it and cap it at `Number.MAX_SAFE_INTEGER`; `limit` is `Math.max(1, Math.floor(limit ?? 100))`. Preserve JavaScript number behavior.
- Keep glob filtering compatible with `.gitignore`. A leading `./` anchors to the search root. Directory-qualified patterns use minimatch against paths relative to that root; simple filename patterns use ripgrep's type filter, and simple exclusions use `--glob`. Preserve ripgrep event order.
- Use ripgrep's `match` and `context` events for output. Decode `text` fields before base64 `bytes` fields. Read a file only when ripgrep omits a line or supplies no text. Cache those reads per execution.
- Print each line once. A match inside the last allowed match's trailing context is context output. Show the match-limit notice only when the limit cut off later matches.
- Preserve ripgrep line numbers for CRLF and bare-CR content. Normalize line text as the source does, truncate long lines, and keep the result within the shared byte cap.
- If ripgrep exits with code 2 without a match-limit stop, keep matches and report unsearchable paths. When the search stops at the match limit, suppress stderr notices, including errors buffered before the stop. This is an approved re-pin rule. VERIFIED: the pinned TypeScript can retain already-buffered stderr after a limit stop, so this rule is stricter than the oracle for that timing window. Show only the final 160 UTF-16 units of a long first error line and count later lines.
- Keep missing-tool, invalid-pattern process, abort, and renderer behavior at the source boundary. Render errors only; preserve the existing warning details and expansion hint.

## Implementation and tests

- `crates/pi-coding-agent-tools/src/core/tools/grep.rs` implements the tool, event collector, formatting, errors, and renderers.
- `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs` implements glob argv and filtering.
- `crates/pi-coding-agent-tool-support/src/core/tools/path_utils.rs` implements ancestor `.git` detection and read-path resolution.
- `crates/pi-coding-agent/tests/differential_grep_tool.rs` compares real-rg execution and the re-pin fixtures with the pinned source.
- `crates/pi-coding-agent/tests/differential_grep_protocol.rs` compares event decoding, context, omitted lines, limits, and partial search errors.
- `crates/pi-coding-agent/tests/grep_rg.rs` checks argv and verifies that `RIPGREP_CONFIG_PATH` does not change grep behavior.
- `crates/pi-coding-agent/tests/path_utils.rs` checks ancestor `.git` detection through `suite_core_4`.
