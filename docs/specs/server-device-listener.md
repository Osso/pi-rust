# Pi server device listener

Phones (pi-android) connect to the hub over the home WireGuard VPN with plain TCP. WireGuard encrypts the path; every request is also signed with the device key, so a host on the LAN cannot act as an approved device. Only Pi Desktop approves new devices. The listener exposes question listing and answering, notifications, and `/ask`; nothing else.

## What it must do

### Configuration
- [ ] Read `server.deviceListener` only from global settings: `{ "listen": "<ip>:<port>", "allowedSources": ["<cidr>", ...] }`. Absent means no listener. Reject a malformed value before listening (same rule as `server.workerExecutables`).
- [ ] Bind only the configured address. Never default to `0.0.0.0`.

### Connections
- [ ] Close a connection whose source IP is outside `allowedSources` immediately, without reading or answering.
- [ ] Accept at most 8 concurrent device connections; close extra connections immediately.
- [ ] Reject an incoming device frame above 64 KiB and close the connection.
- [ ] Use the normal JSONL framing and response envelope for responses and events.

### Signed frames
Every client frame is:

```json
{"key":"<base64 SPKI DER, EC P-256>","payload":"<request JSON as a string>","sig":"<base64 DER ECDSA-SHA256 over the UTF-8 bytes of payload>"}
```

`payload` is a normal server request (`id`, `type`, command fields, optional `hostId`) plus `ts` (Unix ms), `nonce` (random string, 16–64 chars) and optional `device` (display name, ≤ 64 chars).

Checks, in this order; the first failure answers with the request `id` when it can be parsed:
- [ ] Malformed envelope, key, or payload → `invalid_frame`.
- [ ] Signature does not verify over `payload` with `key` → `bad_signature`.
- [ ] `|now - ts| > 60 s` → `stale_request`.
- [ ] `nonce` already seen for this key within the last 120 s → `replay`. Keep seen nonces per key in memory and expire them after 120 s.
- [ ] Key not approved → `device_not_approved`, with `data: { "fingerprint": "SHA256:<unpadded base64 of SHA-256(SPKI DER)>" }`, and record or refresh a pending request (below).
- [ ] `type` not in the device allowlist → `forbidden`.
- [ ] Otherwise dispatch exactly as a normal client request, including `hostId` routing to spokes and the subscriptions `list_questions` / `list_machines` / `list_sessions` create.

Device allowlist: `hello`, `list_machines`, `list_sessions`, `list_questions`, `answer_question`, `ask_question`, `list_asked_questions`.

### Pending requests and approval
- [ ] A pending request is `{ fingerprint, key, device, sourceIp, firstSeen, lastSeen }` (ISO timestamps). Deduplicate by fingerprint; a repeat refreshes `device`, `sourceIp` and `lastSeen`. Keep at most 16; when full, drop the least recently seen. Pending requests live in memory only.
- [ ] Approved devices persist in `<agent_dir>/devices.json` (mode `0600`): `[{ fingerprint, key, device, approvedAt }]`.
- [ ] Commands on the normal server socket only (never on the device listener), local to the host that runs the listener and addressable through the hub by `hostId`:
  - `list_device_requests` → `{ requests: [...] }`, newest `lastSeen` first; subscribes the client to `device_requests_updated` events (`{ type, requests }`) sent whenever the list changes.
  - `approve_device { fingerprint }` → moves the pending request to `devices.json`; `not_found` if no such pending request.
  - `deny_device { fingerprint }` → removes the pending request; `not_found` if absent. A denied key that retries becomes pending again.
  - `list_devices` → `{ devices: [...] }`.
  - `revoke_device { fingerprint }` → removes it from `devices.json` and closes its open device connections; `not_found` if absent.

### Ask commands
These are normal server commands (available on the socket too), the server equivalents of `pi control questions ask/list`, using the same question-center functions as the CLI:
- [ ] `ask_question { sessionId, text, hostId? }` → same effect and result as `pi control questions ask <sessionId> [--host <hostId>] <text>`; returns the created entry's `ref`.
- [ ] `list_asked_questions` → `{ entries: [...] }`, the user-to-agent entries of `pi control questions list --json`, same fields.

## Tests
Behavioral tests against a real listener on loopback with concrete P-256 keys: valid signature dispatches; bad signature, stale `ts`, replayed nonce, unapproved key (pending recorded, fingerprint returned), forbidden command, disallowed source (via an `allowedSources` that excludes loopback), oversize frame; approve → next request succeeds; deny; revoke closes the open connection; pending cap and dedupe; `device_requests_updated` delivered to a subscribed socket client.
