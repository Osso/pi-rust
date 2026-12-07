# Native HTTP failure identity

Shared `CallbackError` in `crates/pi-ai/src/request.rs` carries native fetch failures from `crates/pi-ai/src/http.rs`. [Traceability](../porting/traceability/native-http-failure-identity.md) records source evidence and the bounded diagnostic deviation.

## What it must do

- [x] Keep `CallbackError::new(message)` as name `Error`, no cause, and message-only `Display`; expose native UTF-16 `name`/`message` and `cause: Option<String>`.
- [x] Resolve headers/status before reporting an incomplete response body as `TypeError` / `terminated`; preserve useful native EOF diagnostics separately.
- [x] Preserve supplied abort rejection values and Error/DOMException brands through fetch send and body reads. Body reads match Node's falsey-reason replacement with its body-specific AbortError. Never eagerly stringify arbitrary reasons.
- [x] Keep request-builder error identity; do not reclassify it as a network failure.
- [x] Preserve existing method/header/body and chunked response behavior.
- [x] Report refused native connections as `TypeError` / `fetch failed`, preserving useful native connection diagnostics separately without the request URL or its credential/query secrets.

## How it works

- [Native HTTP traceability](../porting/traceability/native-http-failure-identity.md).

## Implementation inventory

- `crates/pi-ai/src/request.rs`: shared error representation and legacy constructor/display.
- `crates/pi-ai/src/http.rs`: native send/body failure mapping and native cause diagnostics.

## Tests asserting this spec

- `crates/pi-ai/tests/model_catalog_generator_native_http.rs`: incomplete response body failure.
- `crates/pi-ai/tests/http.rs`: constructor/display, invalid method/URL/header, cancellation, successful HTTP request/response.
- `crates/pi-ai/tests/http.rs::refused_connection_has_fetch_identity_without_url_secrets` — real closed local port with exact name/message and sanitized native cause.

## Known gaps (current cycle)


- [x] The catalog generator logs the shared `TypeError` thrown value for a terminated body:
  `model_catalog_generator_native_http::unsuccessful_status_reads_broken_body_and_catches_terminated_error`.
- [x] The catalog generator logs `Failed to fetch <label> models:` with the shared `TypeError` thrown
  value (`fetch failed`/`terminated`, sanitized cause) for send and body failures:
  `model_catalog_generator_native_http::send_failure_logs_fetch_failed_under_each_catalog_label`
  (OpenRouter and Vercel AI Gateway) and the terminated-body test above. The NVIDIA NIM branch
  shares `log_error` and has no separate test.

## Out of scope

- Full WebIDL/Node HTTP stack; bounded send/body abort and native network failures are covered. Generic provider/SDK consumers of rejection values remain separately tracked.
- Untested DNS/TLS/proxy/redirect/compression diagnostic details; no exact diagnostic parity is claimed beyond the fixtures.
- Generator CLI streams/exit behavior and JavaScript stack presentation: owned by parent integration, not established by this shared transport slice.
- Other JavaScript callback error types: new fields do not approve unrelated cause-representation deviations.
