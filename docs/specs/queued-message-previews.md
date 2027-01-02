# Queued-message previews

Preserve frozen `4f9e6f8a4` display queue provenance and coordination visibility, without changing delivery. [Traceability](../porting/traceability/coordination-visibility.md) maps the bounded agent-session slice and complete visibility helper.

## What it must do

- [x] Keep exact text, input source and custom type in display queues; text getters and clearQueue retain their existing text outputs.
- [x] Return independent, non-consuming preview snapshots; enqueue/remove/clear keep previews synchronized with source behavior. A user message removes a queued preview only if both the text and send time match (`agent_session::starting_a_prompt_keeps_the_older_follow_up_with_the_same_text`).
- [x] Identify shared-channel previews and extension mailbox envelopes exactly, including optional host/session and joined user text blocks.
- [x] Text typed in the terminal during a compaction is saved when the session ends: exit, SIGTERM, restart, session switch or a closed terminal. The save waits for nothing and starts no turn; the text is delivered when the session opens again (`text_typed_during_a_compaction_is_saved_when_the_session_ends`). Input handlers of extensions do not see it, and an extension command is not saved. After `/cd` during the compaction, the text starts a turn in the new directory (`text_typed_during_a_compaction_is_delivered_after_a_directory_change`); when other accepted messages wait at that time, it arrives at the next open. Without a session file, a self restart loses the text. A crash or an unwritable session file loses the text.
- [x] Hide only coordination session previews when configured, not user input or compaction queues; delivery remains untouched.
- [x] Retain unmatched UTF-16 units in text, envelope classification and snapshots.
- [x] Pending follow-up rows name a sender (`Follow-up from <sender>: ...`) only for extension-delivered follow-ups. Follow-ups typed in the editor show `Follow-up: <text>`, like `Steering: <text>`, and never take a sender from their text (Supervisor answer to an ask_questions request, 2026-12-07).
- [x] (2026-12-31) A user message accepted while a turn runs (`prompt` with `streamingBehavior`, `steer`, `follow_up`, `send_session_message`, the editor) survives a restart. It is saved as a `queued_user_message` entry `{sessionId, behavior, message}` before the sender gets success. When the session opens again, each saved message without a delivery returns to the queue for its recorded behavior, except for legacy extension follow-ups as specified below, and an idle session starts a turn for it, also when a scheduled resume waits. A delivery is a user message with the same timestamp and content. An abort or a cleared queue saves `queued_messages_cleared`, so those messages do not return. A change of working directory keeps the queue and its previews (`agent_session_runtime::a_queue_cleared_after_relocation_does_not_return_at_the_next_start`). A fork does not take the messages of its parent. Messages older than 24 hours do not return.
- [x] (2027-01-02) A message that is queued while a reopened session only finishes an interrupted tool call, for example `end_turn`, starts a turn after that call (`agent_session::a_message_queued_while_a_restored_end_turn_finishes_starts_a_turn`).
- [ ] On restart, restore an undelivered `queued_user_message` with `behavior: "followUp"` and `message.inputSource: "extension"` as steering, so it can wake a resumed `wait_agent`. Ordinary user follow-ups stay in the follow-up queue (`req-d3c8e3a6`).

## How it works

- [Queue and visibility source mapping](../porting/traceability/coordination-visibility.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: native queue previews and snapshots.
- `crates/pi-coding-agent-core/src/core/agent_session/queued_messages.rs`: saves, clears and restores accepted messages.
- `crates/pi-coding-agent-storage/src/core/session_history/queued.rs`: finds saved messages without a delivery.
- `crates/pi-coding-agent-core/src/core/coordination_visibility.rs`: source envelope/provenance predicates.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: visible queue projection and pending rows.

## Tests asserting this spec

- `tests/agent_session.rs::queued_previews_keep_input_provenance_and_are_non_consuming_snapshots`: real streaming queue/snapshot boundary.
- `tests/coordination_visibility.rs`: pinned helper differential and raw-envelope case.
- `interactive_mode::ui_tests::coordination_and_relocation::hidden_coordination_queue_keeps_user_input_and_delivery_intact`: real UI/session integration.
- `interactive_mode::ui_tests::coordination_and_relocation::local_follow_up_preview_never_takes_a_sender_from_its_text`: editor follow-up vs extension follow-up rows while streaming.

- `server_daemon::queued_question_restart::accepted_messages_reach_the_model_after_a_daemon_restart`, `an_aborted_turn_and_its_queue_stay_stopped_after_a_daemon_restart`: real daemon and provider requests.
- `pi-coding-agent-storage::core::session_history::queued::tests`: delivery matching, clearing, fork, age and compaction.

## Known gaps (current cycle)

- [x] Targeted queue/visibility/UI proofs pass at 15f0eca7; full agent_session52/53 retains the expected mailbox RED (traceability).

## Out of scope

Whole agent-session re-pin and transcript coordination-message containers are separate slices.
