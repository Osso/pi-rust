# User question delivery

Pinned source: `packages/coding-agent/src/user-questions/ask.ts` at [`0da55c1d3`](../source-lock.json). Native implementation: `crates/pi-coding-agent-tools/src/user_questions.rs`; callers: `questions::question_center::ask_agent` and the [Supervisor-session `/ask` command](supervisor-session.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| Follow-up lookup, inherited target, and durable row creation | `ask_user_question` reads the parent, rejects an unknown parent, and posts to its stored host/session. `question_center::asking_and_following_up_preserves_the_stored_target` verifies the parent target and source/native question entry. |
| Stable mailbox payload and answer instructions | `ask_user_question` creates `user_question:<id>` with the sender from settings or the source fallback and an `answer_user_question` instruction. **VERIFIED (Rust):** the CLI unit test exercises ask plus follow-up and checks the follow-up's stored mailbox recipient/body. |
