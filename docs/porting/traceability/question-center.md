# Question-center service

Pinned source: `packages/coding-agent/src/questions/question-center.ts` at `e731bb033`. Native implementation: `crates/pi-coding-agent/src/questions/question_center.rs`. Contract: [question center](../../specs/question-center.md); shared store: [user questions](../../specs/user-questions.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| `listQuestionEntries`, `readQuestionEntry`, and `sessionNameKey` | `list_question_entries`, `read_question_entry`, `QuestionEntry::to_js_value`, and `session_name_key`. **VERIFIED:** the frozen-source differential compares ordered entry JSON, optional fields, all four reference kinds, and invalid-reference errors in `question_entry_listing_and_reference_reads_match_frozen_source`. |
| `answerAgentQuestion` | `answer_agent_question` validates complete exact question keys, answers an open escalated row, revises answered rows, and answers cancelled rows late. **VERIFIED:** `answers_and_revisions_match_source_and_queue_mail` compares outcomes, persisted lists, and queued mail with the frozen module. |
| `askAgent` and follow-up target inheritance | `ask_agent` trims the question and uses the stored parent target for follow-ups. **VERIFIED:** `asking_and_following_up_preserves_the_stored_target` compares frozen/native entry reads and asserts the original host/session and queued mailbox target. |
| `listAskTargets`, `listSessionNames`, and `lookupQuestionSessionNames` | `list_ask_targets`, `list_session_names`, and `lookup_question_session_names` use eligible local sessions and question-associated remote sessions only. **VERIFIED:** local name keys compare with frozen output; the remote name-only request/reply and temporary-route cleanup pass in `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route`. |

No new dependency was added. The service uses the existing session-control DB, user-question delivery, question-answer mail, and inspection-name relay APIs.
