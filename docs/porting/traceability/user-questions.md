# User questions

## Central store — source pin `e731bb033`

- `session-control-db/schema.ts` adds `user_questions` with nullable target host, parent ID, answer, and answer time; status is constrained to `open` or `answered`. The descending `(created_at, id)` index supports newest-first listing.
- `session-control-db/connection.ts` retains question rows for three days from creation, regardless of status, and excludes question requests from the general 24-hour finished-request cleanup.
- `session-control-db/user-questions.ts` posts, reads, lists, and answers rows. Answer updates may revise an existing answer; a missing ID returns false.
- Rust: `crates/pi-coding-agent-storage/src/core/session_control_db/{schema,retention,user_questions,mod}.rs`.
- VERIFIED: `crates/pi-coding-agent/tests/repin_control_user_questions.rs` compares schema DDL in both opener orders, exact ordered JSON rows, answer updates, missing IDs, three-day retention for open and answered rows, and the frozen opener at the exact cutoff and +1 ms. All 5 tests pass.
- VERIFIED: `cargo test -p pi-coding-agent-storage --lib retention::tests::question_retention_includes_the_exact_three_day_cutoff` passes. `cargo clippy -p pi-coding-agent-storage --all-targets -- -D warnings` and `cargo clippy -p pi-coding-agent --all-targets -- -D warnings` pass.

## Remaining assigned behavior

- `tools/answer-user-question.ts` adds local recording and remote Supervisor-host mailbox delivery. Rust now implements validation, local revisions, unique-ID remote mailbox writes, result details, and renderers; the frozen tool and wire proofs are pending.
- `tools/ask-questions*.ts` adds escalated question, local answer, and queued-panel behavior; the Rust request state machine and UI proof are pending.
- CLI question consumers are owned by the `cli-ext` lane and use this store API.
- The reload caller remains owned by the `core-modes` lane.
