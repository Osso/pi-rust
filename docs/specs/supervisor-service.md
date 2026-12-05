# Supervisor service

This contract covers request policy, prompt construction, response parsing, and durable request evaluation in the pinned `supervisor/service.ts`. Stateless model selection, instruction veto, and final reply dispatch are covered by [Supervisor request evaluation](supervisor-request-evaluation.md). The session-bound server lifecycle is specified separately. See [Supervisor traceability](../porting/traceability/supervisor-service.md).

## What it must do

### Response parsing
- [x] Parse advisory responses from direct JSON objects, JSON strings and text blocks. Preserve raw UTF-16 answer values.

## How it works
- [Supervisor system and request routing](../wiki/systems/supervisor.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — policy, prompt, parsing, and durable request evaluation.
- `crates/pi-coding-agent/src/supervisor/service.rs` — compatibility re-export.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::response_serialization_is_stable` — native response serialization.
- `crates/pi-coding-agent/tests/lossless_control_response_parsers.rs::supervisor_response_carriers_preserve_literal_unpaired_units` — advisory response parsing.

## Known gaps (current cycle)
- [ ] Expose the standing policy for injection into the configured Supervisor session's system prompt, including the active-child-agent evidence rule: claims about waiting agents must match `payload.activeAgents` — no automated test since the TS oracle removal.
- [ ] Build each request message with the exact response shape for its kind, a reference to the standing policy, and the five request fields in order as two-space JSON. Do not repeat the standing policy in each request message — no automated test since the TS oracle removal.
- [ ] Accept only the six exact uppercase decision tokens. Do not trim, fold case, infer a decision, or accept objects — no automated test since the TS oracle removal.
- [ ] Preserve the fixed rejection-reason order and exact feedback strings — no automated test since the TS oracle removal.
- [ ] Build a stateless review context with only the review system prompt and the supplied user message and timestamp. Preserve UTF-16 text — no automated test since the TS oracle removal.
- [ ] Parse other response kinds, including JSON strings and the first non-empty text block. Preserve response fields and arbitrary question keys — no automated test since the TS oracle removal.
- [ ] Accept question answers only when they cover every retained exact question once, with a nonblank answer and reason. Accept escalation and error only with a nonblank reason — no automated test since the TS oracle removal.
- [ ] Mark parsed model answers with `answeredBy: "supervisor"` — no automated test since the TS oracle removal.
- [ ] Preserve cancellation, deadline, and approval-preemption order. Await evaluator cleanup before requeue, and propagate unexpected evaluator failures — no automated test since the TS oracle removal.

## Out of scope
- Serving requests from the interactive Supervisor session; see the Supervisor-session spec.
