# Frozen TUI components (Q2)

Authority: [source lock](../porting/source-lock.json), commit `4f9e6f8a4`.

Text supports changing padding with cache invalidation and JavaScript whitespace emptiness. Image fallback is complete literal text, including a supplied filename, independent of hyperlinks and render width. iTerm2 encoding has no later-only `size` field. Capability detection has no Windows-console special branch. Settings search removes spaces from multi-character input; a single Space always activates the selected item, including during search.

## Slash suggestions and single-line paste

- [x] When displaying a slash command, remove only trailing CR and LF from its argument hint. Keep the stored hint and description unchanged. Show ` — ` only when both display fields are nonempty. See the [autocomplete trace](../porting/traceability/autocomplete.md).
- [x] Single-line `Input` drops U+2028 and U+2029 in bracketed paste without inserting spaces. Multiline `Editor` keeps both characters. See the [input trace](../porting/traceability/input.md).

## `59bd7eefb` Text and Markdown padding

When equal margins leave only one content column, a visible two-cell glyph takes one cell from the right margin for the entire render. Hidden Markdown comments do not count. At width 3 with padding 1, `界` renders as ` 界`, but `ab` still renders as ` a ` and ` b `. At width 1 the glyph does not fit. ANSI styles and original UTF-16 units stay intact. See the [padded-lines trace](../porting/traceability/padded-lines.md).

## e731bb033 re-pin requirements

The paragraph above records the earlier Q2 baseline. The current re-pin must also satisfy these behaviors:

- [x] Autocomplete separates tokens on JavaScript whitespace and CJK punctuation, strips unmatched opening prose wrappers, preserves wrappers that close inside a path, and quotes completion paths containing a separator. A path containing `"` is always quoted. Inside the quotes `"` is escaped as `\"` and `\` as `\\` (for every quoted path), so the inserted text stays balanced. Only on Windows is `\` shown as `/`; on other systems it stays part of the filename (`autocomplete::completion_escapes_a_double_quote_inside_the_quoted_path`, QA round 101). In a `!`/`!!` shell command line, a path is also quoted when it contains a shell character (`$ ` \ " ' ; & | < > ( ) * ? [ ] # { } !`), and `$` and backquotes are escaped inside the quotes, so the shell receives the exact path as one argument. An unquoted `~/` path keeps home expansion; a `~/` path that must be quoted is completed as its absolute path, because a quoted `~` is not expanded. Typing more inside a completed quoted path (in a prompt, an `@` path or a shell command) completes against the unescaped name; inside the quotes an escaped `\"` does not end the path. `@` paths keep the editor rule (`autocomplete::shell_command_completion_passes_the_exact_path_to_the_shell`; Supervisor-approved 2026-12-09). See [autocomplete traceability](../porting/traceability/autocomplete.md).
- [x] Reverse-history search accepts pasted query text without ending search, and undo restores the complete draft state, including its cursor. Page scrolling refreshes an open autocomplete picker; Enter submits only a slash-command-name completion. A recalled history entry (Up/Down or an accepted reverse-search match) is normalized like `setText`, so CRLF entries from legacy history show every line (`editor_history::recalled_crlf_entries_show_every_line`, QA round 102). See [editor traceability](../porting/traceability/editor.md).
- [x] Tab or Enter pressed before the picker refresh runs applies the visible list only to the state it was computed for: after a cursor-only move it completes at the list's cursor (`/name` + Left + Tab gives `/name `); after a text edit it applies nothing until the refreshed list arrives (`editor_autocomplete::tab_before_the_picker_refresh_completes_the_whole_command`, `tab_after_an_unrefreshed_edit_does_not_apply_the_stale_list`).
- [x] `Input.setValue` clears kill-action continuity as well as undo history. See [input traceability](../porting/traceability/input.md).
- [x] Settings search preserves spaces after a query starts. Space activates the selected setting only before a query or when the confirm binding matches. See [settings-list traceability](../porting/traceability/settings-list.md).
- [x] Markdown removes closed and unclosed HTML comments while retaining visible HTML text. Narrow table allocation keeps a two-cell floor only for columns containing a wide grapheme when that allocation fits.
- [x] If the bordered table cannot fit its minimum column widths including wide graphemes, render wrapped source text instead of blanking cells (`markdown::preserves_all_cells_when_wide_table_columns_cannot_fit`) (QA r118).
- [x] Wrapping keeps a line's leading indentation in front of a word longer than the width (`    0123456789` at 8 columns gives `    0123` and `456789`) instead of emitting the indentation as a blank row (`wrap_ansi::keeps_indentation_in_front_of_a_long_word_instead_of_a_blank_row`; QA r74).
- [x] Kitty image placement selects the less-distorted cell count; iTerm2 keeps ceiling-based reservations. OSC 8 links are not emitted for URLs longer than 8192 UTF-16 code units.

Tests: `crates/pi-tui/tests/autocomplete.rs`, `editor_history.rs`, `editor_autocomplete.rs`, `input.rs`, `settings_list.rs`, `markdown.rs`, `terminal_image.rs`, and `suite_core`'s utility tests.

## 4d836f6c5 re-pin requirements

- [x] Allocate Kitty image IDs in the signed 32-bit range `[1, 0x7fffffff]`; see `terminal_image::allocate_image_id_stays_in_signed_32_bit_range` and the [terminal-image traceability](../porting/traceability/terminal-image.md).

## `7c6278248` input re-pin requirements

- [x] Loading a value with `Input.setValue` places the cursor after the complete UTF-16 value, regardless of its previous position. Typing and backspace edit the end by default; undo cannot go back past the prefill. Explicit cursor movement and submit/cancel callbacks retain their behavior.
- [x] Prefilled tree labels, session names and model queries append typed text. Confirm saves the updated label/name or selects the filtered model. See [input traceability](../porting/traceability/input.md).

## `6490d9fac` shared character deletion

- [x] The main editor and single-line Input use `tui.editor.deleteCharBackward` (`backspace`, `shift+backspace`) and `tui.editor.deleteCharForward` (`delete`, `shift+delete`, `ctrl+d`). The shifted aliases accept Kitty and modifyOtherKeys Backspace sequences and CSI and legacy Delete sequences.
- [x] A custom deletion binding replaces all of that action's default keys. Active aliases delete one grapheme in the configured direction and participate in undo. See `crates/pi-tui/tests/shifted_delete.rs` and the [editor traceability](../porting/traceability/editor.md#re-pin-6490d9fac-shared-character-deletion).

## Ctrl+R history preview delta `5a2e829f9`

- [x] Highlight the first occurrence of the lowercased query in the lowercased preview, but display the original spelling. In `İ / i̇`, a query of `i̇` highlights `İ`; in `ΟΣ / ς`, a query of `ς` highlights `Σ`. Filtering and newest-first result order do not change. See the [history search trace](../porting/traceability/editor-history-search.md).

## Approved Rio terminal delta `d3e64b6bf`

- [x] An exact, case-insensitive `TERM_PROGRAM=rio` enables Kitty graphics, true color, and OSC 8 hyperlinks. `TERM` and `TERMINAL_EMULATOR` alone do not identify Rio.
- [x] tmux and screen take priority over Rio. Neither enables images; true color still requires a `COLORTERM` hint. tmux enables hyperlinks only when forwarding is confirmed, and screen never enables them.
- [x] Outside those multiplexers, Rio takes priority over an inherited iTerm2 session marker. Unknown terminals keep their existing capabilities. See the [live delta proof](../porting/deltas/rio-capabilities.json).

## 7c6278248 re-pin requirements

- [x] Inside a Markdown block quote, list markers keep their independent color and the first line of each item's text restores the quote color. Wrapped continuation text retains the quote color. See `markdown::keeps_marker_and_text_colors_distinct_in_quoted_lists` and the [Markdown traceability](../porting/traceability/markdown.md#re-pin-7c6278248-quoted-list-colors-accfe2884).

Remaining Q2 component/deletion work is tracked in the [Q2 proof](../porting/q2-tui-components-proof.md). Cell/image dimensions remain u32 (approved numeric-domain gap); typed invalid-JS inputs remain excluded.

Markdown exports only frozen options (ordered-list markers/backslash escapes); LaTeX and source transforms are absent. Streaming render caches top-level tokens by next token type, width and serialized fingerprint. Same text/padding/theme retains caches; invalidate/theme replacement clears token caches. Default style prefixes are lazy and cached, with theme replacement invalidation.

Spacer default is one empty row; explicit zero remains zero rows. SettingsList skips descriptions only when absent or empty, not whitespace-only. Text and Box default padding is 1/1. Input render widths<=2 return the prompt only. Empty normalized SelectList descriptions omit description columns; custom truncators receive signed i64 widths, including internally derived negative values at terminal widths0..3. Output truncation still clamps as frozen.

Editor top and bottom scroll indicators must fit viewport width while retaining literal truncation/color-reset bytes. User2026-10-24 approved a separately pinned TS+Rust correction for the frozen bottom-indicator overwidth bug; [delta provenance and exact-frame proof](../porting/traceability/editor.md#approved-bottom-indicator-delta-2026-10-24). The common pin stays unchanged. Terminal-image numeric-domain restrictions include nonfinite and zero-cell calculation outputs, confirmed by parent against October21 user approval.

All later-only fullscreen/layout/LaTeX/metadata modules are removed. Coding-agent uses frozen TUI/root-compositor; retained legacy settings/extension signatures are a Q13 consumer gap, not an alternate TUI implementation.
