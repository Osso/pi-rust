# Tool definition wrapper

The wrapper adapts extension `ToolDefinition` values to `AgentTool` and caps their output. The pinned source is `packages/coding-agent/src/core/tools/tool-definition-wrapper.ts`; the native implementation is `crates/pi-coding-agent-tools/src/core/tools/tool_definition_wrapper.rs`.

## What it must do

### Definition and context
- [x] Preserve definition metadata, argument preparation, optional execution preparation, and execution mode. Do not call the context factory when preparation is absent.
- [x] With no context factory, preserve missing context. With a factory, pass the base context to preparation and add execution identity without mutating the base object.

### Result text and spill
- [x] Join text entries with newlines and ignore image entries while calculating the cap; retain image blocks in capped output. Do not cap results whose details already contain `truncation` or `fullOutputPath`.
- [x] Check the agent-core hard cap before tail truncation: more than 11,264 UTF-8 bytes or 2,010 lines requires capping. Text above the default tail limit but within this headroom remains unchanged, including a continuation notice.
- [x] For results above the hard cap, retain the tail, spill the original UTF-8 text, and attach truncation and path details. Partial updates and the final result share one spill path per invocation; separate invocations use separate paths.
- [x] (2026-12-31) The notice stands at the start, where the text is missing: `[The first 3.6KB of 13.6KB (lines 1-88) are missing here. Full output: PATH]`. Before, it stood at the end, and agents returned to the same file after 64 % of cut results against 46 % of uncut ones of similar size.
- [x] Merge output metadata into absent, null, or object details. Preserve arrays and primitive details exactly as returned by the tool.
- [x] Ignore progress updates after execution settles; they must not replace the final result or its spill file.

### Failure behavior
- [x] A spill write failure returns synchronously through the wrapper callback so a definition can catch it or propagate it.
- [x] Timer/update callback failures use the existing process-level uncaught boundary. Ordinary synchronous execution failures remain fallible results.

## How it works

- [Wrapper traceability](../porting/traceability/tool-definition-wrapper.md) maps the pin delta, native implementation, callers, and behavioral proofs.
- [Node tmpdir contract](node-tmpdir.md) records spill-directory selection.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/tool_definition_wrapper.rs` — definition adapter, context handling, result cap, and spill.
- `crates/pi-agent-core/src/agent/tool_result_cap.rs` — shared hard-cap predicate and agent-loop cap.
- `crates/pi-coding-agent-tools/src/core/extensions/wrapper.rs` — extension runner context adapter.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/tool_definition_wrapper.rs` (included by `suite_tools`)
- `crates/pi-coding-agent/tests/extensions.rs`
- `crates/pi-coding-agent/tests/lossless_tool_output_spill.rs`
- `crates/pi-coding-agent/tests/lossless_tools.rs`

## Known gaps (current cycle)

None for intended native `AgentToolResult` values.

## Out of scope

- Invalid runtime content entries, object-prototype inheritance, and function-valued details are not represented by the native typed result model.
- Rust-native registered extensions require the runner-provided context; a missing context is rejected explicitly rather than fabricated.
- The pinned source removed the plural `wrapToolDefinitions` helper. The unused Rust `wrap_definitions` mirror is removed; no compatibility alias is retained.
