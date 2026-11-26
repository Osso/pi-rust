# Ask-questions Supervisor integration

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `258073c32` submits questions to the configured Supervisor while the local question panel remains available. The Rust implementation is in `ask_questions_supervisor.rs`. See the [system notes](../wiki/systems/ask-questions.md) for implementation detail.

## What it must do

- [x] Submit a durable `question` request only for an eligible main session with a distinct configured Supervisor and a control database. Include the question payload, project ID, reply route, and frozen no-deadline value.
- [x] Register the reply watcher before submission so an immediate Supervisor response cannot be lost.
- [x] Keep the first local or Supervisor answer. Return `answeredBy` in tool details; add the Supervisor's reason to its answer, but do not add that reason to a user answer.
- [x] Notify the user when the Supervisor escalates, without treating escalation as an answer or closing the local panel.
- [x] Stop watching after an answer. When a local answer, cancellation, abort, or panel failure wins, withdraw the request with the frozen reason; mark a local answer so a late escalation is not delivered again.
- [ ] Pass the local answer map with cancellation so local and relayed requests store it as an answer from `local`.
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
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — shared persisted request and reply transport.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/ask_questions_tool.rs`
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` (unit tests)
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` (unit tests)
- `crates/pi-coding-agent/tests/supervisor_mail.rs`

## Known gaps (current cycle)

- [ ] Strict Clippy and post-commit cargo check remain.

## Out of scope

- Changing shared Supervisor persistence, mailbox, relay, or runtime algorithms; this helper uses their existing APIs.
- Question schema validation and panel layout, which are covered by the [main ask-questions spec](ask-questions.md).
