# RPC message tool-call start times

Rust: `crates/pi-coding-agent/src/modes/rpc/rpc_messages.rs`. `4bc6567ec` adapts `b8b2a9f53` to the split session manager. See the [RPC mode spec](../../specs/rpc-mode.md).

| Behavior | Rust test coverage |
| --- | --- |
| `get_messages` returns `messages` followed by `toolCallStarts` in the RPC response's `data` object. | `rpc_mode_command_matrix` checks the empty response against a native JSONL fixture. |
| `toolCallStarts` collects active-branch record references and visits them root first. It borrows typed messages and decodes imported records one at a time. Only assistant tool-call blocks contribute; a call without a result is listed only while it runs. | `rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts` checks values against entry timestamps from `get_entries` and checks key order. `rpc_get_messages_lists_only_started_tool_calls` checks waiting, running and finished calls. `rpc_tree_commands_restore_state_and_navigation` checks that an abandoned branch's tool call disappears. |
| A repeated ID keeps its first insertion position and uses the timestamp of its last occurrence in branch order. An invalid append timestamp yields `null`. | `tool_call_starts_keep_first_slot_last_duplicate_timestamp_and_null_for_invalid` checks exact serialized output. |
| Computing append times does not retain all decoded messages from a reopened transcript. | `reopened_tool_starts_bound_decoded_message_scratch` measures just the timestamps and checks the resulting map. It excludes loading the transcript, building the conversation and serializing the response. |
| Reply construction does not copy unrelated custom payloads. | `rpc_messages_bounds_scratch_for_non_conversation_branch_entries` checks Linux peak RSS growth in a separate test process with an empty conversation. It does not measure nonempty conversation processing or final JSON serialization. |

Historical compatibility exception: Rust does not reproduce the retired TypeScript map's special `__proto__` setter for that call ID.
