# Anthropic Messages

The Anthropic Messages adapter converts shared chat messages to Anthropic requests and streams provider events into assistant-message events. Implementation details are in [traceability](../porting/traceability/anthropic-messages.md) and the shared [message transform contract](transform-messages.md).

## What it must do

### Request conversion
- [x] Preserve a root JSON Schema `$schema` key in tool input schemas.
- [x] Move images out of errored tool results and place their caption and image blocks after the grouped tool results.
- [x] Replay Anthropic server tool calls and tool result blocks in their original assistant content order, with opaque result content and citations intact.

### Streaming and errors
- [x] Retain `server_tool_use` (including streamed JSON input) and `*_tool_result` blocks as additive lossless `anthropicHostedTool` session records. They are provider-owned and never dispatched as local tool calls. Retain initial text citations and `citations_delta` records without losing subsequent text or changing block order.
- [x] Within one replayed assistant turn, a text block that follows `tool_use` blocks (such as a replayed hosted-tool summary after a client tool call) moves before those `tool_use` blocks, but never before a thinking or redacted-thinking block: text ahead of signed thinking changes its verified prefix. Anthropic rejects text after `tool_use` with "does not support assistant message prefill" (2026-12-10; `text_after_signed_thinking_does_not_move_before_it`).
- [x] Display hosted searches in the interactive assistant message with the query, result count and result titles; do not display opaque result tokens.
- [x] At a blank line, an empty SSE event name with no `data:` lines does not dispatch. Keep the raw lines so they can appear in a later event’s parse error. A `data:` line with an empty value counts as one line: dispatch the SSE frame and clear its raw context.
- [x] Remove one leading UTF-8 byte order mark from a completed HTTP error body before parsing JSON or reporting plain text. Preserve byte order marks inside the error message.
- [x] Report an event reader error once. Later reads return `Ok(None)`, even if the reader buffered another event before the error.
- [x] Keep message-start usage when a `message_delta` event omits usage.
- [x] When `message_delta` usage reports `server_tool_use` requests (web_search, web_fetch), keep the summed input, output and cache fields for cost, and set `totalTokens`, the context size that compaction uses, to the `message_start` prompt (input and cache tokens) plus the output. The summed prompt counts the context once per sampling iteration (user report 2026-12-18: a summed web_search usage of 483k compacted a 237k context). The search results are counted by the next response's usage. Test: `anthropic_messages::stream_events::server_tool_usage_sizes_the_context_by_the_first_prompt`.
- [x] For a model with `compat.movesSystemPromptAfterFirstUser`, start `messages` with a constant user message (`Pi session.`) and a constant assistant message (`Ready.`). CLIProxyAPI with a Claude login moves the system prompt behind the first user message; without the constant messages each compaction writes the system prompt to the cache again. Measured 2026-12-27 on `opus` with an 11.7k prompt and a changed first message: 0 and 524 tokens read without them, 11.7k with them. Set the flag only for models behind such a proxy. Test: `anthropic_messages::effort::a_changed_first_message_keeps_a_constant_opening_when_the_proxy_moves_the_system_prompt`.
- [x] If reading an HTTP error body fails, discard partial bytes and use the read failure as error text. Preserve raw string rejections and serialize object rejections as JSON before applying Anthropic's status error formatting.
- [x] Report the provider error text for the `sensitive` stop reason.
- [x] Expose retry delay from a `Retry-After` response header in milliseconds, and parse a supported retry-delay phrase from the error text when the header is absent.
- [x] For a structured Anthropic proxy HTTP 429 `rate_limit_error` that reports a model-wide credential cooldown with a retry delay above the configured positive cap, stop the request without retrying, sleeping for that delay, or falling back. Prefer retry headers to the aggregate reset duration. Retain the full delay in `AssistantMessage.retry_after_ms`, keep rate-limit classification, and display the model and UTC reset time without the per-credential list. Accept the aggregate summary with or without `via provider <name>` before `(last error: ...)`. Display that provider clause only when the proxy supplies it. Read the saved UTC reset time from either output form. Leave the default cap and all other retry paths unchanged.

## How it works
- [Anthropic Messages traceability](../porting/traceability/anthropic-messages.md)
- [Shared tool-result image transformation](transform-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/anthropic_messages.rs` with `messages.rs`, `params.rs` and `events.rs` — request conversion, stream event handling, and provider error mapping.
- `crates/pi-ai/src/api/transform_messages.rs` — shared errored-tool image relocation.
- `crates/pi-ai/tests/anthropic_messages.rs` — native request, usage, stop-reason, and retry behavior tests.

## Tests asserting this spec
- `crates/pi-ai/tests/anthropic_messages.rs`
- `crates/pi-ai/src/api/openai_sdk/tests.rs` — tests for Anthropic error-body read rejection and raw string/object formatting.

- `crates/pi-ai/tests/anthropic_messages.rs::hosted_search_blocks_survive_stream_storage_and_replay` — ordered SSE blocks, citation-bearing text, serialization, and replay as summary text without hosted blocks, citations or opaque tokens.
- `crates/pi-ai/tests/anthropic_messages/request_shaping.rs` — `a_stored_search_without_a_result_is_recorded_and_not_run` (sent before the `tool_use`) and `a_completed_search_is_recorded_as_tool_output_without_encrypted_fields`.
- `crates/pi-coding-agent/tests/interactive_components_c.rs::assistant_renders_hosted_search_card_without_opaque_payload` — visible result summary and answer order.
- `crates/pi-ai/tests/anthropic_messages.rs::root_tool_schema_keyword_reaches_anthropic_request` — checks the root `$schema` value on the wire.
- `crates/pi-ai/tests/anthropic_messages.rs::errored_tool_images_follow_grouped_results_in_order` — checks the relocation and grouped wire content.
- `crates/pi-ai/tests/anthropic_messages.rs::empty_sse_data_dispatches_and_clears_raw_error_context` — checks raw diagnostic context after both empty-frame variants.
- `crates/pi-ai/tests/anthropic_messages.rs::http_error_body_strips_only_initial_bom` — checks both JSON and plain text error messages.
- `crates/pi-ai/tests/anthropic_messages/transport_errors.rs` and `crates/pi-ai/tests/retry_after.rs` — check above-cap cooldown responses and saved reset times with and without a provider clause.

## Known gaps (current cycle)
- SDK injection and runtime-specific cancellation/body boundaries remain recorded in [traceability](../porting/traceability/anthropic-messages.md).

## Out of scope
- Injected SDK clients, SDK runtime cancellation objects, and missing-response-body representation; these are existing native runtime boundaries.
- Live provider requests.
