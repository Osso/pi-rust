# Foreman

A `foreman` is a local child agent that owns a goal until its parent closes it. The [agents-core runtime](agents-core-runtime.md) stores the spawn prompt as the child assignment.

## What it must do

- [x] Use the parent's prompt as the goal. The parent specifies scope, completion criteria and verification. Within that scope the foreman may push, merge, deploy and restart services. Existing permissions still apply.
- [x] Read `agents.foreman` in `settings.json` like other profiles. The default is fresh context, the parent's model and medium thinking. Example: `{"agents":{"foreman":{"model":"provider/model","thinkingLevel":"high","context":"fresh"}}}`.
- [x] Allow a foreman to spawn any ordinary profile asynchronously under its own ID. Its `explore` children are ordinary agents. Do not allow nested foremen. Other children retain the single read-only consultation limit.
- [x] Keep the foreman available after `end_turn`. It can wait for active children and answer their questions. Otherwise it must send evidence or a blocker with `contact_parent` before going idle. Child notifications and parent messages can start more work.
- [x] The parent ends the assignment with `close_agent`. Reporting completion does not close it.

## How it works

- [Agent lifecycle and mailbox](agents-core-runtime.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/`: spawn admission, tool registration, session construction, reporting and dispatch lifetime.
- `crates/pi-coding-agent-settings/src/core/settings_manager/values.rs`: default profile.
- `crates/pi-coding-agent-tools/src/core/system_prompt.rs`: parent guidance.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agents_core_runtime/{foreman_spawn,foreman_lifecycle,part_4}.rs`
- `crates/pi-coding-agent/tests/agents_core_session_factories/{part_1,part_2}.rs`
- `crates/pi-coding-agent-settings/src/core/settings_manager.rs`
- `crates/pi-coding-agent/tests/{system_prompt,sdk/part_2}.rs`

## Known gaps (current cycle)

None recorded.

## Out of scope

- Starting a foreman on a different host or by attaching a saved session. Remote workers run as main sessions, and manual attachment does not require a goal. Use local `spawn_agent` instead.
- AgentConfig policy changes belong to Maintenance.
