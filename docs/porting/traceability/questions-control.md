# Questions control CLI

Pinned source: `packages/coding-agent/src/cli/questions-control.ts` at `e731bb033`. Native implementation: `crates/pi-coding-agent/src/cli/questions_control.rs`; dispatch: `questions_tui::handle_questions_command`. Contract: [question center](../../specs/question-center.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| `handleQuestionsControl` help, stream choice, failure exit, and command dispatch | `handle_questions_control` and `run_question_action`. **VERIFIED (Rust):** the unit tests assert stderr/exit 1 for missing action and stdout/exit 0 for `--help`. |
| `list` text and JSON | `list_questions` prints entry descriptions or the lossless JSON entry shape. `question_center::question_entry_listing_and_reference_reads_match_frozen_source` verifies the serialized service rows; the CLI unit test verifies text output for open and answered entries. |
| `answer` one-question and `--json` answer maps | `parse_answers` and `answer_question` call the shared answer service and report `answered` or `revised` with the reference. The CLI unit test exercises a real stored request and asserts output; the frozen-source question-center test verifies answer/revision state and mail. |
| `ask` and `follow-up` argument parsing | `ask_question` removes `--host`, joins question words, and `follow_up` inherits the stored target. The CLI unit test exercises both commands and checks the stored mailbox target; the service differential checks follow-up inheritance. |
- Bug-hunt fix (w38): `ask` with an empty session ID fails `Missing session ID.` before storing. Test `ask_rejects_an_empty_session_id_before_storing_the_question`.
