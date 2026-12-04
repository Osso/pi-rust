# Google GenerateContent streams

The Google Generative AI and Google Vertex adapters build GenerateContent requests, consume `GenerateContentResponse` streams and apply provider-specific stream options. Frozen sources are `packages/ai/src/api/google-shared.ts`, `packages/ai/src/api/google-generative-ai.ts` and `packages/ai/src/api/google-vertex.ts` at the [source lock](../porting/source-lock.json). [Traceability](../porting/traceability/google-client.md) records the shared SDK boundary.

## What it must do

- [x] Check the model before `contents`. Reject an explicit `contents: []` with `contents are required` before building the request URL or sending HTTP. Do not apply this check to omitted or `null` SDK fields. For `messages: []`, both AI Studio and Vertex report the error without adding dummy content or sending a request.
- [x] Decode response bytes across chunk boundaries. Strip one leading UTF-8 byte order mark, preserve one inside message text, and replace malformed bytes without corrupting the next valid character.
- [x] Remove one leading UTF-8 byte order mark before parsing a Google JSON error body, reporting a plain-text error body, or reading a Vertex OAuth token response. Preserve byte order marks inside message text.
- [x] Deliver complete buffered `data:` frames in order before reading the next response chunk or reporting a later error. Ignore standalone ping and comment frames. Apply JavaScript `trim()` before matching `data:`, around its JSON payload, and to the tail at EOF. An empty or whitespace-only tail ends normally; an unterminated nonblank tail reports `Incomplete JSON segment at the end`.
- [x] Return the first error from public `GoogleStream::next_chunk` once. Every later call returns `None` without reading or parsing more data.
- [x] For a final non-OK response, parse the body as JSON if Fetch's combined `Content-Type` value contains the case-sensitive substring `application/json`. Otherwise, read it as text.
- [x] When a final non-OK response body is read and parsed successfully, set the direct client's error status only for HTTP 400–599. Preserve the body-based message for final 3xx responses, without attaching an API status.
- [x] If a complete body chunk in an HTTP 200 stream is a bare JSON error with a numeric code from 400 through 599, report its status and the entire chunk using JavaScript JSON key order and string escaping.
- [x] Keep each text/thinking part in one response chunk as a separate content block. Merge continuation parts across chunks when their kind stays the same.
- [x] Treat a part with no text, a nonempty `thoughtSignature`, and no `functionCall` as an empty text part. The `thought` flag selects text or thinking, and the signature stays on that block. A function-call part must not create an extra empty text block.
- [x] Replay text, thinking and function-call signatures only for the same provider, API and model. Accept one or more ASCII characters in `[A-Za-z0-9+/_-]` followed by zero, one or two `=` characters, with total length divisible by four. Preserve accepted strings unchanged; do not decode or normalize them. Never treat `skip_thought_signature_validator` as a real signature.
- [x] Keep empty or whitespace-only text and thinking parts on replay only when they have a valid signature. For a function call without a usable signature, emit `skip_thought_signature_validator` only on AI Studio when the model has reasoning enabled or its ID contains `gemini-3` or `gemini-2.5` (case-insensitive). Vertex and other AI Studio models omit the signature.
- [x] Mark the stream finished only for a truthy `finishReason`. Convert tool calls to `toolUse` only when the mapped reason is `stop`; preserve `length` and error reasons. If the stream ends first, close the current block and then fail with `Google stream ended without finishReason`.
- [x] Apply chunk usage before reporting a truthy `promptFeedback.blockReason` as `Prompt blocked: ...`; retain usage and exact UTF-16 reason text in the error result. An empty block reason does not block the response.
- [x] Apply JavaScript `trim()` to the SDK's `GOOGLE_GEMINI_BASE_URL` and `GOOGLE_VERTEX_BASE_URL` process environment overrides before constructing the request URL.
- [x] On Vertex, convert `publisher/model/extra` to `publishers/publisher/models/model` and discard segments after the second. Leave valid names that start with `models/`, `projects/`, or `publishers/` unchanged at this step. On AI Studio, keep `models/` and `tunedModels/` names unchanged and add `models/` to other names without splitting them.
- [x] For complete `contents` supplied by `onPayload`, both AI Studio and Vertex omit a `null` `role` and omit `null` values for currently supported top-level part fields. Keep parts in order and preserve `text: ""`, `thoughtSignature: ""`, and `thought: false`. This rule applies at the content and part levels.
- [x] In request `contents` supplied by `onPayload`, AI Studio must omit null `id`, `args`, and `name` inside a non-null `functionCall`, and null `data` and `mimeType` inside a non-null `inlineData`. Vertex must pass these objects through unchanged. Neither adapter filters null values inside a non-null `functionCall.args` object.
- [x] After `onPayload` replaces the payload, AI Studio must reject a present `functionCall.partialArgs`, `functionCall.willContinue`, or `inlineData.displayName` before HTTP, even when its value is `null`. This applies to `contents` supplied as an array of content objects and to an object-valued `config.systemInstruction` with a `parts` array. AI Studio checks `contents` before the system instruction and checks parts in array order. Within one part, `partialArgs` takes precedence over `willContinue`, and either takes precedence over `inlineData.displayName`. Vertex must pass the non-null `functionCall` and `inlineData` objects through unchanged, including these members. This specifies request conversion only, not live API acceptance.
- [x] After `onPayload` replaces the payload, omit `config.systemInstruction`, `config.toolConfig`, and `config.tools` from the AI Studio and Vertex request bodies when their values are `null`. Keep `config.temperature: 0` as `generationConfig.temperature: 0`.
- [x] For `config.tools[].functionDeclarations` in a complete replacement from `onPayload`, Vertex copies non-null `description`, `name`, `parameters`, `parametersJsonSchema`, `response`, and `responseJsonSchema` in that order. AI Studio passes each declaration through unchanged. Both adapters preserve non-null schemas unchanged, including nested `default: null`.
  - [x] Vertex must reject a present declaration `behavior` field, even if its value is `null`, before it converts `config.toolConfig` and before it sends HTTP. AI Studio must pass the field through unchanged.
- [x] After `onPayload` replaces the payload, Vertex rejects a present `config.enableEnhancedCivicAnswers`, including `false` and `null`, after it checks the model and contents and before it sends HTTP. AI Studio sends `false` as `generationConfig.enableEnhancedCivicAnswers` and omits the field when its value is `null`.
- [x] For a present, non-null `config.toolConfig` object supplied by `onPayload`, omit missing or `null` `retrievalConfig` and `functionCallingConfig` on both adapters. When both remain, write `retrievalConfig` before `functionCallingConfig` in the JSON body. Keep a present object as `"toolConfig":{}` if no fields remain after conversion.
- [x] For a non-null `functionCallingConfig`, Vertex copies the nested value verbatim, including key order. AI Studio writes only non-null `allowedFunctionNames` and `mode`, in that order, subject to the rejection below.
- [x] For JSON payloads supplied by `onPayload`, AI Studio rejects a present `config.toolConfig.functionCallingConfig.streamFunctionCallArguments` before HTTP, including `false` and `null`. Vertex sends the supplied value unchanged in `toolConfig.functionCallingConfig`.
- [x] For JSON payloads supplied by `onPayload`, Vertex rejects a present `config.toolConfig.includeServerSideToolInvocations` before HTTP, including `false` and `null`. AI Studio sends `true` or `false` in `toolConfig.includeServerSideToolInvocations` and omits the field when its value is `null`.
- [x] Merge model headers before caller headers. Caller values replace matching names case-insensitively, and a caller `null` value removes an earlier header.
- [x] Validate `config.httpOptions.headers` from `onPayload` before sending HTTP on the Studio and Vertex API-key paths. Reject invalid names and values with NUL, CR, or LF after trimming surrounding HTTP whitespace. Report the Node `Headers.append` error.
- [x] Use the authorized-user or service-account ADC quota project for the Vertex `x-goog-user-project` header. A nonempty process `GOOGLE_CLOUD_QUOTA_PROJECT` overrides the file during default discovery, not when Pi supplies a credential filename. An explicit request header wins, even if empty. API-key mode does not add an ADC quota header.
- [x] Expose optional `GoogleChunk.prompt_feedback.block_reason` as `JsString` so the stream error preserves source string units.
- [x] For Gemini 3 models and Studio Gemma 4, use a string `thinkingLevelMap` value as the case-insensitive Google thinking level; use the provider's normal level when no string mapping exists.
- [x] Apply `timeoutMs` only while waiting for response headers. Do not cut off a response body that continues after headers arrive.
- [x] Keep the caller's abort signal active after response headers so it can interrupt a body that is still streaming.
- [x] Expose retry delay metadata from RetryInfo details or retry-delay text in a Google error message; leave it absent when no delay is available.

## How it works

- [Google Generative AI traceability](../porting/traceability/google-generative-ai.md)
- [Google Vertex traceability](../porting/traceability/google-vertex.md)
- [Shared Google client](../porting/traceability/google-client.md)
- [Shared request conversion](../porting/traceability/google-shared.md)
- [Google function-result conversion](google-function-results.md)

## Implementation inventory

- `crates/pi-ai/src/api/google_shared.rs` — history conversion, signature validation and replay.
- `crates/pi-ai/src/api/google_client.rs` — Google stream chunk decoding, part reduction, finish handling, prompt feedback, and header merging.
- `crates/pi-ai/src/api/google_generative_ai.rs` — Google Generative AI stream completion.
- `crates/pi-ai/src/api/google_vertex.rs` — Google Vertex stream completion.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_google_api/signature_replay.rs` — actual-source Studio and Vertex request bodies for signature alphabets, length, padding, sentinel, signed blank parts and model/provider switches; includes a non-thinking Studio control.
- `crates/pi-ai/tests/differential_google_api.rs::google_stream_repin_cases_match_frozen_for_both_adapters` — actual-source Studio and Vertex scenarios for part handling, terminal reasons, prompt blocking, and header merge behavior.
- `crates/pi-ai/tests/differential_google_api.rs::google_prompt_block_reason_preserves_unpaired_utf16_for_both_adapters` — lossless actual-source comparison for unmatched UTF-16 block-reason text.
- `crates/pi-ai/tests/differential_google_api.rs::google_thinking_level_maps_match_frozen_for_both_apis` — actual-source request comparison for Gemini 3 maps and Studio Gemma 4.
- `crates/pi-ai/tests/differential_google_api.rs::google_retry_after_metadata_matches_frozen_for_both_apis` — actual-source retry metadata from RetryInfo details and prose.
- `crates/pi-ai/tests/differential_google_api.rs::google_sdk_global_endpoint_overrides_match_in_an_isolated_process` — actual-source quota header comparison for Vertex ADC and API-key requests.
- `crates/pi-ai/tests/google_api.rs::google_timeout_covers_response_headers_but_not_stream_body` — delayed fetch verifies header timeout, long body completion, and caller abort for both adapters.
- `crates/pi-ai/tests/google_api.rs::gemini_http_error_uses_json_body_with_duplicate_content_type_headers` — raw HTTP/1 loopback on the default transport; see the [separate pinned SDK control](../porting/traceability/google-client.md#final-non-ok-http-response-api-status-vs-adapter-message).
- `crates/pi-ai/tests/differential_google_api.rs` — `google_empty_messages_and_model_validation_order_match_frozen` compares both adapter errors and request counts with the pin.
- `crates/pi-ai/tests/differential_google_api/payload_http_options.rs::payload_replacement_null_contents_google_{generative_ai,vertex}` — pinned SDK and loopback comparison for nulls at the content and part levels and inside `functionCall` and `inlineData`.
- `crates/pi-ai/tests/differential_google_api/payload_http_options.rs::payload_replacement_matches_null_and_string_config` — pinned SDK and loopback wire comparison for null, empty, and non-ASCII system instructions, null tool settings, and numeric zero on both adapters.
- `crates/pi-ai/tests/differential_google_api.rs::payload_replacement_civic_answers_matches_frozen` — compares both adapters with the pinned SDK for `false` and `null`, including zero Vertex requests, the exact error, and the AI Studio request field.
- `oracle/google-api-oracle.ts` — dispatches to the frozen provider modules.

## Known gaps (current cycle)

No gaps remain in this scoped stream contract. Broader SDK and ADC gaps remain in the linked provider traces.

## Out of scope

Credential discovery, provider endpoint construction, SDK transport faults, and the remaining generic header-helper delta stay in their separate traceability rows. Live provider traffic and redirect-follow behavior are not part of this contract.
