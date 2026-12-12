# Interactive tool execution

Support `coding-agent/src/modes/interactive/components/tool-execution.ts`. [Traceability](../porting/traceability/interactive-tool-execution.md) separates proved behavior from open image work.

## What it must do

- [x] Limit aggregate text output to head50 + marker + tail50, retaining interleaved image blocks and raw UTF-16 text/JSON. A final newline terminates the last line; it does not add an empty line to the 100-line count.

- [x] Match generic/default/self shells, call/result fallback behavior, renderer state/context and last-component reuse. After a renderer throws, do not pass its visible fallback as the next `lastComponent`.
- [x] Omit elapsed labels before results unless showLiveElapsed is enabled; final results retain completion time even without a start timestamp. Keep a timed-out `wait_agent` row and its result visible because no agent report follows.
- [x] Keep call rows visible and run result renderers while output is hidden; unhide the latest result.
- [x] Completion clocks cover the full JavaScript Date range through the [sole shared date authority](date-format.md).
- [x] Remove the old per-component interval/poll/deadline behavior; explicit updates drive the component.
- [x] Preserve fractional/nonfinite image width options through Image rendering; [numeric Image proof](image-numeric-options.md).
- [x] Convert Kitty images asynchronously, followed by the later display update and requestRender. Pending conversions retain removed rows; preserve the index-keyed replacement race and duplicate work.
- [x] Escape during a tool batch keeps the result of a tool that already finished; only unfinished tools show the abort, and the aborted follow-up assistant message shows `Operation aborted` once (`ui_tests::startup_header::escape_during_a_tool_batch_keeps_the_result_of_a_finished_sibling`).
- [x] 2026-12-11 (QA r147 EEH F3): when a continuation runs a restored unanswered tool call again, the live run updates the restored card for that tool call id; the transcript shows one card with the result (`ui_tests::startup_header::continuing_a_restored_tool_call_shows_one_card_with_its_result`).
- [x] The working loader's `Waiting for tool: <name>...` shows control characters in the model-supplied tool name as spaces (`ui_tests::terminal_text::tool_waiting_message_blanks_control_characters_in_the_tool_name`).

## How it works

- [Module traceability](../porting/traceability/interactive-tool-execution.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/tool_execution.rs`: tool row state, shells and rendering.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: construction/settings and pending-tool timing integration.
- `crates/pi-tui/src/components/image.rs`: coupled f64 image numeric boundary.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs`: typed renderer errors.
- `crates/pi-coding-agent/tests/interactive_components_c.rs`: focused elapsed/result regressions.

- `crates/pi-coding-agent/tests/raw_error_consumer_components.rs` — raw result and argument JSON.
- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs::gap_interactive_hidden_results_keep_renderer_state_current` — hidden calls remain visible, renderer executes and latest output reappears.
- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs::gap_interactive_tool_completion_clock_full_date_range` — UTC clock labels at both Date limits and invalid date beyond the range.
- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs::gap_interactive_tool_rows_request_no_periodic_render` — paused clock advance requests no renders; explicit completion requests one.
- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs::gap_interactive_image_width_options_reach_kitty_protocol` — fractional, infinite and NaN widths produce concrete Kitty sizing parameters.
- `crates/pi-coding-agent/tests/tool_execution_renderer_errors.rs::gap_interactive_kitty_async_replacement_duplicate_and_removed_row` — duplicate conversions, replaced and removed rows, render order and invalid GIF.

## Historical integration evidence

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Tool result contents retain `TextOrImageContent`. Arbitrary `type` strings are invalid `TextContent | ImageContent` and fall under the approved August12 typed-API exclusion. Extra fields on valid blocks are excluded at this renderer API boundary, not claimed as proved: persistence retains raw session-entry JsValue, and this renderer consumes only text/image fields. Any frozen built-in reading extra block properties requires reassessment.

- The component exposes the actual inherited Container for add/remove/clear. Subsequent updates keep the same shell behavior; root mutation is not a detached copy. Constructor showImages/hideOutput/imageWidthCells use nullish defaults and preserve f64 width values.
