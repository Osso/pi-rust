# AI context estimation

Estimate input tokens for context management. See [traceability](../porting/traceability/estimate.md).

## What it must do

- [x] Count UTF-16 units, round up at 3.5 units per token and assign each image 4800 units.
- [x] Count assistant text, thinking and tool-call names plus JSON arguments; estimate user and tool-result content alike.
- [x] Use positive assistant usage only when its timestamp is at least as new as every preceding message timestamp; skip aborted/error responses and add estimated trailing messages. Use reported total tokens or the sum of input, output and cache components.
- [x] Without usable usage, estimate all messages; context inputs also include the system prompt and tool definitions.
- [x] Include complete enumerable tool definitions and use JavaScript JSON number formatting when counting them, including numeric JSON Schema bounds and defaults.

## How it works

- [Module traceability](../porting/traceability/estimate.md).

## Implementation inventory

- `crates/pi-ai/src/utils/estimate.rs` — estimators.

## Tests asserting this spec

- `crates/pi-ai/tests/estimate.rs` — direct behavior, including 3.5-unit rounding.
- `crates/pi-ai/tests/simple_options.rs` — output clamping using the current input estimate.
- `crates/pi-ai/tests/estimate.rs::tool_definition_estimate_counts_json_number_spelling_and_metadata` — 73 tokens for 253 UTF-16 units including schema bounds, defaults and enumerable metadata.

## Out of scope

Exotic runtime values, numeric extremes and lone UTF-16 units beyond existing carriers are out of scope. Existing lossless message, description, metadata and argument carriers remain in use.
