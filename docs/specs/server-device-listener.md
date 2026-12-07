# Pi server device listener

Phones (pi-android) connect to the hub over the home WireGuard VPN with plain TCP. WireGuard encrypts the path; every request is also signed with the device key, so a host on the LAN cannot act as an approved device. Only Pi Desktop approves new devices. The listener exposes question listing and answering, notifications, and `/ask`; nothing else.

## What it must do

### Configuration
- [x] Read `server.deviceListener` only from global settings: `{ "listen": "<ip>:<port>", "allowedSources": ["<cidr>", ...] }`. Absent means no listener. Reject a malformed value before listening (same rule as `server.workerExecutables`).
- [x] Bind only the configured address. Never default to `0.0.0.0`.

### Connections
- [x] Close a connection whose source IP is outside `allowedSources` immediately, without reading or answering.
- [x] Accept at most 8 concurrent device connections; close extra connections immediately.
- [x] Reject an incoming device frame above 64 KiB and close the connection without a response. The limit excludes the LF or CRLF delimiter.
- [x] Use the normal JSONL framing and response envelope for responses and events.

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
- [x] Otherwise dispatch exactly as a normal client request, including `hostId` routing to spokes and the subscriptions `list_questions` / `list_machines` / `list_sessions` create.

Device allowlist: `hello`, `list_machines`, `list_sessions`, `list_questions`, `answer_question`, `ask_question`, `list_asked_questions`, `register_push_token` (answered by the listener itself; see [device push](server-device-push.md)).

### Pending requests and approval
- [x] A pending request is `{ fingerprint, key, device, sourceIp, firstSeen, lastSeen }` (ISO timestamps). Deduplicate by fingerprint; a repeat refreshes `device`, `sourceIp` and `lastSeen`. Keep at most 16; when full, drop the least recently seen. Pending requests live in memory only.
- [x] Approved devices persist in `<agent_dir>/devices.json` (mode `0600`): `[{ fingerprint, key, device, approvedAt }]`. In both record types, `device` is `null` if the request did not supply a name.
- [x] Commands on the normal server socket only (never on the device listener), local to the host that runs the listener and addressable through the hub by `hostId`:
  - `list_device_requests` → `{ requests: [...] }`, newest `lastSeen` first; subscribes the client to `device_requests_updated` events (`{ type, requests }`, with `hostId` when relayed through the hub) sent whenever the list changes.
  - `approve_device { fingerprint }` → moves the pending request to `devices.json` and returns `{}`; `not_found` if no such pending request.
  - `deny_device { fingerprint }` → removes the pending request and returns `{}`; `not_found` if absent. A denied key that retries becomes pending again.
  - `list_devices` → `{ devices: [...] }`; each entry adds `push: true|false` and never includes `pushToken`.
  - `revoke_device { fingerprint }` → removes it from `devices.json`, closes its open device connections and returns `{}`; `not_found` if absent.

### Ask commands
These are normal server commands (available on the socket too), the server equivalents of `pi control questions ask/list`, using the same question-center functions as the CLI:
- [x] `ask_question { sessionId, text, hostId? }` → `{ ref }`, with the same effect as `pi control questions ask <sessionId> [--host <hostId>] <text>`. The question is stored locally (on the hub for a hub connection). Here `hostId` identifies the target session's host, not the host that stores the question.
- [x] `list_asked_questions` → `{ entries: [...] }`, the user-to-agent entries of `pi control questions list --json` from the local store, with the same fields.

## Tests
`crates/pi-coding-agent/tests/server_daemon/device_listener.rs` runs against real daemons on loopback with P-256 keys, including an OpenSSL-generated SPKI fixture. It checks admission, the 64 KiB boundary, failure order, nonce expiry, pairing, approval persistence, revocation, admin events, and spoke routing. It also checks question subscriptions and compares the server's user-question list with the CLI's mixed-direction list.
