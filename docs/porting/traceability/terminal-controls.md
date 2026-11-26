# Terminal control filtering

Pinned source: `packages/tui/src/terminal-controls.ts` at `258073c32` (25 lines). Rust implementation: crate-private `crates/pi-tui/src/terminal_controls.rs`, called before Markdown lexing in `render_content`.

The filter removes C0 controls except tab and line feed, DEL, C1 controls, and recognized non-SGR ANSI sequences. It preserves SGR sequences, then Markdown replaces tabs with spaces. This prevents model or extension text from sending title, clipboard, cursor, or screen-control sequences to the terminal while retaining color and style.

| Behavior | Rust path | Proof |
|---|---|---|
| Preserve SGR and text; remove other controls | `strip_terminal_controls`, `render_content` | `strips_terminal_controls_but_preserves_sgr_and_content` |
| Keep tab and newline for the subsequent tab-expansion stage | `is_terminal_control`, `render_content` | `expands_tabs_after_removing_c1_terminal_controls`; CRLF assertions in the SGR test |

Status: done for the 258073c32 baseline. The full Markdown target passes 92/92; no new public API or dependency.

## Re-pin e731bb033 delta (2026-11-26)

The source now extracts complete ECMA-48 CSI sequences before the narrower renderer-code extractor. It drops cursor movement/private CSI controls and retains only SGR sequences. Rust adds the same parameter/intermediate/final-byte parser in `terminal_controls.rs`. The updated Markdown native test and `differential_markdown` cover `ESC[1A` and `ESC[?25l` while retaining SGR. Proof: `markdown` passes 93 tests and `differential_markdown` passes 2; `pi-tui` check/Clippy, fmt check, and inventory pass.
