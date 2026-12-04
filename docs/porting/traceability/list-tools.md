# Coding-agent list tools traceability

Pinned source: `packages/coding-agent/src/cli/list-tools.ts` at `258073c32c31095f6c887f64585f3820893aa130` (73 lines).

Rust: `crates/pi-coding-agent-tools/src/cli/list_tools.rs`; the coding-agent facade re-exports it. CLI and interactive consumers use the same formatter.

## Current-pin deltas

**VERIFIED (pinned source diff):** Descriptions replace each ECMAScript whitespace run with one space and trim both ends. The formatter returns normalized text when its visible width is at most 54 columns; otherwise, it takes a strict 51-column slice, trims its end, and appends `...`. Table widths, right padding, and dash separators use visible terminal columns.

Rust now normalizes with `is_js_whitespace_unit`, truncates with `pi_tui::slice_by_column(..., true)`, and uses `pi_tui::visible_width` for column widths and padding. It preserves source labels, active flags, locale name sorting, empty output, and the `console.log` newline. The shared tools and [extensions inventory](list-extensions.md) table builder pads non-final cells to their column widths using visible terminal columns and joins cells with two spaces. It applies JavaScript `trimEnd` semantics to the complete row, including when the final cell is empty. The separator row is built independently from column-width dash runs joined with two spaces.

## Behavior and proof mapping

| TypeScript behavior | Rust proof |
|---|---|
| Empty list returns `Available tools: none` | `list_tools_matches_the_pinned_typescript_source`, fixture 28500 |
| Preserve `extension:` and `sdk` source labels; map `<builtin:...>` paths to `builtin`; otherwise use the raw source | Pinned differential fixture 28501 |
| Collapse whitespace runs, trim both ends, and do not truncate when normalized visible width is at most 54 | Pinned differential fixtures 28502, 28504, and 28505 |
| Truncate over-width descriptions with a strict visible-column slice plus `...`; do not split a wide grapheme at the boundary | Pinned differential fixture 28502; `astral_truncation_respects_display_columns_without_splitting_wide_characters` |
| Measure names, sources, descriptions, padding, and dash runs by visible width | Pinned differential fixture 28505 (CJK names/source and combining-mark description) |
| Sort tool names with locale comparison; mark active flags using a borrowed exact-name set independently of sorting. Duplicate or unknown active names do not add rows. | Existing `differential_list_tools` case; pinned differential fixtures 28503 and 28501–28502 |
| Append the `console.log` newline | `list_tools_appends_the_console_log_newline` |

The source oracle runs from `crates/pi-coding-agent/tests/differential_list_tools.rs` against the pinned TypeScript module. Six fixtures cover empty output, source/active flags, ASCII/CJK/astral truncation, locale ordering, whitespace normalization, and combining-mark/CJK column widths. The source module has no standalone TypeScript test file.

## Test status

**VERIFIED (pinned Node v26.11.1 + Rust):** `PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 CARGO_BUILD_JOBS=4 cargo test -p pi-coding-agent --test suite_tools differential_list_tools:: -- --nocapture` passes 3/3 native tests. The frozen TypeScript output comparison is byte-for-byte and matches all six fixtures (`/tmp/pi-rust-repin2/cli/logs/list-tools-targeted-current-pin.log`).

## Discrepancies

No discrepancy remains in the audited current-pin branches.
