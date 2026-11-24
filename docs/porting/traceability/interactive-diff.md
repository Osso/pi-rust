# diff.ts

Source: `coding-agent/src/modes/interactive/components/diff.ts`
Rust: `crates/pi-coding-agent-tool-support/src/modes/interactive/components/diff.rs`
Shared diff: `crates/pi-coding-agent-tool-support/src/core/tools/jsdiff.rs` (`diff_words`, `diff_words_with_space`)

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `parseDiffLine` (match / no match; dotAll content) | `parse_diff_line` | differential cases 1-11, including `diff --git`, `---`, `+++`, `@@` non-matches; U+2028/U+2029 re-pin cases pending |
| `replaceTabs` | `replace_tabs` | re-pin tabs are expanded after raw-text diffing, including tab-to-space changes; differential pending |
| `renderIntraLineDiff` shared indentation, whitespace-sensitive removed/added/keep parts, first-part leading whitespace | `render_intra_line_diff` | differential cases 1-16; re-pin whitespace and indentation cases pending |
| single removed+added pair → intra-line diff | `render_diff` | differential cases 1-16 |
| multiple removed/added → plain lines | `render_diff` | differential case 2 |
| standalone added line | `render_diff` | differential case 3 |
| context line | `render_diff` | differential cases 1-4 |
| trailing empty line from `split("\n")` | `render_diff` | differential case 11 (`""` input) |
| `RenderDiffOptions.filePath` (unused in source) | omitted | source ignores it |
| `Diff.diffWords` tokenizer (word/whitespace/punctuation stitching) | `jsdiff::tokenize_words` | existing diff cases and edit-tool differentials |
| `Diff.diffWordsWithSpace` tokenizer and exact whitespace equality | `jsdiff::tokenize_word_parts`, `Mode::WordsWithSpace` | re-pin component differential pending |
| `WordDiff.equals` (`trim()` comparison) | `jsdiff::tokens_equal` (`Mode::Words`) | differential cases 6-9 |
| `WordDiff.join` (strip leading whitespace from non-first tokens) | `jsdiff::join_tokens` (`Mode::Words`) | differential cases 6-9 |
| `WordDiffWithSpace.equals/join` | exact token comparison and joining in `Mode::WordsWithSpace` | re-pin component differential pending |
| `postProcess` whitespace dedupe (insert/delete/both, start/end keeps, overlap) | `jsdiff::dedupe_change_object_whitespace` | differential cases 6-9 |
| line diff unchanged | `jsdiff::diff_lines` (`Mode::Lines`) | existing edit differential suites |

Re-pin `258073c32`: `renderIntraLineDiff` uses `diffWordsWithSpace`; it keeps identical leading indentation shared, diffs raw text, then expands tabs per output part. `parseDiffLine` uses dotAll to accept U+2028/U+2029 inside content. Focused differential pending.

Adaptations: both diff APIs use default options only (no `ignoreCase`, `oneChangePerToken`, `intlSegmenter`, `maxEditLength`, `timeout`); the Rust port implements the two reachable word modes. The tokenizer uses the JavaScript `\s` set rather than Unicode `White_Space` so word boundaries match the source. Unreachable jsdiff option paths remain excluded.
