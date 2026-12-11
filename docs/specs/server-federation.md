# Server federation

Federation lets two Unix users' `pi server` daemons exchange runtime-mailbox **messages only**. Example: osso's session sends `send_agent_message` with `toHost:"allison@agent-server"`. This is a Rust-only feature (user decision 2026-12-04); the frozen TypeScript pin has no federation. It extends the [host relay](host-relay.md) and the [server link](server.md).

## Decisions (user, 2026-12-04)

- Trust boundary: mailbox messages only. No channel posts, inspection, question answers, tool sessions, attach or control cross a user boundary.
- Consent: both sides allowlist each other. The sender allowlists the recipient address; the receiver allowlists the sender address.
- Same-host transport: a second Unix socket per daemon in a shared-group directory. Group `pi-federation` holds both users; the directory is `root:pi-federation` mode `3770` (setgid so sockets inherit the group; sticky so members cannot remove each other's sockets), and each socket is mode `0660`. Peer identity still comes from `SO_PEERCRED`.
- Addressing: `toHost:"<user>@<host>"`. A plain `toHost:"<host>"` keeps the current meaning: the sender's own user on that host.

## What it must do

### Identity and addresses

- [x] A daemon's federated identity is `<user>@<hostId>`. `<user>` is the passwd name of the daemon's UID; `<hostId>` is `server_host_id()`.
- [x] An address with no `@` means the sender's own user. `<user>@<host>`, where `<user>` is the local user, also means the local user's own host `<host>`. That message never crosses a user boundary.
- [x] A user part or host part that is empty, or an address with more than one `@`, is rejected by `send_agent_message` with an explicit error.

### Settings

- [x] `server.federation.allow` is an array of `<user>@<host>` strings in the global server settings (project settings cannot change federation consent). A missing setting means federation is off: no federation socket and no cross-user sends.
- [x] `send_agent_message` to another user's address fails at once with an explicit error, and queues nothing, unless `server.federation.allow` contains that address or `U@LOCAL` (the peer user's daemon on this host, which relays to that user's other hosts).

### Routing (at a daemon of user ME on host LOCAL, recipient `U@H`)

- [x] `U == ME`: route as host `H` in ME's own hub network (current relay behavior).
- [x] `U != ME` and `H == LOCAL`: deliver over the federation socket of user `U` on this host.
- [x] `U != ME` and `H != LOCAL`: either route is valid. ME's hub network can carry it to host `H`, where ME's daemon federates locally (hub mailbox selection matches on the host part of `recipientHost`). The federation link to `U@LOCAL` also takes mail for `U` at any host, and `U`'s daemon relays it through `U`'s own hub network. The first link to assign a relay sequence owns the row; federation marks its rows `relayLink:"federation"` and neither link kind takes the other's rows, so mail is never sent twice.
- [x] If no route exists (ME has no daemon on `H`, or `U` has no federation socket on `H`), mail stays pending until delivery or the 24 h mailbox expiry, like other relay mail.

### Federation socket

- [x] With federation on, the daemon also listens on `<federation dir>/<user>.sock`. Default dir `/run/pi-federation`; the setting `server.federation.dir` overrides it (used by tests). Do not create or change the directory. If absent, log once and keep the normal server running. Remove the socket on shutdown.
- [x] On accept, the daemon reads the peer UID with `SO_PEERCRED`. A peer with a different UID has the identity `<passwd name>@<this hostId>`. Only a peer with the same UID (already fully trusted) may declare its user name in its hello, so tests can run two identities under one UID. The dialer also verifies the destination UID's passwd name if the UID differs.
- [x] The daemon closes the connection before it processes any relay frame if the peer identity is not in its `server.federation.allow`. Require a version-1 `federation_hello` of at most 4 KiB within 5 seconds, with the local host ID and an identity different from the daemon's; reply with `federation_hello_ack` and the daemon's user name.
- [x] Limit concurrent accepted handshakes to eight; close excess connections immediately. Log accept errors and retry after a short delay. Limit relay frames to 1 MiB.
- [x] Only `mailbox` relay frames and their `ack` frames are accepted. A `channel` frame, an inspection request, a `user_question_answer:` message, any server command and any hub request closes the link with an error.
- [x] Inbound mail sets `senderHost` to `<peer user>@<origin host>`. The origin host is the incoming `senderHost` host part, or LOCAL when it is missing. The sender cannot choose the user part.
- [x] Inbound mail must address this daemon's user (`ME@H`); any other user part is rejected. Mail for `ME@LOCAL` is delivered here. Mail for `ME@H` with another host is forwarded in ME's hub network as plain host `H`, keeping the rewritten `senderHost`, the federation-scoped message ID and the federation replay counter. Forwarded mail from a federated sender gets no not-running notice.
- [x] The dialing side sends; the accepting side receives and acknowledges. Outbound sequences, ACK, retry, expiry and replay protection use separate federation counters keyed by peer identity, independent of hub/spoke counters. Keep one dialer per allowed same-host peer, reconnect on closure with a bounded retry delay, and stop and await connection tasks on daemon shutdown; abort the relay poll timer.
- [x] Only `kind:"message"` mail with a nonempty string body and at most 512 KiB of serialized data crosses; the tool rejects anything else at send time. Federated mail to an offline recipient queues no not-running notice (no system mail crosses a user boundary). Imported message IDs are federation-scoped. Non-federable outbound rows are dropped and reported, so they never block later mail.

### Replies

- [x] The recipient sees the sender as `<user>@<host>` in the incoming message header. A reply with that `toHost` follows the routing rules above, also when the sender is on another host of its user's network (for example a reply from `allison@agent-server` to `osso@aso` goes through osso's daemon on agent-server and then osso's hub link to aso).

## Out of scope

- Cross-user SSH links. Relaying within the recipient user's own hub network is supported.
- Channel posts, Supervisor inspection, questions and tool sessions across users.
- Discovery of remote users' sessions; senders need the session ID.

## Privileged host setup

Only on a host where more than one Unix user runs a Pi daemon (agent-server: osso and allison). A single-user host (aso) leaves `server.federation` unset and has no `pi-federation` group, directory or tmpfiles rule (user decision 2026-12-10).

- Create group `pi-federation` and add `osso` and `allison`.
- Create `/run/pi-federation` as `root:pi-federation` mode `3770` through `/etc/tmpfiles.d/pi-federation.conf`.
- Restart both users' systemd user managers (`user@1000`, `user@1001`) once so the daemons get the new supplementary group. This stops their running pi sessions; schedule it with the user.
- Add `server.federation.allow` to both users' `~/.config/pi/agent/settings.json` and restart both `pi-server` services.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/host_relay_protocol.rs`: address/settings validation, peer-user mailbox selection, link ownership and ACK, the cross-host reply round trip, sender identity and prompt header, frame rejection, replay, hub/spoke routing, no notice for offline recipients, and oversized-mail drop.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs`: allowlist rejection, malformed addresses, allowed queueing, and same-user normalization. See [storage/tool traceability](../porting/traceability/federation.md).
- `crates/pi-coding-agent/tests/server_federation.rs`: real same-UID daemons exchange mail and ACK it, reject a peer that is not allowlisted, and reject a channel frame or normal server command after a valid hello. Tests also check socket mode, setgid directory group inheritance, shutdown cleanup, invalid hello host/version/self, idle handshake timeout, and missing directory or absent settings without disrupting the normal server.
- `crates/pi-coding-agent/src/cli/server_daemon/socket_tests.rs`: socket mode at creation, listen readiness, and unchanged daemon umask during successful and failed binds for both socket types.
- A real different-UID integration test requires another Unix user and is a [traceability gap](../porting/traceability/server-federation.md).
