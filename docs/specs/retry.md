# Frozen AI retry classifiers

Authority: read-only `packages/ai/src/utils/retry.ts` at the [source lock](../porting/source-lock.json).

- `is_codex_cybersecurity_restriction` requires error stop reason, exact `openai-codex-responses` API, and a nonempty error beginning with the case-sensitive canonical cybersecurity sentence, optionally prefixed by exact `Codex error: `. Arbitrary suffixes are permitted.
- `is_retryable_assistant_error` requires error stop reason and nonempty error. Cybersecurity restrictions and deterministic non-retryable reasons take precedence over retryable classifications. Match source case-insensitive regex semantics, including UTF-16 dot, JavaScript whitespace, exact anchors, WebSocket and Daybreak Blue request-ID syntax.
- Re-pin 258073c32 adds a shared classification result: `none`, `quota_exhausted`, `non_retryable`, `rate_limited`, `throughput_limited`, `transient`, or `unknown`, with `retryable`, `rateLimited`, and `quotaExhausted` flags. The order is quota, deterministic reason, rate, throughput, transient, unknown. HTTP retry classification accepts 429 and 500/502/503/504; text patterns supply other provider classifications.
- ResourceExhausted and the listed DNS/network errors are transient at 258073c32. At e731bb033, rate-increase wording is rate-limited; admission-ceiling, Cloudflare 525, temporary provider unavailability, Anthropic `api_error`, gateway/OpenRouter stream failures, unprefixed Daybreak Blue, and “repeat the request later” are transient. No retry policy, callbacks, sleeps or retry loop are exported by this source module.
- At `b7678e082`, match `upstream SSE stream failed` case-insensitively at word boundaries. The error is transient and uses the configured retry budget. The `upstream_error:` prefix alone does not make an invalid model retryable.
- CLIProxyAPI appends ` [credential errors: <account>: <error>; ...]` describing its other accounts. Classification ignores that list (2026-12-10): a deterministic 400 such as the assistant-prefill rejection is `unknown` and not retried even when other accounts are rate-limited; a cooldown 429 stays `rate_limited` from its own text. Test: `crates/pi-ai/tests/retry.rs::proxy_credential_error_list_does_not_classify_the_response`.
- Inputs use existing typed `AssistantMessage`; invalid JavaScript runtime input types remain outside the approved typed boundary. No new type exclusions or semantic deviations.

## Integrated bounded status

Classifier slice `ca785e2c` is integrated by `999496ce`; this docs audit starts from `b85d0179`. Whole-module status remains TODO. Retained development proof and the completed bounded independent verification are linked in [traceability](../porting/traceability/retry.md); this audit makes no fresh gate claim.

## Staged-removal blocker

Historical Rust `RetryPolicy`, `RetryCallbacks`, `retry_assistant_call` and private loop helpers remain unchanged solely because coupled harness/compaction consumers require them to compile. Their removal is authorized by the overall re-pin, but consumer conversion is outside this slice. This is not compatibility, fallback, waiver or whole-module completion. Existing native loop tests are historical regression checks, not evidence for this pin. Dependencies and exact proof are tracked in [retry traceability](../porting/traceability/retry.md).
