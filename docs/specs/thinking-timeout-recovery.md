# Thinking timeout recovery

AgentSession ports the frozen `core/agent-session.ts` thinking watchdog and per-dispatch recovery. [Traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch) records proof and remaining integration gaps.

## What it must do

- [x] Use a twenty-minute default; observers and nonpositive configured durations skip the deadline, tools suspend it, and errors distinguish main/child sessions.
- [x] Permit one zero-delay recovery per prompt/continuation, remove the trailing interrupted assistant, and preserve original user input without duplication.
- [x] Keep the public dispatch pending through recovery; reject the second timeout and leave subsequent responses for a new explicit prompt.
- [x] Reset the recovery allowance for each explicit prompt or continuation.
- [x] Restart the thinking deadline at every model-request start, including an `end_turn` continuation.
- [x] Manual abort prevents recovery; abortRetry cancels an active recovery, reporting `Retry cancelled` through auto_retry_end.
- [x] Match frozen RPC events/messages under approved immutable push snapshots and RPC semantic JSON; this async-factory case asserts equal input+cacheRead totals while all other usage fields remain exact (approved2026-10-23).
- [x] Share the allowance with post-run compaction and queued agent_end corrections, including cancellation while waiting for the turn-start lock.
- [x] Schedule literal idle compaction at dispatch finalization; [idle tests](idle-compaction.md) exercise actual compaction after the due time.
- [x] Persist native-created aborted AssistantMessages with exact values/presence under the approved native fixed-order deviation (AGENTS.md:40); preserve the actual TS-written aborted record byte-exactly during native raw round-trip.

## How it works

- [AgentSession traceability](../porting/traceability/agent-session.md#thinking-timeout-dispatch).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: watchdog, dispatch ownership, recovery, retry reporting and cancellation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs`: thinking timeout lifecycle, tool suspension, observer exemption, main/child subject, per-request deadline reset, and cancellation.
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs::thinking_timeout_recovery_matches_frozen_rpc`: actual source process, full event/message equality.

## Known gaps (current cycle)


- [x] Restriction validation cancellation/finalization is integrated: validation spends the dispatch allowance without retry events (`restriction_execution_matches_frozen_session_scenarios`, 24 frozen scenarios; `restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry`; `restriction_discards_independently_delayed_advice_after_state_change_or_cancellation`).

## Out of scope

- Live-provider testing; all proof uses owned isolated faux processes.
