# User questions

User questions let a person send durable questions to a running main Pi session and read the answer outside the session transcript. The TypeScript source is in `packages/coding-agent/src/user-questions/` and `packages/coding-agent/src/core/session-control-db/user-questions.ts`; the native store uses `crates/pi-coding-agent-storage/src/core/session_control_db/`.

## What it must do

### Central storage
- [x] Store question ID, parent ID, target host/session, question, status, answer, creation time, and answer time in the host control database.
- [x] Record or revise an answer and answer time; return false when the row does not exist.
- [x] Remove open and answered question rows after three days from creation, regardless of status. Do not apply the general 24-hour completed-request retention to question requests.

### Agent answers
- [x] Register `answer_user_question` as a default-active, sequential tool. Preserve its input metadata, reject blank answers, and report an unknown local question ID.
- [x] Record or revise local answers in the user-question store. Queue remote answers to the Supervisor host with a unique message ID for each revision.
- [x] A question can go to a managed project main. The daemon delivers it from the host store as it delivers host mail, and wakes an idle-unloaded main; an explicitly stopped main does not wake. The tool in the project sends the answer to the daemon, which records it in the host store only when the question was sent to that main; otherwise the ID is unknown, or the answer goes to the configured remote Supervisor host (`user_question_wakes_an_unloaded_project_main_and_takes_only_its_answer`, `a_managed_project_sends_its_answer_to_the_question_store_of_the_host`).
- [x] Exclude `answer_user_question` from child-agent tool sets and standalone-disabled capabilities.

### Other consumers
- [x] Agent questions passed to the user remain available until answered, revised, or withdrawn. Preserve answer source and revision time. The shared-store consumer contract is in the [question-center spec](question-center.md).
- [x] CLI question consumers read and update the same durable store. Their detailed interface contract is tracked by the [question-center spec](question-center.md).
- [x] List questions newest first, with descending ID order when creation times match, and read one question by ID.

- [x] User answers to escalated agent questions can include screenshots, stored with the answer and carried in the reply; old answer records remain readable (`escalated_question_screenshot_round_trips_with_answer`; user request 2026-12-09). See [question center](question-center.md).

## How it works

- [User-question traceability](../porting/traceability/user-questions.md) maps Rust storage and tool behavior to the pinned source.
- [Question-center traceability](../porting/traceability/question-center.md) maps CLI and Supervisor consumers to the pinned source.
- [User-question implementation notes](../wiki/systems/user-questions.md) describe the current data flow.

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/schema.rs` — user-question table and index.
- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs` — three-day question retention.
- `crates/pi-coding-agent-storage/src/core/session_control_db/user_questions.rs` — question row APIs.
- `crates/pi-coding-agent-tools/src/core/tools/answer_user_question.rs` and `core/tools/mod.rs` — answer execution, renderers, and built-in registration.
- `crates/pi-coding-agent-data/src/core/tool_capabilities.rs` — child and standalone tool restrictions.
- `crates/pi-coding-agent-tools/src/user_questions.rs` — durable question and mailbox delivery.
- `crates/pi-coding-agent/src/questions/question_center.rs` — shared CLI question operations.
- `crates/pi-coding-agent/src/cli/questions_control.rs` and `questions_tui.rs` — scripts and interactive consumers.

## Tests asserting this spec

- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs::question_retention_includes_the_exact_three_day_cutoff`.
- `crates/pi-coding-agent/tests/supervisor_session.rs` — question persistence and delivery.
- `crates/pi-coding-agent/tests/answer_user_question.rs` — local and remote behavior, validation, revision wire output, and renderers; included by `suite_tools`.
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot/user_questions.rs` — questions to managed project mains.
- `crates/pi-coding-agent/tests/core_constants.rs` and `agents_core_session_factories.rs` — tool capability tests.
- `crates/pi-coding-agent/tests/repin_control_question_requests.rs` — answer source and revision persistence.
- `crates/pi-coding-agent/src/cli/questions_control.rs` and `questions_list.rs` — CLI behavior and table rendering tests.
- `crates/pi-coding-agent/tests/answer_user_question.rs::user_questions_are_listed_by_date_then_descending_id`: timestamp and ID order, reading a row by ID, and missing ID.

## Out of scope

- Questions to child-agent runtimes; questions target main sessions only.

`pi questions --help` and `-h` print the usage and exit 0, also without a terminal. An unknown argument is an error (exit 1). `pi questions` requires a terminal on both stdin and stdout. Otherwise it exits 1 with `pi questions requires an interactive terminal; use pi control questions list` and does not draw a UI.
