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
- `crates/pi-coding-agent/tests/agent_session.rs::thinking_timeout_delivers_agent_end_correction_exactly_once_before_recovery`: queued correction, one public event, extension/public ordering, non-blocking handler completion, and idle extension context.
- `crates/pi-coding-agent/tests/agent_session.rs::agent_settled_marks_provider_aborted_message`: aborted payload.
- `crates/pi-coding-agent/tests/agent_session.rs::agent_settled_reports_final_error_after_dispatch_cleanup`: accepted post-run failure, retained aborted assistant message, one public event with `aborted: false`, cleanup state, and returned error.
- `crates/pi-coding-agent/tests/agent_session.rs::prompt_rejects_unknown_slash_command`: no event for pre-dispatch rejection.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: exact empty extension-event wire shape.
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs`: frozen/native RPC event payload.
- `crates/pi-coding-agent/tests/server_remote/turn_activity.rs::turn_activity_delta_goal_continuation_keeps_one_busy_interval`: a live server worker runs a mission's automatic continuation, with `agent_end` followed by another `agent_start`, not `agent_settled`. The final settle and unchanged busy interval are observable in [server summaries](server.md).

## Known gaps (current cycle)

None. The accepted-dispatch final-error path now has a focused native test.

## Out of scope

- TypeScript RPC client helpers such as `waitForIdle()` remain in their separate source row; this contract covers event emission and the server wire event.
