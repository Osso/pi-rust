# RPC message tool-call start times

Source: `packages/coding-agent/src/modes/rpc/rpc-messages.ts` (`30241e444`, common pin `293fea626`). Rust: `crates/pi-coding-agent/src/modes/rpc/rpc_messages.rs`.

| Source | Rust behavior and proof |
| --- | --- |
| `rpcMessages` | `get_messages` returns the conversation then `toolCallStarts` in the existing `RpcResponse` envelope. `rpc_mode_matches_the_pinned_typescript_source` compares the empty wire shape. |
| `toolCallStarts` | Reads the current leaf branch in root-first order without copying each entry. Ignores non-assistant entries and non-tool blocks, uses the assistant entry's append time, and overwrites repeated IDs. Invalid dates serialize as `null`. `rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts` compares the two process responses and checks both clocks against the respective persisted timestamps. `rpc_tree_commands_match_frozen_state_and_navigation` checks that an abandoned branch's tool call disappears. |

Gap (approved JS object-prototype behavior): the special `__proto__` setter of the TS map is not reproduced for exotic call IDs.

**VERIFIED:** 57 current-pin RPC mode differentials pass, including append times for real tool calls and branch pruning; all 16 RPC wire-type cases pass.
