# WARP access

A per-session flag that lets an agent's tool processes reach destinations that aso routes through the Cloudflare WARP interface (`CloudflareWARP`). pi-rust only stores the flag and makes it visible; Maintenance's appfw on aso enforces it by routing. There is no helper call in pi (unlike [local network](local-network.md) on agent-server). User decisions 2026-12-15 (relayed from aso session 01a2768c and Maintenance): add a per-session `warpAccess` flag, inherited exactly like local network, exposed in the attestation `active` reply next to `localNetwork`; "warpAccess defaults to OFF for new sessions. A missing field means off." Pi Desktop adds a "WARP access" menu entry next to "Local network" on top of the commands below.

## Requirements (approved 2026-12-15)

### Flag storage
- [x] The flag is off by default. It is stored in the control DB table `session_warp_access (session_path PRIMARY KEY, session_id, updated_at)`: a row means on, turning it off deletes the row. The table is additive (created on open) and does not bump the schema version. Every other storage rule (identity check, relocation, removal with the session, sub-agent inheritance at any depth but not forks, managed project rows and moves) is the shared [computer use](computer-use.md) rule set. Tests: `session_control_db::session_flags::*` (all four flags).

### Server commands
- [x] `{"type":"set_warp_access","sessionId":"…","enabled":true|false}` → `{}` and `{"type":"list_warp_access"}` → `{"sessions":[{"sessionId","sessionPath","updatedAt"}]}`, with the same validation, `session_updated` publication and restart persistence as `set_local_network`. `list_sessions` summaries carry `warpAccess: true` when the session's own row exists and omit the field otherwise. Test: `server_daemon::local_network::daemon_sets_lists_and_publishes_browser_use_and_warp_access`.
- [x] Both commands are local only: a hub-link client gets `not_allowed` before any session lookup. Test: `server_command::local_network_command_native::session_flag_commands_refuse_hub_link_clients`.

### Attestation
- [x] The `@pi-attest-<uid>` `known` reply for an `active` process carries `"warpAccess": <bool>`, the effective flag of the attested session. The `rootRef` reply carries `"warpAccess": <bool>` (the root session's own flag on this host; `false` for a foreign root) when its state is `active`, next to `localNetwork`. The field is omitted otherwise; a reader treats a missing field as off. Test: `server_attest::tests::attestation_reports_the_effective_local_network_and_warp_access_flags`.

For command results that report a refusal, see [Pi firewall diagnostics on aso](agent-session-detached-tools.md#pi-firewall-diagnostics-on-aso-req-5cdab53c). These diagnostics do not change WARP access.

### Enforcement
- [ ] aso (Maintenance, appfw): for a process attested to an active pi session, destinations routed through `CloudflareWARP` are allowed only when the rootRef `active` reply has `warpAccess: true`. Outside this repo.
