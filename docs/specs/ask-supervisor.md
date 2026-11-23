# Ask supervisor tool

The 4f9e6f8a4 baseline and 258073c32 re-pin govern `packages/coding-agent/src/core/tools/ask-supervisor.ts`. This tool requests advisory text without applying policy or runtime changes. [Module map](../porting/traceability/ask-supervisor.md).

## What it must do

- [x] Expose exact sequential schema/metadata, with question/context maxLength4000/8000.
- [x] Check standalone noSupervisor, child runtime, nonempty control path, then nonempty sender ID, in that order. Empty child ID alone is falsy.
- [x] Retain the sender guard: real SessionManager.open loads a persisted empty header ID, although newSession rejects caller-supplied empty IDs.
- [x] Resolve project from context cwd and frozen default KB root. Request durable supervisor_advisory with original question, present context and sender/project IDs. Ignore tool abort/update arguments.
- [ ] Use the 900,000 ms timeout from the 258073c32 source; Rust still has the baseline timeout.
- [x] Return advisory answer in text/details. Reject error responses with their reason and other kinds with the exact invalid-advisory message. Preserve UTF-16 through tool boundaries.
- [x] Match Text reuse, joined text-only output and native errors for incompatible retained components.

## How it works

- [Traceability and proof boundaries](../porting/traceability/ask-supervisor.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/ask_supervisor.rs`: tool contract and rendering.
- `crates/pi-coding-agent-tools/src/supervisor/client.rs`: existing durable request transport.
- `crates/pi-coding-agent-tools/src/supervisor/project_resolver.rs`: existing project lookup.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_ask_supervisor.rs` and `tests/support/advisory_fixture.rs`: guards, persisted empty-ID boundary and five real private source/native request/response histories.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs`: retained native schema/guard/advisory tests.
- `crates/pi-coding-agent/tests/differential_change_cwd_renderers.rs`: exact descriptor and retained Text history.

## Known gaps (current cycle)

- [ ] At 258073c32 the request timeout is 900,000 ms, but the model-facing prompt still says “up to three minutes.” Preserve the frozen wording; see the [re-pin trace](../porting/traceability/ask-supervisor.md#258073c32-timeout-re-pin-blocker).
- [ ] The current source/native deadline fixture is blocked by the Supervisor mail/client path owned by CLI lane wave 2; see the [re-pin trace](../porting/traceability/ask-supervisor.md#258073c32-timeout-re-pin-blocker).
- Shared client scheduling/lifecycle behavior remains covered by its own map.

## Out of scope

- Shared runtime/storage/DB implementation changes require main approval.
- This verification cycle must not access live KB/providers/services; fixtures remain private and loopback-only.
