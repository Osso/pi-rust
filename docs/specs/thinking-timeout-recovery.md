# Thinking timeout recovery

AgentSession provides a thinking watchdog and per-dispatch recovery. [Traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch) records proof and remaining integration gaps.

## What it must do

- [x] Use a twenty-minute default (configurable only through SDK `AgentSessionConfig::thinking_phase_timeout_ms`; there is no settings key or environment variable); observers and nonpositive configured durations skip the deadline, tools suspend it, and errors distinguish main/child sessions.
- [x] Permit one zero-delay recovery per prompt/continuation, remove the trailing interrupted assistant, and preserve original user input without duplication.
- [x] Keep the public dispatch pending through recovery; reject the second timeout and leave subsequent responses for a new explicit prompt.
- [x] Reset the recovery allowance for each explicit prompt or continuation.
- [x] Restart the thinking deadline at every model-request start, including an `end_turn` continuation.
- [x] Manual abort prevents recovery; abortRetry cancels an active recovery, reporting `Retry cancelled` through auto_retry_end.
- [x] Share the allowance with post-run compaction and queued agent_end corrections, including cancellation while waiting for the turn-start lock.
- [x] Schedule literal idle compaction at dispatch finalization; [idle tests](idle-compaction.md) exercise actual compaction after the due time.
- [x] Persist aborted AssistantMessages with exact values and field presence under the approved fixed-order deviation.

- [x] Validation spends the dispatch allowance without retry events.
- [x] Preserve legacy aborted assistant records byte-for-byte when reading and writing raw data.

## How it works

- [AgentSession traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: watchdog, dispatch ownership, recovery, retry reporting and cancellation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::thinking_timeout_recovery_retries_and_persists`: native RPC recovery event order, one user message, and exact aborted-record round trip.
- `crates/pi-coding-agent/tests/agent_session.rs`: thinking timeout lifecycle, tool suspension, observer exemption, main/child subject, per-request deadline reset, and cancellation.
- `crates/pi-coding-agent/tests/agent_session.rs::restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry`: validation and operative timeouts spend dispatch allowance; no auto-retry start/end events and no extra provider call.
- `crates/pi-coding-agent/tests/lossless_session_manager_io.rs::legacy_aborted_assistant_record_round_trips_raw_wire_bytes`: seeded legacy aborted assistant record round-trips exact bytes including raw UTF-16 and usage.

## Known gaps (current cycle)

- [x] Preserve RPC event/message order and semantic JSON and immutable push snapshots — the native RPC recovery test checks event/message order and JSON values for one retry with immutable partials. (Cross-implementation input+cacheRead equivalence was a TS parity check, retired in a02416f1f.)


- [x] Restriction validation cancellation and finalization preserve tool state and reset for a new human retry (`restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry`; `restriction_discards_independently_delayed_advice_after_state_change_or_cancellation`).

## Out of scope

- Live-provider testing; all proof uses owned isolated faux processes.
