# Mailbox creation-age retention

The frozen mailbox-retention module expires messages by creation time, never by a mutation timestamp. [Module proof](../porting/traceability/mailbox-retention.md).

## What it must do


## How it works

- [Source mapping](../porting/traceability/mailbox-retention.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs`: public constant and pure timestamp predicate.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs::delivers_fresh_channel_post_before_newer_expired_relay_tail`: an expired relay message is not delivered.

## Known gaps (current cycle)

- [ ] Use24hours/86400000milliseconds — no automated test since the TS oracle removal.
- [ ] Expire missing, non-string and unparseable creation values — no automated test since the TS oracle removal.
- [ ] Compare exact shared Date.parse output and f64 time subtraction with an inclusive expiry boundary; preserve future timestamps and nonfinite clock comparison behavior — no automated test since the TS oracle removal.


## Out of scope

SQL cleanup, control-DB persistence and mailbox-delivery transaction behavior are separate module contracts.
