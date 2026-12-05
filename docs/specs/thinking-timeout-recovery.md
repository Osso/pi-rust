# Thinking timeout recovery

AgentSession provides a thinking watchdog and per-dispatch recovery. [Traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch) records proof and remaining integration gaps.

## What it must do

- [x] Use a twenty-minute default; observers and nonpositive configured durations skip the deadline, tools suspend it, and errors distinguish main/child sessions.
- [x] Permit one zero-delay recovery per prompt/continuation, remove the trailing interrupted assistant, and preserve original user input without duplication.
- [x] Keep the public dispatch pending through recovery; reject the second timeout and leave subsequent responses for a new explicit prompt.
- [x] Reset the recovery allowance for each explicit prompt or continuation.
- [x] Restart the thinking deadline at every model-request start, including an `end_turn` continuation.
- [x] Manual abort prevents recovery; abortRetry cancels an active recovery, reporting `Retry cancelled` through auto_retry_end.
- [x] Share the allowance with post-run compaction and queued agent_end corrections, including cancellation while waiting for the turn-start lock.
- [x] Schedule literal idle compaction at dispatch finalization; [idle tests](idle-compaction.md) exercise actual compaction after the due time.
- [x] Persist aborted AssistantMessages with exact values and field presence under the approved fixed-order deviation.

## How it works

- [AgentSession traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: watchdog, dispatch ownership, recovery, retry reporting and cancellation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::thinking_timeout_recovery_retries_and_persists`: native RPC recovery event order, one user message, and exact aborted-record round trip.
- `crates/pi-coding-agent/tests/agent_session.rs`: thinking timeout lifecycle, tool suspension, observer exemption, main/child subject, per-request deadline reset, and cancellation.

## Known gaps (current cycle)

- [ ] Preserve RPC event/message order and semantic JSON, immutable push snapshots, equal input+cacheRead totals and exact other usage fields — the native RPC recovery test checks event/message order and JSON values for one retry with immutable partials. Input-plus-cacheRead equivalence across implementations remains untested.


- [x] Restriction validation cancellation and finalization preserve tool state and reset for a new human retry (`restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry`; `restriction_discards_independently_delayed_advice_after_state_change_or_cancellation`).
- [ ] Validation spends the dispatch allowance without retry events — no automated test since the TS oracle removal.
- [ ] Preserve existing TS-written aborted records byte-for-byte when reading and writing raw data — the native RPC recovery test checks an exact round trip of a Rust-written aborted record only.

## Out of scope

- Live-provider testing; all proof uses owned isolated faux processes.
