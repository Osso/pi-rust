# `tui/src/editor-columns.ts` traceability

Source: `packages/tui/src/editor-columns.ts` (7 lines). Rust: `crates/pi-tui/src/editor_columns.rs`.

| TypeScript export | Rust item | Tests |
|---|---|---|
| `maxCursorColumn(text, allowEnd)` | `max_cursor_column(&JsString, bool)` | `editor_sticky`, `editor_paste` vertical-movement tests |

`allowEnd` selects the full text length for the final visual segment. Other segments stop at the start of the last grapheme. The helper returns the display-cell width of that prefix. `editor_sticky::` and `editor_paste::` validate wide graphemes and wrapped paste-marker lines through editor movement.
