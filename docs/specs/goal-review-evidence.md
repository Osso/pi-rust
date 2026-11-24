# Goal review evidence

Goal review inputs follow the [frozen module](../porting/source-lock.json), mapped in [traceability](../porting/traceability/goal-review-evidence.md).

## What it must do

- [ ] Retain the latest 20 nonempty, non-extension user messages per session, including successful blocking `ask_questions` answers.
- [ ] Track queued nonblocking `ask_questions` requests by request ID. Remove a request when its inbox reply arrives; include successful user answers as messages, but exclude cancellation, failure, and Supervisor answers.
- [ ] Retain successful nonblank `end_turn` reasons untrimmed as durable evidence. Do not add errored or blank reasons.
- [ ] Merge nonempty `userMessages`, `openQuestions`, and `conversationEvents` into review payloads without replacing caller fields that are not present in the evidence.
- [ ] Return the reviewed evidence count; consume only that prefix from the same goal, preserving evidence added during review and clearing the field when empty.

## How it works

- [Module traceability](../porting/traceability/goal-review-evidence.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_review_evidence.rs` — per-session user context and durable evidence assembly.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/index.rs` — input, tool-result, and mailbox observer registration.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — mailbox reply identity and answer readers.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_state.rs` — durable goal evidence storage and consumption.

## Tests asserting this spec

`crates/pi-coding-agent/tests/goal_review_evidence.rs`; `oracle/goal-review-evidence-oracle.ts`.

## Known gaps (current cycle)

- [ ] Verify the later-pin user-message and mailbox-answer payloads and evidence consumption.

## Out of scope

Independent async scheduling races and adversarial input shapes follow the shared parity exclusions.
