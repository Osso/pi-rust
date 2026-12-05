# CURRENT_SESSION_VERSION

This specification covers `packages/coding-agent/src/core/session-manager.ts:52` at pinned TypeScript commit `532f7d12cd19235081bd4d6e425bde185652d86f`. The coding-agent package re-exports the constant from `packages/coding-agent/src/index.ts:241`.

## What it must do

- [x] Expose `CURRENT_SESSION_VERSION` from `pi_coding_agent::core::session_manager` and re-export it from the crate root.
- [x] Preserve value `3.0` as `f64`.
- [x] Preserve the package export without adding a `core` aggregate re-export.
- [x] Keep the source session-header contract explicit: `version?: number` has no integer validation, so the literal source constant does not justify a narrower Rust type.

## How it works

- [CURRENT_SESSION_VERSION traceability](../porting/traceability/current-session-version.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — constant-only module boundary.
- `crates/pi-coding-agent-core/src/core/mod.rs` — public module exposure without aggregate re-export.
- `crates/pi-coding-agent/src/lib.rs` — crate-root re-export.
- `crates/pi-coding-agent/tests/current_session_version.rs` — focused value/export proof.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/current_session_version.rs`

## Bounded proof status

- [x] Production commit `1b78900`; focused missing-API RED and exact committed GREEN pass.

## Out of scope

Session-manager implementation, session parsing, persistence, migration, storage, lifecycle, orchestration, unrelated constants, constructors, serialization, validation, fallback behavior, protocol changes, dependencies, and unrelated APIs remain excluded.
