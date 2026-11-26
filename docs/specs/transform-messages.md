# Shared message transformation

The shared transform adapts conversation messages before provider request conversion. Its pinned source is `packages/ai/src/api/transform-messages.ts`; Rust behavior is recorded in [traceability](../porting/traceability/transform-messages.md). Provider contracts that use the errored-tool image behavior are [Anthropic Messages](anthropic-messages.md) and [Bedrock ConverseStream](bedrock-converse-stream.md).

## What it must do

### Errored tool-result images
- [x] Move images from errored tool results into trailing context after the grouped tool results.
- [x] Add a caption that identifies the errored tool call, and preserve moved image order.
- [x] Replace moved images in the original error result with the established text placeholder.
- [x] Leave successful tool results and errored results without images unchanged.

## How it works
- [Shared transform traceability](../porting/traceability/transform-messages.md)
- [Anthropic Messages](anthropic-messages.md)
- [Bedrock ConverseStream](bedrock-converse-stream.md)

## Implementation inventory
- `crates/pi-ai/src/api/transform_messages.rs` — shared message transformations and errored-tool image relocation.
- `crates/pi-ai/tests/differential_anthropic_messages.rs` — verifies Anthropic request output against the pinned source.
- `crates/pi-ai/tests/differential_bedrock_converse_stream.rs` — verifies Claude and non-Claude Bedrock request output against the pinned source.

## Tests asserting this spec
- `crates/pi-ai/tests/differential_anthropic_messages.rs`
- `crates/pi-ai/tests/differential_bedrock_converse_stream.rs`

## Known gaps (current cycle)
None for errored-tool image relocation.

## Out of scope
- Other message transformations. They remain covered by their existing contract and traceability.
- JavaScript object identity or in-place mutation; built-in Rust consumers read transformed messages into provider request values.
