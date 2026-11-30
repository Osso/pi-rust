# server-question-handlers.ts

Source: `packages/coding-agent/src/cli/server-question-handlers.ts` at pin `4d836f6c5`.

## Audit and proof

| Frozen behavior | Rust mapping | Evidence |
| --- | --- | --- |
| Validate question ID and answer map | `handle_answer_question`, `validated_answers` | **VERIFIED (pinned source and Rust tests):** `dispatch_and_question_errors_match_the_frozen_command_handler` compares non-string IDs, array answer maps, non-text answers, missing required answers, and the exact error frames. |
| Answer direct worker questions and retry an answer | `answer_direct_question`, `prepare_direct_answer`, `record_direct_answer`, `direct_answer_frame`, `direct_answered_summary` (shares the ordered direct summary with `server_question_utils`) | **VERIFIED (pinned source and Rust tests):** the same test compares accepted and conflicting retries. `server_worker_lifecycle` checks delivery to a real worker. **VERIFIED (Rust process boundary):** `failed_direct_answer_write_keeps_the_question_pending` closes a real child stdin pipe and confirms that a failed write leaves the question pending and unanswered. |
| Find and answer questions on the local Supervisor store | `question_center_for_local_host`, `find_stored_agent_question`, `respond_to_existing_answer`, `answer_open_question` | **VERIFIED (pinned source and Rust tests):** `session_admin_commands_match_frozen_responses_and_persistence` compares identical and conflicting retries for an answered question. `escalated_open_and_cancelled_answers_match_frozen_handler` compares the open-answer response and stored answer, then checks the cancelled-state response and persistence. |
| Report unavailable or missing escalated questions | `question_center_for_local_host`, `find_stored_agent_question` | **VERIFIED (pinned source and Rust tests):** `missing_escalated_questions_match_frozen_handler_errors` compares the local not-found and remote question-store messages. |
| Re-read the answered entry or build the fallback summary | `find_agent_question`, `answered_question_fallback`, `escalated_answer_response` | **VERIFIED (whole-module audit):** the handler returns the updated stored summary when present and uses the frozen answered summary if the entry disappears between the answer and re-read. No dedicated concurrent-removal fixture exists. |

No new dependency or separate question store was added. Stored answer behavior is also covered by [question-center](question-center.md); direct worker behavior is covered by [server-worker](server-worker.md).

## Re-pin 293fea626 — server lane

The direct answered summary preserves `review` from its shared direct-question projection, including Supervisor-posted dialogs.

**VERIFIED (re-pin `2e79847ce`):** stored `a<id>` questions are answerable only when their request has `inbox: true`; an RPC session's escalated Supervisor store record returns `not_found`, while its direct dialog ID remains answerable. The real daemon test checks dialog answer acceptance and local-answer persistence. VERIFIED (2026-11-30): `server_command` passes 19/19 (`/tmp/pi-rust-repin6/session/final-server-question-handlers.log`) and `server_daemon` passes 23/23 (`final-server-command-worker-daemon.log`).

**VERIFIED:** native real-process direct answer, escalated delivery and under-review withdrawal pass; `server_command` comparison includes `session_rpc` pending removal and publish count.
