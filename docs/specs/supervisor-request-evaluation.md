# Supervisor request evaluation

This contract covers `packages/coding-agent/src/supervisor/request-evaluation.ts` at pin `258073c32`. It selects the stateless review model, applies the instruction veto, and records request outcomes. See [Supervisor traceability](../porting/traceability/supervisor-request-evaluation.md).

## What it must do

See Known gaps.

## How it works
- [Supervisor request policy and parsing](supervisor-service.md)
- [Supervisor mail and reply routing](supervisor-mail.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` — model selection, stateless review, veto, completion, and reply dispatch.
- `crates/pi-coding-agent-tools/src/supervisor/service.rs` — request evaluator, response parser, and durable request state transitions.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — persisted reply routing.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — request status and reply-route persistence.

## Tests asserting this spec
None for request evaluation.

## Known gaps (current cycle)

### Review model and request
- [ ] Use configured `supervisorModel` only when it resolves to an authenticated provider/model; do not fall back when it is configured — no automated test since the TS oracle removal.
- [ ] Without a configured model, use authenticated `gpt-6.1-sol` models in Codex provider order and report the exact no-auth error when none qualify — no automated test since the TS oracle removal.
- [ ] Review only the supplied instruction in a tool-free context. Use low reasoning, the caller's `cwd`, `cacheRetention: none`, attribution headers, the review settings manager's retry limits, and the effective idle timeout — no automated test since the TS oracle removal.
- [ ] Check abort state before and after each provider call. Try the next provider only after quota exhaustion; return text only for a stopped response — no automated test since the TS oracle removal.

### Goal instruction veto
- [ ] Review only non-generic `continue` responses for goal-idle and goal-completion requests — no automated test since the TS oracle removal.
- [ ] Treat the exact current goal-continuation instruction as generic and bypass veto review: “Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.” — no automated test since the TS oracle removal.
- [ ] Preserve accepted instructions. Replace rejected, invalid, or failed review instructions with the generic continuation and send fixed, hidden policy feedback without copying the instruction into that feedback — no automated test since the TS oracle removal.
- [ ] Propagate abort and feedback-send failures. Do not retry the review — no automated test since the TS oracle removal.

### Completion and reply
- [ ] Store evaluator failures as typed error responses. Send a reply only for a completed or escalated request with both a response and a reply route — no automated test since the TS oracle removal.
- [ ] Mark model-produced question answers with `answeredBy: "supervisor"` — no automated test since the TS oracle removal.
- [ ] Do not send a reply for cancelled, preempted, or otherwise incomplete requests — no automated test since the TS oracle removal.

## Out of scope
- Extension lifecycle registration and request polling are tracked as separate Supervisor-session behavior.
- Live provider calls and user settings are not used by tests.
