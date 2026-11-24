# `supervisor/client.ts`

Pin: [source lock](../source-lock.json), `258073c32`. Contract: [spec](../../specs/supervisor-client.md).

| Source branch or export | Rust mapping | Proof |
|---|---|---|
| `RequestSupervisorDecisionInput`, dependency seam, cancellation constant | `supervisor/client.rs` typed input, `SupervisorClientDependencies`, fixed reason | `supervisor_client` constructors and cancellation test; current-pin differential |
| Pre-abort, availability failure, abort during availability | same | `differential_supervisor_client::timeout_abort_and_startup_results_match_frozen_client` |
| `randomUUID`, session/agent reply route, local and remote durable submission | client plus `supervisor/mail.rs` | `supervisor_client` child-mailbox and remote-route tests; reciprocal request/reply bytes in [mail traceability](supervisor-mail.md) |
| Reply delivery and inspection-reply rejection | `watch_supervisor_replies`, response projection and `is_unexpected_inspection` | local/remote reply and inspection-rejection tests; mailbox delivery differential |
| Local startup-not-running grace and pending request on expiry | `restart_deadline`, durable request remains untouched | restart-answer and grace-expiry tests |
| Remote not-running notice and grace | `not_running_reply_reason`, restart timer | `supervisor_client::remote_not_running_notice_starts_restart_grace` plus mailbox conversion proof in `supervisor_mail` |
| Timeout, ISO deadline, invalid Date, Node numeric timer normalization | `request_deadline`, `timeout_duration` | Actual-frozen differential covers zero, negative, fractional, NaN, and Infinity values; timeout preserves the pending row |
| Abort after submission | `cancel_submitted_supervisor_request`, fixed cancellation result | Client cancellation test plus reciprocal cancellation wire proof in [mail traceability](supervisor-mail.md) |

The client sends one request and waits for a runtime-mailbox reply. It does not poll request rows, retry, or cancel on timeout. Internal `SupervisorAddress` and error types are Rust representations of source values; mailbox JSON remains governed by the reciprocal mail proof.

