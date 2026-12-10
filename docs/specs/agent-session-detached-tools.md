# AgentSession detached tools

This spec covers frozen `packages/coding-agent/src/core/agent-session-detached-tools.ts` at pin `258073c32`. It defines headless tool auto-detach configuration, detached-job lifecycle-controller availability, and detached tool-call completion entries. See the [traceability map](../porting/traceability/agent-session-detached-tools.md) for Rust owners and proof.

## What it must do

- [x] Accept no auto-detach override when `PI_HEADLESS_TOOL_AUTO_DETACH_MS` is absent. Accept only positive safe integers when it is set, and use the frozen error text for invalid values.
- [x] Provide a detached-job lifecycle controller only when a multi-agent store, its persistence target, and a control database path are available.
- [x] Build a completion entry only for a terminal agent with an originating tool-call ID. Prefer the worker ID, then use the persisted result ID; include summary and error only when present.
- [x] Record the completion after an accepted runtime-mailbox message from that agent. Do not record a duplicate with the same agent and tool-call IDs.
- [x] Preserve the existing custom-entry type, property order, optional fields, and JSONL data when writing and reopening persisted sessions.
- [x] (2026-12-10, user-approved) A `host=<other machine>` bash call that is moved to the background on the remote tool worker notifies the calling session when it finishes: the remote host mails the caller's host, session and agent a plain-text system notice with the job ID, the outcome and the remote output path, as a local detached job notifies its owner session. Remote Pyrun `call_tool` never detaches and is out of scope. See [server](server.md) and [host relay](host-relay.md) for the `caller` field and the notice.

## How it works

- [Traceability and branch proof](../porting/traceability/agent-session-detached-tools.md).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — reads the auto-detach delay, creates the detached-job controller, builds completion data, and records it after mailbox acceptance.
- `crates/pi-coding-agent-data/src/core/tool_detach_registry.rs` — owns default and configured auto-detach timers.
- `crates/pi-coding-agent-tools/src/core/detached_job_runner.rs` — runs detached-job lifecycle operations.
- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — headless delay configuration and validation tests.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — controller availability, completion persistence, and de-duplication tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — configured delay and invalid fractional-delay error.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — `detached_completion_builder_requires_terminal_agent_and_prefers_worker_call` checks builder fields; `detached_completion_mail_is_persisted_once_with_exact_json` checks exact JSONL data and reopening after duplicate mailbox delivery. `detached_job_lifecycle_controller_requires_persistence_and_control_db` checks controller availability.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs` — default delay and registered-handle timer behavior.
- Reciprocal TypeScript execution is obsolete after the oracle-test removal (`5885d8c56`); the persisted format remains a contract.

## Known gaps (current cycle)

The completion test covers accepted duplicate messages, not the absence of a completion entry when a terminal sender's message fails before mailbox acceptance.

## Out of scope

Detached process recovery and lifecycle transitions are covered by the detached-job runner rows. The session-archive `/delete` confirmation remains owned by the extensions lane.
