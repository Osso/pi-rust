# Session statistics

Session statistics report the current Agent messages, not all persisted history.

- [x] Count user, assistant, and tool-result messages, assistant tool calls, and all current messages.
- [x] Report token totals and cost for the tested empty and one-assistant sessions.
- [ ] Sum input, output, cache reads, cache writes, and cost from assistant usage only.
  The native RPC test does not check aggregation over multiple assistant messages or nonzero cost.
- [ ] After tree navigation, report statistics for the selected branch immediately and keep the
  persisted history intact. No native test checks statistics across a branch change.
- [x] Omit the session file for an in-memory session.
- [x] Report the file for a persisted session, the session ID, and context usage.

[Traceability](../porting/traceability/agent-session.md).
`crates/pi-coding-agent/tests/agent_session.rs::session_stats_count_messages_tools_and_usage`
asserts message and tool-call counts and the omission of the in-memory session file.
`crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_mode_command_matrix` checks native RPC
output before and after a prompt, including tool-result counts, token totals, cost, session file
and ID, and context usage.
`crates/pi-coding-agent/tests/agent_session.rs::navigate_tree_moves_leaf_and_returns_editor_text`
checks navigation, not the resulting statistics.
