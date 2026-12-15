# Browser use

A per-session flag that lets an agent's tool processes drive the Browser daemon. pi server signs `verifier=browser` capability tokens ([capability signing](capability-signing.md)) only while the flag is on; `verifier=niri` stays gated by [computer use](computer-use.md) alone. User decision 2026-12-15 (relayed from aso session 01a2768c and Maintenance): "Separate browser flag", with the same inheritance as computer use. Pi Desktop adds a "Browser use" menu entry next to "Local network" on top of the commands below.

## Requirements (approved 2026-12-15)

### Flag storage
- [x] The flag is off by default (pending a user answer on the default; until then off, like computer use). It is stored in the control DB table `session_browser_use (session_path PRIMARY KEY, session_id, updated_at)`: a row means on, turning it off deletes the row. Every other storage rule (identity check, relocation, removal with the session, sub-agent inheritance at any depth but not forks, managed project rows and moves) is the shared [computer use](computer-use.md) rule set. Tests: `session_control_db::session_flags::*` (all four flags).

### Server commands
- [x] `{"type":"set_browser_use","sessionId":"…","enabled":true|false}` → `{}` and `{"type":"list_browser_use"}` → `{"sessions":[{"sessionId","sessionPath","updatedAt"}]}`, with the same validation, `session_updated` publication and persistence as `set_computer_use`. `list_sessions` summaries carry `browserUse: true` when the session's own row exists and omit the field otherwise. Test: `server_daemon::local_network::daemon_sets_lists_and_publishes_browser_use_and_warp_access`.
- [x] Both commands are local only: a hub-link client gets `not_allowed` before any session lookup. Test: `server_command::local_network_command_native::session_flag_commands_refuse_hub_link_clients`.

### Capability signing
- [x] A `browser` sign request is granted only when the requesting session's effective browser use flag is on, read at each request; otherwise `not_allowed` with `Browser use is off for session <id>`. Computer use does not grant it, and browser use does not grant `niri`. Test: `server_capability::tests::niri_follows_computer_use_and_browser_follows_browser_use`.
- [x] Remote tool sessions and remote children follow the computer use remote rule: the target host asks the originating host with `check_remote_computer_use` carrying `"capability":"browser_use"` (computer use sends `"capability":"computer_use"`; a frame without the field means computer use). The origin answers `{"enabled":true}` only when it holds the matching grant and the running origin session has the flag on; any other capability value is `invalid_request`. To turn browser use on for a remote tool session, turn it on for its originating session on the originating host; the tool session's own row is not consulted. Tests: `server_daemon::computer_use::origin_answers_browser_use_and_computer_use_separately_for_a_granted_target`, `server_daemon::hub_links::remote_tool_input_requires_both_grants_on_each_call`.
