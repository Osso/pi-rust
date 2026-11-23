# `coding-agent/src/core/compaction-retry.ts`

Source pin: `258073c32`. Rust: `crates/pi-coding-agent-core/src/core/compaction_retry.rs`, integrated by `crates/pi-coding-agent-core/src/core/agent_session.rs`.

| Export or branch | Native behavior | Proof |
|---|---|---|
| `MAX_CONSECUTIVE_COMPACTION_FAILURES` | Three rate-limited failures set an infinite cooldown until success or model selection clears the state. | `three_rate_limited_failures_block_until_cleared`; passed in `compaction-retry-agent-suite-final.log` |
| `compactionRetryCooldownMs` rate-limit gate | Uses the existing `pi-ai` text classifier; other errors return no cooldown. | `non_rate_limit_and_quota_failures_have_no_cooldown`; passed in `compaction-retry-agent-suite-final.log` |
| Retry hint parsing | Scans UTF-16 units for the first matching `try again in` hint, accepts `ms`/`s`/`sec`/`m` families, defaults to 60 seconds, rounds milliseconds, and clamps to 1 second–1 hour. | `explicit_retry_hint_rounds_seconds_to_milliseconds`, `missing_or_unusable_hints_use_the_default_cooldown`, `retry_hints_use_milliseconds_minutes_and_the_first_matching_hint`, `retry_hints_are_clamped_to_one_second_and_one_hour`; passed in `compaction-retry-agent-suite-final.log` |
| Automatic and background compaction | A live cooldown blocks automatic compaction and background-cache starts. Non-aborted rate-limit failures update the shared state; successful compaction and model selection clear it. Manual compaction does not use the cooldown gate. | `repeated_rate_limited_auto_compaction_stops_after_three_failures`; passed in `compaction-retry-agent-suite-final.log` |

The rate-limit classifier remains unchanged. Background-cache retry delay and retryable-error eviction are outside this module slice and remain tracked under `agent-session-background-compaction.ts`.

The AgentSession test follows pinned source commit `db9aa1b7`: it invokes auto compaction directly three times with a rate-limit stream failure, waits past each finite cooldown, checks that the fourth attempt and background generation make no provider request, then proves manual compaction still reaches the provider and model selection clears the block. The one-second wait uses the minimum clamped hint. The signal-abort non-recording branch is code-audited but has no direct test. Targeted Rust tests pass 8/8; touched-crate Clippy passes. `rust-code-analysis-cli` is unavailable, so readability was reviewed manually. Formatting and source inventory pass. The unfiltered compaction-extension target has 17 failures in other open lane rows; see `/tmp/pi-rust-repin2/session-runtime2/agent-session-compaction-extensions-final.log`. See the [contract](../../specs/compaction-retry.md).
