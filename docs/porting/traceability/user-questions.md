# User questions

## Central store — source pin `e731bb033`

- `session-control-db/schema.ts` adds `user_questions` with nullable target host, parent ID, answer, and answer time; status is constrained to `open` or `answered`. The descending `(created_at, id)` index supports newest-first listing.
- `session-control-db/connection.ts` retains question rows for three days from creation, regardless of status, and excludes question requests from the general 24-hour finished-request cleanup.
- `session-control-db/user-questions.ts` posts, reads, lists, and answers rows. Answer updates may revise an existing answer; a missing ID returns false.
- Rust: `crates/pi-coding-agent-storage/src/core/session_control_db/{schema,retention,user_questions,mod}.rs`.
- VERIFIED: `crates/pi-coding-agent/tests/repin_control_user_questions.rs` compares schema DDL in both opener orders, exact ordered JSON rows, answer updates, missing IDs, three-day retention for open and answered rows, and the frozen opener at the exact cutoff and +1 ms. All 5 tests pass.
- VERIFIED: `cargo test -p pi-coding-agent-storage --lib retention::tests::question_retention_includes_the_exact_three_day_cutoff` passes. `cargo clippy -p pi-coding-agent-storage --all-targets -- -D warnings` and `cargo clippy -p pi-coding-agent --all-targets -- -D warnings` pass.

## Answer tool — source pin `e731bb033`

- VERIFIED: `suite_tools::answer_user_question` passes 5/5 for local recording/revision, unknown IDs, blank-answer and missing-database ordering, remote-session validation, remote revision delivery, and renderer output (`/tmp/pi-rust-repin3/core-tools/answer-user-question-test.log`).
- VERIFIED: the remote wire test compares Rust mailbox rows with frozen `sendRemoteUserQuestionAnswer`, including raw UTF-16 answer data, unique message IDs, routing fields, and serialized bodies; it passes as part of the 5-test target.
- VERIFIED: `differential_tools_index` passes 7 tests with one ignored; it checks the registered tool names/order, definition metadata, and undefined-context error against the pinned source.
- VERIFIED: source `tool-capabilities.ts` adds `answer_user_question` in `258073c32..e731bb033`; frozen export/membership and child-factory tests pass 1/1 each.

## Remaining assigned behavior

- `tools/ask-questions*.ts` adds escalated question, local answer, and queued-panel behavior; the Rust request state machine and UI proof are pending.
- CLI question consumers are owned by the `cli-ext` lane and use this store API.
- The reload caller remains owned by the `core-modes` lane.
