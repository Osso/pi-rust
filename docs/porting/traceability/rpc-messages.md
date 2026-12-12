# RPC message tool-call start times

Rust: `crates/pi-coding-agent/src/modes/rpc/rpc_messages.rs`. `4bc6567ec` adapts `b8b2a9f53` to the split session manager. See the [RPC mode spec](../../specs/rpc-mode.md).

| Behavior | Rust test coverage |
| --- | --- |
| `get_messages` returns `messages` followed by `toolCallStarts` in the RPC response's `data` object. | `rpc_mode_command_matrix` checks the empty response against a native JSONL fixture. |
| `toolCallStarts` borrows message entries from the active branch and visits them root first. Only assistant tool-call blocks contribute. | `rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts` checks values against entry timestamps from `get_entries` and checks key order. `rpc_tree_commands_restore_state_and_navigation` checks that an abandoned branch's tool call disappears. |
| A repeated ID keeps its first insertion position and uses the timestamp of its last occurrence in branch order. An invalid append timestamp yields `null`. | `tool_call_starts_keep_first_slot_last_duplicate_timestamp_and_null_for_invalid` checks exact serialized output. |
| Reply construction does not copy unrelated custom payloads. | `rpc_messages_bounds_scratch_for_non_conversation_branch_entries` checks Linux peak RSS growth in a separate test process with an empty conversation. It does not measure nonempty conversation processing or final JSON serialization. |

Historical compatibility exception: Rust does not reproduce the retired TypeScript map's special `__proto__` setter for that call ID.
