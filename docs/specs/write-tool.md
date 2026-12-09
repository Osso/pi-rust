# Write tool

Match frozen `coding-agent/src/core/tools/write.ts` at `4f9e6f8a4`: queued whole-file writes and their stateful previews. [Traceability](../porting/traceability/write.md) maps implementation and proofs.

## What it must do

### Execution
- [x] Resolve the original string path against the tool cwd; injected operations receive its exact UTF-16 path/content.
- [x] Serialize operations on the resolved file; check abort before mkdir, after mkdir and after write, without releasing the queue while an awaited operation remains active.
- [x] Preserve operation failure ordering; abort observations report the frozen Operation aborted message, not the signal reason.
- [x] Create parent directories, write Node UTF-8 bytes, and report `Buffer.byteLength(content, "utf8")` as the byte count.
- [x] Reject queue-key realpath failures before mkdir/write through the [shared Node boundary](node-realpath.md), retaining exact NUL and OS messages.

### Rendering
- [x] Preserve streaming history across calls, including the observable 50-line highlight-prefix boundary and complete/incremental transitions.
- [x] Rebuild on path/language changes or non-prefix content; clear unavailable-language/invalid-content state.
- [x] Match path aliases, invalid-content text, tabs, display normalization, trailing-empty-line removal, collapsed/expanded previews and expansion hints.
- [x] Show only nonempty joined text errors. Successful results render an empty container. Reuse
  the previous result component. Cross-kind history preserves the native TypeError until the
  interactive catch and reset. `edit_tool_preview::gap_e_write_result_reuse_and_cross_kind_errors`.

## How it works
- [Module traceability](../porting/traceability/write.md)
- [Shared mutation queue](../porting/traceability/file-mutation-queue.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/core/tools/write.rs` — write schema, operations, execution and rendering.
- `crates/pi-coding-agent-tool-support/src/core/tools/file_mutation_queue.rs` — shared file serialization.
- `crates/pi-coding-agent-tools/src/core/tools/render_utils.rs` — display/path normalization.

## Tests asserting this spec
[Module proof map](../porting/traceability/write.md) names the execution, filesystem, queue, renderer-history and actual consumer-boundary tests.

## Current-pin proof
- [x] Current-pin default filesystem/failure matrix and gated operation/abort ordering.
- [x] Current-pin stateful render sequence proof and consumer reuse audit.
- [x] The interactive result boundary catches native errors and resets when write result kinds
  change. `edit_tool_preview::gap_e_write_interactive_result_boundary_catches_and_resets`.

## Out of scope
- Invalid execution input types excluded by typed WriteToolInput; renderer-invalid arguments remain in scope.
- Existing approved Mathematica/R highlighter grammar gaps; no new highlighter deviation.
- [x] Writing a named pipe (FIFO), including through a symlink, fails at once with `<path> is a named pipe (FIFO); file tools only read and write regular files` instead of waiting for a peer, locally and in the sandbox worker (QA r91; `edit_write_tools::file_tools_refuse_a_named_pipe_instead_of_blocking`, `bwrap::operation_tests::worker_file_operations_refuse_a_named_pipe`).
