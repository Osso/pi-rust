# Shared message transformation

The shared transform adapts conversation messages before provider request conversion. Its pinned source is `packages/ai/src/api/transform-messages.ts`; Rust behavior is recorded in [traceability](../porting/traceability/transform-messages.md). [Anthropic Messages](anthropic-messages.md) uses the errored-tool image behavior.

## What it must do

See Known gaps.### Errored tool-result images


## How it works
- [Shared transform traceability](../porting/traceability/transform-messages.md)
- [Anthropic Messages](anthropic-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/transform_messages.rs` — shared message transformations and errored-tool image relocation.

## Tests asserting this spec
None.

## Known gaps (current cycle)

- [ ] Move images from errored tool results into trailing context after the grouped tool results — no automated test since the TS oracle removal.
- [ ] Add a caption that identifies the errored tool call, and preserve moved image order — no automated test since the TS oracle removal.
- [ ] Replace moved images in the original error result with the established text placeholder — no automated test since the TS oracle removal.
- [ ] Leave successful tool results and errored results without images unchanged — no automated test since the TS oracle removal.
None for errored-tool image relocation.

## Out of scope
- Other message transformations. They remain covered by their existing contract and traceability.
- JavaScript object identity or in-place mutation; built-in Rust consumers read transformed messages into provider request values.
