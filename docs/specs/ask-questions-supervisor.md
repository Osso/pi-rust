# Ask-questions Supervisor integration

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `e731bb033` (re-pin from `258073c32`) submits questions to the configured Supervisor while the local question panel remains available. The Rust implementation is in `ask_questions_supervisor.rs`. See the [system notes](../wiki/systems/ask-questions.md) for implementation detail.

## What it must do

- For single-choice questions, record the Supervisor's answer as an option number, or its optional prediction on escalation. A prediction is never an answer or approval. Do not send it to the asking session or require another user action. Store only one-based positions, zero for a prediction of custom text, and null for missing or invalid choices, in the winning request transaction. A later user correction must not replace the prediction. Keep the existing question retention period.

- Show the Supervisor the last matching human choice from the same project and session when the question or header repeats and the selected label is still available. Report its current position and whether a stored prediction matched, not the old text or images. This is context, not authority. Existing escalation rules still apply.
- [x] Submit a durable `question` request only for an eligible main session with a distinct configured Supervisor and a control database. Include the question payload, project ID, reply route, and frozen no-deadline value. Mark TUI requests with `inbox: true`; omit that marker for RPC dialogs.
- [x] Register the reply watcher before submission so an immediate Supervisor response cannot be lost.
- [x] Keep the first local or Supervisor answer. Return `answeredBy` in tool details; add the Supervisor's reason to its answer, but do not add that reason to a user answer.
- [x] A Supervisor answer, blocking or queued, tells the agent that it stands for the user's answer and that it must not ask the same question again. A user answer has no such note.
- [x] Persist an unanswered Supervisor result as `escalated` with no `completedAt`; notify the user without closing the local panel. Deliver both `completed` and `escalated` question requests to the asker.
- [x] On restart, restore a local nonblocking question from its stored escalation without another notification or mailbox enqueue. Keep watching for the original escalation mail if it still awaits delivery, and for the answer. If the Supervisor answered while the session was down, deliver the answer instead. A remote Supervisor still sends the stored escalation or answer again when it receives the request again.
- [x] Stop watching after an answer. When the user answers locally, cancel the question and persist the local answer map as `answeredBy: local`; for withdrawal, cancellation, abort, or panel failure, cancel it with the reason "The question was closed without an answer". Mark a local answer so a late escalation is not delivered again.
- [x] Deliver nonblocking Supervisor answers to the correlated inbox with the Supervisor title. The queued-question reader must not report that body as a user answer.
- [x] Return optional `answeredBy` in outer tool details; keep the local panel helper result to `answers` and `cancelled`.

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

No known gaps remain in escalated question delivery, user answer/revision mail, or Supervisor answer attribution for this slice.

## Out of scope

- CLI question list and correction presentation, which cli-ext owns.
- Question schema validation and panel layout, which are covered by the [main ask-questions spec](ask-questions.md).
