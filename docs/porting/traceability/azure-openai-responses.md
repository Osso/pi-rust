# Azure OpenAI Responses traceability

> **Retired module.** The [direct-provider removal decision](../../specs/retired-direct-providers.md) supersedes this contract. The implementation and test records below are historical only.

Frozen: `packages/ai/src/api/azure-openai-responses.ts` at [source lock](../source-lock.json), 300 lines. Native: `crates/pi-ai/src/api/azure_openai_responses.rs`, shared SDK and [Responses algorithms](openai-responses-shared.md).

## Whole-module audit (2026-10-25)

| Source symbols / branches | Proof |
|---|---|
| `AzureOpenAIResponsesOptions`, `DEFAULT_AZURE_API_VERSION`, provider set | exact source request matrix; native scalar options with native URL/config values |
| `parseDeploymentNameMap`, `resolveDeploymentName`: comma split, trim, two-segment equals split, ignore missing segments, last duplicate wins, truthy option→map→model | `azure_options_match_frozen_empty_precedence_map_splits_and_sdk_retry`; unit map cases |
| `normalizeAzureBaseUrl`: trim/slash removal, invalid URL error, three Azure suffixes, four normalized root paths, query removal, custom path retention | original request/config cases and `azure_hosts_get_the_v1_base_path` |
| `buildDefaultBaseUrl`, `resolveAzureConfig`: truthy version option→env→v1; base option→env; truthy resource option→env; model URL; explicit missing error | original env/custom/resource cases; empty option precedence regression; native lossless config fixtures |
| `createClient`: model→caller headers, Azure key/version/base URL | full SDK request header/body/URL comparisons; Responses path is not a deployment endpoint in frozen SDK |
| `buildParams`: deployment/input/stream/cache/store, truthy maxTokens, temperature, plain tools, mapped/default/off reasoning | original12 scenarios plus five config/request/retry boundary cases; removed old-only sampling merge and output floor |
| `stream`: per-request deployment/output, key guard, payload callback, SDK options, response callback, start/shared stream, abort/unknown-error guard, terminal/catch scratch cleanup | exact source events/results including open tool failure; `differential_api_catches` preserves raw/native error branding, prefix/status/body |
| `streamSimple`: synchronous missing/empty key rejection, base options and reasoning clamps | `differential_simple_acquisition`; existing medium Simple case; [base options](simple-options.md) |
| lazy factory | [lazy proof](api-lazy.md) |

SDK request maxRetries is honored with exact attempt headers. pi's maxRetryDelayMs is not a frozen SDK request option and is ignored here. No source correction, dependency, fallback or deployment.

## Re-pin delta (2026-11-23)

| Changed behavior | Native path and proof |
|---|---|
| VERIFIED — truthy `maxTokens` is raised to the Responses API minimum of 16. | `build_params`; frozen scenario 200 in `azure_options_match_frozen_empty_precedence_map_splits_and_sdk_retry`. |
| VERIFIED — supported `max` and `ultra` reasoning levels pass through `streamSimple` without the former standard-level clamp; `off` remains omitted. | `stream_simple`; frozen scenarios 210–211 in the same Azure options differential. |

The OpenAI Responses spec records the shared token-floor contract. Existing Azure URL, deployment, callback, SDK, and stream proofs remain as listed above.

## Re-pin delta (e731bb033)

- VERIFIED — failed Azure requests expose retry delay in milliseconds from the response headers; when the headers provide no delay, the final error text is parsed.
- VERIFIED — current-source differential scenarios 12–13 prove header precedence (900 seconds becomes 900,000 ms) and the text fallback (2m4s becomes 124,000 ms).
- VERIFIED — the change reports metadata only; it does not schedule or change retries.

## Explicit gaps

- SDK runtime/OS-fault shapes, pathological wrong-typed JSON/numeric extremes, and unmatched units beyond existing opaque/schema carriers follow the user-observable boundary. Default SDK malformed-SSE diagnostics have bounded actual-source/native stderr proof, including raw heartbeat/event/data lines.
- Native partial snapshots and native callback ownership use the existing contracts. URL IDNA/runtime edge cases are not hunted.

Proof ledger: [AI API re-pin proof](../ai-api-repin-proof.md). Earlier [native SDK boundaries](lossless-sdk-boundaries.md) remain bounded historical evidence, not a workspace gate.

## Shared SDK SSE diagnostics

`malformed_sse_console_diagnostics_match_frozen_sdk` compares the actual frozen SDK console formatter against native child-process stderr for ordinary, heartbeat-prefixed and multiline/event-prefixed malformed data. Genuine RED was completely missing native diagnostics. The decoder now retains source raw-line state across heartbeat segments, preserves event type, and does not emit an unterminated final event. Seven additional LF/CRLF/CR/comment/multiline/thread/EOF request/event/result cases exercise the same shim. The Node logger caches its console method, so the oracle installs one stable forwarding spy before module import and switches only its recording target; it does not patch source or alter formatting. Source body errors and SDK host/runtime fault branches are not generalized from these fixtures.
