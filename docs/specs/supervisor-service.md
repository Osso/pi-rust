# Supervisor service

This contract covers request policy, prompt construction, response parsing, and durable request evaluation in the pinned `supervisor/service.ts`. Stateless model selection, instruction veto, and final reply dispatch are covered by [Supervisor request evaluation](supervisor-request-evaluation.md). The session-bound server lifecycle is specified separately. See [Supervisor traceability](../porting/traceability/supervisor-service.md).

## What it must do

### Policy and prompt
- [x] Expose the pinned standing policy for injection into the configured Supervisor session's system prompt, including the active-child-agent evidence rule: claims about waiting agents must match `payload.activeAgents`.
- [x] Build each request message with the exact response shape for its kind, a reference to the standing policy, and the five request fields in source order as two-space JSON. Do not repeat the standing policy in each request message.

### Instruction review
- [x] Accept only the six exact uppercase decision tokens. Do not trim, fold case, infer a decision, or accept objects.
- [x] Preserve the fixed rejection-reason order and exact feedback strings.
- [x] Build a stateless review context with only the review system prompt and the supplied user message and timestamp. Preserve UTF-16 text.

### Response parsing and evaluation
- [x] Parse responses per request kind, including JSON strings and the first non-empty text block. Preserve response fields and arbitrary question keys.
- [x] Accept question answers only when they cover every retained exact question once, with a nonblank answer and reason. Accept escalation and error only with a nonblank reason.
- [x] Mark parsed model answers with `answeredBy: "supervisor"` (exact serialized parity in `differential_supervisor_service::parsed_responses_match_the_typescript_module`).
- [x] Preserve cancellation, deadline, and approval-preemption order. Await evaluator cleanup before requeue, and propagate unexpected evaluator failures.

## How it works
- [Supervisor system and request routing](../wiki/systems/supervisor.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — policy, prompt, parsing, and durable request evaluation.
- `crates/pi-coding-agent/src/supervisor/service.rs` — compatibility re-export.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs`
- `crates/pi-coding-agent/tests/supervisor.rs`
- `crates/pi-coding-agent/tests/differential_supervisor_service_lifecycle.rs`

## Known gaps (current cycle)
None.

## Out of scope
- Serving requests from the interactive Supervisor session; see the Supervisor-session spec.
