# Shared message transformation

The shared transform adapts conversation messages before provider request conversion. Its pinned source is `packages/ai/src/api/transform-messages.ts`; Rust behavior is recorded in [traceability](../porting/traceability/transform-messages.md). [Anthropic Messages](anthropic-messages.md) uses the errored-tool image behavior.

## What it must do

### Errored tool-result images

- [x] Move images from errored tool results into trailing context after the grouped tool results.
- [x] Add a caption that identifies the errored tool call, and preserve moved image order.
- [x] Replace moved images in the original error result with the established text placeholder.
- [x] Leave successful tool results and errored results without images unchanged.


### Hosted tool records

- [x] Never replay hosted results or text citations, including to `anthropic-messages`: their encrypted fields validate only on the account that produced them, and a proxy may route a later request through another account (live failure 2026-12-09: HTTP 400 `Invalid encrypted_content in search_result block`). The stored transcript keeps them.
- [x] Replay a hosted call in its original form while it waits for its result. The provider answers a hosted call made beside a client tool call only in the next request, and only when that request returns the original call followed by nothing but tool results (live probe 2026-12-22; any other message gives HTTP 400 `was found without a corresponding web_search_tool_result block`). This applies to the last assistant message, on the same provider, API and model, when the call has no result.
- [x] For every API, project each other hosted block to a tool record in the same position. The record says that the provider ran the call and that its output is not assistant text; a call without a result says so. Include the query, result count, titles, URLs or error code; exclude opaque tokens. With the earlier bare summary, Opus denied in 4 of 4 probes that a completed search had run; with the record it confirmed it in 4 of 4. Do not synthesize local tool results for hosted calls.

## How it works
- [Shared transform traceability](../porting/traceability/transform-messages.md)
- [Anthropic Messages](anthropic-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/transform_messages.rs` — shared message transformations and errored-tool image relocation.

## Tests asserting this spec
- `crates/pi-ai/tests/transform_messages.rs::hosted_search_projects_to_text_in_responses_payload` — transformed content, actual Responses request items, error summaries, and the same summaries for `anthropic-messages`.
- `crates/pi-ai/tests/anthropic_messages.rs::errored_tool_images_follow_grouped_results_in_order` — checks grouped results, placeholder, caption, image order, and unaffected results on the request wire.

## Out of scope
- Other message transformations. They remain covered by their existing contract and traceability.
- JavaScript object identity or in-place mutation; built-in Rust consumers read transformed messages into provider request values.
