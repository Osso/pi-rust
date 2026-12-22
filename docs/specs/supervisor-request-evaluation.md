# Supervisor request evaluation

This contract covers `packages/coding-agent/src/supervisor/request-evaluation.ts` at pin `258073c32`. It selects the stateless review model, applies the instruction veto, and records request outcomes. See [Supervisor traceability](../porting/traceability/supervisor-request-evaluation.md).

## What it must do

### Review model and request
- [x] Use configured `supervisorModel` only when it resolves to an authenticated provider/model; do not fall back when it is configured.
- [x] Without a configured model, use authenticated `gpt-6.1-sol` models in Codex provider order and report the exact no-auth error when none qualify.
- [x] Review only the supplied instruction in a tool-free context. Use low reasoning, the caller's `cwd`, `cacheRetention: none`, attribution headers, the review settings manager's retry limits, and the effective idle timeout.
- [x] Check abort state before and after each provider call. Try the next provider only after quota exhaustion; return text only for a stopped response.

### Goal instruction veto
- [x] Review only non-generic `continue` responses for goal-idle and goal-completion requests.
- [x] Treat the exact current goal-continuation instruction as generic and bypass veto review: “Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.”
- [x] The review prompt accepts a correction that rejects a claimed pause, blocker or user decision for missing evidence, also when it says to continue the goal or to use `ask_questions`; added tactical direction is still rejected.
- [x] Preserve accepted instructions. Replace rejected, invalid, or failed review instructions with the generic continuation and send fixed, hidden policy feedback without copying the instruction into that feedback.
- [x] Propagate abort and feedback-send failures. Do not retry the review.

### Completion and reply
- [x] Store evaluator failures as typed error responses. Send a reply only for a completed or escalated request with both a response and a reply route.
- [x] When Supervisor startup recovery completes overdue requests with `Supervisor request deadline expired`, send that error to each routed caller (`supervisor_session::startup_recovery_replies_to_the_caller_of_an_expired_request`).
- [x] Mark model-produced question answers with `answeredBy: "supervisor"`.
- [x] Do not send a reply for cancelled, preempted, or otherwise incomplete requests.

## How it works
- [Supervisor request policy and parsing](supervisor-service.md)
- [Supervisor mail and reply routing](supervisor-mail.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` — model selection, stateless review, veto, completion, and reply dispatch.
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — request evaluator, response parser, and durable request state transitions.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted reply routing.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — request status and reply-route persistence.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/provider.rs::configured_model_requires_auth_and_never_falls_back` — configured-model authentication, exact errors, and no quota fallback.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/provider.rs::default_models_filter_auth_and_follow_codex_order` — ordered authenticated default providers and no-auth error.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/provider.rs::review_provider_receives_stateless_context_and_review_settings` — captured context, reasoning, cwd, cache, attribution, retry and timeout options.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/provider.rs::provider_abort_nonquota_and_stop_reason_boundaries` — abort before and during streaming, non-quota errors, quota exhaustion, and stopped text.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/veto.rs::veto_checks_only_nongeneric_goal_continuations` — eligible request kinds, accepted instructions, and exact generic bypass.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/veto.rs::veto_replaces_rejected_invalid_and_failed_reviews_with_generic_instruction` — replacement and exact hidden feedback payloads.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/veto.rs::veto_propagates_abort_and_feedback_errors_without_retrying` — abort and feedback failures with one review attempt.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::evaluator_failure_is_stored_as_typed_error_and_replied` — persisted error response and routed mailbox reply.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::completed_requests_reply_only_when_a_route_exists` — completed request with and without a reply route.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::question_answers_are_attributed_and_escalated_questions_still_reply` — supervisor answer attribution, escalation, and routed responses.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::cancelled_and_preempted_requests_do_not_reply` — cancelled and pending requeued requests leave the mailbox empty.

## Out of scope
- Extension lifecycle registration and request polling are tracked as separate Supervisor-session behavior.
- Live provider calls and user settings are not used by tests.
