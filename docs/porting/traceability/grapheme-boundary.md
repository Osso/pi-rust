# `tui/src/grapheme-boundary.ts` traceability

Source: `packages/tui/src/grapheme-boundary.ts` (11 lines). Rust: `crates/pi-tui/src/grapheme_boundary.rs`.

| TypeScript export | Rust item | Tests |
|---|---|---|
| `graphemeStartAt(graphemes, offset)` | `grapheme_start_at` | input/editing/sticky integration tests |

The helper returns the start of the first `(index, segment)` whose end is greater than `offset`; otherwise it returns `offset`. Callers use it after edits that can merge graphemes. `input::set_value_clears_undo_and_snaps_cursor_to_a_grapheme_boundary`, edit/join tests, and vertical movement tests cover the observable boundaries. Ranges use UTF-16 units.
