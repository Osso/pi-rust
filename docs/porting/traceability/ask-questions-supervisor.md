# Ask-questions Supervisor helper

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `258073c32`; Rust target `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs`. See the [contract](../../specs/ask-questions-supervisor.md) and [core question trace](ask-questions.md).

| Frozen symbol or branch | Native | Proof/status |
|---|---|---|
| `toQuestionReply`: answer, escalation, answerer and reason maps | `read_question_reply`, `notify_escalation` | Implemented; reply metadata unit test and escalation integration test are pending. |
| `askSupervisorQuestions`: eligibility, route, watch-before-submit, request payload and project ID | `ask_supervisor_questions` | Uses the existing Supervisor mail and project resolver. Focused persisted request proof is pending. |
| `NO_DEADLINE`, `WITHDRAWN_REASON`; `stop`, `withdraw(answered)` | `NO_DEADLINE`, `WITHDRAWN_REASON`, `SupervisorQuestionHandle` | Remote answer stops the watcher; local answer, cancellation, abort or UI failure withdraws the request. Focused cleanup proof is pending. |
| First-answer-wins local panel/Supervisor race | `QuestionRace`, `QuestionPanel::with_race` | UI callbacks stay local; watcher replies request a render. Focused ordering and panel-completion proof is pending. |
| Nonblocking answer title and queued readers | `format_queued_result`, `read_queued_question_request_id`, `read_queued_question_answers` | Supervisor answer title is distinct from user answers; focused inbox proof is pending. |
| Tool result answerer metadata and local UI helper result | `question_result_with_answerer`, `ask_questions_in_ui`, `AskQuestionsPanelResult` | Supervisor `answeredBy` is returned in tool details; the local panel helper keeps the frozen `answers` and `cancelled` shape. Focused API proof is pending. |

UNVERIFIED: code is present in the worktree, but the focused Rust tests and final gates have not run. The frozen TypeScript source remains unchanged. Shared mail/storage algorithms are outside this change.
