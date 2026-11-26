# Host relay

Host relay moves runtime-mailbox and shared-channel records between Pi hosts over a JSONL protocol. This contract covers the pinned `host-relay{,-client,-resident,-store}.ts` modules, including the `258073c32` → `e731bb033` re-pin. See the [system notes](../wiki/systems/host-relay.md) for design details.

## What it must do

### Startup and protocol

- [x] `pi relay serve` runs the bidirectional JSONL protocol on stdin/stdout before settings, provider, or session startup. `pi relay connect` loads only global relay settings; absent settings return successfully without starting SSH.
- [x] Each endpoint sends one hello and rejects a missing, duplicate, or self hello. It validates positive safe-integer IDs, required nonblank strings, nullable fields, mailbox destination/sequence, and channel origin.
- [x] Frame errors identify the failing parse, frame, ACK, or scan operation. CR, LF, and CRLF delimit frames. Output backpressure does not block incoming-frame processing; EOF does not wait for output drain.

### Mailbox store

- [x] Outbound canonical mailbox rows remain pending during outages. Per-peer sequence assignment is persistent and atomic. Retry selects the smallest assigned sequence until a matching ACK or creation-age expiry. ACK deletes only the matching serialized payload, host, and sequence.
- [x] Inbound mail strips relay routing fields, adds the peer as `senderHost`, and commits the mailbox row and high-water mark atomically. Replays and deleted messages do not resurrect. Expired mail advances the cursor without enqueue or notification.
- [ ] Inspection requests advance the cursor before replying and never enter or wake the inspected session's runtime mailbox. Fresh requests receive the bounded description; expired requests receive no reply.
- [ ] `supervisor_inspect_names:` requests resolve only the requested session names and return a names-only inspection reply from `pi-session-name-lookup`. The reply uses system mail and the `supervisor_inspect_names_reply:` message-ID prefix.
- [ ] `user_question_answer:` messages update the matching stored question, advance the inbound cursor, and do not enter the runtime mailbox. Replays do not replace the saved answer. An answer for an unknown question is logged and dropped while the cursor advances.
- [x] For other non-system, non-reply mail, a missing live recipient listener causes a not-running system notice to the sender. System and reply mail do not create notices; the excerpt uses the first 120 UTF-16 units.
- [ ] A not-running notice's store reference includes both the peer and the incoming mailbox session path, so equal message IDs from different sender sessions remain distinct.

### Shared channels

- [x] New peers start at the current shared-channel tail. Export includes only local-origin rows. ACK cursors are monotonic. Import preserves origin identity, deduplicates `(origin_host, origin_id)`, rejects expired retries, and wakes only main-session listeners.

### Connection and resident

- [x] SSH uses `-o BatchMode=yes -o ServerAliveInterval=15 <peer> <remoteCommand-or-pi relay serve>` and rejects blank or option-prefixed peers. Stderr retains 4096 UTF-16 units. Non-cancelled close/failure logs include a millisecond UTC timestamp and peer.
- [x] Reconnect uses half-to-full exponential jitter with a 1–30 second base, resets failure count after a 30-second connection, and terminates/reaps the child on cancellation or protocol failure.
- [x] One resident runs per control DB with private identity/log files and signal cleanup. Startup reuses a same-version relay only while its executable exists; Linux replaces a same-version process whose executable was deleted. Replacement requires a verified Pi process. `isRelayRunning` reports local process identity, not SSH-link health. Standalone workers do not start a relay.

## How it works

- [Host relay system notes](../wiki/systems/host-relay.md)
- [Protocol traceability](../porting/traceability/host-relay.md)
- [Store traceability](../porting/traceability/host-relay-store.md)
- [Client traceability](../porting/traceability/host-relay-client.md)
- [Resident traceability](../porting/traceability/host-relay-resident.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/host_relay.rs` — JSONL protocol and frame routing.
- `crates/pi-coding-agent-storage/src/core/host_relay_store.rs` — mailbox/channel queues, cursors, imports, and notices.
- `crates/pi-coding-agent-storage/src/core/session_inspection.rs` — bounded descriptions and requested-name lookup.
- `crates/pi-coding-agent-storage/src/core/supervisor_mail.rs` — persisted Supervisor requests and replies.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — Supervisor mail routing and inspection caller.
- `crates/pi-coding-agent-storage/src/core/host_relay_client.rs` — SSH client and reconnect loop.
- `crates/pi-coding-agent-tools/src/core/host_relay_resident.rs` — resident process lifecycle.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/host_relay_store.rs` — storage, expiry, inspection, name lookup, question-answer import, notices, and lossless payloads.
- `crates/pi-coding-agent/tests/host_relay_protocol.rs` — protocol frames, ACKs, and live relay behavior.
- `crates/pi-coding-agent/tests/host_relay.rs` — SSH launch and reconnect behavior.
- `crates/pi-coding-agent/tests/host_relay_resident.rs` — resident identity and lifecycle.
- `crates/pi-coding-agent/tests/supervisor_inspect_session.rs` — remote inspection request and reply handling.

## Known gaps (current cycle)

- [ ] Finish and verify the `e731bb033` store delta: expired inspection handling, names-only inspection replies, remote question-answer import, and sender-specific not-running notice references.

## Out of scope

- Broader standalone orchestration and restart-handoff suppression remain the main/CLI Q14 gap; this relay contract does not claim full `--no-supervisor` parity. See [main traceability](../porting/traceability/main.md).
- No real SSH hosts are used by tests. Native binaries use the frozen compiled-binary launch branch. No new Rust dependencies are required.
