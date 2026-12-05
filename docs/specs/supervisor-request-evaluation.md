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
- [x] Preserve accepted instructions. Replace rejected, invalid, or failed review instructions with the generic continuation and send fixed, hidden policy feedback without copying the instruction into that feedback.
- [x] Propagate abort and feedback-send failures. Do not retry the review.

### Completion and reply
- [x] Store evaluator failures as typed error responses. Send a reply only for a completed or escalated request with both a response and a reply route.
- [x] Mark model-produced question answers with `answeredBy: "supervisor"`.
- [x] Do not send a reply for cancelled, preempted, or otherwise incomplete requests; verify the cancellation boundary against the current TypeScript module.

## How it works
- [Supervisor request policy and parsing](supervisor-service.md)
- [Supervisor mail and reply routing](supervisor-mail.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` — model selection, stateless review, veto, completion, and reply dispatch.
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — request evaluator, response parser, and durable request state transitions.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted reply routing.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — request status and reply-route persistence.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/differential_supervisor_instruction_evaluator.rs`
- `crates/pi-coding-agent/tests/differential_supervisor_instruction_veto.rs` — `request_evaluation_completes_and_routes_replies_like_current_typescript` compares stored status, response and reply mailbox with frozen for goal-idle success, evaluator error, no reply route, cancellation, a question answer (`answeredBy: "supervisor"`) and an escalated question.
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs`

## Known gaps (current cycle)
None.

## Out of scope
- Extension lifecycle registration and request polling are tracked as separate Supervisor-session behavior.
- Live provider calls and user settings are not used by tests.
