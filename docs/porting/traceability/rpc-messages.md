# RPC message tool-call start times

Source: `packages/coding-agent/src/modes/rpc/rpc-messages.ts` (`30241e444`, common pin `293fea626`). Rust: `crates/pi-coding-agent/src/modes/rpc/rpc_messages.rs`.

| Source | Rust behavior and proof |
| --- | --- |
| `rpcMessages` | `get_messages` returns the conversation then `toolCallStarts` in the existing `RpcResponse` envelope. `rpc_mode_matches_the_pinned_typescript_source` compares the empty wire shape. |
| `toolCallStarts` | Collects borrowed message references from the current branch, then visits them root first. `rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts` checks append times and order. `rpc_tree_commands_restore_state_and_navigation` checks that an abandoned branch's tool call disappears. `tool_call_starts_keep_first_slot_last_duplicate_timestamp_and_null_for_invalid` checks duplicate and invalid timestamps. |

The 2026-12-12 change adapts `b8b2a9f53` to the split session manager. The [memory test](../../specs/rpc-mode.md) covers branch traversal in `get_messages`, not the cost of copying and serializing conversation messages.

Gap (approved JS object-prototype behavior): the special `__proto__` setter of the TS map is not reproduced for exotic call IDs.

**VERIFIED:** 57 current-pin RPC mode differentials pass, including append times for real tool calls and branch pruning; all 16 RPC wire-type cases pass.
