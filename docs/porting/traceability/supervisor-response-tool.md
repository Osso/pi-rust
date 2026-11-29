# Supervisor response tool traceability

Pinned source: `packages/coding-agent/src/supervisor/response-tool.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Rust implementation: `crates/pi-coding-agent-tools/src/supervisor/response_tool.rs`; the coding-agent module re-exports it.

VERIFIED: `suite_core_2 supervisor_response` passes 6/6, including current-pin metadata, execution, visible call text, and blank-result rendering. Log: `/tmp/pi-rust-repin2/ext-a2/supervisor-response-tool-pattern-fix.log`.

| Source behavior | Rust implementation | Proof |
|---|---|---|
| Tool name and 11-value `kind` union | `SUPERVISOR_RESPONSE_TOOL_NAME`, `supervisor_response_parameters` | Metadata differential. |
| Optional `reason`, `instructions`, `objective`, advisory `answer`, and question `answers` record | `supervisor_response_parameters` | Byte-equal current-pin schema differential, including `patternProperties: ^.*$`. |
| Advisory execution returns the original nonblank answer; other cases return the standard acknowledgement; details preserve params and terminate the turn | `supervisor_response_text`, `create_supervisor_response_tool` | Current-pin execution differential. |
| Tool call shows the kind and nonblank text fields; for question answers it shows only answer values | `format_supervisor_response`, `render_call` | Focused output assertions. |
| Tool result is blank because the call already shows the decision | `render_result` | Focused renderer assertion. |

Bug hunt 2026-11-28: the visible decision trims each text field and omits an empty kind like frozen formatSupervisorResponse (response-tool.ts:44-54). Proof: `supervisor_response_rendering_trims_text_fields_and_skips_an_empty_kind_like_frozen`.
