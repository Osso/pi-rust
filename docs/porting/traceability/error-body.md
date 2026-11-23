# utils/error-body — re-pin 258073c32

Frozen `packages/ai/src/utils/error-body.ts` at `258073c32`; native `crates/pi-ai/src/utils/error_body.rs`, with callback adaptation in `api/openai_sdk.rs`. The re-pin adds bounded cause detail, plain-object body selection and status-less message/body composition.

| Export / source branch | Native mapping and proof |
|---|---|
| MAX_PROVIDER_ERROR_BODY_CHARS / NormalizedProviderError | Same 4000 cap and optional status/body/native message fields; cap and independent-format fixtures. |
| normalizeProviderError: Error versus JSON value; bounded cause chain when status/body are absent | ProviderErrorInput::Error/Value/ErrorWithCause; `ProviderErrorCause`, `with_cause_detail`; the current-source normalization differential now includes nested string-code, empty-message/numeric-code, and status/body cause cases, plus native nested-cause tests. |
| First numeric statusCode → status → metadata → response | Optional f64 fields in the same order; precedence differential and unit controls for zero and ordinary fractions. |
| First usable body before trim: top string / plain parsed error object / response string or plain object | JSON arrays, SDK class instances and other non-plain objects are not bodies. The source differential covers empty candidates, arrays/objects, both string encodings and first-hit suppression. |
| ECMAScript trim, empty body, message substring and 4000-unit cap | Native JsString authority; trim differential plus message-contained/separate-body/cap fixtures. |
| formatProviderError: carries-body or missing fields; status-less message plus body; optional prefix/status | Status-less body output is `message: body` (or `prefix: message: body`) with the message first; status formatting and JS number rendering stay exact. `formatting_covers_independent_optional_fields_and_empty_prefix`, status-less truncation behavior and source formatting differentials prove it. |
| truncateErrorText | UTF-16 code-unit length/slice and exact suffix; scalar cases and actual split-surrogate/4000-unit normalization differential. |
| withCauseDetail | `with_cause_detail` selects the deepest Error within five causes, adds a string/number code only when absent from the detail, and leaves duplicate/empty detail unchanged; pinned-source differential cases prove nested cause formatting and status/body suppression, with native utility and SDK callback tests as supplemental proof. |
| safeJsonStringify: JSON values | Existing lossless JS JSON authority; key enumeration, nested binary64 values and exact UTF-16 output differential. |

GAP (existing user-observable/typed-boundary approvals): JavaScript class-instance SDK bodies and non-JSON hooks/cycles/accessors cannot enter the native JSON-shaped `ProviderError`; limits outside the native nonnegative-integer contract and unmatched units beyond existing carriers are also excluded. No new body/prototype carrier was added.

258073c32 changes the prior array rule: only plain nonempty objects qualify; arrays are skipped so a later usable response body can win. ECMAScript trim, JSON numeric/key order, status precedence, UTF-16 truncation and the 4000-unit cap remain exact. Status-less errors now retain both SDK message and body, and errors with no status/body append the deepest cause. Current proof: 30 targeted error-body tests, including six frozen-source differentials with three cause-chain fixtures, plus two OpenAI SDK cause-path unit tests; logs are under `/tmp/pi-rust-repin2/ai-core3/`. [Spec](../../specs/error-body.md).
