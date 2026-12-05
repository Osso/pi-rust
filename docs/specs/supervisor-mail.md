# Supervisor mail

Supervisor mail routes local and remote Supervisor requests, replies, question answers, cancellations, and session-inspection messages through persisted runtime mailboxes. Its pinned implementation is `packages/coding-agent/src/supervisor/mail.ts` at `258073c32`; storage and relay mappings are recorded in [traceability](../porting/traceability/supervisor-mail.md).

## What it must do

- [x] Persist each request's reply route and cancel only the request matching its sender session and route request ID, when its status is pending, claimed, or escalated; do not cancel completed questions.
- [x] Queue remote requests, cancellations, replies, and inspection requests under the `supervisor-mail` store path with the pinned message IDs, envelope JSON, and host routing.
- [x] Include `localAnswers` in cancellation input and the remote envelope, and store those answers with `answeredBy: "local"`.
- [x] Ingest relayed requests and cancellations into the local Supervisor queue, attach the relay peer as the reply host, and wake the Supervisor only for queue changes.
- [x] Deliver a reply to its active waiter; turn a relay not-running notice into an error reply without cancelling the queued request.
- [x] Keep an unclaimed question answer available to the inbox; drop a late escalation only when the same question was answered locally.
- [x] Answer inspection mail on the host that owns the session without waking that session.

## How it works

- Persisted request and mailbox details: [session-control DB traceability](../porting/traceability/session-control-db.md).
- Host transport contract: [host relay](host-relay.md).
- Question response parsing: [Supervisor service](supervisor-service.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — request, cancellation, reply waiter, and mailbox-delivery APIs.
- `crates/pi-coding-agent-storage/src/core/supervisor_mail.rs` — lossless persisted mail envelopes and inspection replies.
- `crates/pi-coding-agent-storage/src/core/session_inspection.rs` — local metadata and transcript-tail description.
- `crates/pi-coding-agent-tools/src/supervisor/inspect_session.rs` — local description and bounded remote inspection lifecycle.
- `crates/pi-coding-agent/src/supervisor/mod.rs` — public Supervisor module facade.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — reply-route persistence and cancellation.
- `crates/pi-coding-agent/src/supervisor/service.rs` — question response shape and payload validation required by mail.
- `packages/coding-agent/src/supervisor/mail.ts` — frozen reference.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/repin_control_requests.rs::supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways`
- `crates/pi-coding-agent/tests/supervisor_mail.rs`
- `crates/pi-coding-agent/tests/supervisor_inspect_session.rs`
- `crates/pi-coding-agent/tests/host_relay_store.rs`
- `crates/pi-coding-agent/tests/differential_supervisor_service.rs::prompts_and_parsed_responses_match_the_typescript_module`

## Known gaps (current cycle)

None. The structured response tool accepts `answer`, `answers` and `escalate` ([Supervisor response tool](supervisor-response-tool.md); `differential_supervisor_response.rs`, `differential_supervisor_service.rs` escalate cases). Route-scoped cancellation, completed-question refusal and `localAnswers` stored as `answeredBy: "local"` are compared with frozen storage in both directions by `supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways`.

## Out of scope

- `ask-supervisor` and `ask-questions` caller changes remain in the tools lane; this spec covers the mail API they depend on.
