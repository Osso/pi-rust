# Ask-questions Supervisor helper

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `258073c32`; Rust target `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs`. See the [contract](../../specs/ask-questions-supervisor.md) and [core question trace](ask-questions.md).

| Frozen symbol or branch | Native | Proof |
|---|---|---|
| `toQuestionReply`: answer, escalation, answerer and reason maps | `read_question_reply`, `notify_escalation` | `question_answer_metadata_controls_reason_formatting`; `supervisor_answer_wins_the_open_panel_and_keeps_answer_metadata` checks escalation notification, Supervisor reason formatting, and `answeredBy`. |
| `askSupervisorQuestions`: eligibility, route, watch-before-submit, payload and project ID | `ask_supervisor_questions` | The blocking Supervisor test checks request kind, sender, project, route, deadline, payload, and response delivery through the persisted mailbox. The local-answer test checks withdrawal. |
| `NO_DEADLINE`, `WITHDRAWN_REASON`; `stop`, `withdraw(answered)` | `NO_DEADLINE`, `WITHDRAWN_REASON`, `SupervisorQuestionHandle` | `local_answer_withdraws_the_supervisor_question_request` and `blocking_abort_withdraws_the_supervisor_request` assert cancelled state and reason; the remote-answer test asserts completed state. |
| First-answer-wins local panel/Supervisor race | `QuestionRace`, `QuestionPanel::with_race` | Panel unit tests cover local-first and Supervisor-first; the blocking integration test holds the panel open and confirms the Supervisor result wins. |
| Nonblocking answer title and queued readers | `format_queued_result`, `read_queued_question_request_id`, `read_queued_question_answers` | The nonblocking Supervisor integration test checks the exact inbox title and reader outputs; the queued-reader unit test covers user, cancelled, and Supervisor replies. |
| Outer tool result metadata and local helper result shape | `question_result_with_answerer`, `ask_questions_in_ui`, `AskQuestionsPanelResult` | The remote-answer integration test checks tool `answeredBy`; the local UI helper test checks its frozen `answers` and `cancelled` result shape. |

VERIFIED: `cargo test -p pi-coding-agent-tools ask_questions -- --nocapture` passed 6/6 unit tests. `cargo test -p pi-coding-agent --test suite_tools ask_questions -- --nocapture` passed 13/13 integration tests. Logs: `/tmp/pi-rust-repin2/tools3/ask-questions-unit-tests-3.log` and `/tmp/pi-rust-repin2/tools3/ask-questions-integration-tests-5.log`.

VERIFIED: pinned source tests `supervisor-questions.test.ts` passed 8/8 and `ask-questions-tool.test.ts` passed 18/18. The frozen TypeScript source remains unchanged. Shared mail/storage algorithms are outside this change.

UNVERIFIED: strict Clippy and post-commit cargo check remain for the final gate.
