# Pi server device listener

Phones (pi-android) reach the hub over HTTPS through a Cloudflare Tunnel: `pi.sakuin.org` → osso, `pi-allison.sakuin.org` → allison. No VPN is involved. `cloudflared` terminates TLS and forwards to a loopback-only HTTP listener. The listener is therefore reachable from the internet, and its gate is: every request is signed with an approved device key; replay is refused with a bounded nonce store; unapproved keys are held to a bounded pending list; and a Cloudflare WAF rate-limit rule (configured in Cloudflare, outside this repo) on the tunnel hostnames limits request volume. Only Pi Desktop approves new devices. The listener exposes question listing and answering, push registration, `/ask`, session conversations, and the session controls listed below; nothing else.

## What it must do

### Configuration
- [x] Read `server.deviceListener` only from global settings: `{ "listen": "127.0.0.1:7425" }` (any loopback `<ip>:<port>`). Absent means no listener. Reject a malformed value, unknown keys (including the retired `allowedSources`), or a non-loopback address before listening (same rule as `server.workerExecutables`).
- [x] Bind only the configured address. Never default to `0.0.0.0`.

### HTTP transport
- [x] Serve HTTP/1.1. `POST /device` carries exactly one signed frame (below) as the request body and answers `200` with `Content-Type: application/json` and one response frame (the normal response envelope) as the body. Every protocol outcome, including verification, approval and allowlist failures, is a `200` with a failure frame.
- [x] Another path → `404`; another method on `/device` → `405` with `Allow: POST`; a body above 64 KiB → `413`. These have empty bodies.
- [x] No events: a device request's client lives only until its response, so the subscriptions that `list_questions`, `list_machines` and `list_sessions` create are dropped with it. Devices poll, woken by [device push](server-device-push.md).
- [x] No source filter and no connection cap; the tunnel is the only peer, so every request has source IP `127.0.0.1`.

### Signed frames
Every client frame is:

```json
{"key":"<base64 SPKI DER, EC P-256>","payload":"<request JSON as a string>","sig":"<base64 DER ECDSA-SHA256 over the UTF-8 bytes of payload>"}
```

`payload` is a normal server request (`id`, `type`, command fields, optional `hostId`) plus `ts` (Unix ms), `nonce` (random string, 16–64 chars) and optional `device` (display name, ≤ 64 chars).

Checks, in this order; the first failure answers with the request `id` when it can be parsed:
- [x] Malformed envelope, key, or payload → `invalid_frame`.
- [x] Signature does not verify over `payload` with `key` → `bad_signature`.
- [x] `|now - ts| > 60 s` → `stale_request`.
- [x] `nonce` already seen for this key within the last 120 s → `replay`. Keep seen nonces per key in memory and expire them after 120 s.
- [x] Remember at most 1024 nonces across all keys. When full, a new nonce → `rate_limited` / `Too many device requests`, without recording it, until entries expire.
- [x] Key not approved → `device_not_approved`, with response-level `data: { "fingerprint": "SHA256:<unpadded base64 of SHA-256(SPKI DER)>" }`, and record or refresh a pending request (below).
- [x] `type` not in the device allowlist → `forbidden`.
- [x] Otherwise dispatch exactly as a normal client request, including `hostId` routing to spokes, and answer with its response frame.

Device allowlist: `hello`, `list_machines`, `list_sessions`, `list_questions`, `answer_question`, `ask_question`, `list_asked_questions`, `get_session_conversation`, `stop_session`, `archive_session`, `unarchive_session`, `list_archived_sessions`, `rename_session`, `interrupt_session`, `resume_session`, `register_push_token` (answered by the listener itself; see [device push](server-device-push.md)).

### Pending requests and approval
- [x] A pending request is `{ fingerprint, key, device, sourceIp, firstSeen, lastSeen }` (ISO timestamps). Deduplicate by fingerprint; a repeat refreshes `device`, `sourceIp` and `lastSeen`. Keep at most 16: when full, a new key → `rate_limited` / `Too many pending device requests` and no pending request is recorded; an already pending key still refreshes. `sourceIp` is the TCP peer, so behind the tunnel it is always the loopback address. Pending requests live in memory only.
- [x] Approved devices persist in `<agent_dir>/devices.json` (mode `0600`): `[{ fingerprint, key, device, approvedAt, pushToken? }]`; records without `pushToken` stay valid. In both record types, `device` is `null` if the request did not supply a name.
- [x] Commands on the normal server socket only (never on the device listener), local to the host that runs the listener and addressable through the hub by `hostId`:
  - `list_device_requests` → `{ requests: [...] }`, newest `lastSeen` first; subscribes the client to `device_requests_updated` events (`{ type, requests }`, with `hostId` when relayed through the hub) sent whenever the list changes.
  - `approve_device { fingerprint }` → moves the pending request to `devices.json` and returns `{}`; `not_found` if no such pending request.
  - `deny_device { fingerprint }` → removes the pending request and returns `{}`; `not_found` if absent. A denied key that retries becomes pending again.
  - `list_devices` → `{ devices: [...] }`; each entry adds `push: true|false` and never includes `pushToken`.
  - `revoke_device { fingerprint }` → removes it from `devices.json` and returns `{}`; `not_found` if absent. The next request from that key is `device_not_approved`.

### Ask commands
These are normal server commands (available on the socket too), the server equivalents of `pi control questions ask/list`, using the same question-center functions as the CLI:
- [x] `ask_question { sessionId, text, hostId? }` → `{ ref }`, with the same effect as `pi control questions ask <sessionId> [--host <hostId>] <text>`. The question is stored locally (on the hub for a hub connection). Here `hostId` identifies the target session's host, not the host that stores the question. The target is not checked: a question to an unknown or explicitly stopped session stays open. Rows of `list_sessions` with `eligibleToReceive: true` or `unloaded: true` take a question, managed projects included.
- [x] `list_asked_questions` → `{ entries: [...] }`, the user-to-agent entries of `pi control questions list --json` from the local store, with the same fields.

### Conversation command
A normal server command (available on the socket too) that reads a session's conversation. It does not mutate, attach or subscribe.
- [x] `get_session_conversation { sessionId, hostId?, before? }` → `{ messages: [{ role: "user"|"assistant", text }], nextBefore: string|null }`. `hostId` routes to the session's host like other `hostId` commands.
- [x] Only a session that the target host's `list_sessions` lists may be read, including managed project sessions, from the transcript path recorded for that listing. Archived, unknown and unlisted child-agent sessions → `not_found`. The request never supplies a path.
- [x] A managed project session (a listing with `projectId`, running or stopped) records its transcript at the in-sandbox path `/home/osso/<projectId>/<relative>`, which does not exist on the host. The daemon reads `<root>/<relative>`, where `<root>` is the project's row in the launcher mapping `/etc/pi-projects/projects` (`PI_PROJECTS_MAPPING` replaces the path for tests). The recorded path must belong to the listed project and contain no `..`. After symlinks are resolved, the file must still be under the resolved root; otherwise, or when the project has no mapping row, the command fails with `server_error` and returns nothing. Design: the daemon maps the path itself and does not ask the project worker over RPC, because a stopped session has no worker, and one mechanism must cover both states.
- [x] Messages come from the current branch only, oldest first within a page. Without `before` the page is the latest one. `before` is an opaque cursor from an earlier `nextBefore` and returns the next older page. A page holds at most 50 messages. `nextBefore` is `null` when no older message exists.
- [x] A missing `sessionId`, a non-string `before`, or a cursor that is not a message of this conversation → `invalid_request`.
- [x] `user`: real user prompts only (no `inputSource`, `interactive` or `rpc`). Extension-injected messages (mailbox, coordination, steering and supervisor injections), mailbox deliveries, custom messages and entries, compaction and branch summaries, and other roles are excluded. An expanded skill block is removed; only the typed text after it stays, and a prompt without text is omitted.
- [x] `assistant`: only the nonempty text blocks, joined with `"\n\n"`. Thinking (also narration-signed), tool calls, tool results, hosted tools and images are excluded. An assistant message without text is omitted.

### Session controls
- [x] An approved device can stop, archive, unarchive, list archived sessions, rename, interrupt, and resume. All seven commands use `hostId` routing and support managed project sessions. `start_session` and generic `session_rpc` are not on the device allowlist.
- [x] `interrupt_session { sessionId, runtimeInstanceId, hostId? }` → `{}`. Abort the current turn without unloading the session or pausing its goal. If a prompt is in pre-turn compaction, cancel that compaction and do not start the turn. If the session is idle, return success without an abort or cancellation of a waiting goal review. An unmanaged session → `not_managed`; a runtime ID that does not match → `stale_runtime`. On the normal socket, use the same access check as `stop_session`.
- [x] `resume_session { sessionId, hostId? }` → `{ session }`, with the current `list_sessions` summary. For a session local to a hub, the reply has the same row as `list_sessions`, including `hostId`. Look up the session in the target host's listing. An ended session, including an idle-unloaded session, opens in its saved directory; a session with a live writer returns its current summary without starting a second writer. An archived, unlisted or unknown session → `not_found`. On the normal socket, require the same access as `start_session` when it reopens a session; no new agent capability.
- [x] For both commands, reject an extra field, a missing required field or an empty or non-string identifier with `invalid_request`. The normal `id` and `type` fields and the signed-frame fields are not command arguments.
- [x] An ended `list_sessions` row has `endedBy: "stop"` for an explicit server stop or `endedBy: "crash"` for an observed worker crash. Omit it when the server does not know, for example for older rows without a reason or for idle unloads. The server records these reasons in the existing control database stop-reason table. Starting a new runtime clears the previous reason. No database migration is necessary.

## Implementation inventory
- `crates/pi-coding-agent/src/cli/server_device_http.rs` — loopback HTTP listener (hyper), status codes, per-request client.
- `crates/pi-coding-agent/src/cli/server_device_frames.rs` — 64 KiB limit, envelope parsing, signature and timestamp checks, allowlist.
- `crates/pi-coding-agent/src/cli/server_devices.rs` — settings, nonce store, pending list, approval, `devices.json`, admin commands.
- `crates/pi-coding-agent/src/cli/server_command_handlers/session_conversation.rs` — `get_session_conversation`.
- `crates/pi-coding-agent/src/cli/server_command_handlers/session_controls.rs` — `interrupt_session` and `resume_session`.
- `crates/pi-coding-agent/src/cli/server_worker/project.rs` — `host_project_file`: maps an in-sandbox project file to its host file under the mapped root.

## Tests
`crates/pi-coding-agent/tests/server_daemon/device_listener.rs` runs against real daemons on loopback with raw HTTP/1.1 requests and P-256 keys, including an OpenSSL-generated SPKI fixture. It checks loopback-only binding and settings validation, `200`/`404`/`405`/`413` and the 64 KiB boundary, failure order (`invalid_frame`, `bad_signature`, `stale_request`, `replay`, `device_not_approved`, `forbidden`), nonce expiry and the nonce cap, pairing, the pending cap, approval persistence, revocation, admin events, and spoke routing by `hostId`. It also compares the server's user-question list with the CLI's mixed-direction list, and reads a spoke session's conversation through the hub (refused before approval).

`crates/pi-coding-agent/tests/server_daemon/device_listener/session_controls.rs` exercises the seven controls through a paired device, including a hub-to-spoke route and a managed project. `crates/pi-coding-agent/tests/server_daemon/session_controls.rs` checks the normal socket, cancellation of a running turn or its pre-turn compaction without goal pause, repeated requests, grant enforcement, and stop-reason persistence. `crates/pi-coding-agent/tests/server_daemon/crash_restart.rs` checks the reason after the daemon gives up restarting a crashed worker.

`crates/pi-coding-agent/tests/server_daemon/session_conversation.rs` checks paging over 120 messages with an abandoned branch, every filtering rule, invalid cursors, and `not_found` for archived, child-agent and unknown sessions. It also reads a managed project session that records its in-sandbox path, while it runs and after it stops, and refuses a transcript symlink that leaves the project root.
