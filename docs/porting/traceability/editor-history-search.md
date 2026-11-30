# `tui/src/components/editor-history-search.ts` traceability

Source: `packages/tui/src/components/editor-history-search.ts` (29 lines). Rust: `crates/pi-tui/src/components/editor_history_search.rs`.

## Exports

| TypeScript export | Rust item | Tests |
|---|---|---|
| `historySearchPreviewLine(entry, query)` | `history_search_preview_line` | `editor_history` preview and query tests |
| `highlightHistorySearchMatch(text, query)` | `highlight_history_search_match` | `editor_history::highlights_history_matches_at_original_utf16_offsets` |

## Branches

| Source behavior | Rust behavior | Proof |
|---|---|---|
| Split CRLF/LF; discard blank and fenced-code delimiter lines | Normalize CRLF, split on LF, filter trimmed empty/` ``` ` | multiline reverse-search preview tests |
| Select first case-insensitive query match, else first displayable line | Lowercase each displayable line; preserve the original line | preview-selection tests |
| Compare equal-length source-text windows before styling | Iterate UTF-16 windows and wrap the first match in reverse-video ANSI | highlight test with expansion-sensitive Unicode |
| Empty/no match leaves text unchanged | Return owned input unchanged | highlight tests |

Rust uses `JsString` so slice offsets and ANSI output retain UTF-16 behavior. Case conversion uses Rust Unicode lowercase, not JavaScript locale services; see the editor traceability note on locale folding.
- Bug-hunt fix (w47): cancelling reverse search restores the draft without first installing the selected entry (one `onChange`). Test `cancelling_reverse_search_reports_only_the_restored_draft`.
