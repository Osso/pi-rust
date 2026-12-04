# RPC message tool-call start times

Source: `packages/coding-agent/src/modes/rpc/rpc-messages.ts` (`30241e444`, common pin `293fea626`). Rust: `crates/pi-coding-agent/src/modes/rpc/rpc_messages.rs`.

| Source | Rust behavior and proof |
| --- | --- |
| `rpcMessages` | `get_messages` returns the conversation then `toolCallStarts` in the existing `RpcResponse` envelope. `rpc_mode_matches_the_pinned_typescript_source` compares the empty wire shape. |
| `toolCallStarts` | Walks the current leaf branch in order, ignores non-assistant entries and non-tool blocks, uses the assistant entry's append time, and overwrites repeated IDs. Invalid dates serialize as `null`. `rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts` compares the two process responses and checks both clocks against the respective persisted timestamps. `rpc_tree_commands_match_frozen_state_and_navigation` checks that an abandoned branch's tool call disappears. |

## Explicit TypeScript delta: attach during streaming

Approved TypeScript delta: `7c1b808690eca95ef1c4967cfc1fff90b0283238`. The frozen pin in [`source-lock.json`](../source-lock.json) is unchanged. This post-pin wire delta is not frozen parity: the daemon sends `includeStreaming: true` on its attach `get_messages`, and the worker adds `data.streamingMessage` only when that flag is literal `true` and an assistant message is in progress. The worker captures the committed `messages` and the separate partial under one agent state lock. It does not append the partial or change `toolCallStarts`. Commands without literal `true` keep the frozen response and do not read the partial.

Native process coverage: `server_daemon::attach_snapshots_only_the_in_progress_assistant_separately`. See the [daemon attach boundary](server-command.md#explicit-typescript-delta-attach-during-streaming) for replay. Cross-runtime proof for this delta is separate from the frozen comparisons below.

Gap (approved JS object-prototype behavior): the special `__proto__` setter of the TS map is not reproduced for exotic call IDs.

**VERIFIED:** 57 current-pin RPC mode differentials pass, including append times for real tool calls and branch pruning; all 16 RPC wire-type cases pass.
