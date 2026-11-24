# Traceability: `packages/coding-agent/src/core/export-html/tool-renderer.ts`

Rust: `crates/pi-coding-agent-tools/src/core/export_html/tool_renderer.rs`.
Tests: `crates/pi-coding-agent/tests/tool_renderer.rs`, included in
`cargo test -p pi-coding-agent --test suite_interactive`.

| TypeScript | Rust | Proof |
|---|---|---|
| `ToolHtmlRendererDeps` | `ToolHtmlRendererDeps` | Renderer behavior tests. |
| `createToolHtmlRenderer` | `create_tool_html_renderer` | Missing callbacks, default width, args, state and prior-component tests. |
| `isBlankRenderedLine` / `trimRenderedResultLines` | `is_blank_rendered_line` / `trim_rendered_result_lines` | `trims_tui_spacing_lines_from_custom_tool_result_html`. |
| Render-call cache and last component | `rendered_call_components` | `passes_args_and_previous_component_identity`. |
| Collapsed/expanded result cache | `rendered_result_components` | `omits_collapsed_html_when_it_equals_expanded_html`, `includes_collapsed_html_when_it_differs`. |
| `renderedStates` / `renderedArgs` | `rendered_states` / `rendered_args` | `shares_render_state_between_calls`. |
| Missing or throwing renderer | `Option::None` from fallible callback handling | Missing-renderer and owning renderer behavior tests. |
| Default width 100 | `width.unwrap_or(100)` | `renders_call_html_with_the_default_width`. |

## 258073c32 re-pin

Blank-line detection now removes every escape sequence supported by the
converter, not only SGR. The current behavioral case includes a trailing reset
and OSC 8 close control and confirms that only the two nonblank rendered lines
reach HTML.

The renderer remains single-threaded and `Rc`-based. Before `renderCall`, its
native args are `JsValue::Null`; the TypeScript value is `undefined`.
