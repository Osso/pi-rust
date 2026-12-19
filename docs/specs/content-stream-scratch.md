# Valid content-stream scratch preservation

Preserve valid runtime output properties from pinned Anthropic Messages, shared OpenAI Responses consumers, and `packages/coding-agent/examples/extensions/custom-provider-anthropic/index.ts`. [Traceability](../porting/traceability/ai-types.md) records the bounded representation and producer proof.

## What it must do

- [x] Preserve optional numeric `index` on text, thinking, and tool-call content in complete event serde round trips, including the source example's `text_start` block with index 3.
- [x] Preserve optional tool `partialJson` verbatim; constructors leave both fields absent. Use the existing JS-number serialization convention for indices, without restricting them to integers.
- [x] Shared Responses tool starts retain initial `partialJson`; deltas accumulate and parse it; arguments.done replaces it and emits only an additional suffix; output_item.done removes it before tool end.
- [x] Anthropic Messages start/delta snapshots retain indices and accumulated tool JSON; stop removes scratch before end snapshots.
- [x] Anthropic Messages errors before block stop remove scratch before error/result snapshots, retaining parsed arguments, text, thinking, usage, and source error ownership.
- [x] Provider failures remove unfinished tool scratch before error/result in Responses and Codex.
- [x] Chat Completions preserves string `delta.content` and array parts with `type: "text"` and a string `text` field in wire order. Text events and the final message contain the same text. Other array parts do not contribute visible text.
- [x] Completions start/delta snapshots retain native `partialArgs` and binary64 `streamIndex`; stream finalization or provider error removes the relevant tool's scratch before end/error snapshots. Fractional indices address distinct interleaved tools without integer narrowing.
- [x] Verify full provider event content, including `index` and `partialJson`.
- [x] Responses start, delta, and arguments.done suffix behavior beyond the native final-argument tests.

## How it works

- [Shared content representation](../porting/traceability/ai-types.md)
- [Anthropic lifecycle and remaining proof boundaries](../porting/traceability/anthropic-messages.md)
- [Responses lifecycle and consumers](../porting/traceability/openai-responses-shared.md#native-tool-scratch-lifecycle)
- [Completions lifecycle](../porting/traceability/openai-completions.md#native-completions-scratch)

## Implementation inventory

- `crates/pi-ai/src/types.rs`: optional content fields and constructor absence.
- `crates/pi-ai/src/api/anthropic_messages/events.rs`: source-matching scratch lifecycle.
- `crates/pi-ai/src/api/openai_responses_shared/stream.rs`: native tool scratch authority and start/delta/done lifecycle.
- `crates/pi-ai/src/api/openai_responses.rs` and `crates/pi-ai/src/api/openai_codex_responses.rs`: failure cleanup at the owning provider boundary.
- Existing workspace struct literals: mechanical `None` initialization only.

## Tests asserting this spec

- `crates/pi-ai/tests/openai_responses_shared.rs`: tool argument parsing and scratch removal on completion and malformed final arguments.

- `crates/pi-ai/tests/types.rs`: complete valid-event serde round trips and absent-field defaults.
- `crates/pi-ai/tests/anthropic_messages.rs::retains_initial_text_thinking_and_signature_from_block_start` — full indexed text/thinking start, delta and end snapshots.
- `crates/pi-ai/tests/anthropic_messages.rs::tool_scratch_is_retained_at_deltas_and_removed_at_stop_or_error` — indexed tool snapshots, accumulated arguments, terminal content and usage for success and provider error.
- `crates/pi-ai/tests/openai_responses_shared.rs::responses_tool_snapshots_accumulate_initial_json_and_emit_only_done_suffix` — full start/delta/end snapshots and emitted argument suffix.
- `crates/pi-ai/tests/lossless_provider_errors.rs::responses_provider_errors_remove_unfinished_tool_scratch_from_terminal_snapshots` — both owning providers retain delta scratch and remove it before terminal error/result.
- `crates/pi-ai/tests/openai_responses_shared.rs::completed_response_rejects_unfinished_tool_call_without_discarding_output` — a completed response event with an unfinished call yields a shared processor error while retaining its buffer.
- `crates/pi-ai/tests/openai_completions.rs::mixed_content_deltas_preserve_code_in_events_and_result` — mixed array and string text in a single stream.
- `crates/pi-ai/tests/openai_completions.rs::fractional_tool_indices_keep_distinct_scratch_until_completion_or_error` — distinct interleaved fractional indices, full partial snapshots, per-tool end and final error cleanup.

## Known gaps (current cycle)

- Keep source-absent customInput behavior removed only where explicitly traced.
- See the [custom Anthropic example](example-custom-anthropic.md).

## Out of scope

Other backend scratch unions, live provider traffic, SDK/reader visibility, and changes to timestamp/error ownership. Valid output fields are not typed-input exclusions.
