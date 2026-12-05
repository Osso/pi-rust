# Tool-output persistence constants

This specification covers `packages/coding-agent/src/core/session-tool-output.ts:19-20` at pinned TypeScript commit `532f7d12cd19235081bd4d6e425bde185652d86f`. The coding-agent package re-exports both constants from `packages/coding-agent/src/index.ts:262-269`; Rust exposes the module and crate-root paths while `core` does not aggregate-re-export them. Focused production is committed as `1a8077a`; differential/public-index proof is committed as `66e30fa`.

## What it must do

- [x] Expose `MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES` from `pi_coding_agent::core::session_tool_output` and the crate root with value `1_048_576`.
- [x] Expose `TOOL_RESULT_TRUNCATION_MARKER` from `pi_coding_agent::core::session_tool_output` and the crate root with exact value `"\n[tool output truncated at 1 MiB]"`.
- [x] Preserve the package-exported constant boundary without adding a `core` aggregate re-export.
- [x] Use `usize` only as a narrow Rust exception for the exact TypeScript numeric literal: all pinned source uses are byte limits. This does not generalize JavaScript `number` mappings.
- [x] Cover both module and crate-root paths and exact values in the focused behavioral test.

- [x] Prove the exact runtime values through a package-index import; the runtime probe returns `1048576` and `"\n[tool output truncated at 1 MiB]`.

## How it works

- [Tool-output persistence constants traceability](../porting/traceability/tool-output-persistence-constants.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_tool_output.rs` — module constants.
- `crates/pi-coding-agent-core/src/core/mod.rs` — public module exposure without aggregate re-exports.
- `crates/pi-coding-agent/src/lib.rs` — crate-root re-exports.
- `crates/pi-coding-agent/tests/session_tool_output_constants.rs` — focused value and export proof.
- `crates/pi-coding-agent/tests/differential_tool_output_persistence_constants.rs` and `.../mod.rs` — one-request differential proof.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_tool_output_constants.rs`
- `crates/pi-coding-agent/tests/differential_tool_output_persistence_constants.rs`

## Bounded proof status

- [x] Runtime package-index probe returns both exact values.
- [x] Symbol-scoped declaration proof passes through the real pinned index and defining module: compiler version `5.9.3`, zero scoped diagnostics, real-index aliases, exact number literal `1048576`, and exact string literal. Unrelated transitive files are not required to be globally clean; no source suppression or copied declaration was used.
- [x] The Rust worktree is clean at `66e30fa`; the source worktree is clean at `532f7d12cd19235081bd4d6e425bde185652d86f`.

No dependency change or deployment applies to this slice.

## Out of scope

Migration reports and functions, truncation behavior, UTF-8 and serialization rules, filesystem/session/message/content behavior, malformed-file recovery, backups, constructors, mutable identity, dependencies, protocol/agent-core behavior, and unrelated APIs remain excluded.
