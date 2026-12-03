# components/input.ts traceability

## Re-pin 6490d9fac: shared deletion defaults

`input.ts:126–136` already delegates character deletion to the shared binding registry; `Input::handle_input` does the same without a code change. The registry adds the shifted defaults. `shifted_delete` proves grapheme deletion, undo, terminal encodings and complete custom replacement through `Input` and `Editor`; [RED/GREEN proof](editor.md#re-pin-6490d9fac-shared-character-deletion). `differential_input` passes against the unmodified new pin.

## Q2 frozen revalidation

The 465-line frozen `input.ts` maps options, callbacks, focus, value changes, input routing, paste state, submit/cancel/undo/delete/kill/yank/movement, Kitty/control rejection, masking, windowing, and cursor rendering to `input.rs`. The pinned 258073c32 delta below supersedes the old width and cursor-representation notes. [Q2 proof](../q2-tui-components-proof.md).

## Re-pin 258073c32 delta (2026-11-22)

`Input` carries text and cursor positions in `JsString` UTF-16 units. `set_value`, edits, and paste insertion keep the cursor at a grapheme start when surrounding text joins graphemes. Typed input shares CSI-u/modifyOtherKeys decoding and rejects C0/DEL/C1 controls. Bracketed paste decodes CSI-u Ctrl-letter controls, expands tabs, then removes terminal controls. Word deletion uses the pinned punctuation/mark boundaries; cursor movement breaks kill accumulation even at an edge. Narrow rendering clips the prompt and keeps a wide cursor grapheme visible.

Focused proof: `suite_core input::` (including the raw-input oracle) passes 43 tests; `differential_input` passes 1/1 against the frozen source. The raw fixture covers input edits, paste, kill/yank, undo, submit, and serialized output. Logs: `/tmp/pi-rust-repin2/tui/postcommit-input.log`, `/tmp/pi-rust-repin2/tui/postcommit-input-differential.log`.


Source: `packages/tui/src/components/input.ts` (467 lines at `7c6278248`). Rust:
`crates/pi-tui/src/components/input.rs`.

Tests: `crates/pi-tui/tests/input.rs` (every listed TS test ported),
`crates/pi-tui/tests/differential_input.rs` (14 scripted edit/render scenarios
against the pinned TypeScript component).

## Final-gate fixture isolation (2026-10-25)

Consolidation `e60b2edbe` moved this differential into `suite_core` with terminal negotiation fixtures. Those fixtures set the process-global Kitty flag, suppressing legacy Alt+d/Alt+y while the fresh frozen oracle starts with Kitty disabled (`keys.ts:25,1162–1165`). The unchanged 13-case assertion failed in the composed suite but passed alone (`/tmp/pi-repin-final-gate/tui-input-isolated.log`). Restore the differential's standalone Cargo target so both sides start with the same terminal state. Production, oracle, cases, and assertions remain unchanged; neither failure is in the documented baseline flake list.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `interface InputOptions` | `InputOptions { mask }` | mask test, differential |
| `class Input implements Component, Focusable` | `struct Input` | all |
| `constructor(options?)` | `Input::new(InputOptions)` | all |
| `onSubmit` / `onEscape` | public `Option<InputSubmitFn>` / `Option<InputEscapeFn>` | submit/escape paths, differential |
| `focused` | `Focusable::focused` / `set_focused` | CJK/mask render tests |
| `getValue` | `get_value` | all |
| `setValue` | `set_value` | `prefilled_input_appends_text_and_undo_stops_at_the_prefill`, `set_value_clears_undo_from_previous_edits`, `raw_utf16`, differential |
| `handleInput` | `Component::handle_input` | all |
| `invalidate` | `Component::invalidate` (no-op) | source has no cached state |
| `render(width)` | `Component::render` | render tests, differential |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| `57306b4d8`: drop U+2028/U+2029 from single-line bracketed paste after decoding control keys and expanding tabs | `clean_pasted_text` in `Input` only | `input::single_line_paste_drops_tmux_newlines_unicode_separators_and_terminal_controls` matches the live TS `input.test.ts`; `editor_paste::multiline_paste_preserves_unicode_separators` checks that multiline paste still keeps both separators and LF. |
| bracketed paste start marker resets buffer | `handle_paste_chunk` | `undoes_paste_atomically`, differential |
| paste end marker extracts content + reprocesses remainder | same | paste differential |
| `tui.select.cancel` → `onEscape` | `handle_input` | differential escape case |
| undo keybinding | `undo` | undo tests, differential |
| submit keybinding or `"\n"` | `handle_input` | submit test |
| backspace / forward delete by grapheme | `previous_grapheme_start`, `next_grapheme_end` | undo tests, differential |
| delete word backward/forward with kill-ring accumulation | `delete_word_backwards`, `delete_word_forward` | kill-ring tests |
| delete to line start/end (prepend/append) | `delete_to_line_start`, `delete_to_line_end` | kill-ring tests |
| yank / yank-pop rotation | `yank`, `yank_pop` | kill-ring tests, differential |
| cursor left/right by grapheme | `handle_input` | differential CJK case |
| cursor line start/end | `handle_input` | differential |
| cursor word left/right | `find_word_backward` / `find_word_forward` | unicode word tests |
| Kitty CSI-u printable decode | `decode_kitty_printable` | differential `\x1b[97u` |
| control-character rejection (C0, DEL, C1) | `has_control_characters` | differential `\u{1}` |
| word-character undo coalescing | `last_action == TypeWord` | undo tests |
| whitespace starts a new undo unit | `is_whitespace_char` | `undoes_spaces_one_at_a_time` |
| masked value/cursor rendering | `get_masked_value`, `get_masked_cursor` count graphemes in UTF-16 ranges | `differential_input` compares masked text, cursor rendering and deletion with combining marks, a ZWJ emoji and a flag |
| horizontal scrolling (near start/end/middle, end-of-value reservation) | `render` window calculation | CJK render tests, differential |
| fake cursor + hardware cursor marker | `CURSOR_MARKER` when focused | CJK render tests |
| prompt-width guard (`availableWidth <= 0`) | `prompt.slice(0, width)` | `clips_prompt_to_the_available_narrow_width` for widths 0, 1, and 2 |

## Behavioral notes

- Text, cursor positions, and key payloads use `JsString` UTF-16 units. Since `7c6278248`, `setValue` loads text with the cursor at its UTF-16 end. Internal edit replacement and insertion still snap the cursor to a grapheme start when edits join graphemes; the pinned raw-input fixture checks the resulting text, cursor, undo, and rendering.
- The masked display maps each grapheme to `•` (3 UTF-8 bytes) but cursor
  columns are recomputed through `slice_by_column`, matching the source's
  one-cell-per-bullet behavior.
- `Number.isFinite`/negative-width callers are excluded by the typed API.

## Gaps / exclusions

- Numeric widths are typed as `usize`; negative, fractional, and non-finite JavaScript widths are outside the typed Rust API.

## Discrepancies

The historical F1 byte-offset discrepancy is closed by the `JsString` cursor migration and the 258073c32 input delta. The old `/tmp/pi-rust-repin-tui-components-fix/` checkpoint is historical, not current proof.

## Re-pin e731bb033 delta (2026-11-26)

`Input.setValue` also clears `lastAction`. Rust `Input::set_value` breaks kill-ring accumulation while retaining the existing kill-ring contents. The new-pin regression `tests/input.rs::set_value_breaks_kill_accumulation_before_backward_delete` observes this through yank and yank-pop without cursor movement between replacement and deletion.

## Re-pin `7c6278248` (2026-12-02)

`Input.setValue` assigns the value, sets the cursor to `value.length`, clears undo history and resets `lastAction`. It does not change the kill ring, focus, paste state or callbacks. `replaceValue` still clamps and snaps the edit cursor. Rendering tests that need the start or middle now reposition explicitly.

| Behavior | Proof |
|---|---|
| Prefill `son`, type `net`, backspace, undo to (not past) `son` | `input::prefilled_input_appends_text_and_undo_stops_at_the_prefill` (RED: `netson`); `differential_input` |
| Prefill replacement after a middle cursor; UTF-16 end and subsequent edits | `raw_utf16::input_replacement_places_cursor_after_utf16_surrogate_pair`, `raw_input` differential |
| Tree label append, rename append and model filter append/select | `interactive_components_c::{tree_selector_appends_to_prefilled_label_and_submits,session_selector_rename_appends_to_prefilled_name_and_submits}`, `differential_model_selector::model_selector_appends_to_prefilled_query_and_selects_match` |
| Submit/escape handlers, including configured submit after rename | `differential_input`, `session_selector_mutations::configured_input_submit_key_selects_and_saves_renames_in_selectors` |

The selectors already delegate to the same single-line `Input`; no consumer algorithm needs to change. The question panel and RPC UI example likewise load prefilled `Input` values; other built-in callers clear the value.

VERIFIED against the common `7c6278248` reference after infrastructure commit `35b3c37a9`: `suite_core` filtered by `input` passes 65 tests (including 126 raw UTF-16 scenarios); standalone `differential_input` passes all 14 histories. The three native prefill selector regressions pass, as do the existing model/session/tree selector differentials and session mutation/submit-key tests (17 more tests; four child-only probes run through their wrappers). Targeted Clippy with `-D warnings`, formatting, and the 903-row source inventory pass. Implementation: `28959d45d`.
