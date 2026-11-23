# scrollback.ts traceability

Source: `packages/tui/src/scrollback.ts` (19 lines at `258073c32`). Rust: private `crates/pi-tui/src/scrollback.rs`, called by `crates/pi-tui/src/tui.rs`.

| Source behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Find the new row for the prior viewport when rows above it change | `viewport_top_after_offscreen_change` compares the previous viewport suffix with the corresponding suffix in the next rows | `tui_render::keeps_rows_once_in_scrollback_when_rows_are_inserted_above_viewport` |
| Keep the old top when viewport rows no longer match or the next content is too short | helper returns `viewport_top` | `tui_render::repaints_the_viewport_when_offscreen_change_also_changes_visible_rows` |
| Repaint from the selected row without clearing scrollback; preserve Kitty image cleanup and renderer state | `repaint_viewport_from`; used for upward shrink and offscreen changes, with the source full-render fallback when the next tail contains an image | both `tui_render` regressions and the existing shrink cases |

The insertion regression repeats grow, shrink, regrow, and same-height offscreen changes. It checks that body rows remain once in the terminal buffer, the visible tail stays stable, and the renderer does not clear scrollback. Proof: `cargo test -p pi-tui --test tui_render` passes 30/30 and `cargo test -p pi-tui --test suite_interactive render_region::` passes 18/18. Status: done.
