# User questions

## Central store — source pin `e731bb033`

- `session-control-db/schema.ts` adds `user_questions` with nullable target host, parent ID, answer, and answer time; status is constrained to `open` or `answered`. The descending `(created_at, id)` index supports newest-first listing.
- `session-control-db/connection.ts` retains question rows for three days from creation, regardless of status, and excludes question requests from the general 24-hour finished-request cleanup.
- `session-control-db/user-questions.ts` posts, reads, lists, and answers rows. Answer updates may revise an existing answer; a missing ID returns false.
- Rust: `crates/pi-coding-agent-storage/src/core/session_control_db/{schema,retention,user_questions,mod}.rs`.
- VERIFIED: `crates/pi-coding-agent/tests/repin_control_user_questions.rs` compares schema DDL in both opener orders, exact ordered JSON rows, answer updates, missing IDs, and three-day retention for open, answered, and Supervisor question rows. The four initial cases pass. An exact-cutoff case was added for the Rust cleanup function and the frozen opener; its post-commit run is pending.
- VERIFIED: `cargo clippy -p pi-coding-agent-storage --all-targets -- -D warnings` passes. Agent Clippy found and received a one-line test-fixture fix; the root-crate rerun passed before the exact-cutoff test was added.

## Remaining assigned behavior

- `tools/answer-user-question.ts` adds local recording and remote Supervisor-host mailbox delivery; its Rust tool and wire proof are pending.
- `tools/ask-questions*.ts` adds escalated question, local answer, and queued-panel behavior; the Rust request state machine and UI proof are pending.
- CLI question consumers are owned by the `cli-ext` lane and use this store API.
- The reload caller remains owned by the `core-modes` lane.
