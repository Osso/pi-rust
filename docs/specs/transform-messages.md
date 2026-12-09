# Shared message transformation

The shared transform adapts conversation messages before provider request conversion. Its pinned source is `packages/ai/src/api/transform-messages.ts`; Rust behavior is recorded in [traceability](../porting/traceability/transform-messages.md). [Anthropic Messages](anthropic-messages.md) uses the errored-tool image behavior.

## What it must do

### Errored tool-result images

- [x] Move images from errored tool results into trailing context after the grouped tool results.
- [x] Add a caption that identifies the errored tool call, and preserve moved image order.
- [x] Replace moved images in the original error result with the established text placeholder.
- [x] Leave successful tool results and errored results without images unchanged.


### Hosted tool records

- [x] Keep Anthropic hosted blocks and text citations when replaying to `anthropic-messages`.
- [x] For other APIs, project each hosted block to ordinary assistant text in the same position. Include the search query, result count, titles, URLs or error code; exclude opaque tokens. Do not synthesize local tool results for hosted calls.

## How it works
- [Shared transform traceability](../porting/traceability/transform-messages.md)
- [Anthropic Messages](anthropic-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/transform_messages.rs` — shared message transformations and errored-tool image relocation.

## Tests asserting this spec
- `crates/pi-ai/tests/transform_messages.rs::hosted_search_projects_to_text_in_responses_payload` — transformed content, actual Responses request items, error summaries and same-API replay.
- `crates/pi-ai/tests/anthropic_messages.rs::errored_tool_images_follow_grouped_results_in_order` — checks grouped results, placeholder, caption, image order, and unaffected results on the request wire.

## Out of scope
- Other message transformations. They remain covered by their existing contract and traceability.
- JavaScript object identity or in-place mutation; built-in Rust consumers read transformed messages into provider request values.
