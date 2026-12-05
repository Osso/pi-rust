# Agent-session thinking events

Thinking-level selection starts event dispatch synchronously. See the [module trace](../porting/traceability/agent-session.md).

## What it must do



## How it works

- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: initial event poll and pending dispatch.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/effort/mod.rs`: unchanged consumer.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_commands.rs::effort_thinking_level_ultra_reactivates_proactive` — tests the effort listener, but not the setter's timing.

## Known gaps (current cycle)

- [ ] Start a thinking-level listener inline before the setter returns — no automated test since the TS oracle removal.
- [ ] Retain and execute an asynchronous listener remainder after its first pending await — no automated test since the TS oracle removal.
- [ ] Activating ultra must let the actual effort extension persist proactive mode, restore delegation tools and update status before the setter returns — no automated test since the TS oracle removal.

## Out of scope

No executor is introduced for unsupported out-of-runtime embeddings. A pending remainder without Tokio is an explicit error, not a silent drop. Independent runtime/microtask interleavings remain under the repository gap policy.
