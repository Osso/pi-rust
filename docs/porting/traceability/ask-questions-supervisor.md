# Ask-questions Supervisor helper

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `e731bb033` (re-pin from `258073c32`); Rust target `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs`. See the [contract](../../specs/ask-questions-supervisor.md) and [core question trace](ask-questions.md).

| Frozen symbol or branch | Native | Proof |
|---|---|---|
| `toQuestionReply`: answer, escalation, answerer and reason maps | `read_question_reply`, `notify_escalation` | `question_answer_metadata_controls_reason_formatting`; `supervisor_answer_wins_the_open_panel_and_keeps_answer_metadata` checks escalation notification, Supervisor reason formatting, and `answeredBy`. |
| `askSupervisorQuestions`: eligibility, route, watch-before-submit, payload and project ID | `ask_supervisor_questions` | The blocking Supervisor test checks request kind, sender, project, route, deadline, payload, and response delivery through the persisted mailbox. The local-answer test checks withdrawal. |
| `NO_DEADLINE`, `WITHDRAWN_REASON`; `stop`, `withdraw(localAnswers?)` | `NO_DEADLINE`, `WITHDRAWN_REASON`, `SupervisorQuestionHandle` | `local_answer_withdraws_the_supervisor_question_request` now checks persisted local answers; `blocking_abort_withdraws_the_supervisor_request` checks cancellation without answers. Reciprocal store and mail proofs are in `repin_control_question_requests` and `supervisor_mail`. |
| First-answer-wins local panel/Supervisor race | `QuestionRace`, `QuestionPanel::with_race` | Panel unit tests cover local-first and Supervisor-first; the blocking integration test holds the panel open and confirms the Supervisor result wins. `queued_supervisor_answer_settles_before_an_earlier_panel` verifies an answer also settles a request waiting in the FIFO. |
| Nonblocking answer title and queued readers | `format_queued_result`, `read_queued_question_request_id`, `read_queued_question_answers` | The nonblocking Supervisor integration test checks the exact inbox title and reader outputs; the queued-reader unit test covers user, cancelled, and Supervisor replies. |
| Outer tool result metadata and local helper result shape | `question_result_with_answerer`, `ask_questions_in_ui`, `AskQuestionsPanelResult` | The remote-answer integration test checks tool `answeredBy`; the local UI helper test checks its frozen `answers` and `cancelled` result shape. |

VERIFIED at the previous pin: `cargo test -p pi-coding-agent-tools ask_questions -- --nocapture` passed 6/6 unit tests and the `suite_tools ask_questions` integration tests passed 13/13. The e731bb033 persistence and local-answer changes reopen this proof; the new reciprocal tests have not run yet.

VERIFIED (source `3d0c17ea7`): the changed TypeScript tests are `test/suite/supervisor-questions.test.ts` and `test/supervisor-question-store.test.ts`. Rust records local answers in the cancelled request; `local_answer_withdraws_the_supervisor_question_request` checks the exact persisted response (`answeredBy: local`, answer, and empty reason). Reopening stored escalations, closing a Supervisor panel after CLI answers, and sending escalated rows to the asker are ported by the cli-ext lane (`request_evaluation.rs`, `supervisor_session/server.rs`, `service.rs` answer attribution); proofs in `supervisor_session`, `question_center` and `differential_supervisor_service`.

VERIFIED (e731bb033 Rust): `repin_control_question_requests` passed 3/3, `repin_control_requests` 8/8, `supervisor_mail` 7/7, local-answer withdrawal 1/1, and tools `ask_questions` 6/6. In this core-tools slice, the changed ask-question integration passed 16/16, the Supervisor helper unit passed 1/1, strict Clippy and cargo check remain required after the latest edits.

VERIFIED (re-pin `2e79847ce`): a TUI-originated Supervisor question stores `inbox: true`; RPC-originated requests omit it. The `local_answer_withdraws_the_supervisor_question_request` test checks the TUI payload.

CROSS-LANE GAP: the Rust Supervisor reply dispatcher and Supervisor-session panel still require `Completed` instead of `Escalated`, and model-produced answers still lack `answeredBy: supervisor`; cli-ext owns these changes.
