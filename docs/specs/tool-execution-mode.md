# ToolExecutionMode

This specification covers the committed `ToolExecutionMode` value from `packages/agent/src/types.ts:34-42` and its package export through `packages/agent/src/index.ts:145`. Tool preparation, scheduling, execution, and event ordering remain separate behavior.

## What it must do

- [x] Expose a closed public enum with the variants `Sequential`, `Parallel`, `AfterBatch` and `BeforeLater`.
- [x] An `AfterBatch` tool starts when the other calls of its batch have finished; the others keep running in parallel (`an_after_batch_tool_starts_when_its_siblings_have_finished`).
- [x] The later calls of a batch start when an earlier `BeforeLater` call has ended, also when it failed; the earlier calls keep running in parallel. `edit`, `write` and `regex_replace` use it, so a command in the same response sees the changed file (`a_before_later_tool_ends_before_the_later_calls_start`).
- [x] Derive exactly `Debug`, `Clone`, `Copy`, `PartialEq`, and `Eq`.
- [x] Return the exact source literals `"sequential"`, `"parallel"`, `"after-batch"` and `"before-later"` from `as_str`.
- [x] Re-export `ToolExecutionMode` from `pi_agent_core::harness` without a crate-root direct re-export.
- [x] Cover both variants, literals, equality, copying, Debug output, and the harness-root import in focused behavioral tests.

## How it works

- [Tool execution mode traceability](../porting/traceability/tool-execution-mode.md)

## Implementation inventory

- `crates/pi-agent-core/src/harness/types.rs` — closed enum and literal mapping.
- `crates/pi-agent-core/src/harness/mod.rs` — harness-root re-export.
- `crates/pi-agent-core/tests/tool_execution_mode.rs` — focused behavioral/API and generic `Clone` proof.

## Tests asserting this spec

- `crates/pi-agent-core/tests/tool_execution_mode.rs`

## Final integration proof

- [x] Run `cargo test --workspace --all-targets`: 260 passed, 0 failed, and 2 ignored at code/proof HEAD `30d0165`.
- [x] Run workspace all-target check and all-target/all-feature Clippy with `-D warnings`: both exit 0.
- [x] Complete Rust/TypeScript/JavaScript readability, documentation, dependency, and clean-pin audits.

## Verification closure


## Proof status

- Focused RED evidence: the original `/tmp/pi-rust-tool-execution-mode-red.out` capture is zero bytes and is not used as proof. `/tmp/pi-rust-tool-execution-mode-red-reproduced.out` reconstructs the RED at exact pre-production revision `bca24d2` with the committed `db9f5e2` focused test source; it exits 101 with only the missing module and harness-root imports. The original production agent report independently recorded the same exit and failure boundary.
- Focused GREEN: `/tmp/pi-rust-tool-execution-mode-green-corrected.out` records 3 passed and 0 failed.
- Targeted Clippy RED/GREEN: `/tmp/pi-rust-tool-execution-mode-clippy-red.out` records the unsuppressed `clone_on_copy` failure; `/tmp/pi-rust-tool-execution-mode-clippy-green.out` records denied-warning Clippy exit 0 after the generic `Clone` proof replaced the invalid direct clone.
- Request `13165` is the single persistent source-shaped plain-value group after QueueMode request `13164`; it contains both `sequential` and `parallel`.
- This spec does not cover constructor, parser, validation, scheduling, execution, or event ordering.

## Out of scope

- Parsing, `FromStr`, `Display`, serde, validation, invalid runtime inputs, dependencies, tool scheduling or execution, event ordering, `QueueMode`, constructors, and adjacent APIs.
