# Pi server device push

Phones must not keep a connection or a VPN keepalive open just to hear about new questions. The hub wakes them with a content-free Firebase Cloud Messaging (FCM) push; the phone then connects over WireGuard, fetches, and disconnects. Google sees only that something changed, never question text, IDs, or session names. Builds on the [device listener](server-device-listener.md).

## What it must do

### Configuration
- [x] Read `server.push` only from global settings: `{ "serviceAccountFile": "<absolute path>" }`, a Google service-account JSON key (`project_id`, `client_email`, `private_key`, `token_uri`). Absent means no pushes. Reject a malformed value, or an unreadable or invalid key file, before listening.

### Registration
- [x] Device command `register_push_token { token }` (add it to the device allowlist; it passes the same signature, replay and approval checks). It is handled by the host that runs the device listener and never forwarded by `hostId`. `token` is the device's FCM installation ID (FID) from firebase-messaging `register()`. It stores it as `pushToken` on the device's record in `devices.json` and returns `{}`. A non-string or empty `token` → `invalid_request` / `token is required`.
- [x] `revoke_device` also discards the token. `list_devices` reports `push: true|false` per device, never the token.

### Sending
- [x] Send a `question` push to every approved device with a token when a question becomes visible to the user in this host's `list_questions` (state `pending`, answerable, review `none` or `escalated`), including questions relayed from linked spokes (a relayed `question_updated` event that makes a question visible). Questions already visible at daemon start count as newly visible.
- [x] Send an `ask_answer` push when a user-to-agent entry in this host's question center changes from `open` to `answered`.
- [x] Message: FCM HTTP v1 `messages:send` targeting the installation ID with `message.fid` (`message.token` is deprecated), data-only `{ "kind": "question" | "ask_answer" }`, Android priority `high`, `collapse_key` = kind, TTL 3600 s. Nothing else in the payload.
- [x] Coalesce: at most one push per kind per device every 10 s; a change inside the window produces one push when it ends.
- [x] Authenticate with an OAuth2 access token from a service-account JWT (RS256, scope `https://www.googleapis.com/auth/firebase.messaging`, audience and endpoint `token_uri`); reuse it until 60 s before expiry.
- [x] Retry 429 and 5xx with bounded exponential backoff and jitter, honouring `Retry-After`; at most 3 attempts. When FCM reports the installation ID `UNREGISTERED` or `INVALID_ARGUMENT`, or answers 404 `NOT_FOUND`, clear `pushToken` (only if the device has not registered a new one meanwhile). Log every failed send with the device fingerprint and status; never log the token.
- [x] `PI_FCM_ENDPOINT` (tests only) replaces `https://fcm.googleapis.com` so tests can use a local mock; the token endpoint always comes from the key file.

## Implementation inventory
- `crates/pi-coding-agent/src/cli/server_device_push.rs` — settings and key loading, change detection, coalescing, OAuth token cache, FCM send and retry.
- `crates/pi-coding-agent/src/cli/server_devices.rs` — `pushToken` persistence, `register_push_token`, `push` in `list_devices`.
- `crates/pi-coding-agent/src/cli/server_daemon.rs` — reads `server.push`, starts the sender, feeds local polls and relayed hub events to it.
- `crates/pi-coding-agent/src/cli/server_question_utils.rs` — one poll returns question summaries and open user-to-agent question IDs.

## Tests
`crates/pi-coding-agent/tests/server_daemon/device_push.rs`. Real daemon against a local mock of the token and FCM endpoints with a generated RSA service-account key: registration stored and listed as `push: true`; revocation clears it; a new user-visible question sends exactly one `question` push with only `kind`; a burst inside 10 s coalesces; an answered ask sends `ask_answer`; `UNREGISTERED` and 404 `NOT_FOUND` clear the token; the send body targets `fid`; 503 then success retries; malformed `server.push` refuses to start.
