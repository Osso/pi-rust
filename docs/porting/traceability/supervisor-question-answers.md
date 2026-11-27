# Supervisor question answers

Pinned source: `packages/coding-agent/src/supervisor/question-answers.ts` at `e731bb033`. Native implementation: `crates/pi-coding-agent-tools/src/supervisor/question_answers.rs`; caller: `questions::question_center::answer_agent_question`.

| Source behavior | Native mapping and proof |
| --- | --- |
| `answerQuestionAsUser` stores the answer and sends a routed Supervisor reply, then wakes the Supervisor | `answer_question_as_user` writes the answer, queues the reply through `send_supervisor_reply`, and calls `notify_supervisor_request`. **VERIFIED:** `question_center::answers_and_revisions_match_source_and_queue_mail` compares source/native outcomes and mailbox JSON. |
| `reviseQuestionAsUser` sends answer corrections only for answered responses with a revision time and reply route | `revise_question_as_user` and `send_question_correction` preserve the route, revision time, sender session, and answer lines. **VERIFIED:** the same frozen-source comparison checks correction mail bodies for both normal revisions and late answers. |
