# diff.ts

Source: `coding-agent/src/modes/interactive/components/diff.ts`
Rust: `crates/pi-coding-agent-tool-support/src/modes/interactive/components/diff.rs`
Shared diff: `crates/pi-coding-agent-tool-support/src/core/tools/jsdiff.rs` (`diff_words`, `diff_words_with_space`)

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `parseDiffLine` (match / no match; dotAll content) | `parse_diff_line` | current-pin differential, including `diff --git`, `---`, `+++`, `@@` non-matches and U+2028/U+2029 content |
| `replaceTabs` | `replace_tabs` | current-pin differential includes tab-to-space intra-line changes, expanded per unchanged/changed part |
| `renderIntraLineDiff` shared indentation, whitespace-sensitive removed/added/keep parts, first-part leading whitespace | `render_intra_line_diff` | current-pin differential covers leading spaces, whitespace-only changes, tab changes, and multibyte separator content |
| single removed+added pair → intra-line diff | `render_diff` | differential cases 1-16 |
| multiple removed/added → plain lines | `render_diff` | differential case 2 |
| standalone added line | `render_diff` | differential case 3 |
| context line | `render_diff` | differential cases 1-4 |
| trailing empty line from `split("\n")` | `render_diff` | differential case 11 (`""` input) |
| `RenderDiffOptions.filePath` (unused in source) | omitted | source ignores it |
| `Diff.diffWords` tokenizer (word/whitespace/punctuation stitching) | `jsdiff::tokenize_words` | existing diff cases and edit-tool differentials |
| `Diff.diffWordsWithSpace` tokenizer and exact whitespace equality | `jsdiff::tokenize_word_parts`, `Mode::WordsWithSpace` | current-pin component differential 1/1; existing `diffWords` raw-flags and edit-diff differentials remain passing |
| `WordDiff.equals` (`trim()` comparison) | `jsdiff::tokens_equal` (`Mode::Words`) | differential cases 6-9 |
| `WordDiff.join` (strip leading whitespace from non-first tokens) | `jsdiff::join_tokens` (`Mode::Words`) | differential cases 6-9 |
| `WordDiffWithSpace.equals/join` | exact token comparison and joining in `Mode::WordsWithSpace` | re-pin component differential pending |
| `postProcess` whitespace dedupe (insert/delete/both, start/end keeps, overlap) | `jsdiff::dedupe_change_object_whitespace` | differential cases 6-9 |
| line diff unchanged | `jsdiff::diff_lines` (`Mode::Lines`) | existing edit differential suites |

Re-pin `258073c32`: `interactive_leaf_helpers_match_the_pinned_typescript_source` passes 1/1, including `diffWordsWithSpace`, shared indentation, raw tab changes and U+2028/U+2029. `agent_core_lossless_edit::raw_word_diff_flags_and_values_match_frozen_dependency` and `differential_edit_diff::coding_agent_edit_diff_matches_the_pinned_typescript_source` pass 1/1 each, confirming existing `diffWords`/edit behavior is retained. `pi-coding-agent-tool-support` and `pi-coding-agent` Clippy pass.

Adaptations: both diff APIs use default options only (no `ignoreCase`, `oneChangePerToken`, `intlSegmenter`, `maxEditLength`, `timeout`); the Rust port implements the two reachable word modes. The tokenizer uses the JavaScript `\s` set rather than Unicode `White_Space` so word boundaries match the source. Unreachable jsdiff option paths remain excluded.

Bug hunt 2026-11-30: `parseDiffLine` regex backtracking: a whitespace run followed by digits and no separator (`- 123`, `  7`) uses the last space as separator with an empty line number, as V8 does; Rust rejected it and colored the line as context. Proof: added cases in `interactive_leaf_helpers_match_the_pinned_typescript_source` (TS differential).
