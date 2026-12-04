# Google Vertex API traceability

Frozen: `packages/ai/src/api/google-vertex.ts` at [source lock](../source-lock.json), 614 lines. Native: `crates/pi-ai/src/api/google_vertex.rs` and `google_client.rs`.

## Whole-module body audit (2026-11-23)

| Source symbols / branches | Native proof |
|---|---|
| `GoogleVertexOptions`, API_VERSION, credentials marker, THINKING_LEVEL_MAP | typed options and identical SDK enum strings; original21 real-SDK loopback scenarios |
| `resolveApiKey`, `isPlaceholderApiKey`, `resolveProject`, `resolveLocation` | trimmed API key; marker/empty/placeholder→ADC; truthy project→GOOGLE_CLOUD_PROJECT→GCLOUD_PROJECT; truthy location→GOOGLE_CLOUD_LOCATION; exact missing errors; new empty-option/env-precedence cases |
| `createClient`, `createClientWithApiKey`, `buildHttpOptions`, `resolveCustomBaseUrl`, `buildGoogleAuthOptions` | native ADC/key modes, custom collection-scope endpoint or location defaults, placeholder base suppression, model→caller headers, captured keyFilename; credentials load is deferred until HTTP auth, after onPayload. Current-pin case-insensitive caller override and null suppression pass the frozen request differential. |
| `baseUrlIncludesApiVersion`, SDK constructUrl/requestStream | parsed pathname version segments, regex-equivalent segment fallback only for invalid URL input; query-bearing base URL regression; URL serialization and alt=sse setter preserve source behavior; full projects/... model resource does not get a second caller project prefix |
| `buildParams`, thinking config and disabled/level/budget helpers | exact source body text;65535 cap, optional system/tools/choice, latest server-managed alias, unanchored Pro/Flash match, gemini-3.7-flash off LOW; Vertex budget map intentionally differs from Studio Flash-Lite/Gemma cases |
| `streamSimple` | base field selection, no synchronous auth requirement, reasoning clamp/off→high, explicit level or budget; string `thinkingLevelMap` entries override Gemini 3 levels case-insensitively; API-specific project/location are not copied by source base helper |
| `stream`: fixed output API, resolve client, replaceable payload, SDK request/start, shared text/thinking/function state machine, first response ID, finish/usage/cost, final close/abort/error/catch | Original 21 plus wire/config cases and shared callback matrix; current-pin part boundaries, signature-only parts, finishReason truthiness/EOF, STOP-only toolUse promotion, and promptFeedback-after-usage cases pass; header-only timeout and RetryInfo/prose retry metadata are covered by the e731bb033 slice below. |
| module toolCallCounter, absent function name, lazy factory | exact source/native isolated counter sequence1,1,2,2 across alternating Studio/Vertex calls; absent name prefix `undefined_` retained; native lazy-wrapper behavior |

VERIFIED: 12 current-source scenarios for Google Vertex pass within `cargo test -p pi-ai --test suite_core_1 google_api::` (17 tests passed, 2 isolated children ignored); the matrix also includes the Google Generative AI adapter. The source's custom-budget non-null assertion change has no Rust runtime behavior. `cargo check`, Clippy, and fmt pass.

**DISCREPANCIES preserved:** Simple drops project/location passed as API-specific extras and requires env-derived values in ADC mode (original source cases111/112); absent function name yields `undefined_` in the generated ID while tool name is empty. Neither behavior is silently fixed.

## Re-pin e731bb033 — thinking maps, timeout, and retry metadata

VERIFIED: the shared current-source API differential passed 19 tests with 2 isolated children ignored, including mapped thinking levels and retry-delay cases; `suite_core_2 google_api::` passed 10 native tests. The delayed-fetch test proves a 40 ms timeout rejects 300 ms response-header acquisition, allows the 120 ms stream body to complete, and preserves caller abort after headers. `cargo clippy -p pi-ai --all-targets -- -D warnings`, `cargo check -p pi-ai`, and `cargo fmt --all -- --check` pass.

See [Vertex ADC quota project](google-client.md#vertex-adc-quota-project-w101-finding-1) for supported credential types, header precedence, and the frozen request comparison.

## Recorded SDK/runtime gaps (not full ADC acceptance)

| Status | Source boundary / remaining capability |
|---|---|
| gap | Existing SDK stand-in does not implement GCE metadata credentials or external_account, external_account_authorized_user, impersonated_service_account ADC files; those valid SDK credential modes remain unported, not silently ignored. |
| gap | Universe-domain token URLs and broad gaxios proxy/retry/transport-fault behavior are outside the proven service_account/authorized_user token exchange. Well-known authorized-user ADC discovery and Studio/Vertex process-env endpoint overrides now pass an isolated native/source child proof, including successful output and exact token/API request counts. |

The approved [typed-native payload signal gap](google-client.md#typed-native-payload-signal-boundary) also applies. Pathological wrong-typed JSON, numeric extremes, OS/runtime fault shapes and unmatched units beyond existing opaque/schema carriers retain the project bar.

Supported service-account RS256/JWT and authorized-user refresh-token wire requests are proven with the actual frozen google-auth-library through a private CONNECT/TLS proxy; only JWT time/signature and host-version substrings are normalized. The new full-resource auth test first omitted the fixture's existing private TLS allowance; that no-request TLS setup failure is not counted as behavioral RED. After matching the established isolated proxy setup, the exact double-project URL mismatch was genuine RED. [Ledger](../ai-api-repin-proof.md); [SDK scope](google-client.md).

## Approved TS+Rust fix: Gemini 4 thinking levels (2026-12-04)

Vertex rejects `thinkingBudget` ("Thinking budget is not supported for this model") and `THINKING_LEVEL_MINIMAL` for every `gemini-4-*` model (live probe 2026-12-04: neon, hydrogen, argon, carbon). Frozen `streamSimple` sends a budget for these ids. `is_gemini4_id` (unanchored `gemini-4[.N]-`) routes them through the level path: off and minimal send `LOW`, low/medium/high send the same level. Matching TS fix: Osso/pi `8b26aedaa`/`f6d638d9e` (after the pin; Vertex only). Proof: `google_api::vertex_gemini4_sends_supported_thinking_levels_never_a_budget`; Gemini 2/3 behavior is unchanged per the Google differential suite.
