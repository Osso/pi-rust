# AgentSession detached tools

This spec covers frozen `packages/coding-agent/src/core/agent-session-detached-tools.ts` at pin `258073c32`. It defines headless tool auto-detach configuration, detached-job lifecycle-controller availability, and detached tool-call completion entries. See the [traceability map](../porting/traceability/agent-session-detached-tools.md) for Rust owners and proof.

## What it must do

- [ ] Accept no auto-detach override when `PI_HEADLESS_TOOL_AUTO_DETACH_MS` is absent. Accept only positive safe integers when it is set, and use the frozen error text for invalid values.
- [ ] Provide a detached-job lifecycle controller only when a multi-agent store, its persistence target, and a control database path are available.
- [ ] Build a completion entry only for a terminal agent with an originating tool-call ID. Prefer the worker ID, then use the persisted result ID; include summary and error only when present.
- [ ] Record the completion after an accepted runtime-mailbox message from that agent. Do not record a duplicate with the same agent and tool-call IDs.
- [ ] Preserve the frozen custom-entry type, property order, optional fields, and JSONL data in both TypeScript-to-Rust and Rust-to-TypeScript reads.

## How it works

- [Traceability and branch proof](../porting/traceability/agent-session-detached-tools.md).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — reads the auto-detach delay, creates the detached-job controller, builds completion data, and records it after mailbox acceptance.
- `crates/pi-coding-agent-data/src/core/tool_detach_registry.rs` — owns default and configured auto-detach timers.
- `crates/pi-coding-agent-tools/src/core/detached_job_runner.rs` — runs detached-job lifecycle operations.
- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — headless delay configuration and validation tests.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — controller availability, completion persistence, and de-duplication tests.
- `oracle/agent-session-detached-tools-oracle.ts` — reads and writes the frozen completion-entry JSONL fixture.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — configured delay and invalid fractional-delay error.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — completion property order, reciprocal JSONL reads, and one entry for duplicate completion messages.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs` — default delay and registered-handle timer behavior.
- Locked-source `packages/coding-agent/test/detached-tool-call-completion-entry.test.ts` and `packages/coding-agent/test/suite/headless-pi.test.ts` — frozen builder and parent/caller completion behavior.

## Known gaps (current cycle)

- [ ] Run the focused Rust tests and confirm both JSONL directions before closing this row.

## Out of scope

Detached process recovery and lifecycle transitions are covered by the detached-job runner rows. The session-archive `/delete` confirmation remains owned by the extensions lane.
