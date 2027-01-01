# Ask-questions Supervisor integration

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `e731bb033` (re-pin from `258073c32`) submits questions to the configured Supervisor while the local question panel remains available. The Rust implementation is in `ask_questions_supervisor.rs`. See the [system notes](../wiki/systems/ask-questions.md) for implementation detail.

## What it must do

- For questions with options and no multiple selection, record a direct Supervisor answer as a one-based position only if it exactly matches an offered label. A direct custom answer has no position. On escalation, use the optional [prediction metadata](supervisor-response-tool.md#schema-and-execution) instead. Store one slot per question: a one-based position, zero for a prediction of custom text, or null for an unavailable choice. Keep a supplied escalation array even if all slots are abstentions. Omitted predictions remain unavailable. Write predictions with the winning request completion. A later user answer or correction must not replace them. Keep the existing question retention period.
- A prediction is never an answer or approval. Do not send it to the asking session or require another user action.
- Show the Supervisor the most recent eligible human choice from the same project and session. Use retained user or local answers whose latest answer time is before the new request. Match exact, nonblank question text, not a shared header, and require the selected offered label to be in both option lists. In `choiceHistory`, give the label's current one-based position and whether the prediction matched its position in the old list (null if no prediction exists). Do not include the old question, answer text, or images. Use only history that Pi derives for the current request. Ignore `choiceHistory` supplied by the sender. Earlier requests remain in the shared Supervisor conversation. This is context, not authority. Existing escalation rules still apply.
- Before choosing an option, check for missing evidence the agent can obtain, a missing design picture, or a defect the agent can repair without a product decision. Direct the agent to do that work first. This does not authorize the later action or remove the user's decision.
- [x] Submit a durable `question` request only for an eligible main session with a distinct configured Supervisor and a control database. Include the question payload, project ID, reply route, and frozen no-deadline value. Mark TUI requests with `inbox: true`; omit that marker for RPC dialogs.
- [x] Register the reply watcher before submission so an immediate Supervisor response cannot be lost.
- [x] Keep the first local or Supervisor answer. Return `answeredBy` in tool details; add the Supervisor's reason to its answer, but do not add that reason to a user answer.
- [x] A Supervisor answer, blocking or queued, tells the agent that it stands for the user's answer and that it must not ask the same question again. A user answer has no such note.
- [x] Persist an unanswered Supervisor result as `escalated` with no `completedAt`; notify the user without closing the local panel. Deliver both `completed` and `escalated` question requests to the asker.
- [x] On restart, restore a local nonblocking question from its stored escalation without another notification or mailbox enqueue. Keep watching for the original escalation mail if it still awaits delivery, and for the answer. If the Supervisor answered while the session was down, deliver the answer instead. A remote Supervisor still sends the stored escalation or answer again when it receives the request again.
- [x] Stop watching after an answer. When the user answers locally, cancel the question and persist the local answer map as `answeredBy: local`; for withdrawal, cancellation, abort, or panel failure, cancel it with the reason "The question was closed without an answer". Mark a local answer so a late escalation is not delivered again.
- [x] Deliver nonblocking Supervisor answers to the correlated inbox with the Supervisor title. The queued-question reader must not report that body as a user answer.
- [x] Return optional `answeredBy` in outer tool details; keep the local panel helper result to `answers` and `cancelled`.

### Offline measurement

- `scripts/measure-supervisor-choices.py` reads the local `control.sqlite` in read-only mode and prints aggregate JSON counts, not question or answer text. It counts retained question rows and separates current human answers (`user` or `local`) into original and revised groups using `revisedAt`. A revised row does not provide the original answer.
- Score only valid single-select questions with an offered or custom human answer. Compare offered labels exactly. A custom match means both sides chose custom, not that any text matched. Report missing or blank answers as abstentions for otherwise eligible questions; do not score free-text-only, multiple-selection, or invalid questions. Count the fixed answer "Choose the best answer based on the available evidence and proceed." as delegated and do not score it: it leaves the choice to the agent. Count unavailable, abstaining, and invalid predictions separately for scored human answers. A database without a prediction column has no prediction coverage.
- Use one label ending in `(Recommended)` after trimming trailing whitespace as the baseline. Count no marker or more than one marker separately. Report coverage for each method and compare both on the same questions only in the matched set. Agreement on retained answers does not measure approval, harmfulness, or whether it was safe to skip escalation.

## How it works

- [Ask-questions contract](ask-questions.md)
- [Helper traceability](../porting/traceability/ask-questions-supervisor.md)
- [Supervisor mail traceability](../porting/traceability/supervisor-mail.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` — request eligibility, routing, reply parsing, and escalation notification.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — answer race; `ask_questions/queue.rs` — abort subscription and withdrawal; `ask_questions/inbox.rs` — inbox delivery.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` — UI-local completion of a winning answer.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted request and reply transport, including local-answer withdrawal.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — escalation, answer, revision, and listing state.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/ask_questions_tool.rs`
- `crates/pi-coding-agent/tests/repin_control_question_requests.rs`
- `crates/pi-coding-agent/tests/supervisor_mail.rs`
- `crates/pi-coding-agent/tests/server_daemon/queued_question_restart.rs` — a restored escalation, original undelivered escalation mail, and answers recorded before or after restart.

- `crates/pi-coding-agent-storage/src/core/session_control_db/requests/prediction_tests.rs` — migration, winning claim, correction, and history scope.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::escalation_keeps_prediction_out_of_reply_and_learns_reordered_user_choice` — private escalation prediction and feedback when options change order.

No known gaps remain in escalated question delivery, user answer/revision mail, or Supervisor answer attribution for this slice.

## Out of scope

- CLI question list and correction presentation, which cli-ext owns.
- Question schema validation and panel layout, which are covered by the [main ask-questions spec](ask-questions.md).
