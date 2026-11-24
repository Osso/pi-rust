# Supervisor response tool traceability

Pinned source: `packages/coding-agent/src/supervisor/response-tool.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Rust implementation: `crates/pi-coding-agent-tools/src/supervisor/response_tool.rs`; the coding-agent module re-exports it.

Differential: `crates/pi-coding-agent/tests/differential_supervisor_response.rs` compares tool metadata and execution with the pinned source. It also checks the visible call text and blank result renderer.

| Source behavior | Rust implementation | Proof state |
|---|---|---|
| `SUPERVISOR_RESPONSE_TOOL_NAME` and 11-value `kind` union | `SUPERVISOR_RESPONSE_TOOL_NAME`, `supervisor_response_parameters` | Current-pin metadata differential pending. |
| Optional `reason`, `instructions`, `objective`, advisory `answer`, and question `answers` record | `supervisor_response_parameters` | Current-pin metadata differential pending. |
| Advisory execution returns the original nonblank answer; other cases return the standard acknowledgement; details preserve params and terminate the turn | `supervisor_response_text`, `create_supervisor_response_tool` | Existing execution differential retained; rerun pending. |
| Tool call shows the kind and nonblank text fields; for question answers it shows only answer values | `format_supervisor_response`, `render_call` | Focused rendered-output test added; run pending. |
| Tool result is blank because the call already shows the decision | `render_result` | Focused renderer test added; run pending. |

## Known gaps

- Current-pin proof is not recorded until the focused differential target passes.
