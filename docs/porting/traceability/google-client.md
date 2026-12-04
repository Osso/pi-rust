# google-client traceability

Private stand-in for the parts of `@google/genai` and `google-auth-library` that the Google adapters observe. Not a TypeScript module in `packages/ai`; it exists because the Rust port cannot depend on the Node SDKs.

Source of truth (read-only): `node_modules/@google/genai` (`ApiClient`, `Models.generateContentStream`, generated `*ToMldev`/`*ToVertex` transformers, SSE `processStreamResponse`, `throwErrorIfNotOK`, `NodeAuth`) and `node_modules/google-auth-library` (`GoogleAuth`, `JWT`, `UserRefreshClient`, `gtoken`).
Rust: `crates/pi-ai/src/api/google_client.rs`.
Tests: `crates/pi-ai/tests/differential_google_api.rs`, `crates/pi-ai/tests/google_api.rs`.

## Reason-bearing SDK fetch boundary

The pinned SDK's includeExtraHttpOptionsToRequestInit creates a child controller for a supplied caller and retains an abort listener that deliberately discards custom reasons. `google_request_signal` mirrors this before async header resolution; retained child signals still receive default AbortError after completion. Send/body catches consume CallbackError::thrown_value via the explicit Error.message-or-JSON projection, preserving native UTF-16 and raw values without inferring brands from name/message fields.

Actual frozen Generative provider27-case matrix in `differential_provider_reasons`: `google-mistral-reasons-red-2.log` → `google-mistral-reasons-expanded.log` GREEN. Covers absent caller, preabort/no fetch, live/default/custom reasons, retained caller signal, typed/renamed Errors and raw send/body rejection. Asserts final stopReason/errorMessage and retained signal reason. Vertex's shared implementation compiles but new reason matrix does not independently establish Vertex credential-fetch timing or auth failure semantics.

## Q4 SDK identity boundary

Frozen `@google/genai/dist/node/index.mjs:13327–13332,21331` sends `google-genai-sdk/1.52.0 gl-node/${process.version}` in User-Agent and x-goog-api-client. Native now retains the stable SDK and language labels, using `unknown` for unavailable host Node version. The wrapper masks only the gl-node version component at those two captured request-header paths, and only when neither model nor caller configured that header. A concrete normalizer regression preserves altered SDK versions, language tags and explicit headers. No oracle-side header waiver exists. Both actual-source Google targets advanced from missing language-label RED to source-absent rawStopReason RED (`google-runtime-identity-{red-2,green-1}.log`). Removed that source-absent output field and its derived error string; frozen Google emits `An unknown error occurred` for mapped error reasons. Both targets then advanced to missing maxOutputTokens65535 cap (`google-stop-fields-green-1.log`); subsequent [shared request repairs](google-shared.md) restore the66-scenario whole-provider matrix. `google-retry-wrapper-green-1.log`: both source matrices plus supplied-ID/runtime-header regressions GREEN. Seven/eight behavioral tests passed; the remaining old retry assertion was replaced as described below. The whole Google module bodies and current remaining SDK gaps are now recorded in [shared](google-shared.md), [Studio](google-generative-ai.md) and [Vertex](google-vertex.md); this remains distinct from workspace acceptance.

## Frozen caller retry boundary

Frozen Generative90/Vertex105 await SDK generateContentStream directly; their providers do not wrap the call in retryGoogleRequest or consume maxRetries. Exact source scenarios Generative35/Vertex119 sent one failed request while native sent two. Removed the native provider wrapper; request error/event/result compares now pass. The old `vertex_retries_reuse_the_cached_access_token` test asserted the superseded wrapper, so it now asserts one authenticated500 API request and the exact source error without provider retries. GoogleRetryOptions/retry_google_request and their old-only tests are now deleted after the [whole-source absence audit](google-shared.md#q4-old-only-retry-api-removal). This preserves the observed frozen caller contract rather than silently adding retry behavior.

## SDK SSE frame draining

Pinned `@google/genai/dist/node/index.mjs:13217–13298` drains complete frames before the next body read. `google_buffer_drain_matches_frozen` checks both Studio and Vertex. At EOF, a ping and a comment do not hide the final data frame. In the error case, one read supplies two complete data frames and a partial third frame. Only the first two produce deltas, in order, before a later read supplies a bare JSON API error. The read itself does not reject.

At EOF, an unterminated nonblank tail raises `Incomplete JSON segment at the end`; an empty or JavaScript-whitespace-only tail ends normally.

The public reader reports an error once. Native `google_stream_terminates_after_*` tests check a bare API error followed by valid data and an incomplete EOF tail after a valid frame. The adapter pump already exits on its first error.

`google_sse_delimiter_splits_match_frozen` splits `\n\n`, `\r\r`, and `\r\n\r\n` at each interior byte boundary. After an incomplete frame, the next scan includes at most the last three bytes of the previous buffer to catch a split delimiter.

`google_sse_whitespace_matches_frozen` covers JavaScript `trim()` before the `data:` prefix, around the JSON payload, and on the EOF tail. U+FEFF is whitespace; U+0085 is not. These checks run after UTF-8 decoding; they do not depend on a leading byte order mark.

## Final non-OK HTTP response: API status vs. adapter message

Pinned `@google/genai/dist/node/index.mjs:13465–13492` builds the body-based message before selecting `ApiError` (400–599) or ordinary `Error` (other non-OK statuses). The native `google_stream_acquisition_{302,400}_wraps_text_*` tests check both the message's numeric `error.code` and the direct client's separate status. Studio and Vertex expose only the message. These tests supply the final response; they do not test redirect following.

`throwErrorIfNotOK` selects JSON when Fetch's combined `Content-Type` value contains the case-sensitive substring `application/json`; otherwise it reads text. The native `gemini_http_error_uses_json_body_with_duplicate_content_type_headers` regression sends raw HTTP/1 over loopback on the default transport: separate `text/plain` and `application/json` fields, in that order, select JSON for a 400 response. A separate loopback probe of pinned `@google/genai` 1.52.0 on Node 26.11.1 saw `text/plain, application/json` and parsed the JSON body. With the same status and body but only `text/plain`, the SDK wrapped the body as text. Both SDK cases returned `ApiError` with status 400 (`target/verify-pinned-google-repeat-type.log`).

## Empty GenerateContent input

Pinned `@google/genai/dist/node/index.mjs:10304–10346` calls `tModel` before `tContents` in both parameter converters. The converters skip omitted and `null` `contents`; an explicit empty list reaches `tContents` (3104–3108) and throws `contents are required` before path formatting or `requestStream` (15128–15189).

For `messages: []`, the pinned Studio and Vertex adapters supply an empty list, not dummy content. `google_empty_messages_and_model_validation_order_match_frozen` checks the error event, final result, zero requests, and precedence of `invalid model parameter` on both adapters.

## Behavior → proof
| SDK behavior | Rust | Test |
|---|---|---|
| `getRequestUrlInternal` (trailing slash, optional version segment) | `GoogleClient::request_url` | differential URLs, all scenarios |
| `constructUrl` + `shouldPrependVertexProjectPath` | `request_url` parsed URL/project/location prefix and source alt=sse setter | differential ids100-108 plus full projects/... resource and query-bearing base URL regressions |
| `tModel` (`@google/genai/dist/node/index.mjs:2943–2971`): Vertex takes only the first two segments of publisher/model shorthand; qualified resource names bypass the split. | `transform_model_name` | `vertex_multi_slash_model_urls_match_frozen` compares the requested URL for `partner/model/revision` with a fully qualified control that retains `/revision`. |
| `generateContentParametersTo{Mldev,Vertex}` + config/part/tool transformers | `request_body`, `transform_*` | differential request bodies |
| `getDefaultHeaders` + `patchHttpOptions` + `Headers.append` semantics | `HeaderList`, `GoogleClient::request_headers` | differential request headers |
| `NodeAuth.addKeyHeader` / `addGoogleAuthHeaders` | `request_headers` auth branch | differential headers |
| `processStreamResponse` SSE split (`\n\n`, `\r\r`, `\r\n\r\n`), `data:` prefix, incomplete tail | `GoogleStream::next_chunk`, `next_buffered_chunk` | differential ids 39-43 |
| Bare JSON error in a decoded body chunk of an HTTP 200 stream (not an SSE `data:` frame) | `check_chunk_error` | SDK source `dist/node/index.mjs:13238–13251`: for error codes 400–599, the diagnostic is `got status: ${status}. ${JSON.stringify(chunkJson)}`. It serializes the entire parsed chunk in JavaScript property enumeration order and escapes unmatched UTF-16 surrogate units. `google_stream_error_json_matches_frozen` checks the full diagnostic on both adapters for integer-index detail keys and a message containing `\ud800`. |
| Studio/Vertex part boundaries, signature-only parts, finishReason tracking, prompt-block errors and EOF failure | `GoogleChunk`, `pump_stream`, `apply_chunk`, `apply_part`, `apply_finish_reason` | 24 actual-source cases in `differential_google_api.rs`; all pass |
| Streamed text/thinking signatures | `append_text`, `open_block` | `google_stream_signatures_update_and_stay_within_their_blocks` compares seven chunks on Studio and Vertex: a nonempty signature replaces the previous one, empty and missing signatures retain it, and a new text block does not inherit the thinking signature. |
| Streaming UTF-8 decoding; the SDK checks the decoded buffer at EOF without flushing (`dist/node/index.mjs:13221–13237`). | `Utf8StreamDecoder` | `google_utf8_chunk_boundaries_match_frozen` checks split leading BOM removal, embedded BOM preservation, and malformed input followed by a split emoji on both adapters. Scenario 43 covers ordinary multibyte splits. |
| `throwErrorIfNotOK` (non-2xx HTTP response body, JSON and plain text; separate from the HTTP 200 stream chunk diagnostic) | `read_http_error`, `request::read_body_text` | `google_http_error_body_boms_match_frozen` compares Studio and Vertex HTTP 400/500 diagnostics. A leading BOM split across three chunks is removed; the interior BOM and the JSON message's `error.code` and `error.status` members are preserved. |
| `openGoogleStream` header timeout and caller abort forwarding | `open_generate_stream`, combined abort signal, cancellable header timer | `google_timeout_covers_response_headers_but_not_stream_body` — both adapters, delayed headers/body, and caller abort after headers |
| `getErrorRetryAfterMs` plus formatted-message fallback | `get_retry_after_ms_from_text` on the normalized Google error message | `google_retry_after_metadata_matches_frozen_for_both_apis` — RetryInfo, prose, and absent delays; existing source scenarios 35/119 keep `retryAfterMs` absent for `Retry-After: 0.001` response headers |
| `JSON.stringify` wire formatting (integral numbers) | `stringify_lossless` | differential request bodies (e.g. `maxOutputTokens: 100`) |
| `GoogleToken` JWT bearer exchange | `token_request_body`, `sign_service_account_jwt` | differential ids 103, 105-108, 120; `service_account_tokens_are_signed_rs256_with_the_google_claims` |
| `OAuth2Client.refreshTokenNoCache` | `token_request_body`, `token_grant_error_message` authorized-user branches | differential id 104; `google_vertex_authorized_user_token_body_bom_matches_frozen` checks the outgoing bearer header and generation after a BOM-prefixed token response; `authorized_user_tokens_use_the_refresh_token_grant`; `sdk_error_text_vertex_refresh_uses_the_oauth_error_unless_reauth_is_required` |
| token caching / expiry | `GoogleClient::fetch_access_token` | `vertex_retries_reuse_the_cached_access_token` |
| `GoogleAuth` ADC file resolution and deferred I/O | captured keyFilename; request-time `load_credentials`, `well_known_adc_path`, `parse_credentials` | differential ids103-108; onPayload rejection wins over missing credential file; isolated HOME discovery loads authorized-user ADC and proves token + API requests |

## GenerateContent adapter stream re-pin (2026-11-23)

VERIFIED: Studio and Vertex use the current pin's separate-source header merge, preserve same-chunk part boundaries and signature-only parts, promote tool calls only for a mapped stop reason, fail after usage on `promptFeedback.blockReason`, and reject EOF without a truthy `finishReason`. `GoogleChunk.prompt_feedback.block_reason` retains UTF-16 text. The `google_api::` differential target passed 17 tests (2 isolated children ignored), including all 24 new actual-source cases. `cargo check`, Clippy, and fmt pass. The generic `provider_headers_to_record` utility row remains separately open.

## Re-pin e731bb033 — header timeout and retry metadata

VERIFIED: `suite_core_1 differential_google_api::` passed 19 tests with 2 isolated children ignored; `suite_core_2 google_api::` passed 10 native tests. The delayed-fetch matrix proves the 40 ms `timeoutMs` stops only header acquisition for both adapters, permits a 120 ms body, and keeps caller abort active after headers. RetryInfo and prose delays match frozen output. VERIFIED: source scenarios 35 and 119 omit `retryAfterMs` when the scripted HTTP response carries `Retry-After: 0.001`. INFERRED: the Google SDK error for these responses does not expose a `Headers` instance recognized by `getErrorRetryAfterMs`; Rust therefore parses the normalized error message instead of lifting raw response headers.

## Complete request `contents` after `onPayload` replacement

`payload_replacement_null_contents_google_{generative_ai,vertex}` compares the full loopback request with the pinned SDK. A null `role` is absent; a part with only null `functionCall`, `functionResponse`, `inlineData`, `text`, `thought`, and `thoughtSignature` stays in place as `{}`. The next part keeps `text: ""`, `thought: false`, and `thoughtSignature: ""`.

VERIFIED (pinned SDK source): For present objects in request `contents`, Studio omits null `functionCall.id`, `.args`, and `.name`, and null `inlineData.data` and `.mimeType`. Vertex copies the `functionCall` and `inlineData` objects unchanged, including null fields. Both adapters preserve null values inside a non-null `functionCall.args` object; neither filters user arguments recursively (`@google/genai/dist/node/index.mjs:9068–9081,9884–9897,11734–11748,11807–11820`).

The same tests compare these nested fields on the wire: Studio drops the null members, Vertex retains them, and `args.region: null` survives on both.

## Provider-specific part fields after `onPayload` replacement

VERIFIED (pinned SDK source): For a non-null `functionCall` or `inlineData` object in the replacement payload, Studio rejects a present `partialArgs`, `willContinue`, or `displayName` in its respective object. The checks use `!== undefined`, so explicit `null` also fails. Each error is `<field> parameter is not supported in Gemini API.` and occurs before `requestStream` (`@google/genai/dist/node/index.mjs:9068–9082,9884–9905,15176–15189`).

VERIFIED (pinned SDK source): `generateContentParametersToMldev` converts `contents` before `config`; the config converter uses the same content converter for an object-valued `systemInstruction` with a `parts` array. The content converter visits parts in array order. Within one part, `partToMldev$1` converts `functionCall` before `inlineData`, and `functionCallToMldev$1` checks `partialArgs` before `willContinue`. Therefore the same-part precedence is `partialArgs`, then `willContinue`, then `displayName`, independent of JSON key order (`dist/node/index.mjs:3042–3048,3061–3074,9219–9236,9898–9903,9959–9966,10304–10324,11734–11747`).

VERIFIED (pinned SDK source): Vertex uses `contentToVertex` for both paths and copies each non-null `functionCall` or `inlineData` object unchanged, including these members and explicit nulls (`dist/node/index.mjs:9237–9254,10126–10133,10326–10346,11806–11819`). This is SDK conversion evidence, not evidence of live API acceptance.

`payload_replacement_part_backend_fields_match_frozen` compares the supported Vertex request and checks Studio's exact error and zero outbound requests, including an object-valued system instruction and a part containing all three fields. The test supplies `contents` as an array of content objects. Native `request_body` does not normalize SDK shorthand (a single content, a bare part, or a list of bare parts).

## Null config fields after `onPayload` replacement

The pinned `generateContentConfigToMldev` and `generateContentConfigToVertex` converters use `!= null` guards for `systemInstruction`, `tools`, `toolConfig`, and `temperature` (`@google/genai/dist/node/index.mjs:9959–9969,10059–10072,10126–10136,10232–10245`). After an `onPayload` replacement sets the first three fields to `null`, the SDK omits them from the Studio and Vertex request bodies. A temperature of `0` stays in `generationConfig`. Rust `request_body` now skips null `systemInstruction` and `toolConfig`; its existing array check already skips `tools: null`.

`payload_replacement_matches_null_and_string_config` compares complete serialized request bodies with the pinned SDK on both adapters. A null instruction is omitted; an explicit `""` sends `{"parts":[{"text":""}],"role":"user"}`. The nonempty case preserves `Answer in français 😀`. All cases omit null tool settings and retain numeric `temperature: 0`. Object-valued instructions still use the existing content transformer.

## Function declarations after `onPayload` replacement

VERIFIED (pinned SDK source): For `config.tools[].functionDeclarations` in a complete replacement, `toolToVertex` rebuilds each declaration with non-null `description`, `name`, `parameters`, `parametersJsonSchema`, `response`, and `responseJsonSchema`, in that order. Studio's `toolToMldev$1` passes whole declarations through unchanged. Neither converter rewrites non-null schemas, including nested `default: null` (`@google/genai/dist/node/index.mjs:9924–9953,12238–12248,12308–12319`). `payload_replacement_function_declarations_match_frozen_wire_order` compares the entire request body on each adapter, including declaration order, an empty description, and null defaults inside two schemas.

VERIFIED (pinned SDK source): After `onPayload` replacement, Vertex rejects a present declaration `behavior` field, even when it is `null`, before it converts `config.toolConfig` and before HTTP. AI Studio passes `behavior` through unchanged, including `null` (`@google/genai/dist/node/index.mjs:9954–9955,10232–10245,12238–12248`). `payload_replacement_function_declaration_behavior_matches_frozen` checks `"NON_BLOCKING"` and explicit `null` on both adapters, including the exact Vertex error and zero requests when `toolConfig` also has an unsupported field.

## `enableEnhancedCivicAnswers` after `onPayload` replacement

The pinned `generateContentParametersToVertex` converts the model and contents before it calls `generateContentConfigToVertex`. The config converter checks `enableEnhancedCivicAnswers` with `!== undefined`, so both `false` and `null` cause `enableEnhancedCivicAnswers parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).` before HTTP. AI Studio uses `!= null` and sends `false` in `generationConfig.enableEnhancedCivicAnswers` but omits `null` (`@google/genai/dist/node/index.mjs:10111–10116,10288–10290,10326–10346`).

`payload_replacement_civic_answers_matches_frozen` in `crates/pi-ai/tests/differential_google_api.rs` compares both values on both adapters. It checks zero requests and the exact error event and result on Vertex, and one request with the field set to `false` or absent on AI Studio. The validation order comes from the SDK source; this test supplies a valid model and contents.

## Provider-specific `toolConfig` fields after `onPayload` replacement

VERIFIED (pinned SDK source): `toolConfigToMldev` and `toolConfigToVertex` build a new outer object. Both omit missing or `null` `retrievalConfig` and `functionCallingConfig`, and write `retrievalConfig` before `functionCallingConfig` when both are non-null. An empty input object, or one with no fields left after conversion, sends `"toolConfig":{}`. Vertex copies the non-null `functionCallingConfig` value verbatim, including its nested keys, values, and key order. AI Studio builds a new nested object with only non-null `allowedFunctionNames` and `mode`, in that order, subject to the rejection below (`@google/genai/dist/node/index.mjs:9906–9923,10069–10072,10242–10245,12168–12207`).

`payload_replacement_tool_config_matches_frozen_wire_order` compares the complete serialized body on both adapters. It checks an empty outer object after null omission, reversed input order, and a nested null that Vertex retains and Studio omits.

For JSON payloads, `payload_replacement_tool_config_backend_fields_match_frozen` compares `true`, `false`, and `null` on both adapters. Studio rejects a present `functionCallingConfig.streamFunctionCallArguments`; Vertex forwards its value unchanged. Vertex rejects a present `includeServerSideToolInvocations`; Studio sends booleans and omits `null`. The comparisons check the exact error and zero HTTP requests on rejection, and the recorded body on success (`@google/genai/dist/node/index.mjs:9906–9923,12169–12207`).

## Per-request `config.httpOptions` (w84 finding 2)

Both pinned adapters pass the hook's replacement to `Models.generateContentStreamInternal`. SDK 1.52.0 forwards `config.httpOptions` (`dist/node/index.mjs:15128–15189`); `ApiClient` patches the client options before constructing the URL, merging the body, and appending auth (`13041–13184`, `13335–13350`, `13512–13570`, `19448–19481`). The five regressions in `crates/pi-ai/tests/differential_google_api/payload_http_options.rs` compare the frozen SDK request with the method, target, headers, and body sent to a Rust loopback capture server.

| Field | SDK behavior and wire proof |
|---|---|
| `headers` | SDK defaults → merged model/caller record → request record (exact-key overwrite at the SDK layers) → case-insensitive append (`; ` for `Cookie`, `, ` for ordinary headers) → add only absent auth headers. If `onPayload` omits `config.httpOptions.headers` or supplies an empty header record, the request retains the client headers. ADC still resolves its token before skipping an existing `authorization` header. `headers_replace_exact_keys_then_append_case_variants_before_auth`. |
| `apiVersion` | Replace the client version; an empty string omits the segment. `api_version_replaces_or_removes_the_client_version_segment`. |
| `baseUrl` | Replace the origin and base path, strip one trailing slash, and preserve the chosen version rather than re-detecting it. `base_url_changes_the_origin_and_path_without_recomputing_api_version`. |
| `baseUrlResourceScope` | `COLLECTION` suppresses the Vertex ADC project/location prefix without clearing the version. `base_url_resource_scope_omits_the_vertex_adc_project_prefix`. |
| `extraBody` | Deep-merge non-array objects into the transformed body; replace arrays, scalar values, and nulls. Warn when overwriting two truthy values with different JS types. `extra_body_merges_objects_and_replaces_arrays_scalars_and_nulls` compares raw body text. |

`apiCall` reads `retryOptions` from the client, not the patched request options (`13309–13325`); neither adapter sets client retry options. SDK `httpOptions.timeout` and the separate `config.abortSignal` retain the recorded gaps below.

### Post-hook request header validation

The pinned SDK appends the merged headers before auth and `streamApiCall` (`dist/node/index.mjs:13145–13159,13335–13348`). `payload_replacement_invalid_api_key_headers_match_frozen` compares the error and empty request log for `Bad Name` on Studio and an embedded LF on Vertex. The name diagnostic retains its original case; the value diagnostic omits the surrounding space and tab but retains the LF. Both cases use an API key, not ADC.

## Vertex ADC quota project (w101 finding 1)

At [the current pin](../source-lock.json), `google-auth-library` reads `quota_project_id` in both `refreshclient.js:115` and `jwtclient.js:241`. `googleauth.js:248–292,751–767` applies a nonempty process `GOOGLE_CLOUD_QUOTA_PROJECT` during default discovery, not for an explicit `keyFilename`. Pi passes `GOOGLE_APPLICATION_CREDENTIALS` (including a provider-scoped value) as `keyFilename`. `authclient.js:145–153` adds a nonempty quota project to the credential headers. SDK `NodeAuth` adds it only when that case-insensitive request header is absent (`@google/genai/dist/node/index.mjs:19469–19482`). API-key mode does not add an ADC quota header.

`parse_credentials` reads the project for both supported grants, `load_credentials` applies the discovery override, and `GoogleClient::request_headers` uses the project returned with the access token without replacing an explicit value, including an empty one. `google_sdk_global_endpoint_overrides_match_in_an_isolated_process` compares the complete requests against the frozen SDK for both grants, explicit filenames and default discovery, empty quota, and explicit headers. It also checks that the credential exchange has no quota header and the Vertex resource project stays independent of the quota project.

## Vertex ADC refresh error text (w118 finding 2)

For JSON with a string `error`, Gaxios makes that string the message (`gaxios/build/cjs/src/common.js:146–163`). `OAuth2Client.refreshTokenNoCache` replaces `invalid_grant` with compact JSON only when the description matches `/ReAuth/i` (`google-auth-library/build/src/auth/oauth2client.js:257–268`). The service-account JWT grant still adds the description (`google-auth-library/build/src/gtoken/getToken.js:54–64`). The authorized-user loopback regression checks the exact `errorMessage` for both `invalid_grant` paths and for a different code with a `ReAuth` description.

## Gaps
- GCE metadata credentials, external/impersonated credential types, and universe-domain token URLs.
- gaxios retry config, proxy support, SDK `httpOptions.timeout`, and multipart/upload paths (not used by the adapters); the adapter's separate header-only `timeoutMs` behavior is covered above.
- SDK global endpoint overrides (`GOOGLE_GEMINI_BASE_URL`, `GOOGLE_VERTEX_BASE_URL`) read process environment values and apply JavaScript `trim()`, including U+FEFF. This is distinct from scoped provider environment lookup; scoped values do not configure these SDK globals. The isolated native/source endpoint differential covers BOM-padded `.invalid` override URLs. HOME-based ADC discovery has separate isolated coverage; malformed credential/OS fault messages are not generalized from successful token-grant proofs.

## Discrepancies
- Query-bearing base URLs retain the pinned SDK's literal concatenation: the appended model path becomes part of the existing query before URLSearchParams writes alt=sse. The native port preserves that source output, even when it is unsuitable for the intended server route.

## Direct Simple acquisition boundary (2026-10-25)

`differential_simple_acquisition` invokes actual frozen modules and native ProviderStreams for missing/empty API keys across six APIs. All twelve cases were genuine RED: native returned a stream instead of rejecting acquisition. Direct stream_simple now returns Result and adapters propagate it; lazy acquisition continues through its existing catch. Mechanical consumer changes preserve valid-stream assertions. The remaining module audit is separate from this bounded proof.

## Native callback catch audit (2026-10-25)

`differential_api_catches` compares full actual-source/native error events and final messages for eight APIs × four rejection values: unmatched-UTF16 string, raw Error-lookalike object, and genuine Errors with status/body or statusCode/body. All callbacks reject before HTTP (source records zero requests). Genuine REDs were empty native messages for raw rejections and discarded branded status/body fields. Anthropic keeps its literal Error.message/JSON catch; Mistral probes only statusCode with its own prefix/body truncation; Google/OpenAI/Azure/images adapt the original branded fields to the existing shared normalizer. No utility algorithm or dependency changed. Logs: `/tmp/ai-api-catches-{red,red-2,images-red,green}.log`.

## Typed-native payload signal boundary

| Status | Boundary |
|---|---|
| gap | Frozen Studio/Vertex put the runtime AbortSignal object in params.config.abortSignal before onPayload. Native OnPayload is JSON-only; cancellation goes through request.signal. Parent classified this under the existing typed-native callback/owned-value approval on2026-10-25. No new JSON carrier or runtime-signal projection is added. |

## Current whole-module renewal

The shared SDK path now has separate Studio and Vertex module counters; an isolated native process is compared against four sequential actual-source calls and must produce suffixes1,1,2,2. Missing/empty/duplicate IDs generate; missing function name retains the literal undefined prefix. ADC keyFilename is captured before onPayload but credential file I/O occurs only in request header authentication, matching the source ordering. Default/header/body/SSE behavior remains covered by the original66 actual-source scenarios. New direct helper/conversion, replay/thinking/config/URL/auth/counter cases and34 native shared/API behaviors are recorded in the [lane ledger](../ai-api-repin-proof.md). The two old signed-empty retention tests were replaced with source-proven drop semantics and a complete following-tool-call assertion, not weakened protocol assertions.

## UTF-8 file decoding (2026-10-26)

| Frozen SDK source | Contract | Proof |
|---|---|---|
| `google-auth-library/build/src/auth/googleauth.js:545-553` (`createReadStream` + `setEncoding("utf8")`) | Invalid ADC file bytes become U+FFFD; other data survives; genuine I/O errors unchanged | `google_client::utf8_tests::adc_file_replaces_invalid_utf8`; RED `/tmp/utf8-ai-red.log`, GREEN `/tmp/utf8-ai-green.log` (offline, no provider request) |
- Bug-hunt fix (w34): request body copies every SDK pass-through generation field (topP, topK, stopSequences, seed, …) and Gemini `toolConfig` keeps `retrievalConfig`, `allowedFunctionNames`, `includeServerSideToolInvocations`; a JSON-typed non-JSON error body reports the V8 `JSON.parse` SyntaxError like the SDK's uncaught `response.json()`. Gap: SDK-transformed or rejected config fields (responseSchema/tSchema, speechConfig, imageConfig, safetySettings, cachedContent, serviceTier, routing/model configs) are never produced by pi and stay unported. Tests `gemini_payload_hook_generation_and_tool_restrictions_reach_the_wire`, `gemini_non_json_error_body_with_json_content_type_reports_the_parse_error`.
