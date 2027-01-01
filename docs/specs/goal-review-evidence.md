# Goal review evidence

Goal review inputs follow the [frozen module](../porting/source-lock.json), mapped in [traceability](../porting/traceability/goal-review-evidence.md).

## What it must do

- [x] After a successful `send_agent_message` from a main session to a different session, append a checkpoint to the sender's receipt only if the sender has no goal. Do not add a checkpoint if the goal is paused. The checkpoint tells the sender to use `manage_goal` before continuing or ending, unless the user requested only dispatch or a report, and to verify the requested outcome. A handoff, acknowledgement or request for user testing is not proof of that outcome. Preserve the outgoing message and delivery result. Do not start a review, create a goal or block `end_turn`.
- [x] Retain successful nonblank `end_turn` reasons untrimmed as durable evidence. Do not add errored or blank reasons.
- [x] Add active child agents as `activeAgents` with `id`, `name`, `type`, and `lifecycle`; omit the field when none are active. If listing fails, continue the review with `activeAgentsError` instead.
- [x] Retain the latest 20 nonempty, non-extension user messages per session, including successful blocking `ask_questions` answers. Record input only after the session accepts it for a run or a queue. The `on_input_accepted` hook receives `text` as submitted, before expansion, and `source`. Exclude rejected input, including after a failed write and disk recovery. Write each as a `goal_user_message` custom session entry and read the latest 20 back after a restart or idle unload, also from before the last compaction.
- [ ] Populate `openQuestions` from the same open nonblocking `ask_questions` requests that [`manage_questions` lists](ask-questions.md#what-it-must-do) for the session under review, in the same queue order, including after a session restart.
- [x] Include successful nonblocking user answers as messages. Exclude cancellation, failure, and Supervisor answers.
- [x] Add the last nonblank visible reply of the ended turn to each idle review as `finalReply`, also to the review after a `wait`. A plain reply can end a goal turn without an `end_turn` reason; without this field the Supervisor sees only the objective (`goal_extension::idle_reviews_get_the_final_reply_of_the_ended_turn`).
- [x] Merge nonempty `userMessages`, `openQuestions`, and `conversationEvents` into review payloads without replacing caller fields that are not present in the evidence.
- [x] Remove a question from `openQuestions` when its reply arrives or when the session [withdraws it](ask-questions.md) (`queued_question_restart::goal_review_lists_open_questions_after_daemon_restart`).
- [x] Track the last idle-review `continue` in memory. When the model called no tool other than `end_turn` since (read from the messages of the ended turn, so the `list_agents` call of the review itself does not count), add `unansweredContinue` (`instructions`, `idleTurns`) to the next review of the same goal. If that review returns the same or the generic instruction, also as the fallback of a rejected instruction, send a correction that names the number of idle turns and the evidence rule instead. A tool call, a user message, or a `wait`, `pause` or `complete` decision ends the tracking.
- [x] Return the reviewed evidence count; consume only that prefix from the same goal, preserving evidence added during review and clearing the field when empty.

## How it works

- [Module traceability](../porting/traceability/goal-review-evidence.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_review_evidence.rs` — per-session user context and durable evidence assembly.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_scheduling.rs` — active child-agent query and review-evidence fields.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/index.rs` — input, tool-result, and mailbox observer registration.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions/inbox.rs` — mailbox reply identity and answer readers.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_state.rs` — durable goal evidence storage and consumption.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/goal_extension/part_1.rs::cross_session_send_checks_missing_goal_without_scheduling_review` — checkpoint guidance, receipt preservation and no review; no checkpoint for a failed send, a send to a child agent without a session target, or a sender with a running or paused goal.
- `crates/pi-coding-agent/tests/goal_extension.rs` — review evidence accumulation, active agents, and listing errors.
- `crates/pi-coding-agent/tests/goal_extension/part_3.rs::a_continue_that_produced_no_work_is_not_repeated` — `unansweredContinue` and the replaced instruction.
- `crates/pi-coding-agent/tests/goal_review_evidence.rs::native_review_retains_latest_twenty_user_messages`: latest 20 messages and blocking answers.
- `crates/pi-coding-agent/tests/goal_review_evidence.rs::native_review_keeps_user_messages_after_a_restart`: messages and answers after a restart, still at most 20.
- `crates/pi-coding-agent/tests/goal_review_evidence.rs::rejected_steers_and_follow_up_leave_no_goal_evidence_after_disk_recovery`: an active session rejects inputs on `ENOSPC`; only accepted input is present in the reopened session.
- `crates/pi-coding-agent/tests/goal_review_evidence.rs::native_review_merges_questions_and_consumes_only_reviewed_prefix`: queued replies, payload field preservation, counts and partial consumption.
- `crates/pi-coding-agent/tests/goal_review_evidence.rs::native_review_keeps_sessions_separate_and_does_not_consume_replaced_goal`: session isolation and protection of replacement goal evidence.

## Out of scope

Independent async scheduling races and adversarial input shapes follow the shared parity exclusions.
