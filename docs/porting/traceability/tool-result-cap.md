# Traceability: `packages/agent-core/src/tool-result-cap.ts`

Reference: `258073c32`. Rust: `crates/pi-agent-core/src/agent/tool_result_cap.rs`.

| Frozen export / branch | Rust item | Behavioral proof |
|---|---|---|
| `isToolResultTextTooLarge` | `is_tool_result_text_too_large`, re-exported from `pi-agent-core` | `agent_loop::caps_tool_result_text_at_the_byte_limit`, `caps_tool_result_text_at_the_line_limit`, and `caps_tool_result_text_by_utf16_code_units` |
| Text content cap | `cap_tool_result`, `cap_tool_result_text` | Same byte/line/UTF-16 boundary tests; message-level results and updates call the cap |
| Details serialization and 1 MiB cap | `cap_tool_result_details` | `agent_loop::caps_tool_result_details_with_a_capped_preview` retains 50 KiB and replaces 2 MiB; `js_details_at_storage_boundary_are_not_truncated` proves the exact boundary |

Text uses Node UTF-8 byte accounting and UTF-16 slicing. The notice leaves room for tool continuation text. Details use the independent 1 MiB JSON storage limit and the capped text preview; the removed `maxLines` property is not emitted. No new dependency.
