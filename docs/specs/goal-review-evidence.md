# Goal review evidence

Goal review inputs follow the [frozen module](../porting/source-lock.json), mapped in [traceability](../porting/traceability/goal-review-evidence.md).

## What it must do

- [x] Retain successful nonblank `end_turn` reasons untrimmed as durable evidence. Do not add errored or blank reasons.
- [x] Add active child agents as `activeAgents` with `id`, `name`, `type`, and `lifecycle`; omit the field when none are active. If listing fails, continue the review with `activeAgentsError` instead.

## How it works

- [Module traceability](../porting/traceability/goal-review-evidence.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_review_evidence.rs` — per-session user context and durable evidence assembly.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_scheduling.rs` — active child-agent query and review-evidence fields.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/index.rs` — input, tool-result, and mailbox observer registration.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — mailbox reply identity and answer readers.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_state.rs` — durable goal evidence storage and consumption.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/goal_extension.rs` — review evidence accumulation, active agents, and listing errors.

## Known gaps

- [ ] Retain the latest 20 nonempty, non-extension user messages per session, including successful blocking `ask_questions` answers — no automated test since the TS oracle removal.
- [ ] Track queued nonblocking `ask_questions` requests by request ID. Remove a request when its inbox reply arrives; include successful user answers as messages, but exclude cancellation, failure, and Supervisor answers — no automated test since the TS oracle removal.
- [ ] Merge nonempty `userMessages`, `openQuestions`, and `conversationEvents` into review payloads without replacing caller fields that are not present in the evidence — no automated test since the TS oracle removal.
- [ ] Return the reviewed evidence count; consume only that prefix from the same goal, preserving evidence added during review and clearing the field when empty — no automated test since the TS oracle removal.

## Out of scope

Independent async scheduling races and adversarial input shapes follow the shared parity exclusions.
