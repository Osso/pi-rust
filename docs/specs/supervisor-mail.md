# Supervisor mail

Supervisor mail routes local and remote Supervisor requests, replies, question answers, cancellations, and session-inspection messages through persisted runtime mailboxes. Its pinned implementation is `packages/coding-agent/src/supervisor/mail.ts` at `258073c32`; storage and relay mappings are recorded in [traceability](../porting/traceability/supervisor-mail.md).

## What it must do

- [x] Persist each request's reply route.
- [x] Queue remote requests, cancellations, replies, and inspection requests under the `supervisor-mail` store path with the pinned message IDs, envelope JSON, and host routing.
- [x] Ingest relayed requests and cancellations into the local Supervisor queue, attach the relay peer as the reply host, and wake the Supervisor only for queue changes.
- [x] Deliver a reply to its active waiter; turn a relay not-running notice into an error reply without cancelling the queued request.
- [x] Keep an unclaimed question answer available to the inbox; drop a late escalation only when the same question was answered locally.
- [x] Answer inspection mail on the host that owns the session without waking that session.

- [x] Cancel only the request matching its sender session and route request ID, when its status is pending, claimed, or escalated; do not cancel completed questions
- [x] Include `localAnswers` in cancellation input and the remote envelope, and store those answers with `answeredBy: "local"`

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

## Tests asserting this spec

- `crates/pi-coding-agent/tests/repin_control_question_requests.rs::question_answer_source_and_revision_fields_round_trip`
- `crates/pi-coding-agent/tests/supervisor_mail.rs`
- `crates/pi-coding-agent/tests/supervisor_inspect_session.rs`
- `crates/pi-coding-agent/tests/host_relay_store.rs`
- `crates/pi-coding-agent/tests/supervisor_mail.rs::gap_supervisor_mail_cancellation_is_route_and_status_scoped`: matching sender and request ID, pending/claimed/escalated cancellation, completed refusal.
- `crates/pi-coding-agent/tests/supervisor_mail.rs::gap_supervisor_mail_remote_cancel_preserves_local_answers`: remote envelope contains `localAnswers`; recipient stores normalized answers with `answeredBy: "local"`.

## Known gaps (current cycle)

None.

## Out of scope

- `ask-supervisor` and `ask-questions` caller changes remain in the tools lane; this spec covers the mail API they depend on.
