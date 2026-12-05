# Grep tool

The grep tool searches files with ripgrep and returns formatted matches. This spec covers `packages/coding-agent/src/core/tools/grep.ts`, including the `4e9a89085` and `ca9ba92c4` filter changes. See the [traceability map](../porting/traceability/grep.md).

## What it must do

- [x] Search a path, return matching lines with file paths and line numbers, and respect `.gitignore`, including outside Git repositories.
- [x] Ignore ambient ripgrep configuration with `--no-config`. Add `--no-require-git` only when no ancestor of the search path has a `.git` marker.
- [x] Keep glob filtering compatible with `.gitignore`. For directory searches, apply directory-qualified inclusions and exclusions relative to the search root. A leading `./` anchors to that root. Pass simple filename patterns to ripgrep as type filters and simple exclusions as `--glob`. Preserve ripgrep event order.
- [x] When `path` names a single file, match directory-qualified exclusions against the file path relative to the working directory. For example, `glob: "!src/*.ts"` excludes `path: "src/main.ts"`. Positive globs and name-only exclusions do not filter an explicit file out of the results. Display the basename for an explicit file that matches.

## How it works

- See the [grep traceability map](../porting/traceability/grep.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/grep.rs`: grep execution, event collection, result formatting, errors, and renderers.
- `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs`: ripgrep glob arguments and directory-qualified filtering.
- `crates/pi-coding-agent-tool-support/src/core/tools/path_utils.rs`: search-root and `.git` path behavior.
- `crates/pi-coding-agent-tool-support/src/core/tools/truncate.rs`: shared output and line truncation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/grep_rg.rs`: file and directory glob results, ripgrep arguments, missing binary, and ambient configuration behavior.

## Known gaps (current cycle)

- [ ] Apply limits as the source does: `context` is zero unless positive, then floor it and cap it at `Number.MAX_SAFE_INTEGER`; `limit` is `Math.max(1, Math.floor(limit ?? 100))`. Preserve JavaScript number behavior — no automated test since the TS oracle removal.
- [ ] Use ripgrep's `match` and `context` events for output. Decode `text` fields before base64 `bytes` fields. Read a file only when ripgrep omits a line or supplies no text. Cache those reads per execution — no automated test since the TS oracle removal.
- [ ] Print each line once. A match inside the last allowed match's trailing context is context output. Report a match-limit notice only when a later match falls outside that context window and is cut off — no automated test since the TS oracle removal.
- [ ] Preserve ripgrep line numbers for CRLF and bare-CR content. Normalize line text as the source does, truncate long lines, and keep the result within the shared byte cap — no automated test since the TS oracle removal.
- [ ] If ripgrep exits with code 2 without a match-limit stop, keep matches and report unsearchable paths. When the search stops at the match limit and has matches, keep the unsearchable-path notices ripgrep wrote before it was stopped. Show only the final 160 UTF-16 units of a long first error line and count later lines — no automated test since the TS oracle removal.
- [ ] Preserve literal backslashes in POSIX filename components. Normalize path separators, not filename characters — no automated test since the TS oracle removal.
- [ ] Keep missing-tool, invalid-pattern process, abort, and renderer behavior at the source boundary. Render errors only; preserve the existing warning details and expansion hint — no automated test since the TS oracle removal.

## Out of scope

- Windows behavior for POSIX filenames containing a backslash; the pinned TypeScript regression skips Windows.
