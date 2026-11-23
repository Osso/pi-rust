# Google GenerateContent streams

The Google Generative AI and Google Vertex adapters consume `GenerateContentResponse` streams. Frozen sources are `packages/ai/src/api/google-generative-ai.ts` and `packages/ai/src/api/google-vertex.ts` at the [source lock](../porting/source-lock.json). [Traceability](../porting/traceability/google-client.md) records the shared streaming boundary.

## What it must do

- [x] Keep each text/thinking part in one response chunk as a separate content block. Merge continuation parts across chunks when their kind stays the same.
- [x] Treat a part with no text, a nonempty `thoughtSignature`, and no `functionCall` as an empty text part. The `thought` flag selects text or thinking, and the signature stays on that block. A function-call part must not create an extra empty text block.
- [x] Mark the stream finished only for a truthy `finishReason`. Convert tool calls to `toolUse` only when the mapped reason is `stop`; preserve `length` and error reasons. If the stream ends first, close the current block and then fail with `Google stream ended without finishReason`.
- [x] Apply chunk usage before reporting a truthy `promptFeedback.blockReason` as `Prompt blocked: ...`; retain usage and exact UTF-16 reason text in the error result. An empty block reason does not block the response.
- [x] Merge model headers before caller headers. Caller values replace matching names case-insensitively, and a caller `null` value removes an earlier header.
- [x] Expose optional `GoogleChunk.prompt_feedback.block_reason` as `JsString` so the stream error preserves source string units.

## How it works

- [Google Generative AI traceability](../porting/traceability/google-generative-ai.md)
- [Google Vertex traceability](../porting/traceability/google-vertex.md)
- [Shared Google client](../porting/traceability/google-client.md)
- [Google function-result conversion](google-function-results.md)

## Implementation inventory

- `crates/pi-ai/src/api/google_client.rs` — Google stream chunk decoding, part reduction, finish handling, prompt feedback, and header merging.
- `crates/pi-ai/src/api/google_generative_ai.rs` — Google Generative AI stream completion.
- `crates/pi-ai/src/api/google_vertex.rs` — Google Vertex stream completion.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_google_api.rs::google_stream_repin_cases_match_frozen_for_both_adapters` — actual-source Studio and Vertex scenarios for part handling, terminal reasons, prompt blocking, and header merge behavior.
- `crates/pi-ai/tests/differential_google_api.rs::google_prompt_block_reason_preserves_unpaired_utf16_for_both_adapters` — lossless actual-source comparison for unmatched UTF-16 block-reason text.
- `oracle/google-api-oracle.ts` — dispatches to the frozen provider modules.

## Known gaps (current cycle)

No stream-specific gaps remain in the verified matrix. Broader SDK, ADC, and generic header-helper gaps are listed in the linked provider traces.

## Out of scope

Credential discovery, provider endpoint construction, SDK transport faults, and the remaining generic header-helper delta stay in their separate traceability rows. Live provider traffic is not part of this contract.
