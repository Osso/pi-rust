# Compaction retry cooldown

The compaction retry policy in `packages/coding-agent/src/core/compaction-retry.ts` limits automatic summary requests after provider rate limits. The native contract is implemented in Rust. See the [compaction retry system](../wiki/systems/compaction-retry.md) for implementation details.

## What it must do

- [x] Return no cooldown for errors that are not rate limits.
- [x] Parse the first provider `try again in <number><unit>` hint. Accept milliseconds, seconds, and minutes, then round to the nearest millisecond.
- [x] Use a 60-second default when a rate-limit error has no usable hint. Clamp usable hints to 1 second through 1 hour.
- [x] Block automatic and background compaction until the cooldown expires.
- [x] After three rate-limited compaction failures without a successful compaction or model selection, block automatic compaction until one of those reset events occurs.
- [x] Manual compaction remains available during an automatic-compaction cooldown.
- [ ] Do not record a failure when the compaction signal is aborted.

## How it works

- [Compaction retry trace](../porting/traceability/compaction-retry.md)
- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/compaction_retry.rs`: rate-limit cooldown parsing and failure state.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: automatic/background compaction gates and reset points.
- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs`: AgentSession retry-limit behavior proof.

## Tests asserting this spec

- `crates/pi-coding-agent-core/src/core/compaction_retry.rs`: cooldown parsing, bounds, failure threshold, and reset behavior.
- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs`: three rate-limited automatic compactions, a blocked fourth attempt and background generation, manual compaction during cooldown, and model-selection reset.

## Known gaps (current cycle)

- [ ] Add a direct behavioral test that a rate-limit error arriving after signal abort does not count toward the three-failure cap. The call sites use the signal state, but the full compaction test target still has failures in other open lane rows.

## Out of scope

- Provider retry classification and summary-request retry policy remain in `pi-ai` and compaction generation.
- Background-compaction cache retry delay and retryable-error eviction are tracked by the `agent-session-background-compaction.ts` source row.
