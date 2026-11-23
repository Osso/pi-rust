# `wrap-ansi.ts` traceability

Pinned source: `packages/tui/src/wrap-ansi.ts` (299 lines), commit `258073c32`. This module was split from `utils.ts`. Rust keeps the implementation in `crates/pi-tui/src/utils.rs` with the shared ANSI tracker and width helpers; no forwarding module or dependency is needed.

| TypeScript branch / export | Rust item | Proof |
|---|---|---|
| `wrapTextWithAnsi` empty input and per-line wrapping | `wrap_text_with_ansi`, `wrap_text_with_ansi_signed` | `wrap_ansi` tests; `differential_utils::wrap_text_with_ansi_matches_the_pinned_typescript_source` |
| split LF, CRLF, and CR while carrying styles | `split_lines`, tracker update in `wrap_text_with_ansi_signed` | `splits_lf_crlf_and_cr_lines_while_preserving_active_style` |
| tokenize ANSI-attached words, spaces, and CJK graphemes | `split_into_tokens_with_ansi` | native wrapping tests and differential corpus |
| break long words at grapheme boundaries; omit a grapheme wider than the full line | `break_long_word` | `omits_a_grapheme_that_is_wider_than_the_line` |
| drop overflow spaces and keep their style-closing codes on the prior line | `wrap_single_line`, `extract_ansi_codes`, `is_whitespace_token` | `keeps_style_closures_on_the_line_that_drops_a_wrapping_space` |
| trim whitespace before adding underline, strikethrough, or OSC 8 line-end closures | `AnsiCodeTracker::get_line_end_reset`, `wrap_single_line` | trimming, underline, strikethrough, and hyperlink tests |
| reopen active styles/links on continuation lines, preserving BEL or ST | `AnsiCodeTracker::get_active_codes`, `format_osc8_hyperlink` | `wrapped_hyperlinks_close_and_reopen_with_their_original_terminator`, differential corpus |
| constrain styled overlong whitespace to the requested width | `wrap_single_line` | `styled_whitespace_never_exceeds_the_line_width` |

Rust tests: `crates/pi-tui/tests/wrap_ansi.rs` (7 behavioral tests), existing `crates/pi-tui/tests/utils.rs`, and the pinned differential in `crates/pi-tui/tests/differential_utils.rs`. The oracle now imports `wrap-ansi.ts`, not the removed `utils.ts` export.

The public Rust wrapper accepts `usize`; component-internal signed width arithmetic remains in `wrap_text_with_ansi_signed`. Text values remain `JsString`; wrapping does not convert through lossy UTF-8.