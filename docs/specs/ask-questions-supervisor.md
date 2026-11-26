# Ask-questions Supervisor integration

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `e731bb033` (re-pin from `258073c32`) submits questions to the configured Supervisor while the local question panel remains available. The Rust implementation is in `ask_questions_supervisor.rs`. See the [system notes](../wiki/systems/ask-questions.md) for implementation detail.

## What it must do

- [x] Submit a durable `question` request only for an eligible main session with a distinct configured Supervisor and a control database. Include the question payload, project ID, reply route, and frozen no-deadline value.
- [x] Register the reply watcher before submission so an immediate Supervisor response cannot be lost.
- [x] Keep the first local or Supervisor answer. Return `answeredBy` in tool details; add the Supervisor's reason to its answer, but do not add that reason to a user answer.
- [x] Persist an unanswered Supervisor result as `escalated` with no `completedAt`; notify the user without closing the local panel. Deliver both `completed` and `escalated` question requests to the asker.
- [x] Stop watching after an answer. When the user answers locally, cancel the question with the frozen reason and persist the local answer map as `answeredBy: local`; for cancellation, abort, or panel failure, cancel without an answer. Mark a local answer so a late escalation is not delivered again.
- [x] Deliver nonblocking Supervisor answers to the correlated inbox with the Supervisor title. The queued-question reader must not report that body as a user answer.
- [x] Return optional `answeredBy` in outer tool details; keep the local panel helper result to `answers` and `cancelled`.

## How it works

- [Ask-questions contract](ask-questions.md)
- [Helper traceability](../porting/traceability/ask-questions-supervisor.md)
- [Supervisor mail traceability](../porting/traceability/supervisor-mail.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` — request eligibility, routing, reply parsing, and escalation notification.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — answer race, abort subscription, withdrawal, and inbox delivery.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` — UI-local completion of a winning answer.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted request and reply transport, including local-answer withdrawal.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — escalation, answer, revision, and listing state.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/ask_questions_tool.rs`
- `crates/pi-coding-agent/tests/repin_control_question_requests.rs`
- `crates/pi-coding-agent/tests/supervisor_mail.rs`
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` (unit tests)
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` (unit tests)

## Known gaps (current cycle)

- [ ] Verify local-answer persistence, escalation, answer, revision, and relay behavior with the new reciprocal tests.
- [ ] Rust reply dispatch and the Supervisor-session panel still require `Completed`; cli-ext owns the `Escalated` integration. The Rust service also needs to tag model answers `answeredBy: supervisor`.

## Out of scope

- CLI question list and correction presentation, which cli-ext owns.
- Question schema validation and panel layout, which are covered by the [main ask-questions spec](ask-questions.md).
