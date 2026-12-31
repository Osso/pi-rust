# Supervisor request evaluation

This contract covers recording Supervisor request outcomes and sending replies to the asking session. See [Supervisor traceability](../porting/traceability/supervisor-request-evaluation.md).

## What it must do

### Goal continuations
- [x] The Supervisor cannot give orders to a session or stop its goal (Alessio, 2026-12-31: "we need to remove the supervisor from doing this it blocked my task"). Drop any text that a goal-idle or goal-completion `continue` response adds, and refuse `pause`. Do not make another model request.
- [x] Reply to every `continue` with “Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.”

### Completion and reply
- [x] Store evaluator failures as typed error responses. Send a reply only for a completed or escalated request with both a response and a reply route.
- [x] When Supervisor startup recovery completes overdue requests with `Supervisor request deadline expired`, send that error to each routed caller (`supervisor_session::startup_recovery_replies_to_the_caller_of_an_expired_request`).
- [x] Mark model-produced question answers with `answeredBy: "supervisor"`.
- [x] Do not send a reply for cancelled, preempted, or otherwise incomplete requests.

## How it works
- [Supervisor request policy and parsing](supervisor-service.md)
- [Supervisor mail and reply routing](supervisor-mail.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` — completion and reply dispatch.
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — request evaluator, response parser, and durable request state transitions.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted reply routing.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — request status and reply-route persistence.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_session/part_1.rs::goal_reviews_never_pass_supervisor_text_to_the_session` — fixed reminder for both goal review kinds and one provider call per review.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::evaluator_failure_is_stored_as_typed_error_and_replied` — persisted error response and routed mailbox reply.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::completed_requests_reply_only_when_a_route_exists` — completed request with and without a reply route.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::question_answers_are_attributed_and_escalated_questions_still_reply` — supervisor answer attribution, escalation, and routed responses.
- `crates/pi-coding-agent/tests/supervisor_request_evaluation/completion.rs::cancelled_and_preempted_requests_do_not_reply` — cancelled and pending requeued requests leave the mailbox empty.

## Out of scope
- Extension lifecycle registration and request polling are tracked as separate Supervisor-session behavior.
- Live provider calls and user settings are not used by tests.
