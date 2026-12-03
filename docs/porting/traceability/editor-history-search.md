# `tui/src/components/editor-history-search.ts` traceability

Source: `packages/tui/src/components/editor-history-search.ts`, at common pin `057ff305b`, byte-identical to highlight delta `5a2e829f98d941570ca18292e8ddee10d59dcf4c`. Integrated proof: `c46ff1aba` via `65d4d4cac`. Rust: `crates/pi-tui/src/components/editor_history_search.rs`.

## Exports

| TypeScript export | Rust item | Tests |
|---|---|---|
| `historySearchPreviewLine(entry, query)` | `history_search_preview_line` | `editor_history` preview and query tests |
| `highlightHistorySearchMatch(text, query)` | `highlight_history_search_match` | `editor_history::highlights_history_matches_at_original_utf16_offsets` and `editor_history_search::tests` |

## Branches

| Source behavior | Rust behavior | Proof |
|---|---|---|
| Split CRLF/LF; discard blank and fenced-code delimiter lines | Scan UTF-16 lines up to the first match; remove LF and its optional preceding CR. A final bare CR is part of the line. | multiline reverse-search preview tests; `preview_distinguishes_crlf_from_a_final_bare_cr` |
| Select first case-insensitive query match, else first displayable line | Lowercase each displayable line; preserve the original line | preview-selection tests |
| Find the first lowercase query in the whole lowercased preview | Use the UTF-16 match offsets directly when lengths agree, retaining final-sigma context | Exact upstream `ΟΣ / ς` fixture selects `Σ`, not `ς` |
| `originalMatchRange`: lowercase changes preview length | Map offsets by grapheme. Keep offsets within unchanged-length graphemes; include an entire expanded grapheme when a boundary falls inside it. Style only the original text. | Exact upstream `İ / i̇` fixture selects `İ`; combining-mark boundary test and existing `İstanbul error log` render test |
| Empty/no match leaves text unchanged | Return owned input unchanged | highlight tests |

Rust uses `JsString` so slice offsets and ANSI output retain UTF-16 behavior. Case conversion uses Rust Unicode lowercase, not JavaScript locale services; see the editor traceability note on locale folding.
- Bug-hunt fix (w47): cancelling reverse search restores the draft without first installing the selected entry (one `onChange`). Test `cancelling_reverse_search_reports_only_the_restored_draft`.
