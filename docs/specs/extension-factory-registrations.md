# Extension factory registrations

An extension factory can register flags, providers, and event listeners. A factory that fails must not leave those registrations in shared runtime state. [Traceability](../porting/traceability/factory-registrations.md) maps the pinned source and proof.

## What it must do

- [x] Capture registered flag names, flag values, pending provider registrations, and event-bus subscriptions before invoking a factory.
- [x] On factory failure, remove listeners added by that factory and restore the previous flag-name ownership, flag values, and pending provider registrations.
- [x] Preserve registrations that existed before the factory and propagate the original factory error.
- [x] Keep flag, provider, and listener registrations when the factory succeeds.

## How it works

- [Pinned-source and native mapping](../porting/traceability/factory-registrations.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/extension_runtime.rs`: registration checkpoint and rollback.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs`: invokes rollback when a factory returns an error.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/extensions.rs`: inline and path factory rollback tests, flag-name ownership rollback, and the success control; the full target passes 38/38.

## Known gaps (current cycle)

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Final flag-default ordering is owned by `extensions/flag-defaults.ts`; registration-time name ownership is included here because factory rollback must restore it.
- Providers registered after runtime binding are immediate provider actions, not pending factory registrations; the source rollback does not undo them either.
