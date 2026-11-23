# Terminal control filtering

Pinned source: `packages/tui/src/terminal-controls.ts` at `258073c32` (25 lines). Rust implementation: crate-private `crates/pi-tui/src/terminal_controls.rs`, called before Markdown lexing in `render_content`.

The filter removes C0 controls except tab and line feed, DEL, C1 controls, and recognized non-SGR ANSI sequences. It preserves SGR sequences, then Markdown replaces tabs with spaces. This prevents model or extension text from sending title, clipboard, cursor, or screen-control sequences to the terminal while retaining color and style.

| Behavior | Rust path | Proof |
|---|---|---|
| Preserve SGR and text; remove other controls | `strip_terminal_controls`, `render_content` | `strips_terminal_controls_but_preserves_sgr_and_content` |
| Keep tab and newline for the subsequent tab-expansion stage | `is_terminal_control`, `render_content` | `expands_tabs_after_removing_c1_terminal_controls`; CRLF assertions in the SGR test |

Status: done. The full Markdown target passes 92/92; no new public API or dependency.
