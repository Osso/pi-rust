# Interactive tool execution

Support `coding-agent/src/modes/interactive/components/tool-execution.ts`. [Traceability](../porting/traceability/interactive-tool-execution.md) separates proved behavior from open image work.

## What it must do

- [x] Limit aggregate text output to head50 + marker + tail50, retaining interleaved image blocks and raw UTF-16 text/JSON. A final newline terminates the last line; it does not add an empty line to the 100-line count.

- [x] Match generic/default/self shells, call/result fallback behavior, renderer state/context and last-component reuse. After a renderer throws, do not pass its visible fallback as the next `lastComponent`.
- [x] Omit elapsed labels before results unless showLiveElapsed is enabled; final results retain completion time even without a start timestamp. Keep a timed-out `wait_agent` row and its result visible because no agent report follows.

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

## Known gaps (current cycle)

- [ ] Keep call rows visible and run result renderers while output is hidden; unhide the latest result — no automated test since the TS oracle removal.
- [ ] Completion clocks cover the full JavaScript Date range through the [sole shared date authority](date-format.md) — no automated test since the TS oracle removal.
- [ ] Remove the old per-component interval/poll/deadline behavior; explicit updates drive the component — no automated test since the TS oracle removal.
- [ ] Preserve fractional/nonfinite image width options through Image rendering; [numeric Image proof](image-numeric-options.md) — no automated test since the TS oracle removal.
- [ ] Convert Kitty images asynchronously, followed by the later display update and requestRender. Pending conversions retain removed rows; preserve the index-keyed replacement race and duplicate work — no automated test since the TS oracle removal.

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Tool result contents retain `TextOrImageContent`. Arbitrary `type` strings are invalid `TextContent | ImageContent` and fall under the approved August12 typed-API exclusion. Extra fields on valid blocks are excluded at this renderer API boundary, not claimed as proved: persistence retains raw session-entry JsValue, and this renderer consumes only text/image fields. Any frozen built-in reading extra block properties requires reassessment.

- The component exposes the actual inherited Container for add/remove/clear. Subsequent updates keep the same shell behavior; root mutation is not a detached copy. Constructor showImages/hideOutput/imageWidthCells use nullish defaults and preserve f64 width values.
