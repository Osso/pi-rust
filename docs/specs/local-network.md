# Local network

A per-session flag lets an agent's tool processes reach local network addresses. Enforcement is outside pi-rust: the kernel/firewall and appfw decide, through host helpers, from the attested flag. This spec covers only the flag and making it visible. Off: every connection to a local network address is refused, with no dialog. On: all private and link-local addresses on all ports are allowed, with no dialog. Internet access does not change. User decision 2026-12-15: "add "local network access" as a per-session capability, similar to computer use"; "It is off by default and is turned on from the Pi Desktop right-click menu"; "Sub-agents use the flag of their main session at any depth, in the same way as computer use"; "Off: every connection to a local network address is refused, with no dialog"; "On: all private and link-local addresses on all ports are allowed, with no dialog"; "Internet access does not change"; "Enforcement is outside this slice. It happens in the kernel/firewall through host helpers and appfw. This slice provides the pi-rust flag and makes it visible." Pi Desktop adds the menu entry on top of the commands below. See [Computer use](computer-use.md) for the template.

## Requirements (approved 2026-12-15)

### Flag storage
- [x] The flag is off by default. It is stored in the control DB table `session_local_network (session_path PRIMARY KEY, session_id, updated_at)`: a row means on, turning it off deletes the row. The table is additive (created with `CREATE TABLE IF NOT EXISTS` on open) and does not bump the schema version. For an ordinary session, setting it needs the session's metadata row with the same ID. Tests: `session_control_db::local_network::local_network_needs_the_sessions_identity`, `session_control_db::local_network::a_database_without_the_local_network_table_gains_it_on_open`.
- [x] The row follows a session relocation (archive, unarchive) and is removed with the session (metadata removal, delete, empty-session cleanup). Cross-host move, fork and clone do not carry it. Test: `session_control_db::local_network::local_network_follows_relocation_and_is_removed_with_the_session`.
- [x] A session's effective flag is its own row or the row of any session it is a sub-agent of (`is_subagent` with `parent_session_path`, at any depth). A fork's `parent_session_path` does not count. Test: `session_control_db::local_network::local_network_of_a_main_session_reaches_its_subagents_at_any_depth_but_not_forks`.
- [x] For a managed project session, the host daemon keeps the flag in the host control DB under the validated managed session path and ID. On a same-host project move or restore, transfer the prior archived flag to the validated managed identity only when the session ID matches. Do not apply the archived flag again after transfer. Test: `session_control_db::local_network::project_local_network_moves_only_from_an_archived_row_with_the_same_id`.

### Server commands
- [x] `{"type":"set_local_network","sessionId":"…","enabled":true|false}` → `{}`. The session must be listed by `list_sessions` (`not_found` otherwise); `enabled` must be a boolean (`invalid_request`). After the change the server publishes its normal `session_updated` event for the session. `{"type":"list_local_network"}` → `{"sessions":[{"sessionId","sessionPath","updatedAt"}]}` (own rows only). `list_sessions` summaries carry `localNetwork: true` when the session's own row exists and omit the field otherwise. The flag survives a server restart. Test: `server_daemon::local_network::daemon_sets_lists_and_publishes_local_network_across_restarts`.
- [x] Both commands are local only: a client connected through the hub link gets `not_allowed` before any session lookup. Test: `server_command::local_network_command_native::local_network_commands_refuse_hub_link_clients`.

### Attestation
- [x] The `@pi-attest-<uid>` reply for a known process whose state is `active` carries `"localNetwork": <bool>`, the effective flag of the attested session. The `rootRef` reply carries `"localNetwork": <bool>` (the root session's own flag on this host; `false` for a foreign root) when its state is `active`. The field is omitted otherwise. Test: `server_attest::tests::attestation_reports_the_effective_local_network_flag_of_the_attested_session`.

### Enforcement (outside pi-rust)
- [ ] Managed project worker scopes on agent-server get systemd `IPAddressDeny` for `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `100.64.0.0/10`, `fc00::/7` and `fe80::/10` while the flag is off, and a root helper changes the live scope on toggle (Maintenance owns this).
- [ ] On aso, appfw uses the attested flag and shows no dialog for these ranges.

## Open

- Loopback and remote origins are pending user answers. This spec does not decide them: whether loopback follows the off/on rule, and how the flag applies to `host=` tool calls and hub-dispatched children whose session lives on another host.
