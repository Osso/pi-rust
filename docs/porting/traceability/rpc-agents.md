# `rpc-agents.ts` → `modes::rpc::rpc_mode`

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-agents.ts` at pin `4d836f6c5` in [source-lock.json](../source-lock.json).

| Frozen export | Native mapping | Proof |
|---|---|---|
| `RpcAgentControls` | Public `RpcAgentControls` in `rpc_mode.rs`; `run_rpc_mode(runtime, Some(controls))` gives RPC mode the shared store and server steering callback. | `rpc_agent_controls_accept_server_steering_and_a_shared_store` verifies the public controls and callback. |
| `isRpcAgentCommand` | `input::handle_command` recognizes the three exact command tags before the regular command dispatch. | `rpc_agent_commands_without_controls_match_frozen_errors` checks all three command tags against the pinned mode. |
| `forwardAgentUpdates` | `forward_agent_updates` subscribes to the store for the mode lifetime and emits the current snapshot envelope. | `rpc_agent_store_updates_emit_the_current_snapshot` checks the event record. |
| `get_agents` | `rpc_mode/agents.rs::list_agents_response` serializes the ordered store snapshots into `data.agents`. | `agent_commands_list_transcripts_and_route_steering` checks the returned id and display name. |
| `get_agent_messages` | `list_agent_messages_response` finds the snapshot, resolves compressed transcript paths, and uses `SessionManager::open_read_only` to return its messages. Missing transcript files return an empty list. Unknown IDs return `Unknown agent: <id>`. | `agent_commands_list_transcripts_and_route_steering` reads a real temporary JSONL transcript and checks its message; the same test checks the unknown-ID error. |
| `steer_agent` | `steer_agent` rejects an empty/whitespace message, calls the server callback with agent id, original message, and current session id, and returns the callback result as an RPC response. | `agent_commands_list_transcripts_and_route_steering` checks the response and exact callback arguments. |

When controls are absent, all three commands return the frozen error `Agents are unavailable in this session (started with --no-supervisor)`. The actual-source/native process differential proves this response. The native `RpcAgentControls` record requires a steering callback; it is the server's owned control object and preserves the API already used by the server lane.

The Rust command handler is in `crates/pi-coding-agent/src/modes/rpc/rpc_mode/agents.rs`; raw command recognition is in `rpc_mode/input.rs`. No new dependency was added.

## Re-pin 293fea626 (501de3e46, 24ea0bc42)
`RpcAgentControls` exposes optional `steer_multi_agent` and steering-wake callback. The RPC session subscription emits `steering_message_queued`, then invokes the wake callback; `main.rs` supplies the production control. Missing steer returns “Agent steering is unavailable”. `rpc_agent_store_updates_emit_the_current_snapshot` includes first appearance. `repin5_rpc_steering_wakes_real_wait_agent` and `repin5_rpc_steering_wakes_post_compaction_wait_with_restored_live_child` verify real daemon-worker steering: one persisted user message, no pending duplicate, and the child stays active.
