# Ask supervisor tool

This tool requests advisory text without applying policy or runtime changes. [Module map](../porting/traceability/ask-supervisor.md).

## What it must do

- [x] Expose exact sequential schema/metadata, with question/context maxLength4000/8000.
- [x] Reject child runtimes.

## How it works

- [Traceability and proof boundaries](../porting/traceability/ask-supervisor.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/ask_supervisor.rs`: tool contract and rendering.
- `crates/pi-coding-agent-tools/src/supervisor/client.rs`: existing durable request transport.
- `crates/pi-coding-agent-tools/src/supervisor/project_resolver.rs`: existing project lookup.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_coordination_tools.rs`: native schema limits, child-runtime rejection and registration metadata.

## Known gaps (current cycle)

- [ ] Check standalone noSupervisor, child runtime, nonempty control path, then nonempty sender ID, in that order. Empty child ID alone is falsy — no automated test since the TS oracle removal.
- [ ] Retain the sender guard: SessionManager.open loads a persisted empty header ID, although newSession rejects caller-supplied empty IDs — no automated test since the TS oracle removal.
- [ ] Resolve project from context cwd and the default KB root. Request durable supervisor_advisory with original question, present context and sender/project IDs. Ignore tool abort/update arguments — no automated test since the TS oracle removal.
- [ ] Use the 900,000 ms timeout; preserve the “up to three minutes” prompt wording — no automated test since the TS oracle removal.
- [ ] Return advisory answer in text/details. Reject error responses with their reason and other kinds with the exact invalid-advisory message. Preserve UTF-16 through tool boundaries — no automated test since the TS oracle removal.
- [ ] Reuse Text, join text-only output and report native errors for incompatible retained components — no automated test since the TS oracle removal.

## Out of scope

- Shared client scheduling/lifecycle behavior remains covered by its own map.
- Shared runtime/storage/DB implementation changes require main approval.
- This verification cycle must not access live KB/providers/services; fixtures remain private and loopback-only.
