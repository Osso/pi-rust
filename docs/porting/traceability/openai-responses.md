# OpenAI Responses API traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The shared adapter remains; Copilot-specific auth and header paths are excluded.

Frozen: `packages/ai/src/api/openai-responses.ts` at [source lock](../source-lock.json), 305 lines. Native: `crates/pi-ai/src/api/openai_responses.rs`; SDK transport: `openai_sdk.rs`; message/tool/event algorithms: [shared module](openai-responses-shared.md).

## Whole-module audit (2026-10-25)

| Source symbols / branches | Native representation | Behavioral proof |
|---|---|---|
| `OpenAIResponsesOptions`, `buildParams`: model/input/stream/cache/store, truthy maxTokens, temperature, serviceTier including null, function tools | native payload; only the three frozen option fields, no old toolChoice/sampling merge | `responses_options_match_frozen_selection_empty_session_and_sdk_retry`; existing21 scenarios |
| `hasHeader`, `getClientApiKey`: API key, caller Authorization/CF gateway auth, missing/blank key | native header/key checks; direct Simple returns Result | `response_auth_headers_and_service_tier_precedence_match_frozen`, twelve-case `differential_simple_acquisition` |
| `resolveCacheRetention`, `getCompat`, `getPromptCacheRetention` | explicit retention / scoped env / short default; nullish compat defaults; conditional24h | existing none/long/Copilot/proxy/session cases; native lossless registry compat fixtures |
| `createClient`: model→Copilot→nonempty session→caller headers | ordered header merge and shared SDK6.26 request path | exact requests in all source scenarios; empty session omission regression |
| `stream`: output initialization, payload replacement, SDK request options, response callback, start, shared stream, abort/unknown-stop guards, done, catch scratch cleanup | async producer; original callback branding and raw JSON kept | exact events/results; open-tool success/error/incomplete/arguments.done five-case fixture; `differential_api_catches` |
| SDK SSE error envelope with an empty `message` | The serialized error object is the message, with no extra provider prefix. | `sdk_sse_error_with_empty_message_uses_serialized_error` |
| `streamSimple`: synchronous auth, base selection, model reasoning clamp, standard clamp | Result before stream acquisition; lazy wrapper owns async catch | common-pin direct missing/empty auth matrix; simple high scenario; shared base-option differential |
| `getServiceTierCostMultiplier`, `applyServiceTierPricing`: flex0.5, priority/fast ×2 (gpt-5.5 ×2.5), default1; response tier wins | same cost arithmetic and native shared pricing callback | unit pricing table plus current-source request/response-tier differentials |
| lazy factory | native `LazyApi` factory | [lazy EOF/acquisition/uncaught proof](api-lazy.md) |

Genuine REDs removed old-only toolChoice/sampling request fields, empty session headers, dropped valid null serviceTier, and capped SDK retries with pi's unrelated maxRetryDelayMs. SDK retry attempt counts remain exact. Callback catches no longer erase raw rejection strings/objects or branded status/body fields. No frozen logic correction or new dependency.

## Re-pin delta (2026-11-23)

| Changed behavior | Native path and proof |
|---|---|
| VERIFIED — truthy `maxTokens` uses a minimum of 16; `compat.openRouterRouting` is forwarded as the request `provider` field. | `build_params`; frozen scenarios 200 and 209 in `responses_options_match_frozen_selection_empty_session_and_sdk_retry`. |
| VERIFIED — cache affinity uses `session-id`; non-OpenAI HTTP failures use the model provider name; OpenAI failures retain `OpenAI API error`. | `create_client`, provider-aware failure formatting; scenario 0 in `differential_openai_responses_stream` and scenario 205 in the options differential. |
| VERIFIED — usage pricing follows the final `service_tier` after `onPayload`, including adding or removing the field; response service tier still takes precedence. | Frozen scenarios 207–208 in the options differential and `response_auth_headers_and_service_tier_precedence_match_frozen`. |
| VERIFIED — supported `max` and `ultra` reasoning levels pass through `streamSimple` without the former standard-level clamp; `off` remains omitted. | `stream_simple`; frozen scenarios 210–211 in the options differential. |
| VERIFIED — requested `fast` uses the priority multiplier for `gpt-5.5` and `gpt-5.4`; returned `fast` overrides requested `priority` for `gpt-5.4`. | Pricing callback; frozen options scenarios 212–213, response-tier scenario 214, and `service_tier_multiplier_matches_provider_rules`. |
| VERIFIED — failed assistant messages keep a delay from response headers or provider error text in `retryAfterMs`. | Failure handling; HTTP-header scenario 204 and streamed-text scenario 206 in the options differential; assistant-message round-trip in `types::assistant_retry_after_round_trips_and_is_omitted_when_absent`. |

These changes are frozen against the pinned TypeScript oracle. `docs/specs/openai-responses.md` records the shared OpenAI/Azure request contract and the exact test targets.

## Explicit gaps

- SDK runtime/OS-fault shapes, pathological wrong-typed JSON/numeric extremes, and unmatched units beyond existing opaque/schema carriers follow the one-line user-observable boundary; no new representation is claimed for them. Default SDK malformed-SSE diagnostics have bounded actual-source/native stderr proof, including raw heartbeat/event/data lines.
- Event partials are immutable native push-time snapshots (approved); native callbacks use the existing typed contracts. Unset Rust-only fetch injection uses the default HTTP client.
- Rust reads a retryable HTTP error body before it starts the retry delay; the frozen SDK cancels the body without waiting for it to finish.
- Rust retains a leading UTF-8 BOM on an SSE stream and can drop the first `data:` line; the frozen SDK strips the BOM.
- Rust ends the stream at `[DONE]`; the frozen SDK ignores more events but waits for HTTP EOF before the provider emits `done`.

Proof commands and exact revisions/logs belong in [AI API re-pin proof](../ai-api-repin-proof.md). Historical narrow ingress/error proofs remain [linked](lossless-provider-ingress.md), [linked](lossless-provider-errors.md).

## Shared SDK SSE diagnostics

`malformed_sse_console_diagnostics_match_frozen_sdk` compares the actual frozen SDK console formatter against native child-process stderr for ordinary, heartbeat-prefixed and multiline/event-prefixed malformed data. Genuine RED was completely missing native diagnostics. The decoder now retains source raw-line state across heartbeat segments, preserves event type, and does not emit an unterminated final event. Seven additional LF/CRLF/CR/comment/multiline/thread/EOF request/event/result cases exercise the same shim. The Node logger caches its console method, so the oracle installs one stable forwarding spy before module import and switches only its recording target; it does not patch source or alter formatting. Source body errors and SDK host/runtime fault branches are not generalized from these fixtures.
