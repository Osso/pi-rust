# Table cell alignment

Pinned source: `packages/tui/src/components/table-cell.ts` at `258073c32` (12 lines). Rust implementation: `crates/pi-tui/src/components/markdown/table_cell.rs`.

`pad_table_cell` computes the remaining visible width, puts all spare columns before right-aligned text, splits spare columns with the floor on the left for centered text, and puts them after left/default-aligned text. It measures terminal-visible width, not UTF-8 bytes or UTF-16 units. Markdown passes each GFM alignment marker to both header and body cells.

| Behavior | Rust path | Proof |
|---|---|---|
| Left, center, and right padding | `pad_table_cell` | `table_cells_follow_left_center_and_right_alignment`, `renders_table_with_alignment` |
| Wide characters and ANSI-styled content use visible width | `pad_table_cell`, `visible_width` | `keeps_wide_character_columns_visible_when_a_long_cell_wraps`, wrapped code/link table tests |

Status: done. The full Markdown target passes 92/92; no new public API or dependency.
