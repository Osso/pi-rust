# Agent session commands

This spec covers the internal `/model` command, viewed-session command contexts, and slash validation before steering or follow-up queueing. The command module is frozen at pin `258073c32`; queued-command validation follows the `agent-session.ts` delta at `e731bb033`. See the [traceability map](../porting/traceability/agent-session-commands.md) and [AgentSession proof](../porting/traceability/agent-session.md).

## What it must do

### Internal `/model`

- [x] Trim the argument and do nothing when it is empty. Use the non-empty scoped-model list when present; otherwise use available models. Resolve an exact model reference and report `Model not found or not authenticated: <reference>` when no model matches.
- [x] Report `No API key for <provider>/<model>` when the owning session's model setter returns false; do not change the active model.
- [x] Record the original handled command text in prompt history after command handling.

### Queued slash input

- [x] Reject unknown slash commands in `steer` and `followUp` before queueing or starting a provider turn; preserve existing extension-command rejection.
- [x] Input whose first word after the leading `/` contains another `/` (an absolute path, such as a pasted clipboard image path) is a normal prompt in `prompt`, `steer`, `followUp` and the interactive editor; `/madeup` and other single-segment unknown names are still rejected (Supervisor-approved 2026-12-08).

### Viewed-session command context

- [x] Read the viewed target's model, registry, scoped models, and thinking level when a target resolves; use the owning context when no target resolves.
- [x] Send model and thinking-level changes to the viewed target. After the viewed model setter resolves, report success even if its native callback returns false.

### History persistence

- [x] A prompt-history write failure does not fail the handled command; report the storage error to stderr.

## How it works

- [Traceability](../porting/traceability/agent-session-commands.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — registers `/model`, binds viewed-session resolution, records handled command history, and creates command contexts.
- `crates/pi-coding-agent-tools/src/core/extensions/types/context.rs` — provides the command-context model setter and viewed-session accessors.
- `crates/pi-coding-agent-storage/src/core/session_control_db/sessions/messages.rs` — writes prompt-history entries.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_mutation_target.rs` — asserts `/model` success, empty and missing-model behavior, scoped-model authentication errors, viewed-target routing and fallback, history persistence, and best-effort history-write failure.
- `crates/pi-coding-agent/tests/agent_session.rs` — asserts unknown slash commands fail before `steer` or `follow_up` changes the queue or calls the provider.
- `crates/pi-coding-agent/tests/agent_session.rs::input_starting_with_an_absolute_path_is_a_prompt_not_a_command` and `interactive_mode/ui_tests.rs::submitted_absolute_path_is_sent_as_a_prompt` — path-like input is a prompt.

## Known gaps (current cycle)

None identified after the whole-module audit.

## Out of scope

JavaScript WeakMap garbage-collection timing is not observable through the native session API and is not reproduced.
