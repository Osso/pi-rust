# Supervisor mail

Supervisor mail routes local and remote Supervisor requests, replies, question answers, cancellations, and session-inspection messages through persisted runtime mailboxes. Its pinned implementation is `packages/coding-agent/src/supervisor/mail.ts` at `258073c32`; storage and relay mappings are recorded in [traceability](../porting/traceability/supervisor-mail.md).

## What it must do

- [x] Persist the reply route for each request submitted to the Supervisor queue.
- [x] Queue remote requests, cancellations, replies, and inspection requests under the `supervisor-mail` store path with the pinned message IDs, envelope JSON, and host routing.
- [x] Except for the legacy request below, ingest relayed requests and cancellations into the local Supervisor queue, attach the relay peer as the reply host, and wake the Supervisor only for queue changes.
- [x] Deliver a reply to its active waiter; turn a relay not-running notice into an error reply without cancelling the queued request.
- [x] Keep an unclaimed question answer available to the inbox; drop a late escalation only when the same question was answered locally.
- [x] Answer inspection mail on the host that owns the session without waking that session.

- [x] Cancel only the request matching its sender session and route request ID, when its status is pending, claimed, or escalated; do not cancel completed questions
- [x] Include `localAnswers` in cancellation input and the remote envelope, and store those answers with `answeredBy: "local"`

### Legacy remote goal-set requests

- [x] For a remote `goal_set_review`, reply directly on the original route with `kind: set`, `reason: Goal-set review retired` and the proposed objective. Copy `payload.proposedObjective` exactly, including whitespace. The reply does not set a local objective.
- [x] If the request's `deadlineAt` has expired, reply directly with `{"kind":"error","reason":"Supervisor request deadline expired"}` instead. This is the request deadline, not the relay's mail expiry.
- [x] Never submit a legacy `goal_set_review` request for Supervisor review or wake the Supervisor for it. A question received after it follows the usual submission and review path.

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
- `crates/pi-coding-agent/tests/supervisor_mail.rs`: `remote_legacy_goal_set_preserves_objective_and_leaves_question_claimable` and `expired_remote_legacy_goal_set_returns_deadline_error`.

## Known gaps (current cycle)

None.

## Out of scope

- `ask-supervisor` and `ask-questions` caller changes remain in the tools lane; this spec covers the mail API they depend on.
- Legacy compatibility applies only to the inbound wire reader. It does not change current clients or Inbox behavior.
