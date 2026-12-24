# Muse bridge (native)

User decision 2026-12-16: implement; expose Muse only as a manual `/model` choice. No agent route.

## Goal

Pi-rust can use Meta Muse models on the user's Muse Code subscription. Pi keeps its own
agent loop, system prompt, tools, compaction and session tree. Muse Code is only the
authenticated model transport.

Meta accepts a subscription credential only from the Muse Code client (`403
client_attestation_denied` otherwise), so requests must go through the `muse` binary.
cliproxy cannot serve this route.

## Facts verified on Muse Code 1.5.0 (1.5.0-R11039.1), agent-server, real plan, 2026-12-16

Evidence: Muse session logs `~/.local/share/muse/sessions/2026/12/16/*/session.jsonl`,
event `model_request_configured`. Test configs: `/tmp/claude/muse-xdg{,2,3}/muse/settings.json`.

- VERIFIED: `run.system_prompt` replaces Muse's prompt (`base_instructions_source: settings`).
  The model obeyed it ("end with KIWI" → `ECHO:hi KIWI`).
- VERIFIED: `run.toolset` must list exact names. `mcp__pi__*` → `invalid run configuration:
  unknown tool ...`. Exact `["mcp__pi__probe_echo"]` → `active_tools` is only that tool.
  `[]` → no tools.
- VERIFIED: MCP tool names are `mcp__<server>__<tool>`.
- VERIFIED: MCP servers from settings load only in a trusted workspace. Without
  `--trust-workspace` the tool list has no MCP tools, and Muse prints that project MCP
  servers are not loaded. With `--trust-workspace`, the stdio MCP server loaded and the call
  returned `ECHO:hi`.
- VERIFIED: these settings remove Muse's extras. Remaining context is about 2.3k characters
  (workspace_identity, security_mode, workflow_availability_off, memory_snapshot), with 0
  reminder agents:
  - `run.workflow_trigger_mode: "off"`
  - `run.context_usage_message_enabled: false`
  - `run.context_slimming: {meta_context_note_enabled: false, session_identity_enabled: false}`
  - `runtime_capabilities["plugin:tbh-reminders:reminder:<r>"].enabled = false`, for r in
    goal-reminder, verify-reminder, skill-reminder, todo-reminder, memory, scope-reminder
  - `skills.activation` set to all-off. Build it from `muse skills list --json`
    (scope → path → "off"); 29 skills here.
  - `context: {foreign_personal_rules: false, foreign_personal_skills: false}`
- VERIFIED: a private `XDG_CONFIG_HOME` with `muse/settings.json`, plus a symlink
  `muse/auth.json` → `~/.config/muse/auth.json`, keeps the subscription login.
- VERIFIED: `muse usage` reports `Tier`, a 5h `Window` and `Weekly` (% used and reset time).
- VERIFIED: MSP `session/start` and `turn/start` use UUIDv7 `commandId` values. The model
  request groups MCP functions under namespace `mcp__pi`.
- Not tested on 1.5.0: `muse serve` MSP steer/fork, the raw log, and keeping a tool call
  open for minutes. Reference implementation (TypeScript, written for 1.4.14):
  `github.com/jkeskikangas/pi-muse-subscription`, scanned copy at
  `/home/osso/Repos/pi-muse-subscription`. Its host tests fail on 1.5.0 only because of the
  wildcard toolset and the missing workspace trust.

## Requirements

1. Provider `muse` (native user extension, modelled on `claude_bridge`). It runs one
   `muse serve` process per Pi conversation over stdio (MSP):
   `--contributor-mode off --disable-request-user-input`, workspace trusted.
2. Each process gets its own config directory with the settings above:
   `run.system_prompt` = Pi's system prompt, and `run.toolset` = `mcp__pi__<name>` for each
   active Pi tool.
3. Environment: remove `META_API_KEY` (it overrides the login and switches billing to
   pay-as-you-go). Set `MUSE_NO_AUTO_UPDATE=1`.
4. Pi's tools reach Muse through one MCP server `pi`: loopback streamable HTTP, bearer token
   passed in as `${PI_MUSE_MCP_AUTH}`, `tool_timeout_sec` very large.
   - When Muse calls a tool, the bridge keeps that call open and gives the tool call to Pi's
     agent loop.
   - Pi runs the tool. Its result answers the open call by call id, and Muse continues the
     same turn.
   - Same pattern as `claude_bridge` `mcp_response_frame`.
5. Muse's own compaction stays off (soft/hard threshold 0.99/0.995). Pi compacts first.
6. Models: Muse's catalog for the logged-in plan (e.g. `muse-spark-1.3`). Sessions share the
   last report in `muse-catalog.json` in the user agent directory for 24 hours, because Muse
   needs about 0.4 s to report it. Delete the file to read a changed plan at once. Map Pi
   thinking levels to Muse reasoning efforts (off→none … max).
7. Usage: show `muse usage` 5h and weekly % in the footer. Cost is 0 (flat-rate plan).
8. Settings: `museBin` (default `~/.local/bin/muse`), `maxSessions`, `idleMinutes`. A project
   must not be able to choose the binary or turn on contributor mode. Read only the user agent
   directory's `muse.json`. `museBin` is absolute. Defaults: 4 sessions, 30 idle minutes.
9. Scope: manual `/model` choice only. No agent route, no cliproxy entry. Do not pick Muse
   automatically from the scoped or available models. `/model` → Tab → all shows the catalog.
10. Out of scope for v1: resuming or forking Muse sessions after abort, branch change or
    restart. A new Muse session starts instead, with the earlier conversation sent as text
    in a `<conversation_history>` block. If `agent_end` leaves a tool call open (for example,
    `end_turn`), close that conversation's Muse host without another model request. Use the
    same fresh-session history path for the next user message.

## Tests

- Offline: real `muse serve` against a fake Meta endpoint (`--base-url` or settings overlay).
  Assert that the request carries Pi's prompt, only Pi's tools (exact names), and no
  reminder agents (only the static `workspace-identity` and `memory-snapshot` sources
  are allowed in `<system-reminder>` tags); that a tool call that stays open completes with Pi's result in the same turn;
  and that a request with no tools runs with `toolset: []`. After `end_turn`, check for
  no hidden request and verify the next request includes both history and new user input.
- Live smoke (one prompt on the real plan): use Pi `--mode json --tools read --model
  muse/muse-spark-1.3` on a temporary text fixture. The `read` result and assistant text must
  equal the fixture. Run this through the CLI, not Cargo's network-isolated test binaries.

## Risks

- Meta Model API terms §3.2 restrict the subscription credential to Muse Code's harness. This
  use could lead to account suspension. The user accepted this risk.
- The settings keys used above are not documented and can change in a Muse update.
  `MUSE_NO_AUTO_UPDATE=1` pins the version. Re-run the offline test after each upgrade.

- [x] 2026-12-16: `muse serve` runs with `--preset empty`, which drops the memory-snapshot and workflow-choice context. Muse 1.5.0 has no setting that removes the workspace-identity block. It was probed with `-c` keys, `context_slimming` fields, presets and trust/sandbox flags, so it stays. `muse_offline_real_serve` asserts it is the only `<system-reminder>` source.
- [x] Hyphenated Pi tool names such as `browser-cli` work. Without `--preset empty`, Muse 1.5.0 rejects `mcp__pi__browser-cli` as an unknown tool. With it, Muse exposes the tool as `browser_cli`, and calls still reach Pi as `browser-cli`. `muse_offline_real_serve` uses `browser-cli` (2026-12-16 aso report).
