# Questions TUI

Pinned source: `packages/coding-agent/src/cli/questions-tui.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent/src/cli/questions_tui.rs`. Contract: [question center](../../specs/question-center.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| `handleQuestionsCommand` dispatch for `pi questions` and `pi control questions` | `handle_questions_command` runs before generic control dispatch in `main.rs`. **VERIFIED (Rust):** dispatch unit test ignores another command and routes `control questions --help`; the control-handler test checks help streams and exit codes. |
| Unanswered/all filtering | `is_unanswered` includes open user questions and open/Supervisor agent questions. **VERIFIED (Rust):** unit tests cover open, answered, Supervisor, and cancelled states. |
| Manual target input | `parse_manual_target` trims the input and splits at the final colon using UTF-16 unit offsets. **VERIFIED (Rust):** Unicode host/session and local-only inputs are tested. |
| Answer panel and action flow | `QuestionPanelComponent` adapts the existing `QuestionPanel` to the TUI component interface; `panel_questions` validates persisted questions before display. Answer, revise, late-answer, ask, and follow-up actions call the shared service and return to the list. **VERIFIED (Rust):** `question_panel_adapter_renders_and_returns_the_answer` exercises text entry and the panel result; the shared service and mail effects are covered by frozen-source question-center tests. |
| Question list has no Quit action row; Escape cancels the view. | `QuestionsApp` builds `QuestionListComponent` without closing actions and uses its cancel callback. **VERIFIED (Rust):** `questions_list::empty_list_has_no_quit_action_and_escape_cancels` checks the empty-list behavior. |
| Session-name lookups | The TUI batches the question entries' remote session IDs and applies returned names to the list; mail lookup is limited to requested IDs and cleans its temporary listener. **VERIFIED:** the lower-level relay exchange passes `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route`. |
