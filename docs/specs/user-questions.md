# User questions

User questions let a person send durable questions to a running main Pi session and read the answer outside the session transcript. The TypeScript source is in `packages/coding-agent/src/user-questions/` and `packages/coding-agent/src/core/session-control-db/user-questions.ts`; the native store uses `crates/pi-coding-agent-storage/src/core/session_control_db/`.

## What it must do

### Central storage
- [x] Store question ID, parent ID, target host/session, question, status, answer, creation time, and answer time in the host control database.
- [x] List questions newest first, with descending ID order when creation times match, and read one question by ID.
- [x] Record or revise an answer and answer time; return false when the row does not exist.
- [x] Remove open and answered question rows after three days from creation, regardless of status. Do not apply the general 24-hour completed-request retention to question requests.

### Agent answers
- [ ] Register `answer_user_question` as a default-active tool. Reject blank answers and report an unknown question ID.
- [ ] Record local answers in the user-question store. Queue remote answers to the Supervisor host for durable recording.
- [ ] Exclude `answer_user_question` from child-agent tool sets.

### Other consumers
- [ ] Agent questions passed to the user remain available until answered, revised, or withdrawn. Preserve answer source and revision time. Rust status, answer, and revision storage is implemented; UI/CLI consumption remains with cli-ext.
- [ ] CLI question consumers read and update the same durable store. Their detailed interface contract is tracked by the CLI/questions-center lane.

## How it works

- [User-question traceability](../porting/traceability/user-questions.md) maps Rust storage and tool behavior to the pinned source.
- [User-question implementation notes](../wiki/systems/user-questions.md) describe the current data flow.

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/schema.rs` — user-question table and index.
- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs` — three-day question retention.
- `crates/pi-coding-agent-storage/src/core/session_control_db/user_questions.rs` — question row APIs.
- CLI and Supervisor consumers are maintained by their assigned lanes.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/repin_control_user_questions.rs` — reciprocal schema, CRUD, ordering, null fields, and retention tests.

## Known gaps (current cycle)

- [ ] `answer_user_question`, remote user-answer delivery, and child-tool restriction.
- [ ] CLI question list and Supervisor question consumers; cli-ext owns these consumers, the escalated-reply dispatcher, and Supervisor answer attribution.

## Out of scope

- Questions to child-agent runtimes; questions target main sessions only.
