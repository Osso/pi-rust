# Session statistics

Session statistics report the current Agent messages, not all persisted history.

- [x] Count user, assistant, and tool-result messages, assistant tool calls, and all current messages without copying message payloads.
- [x] Report token totals and cost for the tested empty and one-assistant sessions.
- [x] Sum input, output, cache reads, cache writes, and cost from assistant usage only.
- [x] After tree navigation, report statistics for the selected branch immediately and keep the
  persisted history intact.
- [x] Omit the session file for an in-memory session.
- [x] Report the file for a persisted session, the session ID, and context usage.

[Traceability](../porting/traceability/agent-session.md).

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session/part_4.rs::context_usage_reads_the_anchor_without_copying_history`
  — Linux peak memory for statistics and context usage with eight large user messages.

- `crates/pi-coding-agent/tests/agent_session.rs::session_stats_count_messages_tools_and_usage`
  — message and tool-call counts; omission of the in-memory session file.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_mode_command_matrix`
  — RPC statistics before and after a prompt, including the session file, ID, and context usage.
- `crates/pi-coding-agent/tests/agent_session.rs::session_stats_sum_usage_and_cost_across_assistant_replies`
  — each token total and cost across two replies alongside user messages and tool results.
- `crates/pi-coding-agent/tests/agent_session.rs::session_stats_follow_tree_navigation_without_erasing_saved_history`
  — statistics immediately after selecting each of two branches, with both branches present in the reopened session.
