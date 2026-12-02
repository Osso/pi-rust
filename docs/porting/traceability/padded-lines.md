# `components/padded-lines.ts` — `59bd7eefb`

`renderPaddedLines` maps to `render_padded_lines` in `crates/pi-tui/src/components/padded_lines.rs`. Its callback returns wrapped `JsString` rows. Text wraps normalized text; Markdown renders its token cache at each requested width. Neither scans the original text for wide characters.

| Source branch | Observable output | Proof |
|---|---|---|
| No left margin, or more than one content column | At width 1, `界` renders as one space; at width 4 with padding 1 it renders as ` 界 `. | `suite_core::padded_lines` |
| Positive margin and one content column; non-strict first-cell slice of any two-column candidate row has width 2 | Keep all candidate rows and remove one space from the right margin. Earlier ASCII rows can now hold two characters. | Both components: CJK, emoji/ZWJ, blank rows, word gaps, ANSI wraps, padding 2, and lone UTF-16 surrogates in `suite_core::padded_lines`; background and vertical padding in `differential_components` and `differential_markdown`. |
| Two-column candidate has no qualifying row | Render again at one column with equal margins. `ab` becomes ` a ` and ` b `, including when a hidden Markdown comment contains `界`. | `suite_core::padded_lines` |

The Rust API accepts nonnegative integer widths and padding; invalid JavaScript numeric arguments remain outside the typed domain.
