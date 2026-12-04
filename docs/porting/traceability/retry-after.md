# retry-after.ts

Frozen source: `packages/ai/src/utils/retry-after.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-ai/src/utils/retry_after.rs`; compatibility exports: `crates/pi-ai/src/compat/mod.rs`. Contract: [AI retry-after parsing](../../specs/retry-after.md).

| Export / branch | Rust mapping | Proof |
|---|---|---|
| `DEFAULT_MAX_RETRY_DELAY_MS` | Re-export of `provider_retry::DEFAULT_MAX_RETRY_DELAY_MS` | `retry_after::exposes_the_frozen_default_delay_cap_through_compat` |
| `getRetryAfterMs`: milliseconds, seconds, HTTP date; blank, invalid, negative/past handling | `get_retry_after_ms` | Native header tests and current-pin differential for numeric and invalid values; bounded future-date test covers the clock-dependent branch |
| `getRetryAfterMsFromText`: retry/reset phrases with optional hours, minutes, or seconds; Google `retryDelay` values; rounded milliseconds | `get_retry_after_ms_from_text` | Native vectors and current-pin text differential, including retry/reset phrases, Google `retryDelay`, fractional seconds, and no-match input |
| `getErrorRetryAfterMs`: header priority then error text | `get_error_retry_after_ms` | Native and current-pin cases for valid headers, blank-header fallback and plain errors |
| `compat.ts` wildcard export | `compat/mod.rs` re-export | Compatibility-path assertions in `retry_after` tests |

The deterministic differential excludes HTTP-date values because both sides read `Date.now()` independently. The native date test checks the frozen bounded delay range instead. No new dependency or input-shape deviation.

Both header values use ECMAScript whitespace trimming: NBSP (U+00A0) is stripped, but NEL (U+0085) is not. A NEL-wrapped `retry-after-ms` therefore falls through to valid `retry-after` seconds. The existing differential verified the pre-fix mismatch: Rust returned 1500 ms, frozen TypeScript returned 9000 ms.

Retry text patterns inspect the same UTF-16 message. Recognized prose with a delay takes priority over JSON `retryDelay` regardless of its position in the message. The JSON pattern is checked when prose does not yield a delay.

## Re-pin delta (e731bb033)

Text parsing now accepts `retry in`, `reset after`, and JSON `retryDelay` durations. Hour-only and minute-only values are valid; fractional seconds are rounded with the frozen millisecond rule. `retry_after::parses_new_pinned_retry_text_forms_and_rounds_milliseconds` and the current-pin differential cover these forms.
