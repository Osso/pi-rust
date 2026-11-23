# Provider error-body normalization

Source: `packages/ai/src/utils/error-body.ts` at `258073c32`.

## Contract

- Normalize non-Error throws using `safeJsonStringify`; no status/body and `messageCarriesBody = false`.
- For Error inputs select the first numeric status: `statusCode`, `status`, `$metadata.httpStatusCode`, `$response.statusCode`. Zero and nonfinite numbers are numeric hits.
- Select the first body candidate before trimming: string `body`, plain nonempty object `error`, string or plain nonempty object `$response.body`. Arrays, class instances and other JSON primitives do not qualify as objects. Top-level non-string `body` does not qualify. A selected empty/whitespace string suppresses later candidates.
- Trim ECMAScript whitespace; absent/empty body remains absent. Cap at 4000 UTF-16 units. A missing body or message containing the selected, trimmed, truncated body sets `messageCarriesBody`.
- When status and body are absent, append the deepest Error cause (up to five Error links) to the message. When status is absent and a body exists but the message does not contain it, format `message: body`, or `prefix: message: body` when a prefix is present. Otherwise format the message when it already carries the body or a field is absent; with status and body, format `status: body` or `prefix (status): body`. Empty prefix is present. Use JavaScript number formatting.
- Stringify JSON with JavaScript property order and binary64 number semantics, including nested values. Export `withCauseDetail` for the same bounded deepest-cause message rule.
- `truncateErrorText` uses UTF-16 length and `slice(0, maxChars)`, appending `... [truncated N chars]` only when length exceeds the limit. `safeJsonStringify` returns `String(value)` when JSON.stringify returns undefined or throws.

## Native boundary and current proof

Rust retains `ProviderErrorInput::{Error, Value}`, `ErrorBody::{Text, Json}`, `Option<f64>` statuses and the existing typed nonnegative-integer truncation limits. Text and JSON use the current lossless `JsString`/`JsValue` authorities; split-surrogate truncation stays exact.

The 2026-10-25 user-observable parity decision replaces the previous requirement to add representations for exotic JavaScript objects/hooks and pathological inputs. The single recorded gap is in the [module trace](../porting/traceability/error-body.md); no new carrier or fallback is required. This does not waive field selection or text fidelity for realistic SDK errors and JSON bodies.

Current proof: 30 `suite_core_1` error-body tests pass, including six actual-source differentials, plus two OpenAI SDK cause-path unit tests. Class-instance SDK wrappers are outside the native JSON carrier and remain a recorded boundary. [Traceability and evidence](../porting/traceability/error-body.md).
