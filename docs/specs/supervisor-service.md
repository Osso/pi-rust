# Supervisor service

This contract covers request policy, prompt construction, response parsing, and durable request evaluation in the pinned `supervisor/service.ts`. Stateless model selection, instruction veto, and final reply dispatch are covered by [Supervisor request evaluation](supervisor-request-evaluation.md). The session-bound server lifecycle is specified separately. See [Supervisor traceability](../porting/traceability/supervisor-service.md).

## What it must do

### Response parsing
- [x] Parse advisory responses from direct JSON objects, JSON strings and text blocks. Preserve raw UTF-16 answer values.
- [x] Parse other response kinds, including JSON strings and the first non-empty text block. Preserve response fields and arbitrary question keys. A goal-review `continue` with missing or blank `instructions` means the generic continuation: 60 reviews from 2026-12-27 to 2026-12-30 were rejected for this omission alone, and the goals waited for the next review.
- [x] Accept question answers only when they cover every retained distinct question once, with a nonblank answer and reason. A repeated question is answered once and cannot make room for an unrequested answer. Accept escalation and error only with a nonblank reason.

### Request policy and prompt
- [x] Review goals only at idle and completion. The Supervisor cannot set or rewrite an objective.
- [x] Expose the standing policy for injection into the configured Supervisor session's system prompt.
  - Return `complete` only when evidence proves every requirement and completion criterion of the full parent objective. Dispatch, acknowledgement, and requests for user testing do not prove a downstream outcome. For dispatch-only scope, verify only the dispatch. If a child slice is complete without proof of the full objective and work can proceed, return `continue` with the smallest corrective instruction.
  - Continue independent authorized work. Wait only for a pending asynchronous result or recheckable external condition that blocks all remaining work. A continuous or open-ended goal always has other work, choosing the next improvement, so pending items alone are no reason to wait. Pause only when a step requires user action or input that the requesting session cannot supply and no independent authorized work can proceed. Do not leave verification to the user when the requesting session can do it.
  - When `payload.scheduledWait` gives the time and prompt of a [scheduled deferral](idle-session-unload.md#review-of-a-scheduled-goal-wait), approve it with `wait` only when all remaining goal work needs that time or the user set the wait. Otherwise use `continue` and name the work to do now. A continuous goal almost always has other work.
  - Accept a claim of waiting for a child agent only if `payload.activeAgents` lists that child. If both `payload.activeAgents` and `payload.activeAgentsError` are absent, no child agent is running. Require separate evidence of a pending cross-session result; do not judge that claim from `payload.activeAgents`.
  - Accept a claimed user pause, stop or decision only when `userMessages`, a user-kind `conversationEvents` entry or [`openQuestions` evidence](goal-review-evidence.md#what-it-must-do) shows it; the session's own words never prove it, however often it repeats them. Reject an unsupported claim with a `continue` that names the claim, says that it is rejected and which evidence is missing, never with the generic instruction. When `unansweredContinue` is present, do not send the same or the generic instruction again, and do not pause because of the repetition (Vermintide Reference, 2026-12-22: 54 generic continues, then a pause).
  - An open question blocks only the step that needs its answer; it justifies `wait` or `pause` only when no other authorized goal work can proceed.
  - Answer yes to a question that asks permission to investigate, reproduce, prepare or test work inside the session's goal, up to a tested change that is ready to merge. Merge, deploy and other production changes follow the project's rules. A question request gets one answer for all its questions, or one escalation.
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
- `crates/pi-coding-agent/tests/supervisor_service.rs::response_serialization_is_stable` — native response serialization.
- `crates/pi-coding-agent/tests/lossless_control_response_parsers.rs::supervisor_response_carriers_preserve_literal_unpaired_units` — advisory response parsing.
- `crates/pi-coding-agent/tests/supervisor_service.rs::standing_policy_requires_goal_outcome_evidence` — standing policy covers downstream evidence, dispatch-only scope, independent work, user-only blockers, and evidence for child agents and cross-session work.
- `crates/pi-coding-agent/tests/supervisor_service.rs::request_prompts_specify_each_response_shape_and_ordered_envelope` — exact request prompt for all five kinds.
- `crates/pi-coding-agent/tests/supervisor_service.rs::instruction_review_accepts_only_exact_uppercase_tokens` — valid and invalid classification inputs.
- `crates/pi-coding-agent/tests/supervisor_service.rs::instruction_review_feedback_preserves_reason_order_and_text` — exact reasons and feedback.
- `crates/pi-coding-agent/tests/supervisor_service.rs::stateless_review_context_preserves_raw_instruction_and_timestamp` — system prompt, tool-free single message, and unpaired UTF-16 units.
- `crates/pi-coding-agent/tests/supervisor_service.rs::nonadvisory_response_carriers_preserve_values` — JSON strings, ordinary text blocks, response fields, and invalid responses, and an empty first text block before the JSON block.
- `crates/pi-coding-agent/tests/supervisor_service.rs::question_answers_require_exact_coverage_nonblank_answer_and_reason` — distinct question keys, missing and extra answers, blank answers and reasons, and repeated questions.
- `crates/pi-coding-agent/tests/supervisor_service.rs::question_answer_retains_arbitrary_utf16_question_key_and_attributes_model_answer` — lossless question keys and supervisor attribution.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::evaluator_error_propagates_without_completing_claim` — evaluator error and unchanged claim.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::cancellation_precedes_deadline_and_pending_approval` — cancellation ordering and cleanup.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::deadline_precedes_pending_approval_and_finished_evaluation` — deadline ordering and stored error.
- `crates/pi-coding-agent/tests/supervisor_service_runtime.rs::approval_preempts_settled_evaluation_and_awaits_cleanup_before_requeue` — preemption and cleanup before requeue.

## Known gaps (current cycle)
None.

## Out of scope
- Serving requests from the interactive Supervisor session; see the Supervisor-session spec.
