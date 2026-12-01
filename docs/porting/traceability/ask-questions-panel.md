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

At the 258073c32 baseline, `panel_history_preserves_exact_colors_utf16_focus_render_requests_and_finished_state` stopped at frame 4 for a width-0 render of a single-select question containing lone surrogate U+D800. The question-body lines differed; the same history passed when that pathological input was absent. The full history now passes against e731bb033, so this panel-rendering mismatch is closed.

## e731bb033 line formatting and editor-label re-pin

VERIFIED: the frozen source adds `formatSingleLine` to tab headers, option rows, and submit-summary question text, and truncates `Your answer:` to the render width. Rust matches these branches with ECMAScript whitespace handling and width truncation. `suite_tools ask_questions_tool::` passes 14/14, including the full UTF-16/focus/render history through width 0 and `panel_single_line_fields_match_frozen_ecmascript_whitespace` with CRLF/LF, tabs, U+FEFF/U+00A0, and U+0085 control. This closes the panel-specific width-zero mismatch; the broader TextContent/details gap in the feature spec remains separate.

## Q18 native checkpoint

Custom answers, submit actions, input events and every rendered row are `JsString`; native Input/keybinding APIs receive original UTF-16. No renderer encodes option/header/question/answer text. `raw_answer_tests::custom_and_multi_select_answers_keep_original_units` covers raw custom answer aggregation. The ten-history/99-frame differential and eight retained histories are 4f9e6f8a4 baseline proof; the current 258073c32 narrow-width differential is separate. The private raw-answer unit is GREEN with the queued formatter unit: `cargo test -j4 -p pi-coding-agent-core --lib core::tools::ask_questions` (2/0, `question-private-raw-units.log`).

Source `app.questions.next` defaults right/tab; previous left/shift-tab. Free text retains left/right editor navigation. Multiple questions or multi-select require a Submit tab; multi-select may submit an empty answer.

## 0da55c1d3 external settlement

VERIFIED: `supervisor_answer_closes_visible_and_covered_questions_before_render` sends a persisted Supervisor reply while the real TUI panel is mounted. The baseline panics during editor restoration (`RefCell already borrowed`). The fix closes the dialog by token on the UI request queue, without a render callback. The test also verifies that a covering input dialog keeps focus, accepts its answer, and leaves the editor and draft restored.

## Frozen discrepancy preserved

A free-text question named `__proto__` can be completed in panel state but produces no own answer property when the frozen plain-object result receives the string assignment. The retained real-panel differential asserts the resulting `{}`. This records the existing source behavior, not a native semantic correction. Selected options serialize in source option order, not toggle order.
