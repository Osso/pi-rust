# AgentSettled event

The `agent_settled` event marks the end of one accepted AgentSession dispatch. An `agent_end` event can occur earlier, before retry, compaction, or queued follow-up work finishes. Frozen behavior is in `packages/coding-agent/src/core/agent-session.ts`; the [module trace](../porting/traceability/agent-session.md) maps its call site and proof.

## What it must do

- [x] Emit one extension `agent_settled` event after retries, compaction retries, and queued continuations finish. Its payload has no `aborted` field. Start dispatch before the public session event and do not wait for extension handlers to finish.
- [x] Emit one public session event with the exact shape `{"type":"agent_settled","aborted":boolean}` after dispatch cleanup. Set `aborted` when the dispatch was cancelled, or when there is no final error and the last assistant message has stop reason `aborted`.
- [x] Emit no settled event when a prompt is rejected before model dispatch. Do not emit one event for each retry or queued continuation.
- [x] Forward the public event unchanged in the RPC JSONL stream.

## How it works

- [Agent-session event trace](../porting/traceability/agent-session.md)
- [RPC mode contract](rpc-mode.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: session event, final dispatch boundary, and extension-event request.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: extension event payload, registration, and handler list.
- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs`: extension event dispatch.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode.rs`: unchanged generic session-event serialization.

## Tests asserting this spec

- `packages/coding-agent/test/suite/agent-settled.test.ts` and `agent-session-retry-events.test.ts`: frozen payload, retry/follow-up boundary, cancellation, and pre-dispatch rejection.
- `crates/pi-coding-agent/tests/agent_session.rs`: recovery with a queued correction; one public event; extension handler start before the public event; non-blocking handler completion; idle extension context; aborted and pre-dispatch cases.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: exact empty extension-event wire shape.
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs`: frozen/native RPC event payload.

## Known gaps (current cycle)

- The full `agent_session` target reported 93 passed, 8 failed, and 2 ignored. The failures were in idle/manual compaction, settings, quota fallback, and tree-navigation cases; no baseline comparison was made. The AgentSettled-specific tests passed.

## Out of scope

- TypeScript RPC client helpers such as `waitForIdle()` remain in their separate source row; this contract covers event emission and the server wire event.
