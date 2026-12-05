# Terminal outbox projection delivery

The terminal-outbox-delivery module claims persisted terminal projections, publishes agent snapshots, acknowledges delivery and runs artifact cleanup. [Current proof/dependencies](../porting/traceability/terminal-outbox-delivery.md).

## What it must do

- [x] Preserve f64 cleanup cadence and shared Date/toISOString retention thresholds, including fractional and invalid/nonfinite numbers.
- [x] Skip the clock when no persistence target exists; preserve throwable clock Error/non-Error values and invalid-date errors before claiming.
- [x] Keep registered commands before terminal coordination; normal prompt coordination must not mutate outbox attempts before agent_start.
- [x] Claim persisted terminal rows, publish projections and acknowledge delivery.
- [x] Remove the temporary reserved-finalize native bool/error sink after the stage4 Result listener migration; apply frozen's store-local listener catch/log.

## How it works

- [Source branch/caller mapping](../porting/traceability/terminal-outbox-delivery.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/terminal_outbox_delivery.rs`: delivery and pure helpers.
- `crates/pi-coding-agent-storage/src/core/detached_job_cleanup.rs`: cleanup clock carrier.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: direct callers and catch boundary.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/`: mechanical runtime callers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_control_db.rs::terminal_outbox_replay_is_idempotent`
- `crates/pi-coding-agent/tests/terminal_outbox_delivery.rs`
- `crates/pi-coding-agent/tests/agent_session.rs::registered_commands_precede_terminal_outbox_drain_and_normal_prompt_coordinates_afterward`

## Known gaps (current cycle)

- [ ] Terminal-row claim conflicts, retry/poison, original-error propagation and cleanup-finally behavior — no automated test since the TS oracle removal.

## Out of scope

Store/control-DB whole-module acceptance and live-state operations.
