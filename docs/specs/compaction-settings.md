# Compaction settings

This specification covers the public compaction settings value and threshold predicate from `packages/agent-core/src/harness/compaction/compaction.ts`. It defines the Rust API and behavioral contract; implementation details belong in the linked [compaction settings notes](../wiki/systems/compaction-settings.md).

## What it must do

- [x] Expose mutable `CompactionSettings` fields `enabled: bool`, `reserve_tokens: f64`, and `keep_recent_messages: f64` through `pi_agent_core::harness::compaction`.
- [x] Re-export `CompactionSettings` and `should_compact` from `pi_agent_core::harness`.
- [x] Return `false` immediately when `enabled` is `false`.
- [x] Otherwise return the strict comparison `context_tokens > context_window - reserve_tokens`.
- [x] Preserve public field mutation and unrestricted Rust-representable binary64 values without validation or normalization.

## How it works

- [Compaction settings notes](../wiki/systems/compaction-settings.md)
- [Compaction compatibility matrix](compatibility.md)

## Implementation inventory

- `crates/pi-agent-core/src/harness/compaction/mod.rs` — settings value and threshold predicate.
- `crates/pi-agent-core/src/harness/mod.rs` — harness-root re-exports.
- `crates/pi-agent-core/tests/compaction_settings.rs` — focused value and predicate proof.
- `crates/pi-agent-core/tests/differential_truncate/compaction_settings.rs` — eight persistent differential request groups.

## Tests asserting this spec

- `crates/pi-agent-core/tests/compaction_settings.rs`
- `crates/pi-agent-core/tests/differential_truncate/compaction_settings.rs`

## Known gaps (current cycle)

- [x] Extend strict public-index proof for the mutable interface and predicate.
- [x] Complete inherited independent verification at `54b68e2`: `OVERALL: PASS`; Rust and source worktrees are clean at exact pinned heads.

## Out of scope

`DEFAULT_COMPACTION_SETTINGS` and its mutable object identity, every other compaction function or type, constructors, serialization, validation, normalization, model calls, token estimation, retries, session mutation, invalid JavaScript runtime values, and dependencies remain deferred.
