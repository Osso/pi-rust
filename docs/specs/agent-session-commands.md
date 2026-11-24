# Agent session commands

This spec covers the frozen `packages/coding-agent/src/core/agent-session-commands.ts` contract at pin `258073c32`: prompt-history recording, the internal `/model` command, and model/thinking access through a viewed-session command context. See the [traceability map](../porting/traceability/agent-session-commands.md) for Rust call paths and proof.

## What it must do

### Internal `/model`

- [x] Trim the argument and do nothing when it is empty. Use the non-empty scoped-model list when present; otherwise use available models. Resolve an exact model reference and report `Model not found or not authenticated: <reference>` when no model matches.
- [x] Report `No API key for <provider>/<model>` when the owning session's model setter returns false; do not change the active model.
- [x] Record the original handled command text in prompt history after command handling.

### Viewed-session command context

- [x] Read the viewed target's model, registry, scoped models, and thinking level when a target resolves; use the owning context when no target resolves.
- [x] Send model and thinking-level changes to the viewed target. After the viewed model setter resolves, report success even if its native callback returns false.

### History persistence

- [x] A prompt-history write failure does not fail the handled command; report the storage error to stderr.

## How it works

- [Traceability](../porting/traceability/agent-session-commands.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — registers `/model`, binds viewed-session resolution, records handled command history, and creates command contexts.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — provides the command-context model setter and viewed-session accessors.
- `crates/pi-coding-agent-storage/src/core/session_control_db/sessions.rs` — writes prompt-history entries.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_mutation_target.rs` — asserts `/model` success, empty and missing-model behavior, scoped-model authentication errors, viewed-target routing and fallback, history persistence, and best-effort history-write failure.

## Known gaps (current cycle)

None identified after the whole-module audit.

## Out of scope

JavaScript WeakMap garbage-collection timing is not observable through the native session API and is not reproduced.
