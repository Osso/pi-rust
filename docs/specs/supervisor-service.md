# Supervisor service

This contract covers request policy, prompt construction, response parsing, and durable request evaluation. See [Supervisor request evaluation](supervisor-request-evaluation.md) for final reply dispatch and [Supervisor traceability](../porting/traceability/supervisor-service.md) for the source mapping.

## What it must do

### Response parsing
- [x] Parse advisory responses from direct JSON objects, JSON strings and text blocks. Preserve raw UTF-16 answer values.
- [x] Parse other response kinds, including JSON strings and the first non-empty text block. Preserve response fields and arbitrary question keys. A goal-review `continue` always means the generic continuation.
- [x] Accept question answers only when they cover every retained distinct question once, with a nonblank answer and reason. A repeated question is answered once and cannot make room for an unrequested answer. Accept escalation and error only with a nonblank reason. Keep this validation in the service even after the [hosted session tool gate](supervisor-session.md#what-it-must-do) checks the response.

### Request policy and prompt
- [x] Review goals only at idle and completion. The Supervisor cannot set or rewrite an objective.
- [x] Expose the standing policy for injection into the configured Supervisor session's system prompt.
  - Return `complete` only when evidence proves every requirement and completion criterion of the full parent objective. Dispatch, acknowledgement, and requests for user testing do not prove a downstream outcome. For dispatch-only scope, verify only the dispatch. If a child slice is complete without proof of the full objective and work can proceed, return `continue`.
  - Continue independent authorized work. Wait only for a pending asynchronous result or recheckable external condition that blocks all remaining work. A continuous or open-ended goal always has other work, choosing the next improvement, so pending items alone are no reason to wait. Do not leave verification to the user when the requesting session can do it.
  - When `payload.scheduledWait` gives the time and prompt of a [scheduled deferral](idle-session-unload.md#review-of-a-scheduled-goal-wait), approve it with `wait` only when all remaining goal work needs that time or the user set the wait. Otherwise use `continue`. A continuous goal almost always has other work.
  - Accept a claim of waiting for a child agent only if `payload.activeAgents` lists that child. If both `payload.activeAgents` and `payload.activeAgentsError` are absent, no child agent is running. Require separate evidence of a pending cross-session result; do not judge that claim from `payload.activeAgents`.
  - Accept a claimed user pause, stop or decision only when `userMessages`, a user-kind `conversationEvents` entry or [`openQuestions` evidence](goal-review-evidence.md#what-it-must-do) shows it; the session's own words never prove it, however often it repeats them. Answer an unsupported claim with `continue`. When `unansweredContinue` is present, Pi sends a stronger fixed reminder; the repetition is not a reason to `wait` (Vermintide Reference, 2026-12-22: 54 generic continues, then a pause).
  - An open question blocks only the step that needs its answer; it justifies `wait` only when no other authorized goal work can proceed.
  - Answer questions by default, normally with the recommended option, so that only decisions that matter reach the user (Alessio, 2026-12-31: "I'm the bottleneck, I need to focus on decisions that matter"). When the asker can find the answer itself, say where to look. Never guess a fact about the user.
  - Escalate a question request only for: new cost; a loss that cannot be undone; a message to other people in the user's name or publication of private work; new access for another person or weaker security; something only the user has or can do; an interruption of the computer that he uses; a project rule that requires his own approval; a new look or place in an app that he uses (mockup, redesign, window or tab); a product choice that is hard to change later and has no clear best option.
  - A question request gets one answer for all its questions, or one escalation. The `ask_questions` schema therefore tells agents to ask independent decisions in separate calls, so that one question for the user does not take the others with it.
  - Decide whether to escalate before predicting the user's choice. Use [prior choice feedback](ask-questions-supervisor.md#what-it-must-do) only as context. It does not grant approval or remove a requirement to escalate.
- [x] Build each request message with the exact response shape for its kind, a reference to the standing policy, and the five request fields in order as two-space JSON. Do not repeat the standing policy in each request message.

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
