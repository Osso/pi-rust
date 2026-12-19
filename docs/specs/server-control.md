# Pi server control

A per-session capability that gates the Pi server control surface. User decision 2026-12-19 (relayed by Maintenance): "I think the pi server access itself like starting/stopping sessions, restarting the server itself and other settings should be gated". It uses the same storage and server command pattern as [computer use](computer-use.md); the table is `session_server_control` and the summary field is `serverControl`. Default is off for every session.

## Requirements

### Flag storage
- The flag is off by default. Its table is `session_server_control (session_path PRIMARY KEY, session_id, updated_at)`: a row means on, turning it off deletes the row. It is additive (created on open) and does not bump the schema version. Every storage rule from [computer use](computer-use.md) applies: identity check, relocation, removal with the session, sub-agent inheritance at any depth but not forks, managed project rows and moves.
- `{"type":"set_server_control","sessionId":"…","enabled":true|false}` and `{"type":"list_server_control"}` follow the same validation, `session_updated` publication and restart persistence as `set_local_network`. Both are local only: a hub-link client gets `not_allowed` before any session lookup. `list_sessions` summaries carry `serverControl: true` when the session's own row exists and omit the field otherwise.

### Peer identity
- On Linux the server classifies every `server.sock` peer from `SO_PEERCRED`: its pid and process start time are matched against live registered workers and recorded detached runners by the same ancestry rule as [session grants](session-grants.md#identity-pi-rust). The worker itself and every descendant (Pyrun, bash, tools, subprocesses) is that session. A peer that is not in any worker tree is a user client (Pi Desktop, TUI, CLI) and keeps full control.
- A peer inside any `piworker.slice/pi-worker-*.scope` or managed project `pi-project-*.scope` that cannot be mapped to a session is an unmapped agent: it fails closed for every control command and keeps only listings and messaging.
- Worker hub channels carry the source worker's session identity. The spoke link carries that identity in its `link_channel` envelope; hub forwarding carries it in `callerPeer`; the target server checks the grant in its own control DB. A session peer cannot open a hub link (`link_hello` is refused with `not_allowed`), and link channels without a peer identity are unmapped agents. Federation remains mailbox-only and never dispatches server commands.

### Default grant
- Each server host's control DB grants `server_control` to the Maintenance session `01a24373-fc92-7e5d-9919-3176a439b4aa` by default: one idempotent row using its local metadata path when present, otherwise a remote reference row for a spoke. A fresh install keeps this grant.

### Enforcement
- An agent peer without `server_control` is refused with `not_allowed` and message `Pi server control is off for session <id>` for: `start_session` (including `resumeSessionId`, `fork_session`, `clone_session`, `import_session`), `stop_session`, `restart_session` for another session, `attach_session` or `session_rpc` on another session (capabilities, model, thinking level and all control), capability flag changes of any session (including its own, so it cannot grant itself this flag), and every other mutating server command (server settings, grants, logins, devices, quotas, moves, rename/archive/delete, `session_grants`, `answer_question`). Unknown commands are refused by default.
- Allowed without the flag: `hello`, read-only listings (`list_*`), messaging (`send_session_message`; mailbox and `send_agent_message` do not use the control surface), `detach_session`, self operations (`attach_session`/`session_rpc`/`restart_session` on its own session), and starting, attaching, controlling, stopping or grant-storing for its own child agents and tool sessions (fresh `start_session` with `parent` or `toolSession`/`caller` naming the peer).
- In-process session switches (`pi.sessions.resume` and the `resume_session` tool) ask the daemon over the private worker pipe (`worker_request` method `server_control`) and are refused with `Pi server control is off for this session` unless the session's effective flag is on. Self-restart (`pi.restart`, `restart_self`) stays ungated.
- The current server has no RPC to restart the pi server process or change its settings file; those remain outside the server socket. Every mutating server command that does exist is gated by the default-deny rule above.

## Tests
- `crates/pi-coding-agent/tests/server_daemon/server_control.rs`: a session without the grant connected directly to `server.sock` is refused for `start_session`, `stop_session`, flag changes, self-grant and attaching another session; `list_sessions` and `send_session_message` are not refused; `resume_session` reports the worker-path refusal; with the grant the same calls succeed; a hub-forwarded command is checked against the target host's own control DB; a hub-forwarded tool-session start and attach needs only its caller, not `server_control`. `server_control_db::session_flags` covers all six flags.
