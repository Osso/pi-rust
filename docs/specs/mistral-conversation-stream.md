# Mistral conversation streaming

The Mistral adapter converts streamed chat-completion chunks into assistant events and a final message. The frozen source is `packages/ai/src/api/mistral-conversations.ts` at the [source lock](../porting/source-lock.json). [Traceability](../porting/traceability/mistral-conversations.md) records the SDK and provider boundaries.

## What it must do

- [x] Treat only a truthy `finish_reason` as terminal; `[DONE]` ends iteration but does not satisfy this requirement. If the body closes without a finish reason, report `Mistral stream ended without finish_reason` and keep partial content.
- [x] Merge a tool-call continuation into the open call at the same stream index when the continuation has no `id`.
- [x] Parse complete tool arguments as a JSON object. For malformed input, use empty arguments and retain an `argumentsError` that includes the received text; do not keep a partial parsed prefix.
- [ ] Ignore empty string and text-item content deltas. Do not create empty text blocks or text events for them.
- [ ] Map `finish_reason: error` to the retryable message `Provider stopped with: error (server error)`. Map any other unknown truthy finish reason to a non-retryable error with `Provider stopped with: <reason>`.
- [ ] Merge affinity default, model, and caller headers case-insensitively in that order. A later `null` removes an earlier provider header; removing a provider header must not remove an SDK default such as API-key authorization.
- [ ] Apply `timeoutMs` only while waiting for response headers. Report `Mistral response headers timed out after <n>ms`, preserve caller aborts, and continue streaming a body after headers even when it lasts longer than `timeoutMs`.

## How it works

- [Mistral conversation traceability](../porting/traceability/mistral-conversations.md)
- [JSON parsing traceability](../porting/traceability/json-parse.md)

## Implementation inventory

- `crates/pi-ai/src/api/mistral_conversations.rs` — request conversion, stream events, and final-message construction.
- `crates/pi-ai/src/utils/json_parse.rs` — shared complete and incremental tool-argument parsing.

## Tests asserting this spec

- `crates/pi-ai/tests/mistral_conversations.rs::errors_when_stream_ends_without_finish_reason_and_keeps_partial_text`
- `crates/pi-ai/tests/mistral_conversations.rs::parses_native_thinking_text_tool_call_continuations_and_cached_usage`
- `crates/pi-ai/tests/mistral_conversations.rs::malformed_final_tool_arguments_report_the_complete_input`
- `crates/pi-ai/tests/differential_mistral_conversations.rs::mistral_stream_without_finish_reason_matches_frozen`
- `crates/pi-ai/tests/differential_mistral_conversations.rs::mistral_tool_call_continuation_without_id_matches_frozen`
- `crates/pi-ai/tests/differential_mistral_conversations.rs::mistral_malformed_final_tool_arguments_match_frozen`
- `crates/pi-ai/tests/differential_mistral_conversations.rs::mistral_valid_sdk_events_preserve_full_native_snapshots` — confirms `[DONE]` alone does not replace a missing finish reason.
- `crates/pi-ai/tests/mistral_conversations.rs::ignores_empty_text_deltas_around_thinking`
- `crates/pi-ai/tests/mistral_conversations.rs::maps_frozen_finish_reasons_without_raw_metadata`
- `crates/pi-ai/tests/mistral_conversations.rs::null_provider_headers_remove_model_and_session_defaults`
- `crates/pi-ai/tests/mistral_conversations.rs::caller_null_header_removes_model_default_but_keeps_session_affinity`
- `crates/pi-ai/tests/mistral_conversations.rs::caller_header_replaces_session_affinity_without_case_sensitivity`
- `crates/pi-ai/tests/mistral_conversations.rs::caller_abort_while_waiting_for_headers_is_not_reported_as_timeout`
- `crates/pi-ai/tests/mistral_conversations.rs::times_out_while_waiting_for_response_headers`
- `crates/pi-ai/tests/mistral_conversations.rs::header_timeout_does_not_abort_a_slow_stream_body`

## Known gaps (current cycle)

- [ ] Verify the e731bb033 header merge, header-only timeout, empty-delta, and finish-reason behaviors. Focused Rust proof is pending.

The internal missing-array-item guard remains under the approved reference-identity gap in traceability.

## Out of scope

The internal missing-array-item exception for a mutated partial array remains under the approved reference-identity gap. Broader SDK callback, nested-validation, exotic runtime-shape, and OS-boundary gaps remain in the linked Mistral traceability page.
