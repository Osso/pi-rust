# AgentSettled event

The `agent_settled` event marks the end of one accepted AgentSession dispatch. An `agent_end` event can occur earlier, before retry, compaction, or queued follow-up work finishes. Frozen behavior is in `packages/coding-agent/src/core/agent-session.ts`; the [module trace](../porting/traceability/agent-session.md) maps its call site and proof.

## What it must do

- [x] Forward the public event unchanged in the RPC JSONL stream.
- [x] Emit one extension `agent_settled` event after retries, compaction retries, and queued continuations finish. Its payload has no `aborted` field. Poll the extension event once before notifying public listeners. Do not wait for an asynchronous extension handler to finish.
- [x] Emit one public session event with the exact shape `{"type":"agent_settled","aborted":boolean}` after dispatch cleanup. Set `aborted` when the dispatch was cancelled, or when there is no final error and the last assistant message has stop reason `aborted`.
- [x] Emit no settled event when a prompt is rejected before model dispatch. Do not emit one event for each retry or queued continuation.
- [x] When an RPC `new_session`, `switch_session`, `fork` or `clone` ends a running dispatch, write that dispatch's one event, with `aborted: true`, before the transition response. The outgoing session's listeners are removed by the transition, so the transition waits for the event after `abort` returns (QA r148 EEJ F1; `rpc_mode_wire_b/part_2.rs::rpc_session_transitions_end_the_running_turn_first`). Tool-initiated transitions do not wait.
- [x] A client that starts waiting during cleanup must still receive the public event before `AgentSession::wait_for_idle` returns. This includes an RPC transition after the dispatch has finished but before the extension's first poll has yielded to the public event. Do not cancel an already finished dispatch or wait for the extension to finish (2026-12-11, `agent_session/part_2.rs::waiting_for_idle_during_settlement_keeps_the_outgoing_listener_until_the_public_event`).
- [x] When manual compaction interrupts a running dispatch, the interrupted turn emits no event of its own. Idle waiters must wait for the public event across this handoff (`agent_session_manual_tool_compaction.rs::idle_wait_follows_the_interrupted_turn_into_manual_compaction`). Emit one event after the resumed turn, or with `aborted: true` after the replayed `agent_end` when the turn is not resumed (QA r144 EEA F1; `agent_session_manual_tool_compaction.rs::manual_compaction_during_a_running_tool_ends_the_tool_and_keeps_live_and_saved_history_equal` and `::failed_manual_compaction_ends_and_persists_the_aborted_turn`).

## How it works

- [Agent-session event trace](../porting/traceability/agent-session.md)
- [RPC mode contract](rpc-mode.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: session event, final dispatch boundary, and extension-event request.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: extension event payload, registration, and handler list.
- `crates/pi-coding-agent-tools/src/core/extensions/runner/emission.rs`: extension event dispatch.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode.rs`: unchanged generic session-event serialization.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/input.rs`: `end_running_dispatch`, which ends the outgoing dispatch before an RPC session transition.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_emits_agent_settled_after_agent_end`: exact public event after `agent_end`.
- `crates/pi-coding-agent/tests/agent_session.rs::thinking_timeout_delivers_agent_end_correction_exactly_once_before_recovery`: queued correction, one public event, extension/public ordering, non-blocking handler completion, and idle extension context.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b/part_2.rs::rpc_session_transitions_end_the_running_turn_first`: one `aborted: true` event before the `clone`, `new_session` and `switch_session` response.
- `crates/pi-coding-agent/tests/agent_session/part_1.rs::retry_events_agree_with_the_retry_state` (2027-01-02): a client can cancel a retry as soon as it gets `auto_retry_start`, and no retry is active any more on `auto_retry_end`.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_transition_settles_a_prompt_waiting_to_retry` (2026-12-11): a retry delay is part of the outgoing dispatch. Even after `agent_end`, send `auto_retry_end` with `success: false` and one `agent_settled` with `aborted: true` before the `new_session` response.
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs::idle_wait_follows_the_interrupted_turn_into_manual_compaction`: the idle waiter stays pending until compaction settles the interrupted dispatch.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_transition_ends_manual_compaction_that_interrupted_a_running_prompt`: cancel the pending summary and send one aborted settlement before switching.
- `crates/pi-coding-agent/tests/agent_session.rs::agent_settled_marks_provider_aborted_message`: aborted payload.
- `crates/pi-coding-agent/tests/agent_session.rs::agent_settled_reports_final_error_after_dispatch_cleanup`: accepted post-run failure, retained aborted assistant message, one public event with `aborted: false`, cleanup state, and returned error.
- `crates/pi-coding-agent/tests/agent_session.rs::prompt_rejects_unknown_slash_command`: no event for pre-dispatch rejection.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: exact empty extension-event wire shape.

## Out of scope

- TypeScript RPC client helpers such as `waitForIdle()` remain in their separate source row; this contract covers event emission and the server wire event.
