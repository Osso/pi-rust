# BeforeToolCallResult

This specification covers `packages/agent/src/types.ts:55-69` at pinned TypeScript commit `532f7d12cd19235081bd4d6e425bde185652d86f`. The interface declaration is `types.ts:61-69`; the agent package re-exports it through `packages/agent/src/index.ts:145`. Production is committed as `77b0580`.

## What it must do

- [x] Expose `BeforeToolCallResult` from `pi_agent_core::harness::types` and re-export it from `pi_agent_core::harness`.
- [x] Preserve exactly three public mutable fields, in source order: `block: Option<bool>`, `reason: Option<String>`, and `terminate: Option<bool>`.
- [x] Derive `Debug` only; add no constructors, defaults, cloning, equality, serialization, validation, or conversion behavior.
- [x] Preserve omitted typed fields through `Option<T>` without claiming to distinguish omission from explicit JavaScript `undefined`.

## Implementation inventory

- `crates/pi-agent-core/src/harness/types.rs` — public record.
- `crates/pi-agent-core/src/harness/mod.rs` — harness-root re-export; no crate-root re-export.
- `crates/pi-agent-core/tests/before_tool_call_result.rs` — focused export, optional-state, string, combination, and mutation proof.

## Bounded proof status

- [x] Focused RED at clean base `44737ce` records only missing module and harness-root exports; production commit `77b0580` adds the record and focused proof.
- [x] Targeted Clippy, formatting, diff, and readability pass at the bounded proof revision.
- [x] Final Rust integration at `631e54f`: workspace `286 passed, 0 failed, 2 ignored`; focused tests, workspace check, and all-target/all-feature Clippy with `-D warnings` pass.

## Boundary

The source comments describe blocking, error-result/default-message selection, and batch-termination behavior. This slice preserves only the record shape. `beforeToolCall` execution, blocking, error generation, default messages, termination logic, callbacks, agent loops, tools, providers, messages, serialization, and orchestration remain excluded.

TypeScript optional properties accept explicit `undefined` because the pinned compiler configuration does not enable `exactOptionalPropertyTypes`. Rust `None` is the typed absence state and does not preserve omission-versus-`undefined` identity. Arbitrary runtime values, excess-property identity, and JavaScript object identity remain outside the typed Rust boundary.

No dependency, deployment, protocol, or unrelated API change applies to this slice.
