# Question-center service

Pinned source: `packages/coding-agent/src/questions/question-center.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent/src/questions/question_center.rs`. Contract: [question center](../../specs/question-center.md); shared store: [user questions](../../specs/user-questions.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| `listQuestionEntries`, `readQuestionEntry`, and `sessionNameKey` | `list_question_entries`, `read_question_entry`, `QuestionEntry::to_js_value`, and `session_name_key`. **VERIFIED:** the frozen-source differential compares ordered entry JSON, optional fields, all four reference kinds, and invalid-reference errors in `question_entry_listing_and_reference_reads_match_frozen_source`. |
| Re-pin `0d2a75814`: agent `toolCallId` and `blocking` | `AgentQuestionEntry::{tool_call_id, blocking}`, `to_agent_entry`, and `agent_entry_to_value`. `toolCallId` uses `replyTo.requestId` or `a<id>` when absent; `blocking` is true only for the literal boolean true. **VERIFIED:** the existing frozen listing/reference differential and `agent_question_entries_keep_blocking_and_fall_back_to_the_entry_reference` cover both routed/default and no-route/true cases. |
| `answerAgentQuestion` | `answer_agent_question` validates complete exact question keys, answers an open escalated row, revises answered rows, and answers cancelled rows late. **VERIFIED:** `answers_and_revisions_match_source_and_queue_mail` compares outcomes, persisted lists, and queued mail with the frozen module. |
| `askAgent` and follow-up target inheritance | `ask_agent` trims the question and uses the stored parent target for follow-ups. **VERIFIED:** `asking_and_following_up_preserves_the_stored_target` compares frozen/native entry reads and asserts the original host/session and queued mailbox target. |
| `listAskTargets`, `listSessionNames`, and `lookupQuestionSessionNames` | `list_ask_targets`, `list_session_names`, and `lookup_question_session_names` use eligible local sessions and question-associated remote sessions only. **VERIFIED:** local name keys compare with frozen output; the remote name-only request/reply and temporary-route cleanup pass in `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route`. |

## Re-pin 2e79847ce — TUI inbox marker

`AgentQuestionEntry.inbox` is true only when the stored request payload has literal boolean `inbox: true`; its serialized question-center entry includes the boolean. The current-source listing/reference test includes both marked and unmarked requests and compares their ordered serialized entries. VERIFIED (2026-11-30): `suite_core_4 question_center::` passes 5/5 (`/tmp/pi-rust-repin6/session/final-question-center.log`).

No new dependency was added. The service uses the existing session-control DB, user-question delivery, question-answer mail, and inspection-name relay APIs.
