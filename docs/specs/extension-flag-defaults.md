# Extension flag defaults

Flag defaults follow extension ownership and final load order. [Traceability](../porting/traceability/flag-defaults.md) maps the pinned source and proof.

## What it must do

- [x] Let the first extension that declares a flag own its registration-time default, including when that default is absent.
- [x] After pre-trust loading, reapply defaults from the final extension order.
- [x] Overwrite a stale value with the first owner's default, or remove the value when that owner has no default.
- [x] Recompute ownership on every application and leave flags absent from the supplied extension list untouched.
- [x] Restore registered flag-name ownership when a factory fails.

## How it works

- [Pinned-source and native mapping](../porting/traceability/flag-defaults.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/flag_defaults.rs`: final-order default application.
- `crates/pi-coding-agent-tools/src/core/extensions/extension_runtime.rs`: registered-name ownership, value removal, and rollback snapshots.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: records flag definitions and registration-time ownership.
- `crates/pi-coding-agent-tools/src/core/resource_loader/extension_sets.rs`: applies defaults after rebuilding the final pre-trust extension order.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/extensions.rs`: registration ownership, failed-factory ownership rollback, and repeated final-order application.
- `crates/pi-coding-agent/tests/resource_loader.rs`: project-before-user reorder after pre-trust loading, including an absent project default.

## Known gaps (current cycle)

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Flag values explicitly set by users remain runtime state; this helper only reapplies extension defaults at the source-defined loader boundary.
