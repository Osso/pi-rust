# Supervisor service

This contract covers request policy, prompt construction, response parsing, and durable request evaluation in the pinned `supervisor/service.ts`. Stateless model selection, instruction veto, and final reply dispatch are covered by [Supervisor request evaluation](supervisor-request-evaluation.md). The session-bound server lifecycle is specified separately. See [Supervisor traceability](../porting/traceability/supervisor-service.md).

## What it must do

### Response parsing
- [x] Parse advisory responses from direct JSON objects, JSON strings and text blocks. Preserve raw UTF-16 answer values.

### Request policy and prompt
- [x] Expose the standing policy for injection into the configured Supervisor session's system prompt, including the active-child-agent evidence rule: claims about waiting agents must match `payload.activeAgents`.
- [x] Build each request message with the exact response shape for its kind, a reference to the standing policy, and the five request fields in order as two-space JSON. Do not repeat the standing policy in each request message.

### Stateless instruction review
- [x] Accept only the six exact uppercase decision tokens. Do not trim, fold case, infer a decision, or accept objects.
- [x] Preserve the fixed rejection-reason order and exact feedback strings.
- [x] Build a stateless review context with only the review system prompt and the supplied user message and timestamp. Preserve UTF-16 text.

### Answer attribution and evaluation lifecycle
- [x] Mark parsed model answers with `answeredBy: "supervisor"`.
- [x] Preserve cancellation, deadline, and approval-preemption order. Await evaluator cleanup before requeue, and propagate unexpected evaluator failures.

## How it works
- [Supervisor system and request routing](../wiki/systems/supervisor.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — policy, prompt, parsing, and durable request evaluation.
- `crates/pi-coding-agent/src/supervisor/service.rs` — compatibility re-export.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::response_serialization_is_stable` — native response serialization.
- `crates/pi-coding-agent/tests/lossless_control_response_parsers.rs::supervisor_response_carriers_preserve_literal_unpaired_units` — advisory response parsing.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::standing_policy_requires_active_agent_evidence` — standing policy includes the active-agent evidence rule.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::request_prompts_specify_each_response_shape_and_ordered_envelope` — exact request prompt for all six kinds.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::instruction_review_accepts_only_exact_uppercase_tokens` — valid and invalid classification inputs.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::instruction_review_feedback_preserves_reason_order_and_text` — exact reasons and feedback.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::stateless_review_context_preserves_raw_instruction_and_timestamp` — system prompt, tool-free single message, and unpaired UTF-16 units.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::nonadvisory_response_carriers_preserve_values` — JSON strings, ordinary text blocks, response fields, and invalid responses (partial coverage of the remaining parsing gap).
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::question_answers_require_exact_coverage_nonblank_answer_and_reason` — distinct question keys, missing and extra answers, blank answers and reasons (partial coverage of the remaining question validation gap).
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::question_answer_retains_arbitrary_utf16_question_key_and_attributes_model_answer` — lossless question keys and supervisor attribution.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::evaluator_error_propagates_without_completing_claim` — evaluator error and unchanged claim.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::cancellation_precedes_deadline_and_pending_approval` — cancellation ordering and cleanup.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::deadline_precedes_pending_approval_and_finished_evaluation` — deadline ordering and stored error.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::approval_preempts_settled_evaluation_and_awaits_cleanup_before_requeue` — preemption and cleanup before requeue.

## Known gaps (current cycle)
- [ ] Parse other response kinds, including JSON strings and the first non-empty text block. Preserve response fields and arbitrary question keys — no automated test since the TS oracle removal.
- [ ] Accept question answers only when they cover every retained exact question once, with a nonblank answer and reason. Accept escalation and error only with a nonblank reason — no automated test since the TS oracle removal.

## Out of scope
- Serving requests from the interactive Supervisor session; see the Supervisor-session spec.
