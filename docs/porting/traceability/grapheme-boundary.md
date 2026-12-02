# `tui/src/grapheme-boundary.ts` traceability

Source: `packages/tui/src/grapheme-boundary.ts` (11 lines). Rust: `crates/pi-tui/src/grapheme_boundary.rs`.

| TypeScript export | Rust item | Tests |
|---|---|---|
| `graphemeStartAt(graphemes, offset)` | `grapheme_start_at` | input/editing/sticky integration tests |

The helper returns the start of the first `(index, segment)` whose end is greater than `offset`; otherwise it returns `offset`. Callers use it after edits that can merge graphemes. `input::keeps_cursor_out_of_graphemes_joined_by_edits_and_insertions` and vertical movement tests cover the observable boundaries. At `7c6278248`, loading an input value sets the cursor to its UTF-16 length directly; subsequent edits still use the helper. Ranges use UTF-16 units.
