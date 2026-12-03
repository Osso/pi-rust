# `utils.ts` traceability — pin 258073c32

Source: `packages/tui/src/utils.ts`. Rust: `crates/pi-tui/src/utils.rs` plus generated `unicode_tables.rs`. The ANSI wrapper moved to `wrap-ansi.ts`; see [its trace](wrap-ansi.md).

## Exported symbols and branches

| TypeScript symbol / behavior | Rust mapping | Proof |
|---|---|---|
| `getGraphemeSegmenter`, `getWordSegmenter` | internal `unicode-segmentation` / ICU4X operations | segmentation through text and word-navigation tests |
| `cjkBreakRegex`, `PUNCTUATION_REGEX` | generated CJK predicate and internal punctuation predicate used by `word_navigation.rs` | CJK wrapping and word-navigation tests |
| `visibleWidth`, `graphemeWidth`, emoji and Unicode-width branches | Unicode tables, `grapheme_width`, `visible_width`; tab width is 3 | native corpus, pinned differential, broad codepoint/emoji/flag corpus |
| `normalizeTerminalOutput` | `normalize_terminal_output` | pinned differential; tabs and Thai/Lao vowels normalize only in visible text, not OSC/APC payloads |
| `extractAnsiCode` | `extract_ansi_code` | complete extracted-sequence stream comparison, including OSC/APC BEL/ST |
| `AnsiCodeTracker`, OSC 8 parse/format and line-end closure | internal `AnsiCodeTracker`, `parse_osc8_hyperlink`, `format_osc8_*` | wrap behavior tests and pinned differential |
| `isWhitespaceChar` | `is_whitespace_char` | ECMAScript whitespace differential |
| `applyBackgroundToLine` | `apply_background_to_line` | native and pinned callback-output comparison |
| `truncateToWidth` and internal fragment/finalization helpers | `truncate_to_width`, `truncate_to_width_with`, `truncate_fragment_to_width`, `finalize_truncated_result` | ASCII/Unicode/tab/ANSI/padding differential, including OSC 8 closure before ellipsis |
| `sliceByColumn`, `sliceWithWidth` | `slice_by_column`, `slice_with_width` | wide-grapheme, strict-boundary, ANSI-order and pinned differential tests |
| `extractSegments` | `extract_segments` | before/after/style differential; wide grapheme overlap at `afterStart` becomes spaces |

`wrapTextWithAnsi` and its token helpers are no longer exported from this file. Rust retains their implementation beside the shared ANSI tracker; see [wrap-ansi trace](wrap-ansi.md).

## Re-pin changes

- `normalizeTerminalOutput` expands visible tabs to three spaces and decomposes Thai/Lao AM vowels. It leaves OSC/APC payloads unchanged.
- Truncation closes an active OSC 8 hyperlink before the reset and ellipsis. BEL and ST terminators stay unchanged.
- `sliceWithWidth` emits pending style codes before a code at the slice boundary and does not carry APC sequences as styling.
- `extractSegments` fills the overlap with spaces when `afterStart` cuts through a wide grapheme.
- The unused `isPunctuationChar` export was removed in TypeScript and Rust. The internal punctuation predicate remains for `word-navigation.ts`.
- TS-only `noUncheckedIndexedAccess` guards do not change valid-input behavior; Rust already uses checked access.

## Proof

- Native utility tests: `crates/pi-tui/tests/utils.rs`.
- Frozen-source matrix: `crates/pi-tui/tests/differential_utils.rs` (all 10 tests pass against the new pin, including the broad width corpus).
- Lossless UTF-16 cases: `crates/pi-tui/tests/raw_utils.rs` through `oracle/raw-tui-oracle.ts`.
- Wrapping tests and oracle selection: [wrap-ansi trace](wrap-ansi.md).

A local debug-build probe timed `strip_terminal_sequences` with 32,768 ASCII `x` characters between `ESC[31m` and `ESC[0m`. All 11 outputs per build matched the plain text; median of nine calls after two warmups: 25.156 ms at `e9523f275`, 1.760 ms after borrowing the input for each ANSI check, and 0.051 ms at `9bbcd4a99` after copying visible runs. This measures stripping one styled line, not rendering a frame.

A separate debug-build probe measured `visible_width` on 4,096 repetitions of `a界e\u0301👩‍💻` (combining acute after `e`). Each of 11 calls returned 24,576 columns. Excluding two warmups, the median changed from 6.997 ms at `ce65d7e9a` to 5.940 ms at `993d5282a`. This times width calculation only.

No new dependency was added. Rust uses `JsString` for exact UTF-16 strings; invalid JavaScript runtime input types remain outside typed API scope.

## Re-pin e731bb033 delta (2026-11-26)

When an APC escape sequence begins exactly at `afterStart`, `extractSegments` now includes it in the after segment even before visible after-text starts. Rust checks the extracted sequence's APC introducer. The added case in `differential_utils::extract_segments_matches_the_pinned_typescript_source` and `utils.rs::extract_segments_keeps_apc_cursor_markers_at_the_start_of_after` cover the boundary. The filtered `suite_core extract_segments_` run passes 5 native and differential utility tests; `pi-tui` check/Clippy, fmt check, and inventory pass.