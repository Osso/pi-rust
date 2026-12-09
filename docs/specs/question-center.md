# Question center

The question center reads and updates agent questions and user questions through the host control database. Its pinned TypeScript modules are `packages/coding-agent/src/questions/question-center.ts` and `packages/coding-agent/src/cli/questions-{control,list,tui}.ts`. See the [user-question system notes](../wiki/systems/user-questions.md) and [question-center traceability](../porting/traceability/question-center.md) for implementation detail.

## What it must do

### Stored questions

- [x] Route user answers and revisions to the asking session through stored mailbox messages.
- [x] List agent and user questions newest first, preserve optional fields, and address entries as `a<id>` or `u<id>`. Agent entries include `inbox`, true only when the request payload contains literal `inbox: true`.
- [x] Include each agent question's `toolCallId` from its reply route or `a<id>` fallback, and set `blocking` only when stored as literal `true`.
- [x] Read an entry by reference and reject invalid, missing, or wrong-kind references.
- [x] Answer an open agent question, revise an answered question, or answer a cancelled question late; require a nonblank answer for every exact question key.
- [x] Ask a session a nonblank question and send a follow-up to the original target recorded by its parent question.

### Script interface

- [x] `pi control questions list` prints stored entries; `--json` emits the lossless entry shape.
- [x] `answer`, `ask`, and `follow-up` report the created or updated reference and route errors to stderr.
- [x] Help goes to stdout for `--help` and stderr when no action is supplied. `--help` or `-h` right after an action (`list -h`, `answer --help`) also prints usage to stdout with exit 0 and runs nothing.
- [x] `list` rejects any argument other than `--json` (`Unknown argument for list: <arg>`), and `ask` rejects `--host` without a nonempty value (`Missing value for --host.`) before storing a question (bug fix 2026-12-08, QA r75).
- [x] `pi control send|restart|last|path --help` prints the control usage to stdout with exit 0 and runs nothing; `last` and `path` reject extra arguments with the usage on stderr and exit 1. `pi debug attach --help` prints the debug usage with exit 0 (QA r75; `control_command::subcommand_help_prints_usage_and_extra_arguments_are_rejected`, `debug_command::prints_debug_command_help_successfully`).

### Interactive view

- [x] Render the question table within the terminal width, with aligned columns, compact age values, and a session-name or short-ID label.
- [x] The unanswered filter includes open user questions and open or Supervisor-owned agent questions; answered and cancelled agent questions appear in all-history mode.
- [x] Move the selection with the question-list keys, confirm a row, and retain the selected reference when rows are inserted.
- [x] Keep the empty question list free of action rows. Navigation and confirm do nothing when there are no questions; Escape cancels the view.
- [x] Parse a manual `host:session-id` target at the last separator and preserve Unicode session text.
- [x] Show control characters in question text, answers and session names as spaces in the list and detail views (line feeds stay in detail values), so stored text cannot drive the terminal (`questions_list::tests::user_question_rows_keep_answer_source_session_name_and_compact_text`, `questions_tui::tests::user_question_detail_blanks_control_characters`).

- [x] Persist screenshots with escalated answers and include them in the routed reply; old answer records with no `images` field remain readable (`escalated_question_screenshot_round_trips_with_answer`; user request 2026-12-09).
- [x] `pi questions` uses the configured clipboard key in question text answers; the TUI owner reads its own clipboard (`question_panel_adapter_pastes_screenshot_in_free_text`; user request 2026-12-09).

## How it works

- [User-question storage and delivery](user-questions.md)
- [Supervisor question escalation and answer routing](ask-questions-supervisor.md)
- [Supervisor mail](../porting/traceability/supervisor-mail.md)

## Implementation inventory

- `crates/pi-coding-agent/src/questions/question_center.rs` — shared question listing, references, answers, target selection, and session names.
- `crates/pi-coding-agent-tools/src/supervisor/question_answers.rs` — user answer/revision persistence and routed mail.
- `crates/pi-coding-agent-tools/src/user_questions.rs` — user-question persistence and delivery to a target session.
- `crates/pi-coding-agent/src/cli/questions_control.rs` — non-interactive commands.
- `crates/pi-coding-agent/src/cli/questions_list.rs` — question table and keyboard input.
- `crates/pi-coding-agent/src/cli/questions_tui.rs` — interactive view and command dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/src/cli/questions_control.rs` — help, list, answer, ask, and follow-up command behavior.
- `crates/pi-coding-agent/src/cli/questions_list.rs` — age formatting, row contents, bounded rendering, selection, and selection retention.
- `crates/pi-coding-agent/src/cli/questions_tui/tests.rs` — unanswered filtering (`unanswered_filter_selects_waiting_rows_and_all_mode_keeps_history`), manual-target parsing, and command routing.
- `crates/pi-coding-agent/tests/supervisor_mail.rs` — frozen mail bodies and remote-name lookup route cleanup.
- `crates/pi-coding-agent/src/questions/question_center.rs::gap_question_center_tests::gap_question_center_lists_and_reads_literal_flags`: mixed listing, newest-first ordering, optional fields and exact references.
- `crates/pi-coding-agent/src/questions/question_center.rs::gap_question_center_tests::gap_question_center_reference_errors`: invalid, missing and wrong-kind references.
- `crates/pi-coding-agent/src/questions/question_center.rs::gap_question_center_tests::gap_question_center_open_revision_and_late_answer`: open, revision and cancelled-late answers and exact nonblank keys.
- `crates/pi-coding-agent/src/questions/question_center.rs::gap_question_center_tests::gap_question_center_follow_up_inherits_target`: trim, reject blank and preserve parent target.

## Known gaps (current cycle)

None.

## Out of scope

- `pi control questions` and RPC question answers remain text-only.

- The `answer_user_question` tool, remote user-answer ingestion, and child-agent tool restrictions remain in the separate user-question tool slice.
- Remote session discovery is not performed; remote names come only from stored question entries and the host relay.
