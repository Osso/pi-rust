# `wrap-ansi.ts` traceability

Pinned source: `packages/tui/src/wrap-ansi.ts` at the [common pin](../source-lock.json), now `057ff305b`, byte-identical to published delta `1de45929aa634adfce34c28bd9a959ecb5820637`. Integrated proof: `698354c9d` and `268f0a926` via `23eb4dcdc`. This module was split from `utils.ts`. Rust keeps the implementation in `crates/pi-tui/src/utils.rs` with the shared ANSI tracker and width helpers; no forwarding module or dependency is needed.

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
| flush visible text before a long word; carry a zero-width prefix into its first fragment | `wrap_single_line`, `break_long_word` | `carries_style_into_a_long_word_but_preserves_an_explicit_blank_row`, `carries_link_into_a_long_word_without_an_empty_link_row`, `keeps_a_semantic_marker_and_raw_utf16_on_the_first_word_fragment` |

At width 3, executing `wrapTextWithAnsi` at parent `5a2e829f9` returned four rows for red `cat hello`, including a red-only row. At `1de45929a` it returned three (`cat`, `hel`, `lo`), but red `cat\n\nhello` still returned four. The native regressions compare complete rows, including SGR, BEL/ST link boundaries, and an OSC 133 marker followed by text containing the lone UTF-16 unit `0xD800`.

Comparing the raw utility corpus at widths 0–5 against both sources found two changed wrap results: the styled and linked raw strings at width 1. At the previous pin, `268f0a926:crates/pi-tui/tests/support/wrap-width-one-1de45929a.json` recorded those published rows. VERIFIED at `057ff305b`: the protected live raw oracle returns both rows exactly; `raw_utils.rs` now compares all fields to the live common pin without overrides.

Rust tests: `crates/pi-tui/tests/wrap_ansi.rs`, existing `crates/pi-tui/tests/utils.rs`, and the pinned differential in `crates/pi-tui/tests/differential_utils.rs`. The oracle now imports `wrap-ansi.ts`, not the removed `utils.ts` export.

A local debug-build probe wrapped red `aé` repeated 16,384 times at width 64. All 11 calls per build produced the expected 512 styled rows, including the final reset. Median time for nine calls after two warmups: 42.531 ms at `8646de33a`, 48.069 ms at `3634a230e`, 27.586 ms at `11a6e73d5`, and 27.112 ms at `fba1f5821`. These timings cover wrapping one long word, not a full frame.

The public Rust wrapper accepts `usize`; component-internal signed width arithmetic remains in `wrap_text_with_ansi_signed`. Text values remain `JsString`; wrapping does not convert through lossy UTF-8.