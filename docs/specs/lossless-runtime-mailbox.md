# Lossless runtime/mailbox content

Frozen source: `4f9e6f8a4`; mailbox migration starts at `c92e00f5`.

- Canonical persisted mailbox JSON has one `JsValue` authority. Enqueue and retry compare UTF-16 identities without scalar reconstruction; original row bytes remain the compare-and-swap token.
- Public mailbox bodies, addresses, timestamps, thread IDs and message IDs retain UTF-16, including optional `RuntimeMailboxMessage.threadId`. Mailbox file references retain raw JSON strings without widening unrelated `AgentFileReference`; coordination filtering uses the thread ID to keep a waiting-for-input notice out of ordinary mail.
- SQLite lookup/binding keys use Node UTF-8 encoding; bound keys do not replace strings inside canonical JSON or receipts.
- Multi-agent store serialization, restoration and completion notifications retain raw message content, summary units and persisted `AgentError.message` units. Store copy projections continue dropping unknown envelope fields as frozen source does. Absent stored `updatedAt` stays absent rather than causing a source-created enqueue payload to be dropped during restoration.
- Supervisor request payload objects, response content and human-review content retain UTF-16, including arbitrary object keys. Prompt JSON uses the lossless pretty writer.
- Broadcast content reaches the canonical lossless enqueue directly.
- Detached control response results, errors and cancellation reasons are parsed losslessly from mailbox JSON. Missing result and explicit JSON null remain distinct. Process/ownership/request-ID metadata keeps its checked scalar contract.
- Session-name normalization has one UTF-16 authority (collapse CR/LF runs to one space, then JS trim). In-memory names retain raw units; SQL name binding alone performs Node UTF-8 replacement. SQL metadata remains scalar.

## Automatic idle wake during a proxy cooldown

When the last failure for the same model and provider is a proxy error that all credentials for the model are cooling down, or a used-up quota, with a reported delay, repeated agent-originated runtime mailbox and shared-channel messages must not start another automatic idle turn while that cooldown remains active. Pause before claiming or committing delivery: retain the pending messages and channel cursor without loss, acknowledgement or advancement. Resume normal automatic delivery when the cooldown expires, at the latest one hour after the failure: credentials can return early, and mailbox messages expire after 24 hours. If that turn fails with a cooldown again, a new hold starts. Do not select an alternative model, add retry sleep, or change user-initiated prompt behavior.

This gate applies to model turns, not model-free Pyrun bridge requests or Supervisor service mail. A control envelope does not authorize a model call if no handler consumes it. The prior fix covered retries within one request only. See [delivery traceability](../porting/traceability/runtime-mailbox-delivery.md).

Excluded from the lossless content port: parent `agent_session.rs` integration, other tools/extensions/modes, unmerged Q16 and host-relay API reconciliation. No full-parity claim; proof and outstanding boundaries: [traceability](../porting/traceability/lossless-runtime-mailbox.md).
