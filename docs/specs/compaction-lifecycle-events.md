# Compaction lifecycle events

Agent-session compaction exposes the frozen saved-entry event and controller lifetime. The [module trace](../porting/traceability/agent-session.md) records source branches and proof.

## What it must do

- [x] Await `session_compact` after saving/rebuilding context, before `compaction_end` and operation settlement.
- [x] (2027-01-02) Before every `compaction_end` the session stops reporting that it compacts, so a client that reads the state on this event gets `isCompacting: false`.
- [x] Expose the saved entry, extension origin, reason and retry flag.
- [x] Preserve the tagged compaction entry in serialized extension events and accept/re-emit frozen event records.
- [x] Install the auto-compaction controller before `compaction_start`, so a listener can cancel immediately; do not call the provider or append an entry, and report an aborted `compaction_end` without an error.
- [x] `compaction_start` has `appliesBackgroundResult: true` when the summary was already made in the background and is only put in place. The field is absent for every other compaction (user report 2026-12-22: the second event looked like a second compaction; `cached_summary.rs::compaction_start_says_when_it_only_applies_a_background_summary`).
- [x] Keep auto-compaction active through its completion event; keep manual cancellation active through its error event. Successful manual compaction clears its controller before completion.
- [x] Clear compaction state after completion or cancellation.

### Manual continuation and queued input

- [x] Successful manual compaction of an active tool turn reports retry and resumes after the interrupted tool stops.
- [x] After a successful manual compaction the aborted turn also ends normally before the resumed turn: listeners receive its held `tool_execution_end`, `message_end` and `agent_end` events, its aborted tool result is saved after the compaction entry, and the live context is rebuilt from the session, so the model sees the same history before and after reopen (QA r141 F1).
- [x] Manual compaction accepts cancellation as soon as it interrupts a turn. If cancelled while the tool stops, do not start a summary request or resume the interrupted turn (2026-12-11, `agent_session_manual_tool_compaction.rs::cancelling_manual_compaction_while_the_tool_stops_prevents_a_resumed_turn`).
- [x] Keep a follow-up queued before manual compaction stops the active request; deliver it exactly once after the resumed turn.
- [x] Manual compaction during an active turn first checks the branch. If it cannot compact (`Nothing to compact (session too small)`, `Already compacted`, invalid settings), it reports that error and leaves the turn running (Supervisor-approved 2026-12-08).
- [x] If manual compaction fails or is cancelled after it aborts the turn, the aborted turn ends normally: listeners receive its held `tool_execution_end`, `message_end` and `agent_end` events, and its tool result and aborted assistant are saved. Replay continues after a handler error and then reports the first error. The turn is not resumed (Supervisor-approved 2026-12-08).

## How it works

- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: persistence, saved-entry emission and controller cleanup.
- `crates/pi-coding-agent-core/src/core/agent_session/compaction.rs`: pre-abort check and held interrupted-turn events (the session listener holds events while `held_agent_events` is set).
- `crates/pi-agent-core/src/agent/runtime.rs`: `within_message_end_dispatch` for deferred message-end dispatch.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` and `runner.rs`: existing saved-event carrier/dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_compaction_events.rs`
- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs::compaction_start_listener_can_cancel_auto_compaction_before_provider_request`
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: manual preflight cancellation and first-matching-summary selection after reopening a session.
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs`, including `manual_compaction_with_nothing_to_compact_leaves_the_running_turn_alone` and `failed_manual_compaction_ends_and_persists_the_aborted_turn` and `manual_compaction_during_a_running_tool_ends_the_tool_and_keeps_live_and_saved_history_equal`
- `crates/pi-coding-agent/tests/agent_session_manual_compaction_queue.rs::manual_compaction_preserves_a_queued_follow_up_for_the_resumed_turn`

## Known gaps

- If an extension replaces a held `message_end` message during replay, the already-captured `turn_end`/`agent_end` payloads still carry the original message.

## Out of scope

The frozen first-matching-summary lookup is preserved, including selecting an older entry for duplicate summaries. No source bug is silently corrected.
