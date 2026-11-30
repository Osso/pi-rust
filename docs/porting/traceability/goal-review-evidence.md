# Goal review evidence traceability

Source: `packages/coding-agent/extensions/goal/src/goal-review-evidence.ts`, frozen pin `4d836f6c5`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_review_evidence.rs`.

| Source symbol / branches | Native mapping / proof |
|---|---|
| `appendEvidence`: no active goal is a no-op; otherwise append without replacing prior events | `append_evidence`; goal-state snapshots before and after goal creation |
| `appendInputEvidence`: ignore extension and empty input; retain raw user text | `append_input_evidence`; extension, empty, RPC/interactive and raw UTF-16 cases |
| `appendEndTurnEvidence`: retain only successful nonblank string reasons, untrimmed | `append_end_turn_evidence`; valid, blank, error and other-tool cases |
| `answeredQuestionsText`: blocking `ask_questions` success is user input; exclude queued, cancelled, failed, and Supervisor answers | `answered_questions_text`; concrete text, mixed text/image, cancelled and Supervisor cases |
| `queuedQuestionRequest`: record request ID and question text for queued nonblocking questions | `queued_question_request`; request identity and question-array snapshots |
| Mailbox answers: close the matching open request; retain only successful user answers | `append_mailbox_message`; request matching, answer extraction, cancellation and Supervisor exclusion |
| `MAX_USER_MESSAGES`: retain the latest 20 nonempty, non-extension user messages per session | `record_user_message`; sequence proves the 20-message bound and blocking-answer inclusion |
| `consumeEvidence`: same goal only, consume the reviewed prefix, preserve later events, remove an empty field | `consume_evidence`; late evidence, zero count, replacement goal and full consumption |
| `readActiveAgentEvidence`: read `list_agents` for `parentId: "main"`; include only active agents as `{id, name, type, lifecycle}`; turn listing errors into `activeAgentsError` without stopping review | `goal_scheduling::list_active_child_agents` and the review callback; `goal_extension::goal_reviews_include_active_agents_and_report_listing_errors` |
| `createEvidenceReview`: merge nonempty `userMessages`, `openQuestions`, and `conversationEvents`; add nonempty `activeAgents` or `activeAgentsError` without replacing absent evidence fields | `assemble_review_payload`, `active_agents_value`, and `create_evidence_review`; frozen payload snapshots and active-agent behavior test |

Proof: `goal_review_evidence::goal_review_evidence_matches_frozen_user_messages_mailbox_answers_and_consumption` compares the Rust controller with the pinned TypeScript oracle across user requests, queued questions, mailbox answers, payload assembly, and evidence consumption. `goal_extension::goal_reviews_include_active_agents_and_report_listing_errors` checks active filtering, field mapping, and the nonfatal listing-error payload. Both passed in `/tmp/pi-rust-repin4/misc/goal-active-agents-focused-final2.log`.

Out of scope: adversarial input shapes and independent async scheduling races follow the shared parity exclusions in `AGENTS.md`.

Bug hunt 2026-11-29: the review evidence wrapper awaits active-agent evidence before it loads the persisted conversation evidence, like frozen. Payload keys follow the frozen spread order (input, userMessages, openQuestions, activeAgents/activeAgentsError, conversationEvents). Proof: `review_evidence_accumulates_and_is_sent_to_completion_review` (key order).
