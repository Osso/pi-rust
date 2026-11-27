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
- [x] Agent questions passed to the user remain available until answered, revised, or withdrawn. Preserve answer source and revision time. The shared-store consumer contract is in the [question-center spec](question-center.md).
- [x] CLI question consumers read and update the same durable store. Their detailed interface contract is tracked by the [question-center spec](question-center.md).

## How it works

- [User-question traceability](../porting/traceability/user-questions.md) maps Rust storage and tool behavior to the pinned source.
- [Question-center traceability](../porting/traceability/question-center.md) maps CLI and Supervisor consumers to the pinned source.
- [User-question implementation notes](../wiki/systems/user-questions.md) describe the current data flow.

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/schema.rs` — user-question table and index.
- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs` — three-day question retention.
- `crates/pi-coding-agent-storage/src/core/session_control_db/user_questions.rs` — question row APIs.
- `crates/pi-coding-agent-tools/src/user_questions.rs` — durable question and mailbox delivery.
- `crates/pi-coding-agent/src/questions/question_center.rs` — shared CLI question operations.
- `crates/pi-coding-agent/src/cli/questions_control.rs` and `questions_tui.rs` — scripts and interactive consumers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/repin_control_user_questions.rs` — reciprocal schema, CRUD, ordering, null fields, and retention tests.
- `crates/pi-coding-agent/tests/question_center.rs` — source/native listing, reads, answers, revisions, follow-ups, and mailbox state.
- `crates/pi-coding-agent/src/cli/questions_control.rs` and `questions_list.rs` — CLI behavior and table rendering tests.

## Known gaps (current cycle)

- [ ] `answer_user_question`, remote user-answer delivery, and child-tool restriction.

## Out of scope

- Questions to child-agent runtimes; questions target main sessions only.
