# Questions TUI

Pinned source: `packages/coding-agent/src/cli/questions-tui.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent/src/cli/questions_tui.rs`. Contract: [question center](../../specs/question-center.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| `handleQuestionsCommand` dispatch for `pi questions` and `pi control questions` | `handle_questions_command` runs before generic control dispatch in `main.rs`. **VERIFIED (Rust):** dispatch unit test ignores another command and routes `control questions --help`; the control-handler test checks help streams and exit codes. |
| Unanswered/all filtering | The frozen TUI shows open user questions and open/Supervisor agent questions unless all-history mode is active. **VERIFIED (source/native discrepancy):** `filter_visible_entries` selected the inverse set in unanswered mode; native now uses `show_all || is_unanswered(entry)`. `unanswered_filter_selects_waiting_rows_and_all_mode_keeps_history` asserts the exact visible entries in both modes and passes. The `questions_tui::` unit tests pass 5/5; `questions_list::` passes 5/5; target Clippy passes.
| Manual target input | `parse_manual_target` trims the input and splits at the final colon using UTF-16 unit offsets. **VERIFIED (Rust):** Unicode host/session and local-only inputs are tested. |
| Answer panel and action flow | `QuestionPanelComponent` adapts the existing `QuestionPanel` to the TUI component interface; `panel_questions` validates persisted questions before display. Answer, revise, late-answer, ask, and follow-up actions call the shared service and return to the list. **VERIFIED (Rust):** `question_panel_adapter_renders_and_returns_the_answer` exercises text entry and the panel result; the shared service and mail effects are covered by frozen-source question-center tests. |
| Question list has no Quit action row; Escape cancels the view. | `QuestionsApp` builds `QuestionListComponent` without closing actions and uses its cancel callback. **VERIFIED (Rust):** `questions_list::empty_list_has_no_quit_action_and_escape_cancels` checks the empty-list behavior. |
| Session-name lookups | The TUI batches the question entries' remote session IDs and applies returned names to the list; mail lookup is limited to requested IDs and cleans its temporary listener. **VERIFIED:** the lower-level relay exchange passes `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route`. |

## Re-pin 293fea626 — 1193d7dd6

`handle_questions_command` checks stdin and stdout before allocating a TUI. The source and native process regression (`main_process::terminal_required_questions`) require status 1, empty stdout, and the diagnostic naming `pi control questions list`; the pipe stays open throughout. Control command dispatch remains first.
- Bug-hunt fix (w38): the UI loop awaits between polls, so remote session-name lookups spawned on the current-thread runtime complete. Test `ui_loop_lets_spawned_tasks_report_back_on_the_current_thread_runtime`.
