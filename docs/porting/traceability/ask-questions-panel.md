# Ask questions panel

Frozen `packages/coding-agent/src/core/tools/ask-questions-panel.ts` at `4f9e6f8a4`; native `core/tools/ask_questions_panel.rs`.

| Frozen symbols / branches | Native | Proof |
|---|---|---|
| createAskQuestionsPanel / focused / finished-once | QuestionPanel, UI-local RefCell/Cell state | real custom-factory driver in ask_questions_tool |
| formatAnswer / hasAnswer / canSubmit | Answer::format/has_answer, can_submit | eight real frozen panel keystroke scenarios pass, including `__proto__` free text yielding `{}` via plain-object string assignment; removing this branch is killed by the differential |
| findFreeTextTabOffset / moveToTab / advanceAfterAnswer | edit_answer / move_to_tab / advance | app.questions.next/previous defaults added to core keybindings; real keybinding/navigation differential passes |
| inputs submit/escape / activateRow / editAnswer / handleKey | corresponding private methods | free text, Other, single, multi, partial cancel fixtures |
| renderTabBar / renderOptionRows / renderSubmitSummary / renderBody / renderHelp | rendering methods | At the 4f9e6f8a4 baseline: 10 exact ANSI/UTF16 histories (99 frames), 8 plain-layout histories, plus nonblocking inbox, failed-panel recovery and abort-through-settlement tests. No panel production change was needed at that baseline. The 258073c32 re-pin is recorded below. |

The linked checkpoint records the `4f9e6f8a4` baseline closure, not the current re-pin: [question checkpoint](../question-tools-proof.md).

## 258073c32 narrow-width re-pin

The Rust panel now keeps the active tab visible and truncates the tab bar, submit-status line, and help line to the render width. `suite_tools::narrow_width_panel_rendering_keeps_active_tab_visible` passes against the frozen 258073c32 source. Touched-crate Clippy and `cargo fmt --check` also pass.

GAP (VERIFIED; recorded adversarial-input boundary): `panel_history_preserves_exact_colors_utf16_focus_render_requests_and_finished_state` stops at frame 4 for a width-0 render of a single-select question containing lone surrogate U+D800. The question-body lines differ; the same history passes when that pathological input is absent. The standing parity rule classifies lone-surrogate behavior beyond existing carriers as a gap. No TUI algorithm was changed.

## e731bb033 line formatting and editor-label re-pin

PARTIAL: the frozen source adds `formatSingleLine` to tab headers, option rows, and submit-summary question text, and truncates `Your answer:` to the render width. Rust now applies ECMAScript whitespace handling before truncation and truncates the editor label. The frozen `panel_history_preserves_exact_colors_utf16_focus_render_requests_and_finished_state` exposed the label mismatch at width 4; `panel_single_line_fields_match_frozen_ecmascript_whitespace` adds CRLF/LF, tab, U+FEFF/U+00A0, and U+0085 control coverage. The updated proofs have not run yet. The approved width-zero lone-surrogate gap remains separate.

## Q18 native checkpoint

Custom answers, submit actions, input events and every rendered row are `JsString`; native Input/keybinding APIs receive original UTF-16. No renderer encodes option/header/question/answer text. `raw_answer_tests::custom_and_multi_select_answers_keep_original_units` covers raw custom answer aggregation. The ten-history/99-frame differential and eight retained histories are 4f9e6f8a4 baseline proof; the current 258073c32 narrow-width differential is separate. The private raw-answer unit is GREEN with the queued formatter unit: `cargo test -j4 -p pi-coding-agent-core --lib core::tools::ask_questions` (2/0, `question-private-raw-units.log`).

Source `app.questions.next` defaults right/tab; previous left/shift-tab. Free text retains left/right editor navigation. Multiple questions or multi-select require a Submit tab; multi-select may submit an empty answer.

## Frozen discrepancy preserved

A free-text question named `__proto__` can be completed in panel state but produces no own answer property when the frozen plain-object result receives the string assignment. The retained real-panel differential asserts the resulting `{}`. This records the existing source behavior, not a native semantic correction. Selected options serialize in source option order, not toggle order.
