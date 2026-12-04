# Anthropic messages traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The shared adapter remains; Copilot-specific auth, beta and header paths are excluded.

Frozen: `packages/ai/src/api/anthropic-messages.ts` at [source lock](../source-lock.json), 1185 lines. Native: `crates/pi-ai/src/api/anthropic_messages.rs`, SDK request helper `anthropic_sdk.rs`, lazy wrapper `anthropic_messages_lazy.rs`.

## Whole-module audit (2026-10-25)

| Source exports / branches | Proof |
|---|---|
| `AnthropicEffort`, `AnthropicThinkingDisplay`, `AnthropicOptions`, `stream`, `streamSimple` | original whole-provider request/event matrix, 26 native behaviors, direct Simple acquisition matrix; native effort retains every mapped string, not enum re-parsing |
| `resolveCacheRetention`, `getCacheControl`, compatibility defaults | explicit/PI_CACHE_RETENTION/default, none, long TTL capability, cache on system/last user/final tool; original source requests and native cache tests |
| Claude Code names/version, `isOAuthToken`, `createClient`, merge/has/auth helpers | API-key, OAuth and Copilot branches; Claude Code2.1.75 identity/tool-name roundtrip; beta ordering, session affinity, model/dynamic/caller overrides and header-owned auth; original full wire fixtures |
| `buildParams`, `convertMessages`, `convertContentBlocks`, tool-result grouping, `convertTools` | exact ordered body bytes; user text/blocks/empty/image filtering, text/thinking/redacted/tool replay, signature capability, consecutive results, root `additionalProperties`/`$defs`/`definitions`, and eager/cache flags; no old strict/deferred/tool-reference paths |
| `normalizeToolCallId` | Native per-UTF-16-unit replacement, then hash-suffix truncation to64 units; current frozen request differential uses two long IDs that share the clipped prefix and differ only in the suffix. |
| thinking/temperature/metadata/tool choice, `mapThinkingLevelToEffort` | adaptive/budget/disabled/off-null capability, custom native effort mappings, shared budget/context clamp, temperature restrictions, user_id and named/default choices; original request matrix |
| SDK request retries and per-attempt headers | actual SDK maxRetries; native ignores source-unused maxRetryDelayMs except for the approved model-wide proxy cooldown below; new2ms-hint/1ms-old-cap regression. [Shared current SDK hint proof](provider-retry.md) covers the zero-ms/seconds precedence in both actual SDKs |
| SDK non-2xx HTTP error bodies | **Completed reads:** `anthropic_http_error_body_bom_{json,plaintext}_matches_frozen` compares HTTP 400 JSON and HTTP 500 plain-text bodies. Whole-body UTF-8 decoding removes one leading BOM and preserves interior U+FEFF. These are not SSE frames. **Rejected reads:** `anthropic_body_read_rejection_*` checks that a raw string with an unmatched UTF-16 unit or a raw object replaces the partial body in the status diagnostic. Pinned SDK observations, including the completed empty-body control: `target/verify-pinned-anthropic-read-rejection.log`. |
| SDK abort before response headers | `aborting_before_response_headers_emits_sdk_error_message` aborts an in-flight HTTP request and checks the error event and result for `Request was aborted.` |
| `flushSseEvent`, `decodeSseLine`, line splitting, `iterateSseMessages`, `iterateAnthropicEvents` | Pinned `anthropic-messages.ts:371–394` flushes the UTF-8 decoder before the final line and event. Frozen string-chunk fixtures cover BOM, CRLF, repaired JSON, ignored/error events, EOF and required `message_stop`. A two-chunk `event:error` fixture mixes LF, CR and split CRLF. Comments and unknown fields do not enter the error text; leading, interior, and trailing empty `data:` lines are preserved, with the final line unterminated at EOF. Native `sse_error_preserves_text_across_utf8_chunks_and_clean_eof` exercises `Utf8StreamDecoder` with raw bytes: split leading BOM, embedded U+FEFF, invalid byte before a split emoji, and an incomplete scalar at EOF. The line-break search skips buffered text except for a trailing CR. Native `sse_error_scans_lines_across_raw_reads` checks a fragmented Unicode line, split CRLF across an empty read, lone CR and an unterminated final `data:` line. |
| message start/usage, text/thinking/redacted/tool start, all four delta kinds, block stop/scratch cleanup, message_delta | full push-time snapshots and result equality plus native stream tests; final tool arguments use `parseToolCallArguments`, preserve start-only input, and retain parse failures as `argumentsError`; human text/args/errors use existing native carriers |
| `mapStopReason`, final/catch | stop/length/toolUse/pause/sequence/refusal/sensitive/unknown; sensitive/refusal behavior and connection-cause detail match the pinned source; raw callback catch matrix and cleanup retained |
| lazy factory | [shared lazy proof](api-lazy.md), native wrapper dispatch |

Anthropic shares the [SSE field rules](openai-sdk.md#representation), not the byte or line reader. `Utf8StreamDecoder` removes one stream-leading BOM; the text buffer keeps incomplete lines and defers a trailing CR until the next read or clean EOF. Clean EOF finishes UTF-8 decoding, processes the last line, and attempts a final field flush. Read errors and aborts return errors without that EOF flush.

Pinned `iterateAnthropicEvents` exits when it throws. The native `reader_closes_after_*` tests call `next_event` again after a provider error or body rejection. Queued, unread and partial events do not escape. These are native tests, not direct comparisons with the private generator.

`anthropic_source_sse_retains_raw_after_empty_event_only_block` compares the parse diagnostic with pinned `flushSseEvent` and `iterateAnthropicEvents`: `event:` with no `data:` retains `raw` across a blank line; an empty `data:` is present and makes the flush clear that state.

VERIFIED: current-pin scenario42 supplies nonempty text/thinking/signature fields at `content_block_start`, then errors before block stop; native event snapshots and final message now retain the supplied start values.

## Re-pin 258073c32 — complete

- VERIFIED — `content_block_start` text, thinking, and signature values are retained before later deltas; `retains_initial_text_thinking_and_signature_from_block_start` passes.
- VERIFIED — consecutive tool results use `group_tool_results` and produce one Anthropic user message per run; `consecutive_tool_results_share_one_user_message` and `groups_only_consecutive_tool_results` pass.
- VERIFIED — `cbf9a9b04` replaces prefix-only tool-ID clipping with hash-suffix truncation. Rust uses `utils::hash::truncate_with_hash`; `anthropic_source_tool_id_replacement_counts_utf16_units` passes on the current source worktree.
- VERIFIED — CRLF pairs split across network chunks decode to the same message as the pinned source.
- VERIFIED — omitted thinking replays only with a nonempty trimmed signature; redacted thinking is omitted when its signature is absent or empty and preserved for truthy signatures.
- VERIFIED — final tool parsing preserves start-only input, repairs valid partial JSON, and stores malformed JSON text in `argumentsError`; `differential_json_parse::` also proves non-object parser inputs against the current pin.
- VERIFIED — tool schemas preserve root `additionalProperties`, `$defs`, and `definitions` in the Anthropic request.
- VERIFIED — a fake-fetch connection failure preserves the deepest cause and code in `errorMessage`.
- TYPE-ONLY — `unknown` return/cast changes and indexed-access adjustments do not alter Rust runtime behavior.
- VERIFIED — `differential_anthropic_messages::` passes 7/7 tests with Node v26.11.1; `anthropic_messages::` passes 27 native tests.

## Re-pin e731bb033 — retry hints, tool-result images, and stop errors

- VERIFIED — root tool schemas preserve `$schema` with the existing dialect keys in the pinned request body.
- VERIFIED — images in errored tool results move after the grouped tool results with a call-identifying caption; the original result keeps the source placeholder. The Anthropic current-source differential covers the full request body.
- VERIFIED — retry-after milliseconds come from the response header or, when absent, the supported provider error text. The current-source matrix covers both forms.
- VERIFIED — missing `message_delta.usage` leaves message-start usage intact; `message_delta_without_usage_preserves_message_start_usage` passes.
- VERIFIED — `sensitive` stop reasons report the pinned error text; `anthropic_source_sensitive_stop_reports_error_text` and `preserves_refusal_and_sensitive_stop_reasons` pass.
- VERIFIED — `anthropic_messages::` passes 34 tests (27 native behaviors and 7 current-source differentials) after this re-pin.

## Approved scoped fix — model-wide proxy credential cooldown

| Scope | Proof |
|---|---|
| Structured Anthropic proxy HTTP 429 reporting a model-wide credential cooldown with a retry delay above the configured cap | Approved Rust delta (2026-12-03): `proxy_cooldown_above_configured_cap_stops_before_retry` failed before the fix (two requests instead of one), then passed with zero elapsed Tokio time, `retryAfterMs: 4965000`, rate-limit classification and the model-specific UTC reset time without credential details. `proxy_cooldown_above_cap_preserves_header_precedence_without_retry_budget` and `proxy_cooldown_preserves_other_sdk_retry_paths` cover header priority, zero retry budget, short/missing hints, positive larger/zero caps and ordinary 429s. Existing frozen fixtures remain unchanged. The coding-agent SDK supplies the configured cap (default 60000); unset direct provider options retain pinned SDK behavior. |

Contract: [Anthropic Messages spec](../../specs/anthropic-messages.md#streaming-and-errors).

## Recorded SDK/runtime gaps

| Status | Boundary |
|---|---|
| gap | Source options.client can bypass construction with an injected SDK client such as AnthropicVertex. Native has no equivalent injected-client field. This is an unported branch, not an inferred approval. |
| gap | Provider-specific post-header/pending-body cancellation exception objects and lifetimes retain a native SDK runtime boundary; shared SDK request reason/deadline and existing provider event proofs remain authoritative. No new runtime-object carrier or further matrix is added under the 2026-10-25 lighter-proof close-out. See [SDK boundary](openai-sdk.md#shared-sdk-reasondeadline-boundary). |
| gap | Rust reads a retryable HTTP error body before it starts the retry delay; the frozen SDK cancels the body and retries without waiting for it to finish. |
| gap | Missing response bodies have no typed native HttpResponse representation. Wrong-typed/exotic runtime JSON, numeric extremes, OS/runtime fault shapes and unmatched units beyond existing opaque/schema carriers use the project bar. An Anthropic `content_block_start.signature` with unmatched UTF-16 units fails explicitly at `ThinkingContent.thinking_signature: Option<String>` under the existing scalar provider-metadata gap; no new carrier is added. |

Current renewal: 23 affected source/SDK tests (one separately invoked diagnostics child), including the original provider matrix and five new Anthropic cases; 27 native Anthropic behaviors. [Exact ledger](../ai-api-repin-proof.md). The first incorrectly filtered behavior command ran zero tests and is not evidence. Approved immutable snapshots/native ownership/fixed native message key order remain unchanged. The Rust-only request.fetch seam is used only for bounded fake-fetch proof, never a live provider.
- Bug-hunt fix (w35): `stream: true` is re-applied after `onPayload` replacement (frozen `{ ...params, stream: true }`); an empty system prompt adds no block (frozen truthiness). Tests `payload_replacement_keeps_streaming_enabled`, `empty_system_prompt_adds_no_system_block`. Gap: the Anthropic SDK's local `Could not resolve authentication method` check (no key/token and neither auth header explicitly nulled) is not reproduced; header-only custom gateway configs reach the server.
