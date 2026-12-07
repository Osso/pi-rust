# Agent-session bash lifecycle

Frozen authority: `agent-session.ts:5807–5950` at `4f9e6f8a4`.

- [x] An empty configured shell prefix leaves the command unchanged.
- [x] Each execution has its own abort controller (frozen #7103, `711f8af5b`). `abort_bash` cancels every running execution, and the session reports bash as running until the last one finishes. An older execution finishing first does not stop a newer one from being cancelled. Tests: `overlapping_bash_abort_cancels_every_command_and_tracking_lasts_until_the_last_finishes`, `abort_bash_still_cancels_a_long_command_after_an_overlapping_one_finishes`.
- [x] Completion removes that execution's controller after recording the result; commit listeners still observe a running execution.

Proof: `agent_session::bash_parity` has three native RED/GREEN tests. Existing bash stream, abort, commit and JSONL/RPC number tests retain responsibility for output and persistence. The fix does not change the message codec or persisted fields. See the [proof ledger](../porting/agent-session-repin-proof.md).
