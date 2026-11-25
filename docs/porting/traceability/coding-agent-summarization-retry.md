# `summarization-retry.ts` → `core::compaction::summarization_retry`

The 35-line helper `packages/coding-agent/src/core/compaction/summarization-retry.ts` is new at pin `258073c32`; it is absent at `4f9e6f8a4`. Rust maps it to `crates/pi-coding-agent-tools/src/core/compaction/summarization_retry.rs`, called by `complete_summarization` in `compaction.rs`.

## Branch map

| Frozen behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Make the first request immediately; retry only an `AssistantMessage` classified as transient. | `retry_transient_summarization` | `retries_transient_summary_failures_and_returns_success`; `does_not_retry_rate_limits_or_deterministic_summary_errors` |
| Use 2/4/8 second base delays, each with up to 25% positive jitter; make at most three retries. | `SUMMARIZATION_RETRY_DELAYS_MS`, `sample_jittered_delay` | `uses_each_base_delay_with_at_most_one_quarter_jitter`; `stops_after_four_transient_summary_attempts` |
| If abort is already set or arrives during a wait, do not start another request. | `AbortSignal::aborted`, `AbortSignal::wait` | `skips_retries_when_signal_is_already_aborted`; `stops_retrying_when_summary_generation_is_cancelled` |
| Propagate a rejected request without retrying it. | `request().await?` | `propagates_request_errors_without_retrying` |
| Keep acquisition/result rejection distinct from retryable provider error responses. | `complete_summarization` wraps the request; retry classification sees only a returned assistant message. | The rejected-request unit test and transient-response tests exercise both outcomes. |

## Call-site distinction

The helper retries only returned assistant messages classified as transient. A `StreamFn` acquisition error or `stream.result()` error remains a first-attempt failure and propagates. The [rejectable-stream trace](stream-acquisition.md) covers that boundary; this file covers response retry policy.

## Runtime fault gap

VERIFIED: Rust's `sample_jittered_delay` returns `AgentError` if `getrandom::u64()` fails; the frozen helper calls `Math.random()` without an explicit catch. INFERRED: this differs only when native entropy acquisition fails. This OS/runtime fault is outside the current parity target; no fallback is added.

## Proof status

VERIFIED: `cargo test -p pi-coding-agent-tools --lib core::compaction::summarization_retry::tests` passes 3/3; `cargo test -p pi-coding-agent --test suite_session_1 compaction_generation::` passes 20/20, including the transient-response, retry-bound, classification, cancellation, and frozen-differential tests.

UNVERIFIED: entropy-acquisition failure was not injected. Rust returns `AgentError` if `getrandom::u64()` fails, while the frozen helper has no explicit `Math.random()` catch; this runtime-fault shape is the remaining row gap. Parent integration gate, source inventory, and touched-crate Clippy are pending separately.
