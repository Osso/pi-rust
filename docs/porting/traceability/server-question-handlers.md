# server-question-handlers.ts

Source: `packages/coding-agent/src/cli/server-question-handlers.ts` at pin `4d836f6c5`.

## Partial port

| Frozen behavior | Rust mapping | Proof and remaining work |
| --- | --- | --- |
| Validate `questionId` and answer map | `cli::server_question_handlers::handle_answer_question` | `server_command` passes the frozen missing-required-answer case. Non-text values and malformed IDs still need cases. |
| Answer direct worker questions | `claim_direct_answer`, `direct_answer_frame`, `direct_answered_summary` | The passing real-worker test checks the `extension_ui_response` JSON line, one-shot state, and accepted response. Duplicate-answer retries and conflicting retries still need source comparisons. |
| Answer escalated questions | `answer_escalated_question` | `server_command` passes frozen identical-answer and conflicting-answer retries. Open-question delivery through the question center needs a command-level persistence comparison. |

The implementation is partial until the remaining behavior and persisted answer state are verified. It uses the question-center and utility ports; it does not add a second question store.

## Tests

- `crates/pi-coding-agent/tests/server_command.rs` — frozen answer validation, escalated retry, and conflict cases.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — direct-answer delivery to a real worker process.
- `crates/pi-coding-agent/tests/question_center.rs` — frozen question-center listing, answer, revision, and mailbox behavior.
- `crates/pi-coding-agent/tests/server_question_utils.rs` — question summary and answer equality behavior.
