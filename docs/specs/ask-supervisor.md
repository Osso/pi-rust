# Ask supervisor tool

This tool requests advisory text without applying policy or runtime changes. [Module map](../porting/traceability/ask-supervisor.md).

## What it must do

- [x] Expose exact sequential schema/metadata, with question/context maxLength4000/8000.
- [x] Reject child runtimes.
- [x] Check standalone noSupervisor, child runtime, nonempty control path, then nonempty sender ID, in that order. Empty child ID alone is falsy.
- [x] Retain the sender guard: SessionManager.open loads a persisted empty header ID, although newSession rejects caller-supplied empty IDs.
- [x] Resolve project from context cwd and the default KB root. Request durable supervisor_advisory with original question, present context and sender/project IDs. A stop ends the wait at once with an error. The tool sends no updates.
- [x] Use the 900,000 ms timeout; preserve the “up to three minutes” prompt wording.
- [x] Return advisory answer in text/details. Reject error responses with their reason and other kinds with the exact invalid-advisory message. Preserve UTF-16 through tool boundaries.
- [x] Reuse Text, join text-only output and report native errors for incompatible retained components.

## How it works

- [Traceability and proof boundaries](../porting/traceability/ask-supervisor.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/ask_supervisor.rs`: tool contract and rendering.
- `crates/pi-coding-agent-tools/src/supervisor/client.rs`: existing durable request transport.
- `crates/pi-coding-agent-tools/src/supervisor/project_resolver.rs`: existing project lookup.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_coordination_tools.rs`: native schema limits, child-runtime rejection and registration metadata.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs::gap_ask_supervisor_early_guards`: standalone, child and control-path guard precedence.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs::gap_ask_supervisor_loaded_empty_session_id`: persisted empty ID and DB-path precedence.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs::gap_ask_supervisor_durable_advisory`: private KB resolution, durable payload, deadline, stop during the wait, no updates and literal advisory, error and invalid-kind results.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs::gap_ask_supervisor_render_text_and_component_errors`: visible text-only output, retained component and exact TypeError.

## Known gaps (current cycle)

None.

## Out of scope

- Shared client scheduling/lifecycle behavior remains covered by its own map.
- Shared runtime/storage/DB implementation changes require main approval.
- This verification cycle must not access live KB/providers/services; fixtures remain private and loopback-only.
