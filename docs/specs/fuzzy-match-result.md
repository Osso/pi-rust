# FuzzyMatchResult

This specification covers the direct-module result interface in `packages/agent/src/harness/tools/edit-diff.ts:171-184` at pinned TypeScript commit `532f7d12cd19235081bd4d6e425bde185652d86f`. The `harness/tools` and package indexes omit it; Rust preserves only `pi_coding_agent::core::tools::edit_primitives::FuzzyMatchResult`.

## What it must do

- [x] Preserve exactly five public mutable fields in source order: `found: bool`, `index: f64`, `match_length: f64`, `used_fuzzy_match: bool`, and `content_for_replacement: JsString`.
- [x] Derive `Debug` only; add no constructors, defaults, cloning, equality, serialization, validation, or conversion behavior.
- [x] Preserve empty, Unicode, NUL, newline, and CRLF replacement content.
- [x] Preserve independent public mutation of all five fields.
- [x] Preserve unrestricted binary64 bit patterns in `index` and `match_length`, including signed zero, subnormal, finite, infinity, and NaN payload cases.

## How it works

- [Pinned source traceability](../porting/traceability/fuzzy-match-result.md)

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/edit_primitives.rs` — direct-module result record.
- `crates/pi-coding-agent/tests/agent_core_fuzzy_match_result.rs` — focused shape, mutation, string-boundary, `Debug`, and binary64 coverage.
- `packages/agent/src/harness/tools/edit-diff.ts` — pinned source contract.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_core_fuzzy_match_result.rs`

## Proof status

- [x] Focused RED at `2cc5386` and GREEN with four tests; targeted Clippy, typecheck, fmt, diff, and readability pass.
- [x] Inherited independent verification at docs-only closure HEAD `0fdd0ed` returns `OVERALL: PASS`; broad evidence remains valid from `f802bf1`.

## Known gaps (current cycle)

- [ ] Reject invalid field assignments and verify absence from other module exports: no automated test since the TS oracle removal.

## Out of scope

`fuzzyFindText`, normalization, matching/index semantics and invariants, edit application, filesystem/tool behavior, extra traits, dependencies, deployment, protocol behavior, and package/harness/crate-root exports remain unported. This slice proves only the erased direct-module record shape; it does not implement fuzzy matching, validate result fields, or claim producer behavior.
