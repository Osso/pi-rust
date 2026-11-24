# Extension factory registrations

An extension factory can register flags, providers, and event listeners. A factory that fails must not leave those registrations in shared runtime state. [Traceability](../porting/traceability/factory-registrations.md) maps the pinned source and proof.

## What it must do

- [x] Capture flag values, pending provider registrations, and event-bus subscriptions before invoking a factory.
- [x] On factory failure, remove listeners added by that factory and restore the previous flag values and pending provider registrations.
- [x] Preserve registrations that existed before the factory and propagate the original factory error.
- [x] Keep flag, provider, and listener registrations when the factory succeeds.

## How it works

- [Pinned-source and native mapping](../porting/traceability/factory-registrations.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/extension_runtime.rs`: registration checkpoint and rollback.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs`: invokes rollback when a factory returns an error.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/extensions.rs`: `failed_factory_rolls_back_flags_providers_and_event_listeners` and `successful_factory_keeps_flags_providers_and_event_listeners`; the full target passes 34/34.

## Known gaps (current cycle)

- [ ] The independent lane final gate remains open.

## Out of scope

- Final flag-default ordering is owned by `extensions/flag-defaults.ts` and remains a separate coverage row.
- Providers registered after runtime binding are immediate provider actions, not pending factory registrations; the source rollback does not undo them either.
