# Edit

This specification covers the direct-module edit records in `packages/agent/src/harness/tools/edit-diff.ts:187-195` at pinned TypeScript commit `532f7d12cd19235081bd4d6e425bde185652d86f`. The source package and `harness/tools` indexes do not re-export either record; Rust preserves only the direct module path. `Edit` production/proof are `7085ae5`/`4b5fa7b`; `AppliedEditsResult` production/proof are `39bb794`/`27ac88c`. See [AppliedEditsResult](applied-edits-result.md) for its separate contract.

## What it must do

- [x] Expose `Edit` from `pi_coding_agent::core::tools::edit_primitives`.
- [x] Preserve exactly two public mutable required fields, in source order: `old_text: JsString` and `new_text: JsString`.
- [x] Derive `Debug` only; add no constructors, defaults, cloning, equality, serialization, validation, or conversion behavior.
- [x] Expose both required mutable string fields from the edit primitives module.

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/edit_primitives.rs` — direct-module record.
- `crates/pi-coding-agent/tests/agent_core_edit_record.rs` — focused field, string, mutation, and `Debug` proof.

## Bounded proof status

- [x] Focused RED/GREEN and production commit `7085ae5` for `Edit`.
- [x] Inherited verification for the AppliedEditsResult documentation closure passes at `76d759f` (`OVERALL: PASS`).

## Known gaps (current cycle)

- [ ] Reject missing, wrong-type and extra fields at compilation; verify absence from other module exports: no automated test since the TS oracle removal.

## Boundary and exclusions

`AppliedEditsResult` is a separate completed direct-module record slice; its algorithmic producer remains excluded. `FuzzyMatchResult` is a separate completed direct-module record slice; executable integration passes at `f802bf1`, and inherited verification passes at docs-only closure HEAD `0fdd0ed` (`OVERALL: PASS`). FuzzyFindText, Unicode normalization, matching/validation, offsets, overlap and replacement ordering, edit application, filesystem/tool behavior, and package/harness/crate-root exports remain excluded.

No dependency, deployment, protocol, or unrelated API change applies.
