# Host relay

Host relay moves runtime-mailbox and shared-channel records between Pi hosts over the pi server hub link. This contract covers `host-relay.ts`, `host-relay-store.ts`, and `server-relay.ts` at pin `293fea626`. See the [system notes](../wiki/systems/host-relay.md) for design details.

## What it must do

### Startup and protocol

- [x] `pi relay serve` and `pi relay connect` exit 1 before session startup with `pi relay was removed: cross-host messages use the pi server hub link (server.hub).` Sessions do not autostart a relay.
- [x] Each link end knows its peer and role from the server handshake. Send only `{type:"relay",frame}` envelopes for relay objects (no client ID). Validate positive safe integer IDs, required nonblank strings, nullable fields, role-specific mailbox destinations/sequences and channel origins.
- [x] Start with an immediate scan, repeat every two seconds, and stop on link close. Errors name the parse, frame, ACK, or scan operation; clear in-flight state and pause scans and receives for 30 seconds without closing the link. Server JSONL uses only LF and strips one CR.

### Mailbox store

- [x] Outbound canonical mailbox rows remain pending during outages. Per-peer sequence assignment is persistent and atomic. Retry selects the smallest assigned sequence until a matching ACK or creation-age expiry. On a spoke, select every non-local remote destination; on a hub, select only the destination peer. Qualified federation destinations are matched on their host part for hub/spoke selection, and on the full address for federation selection. ACK deletes only the matching serialized payload, store key and sequence.
- [x] Inbound mail preserves an existing `senderHost`, otherwise uses the direct peer. Local import strips route and sequence; hub forwarding retains the destination, clears the incoming sequence and names the origin host in the store key. Commit the forwarded/local row and inbound high-water mark atomically. Replays and deleted messages do not resurrect. Expired mail advances the cursor without enqueue or notification.
- [x] Inspection requests advance the cursor before replying and never enter or wake the inspected session's runtime mailbox. Fresh requests receive the bounded description; expired requests receive no reply.
- [x] `supervisor_inspect_names:` requests resolve only the requested session names and return a names-only inspection reply from `pi-session-name-lookup`. The reply uses system mail and the `supervisor_inspect_names_reply:` message-ID prefix.
- [x] `user_question_answer:` messages update the matching stored question, advance the inbound cursor, and do not enter the runtime mailbox. Replays do not replace the saved answer. An answer for an unknown question is logged and dropped while the cursor advances.
- [x] Same-hub daemon sends use `check_mailbox_session` with `hostId` and `sessionId` before enqueue. The final daemon checks ordinary messages again on import, including after an outage. It accepts registered workers, live mailbox listeners, active indexed sessions and saved projects (including stopped projects). If the session is unknown or archived-only, advance the cursor and queue one `unknown_session` system notice to the original sender in the same transaction. Do not store the rejected message. Deliver the notice to managed mains as well. Intermediate hosts do not check the recipient. See `project_mail::remote_mail_checks_the_target_session_online_and_on_reconnect`.
- [x] For other non-system, non-reply mail, a missing live recipient listener causes a not-running system notice to the sender. System and reply mail do not create notices; the excerpt uses the first 120 UTF-16 units. Deliver the notice to managed mains as well. See `project_mail::managed_main_exchanges_mail_over_the_daemon_link`.
- [x] A live managed main receives ordinary main-to-main text from another host on the same hub in its private mailbox. Preserve the sender host, sender session and body. Remove the host row after transfer. (2026-12-29) If the host sends a row again after a failed removal, the worker skips a message that its transcript already accepted (`a_repeated_transfer_of_an_accepted_message_is_not_delivered_again`).
- [x] Preserve thread and message identity. Drain pending text on managed registration. The relay ACK confirms host import, not private enqueue. Remove the host row only after the worker accepts the enqueue. See `worker_requests::project_registration_transfers_queued_relay_text_to_private_db`.
- [x] A `message` for another host that has no delivery receipt after 24 hours is removed, and its sender gets one system notice, `Not delivered (expired)`, with the destination host and session. A hub that holds forwarded mail sends the notice to the sender's host. Replies, system notices and parent requests expire without a notice. Test: `the_sender_is_told_once_when_mail_to_an_offline_host_expires`.
- [x] A not-running notice's store reference includes both the origin host and the incoming mailbox session path, so equal message IDs from different sender sessions remain distinct.
- [x] (2026-12-10, user-approved) When a detached job of a tool session with a stored `tool_caller` reaches a terminal state (finish or lost runtime), queue one system mail for the caller's host instead of the local `terminal:` notice. Recipient: the caller's session, and its agent (`main` is the main agent, `recipientAgentId: null`). Message ID: `remote-job:<host>:<job>:<revision>:<event>`. Body: `Background job <job> on <host> finished (<status>). Output: <path> on <host>; read it with host=<host>.`, where `<status>` is `completed`, `failed`, `aborted` or `lost_runtime`; the output clause is left out when the output path is unknown. Append any [firewall diagnostics](agent-session-detached-tools.md#pi-firewall-diagnostics-on-aso-req-5cdab53c), but not the command output. The terminal outbox row does not change. Tests: `remote_job_notice::a_finished_job_in_a_tool_session_mails_the_remote_caller`, `remote_job_notice::a_named_caller_agent_receives_the_notice_as_that_agent`, `remote_job_notice::a_tool_session_without_a_caller_keeps_the_local_terminal_notice`.

### Shared channels

- [x] New peers start at the current shared-channel tail. Spokes export local-origin rows; hubs export local rows and imported posts not from the target peer. Wire carries origin ID, not local row ID; matching channel ACK advances the local-row cursor monotonically. Import preserves origin identity, deduplicates `(origin_host, origin_id)`, rejects expired retries, and wakes only main-session listeners.

### Link lifecycle

- [x] Hub registers the spoke, releases its protocol client, and starts its relay; spoke starts its relay on link acknowledgement and stops it on close. Other hub client frames retain existing routing and reconnect behavior.
- [x] Remote Supervisor messages require `server.hub` and may wait in the control DB while the link is down. The removed relay setting has no runtime behavior.

## How it works

- [Host relay system notes](../wiki/systems/host-relay.md)
- [Protocol traceability](../porting/traceability/host-relay.md)
- [Store traceability](../porting/traceability/host-relay-store.md)
- [Server relay traceability](../porting/traceability/server-relay.md)
- [Server link contract](server.md)
- [Cross-user mailbox federation](server-federation.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/host_relay.rs` — JSONL protocol and frame routing.
- `crates/pi-coding-agent-storage/src/core/host_relay_store.rs` — mailbox/channel queues, cursors, imports, and notices.
- `crates/pi-coding-agent-storage/src/core/session_inspection.rs` — bounded descriptions and requested-name lookup.
- `crates/pi-coding-agent-storage/src/core/supervisor_mail.rs` — persisted Supervisor requests and replies.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — Supervisor mail routing and inspection caller.
- `crates/pi-coding-agent/src/cli/server_relay.rs` — link envelope adapter.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/host_relay_store.rs` — storage, expiry, inspection, name lookup, question-answer import, notices, and lossless payloads.
- `crates/pi-coding-agent/tests/host_relay_protocol.rs` — protocol frames, ACKs, and live relay behavior.
- `crates/pi-coding-agent/tests/host_relay.rs` — removed CLI regression.
- `crates/pi-coding-agent/tests/server_daemon.rs` — real hub/spoke and bidirectional frozen link wire.
- `crates/pi-coding-agent/tests/server_daemon/project_mail.rs::managed_main_exchanges_mail_over_the_daemon_link` — managed main and host main receive text in both directions. Checks sender host and session, body, and removal of host queue rows.
- `crates/pi-coding-agent/tests/supervisor_inspect_session.rs` — remote inspection request and reply handling.
- `crates/pi-coding-agent/tests/supervisor_mail.rs` — inspection-answer callback and persisted reply behavior.

## Known gaps (current cycle)

None.

## Out of scope

- Broader standalone orchestration and restart-handoff suppression remain the main/CLI Q14 gap; this relay contract does not claim full `--no-supervisor` parity. See [main traceability](../porting/traceability/main.md).
- No real SSH hosts are used by tests. No new Rust dependencies are required.
