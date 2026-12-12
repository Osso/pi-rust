# Active agents in server summaries

[Server contract](../../specs/server.md) · `crates/pi-coding-agent/src/cli/server_session_agents.rs`

`read_active_session_agents` groups nonterminal agents by live session path, then orders them by creation time and ID. `ActiveAgentRow` supplies the activity, nullable parent and optional model. The server uses this lookup for session summaries and move eligibility.

`session_control_db/schema.rs` creates a partial index on session path for the same valid, nonterminal records as `ACTIVE_AGENTS_SQL`. New and existing databases receive it through the normal idempotent schema initialization. The index does not change any row format or require a version change.

- `server_daemon::slow_update_poll::active_agent_polls_do_not_reread_terminal_history` opens a populated v15 fixture, checks order and filtering, changes a running agent to completed and measures logical reads on the next poll.
- `server_daemon::session_admin::daemon_lists_and_pushes_active_agents_then_omits_terminal_agents` checks list output and real daemon updates.
