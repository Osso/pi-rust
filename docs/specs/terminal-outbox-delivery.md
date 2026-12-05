# Terminal outbox projection delivery

The terminal-outbox-delivery module claims persisted terminal projections, publishes agent snapshots, acknowledges delivery and runs artifact cleanup. [Current proof/dependencies](../porting/traceability/terminal-outbox-delivery.md).

## What it must do

- [x] Preserve f64 cleanup cadence and shared Date/toISOString retention thresholds, including fractional and invalid/nonfinite numbers.
- [x] Skip the clock when no persistence target exists; preserve throwable clock Error/non-Error values and invalid-date errors before claiming.
- [x] Keep registered commands before terminal coordination; normal prompt coordination must not mutate outbox attempts before agent_start.
- [x] Claim persisted terminal rows, publish projections and acknowledge delivery.
- [x] Remove the temporary reserved-finalize native bool/error sink after the stage4 Result listener migration; apply frozen's store-local listener catch/log.

- [x] Terminal-row claim conflicts, retry/poison, original-error propagation and cleanup-finally behavior.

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
- `crates/pi-coding-agent/tests/terminal_outbox_delivery.rs::terminal_delivery_respects_another_claim_until_lease_expires`: active claim blocks delivery until expiry, stale claim cannot acknowledge.
- `crates/pi-coding-agent/tests/terminal_outbox_delivery.rs::fails_a_projection_that_does_not_match_the_persisted_agent`: original mismatch error preserved through five attempts and poison.
- `crates/pi-coding-agent/tests/terminal_outbox_delivery.rs::terminal_delivery_cleans_prior_projection_artifacts_after_later_failure`: cleanup runs after prior success even when a later projection fails.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope

Store/control-DB whole-module acceptance and live-state operations.
